//! What the pages of one URL shape led a ListingSource's crawls to, so a crawl visits the shapes
//! that find product pages before those that never do
//! (`docs/crawler/scheduling-and-retries.md#unproductive-url-shapes`).
//!
//! A shop can link the same listing under endlessly many URLs, such as a listing page with an
//! item opened on top whose previous and next links open that item on every other page. Such a
//! crawler trap carries no query string and no signal of its own, so only what its pages lead to
//! tells it apart: its pages link no product page the crawl had not reached another way.

use std::collections::HashMap;
use url::Url;

/// Fewest pages of a shape a ListingSource's crawls must have visited before the shape can count
/// as unproductive, so a few pages that happened to link only reached products demote nothing.
const MIN_JUDGED_PAGES: u32 = 50;

/// A shape is unproductive while fewer than one page in this many of those visited led to a new
/// product page. A trap page that now and then reaches a new product first stays below it.
const PRODUCTIVE_PAGE_SHARE: u32 = 100;

/// Pages a crawl shares among the unproductive shapes it leaves to confirm them itself, when there
/// are too many for [`MIN_JUDGED_PAGES`] of each: a trap split into many shapes, such as a shop's
/// price and type filters on the page of every country, each a shape of its own, would otherwise
/// need more pages than one crawl visits.
const MAX_CONFIRMING_PAGES: u32 = 1_000;

/// Fewest pages of each unproductive shape a crawl confirms the shape by, however many it leaves:
/// a shape whose pages lead to a new product one time in twenty still shows one in ten pages more
/// often than not, while one page would set it aside on next to no evidence.
const MIN_CONFIRMING_PAGES: u32 = 10;

/// Most distinct shapes one crawl records yields for, those it judged most pages of; a shop whose
/// listing URLs carry slugs without digits has a shape per listing, each with too few pages to be
/// judged.
const MAX_RECORDED_SHAPES: usize = 2_000;

/// Longest shape, in bytes, a crawl records yields for. The table keys its rows by the shape, and a
/// key too long for its index would fail the write of every shape the crawl judged; a shop's
/// URLs are far shorter.
const MAX_SHAPE_BYTES: usize = 512;

/// The shape of `url`, the same for the URLs a shop builds from one template: its path with each
/// segment that holds a digit, not counting the hex digits of a percent-escape, replaced by `{n}`
/// when it is a number and `{x}` otherwise, and the names of its query parameters, sorted and
/// generalized the same way. Literal segments are lower-cased, as Spider compares links ignoring
/// case, and kept as the URL escapes them, so a placeholder or a separator never stands for
/// itself. The path ends in a slash whether the URL's does or not, as a shop answers both
/// spellings with one page, redirecting one to the other.
///
/// `/map/africa-20/1472/page-2/` has the shape `/map/{x}/{n}/{x}/`; the listing page
/// `/map/africa-20/page-2/` has another one, `/map/{x}/{x}/`.
pub(crate) fn url_shape(url: &Url) -> String {
    let mut shape: String = url
        .path()
        .split('/')
        .map(generalized_segment)
        .collect::<Vec<_>>()
        .join("/");
    if !shape.ends_with('/') {
        shape.push('/');
    }
    if let Some(query) = url.query().filter(|query| !query.is_empty()) {
        let mut names: Vec<String> = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| generalized_segment(pair.split_once('=').map_or(pair, |(name, _)| name)))
            .collect();
        names.sort();
        names.dedup();
        shape.push('?');
        shape.push_str(&names.join("&"));
    }
    shape
}

fn generalized_segment(segment: &str) -> String {
    if !holds_digit(segment) {
        segment.to_ascii_lowercase()
    } else if segment.bytes().all(|byte| byte.is_ascii_digit()) {
        "{n}".to_owned()
    } else {
        "{x}".to_owned()
    }
}

/// Whether `segment` holds a digit outside its percent-escapes, whose hex digits encode a
/// character such as a slug's umlaut, not a number.
fn holds_digit(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let escaped = byte == b'%'
            && bytes
                .get(index + 1..index + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit));
        if escaped {
            index += 3;
        } else if byte.is_ascii_digit() {
            return true;
        } else {
            index += 1;
        }
    }
    false
}

/// How many pages of each of `shapes` unproductive shapes a crawl must judge from their URLs to
/// confirm them: [`MIN_JUDGED_PAGES`], or for a trap of more shapes an equal share of
/// [`MAX_CONFIRMING_PAGES`], at least [`MIN_CONFIRMING_PAGES`] each.
fn confirming_pages(shapes: usize) -> u32 {
    let shapes = u32::try_from(shapes).unwrap_or(u32::MAX).max(1);
    (MAX_CONFIRMING_PAGES / shapes).clamp(MIN_CONFIRMING_PAGES, MIN_JUDGED_PAGES)
}

/// How many visited pages of one shape a ListingSource's crawls have judged, and how many of them
/// led to a new product page: one the page linked that the ListingSource did not store and the
/// crawl had not found linked before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShapeYield {
    pub pages: u32,
    pub productive_pages: u32,
}

impl ShapeYield {
    /// Whether enough pages of the shape were judged and too few of them led to a new product
    /// page for its URLs to come before any other unvisited URL.
    pub const fn is_unproductive(self) -> bool {
        self.is_unproductive_after(MIN_JUDGED_PAGES)
    }

    /// Whether at least `min_pages` pages of the shape were judged and too few of them led to a
    /// new product page.
    const fn is_unproductive_after(self, min_pages: u32) -> bool {
        self.pages >= min_pages
            && self.productive_pages.saturating_mul(PRODUCTIVE_PAGE_SHARE) < self.pages
    }

    fn record(&mut self, productive: bool) {
        self.pages = self.pages.saturating_add(1);
        if productive {
            self.productive_pages = self.productive_pages.saturating_add(1);
        }
    }
}

/// The yields of a ListingSource's URL shapes: the ones its earlier crawls judged, which order
/// a crawl's unvisited URLs, or the ones one crawl judged, which are added to them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShapeYields {
    shapes: HashMap<String, ShapeYield>,
}

impl ShapeYields {
    /// Whether the URLs of `shape` are unproductive ([`ShapeYield::is_unproductive`]).
    pub fn is_unproductive(&self, shape: &str) -> bool {
        self.shapes
            .get(shape)
            .is_some_and(|yields| yields.is_unproductive())
    }

    /// Whether the pages of `shape` one crawl judged from the URLs of unproductive shapes confirm
    /// it unproductive, when the crawl leaves URLs of `shapes` unproductive shapes: at least
    /// [`confirming_pages`] of them, too few of which led to a new product page.
    pub(crate) fn confirms_unproductive(&self, shape: &str, shapes: usize) -> bool {
        self.shapes
            .get(shape)
            .is_some_and(|yields| yields.is_unproductive_after(confirming_pages(shapes)))
    }

    /// How many pages of `shape` were judged.
    pub(crate) fn judged_pages(&self, shape: &str) -> u32 {
        self.shapes.get(shape).map_or(0, |yields| yields.pages)
    }

    /// Records one visited page of `shape` and whether it led to a new product page; a shape
    /// [too long](MAX_SHAPE_BYTES) is not counted.
    pub(crate) fn record(&mut self, shape: String, productive: bool) {
        if shape.len() <= MAX_SHAPE_BYTES {
            self.shapes.entry(shape).or_default().record(productive);
        }
    }

    /// Keeps the [most shapes a crawl records](MAX_RECORDED_SHAPES), those with the most pages.
    pub(crate) fn keep_busiest(&mut self) {
        if self.shapes.len() <= MAX_RECORDED_SHAPES {
            return;
        }
        let mut by_pages: Vec<(String, ShapeYield)> = self.shapes.drain().collect();
        by_pages.sort_by(|(left_shape, left), (right_shape, right)| {
            right
                .pages
                .cmp(&left.pages)
                .then_with(|| left_shape.cmp(right_shape))
        });
        by_pages.truncate(MAX_RECORDED_SHAPES);
        self.shapes = by_pages.into_iter().collect();
    }

    /// Whether the pages of `shape` led to a new product page at least once in a
    /// [hundred](PRODUCTIVE_PAGE_SHARE), however few were judged: one crawl's evidence that the
    /// shape still leads somewhere.
    pub(crate) fn leads_to_new_products(&self, shape: &str) -> bool {
        self.shapes.get(shape).is_some_and(|yields| {
            yields.productive_pages > 0
                && yields
                    .productive_pages
                    .saturating_mul(PRODUCTIVE_PAGE_SHARE)
                    >= yields.pages
        })
    }

    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.shapes.len()
    }

    /// How many of the shapes are unproductive.
    pub fn unproductive_count(&self) -> usize {
        self.shapes
            .values()
            .filter(|yields| yields.is_unproductive())
            .count()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, ShapeYield)> {
        self.shapes
            .iter()
            .map(|(shape, yields)| (shape.as_str(), *yields))
    }
}

impl FromIterator<(String, ShapeYield)> for ShapeYields {
    fn from_iter<I: IntoIterator<Item = (String, ShapeYield)>>(iter: I) -> Self {
        Self {
            shapes: iter.into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(url: &str) -> String {
        url_shape(&Url::parse(url).unwrap())
    }

    #[test]
    fn should_give_the_urls_of_one_template_one_shape() {
        assert_eq!(
            shape("https://shop.example/map/africa-20/1472/page-2/"),
            "/map/{x}/{n}/{x}/"
        );
        assert_eq!(
            shape("https://shop.example/map/europe-31/88/page-9/"),
            shape("https://shop.example/map/africa-20/1472/page-2/")
        );
    }

    #[test]
    fn should_tell_a_listing_page_from_the_same_page_with_an_item_opened() {
        assert_ne!(
            shape("https://shop.example/map/africa-20/page-2/"),
            shape("https://shop.example/map/africa-20/1472/page-2/")
        );
    }

    /// A shop that links a page without its trailing slash and redirects to it with one: the page
    /// judged and the links found of it are one shape, as they are one page.
    #[test]
    fn should_keep_literal_segments_ignoring_case_and_a_trailing_slash() {
        assert_eq!(shape("https://shop.example/Shop/Maps/"), "/shop/maps/");
        assert_eq!(shape("https://shop.example/shop/maps"), "/shop/maps/");
        assert_eq!(
            shape("https://shop.example/map/a-20/1472/page-2"),
            shape("https://shop.example/map/a-20/1472/page-2/")
        );
        assert_eq!(shape("https://shop.example/"), "/");
    }

    #[test]
    fn should_shape_the_query_by_its_sorted_parameter_names() {
        assert_eq!(
            shape("https://shop.example/list?sort=price&page=2&page=3"),
            "/list/?page&sort"
        );
        assert_eq!(
            shape("https://shop.example/list?page=7&sort=name"),
            shape("https://shop.example/list?sort=price&page=2")
        );
        assert_eq!(shape("https://shop.example/list?"), "/list/");
    }

    /// A query name a shop escapes stays escaped, like a path segment: decoded, `%00` would put a
    /// NUL the database refuses into the shape, and `a%26b` would take the shape of `a&b`.
    #[test]
    fn should_shape_the_query_by_its_names_as_the_url_escapes_them() {
        assert_eq!(shape("https://shop.example/list?%00=1"), "/list/?%00");
        assert_ne!(
            shape("https://shop.example/list?a%26b=1"),
            shape("https://shop.example/list?a=1&b=2")
        );
        assert_eq!(
            shape("https://shop.example/list?Sort=a&page"),
            "/list/?page&sort"
        );
    }

    #[test]
    fn should_never_take_a_brace_in_a_path_for_a_placeholder() {
        assert_eq!(shape("https://shop.example/{n}/"), "/%7bn%7d/");
        assert_ne!(
            shape("https://shop.example/{n}/"),
            shape("https://shop.example/12/")
        );
    }

    /// A German shop's slugs carry umlauts, which the URL percent-encodes with hex digits.
    #[test]
    fn should_not_take_the_escapes_of_a_non_ascii_slug_for_digits() {
        assert_eq!(shape("https://shop.example/möbel/"), "/m%c3%b6bel/");
        assert_eq!(shape("https://shop.example/möbel-12/"), "/{x}/");
        assert_eq!(shape("https://shop.example/100%25/"), "/{x}/");
    }

    fn yields(pages: u32, productive_pages: u32) -> ShapeYield {
        ShapeYield {
            pages,
            productive_pages,
        }
    }

    #[test]
    fn should_judge_a_shape_unproductive_only_after_enough_pages() {
        assert!(!yields(MIN_JUDGED_PAGES - 1, 0).is_unproductive());
        assert!(yields(MIN_JUDGED_PAGES, 0).is_unproductive());
    }

    #[test]
    fn should_keep_a_shape_productive_while_one_page_in_a_hundred_leads_to_a_new_product() {
        assert!(!yields(100, 1).is_unproductive());
        assert!(yields(101, 1).is_unproductive());
        assert!(!yields(60, 1).is_unproductive());
    }

    /// americanmapsandprints.com filters the page of every country by price and type, a shape per
    /// country: a crawl leaving 111 of them confirms each by ten pages, which one crawl visits,
    /// while a trap of few shapes still needs the pages that judge a shape.
    #[test]
    fn should_share_the_confirming_pages_among_the_shapes_of_a_trap_split_into_many() {
        let mut judged = ShapeYields::default();
        for _ in 0..MIN_CONFIRMING_PAGES {
            judged.record("/country/peru/?price&type".to_owned(), false);
        }

        assert!(judged.confirms_unproductive("/country/peru/?price&type", 111));
        assert!(!judged.confirms_unproductive("/country/peru/?price&type", 20));
        assert_eq!(confirming_pages(20), MIN_JUDGED_PAGES);
        assert_eq!(confirming_pages(21), 47);
        assert_eq!(confirming_pages(0), MIN_JUDGED_PAGES);
    }

    #[test]
    fn should_confirm_each_shape_by_at_least_ten_pages_however_many_a_crawl_leaves() {
        let mut judged = ShapeYields::default();
        for _ in 0..MIN_CONFIRMING_PAGES - 1 {
            judged.record("/country/peru/?price&type".to_owned(), false);
        }

        assert_eq!(confirming_pages(5_000), MIN_CONFIRMING_PAGES);
        assert!(!judged.confirms_unproductive("/country/peru/?price&type", 5_000));
    }

    #[test]
    fn should_not_confirm_a_shape_whose_pages_led_to_a_new_product() {
        let mut judged = ShapeYields::default();
        for productive in [true, false, false, false, false, false, false, false, false] {
            judged.record("/country/peru/?price&type".to_owned(), productive);
        }

        assert!(!judged.confirms_unproductive("/country/peru/?price&type", 111));
    }

    #[test]
    fn should_count_pages_and_productive_pages_per_shape() {
        let mut recorded = ShapeYields::default();
        recorded.record("/a/{n}".to_owned(), false);
        recorded.record("/a/{n}".to_owned(), true);
        recorded.record("/b".to_owned(), false);

        let mut counted: Vec<_> = recorded.iter().collect();
        counted.sort_by_key(|(shape, _)| *shape);
        assert_eq!(counted, [("/a/{n}", yields(2, 1)), ("/b", yields(1, 0))]);
    }

    #[test]
    fn should_not_count_a_shape_longer_than_its_table_keeps() {
        let mut recorded = ShapeYields::default();
        recorded.record("/".repeat(MAX_SHAPE_BYTES + 1), false);
        recorded.record("/".repeat(MAX_SHAPE_BYTES), false);

        assert_eq!(recorded.len(), 1);
    }

    /// A shop whose listing pages carry slugs without digits has a shape per listing page, which
    /// its walk from the root judges before the crawl reaches a trap in its frontier.
    #[test]
    fn should_keep_the_shapes_a_crawl_judged_most_pages_of() {
        let mut recorded = ShapeYields::default();
        for index in 0..MAX_RECORDED_SHAPES {
            recorded.record(format!("/artist-{index}/"), false);
        }
        recorded.record("/artist-0/".to_owned(), false);
        for _ in 0..60 {
            recorded.record("/map/{x}/{n}/{x}/".to_owned(), false);
        }

        recorded.keep_busiest();

        assert_eq!(recorded.len(), MAX_RECORDED_SHAPES);
        assert_eq!(
            recorded
                .iter()
                .find(|(shape, _)| *shape == "/map/{x}/{n}/{x}/"),
            Some(("/map/{x}/{n}/{x}/", yields(60, 0)))
        );
        assert_eq!(
            recorded.iter().find(|(shape, _)| *shape == "/artist-0/"),
            Some(("/artist-0/", yields(2, 0)))
        );
    }
}
