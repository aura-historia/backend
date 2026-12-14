//! A ListingSource whose shop moved to another domain (`docs/crawler/README.md#domain-moves`).
//!
//! Product pages redirecting to the same pages on one other host make the move a candidate for an
//! operator: a run of them that opens the scrape circuit, or distinct pages one at a time. Once the operator points the source's presentation URL
//! at the new host, the scope refresh that moves the crawl root there carries the stored URLs over
//! to the new host, so their listings keep their identity.

pub mod repository;

use crate::network::policy::{canonical_crawl_host, url_on_crawl_host};
use crate::review::model::url_pattern_candidate::{UrlPatternDecision, UrlPatternReviewCandidate};
use crate::spider::classification::product_url_pattern::{ProductUrlPattern, UrlPatternMatching};
use crate::spider::utils::url::CrawledUrl;
use url::Url;

/// A detected move: the source's pages on its crawl host redirect to the same
/// pages on another host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedDomainMove {
    from_host: String,
    to_host: String,
}

impl DetectedDomainMove {
    /// The move of a source crawled on `crawl_host` whose pages redirect to `target`; `None` for a
    /// target on the crawl host itself or without a host. Both hosts are crawl hosts, without one
    /// leading `www.`.
    pub fn of_redirect(crawl_host: &str, target: &Url) -> Option<Self> {
        let from_host = canonical_crawl_host(crawl_host);
        let to_host = canonical_crawl_host(target.host_str()?);
        (from_host != to_host).then_some(Self { from_host, to_host })
    }

    pub fn from_host(&self) -> &str {
        &self.from_host
    }

    pub fn to_host(&self) -> &str {
        &self.to_host
    }

    /// Tells the operator that `listing_source_id`'s move became a candidate and how to apply it.
    pub fn warn_candidate(&self, listing_source_id: &listing_source_core::ListingSourceId) {
        tracing::warn!(
            event = "crawler.domain_move_detected",
            listing_source_id = %listing_source_id,
            from_host = %self.from_host,
            to_host = %self.to_host,
            "A ListingSource's pages redirect to the same pages on another host; if its shop moved there, point its presentation URL at that host to move it with its listings"
        );
    }
}

/// `url` carried over to the origin of `new_root` when it lies on `from_host` (bare or `www.`);
/// its path and query stay. `None` for a URL on any other host.
pub fn moved_url(url: &Url, from_host: &str, new_root: &Url) -> Option<Url> {
    if !url_on_crawl_host(url, from_host) {
        return None;
    }
    let mut moved = url.clone();
    moved.set_scheme(new_root.scheme()).ok()?;
    moved.set_host(new_root.host_str()).ok()?;
    moved.set_port(new_root.port()).ok()?;
    Some(CrawledUrl::new(moved).as_url().clone())
}

/// A `FULL_URL_SEARCH` URL pattern (or exclusion) carried over from one host to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovedUrlPattern {
    /// The pattern names no host; it matches on the new host as it is.
    Unchanged,
    /// The pattern with every literal of the former host naming the new host.
    Moved(String),
    /// The pattern still names the former host in a spelling the carry-over cannot rewrite, so
    /// it no longer matches the carried URLs as written.
    Unmovable,
}

/// `pattern` carried over from `from_host` to the crawl host of `new_root`: every whole
/// literal of the former host (each dot escaped or not, each dash with or without a backslash, not
/// part of a longer host name), with or without its `www.`, names the new root's host instead,
/// escaped, so the pattern matches the carried URLs in the new root's spelling.
pub fn moved_url_pattern(pattern: &str, from_host: &str, new_root: &Url) -> MovedUrlPattern {
    let Some(to_host) = new_root.host_str().map(canonical_crawl_host) else {
        return MovedUrlPattern::Unmovable;
    };
    // The carried URLs take the new root's spelling, `www.` or bare; a subdomain of the former
    // host keeps its own label.
    let root_host = regex::escape(new_root.host_str().unwrap_or(&to_host));
    let subdomain_host = regex::escape(&to_host);
    let mut moved = String::with_capacity(pattern.len());
    let mut copied = 0;
    for found in host_literal(from_host).find_iter(pattern) {
        if !is_whole_host(pattern, found.start(), found.end()) {
            continue;
        }
        let subdomain = pattern[..found.start()].ends_with('.');
        moved.push_str(&pattern[copied..found.start()]);
        moved.push_str(if subdomain {
            &subdomain_host
        } else {
            &root_host
        });
        copied = found.end();
    }
    moved.push_str(&pattern[copied..]);
    if names_host(&moved, from_host, &to_host) {
        MovedUrlPattern::Unmovable
    } else if moved == pattern {
        MovedUrlPattern::Unchanged
    } else {
        MovedUrlPattern::Moved(moved)
    }
}

/// Matches the regex source of `host` with an optional `www.` before it, case-insensitively: each
/// dot escaped or not, each dash with or without a backslash.
fn host_literal(host: &str) -> regex::Regex {
    let source = host
        .chars()
        .map(|character| match character {
            '.' => r"\\?\.".to_owned(),
            '-' => r"\\?-".to_owned(),
            other => regex::escape(&other.to_string()),
        })
        .collect::<String>();
    regex::Regex::new(&format!(r"(?i)(?:www\\?\.)?{source}"))
        .expect("an escaped host literal is a valid regex")
}

/// Whether `character` can be part of a host label.
fn is_label_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '-'
}

/// Whether the host literal at `start..end` of `pattern` is a whole host name: no label character
/// before it, and neither a label character nor a further label after it.
fn is_whole_host(pattern: &str, start: usize, end: usize) -> bool {
    // A word boundary `\b` before the host is no label character.
    let before = (!pattern[..start].ends_with(r"\b"))
        .then(|| pattern[..start].chars().next_back())
        .flatten();
    let after = pattern[end..].trim_start_matches('\\');
    let further_label = after
        .strip_prefix('.')
        .and_then(|rest| rest.trim_start_matches('\\').chars().next())
        .is_some_and(is_label_character);
    !before.is_some_and(is_label_character)
        && !after.chars().next().is_some_and(is_label_character)
        && !further_label
}

/// Whether `pattern` still names `from_host` after the carry-over to `to_host`: a whole literal of
/// it, or, read without escapes, its first label as a whole label followed by a dot or a bracket,
/// as a host continues, where the new host's first label differs (`old-home[.]example`,
/// `old\-home\.(?:example|test)`); a path segment of the same name (`/old-home/`) is none.
fn names_host(pattern: &str, from_host: &str, to_host: &str) -> bool {
    let whole_literal = host_literal(from_host)
        .find_iter(pattern)
        .any(|found| is_whole_host(pattern, found.start(), found.end()));
    let first_label = |host: &str| host.split('.').next().unwrap_or_default().to_owned();
    let label = first_label(from_host);
    if whole_literal || label == first_label(to_host) {
        return whole_literal;
    }
    let unescaped = pattern
        .replace(r"\b", "")
        .replace('\\', "")
        .to_ascii_lowercase();
    unescaped.match_indices(&label).any(|(start, _)| {
        let end = start + label.len();
        !unescaped[..start]
            .chars()
            .next_back()
            .is_some_and(is_label_character)
            && unescaped[end..].starts_with(['.', '['])
    })
}

/// A domain move as the carry-over applies it: the former host, the new crawl root and the
/// source's stored URLs on the former host, each with the URL it is carried over to.
pub struct CarryOver<'a> {
    pub from_host: &'a str,
    pub new_root: &'a Url,
    pub carried: &'a [(Url, Url)],
}

/// A URL pattern and its exclusion, matched as `matching`, carried over to the new root; `None`
/// when either names the former host in a spelling the carry-over cannot rewrite, does not compile,
/// or does not take each carried URL exactly when the former pattern takes the stored URL it was
/// carried from, in its `www.` or bare spelling, as when the pattern names the former scheme. Only a `FULL_URL_SEARCH` pattern
/// sees the host and scheme; any other matching keeps both as they are.
pub fn moved_pattern_and_exclude(
    pattern: Option<&str>,
    exclude: Option<&str>,
    matching: UrlPatternMatching,
    carry_over: &CarryOver<'_>,
) -> Option<(Option<String>, Option<String>)> {
    let Some(pattern) = pattern else {
        return Some((None, exclude.map(str::to_owned)));
    };
    if !matching.is_full_url_search() {
        return Some((Some(pattern.to_owned()), exclude.map(str::to_owned)));
    }
    let moved =
        |value: &str| match moved_url_pattern(value, carry_over.from_host, carry_over.new_root) {
            MovedUrlPattern::Unchanged => Some(value.to_owned()),
            MovedUrlPattern::Moved(moved) => Some(moved),
            MovedUrlPattern::Unmovable => None,
        };
    let moved_pattern = moved(pattern)?;
    let moved_exclude = match exclude {
        Some(exclude) => Some(moved(exclude)?),
        None => None,
    };
    // Only which page URLs the patterns take is compared, which neither the markup requirement, the
    // product page selector nor the listing-row rule, the same on either host, changes.
    let former =
        ProductUrlPattern::from_stored(Some(pattern), exclude, Some(matching), false, None, None)
            .ok()??;
    let carried = ProductUrlPattern::from_stored(
        Some(&moved_pattern),
        moved_exclude.as_deref(),
        Some(matching),
        false,
        None,
        None,
    )
    .ok()??;
    let takes = |pattern: &ProductUrlPattern, url: &Url| {
        let spellings = CrawledUrl::new(url.clone()).page_spellings();
        pattern.takes_page(spellings.iter().map(Url::as_str))
    };
    // The carry-over unifies the `www.` and bare spellings onto the new root's, so the former
    // pattern takes a stored URL when it takes it in either spelling; only a real difference, such
    // as the scheme, counts.
    let former_takes = |old_url: &Url| {
        [
            carry_over.from_host.to_owned(),
            format!("www.{}", carry_over.from_host),
        ]
        .iter()
        .any(|host| {
            let mut respelled = old_url.clone();
            respelled.set_host(Some(host)).is_ok() && takes(&former, &respelled)
        })
    };
    carry_over
        .carried
        .iter()
        .all(|(old_url, new_url)| former_takes(old_url) == takes(&carried, new_url))
        .then_some((Some(moved_pattern), moved_exclude))
}

/// The candidate of a pending URL pattern review carried over to the new root, so it reads as the
/// carried live pattern and URLs do: the decision's and the live pattern's host literals and the
/// labelled sample URLs on the former host name the new root. `None` when the decision cannot be
/// carried over ([`moved_pattern_and_exclude`]), so it would no longer take the carried URLs as it
/// took them before. A live pattern the carry-over cannot rewrite stays as the live configuration
/// keeps it.
pub fn moved_url_pattern_candidate(
    candidate: &UrlPatternReviewCandidate,
    carry_over: &CarryOver<'_>,
) -> Option<UrlPatternReviewCandidate> {
    let mut moved = candidate.clone();
    if let UrlPatternDecision::Pattern {
        value,
        exclude,
        matching,
        ..
    } = &mut moved.decision
    {
        let (moved_value, moved_exclude) =
            moved_pattern_and_exclude(Some(value), exclude.as_deref(), *matching, carry_over)?;
        *value = moved_value.unwrap_or_default();
        *exclude = moved_exclude;
    }
    if let Some((pattern, exclude)) = moved_pattern_and_exclude(
        candidate.current_pattern.as_deref(),
        candidate.current_exclude.as_deref(),
        candidate.current_matching,
        carry_over,
    ) {
        moved.current_pattern = pattern;
        moved.current_exclude = exclude;
    }
    if let Some(sample_labels) = &mut moved.sample_labels {
        for labelled in &mut sample_labels.labels {
            if let Some(url) = Url::parse(&labelled.url)
                .ok()
                .and_then(|url| moved_url(&url, carry_over.from_host, carry_over.new_root))
            {
                labelled.url = url.to_string();
            }
        }
    }
    Some(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn should_carry_a_url_on_the_former_host_over_to_the_new_roots_origin() {
        let new_root = url("https://www.new-home.example/");

        assert_eq!(
            moved_url(
                &url("https://old-home.example/index.php?ShowBookDetails=7"),
                "old-home.example",
                &new_root
            ),
            Some(url(
                "https://www.new-home.example/index.php?ShowBookDetails=7"
            ))
        );
        assert_eq!(
            moved_url(
                &url("https://elsewhere.example/item"),
                "old-home.example",
                &new_root
            ),
            None
        );
    }

    #[test]
    fn should_carry_a_url_pattern_naming_the_former_host_over_to_the_new_one() {
        let new_root = url("https://www.new-home.example/");
        let moved = |pattern: &str| moved_url_pattern(pattern, "old-home.example", &new_root);

        assert_eq!(
            moved(r"^https://www\.old\-home\.example/item\?id=\d+$"),
            MovedUrlPattern::Moved(r"^https://www\.new\-home\.example/item\?id=\d+$".to_owned())
        );
        assert_eq!(
            moved(r"old-home\.example/item"),
            MovedUrlPattern::Moved(r"www\.new\-home\.example/item".to_owned())
        );
        assert_eq!(
            moved(r"^https://www.Old-Home.example/item"),
            MovedUrlPattern::Moved(r"^https://www\.new\-home\.example/item".to_owned())
        );
        assert_eq!(moved(r"item\?id=\d+"), MovedUrlPattern::Unchanged);
    }

    #[test]
    fn should_leave_a_longer_host_that_contains_the_former_one_alone() {
        let new_root = url("https://www.new-home.example/");
        let moved = |pattern: &str| moved_url_pattern(pattern, "old-home.example", &new_root);

        assert_eq!(
            moved(r"^https://bold\-home\.example/item"),
            MovedUrlPattern::Unchanged
        );
        assert_eq!(
            moved(r"^https://cdn\.old\-home\.example\.org/item"),
            MovedUrlPattern::Unmovable,
            "a longer host naming the former one's label is not rewritten and fails closed"
        );
    }

    #[test]
    fn should_fail_closed_on_a_pattern_naming_the_former_host_in_a_spelling_it_cannot_rewrite() {
        let new_root = url("https://www.new-home.example/");

        assert_eq!(
            moved_url_pattern(
                r"^https://old\-home\.(?:example|test)/item",
                "old-home.example",
                &new_root
            ),
            MovedUrlPattern::Unmovable
        );
    }

    #[test]
    fn should_carry_a_pattern_over_when_only_the_top_level_domain_or_a_prefix_changes() {
        assert_eq!(
            moved_url_pattern(
                r"^https://www\.shop\.de/item",
                "shop.de",
                &url("https://www.shop.com/")
            ),
            MovedUrlPattern::Moved(r"^https://www\.shop\.com/item".to_owned())
        );
        assert_eq!(
            moved_url_pattern(
                r"^https://www\.shop\.de/item",
                "shop.de",
                &url("https://www.myshop.de/")
            ),
            MovedUrlPattern::Moved(r"^https://www\.myshop\.de/item".to_owned())
        );
    }

    #[test]
    fn should_take_the_pattern_over_in_the_new_roots_www_or_bare_spelling() {
        assert_eq!(
            moved_url_pattern(
                r"^https://www\.old\-home\.example/item",
                "old-home.example",
                &url("https://new-home.example/")
            ),
            MovedUrlPattern::Moved(r"^https://new\-home\.example/item".to_owned())
        );
        assert_eq!(
            moved_url_pattern(
                r"^https://old\-home\.example/item",
                "old-home.example",
                &url("https://www.new-home.example/")
            ),
            MovedUrlPattern::Moved(r"^https://www\.new\-home\.example/item".to_owned())
        );
        assert_eq!(
            moved_url_pattern(
                r"^https://cdn\.old\-home\.example/item",
                "old-home.example",
                &url("https://www.new-home.example/")
            ),
            MovedUrlPattern::Moved(r"^https://cdn\.new\-home\.example/item".to_owned()),
            "a subdomain keeps its own label"
        );
    }

    #[test]
    fn should_detect_a_move_only_onto_another_crawl_host() {
        let detected = DetectedDomainMove::of_redirect(
            "www.old-home.example",
            &url("https://www.new-home.example/item?id=1"),
        )
        .unwrap();
        assert_eq!(
            (detected.from_host(), detected.to_host()),
            ("old-home.example", "new-home.example")
        );
        assert_eq!(
            DetectedDomainMove::of_redirect(
                "old-home.example",
                &url("https://www.old-home.example/item")
            ),
            None
        );
    }

    fn carry_over<'a>(new_root: &'a Url, carried: &'a [(Url, Url)]) -> CarryOver<'a> {
        CarryOver {
            from_host: "old-home.example",
            new_root,
            carried,
        }
    }

    /// The stored URLs `paths` on `old_root`, each with its URL on `new_root`.
    fn carried(old_root: &str, new_root: &Url, paths: &[&str]) -> Vec<(Url, Url)> {
        paths
            .iter()
            .map(|path| {
                let old_url = url(&format!("{old_root}{path}"));
                let new_url = moved_url(&old_url, "old-home.example", new_root).unwrap();
                (old_url, new_url)
            })
            .collect()
    }

    fn full_url(pattern: &str, carry_over: &CarryOver<'_>) -> Option<Option<String>> {
        moved_pattern_and_exclude(
            Some(pattern),
            None,
            UrlPatternMatching::FullUrlSearch,
            carry_over,
        )
        .map(|(pattern, _)| pattern)
    }

    #[test]
    fn should_refuse_a_moved_pattern_that_takes_the_carried_urls_otherwise_than_before() {
        let new_root = url("https://new-home.example/");
        let urls = carried("http://old-home.example", &new_root, &["/item/1", "/about"]);
        let carry_over = carry_over(&new_root, &urls);

        assert_eq!(
            full_url(r"^http://old-home\.example/item/", &carry_over),
            None,
            "the carried URLs take the new root's scheme"
        );
        assert_eq!(
            full_url(r"old-home\.example/item/", &carry_over),
            Some(Some(r"new\-home\.example/item/".to_owned()))
        );
        assert_eq!(
            full_url(r"\bold-home\.example/item/", &carry_over),
            Some(Some(r"\bnew\-home\.example/item/".to_owned())),
            "a word boundary before the host is no part of it"
        );
    }

    #[test]
    fn should_carry_a_host_anchored_pattern_when_the_www_spelling_changes() {
        for (old_root, pattern, new_root, moved) in [
            (
                "https://www.old-home.example",
                r"^https://www\.old-home\.example/item/",
                "https://new-home.example/",
                r"^https://new\-home\.example/item/",
            ),
            (
                "https://old-home.example",
                r"^https://old-home\.example/item/",
                "https://www.new-home.example/",
                r"^https://www\.new\-home\.example/item/",
            ),
        ] {
            let new_root = url(new_root);
            let urls = carried(old_root, &new_root, &["/item/1", "/about"]);

            assert_eq!(
                full_url(pattern, &carry_over(&new_root, &urls)),
                Some(Some(moved.to_owned())),
                "{pattern} onto {new_root}"
            );
        }
    }

    #[test]
    fn should_refuse_a_pattern_of_a_tld_move_that_still_names_the_former_tld() {
        let new_root = url("https://old-home.test/");
        let urls = carried("https://old-home.example", &new_root, &["/item/1"]);
        let carry_over = carry_over(&new_root, &urls);

        assert_eq!(full_url(r"old-home[.]example/item/", &carry_over), None);
        assert_eq!(
            full_url(r"old-home\.(?:example|at)/item/", &carry_over),
            None
        );
    }

    #[test]
    fn should_carry_a_pattern_whose_path_repeats_the_former_hosts_first_label() {
        let new_root = url("https://www.my-home.example/");
        let urls = carried(
            "https://www.old-home.example",
            &new_root,
            &["/old-home/1", "/about"],
        );

        assert_eq!(
            full_url(
                r"www\.old-home\.example/old-home/\d+",
                &carry_over(&new_root, &urls)
            ),
            Some(Some(r"www\.my\-home\.example/old-home/\d+".to_owned()))
        );
    }

    fn pattern_candidate(value: &str, current: Option<&str>) -> UrlPatternReviewCandidate {
        UrlPatternReviewCandidate {
            decision: UrlPatternDecision::Pattern {
                value: value.to_owned(),
                exclude: Some(r"old-home\.example/cart".to_owned()),
                matching: UrlPatternMatching::FullUrlSearch,
                requires_product_markup: false,
                listing_rows: None,
                product_page_selector: None,
            },
            current_pattern: current.map(str::to_owned),
            current_exclude: None,
            current_matching: UrlPatternMatching::FullUrlSearch,
            current_requires_product_markup: false,
            current_listing_rows: None,
            current_product_page_selector: None,
            sample_labels: Some(crate::review::model::SampleLabels {
                labelled_at: time::OffsetDateTime::UNIX_EPOCH,
                labels: vec![
                    crate::review::model::sample_labels::LabelledSampleUrl {
                        url: "https://old-home.example/item/1".to_owned(),
                        label: crate::review::model::sample_labels::SampleUrlLabel::Product,
                        reason: "an item".to_owned(),
                    },
                    crate::review::model::sample_labels::LabelledSampleUrl {
                        url: "https://cdn.example/item/1".to_owned(),
                        label: crate::review::model::sample_labels::SampleUrlLabel::Product,
                        reason: "elsewhere".to_owned(),
                    },
                ],
            }),
        }
    }

    #[test]
    fn should_carry_a_pending_url_pattern_candidate_over_to_the_new_root() {
        let new_root = url("https://new-home.example/");

        let moved = moved_url_pattern_candidate(
            &pattern_candidate(r"old-home\.example/item/", Some(r"old-home\.example/item/")),
            &carry_over(&new_root, &[]),
        )
        .unwrap();

        assert_eq!(
            moved.decision,
            UrlPatternDecision::Pattern {
                value: r"new\-home\.example/item/".to_owned(),
                exclude: Some(r"new\-home\.example/cart".to_owned()),
                matching: UrlPatternMatching::FullUrlSearch,
                requires_product_markup: false,
                listing_rows: None,
                product_page_selector: None,
            }
        );
        assert_eq!(
            moved.current_pattern.as_deref(),
            Some(r"new\-home\.example/item/")
        );
        let urls = moved
            .sample_labels
            .unwrap()
            .labels
            .into_iter()
            .map(|labelled| labelled.url)
            .collect::<Vec<_>>();
        assert_eq!(
            urls,
            [
                "https://new-home.example/item/1",
                "https://cdn.example/item/1"
            ]
        );
    }

    #[test]
    fn should_refuse_a_pending_url_pattern_decision_naming_the_former_host_unmovably() {
        let new_root = url("https://new-home.example/");

        assert_eq!(
            moved_url_pattern_candidate(
                &pattern_candidate(r"old-home[.]example/item/", None),
                &carry_over(&new_root, &[]),
            ),
            None
        );
        let unmovable_live = moved_url_pattern_candidate(
            &pattern_candidate("/item/", Some(r"old-home[.]example/item/")),
            &carry_over(&new_root, &[]),
        )
        .unwrap();
        assert_eq!(
            unmovable_live.current_pattern.as_deref(),
            Some(r"old-home[.]example/item/"),
            "a live pattern the carry-over leaves stays as the live configuration keeps it"
        );
    }
}
