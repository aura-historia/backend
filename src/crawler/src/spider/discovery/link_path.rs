//! Which link paths a crawl follows: a path that nests the same segments again and again is a
//! crawler trap, not a deeper part of the shop
//! (`docs/crawler/scheduling-and-retries.md#self-nesting-paths`).
//!
//! A page that links its neighbours relatively, as `./impressum/`, links them under its own path:
//! from `/tische/` the link is `/tische/impressum/`, from there `/tische/impressum/impressum/`,
//! and so on without end. When the shop answers those paths with a page that carries the same
//! links, each level multiplies the frontier by the number of such links, so a crawl never
//! finishes. antikum.de links `./impressum/`, `./oeffnungszeiten/` and `./wegbeschreibung/` on
//! every page, its 404 page included, and its crawls filled their frontier with these paths; a
//! client-error page now gives the crawl no links at all, so this rule is what bounds a shop that
//! answers the nested paths with a 2xx page.

use url::Url;

/// Most non-empty path segments a link may have for a crawl to follow it. The Spider library is
/// configured with the same depth ([`Website::with_depth`](spider::website::Website::with_depth)),
/// so a link the crawl carries over is one the library will request: a deeper one would stay in
/// the frontier unvisited forever.
pub(crate) const MAX_PATH_SEGMENTS: usize = 25;

/// Most repeated occurrences of a segment a path may hold. One allows a shop's real repetition,
/// such as `/kategorie/stuehle/kategorie/tische/` or a slug that names its category again; a
/// second is what self-nesting adds: a segment three times, a sequence of two twice
/// (`/a/b/a/b/`), or two segments each twice in any order. This bounds a loop's depth, not its
/// breadth: below a page that links `k` neighbours relatively, every order of up to `k + 1` of
/// them with at most one repetition is still followed, 72 paths for `k = 3`, as long as each of
/// them answers a page: a client error gives no links to follow.
const MAX_REPEATED_SEGMENTS: usize = 1;

/// Whether a crawl follows a link whose path is `url`'s: at most [`MAX_PATH_SEGMENTS`] non-empty
/// segments, of which at most [`MAX_REPEATED_SEGMENTS`] occurrences repeat an earlier segment.
/// A segment that holds a digit is not compared, since dates and ids repeat by chance
/// (`/2020/10/10/`).
pub(crate) fn is_followed_path(url: &Url) -> bool {
    let Some(segments) = url.path_segments() else {
        return true;
    };
    let segments: Vec<&str> = segments.filter(|segment| !segment.is_empty()).collect();
    segments.len() <= MAX_PATH_SEGMENTS && repeated_segments(&segments) <= MAX_REPEATED_SEGMENTS
}

/// How many of `segments`, those without a digit, repeat a segment that came before them.
fn repeated_segments(segments: &[&str]) -> usize {
    let mut seen = Vec::with_capacity(segments.len());
    segments
        .iter()
        .filter(|segment| !segment.bytes().any(|byte| byte.is_ascii_digit()))
        .filter(|segment| {
            let repeated = seen.contains(segment);
            seen.push(*segment);
            repeated
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashSet, VecDeque};

    fn followed(path: &str) -> bool {
        is_followed_path(&Url::parse(&format!("https://www.antikum.de{path}")).unwrap())
    }

    /// Every path a crawl reaches from `seeds` when each page links `relative_links` relative to
    /// itself, as antikum.de's pages and its 404 page do, following only the paths it follows.
    fn reachable_through_relative_links(seeds: &[&str], relative_links: &[&str]) -> Vec<Url> {
        let mut queue: VecDeque<Url> = seeds
            .iter()
            .map(|seed| Url::parse(&format!("https://www.antikum.de{seed}")).unwrap())
            .collect();
        let mut reached: HashSet<Url> = queue.iter().cloned().collect();
        while let Some(page) = queue.pop_front() {
            for link in relative_links {
                let found = page.join(link).unwrap();
                if is_followed_path(&found) && reached.insert(found.clone()) {
                    queue.push_back(found);
                }
            }
        }
        reached.into_iter().collect()
    }

    #[test]
    fn should_stop_a_relative_link_loop_within_a_few_levels_when_every_page_nests_the_same_links() {
        let seeds = ["/tische/", "/schraenke/", "/category/creative/"];
        let reached = reachable_through_relative_links(
            &seeds,
            &["./impressum/", "./oeffnungszeiten/", "./wegbeschreibung/"],
        );

        let deepest = reached
            .iter()
            .map(|url| {
                url.path_segments()
                    .unwrap()
                    .filter(|s| !s.is_empty())
                    .count()
            })
            .max()
            .unwrap();
        // Three seeds of up to two segments, each nesting at most four more levels.
        assert!(
            deepest <= 2 + 4,
            "deepest followed path has {deepest} segments"
        );
        assert!(
            reached.len() <= seeds.len() * 100,
            "{} paths followed",
            reached.len()
        );
        assert!(!followed(
            "/category/creative/wegbeschreibung/oeffnungszeiten/wegbeschreibung/impressum/wegbeschreibung/impressum/"
        ));
    }

    #[test]
    fn should_refuse_a_path_when_it_repeats_segments_more_than_once() {
        for path in [
            "/a/impressum/impressum/impressum/",
            "/a/impressum/kontakt/impressum/kontakt/",
            "/a/impressum/kontakt/wegbeschreibung/kontakt/impressum/",
            "/page/2/page/3/page/4/",
        ] {
            assert!(!followed(path), "{path}");
        }
    }

    #[test]
    fn should_follow_a_deep_catalogue_path_when_it_repeats_at_most_one_segment() {
        for path in [
            "/",
            "/de/antiquitaeten/moebel/schraenke/vitrinen/biedermeier/kirschbaum/vitrine-123.html",
            "/kategorie/stuehle/kategorie/tische/",
            "/shop/moebel/moebel/",
            "/archiv/2020/10/10/10/beitrag/",
            "/produkt/1/2/1/2/1/2/",
            "/a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r/s/t/u/v/w/x/y/",
        ] {
            assert!(followed(path), "{path}");
        }
    }

    #[test]
    fn should_refuse_a_path_when_it_has_more_segments_than_the_library_follows() {
        let deepest: String = (0..MAX_PATH_SEGMENTS).map(|n| format!("/s{n}")).collect();
        let too_deep = format!("{deepest}/s{MAX_PATH_SEGMENTS}");

        assert!(followed(&deepest));
        assert!(followed(&format!("{deepest}/")));
        assert!(!followed(&too_deep));
    }
}
