//! Whether a product URL shows the same product as another product URL of its ListingSource that
//! carries the identity the URL's page derives
//! (`docs/crawler/scheduling-and-retries.md#captured-identity`). A shop may reuse one identity
//! for different products, such as a stock code after a sale, so a shared identity alone never
//! makes two URLs one product: the crawler retires a URL as the duplicate of another only with
//! one of the signals below, and otherwise parks it in an identity conflict.
//! `tests/fixtures/same_product.json` holds shop-shaped cases the rule must answer as recorded.

use crate::spider::classification::listing_rows::row_key;
use crate::spider::discovery::page_identity::page_identity_evidence;
use crate::spider::utils::url::CrawledUrl;
use regex::regex;
use url::Url;

mod language_codes;
mod language_version;

use language_version::VersionedPage;

/// Query parameters that name the language a page is shown in (`?Sprache=fr`, `?l=en`) when
/// their value is a language tag. They do not tell two products apart, so two URLs that differ
/// only in them, on top of the parameters the crawler never stores
/// (`docs/crawler/networking.md#stored-urls`), name one product. They are not dropped when a URL
/// is stored, since a shop may keep its language versions apart by them.
const LANGUAGE_PARAMETERS: &[&str] = &[
    "lang", "language", "l", "lng", "hl", "locale", "sprache", "langue", "lingua", "idioma", "taal",
];

/// Query parameters that name the list page a product was linked from (`?page=2`) when their
/// value is a number, like the [`LANGUAGE_PARAMETERS`]. A shop that routes its products by one of
/// these names (`index.php?page=item123`, `lot.php?l=55`) keeps them apart by a value that is no
/// page number or language tag.
const PAGER_PARAMETERS: &[&str] = &["page", "pg"];

/// A product URL as the same-product rule compares it.
#[derive(Debug, Clone, Copy)]
pub struct ProductUrlIdentity<'a> {
    pub url: &'a Url,
    /// The identity the URL's listing was captured under, `None` before its first capture.
    pub captured_identity: Option<&'a str>,
    /// The title the URL's last capture recorded, or the scraped one before its first capture.
    pub title: Option<&'a str>,
}

/// The pages a scraped page's `<head>` names as itself in another spelling or language: its
/// canonical link and its `hreflang` alternates, each on the page's own origin and read the way
/// the spider reads them (`docs/crawler/networking.md#canonical-product-urls`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageDeclarations {
    pub canonical_link: Option<Url>,
    pub language_alternates: Vec<Url>,
}

impl PageDeclarations {
    /// What the page `html`, served under `page_url`, declares in its head.
    pub fn of_page(page_url: &Url, html: &str) -> Self {
        let evidence = page_identity_evidence(
            &CrawledUrl::new(page_url.clone()),
            page_url,
            html.as_bytes(),
            |_| true,
        );
        let url = |declared: &CrawledUrl| declared.as_url().clone();
        Self {
            canonical_link: evidence.canonical_link.as_ref().map(url),
            language_alternates: evidence.language_alternates.iter().map(url).collect(),
        }
    }

    /// Whether the head declares no other page: no canonical link and no language alternate.
    pub fn is_empty(&self) -> bool {
        self.canonical_link.is_none() && self.language_alternates.is_empty()
    }

    /// The pages the head declares: its canonical link, then its language alternates.
    pub fn declared_pages(&self) -> Vec<Url> {
        self.canonical_link
            .iter()
            .chain(&self.language_alternates)
            .cloned()
            .collect()
    }

    /// How these declarations name `page`: by the canonical link, or else by a language
    /// alternate, that is its [page spelling](page_spelling). The spelling drops language
    /// parameters and, but on a listing row's item URL, pager parameters, so it judges only a page
    /// already known to carry the declaring page's identity.
    pub fn declaration_of(&self, page: &Url) -> Option<PageDeclaration> {
        let page = page_spelling(page);
        self.declaration_by(|declared| page_spelling(declared) == page)
    }

    /// How these declarations name the page stored as `page`, in either trailing-slash spelling
    /// ([`CrawledUrl::is_same_page`]): by the canonical link, or else by a language alternate.
    /// Unlike [`declaration_of`](Self::declaration_of) it keeps every query parameter, so a page
    /// of another identity is named only by its own URL: `?pg=42` never names `?pg=41`, nor
    /// `?lang=de` `?lang=en`.
    pub fn declaration_naming(&self, page: &Url) -> Option<PageDeclaration> {
        let page = CrawledUrl::new(page.clone());
        self.declaration_by(|declared| CrawledUrl::new(declared.clone()).is_same_page(&page))
    }

    fn declaration_by(&self, names: impl Fn(&Url) -> bool) -> Option<PageDeclaration> {
        if self.canonical_link.as_ref().is_some_and(&names) {
            Some(PageDeclaration::CanonicalLink)
        } else if self.language_alternates.iter().any(names) {
            Some(PageDeclaration::LanguageAlternate)
        } else {
            None
        }
    }

    /// The signal by which these declarations name `carrier` as the declaring page's product.
    fn naming(&self, carrier: &Url) -> Option<SameProductEvidence> {
        self.declaration_of(carrier).map(PageDeclaration::evidence)
    }
}

/// How a page's head names another page as itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageDeclaration {
    /// The page's `<link rel="canonical">`: the page is a copy of the other page.
    CanonicalLink,
    /// One of the page's `hreflang` alternates: the page is a translation of the other page.
    LanguageAlternate,
}

impl PageDeclaration {
    /// How the declaration reads in a message: the declaring page's `canonical link` or one of
    /// its `language alternates`.
    pub fn phrase(self) -> &'static str {
        match self {
            Self::CanonicalLink => "its canonical link",
            Self::LanguageAlternate => "a language alternate",
        }
    }

    /// The same-product signal the declaration is.
    pub fn evidence(self) -> SameProductEvidence {
        match self {
            Self::CanonicalLink => SameProductEvidence::CanonicalLink,
            Self::LanguageAlternate => SameProductEvidence::LanguageAlternate,
        }
    }
}

/// The signal that shows two URLs carrying one identity show one product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameProductEvidence {
    /// The URLs name the same page, apart from a trailing slash, doubled slashes, a language
    /// segment before the path and query parameters that do not identify a product.
    Spelling,
    /// The page's canonical link names the other URL: the shop declares the page a copy of it.
    CanonicalLink,
    /// The page names the other URL among its `hreflang` alternates: the shop declares the page a
    /// translation of it, however the two URLs are spelled (`/fr/mobilier/2030-table-basse…` and
    /// `/en/furniture/2030-rectangular-coffee-table…`).
    LanguageAlternate,
    /// The page identity is a whole path segment or query value of the URL's captured identity,
    /// which a rule read from the page URL (`/ukiyoe_detail.php?print_id=40475` and `40475`).
    IdentityToken,
    /// The URLs name the same page in two language versions: spelled alike, their directories
    /// differ in one language directory, inserted or dropped (`/shop/de/item?id=88` and
    /// `/shop/item?id=88`), or swapped for another directory when the two titles are written in
    /// different writing systems (`/ukiyoe/ukiyoe_detail.php?print_id=24689`, titled in Japanese,
    /// and `/english/ukiyoe_detail.php?print_id=24689`) or one holds the other untranslated, and
    /// the page identity is part of what they share ([`language_version`]).
    LanguageDirectory,
    /// The captured titles are equal and name something ([`title_names_something`]), and
    /// neither URL is a list page ([`is_list_page`]). A missing title shows nothing: a captured
    /// removal clears it.
    Title,
}

impl SameProductEvidence {
    /// The name the log events give the signal.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spelling => "spelling",
            Self::CanonicalLink => "canonical_link",
            Self::LanguageAlternate => "language_alternate",
            Self::IdentityToken => "identity_token",
            Self::LanguageDirectory => "language_directory",
            Self::Title => "title",
        }
    }
}

/// The signal that shows `page`, whose page derives `page_identity` and declares
/// `page_declarations` in its head, and `carrier`, which carries that identity, show one product;
/// `None` when no signal does, and the shared identity alone proves nothing. Spelling is checked
/// first, then what the page declares, the identity token, the language directory and the titles.
pub fn same_product_evidence(
    page: ProductUrlIdentity<'_>,
    page_identity: &str,
    page_declarations: &PageDeclarations,
    carrier: ProductUrlIdentity<'_>,
) -> Option<SameProductEvidence> {
    if product_spelling(page.url) == product_spelling(carrier.url) {
        Some(SameProductEvidence::Spelling)
    } else if let Some(declared) = page_declarations.naming(carrier.url) {
        Some(declared)
    } else if page
        .captured_identity
        .is_some_and(|captured| is_identity_token_of(page_identity, captured))
    {
        Some(SameProductEvidence::IdentityToken)
    } else if language_version::are_language_versions(
        VersionedPage {
            spelling: &page_spelling(page.url),
            title: page.title,
        },
        VersionedPage {
            spelling: &page_spelling(carrier.url),
            title: carrier.title,
        },
        page_identity,
    ) {
        Some(SameProductEvidence::LanguageDirectory)
    } else if titles_agree(page.title, carrier.title)
        && !is_list_page(page.url)
        && !is_list_page(carrier.url)
    {
        Some(SameProductEvidence::Title)
    } else {
        None
    }
}

/// The signal that shows a captured URL whose page derives `page_identity` under unchanged
/// schemas, where its last capture derived another, still shows the product captured under
/// `captured`: the page identity is a token of the captured link ([`is_identity_token_of`]), or
/// the page's title equals the captured one and names something on a URL that is no list page
/// ([`is_list_page`]). Spelling shows nothing for one URL, and a missing title shows nothing, so
/// a page with no signal is taken for another product
/// (`docs/crawler/scheduling-and-retries.md#captured-identity`).
pub fn same_product_after_identity_change(
    captured: ProductUrlIdentity<'_>,
    page_identity: &str,
    page_title: Option<&str>,
) -> Option<SameProductEvidence> {
    if captured
        .captured_identity
        .is_some_and(|identity| is_identity_token_of(page_identity, identity))
    {
        Some(SameProductEvidence::IdentityToken)
    } else if titles_agree(captured.title, page_title) && !is_list_page(captured.url) {
        Some(SameProductEvidence::Title)
    } else {
        None
    }
}

/// Whether `a` and `b` name one page in the spelling two URLs of one product share
/// ([`SameProductEvidence::Spelling`]), whatever identity their pages show.
pub fn are_spellings_of_one_page(a: &Url, b: &Url) -> bool {
    product_spelling(a) == product_spelling(b)
}

/// The spelling of `url` that every other spelling of its page shares, as
/// [`are_spellings_of_one_page`] compares them.
pub fn page_spelling_key(url: &Url) -> String {
    product_spelling(url).into()
}

/// `url` in the spelling two URLs of one product share: its [page spelling](page_spelling)
/// without a locale before its path ([`language_codes::is_locale`]): `/en/x`, `/eng/x`,
/// `/de-at/x` and `/x` are one spelling, `/art/x` and `/x` are not.
fn product_spelling(url: &Url) -> Url {
    let mut spelling = page_spelling(url);
    let unprefixed = spelling
        .path()
        .trim_start_matches('/')
        .split_once('/')
        .filter(|(first, rest)| !rest.is_empty() && language_codes::is_locale(first))
        .map(|(_, rest)| format!("/{rest}"));
    if let Some(path) = unprefixed {
        spelling.set_path(&path);
    }
    spelling
}

/// `url` in the spelling of the page it names: the [stored spelling](CrawledUrl) without a
/// trailing slash, doubled slashes in its path collapsed and without language and pager
/// parameters ([`is_language_parameter`], [`is_pager_parameter`]). A listing row's item URL keeps
/// its pager parameters but `page=1`, which names the listing's first page as no parameter does:
/// they name the listing page the row is taken from, so the rows one key names on two pages of a
/// listing are two items.
fn page_spelling(url: &Url) -> Url {
    let spelling = collapsed(url).page_spelling();
    if row_key(url).is_some() {
        without_parameters(spelling, |pair| {
            is_language_parameter(pair) || (is_pager_parameter(pair) && pair.ends_with("=1"))
        })
    } else {
        without_parameters(spelling, |pair| {
            is_language_parameter(pair) || is_pager_parameter(pair)
        })
    }
}

/// The [stored spelling](CrawledUrl) of `url` with doubled slashes in its path collapsed.
fn collapsed(url: &Url) -> CrawledUrl {
    let mut collapsed = CrawledUrl::new(url.clone()).as_url().clone();
    let path = collapse_slashes(collapsed.path());
    collapsed.set_path(&path);
    CrawledUrl::new(collapsed)
}

/// `spelling` without the query parameters `noise` takes.
fn without_parameters(mut spelling: Url, noise: impl Fn(&str) -> bool) -> Url {
    let kept = spelling.query().map(|query| {
        query
            .split('&')
            .filter(|pair| !noise(pair))
            .collect::<Vec<_>>()
            .join("&")
    });
    spelling.set_query(kept.as_deref().filter(|query| !query.is_empty()));
    spelling
}

fn collapse_slashes(path: &str) -> String {
    let mut collapsed = String::with_capacity(path.len());
    for character in path.chars() {
        if !(character == '/' && collapsed.ends_with('/')) {
            collapsed.push(character);
        }
    }
    collapsed
}

/// Whether the query `pair` names a language, such as `lang=en`, which a page's other language
/// versions vary.
fn is_language_parameter(pair: &str) -> bool {
    pair.split_once('=').is_some_and(|(name, value)| {
        is_named(name, LANGUAGE_PARAMETERS)
            && regex!(r"^[A-Za-z]{2,3}(?:[-_][A-Za-z0-9]{2,4})?$").is_match(value)
    })
}

/// Whether the query `pair` numbers a list page, such as `page=2`, which a product page linked
/// from several list pages varies.
fn is_pager_parameter(pair: &str) -> bool {
    pair.split_once('=').is_some_and(|(name, value)| {
        is_named(name, PAGER_PARAMETERS)
            && !value.is_empty()
            && value.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn is_named(name: &str, names: &[&str]) -> bool {
    names.iter().any(|noise| name.eq_ignore_ascii_case(noise))
}

/// Whether `identity` is a whole path segment or a whole query value of `captured`, a captured
/// identity a rule read from a link or path (one that starts with `/`, `http://` or `https://`).
/// Only whole tokens count: `5` is no token of `?id=15`.
fn is_identity_token_of(identity: &str, captured: &str) -> bool {
    let link = regex!(r"(?i)^(?:https?://[^/?#]*)?(/[^?#]*)?(?:\?([^#]*))?");
    if identity.is_empty()
        || identity == captured
        || !regex!(r"(?i)^(?:/|https?://)").is_match(captured)
    {
        return false;
    }
    let Some(parts) = link.captures(captured) else {
        return false;
    };
    let in_path = parts
        .get(1)
        .is_some_and(|path| path.as_str().split('/').any(|segment| segment == identity));
    let in_query = parts.get(2).is_some_and(|query| {
        query
            .as_str()
            .split('&')
            .filter_map(|pair| pair.split_once('=').map(|(_, value)| value))
            .any(|value| value == identity)
    });
    in_path || in_query
}

/// Whether two captured titles agree: both are known, equal and name something.
fn titles_agree(title: Option<&str>, other: Option<&str>) -> bool {
    title
        .zip(other)
        .is_some_and(|(title, other)| title == other && title_names_something(title))
}

/// Whether a title has a character other than an ASCII digit, ASCII punctuation or ASCII
/// whitespace. A bare year or number (Gillmark's maps are titled `1893`) is shared by many
/// products of a shop, so two such titles being equal shows nothing.
fn title_names_something(title: &str) -> bool {
    title.chars().any(|character| {
        !(character.is_ascii_digit()
            || character.is_ascii_punctuation()
            || character == ' '
            || ('\t'..='\r').contains(&character))
    })
}

/// Whether `url`'s path is that of a numbered list page (`/page-5/`, `/page/5`, `/seite-2`).
/// Such a page shows one of its listed products first, so a schema derives that product's
/// identity and title from it; its title says nothing about it being that product.
fn is_list_page(url: &Url) -> bool {
    regex!(r"(?i)/(?:page|seite|pagina)(?:[-_]?|/)[0-9]+(?:/|$)").is_match(url.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity<'a>(
        url: &'a Url,
        captured: Option<&'a str>,
        title: Option<&'a str>,
    ) -> ProductUrlIdentity<'a> {
        ProductUrlIdentity {
            url,
            captured_identity: captured,
            title,
        }
    }

    fn evidence(
        url: &str,
        captured: Option<&str>,
        title: Option<&str>,
        page_identity: &str,
        carrier_url: &str,
        carrier_title: Option<&str>,
    ) -> Option<SameProductEvidence> {
        let url = Url::parse(url).unwrap();
        let carrier_url = Url::parse(carrier_url).unwrap();
        same_product_evidence(
            identity(&url, captured, title),
            page_identity,
            &PageDeclarations::default(),
            identity(&carrier_url, Some(page_identity), carrier_title),
        )
    }

    #[rstest::rstest]
    #[case::trailing_slash(
        "https://shop.example/products/vase/",
        "https://shop.example/products/vase"
    )]
    #[case::doubled_slashes(
        "https://shop.example/products//vase",
        "https://shop.example/products/vase/"
    )]
    #[case::tracking(
        "https://shop.example/products/vase?utm_source=mail&fbclid=1",
        "https://shop.example/products/vase"
    )]
    #[case::session_and_sort(
        "https://shop.example/item.php?id=7&osCsid=a1&sort=price",
        "https://shop.example/item.php?id=7"
    )]
    #[case::language_parameter(
        "https://www.wieland.example/artikel.php?id=5&Sprache=fr",
        "https://www.wieland.example/artikel.php?id=5&Sprache=de"
    )]
    #[case::short_language_parameter(
        "https://w-k.example/werk/12?l=en",
        "https://w-k.example/werk/12"
    )]
    #[case::language_segment(
        "https://hart.example/nl/products/vase",
        "https://hart.example/en/products/vase/"
    )]
    #[case::pager(
        "https://shop.example/view?p_idx=7&page=2",
        "https://shop.example/view?p_idx=7"
    )]
    #[case::row_on_a_listing_first_page(
        "https://shop.example/silber/?page=1&aura-row=99b73cf",
        "https://shop.example/silber/?aura-row=99b73cf"
    )]
    #[case::language_tag_with_region(
        "https://shop.example/item.php?id=7&lang=en-GB",
        "https://shop.example/item.php?id=7&lang=de"
    )]
    fn should_take_two_spellings_of_one_page_for_one_product(
        #[case] url: &str,
        #[case] carrier: &str,
    ) {
        assert_eq!(
            evidence(url, Some("A"), Some("Vase"), "B", carrier, Some("Vaas")),
            Some(SameProductEvidence::Spelling)
        );
    }

    /// A shop names its language and regional versions by standard codes before the path.
    #[rstest::rstest]
    #[case::three_letter_languages(
        "https://shop.example/eng/products/vase",
        "https://shop.example/ita/products/vase"
    )]
    #[case::bibliographic_language(
        "https://shop.example/ger/products/vase",
        "https://shop.example/products/vase"
    )]
    #[case::countries(
        "https://shop.example/us/products/vase",
        "https://shop.example/gb/products/vase"
    )]
    #[case::language_with_region(
        "https://shop.example/de-at/products/vase",
        "https://shop.example/products/vase"
    )]
    #[case::country_with_language(
        "https://shop.example/us-en/products/vase",
        "https://shop.example/fr-fr/products/vase"
    )]
    fn should_take_a_locale_before_the_path_for_one_spelling(
        #[case] url: &str,
        #[case] carrier: &str,
    ) {
        assert_eq!(
            evidence(url, Some("A"), Some("Vase"), "B", carrier, Some("Vaas")),
            Some(SameProductEvidence::Spelling)
        );
    }

    /// Two or three letters that name no language or country are a section of the shop, which may
    /// number its products on its own: Vinterior's `/art/` is no language.
    #[rstest::rstest]
    #[case::two_sections(
        "https://shop.example/art/item.php?id=5",
        "https://shop.example/map/item.php?id=5"
    )]
    #[case::section_and_none(
        "https://www.vinterior.example/art/period/1700s",
        "https://www.vinterior.example/period/1700s"
    )]
    #[case::words(
        "https://shop.example/new/products/vase",
        "https://shop.example/old/products/vase"
    )]
    fn should_not_take_a_short_section_for_a_locale(#[case] url: &str, #[case] carrier: &str) {
        assert_eq!(
            evidence(url, Some("A"), Some("Vase"), "B", carrier, Some("Dish")),
            None
        );
    }

    #[rstest::rstest]
    #[case::other_path(
        "https://shop.example/products/vase",
        "https://shop.example/products/dish"
    )]
    #[case::other_query_value(
        "https://shop.example/item.php?id=7",
        "https://shop.example/item.php?id=8"
    )]
    #[case::other_host(
        "https://shop.example/products/vase",
        "https://other.example/products/vase"
    )]
    #[case::page_parameter_naming_a_product(
        "https://shop.example/index.php?page=item123",
        "https://shop.example/index.php?page=item456"
    )]
    #[case::language_name_with_a_lot_number(
        "https://auction.example/lot.php?l=55",
        "https://auction.example/lot.php?l=56"
    )]
    #[case::rows_of_two_pager_pages(
        "https://shop.example/silber/?page=2&aura-row=99b73cf",
        "https://shop.example/silber/?aura-row=99b73cf"
    )]
    fn should_not_take_other_pages_for_one_spelling(#[case] url: &str, #[case] carrier: &str) {
        assert_eq!(
            evidence(url, Some("A"), Some("Vase"), "B", carrier, Some("Dish")),
            None
        );
    }

    /// Hara Shobo captured its prints under the page path and now derives the print number.
    #[rstest::rstest]
    #[case::query_value("/ukiyoe/ukiyoe_detail.php?print_id=40475", "40475")]
    #[case::absolute_url(
        "https://hara.example/ukiyoe/ukiyoe_detail.php?print_id=40475&s=1",
        "40475"
    )]
    #[case::path_segment("/prints/40475/hiroshige", "40475")]
    fn should_take_a_page_identity_read_from_the_captured_link_for_one_product(
        #[case] captured: &str,
        #[case] page_identity: &str,
    ) {
        assert_eq!(
            evidence(
                "https://hara.example/ukiyoe/ukiyoe_detail.php?print_id=40475",
                Some(captured),
                Some("Hiroshige, Tokaido"),
                page_identity,
                "https://hara.example/print/40475",
                Some("Hiroshige: Tokaido station"),
            ),
            Some(SameProductEvidence::IdentityToken)
        );
    }

    #[rstest::rstest]
    #[case::part_of_a_value("/ukiyoe/ukiyoe_detail.php?print_id=15", "5")]
    #[case::part_of_a_segment("/prints/40475-hiroshige", "40475")]
    #[case::code_not_a_link("C327/5", "5")]
    #[case::query_name_not_value("/detail.php?40475=1", "40475")]
    fn should_take_only_whole_tokens_of_a_captured_link(
        #[case] captured: &str,
        #[case] page_identity: &str,
    ) {
        assert_eq!(
            evidence(
                "https://hara.example/a",
                Some(captured),
                Some("Hiroshige"),
                page_identity,
                "https://hara.example/b",
                Some("Hokusai"),
            ),
            None
        );
    }

    #[test]
    fn should_take_equal_titles_for_one_product() {
        assert_eq!(
            evidence(
                "https://shop.example/product/3051/oak-chest-1/",
                Some("#3051"),
                Some("Oak chest"),
                "#3051",
                "https://shop.example/product/3051/oak-chest/",
                Some("Oak chest"),
            ),
            Some(SameProductEvidence::Title)
        );
    }

    /// A captured removal clears a URL's title: a product that moved from `/a` (now gone) to
    /// `/b` is no evidence of one product with the page it left, nor is a capture without a title.
    #[rstest::rstest]
    #[case::carrier_untitled(Some("Oak chest"), None)]
    #[case::page_untitled(None, Some("Oak chest"))]
    #[case::both_untitled(None, None)]
    fn should_take_no_missing_title_for_evidence(
        #[case] title: Option<&str>,
        #[case] carrier_title: Option<&str>,
    ) {
        assert_eq!(
            evidence(
                "https://shop.example/products/b",
                Some("#3051"),
                title,
                "#3051",
                "https://shop.example/products/a",
                carrier_title,
            ),
            None
        );
    }

    /// Gillmark captured numbered list pages under the identity of the product each listed
    /// first, and titles its maps with bare years: neither a list page nor an equal year shows
    /// that two URLs are one product, in either direction.
    #[rstest::rstest]
    #[case::list_page_carrier_with_equal_years(
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/",
        Some("1893"),
        "https://www.gillmark.example/map/asia-210/page-5/",
        Some("1893")
    )]
    #[case::list_page_retiree_with_equal_years(
        "https://www.gillmark.example/map/asia-210/page-5/",
        Some("1893"),
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/",
        Some("1893")
    )]
    #[case::list_page_carrier_with_equal_titles(
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/",
        Some("European Russia, Johnston"),
        "https://www.gillmark.example/map/asia-210/page-5/",
        Some("European Russia, Johnston")
    )]
    #[case::list_page_carrier_untitled(
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/",
        Some("1893"),
        "https://www.gillmark.example/map/asia-210/page-5/",
        None
    )]
    #[case::list_page_retiree_untitled(
        "https://www.gillmark.example/map/asia-210/page/5",
        None,
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/",
        Some("1893")
    )]
    #[case::equal_years_on_two_product_pages(
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/",
        Some("1893"),
        "https://www.gillmark.example/map/asia-210/siberia-stieler-9301/",
        Some("1893")
    )]
    #[case::equal_numbers_and_punctuation(
        "https://shop.example/products/lot-17",
        Some("1882 / 3 (2)"),
        "https://shop.example/products/lot-18",
        Some("1882 / 3 (2)")
    )]
    fn should_find_no_title_evidence_on_a_list_page_or_in_a_bare_year(
        #[case] url: &str,
        #[case] title: Option<&str>,
        #[case] carrier_url: &str,
        #[case] carrier_title: Option<&str>,
    ) {
        assert_eq!(
            evidence(url, Some("9282"), title, "9282", carrier_url, carrier_title),
            None
        );
    }

    /// The list page guard and the bare-year guard hold back the title only: a spelling of the
    /// same page, such as Gillmark's English version, is still one product.
    #[rstest::rstest]
    #[case::language_parameter(
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/?l=en",
        "https://www.gillmark.example/map/asia-210/european-russia-johnston-9282/"
    )]
    #[case::language_segment(
        "https://www.gillmark.example/de/map/asia-210/european-russia-johnston-9282/",
        "https://www.gillmark.example/en/map/asia-210/european-russia-johnston-9282"
    )]
    fn should_still_take_a_translation_with_a_bare_year_title_for_one_product(
        #[case] url: &str,
        #[case] carrier_url: &str,
    ) {
        assert_eq!(
            evidence(
                url,
                Some("9282"),
                Some("1893"),
                "9282",
                carrier_url,
                Some("1893")
            ),
            Some(SameProductEvidence::Spelling)
        );
    }

    #[rstest::rstest]
    #[case::hyphen("/map/asia-210/page-5/")]
    #[case::underscore("/catalogue/page_12")]
    #[case::joined("/books/page3")]
    #[case::segment("/category/prints/page/2/")]
    #[case::german("/kategorie/grafik/seite-4/")]
    #[case::upper_case("/Shop/Page-7")]
    fn should_take_a_numbered_page_for_a_list_page(#[case] path: &str) {
        assert!(is_list_page(
            &Url::parse("https://shop.example")
                .unwrap()
                .join(path)
                .unwrap()
        ));
    }

    #[rstest::rstest]
    #[case::product_slug("/map/asia-210/european-russia-johnston-9282/")]
    #[case::number_inside_slug("/products/page-5-of-the-book-of-hours")]
    #[case::word_ending_in_page("/homepage-5/")]
    #[case::pager_parameter("/view?p_idx=7&page=2")]
    fn should_not_take_a_product_page_for_a_list_page(#[case] path: &str) {
        assert!(!is_list_page(
            &Url::parse("https://shop.example")
                .unwrap()
                .join(path)
                .unwrap()
        ));
    }

    #[rstest::rstest]
    #[case::words("June 1971", true)]
    #[case::code("C327", true)]
    #[case::non_ascii_letters("浮世絵 1850", true)]
    #[case::year("1893", false)]
    #[case::numbers_and_punctuation("No. 1882 / 3", true)]
    #[case::digits_and_punctuation("1882 / 3 (2)", false)]
    fn should_tell_whether_a_title_names_something(#[case] title: &str, #[case] names: bool) {
        assert_eq!(title_names_something(title), names);
    }

    /// Gillmark's page 14 was captured as May 1971 and now derives June 1971's identity; HaresFur
    /// reused the stock code `C327` for another piece, also when both pieces are titled by their
    /// year alone: neither is the carrier's product.
    #[rstest::rstest]
    #[case::gillmark(
        "https://www.gillmark.example/book/hertfordshire-countryside-238/page-14/",
        "5168",
        "May 1971",
        "5169",
        "https://www.gillmark.example/book/hertfordshire-countryside-238/june-1971-5169/",
        "June 1971"
    )]
    #[case::reused_stock_code(
        "https://haresfur.example/products/stig-lindberg-faience-dish",
        "C327",
        "Stig Lindberg Faience dish",
        "C327",
        "https://haresfur.example/products/rolf-palm-stoneware-vase",
        "Rolf Palm stoneware vase"
    )]
    #[case::reused_stock_code_with_bare_number_titles(
        "https://haresfur.example/products/c327-2",
        "C327",
        "1962",
        "C327",
        "https://haresfur.example/products/c327",
        "1962"
    )]
    fn should_find_no_evidence_for_another_product_under_a_shared_identity(
        #[case] url: &str,
        #[case] captured: &str,
        #[case] title: &str,
        #[case] page_identity: &str,
        #[case] carrier_url: &str,
        #[case] carrier_title: &str,
    ) {
        assert_eq!(
            evidence(
                url,
                Some(captured),
                Some(title),
                page_identity,
                carrier_url,
                Some(carrier_title)
            ),
            None
        );
    }

    /// The rows `tests/fixtures/same_product.json` holds.
    #[derive(serde::Deserialize)]
    struct FixtureRow {
        path: String,
        captured: String,
        page_identity: String,
        title: Option<String>,
        expected: String,
        evidence: Option<String>,
    }

    #[derive(serde::Deserialize)]
    struct FixtureGroup {
        name: String,
        rows: Vec<FixtureRow>,
    }

    #[derive(serde::Deserialize)]
    struct Fixtures {
        groups: Vec<FixtureGroup>,
    }

    /// Each row that is no survivor is retired with the recorded evidence, or kept without any,
    /// when judged against the survivor that carries its page identity.
    #[test]
    fn should_answer_the_recorded_same_product_cases() {
        let fixtures: Fixtures =
            serde_json::from_str(include_str!("../../tests/fixtures/same_product.json")).unwrap();
        let root = Url::parse("https://www.shop.example.com/").unwrap();
        let mut checked = 0;
        for group in &fixtures.groups {
            for row in group.rows.iter().filter(|row| row.expected != "survivor") {
                let carrier = group
                    .rows
                    .iter()
                    .find(|carrier| {
                        carrier.expected == "survivor" && carrier.captured == row.page_identity
                    })
                    .unwrap_or_else(|| {
                        panic!("{}: no survivor carries {}", group.name, row.page_identity)
                    });
                let url = root.join(&row.path).unwrap();
                let carrier_url = root.join(&carrier.path).unwrap();

                let found = same_product_evidence(
                    identity(&url, Some(&row.captured), row.title.as_deref()),
                    &row.page_identity,
                    &PageDeclarations::default(),
                    identity(
                        &carrier_url,
                        Some(&carrier.captured),
                        carrier.title.as_deref(),
                    ),
                );

                assert_eq!(
                    found.map(SameProductEvidence::as_str),
                    row.evidence.as_deref(),
                    "{}: {}",
                    group.name,
                    row.path
                );
                assert_eq!(
                    found.is_some(),
                    row.expected == "retire",
                    "{}: {}",
                    group.name,
                    row.path
                );
                checked += 1;
            }
        }
        assert!(checked >= 10);
    }

    /// What a shop's page declares in its head, as minimal heads modelled on the conflicts of
    /// #3238: each page derives the identity its carrier carries, and the URLs share no spelling.
    mod declared_pages {
        use super::*;

        /// The evidence `page`, whose head is `head` and whose title is `title`, shows against
        /// `carrier`, titled `carrier_title`, under the shared identity `identity`.
        fn declared_evidence(
            (page, title, head): (&str, &str, &str),
            identity: &str,
            (carrier, carrier_title): (&str, &str),
        ) -> Option<SameProductEvidence> {
            let page = Url::parse(page).unwrap();
            let carrier = Url::parse(carrier).unwrap();
            let html = format!("<!doctype html><html><head>{head}</head><body></body></html>");
            same_product_evidence(
                ProductUrlIdentity {
                    url: &page,
                    captured_identity: None,
                    title: Some(title),
                },
                identity,
                &PageDeclarations::of_page(&page, &html),
                ProductUrlIdentity {
                    url: &carrier,
                    captured_identity: Some(identity),
                    title: Some(carrier_title),
                },
            )
        }

        /// tesorosdelayer.com names its versions by `esp`, `fra` and `ing`, which are no ISO
        /// codes; moinat.ch and galerie44.com translate the slug and the category; ohya-shobo.com
        /// titles both versions in Japanese; antiqueskishop.com links its English version
        /// without a language segment and as `x-default`.
        #[rstest::rstest]
        #[case::non_iso_language_directories(
            (
                "https://www.tesoros.example/fra/lote.php?id=83133",
                "Carte postale ancienne de Cordoue",
                r#"<link rel="alternate" hreflang="es" href="https://www.tesoros.example/esp/lote.php?id=83133">
                   <link rel="alternate" hreflang="en" href="/ing/lote.php?id=83133">
                   <link rel="alternate" hreflang="fr" href="/fra/lote.php?id=83133">"#,
            ),
            "83133",
            ("https://www.tesoros.example/esp/lote.php?id=83133", "Antigua foto postal de Córdoba")
        )]
        #[case::translated_slug_and_category(
            (
                "https://www.moinat.example/en/bells/8521-bronze-bell-with-neuchatel-flag.html",
                "Bronze bell with Neuchâtel flag",
                r#"<link rel="canonical" href="https://www.moinat.example/en/bells/8521-bronze-bell-with-neuchatel-flag.html">
                   <link rel="alternate" hreflang="fr" href="https://www.moinat.example/fr/cloches/8521-cloche-en-bronze-avec-drapeau-de-neuchatel.html">
                   <link rel="alternate" hreflang="de" href="https://www.moinat.example/de/glocken/8521-bronzeglocke-mit-neuenburger-flagge.html">"#,
            ),
            "8521",
            (
                "https://www.moinat.example/fr/cloches/8521-cloche-en-bronze-avec-drapeau-de-neuchatel.html",
                "Cloche en bronze avec drapeau de Neuchâtel"
            )
        )]
        #[case::translated_slug_with_a_trailing_number(
            (
                "https://www.filmposter.example/en/the-secret-of-the-black-falcon-german-movie-poster-10764.html",
                "The Secret of the Black Falcon original release German movie poster",
                r#"<link rel="alternate" hreflang="de" href="/de/der-schwarze-brigant-originales-deutsches-filmplakat-10764.html">
                   <link rel="alternate" hreflang="en" href="/en/the-secret-of-the-black-falcon-german-movie-poster-10764.html">"#,
            ),
            "10764",
            (
                "https://www.filmposter.example/de/der-schwarze-brigant-originales-deutsches-filmplakat-10764.html",
                "Der schwarze Brigant originales deutsches Filmplakat"
            )
        )]
        #[case::translated_category_with_a_leading_number(
            (
                "https://www.elbe.example/fr/affiches-publicitaires-vintage/1585-affiche-ancienne-pascarel-1980.html",
                "Affiche ancienne de publicité de Pascarel 1980",
                r#"<link rel="alternate" hreflang="en-us" href="https://www.elbe.example/en/advertisements/1585-vintage-advertising-poster-pascarel-1980.html">"#,
            ),
            "1585",
            (
                "https://www.elbe.example/en/advertisements/1585-vintage-advertising-poster-pascarel-1980.html",
                "Vintage advertising poster by Pascarel 1980"
            )
        )]
        #[case::region_subtag(
            (
                "https://www.galerie44.example/fr/mobilier/2030-table-basse-rectangulaire.html",
                "Table basse rectangulaire bois et cuir tendu",
                r#"<link rel="alternate" href="https://www.galerie44.example/en/furniture/2030-rectangular-coffee-table.html" hreflang="en-us">"#,
            ),
            "2030",
            (
                "https://www.galerie44.example/en/furniture/2030-rectangular-coffee-table.html",
                "Rectangular coffee table in wood and stretched leather"
            )
        )]
        #[case::language_named_in_words_with_titles_in_one_script(
            (
                "https://www.ohya.example/english/detail.php?id=839",
                "黄帝内経素問霊枢 | Ohya Shobo",
                r#"<link rel="canonical" href="https://www.ohya.example/english/detail.php?id=839">
                   <link rel="alternate" hreflang="en" href="https://www.ohya.example/english/detail.php?id=839">
                   <link rel="alternate" hreflang="ja" href="https://www.ohya.example/detail.php?id=839">"#,
            ),
            "839",
            ("https://www.ohya.example/detail.php?id=839", "「黄帝内経素問霊枢」")
        )]
        #[case::x_default_with_a_trailing_slash(
            (
                "https://skis.example/fr/accueil/676-les-diablerets-impression",
                "LES DIABLERETS (Impression)",
                r#"<link rel="alternate" href="https://skis.example/home/676--poster-vintage-ski-les-diablerets/" hreflang="x-default">"#,
            ),
            "676",
            ("https://skis.example/home/676--poster-vintage-ski-les-diablerets", "LES DIABLERETS (Print)")
        )]
        fn should_take_a_page_that_names_the_carrier_as_its_alternate_for_one_product(
            #[case] page: (&str, &str, &str),
            #[case] identity: &str,
            #[case] carrier: (&str, &str),
        ) {
            assert_eq!(
                declared_evidence(page, identity, carrier),
                Some(SameProductEvidence::LanguageAlternate)
            );
        }

        /// A shop that serves one product under parameters the crawler keeps (`cPath`) names
        /// the parameterless page as canonical.
        #[test]
        fn should_take_a_page_whose_canonical_link_names_the_carrier_for_one_product() {
            assert_eq!(
                declared_evidence(
                    (
                        "https://www.shikra.example/product_info.php?language=en&products_id=6363&cPath=2_11_134",
                        "Terracotta figure - Zigua - Tanzania",
                        r#"<link rel="canonical" href="https://www.shikra.example/product_info.php?products_id=6363">"#,
                    ),
                    "product_6363",
                    (
                        "https://www.shikra.example/product_info.php?products_id=6363",
                        "Terrakottafigur - Zigua - Tansania"
                    ),
                ),
                Some(SameProductEvidence::CanonicalLink)
            );
        }

        /// dg.de and artifiche.com name no translation in their heads; another shop names an
        /// alternate of the page that is a different product than the carrier, or names the
        /// carrier on another host or scheme, which the crawler never reads as the page's own.
        #[rstest::rstest]
        #[case::canonical_link_to_itself_only(
            (
                "https://www.dg.example/en/edgedweapons/hirschfanger/deluxe-hunting-cutlass-1254",
                "Deluxe Hunting Cutlass",
                r#"<link rel="canonical" href="https://www.dg.example/en/edgedweapons/hirschfanger/deluxe-hunting-cutlass-1254">"#,
            ),
            ("https://www.dg.example/de/blankwaffen/hirschfaengers/djv-hirschfaenger-1254", "DJV Hirschfänger")
        )]
        #[case::no_declarations(
            (
                "https://artifiche.example/product/chexbres-le-balcon-du-leman-suisse/",
                "CHEXBRES – Le balcon du Léman – Suisse",
                "<title>CHEXBRES</title>",
            ),
            ("https://artifiche.example/en/product/chexbres-le-balcon-du-leman/", "CHEXBRES – Le balcon du Léman")
        )]
        #[case::alternate_naming_another_product(
            (
                "https://haresfur.example/fr/products/stig-lindberg-faience-dish",
                "Plat en faïence Stig Lindberg",
                r#"<link rel="alternate" hreflang="en" href="https://haresfur.example/products/stig-lindberg-faience-dish">"#,
            ),
            ("https://haresfur.example/products/rolf-palm-stoneware-vase", "Rolf Palm stoneware vase")
        )]
        #[case::canonical_link_naming_another_product(
            (
                "https://haresfur.example/products/c327-2",
                "Stig Lindberg Faience dish",
                r#"<link rel="canonical" href="https://haresfur.example/products/c327-2">
                   <link rel="alternate" hreflang="x-default" href="https://haresfur.example/products/c327-2">"#,
            ),
            ("https://haresfur.example/products/c327", "Rolf Palm stoneware vase")
        )]
        #[case::alternate_on_another_host(
            (
                "https://shop.example/fr/vase-88",
                "Vase céladon",
                r#"<link rel="alternate" hreflang="en" href="https://other.example/en/vase-88">"#,
            ),
            ("https://other.example/en/vase-88", "Celadon vase")
        )]
        #[case::canonical_link_over_http(
            (
                "https://placart.example/produkt/original-plakat-hockenheim/",
                "Preis von Hockenheim",
                r#"<link rel="canonical" href="http://placart.example/en/product/original-race-poster-hockenheim/">"#,
            ),
            ("https://placart.example/en/product/original-race-poster-hockenheim/", "Price of Hockenheim")
        )]
        #[case::alternate_that_is_no_hreflang_link(
            (
                "https://shop.example/vases/vase-celadon-88",
                "Vase céladon",
                r#"<link rel="alternate" type="application/rss+xml" href="https://shop.example/celadon-vase-88">"#,
            ),
            ("https://shop.example/celadon-vase-88", "Celadon vase")
        )]
        fn should_find_no_declared_evidence_when_the_page_names_no_carrier(
            #[case] page: (&str, &str, &str),
            #[case] carrier: (&str, &str),
        ) {
            assert_eq!(declared_evidence(page, "88", carrier), None);
        }

        /// The URL rules stay as strict with a head as without one: origin categories and a
        /// reused stock code that no head links are still no evidence.
        #[rstest::rstest]
        #[case::origin_categories(
            ("https://shop.example/chinese/item.php?id=12", "Famille rose vase", "<title>Vase</title>"),
            ("https://shop.example/japanese/item.php?id=12", "Imari dish")
        )]
        #[case::reused_stock_code(
            (
                "https://haresfur.example/products/stig-lindberg-faience-dish",
                "Stig Lindberg Faience dish",
                r#"<link rel="canonical" href="https://haresfur.example/products/stig-lindberg-faience-dish">"#,
            ),
            ("https://haresfur.example/products/rolf-palm-stoneware-vase", "Rolf Palm stoneware vase")
        )]
        fn should_not_merge_two_products_that_share_an_identity(
            #[case] page: (&str, &str, &str),
            #[case] carrier: (&str, &str),
        ) {
            assert_eq!(declared_evidence(page, "12", carrier), None);
        }

        /// A page of another identity is named only by its own URL: the canonical link of a page
        /// that names its translations by `?lang=` names the page itself, not the translation one
        /// parameter value away, which only the alternate names (#3261).
        #[rstest::rstest]
        #[case::translation_by_language_parameter(
            "https://shop.example/p?id=5&lang=de",
            Some(PageDeclaration::LanguageAlternate)
        )]
        #[case::trailing_slash_spelling(
            "https://shop.example/de/vase/",
            Some(PageDeclaration::LanguageAlternate)
        )]
        #[case::product_one_pager_value_away("https://shop.example/p?id=5&page=2", None)]
        fn should_name_a_page_of_another_identity_only_by_its_own_url(
            #[case] page: &str,
            #[case] expected: Option<PageDeclaration>,
        ) {
            let declaring = Url::parse("https://shop.example/p?id=5&lang=en").unwrap();
            let html = r#"<html><head>
                <link rel="canonical" href="https://shop.example/p?id=5&amp;lang=en">
                <link rel="alternate" hreflang="de" href="https://shop.example/p?id=5&amp;lang=de">
                <link rel="alternate" hreflang="de-AT" href="https://shop.example/de/vase">
            </head></html>"#;

            assert_eq!(
                PageDeclarations::of_page(&declaring, html)
                    .declaration_naming(&Url::parse(page).unwrap()),
                expected
            );
        }
    }

    #[test]
    fn should_name_each_signal_for_the_log() {
        assert_eq!(SameProductEvidence::Spelling.as_str(), "spelling");
        assert_eq!(
            SameProductEvidence::CanonicalLink.as_str(),
            "canonical_link"
        );
        assert_eq!(
            SameProductEvidence::LanguageAlternate.as_str(),
            "language_alternate"
        );
        assert_eq!(
            SameProductEvidence::IdentityToken.as_str(),
            "identity_token"
        );
        assert_eq!(
            SameProductEvidence::LanguageDirectory.as_str(),
            "language_directory"
        );
        assert_eq!(SameProductEvidence::Title.as_str(), "title");
    }

    mod after_identity_change {
        use super::*;

        const PRODUCT: &str = "https://shop.example/products/chair";

        fn captured<'a>(
            url: &'a Url,
            identity: &'a str,
            title: Option<&'a str>,
        ) -> ProductUrlIdentity<'a> {
            ProductUrlIdentity {
                url,
                captured_identity: Some(identity),
                title,
            }
        }

        /// A shop that renumbers its products without a schema change keeps their titles.
        #[test]
        fn should_take_a_renumbered_page_with_its_title_for_its_product() {
            let url = Url::parse(PRODUCT).unwrap();

            assert_eq!(
                same_product_after_identity_change(
                    captured(&url, "SKU-1", Some("Walnut chair")),
                    "A-1001",
                    Some("Walnut chair"),
                ),
                Some(SameProductEvidence::Title)
            );
        }

        #[test]
        fn should_take_a_page_identity_read_from_the_captured_link_for_its_product() {
            let url = Url::parse("https://shop.example/ukiyoe_detail.php?print_id=40475").unwrap();

            assert_eq!(
                same_product_after_identity_change(
                    captured(&url, "/ukiyoe_detail.php?print_id=40475", None),
                    "40475",
                    Some("Hokusai"),
                ),
                Some(SameProductEvidence::IdentityToken)
            );
        }

        #[rstest::rstest]
        #[case::another_title(PRODUCT, Some("Walnut chair"), Some("Oak table"))]
        #[case::no_page_title(PRODUCT, Some("Walnut chair"), None)]
        #[case::no_captured_title(PRODUCT, None, Some("Walnut chair"))]
        #[case::bare_year(PRODUCT, Some("1893"), Some("1893"))]
        #[case::list_page(
            "https://www.gillmark.com/book/hertfordshire-countryside-238/page-14/",
            Some("June 1971"),
            Some("June 1971")
        )]
        fn should_take_a_page_without_a_signal_for_another_product(
            #[case] url: &str,
            #[case] captured_title: Option<&str>,
            #[case] page_title: Option<&str>,
        ) {
            let url = Url::parse(url).unwrap();

            assert_eq!(
                same_product_after_identity_change(
                    captured(&url, "5168", captured_title),
                    "5169",
                    page_title,
                ),
                None
            );
        }
    }
}
