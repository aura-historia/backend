//! Whether a fetched page is the page of one product by its own structured data: a schema.org
//! `Product` in JSON-LD or microdata, parsed deterministically. It is information for whoever
//! inspects a page, such as the review agents labelling a URL sample, and the one product signal
//! of a URL pattern that [requires product
//! markup](crate::spider::classification::product_url_pattern::ProductUrlPattern::requires_product_markup)
//! (`docs/crawler/extraction-and-review.md#product-markup-requirement`).

use crate::scraper::css_selector::rule::{
    JsonLdProductProperty, SchemaOrgType, is_schema_org_type_iri, is_schema_org_web_page_iri,
    json_ld_product_value, top_level_nodes,
};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use regex::Regex;
use schemars::JsonSchema;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::LazyLock;
use url::Url;

static SCRIPTS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("script[type]").unwrap_or_else(|error| panic!("{error}")));

/// The JSON-LD `Product` identifiers a `json_ld_product` rule can read from a page; `None` for
/// one the page does not carry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JsonLdProductIds {
    /// `productID`, as the `product_id` property reads it.
    pub product_id: Option<String>,
    /// `sku`, as the `sku` property reads it.
    pub sku: Option<String>,
}

/// Whether `html` marks up exactly one schema.org `Product` as a top-level item of its JSON-LD or
/// of its microdata, and no more than one in either. A JSON-LD item is top-level as a script's
/// node, a member of a top-level array or of a top-level node's `@graph`, with `@type` naming
/// schema.org's `Product` as a string or in an array under the node's active context, as
/// [`top_level_nodes`] reads it; nodes naming the same `url`, or else the same `@id`, describe one
/// product, as when a theme and a plugin both mark the page up. A microdata item is top-level when
/// no other item contains it, and its `itemtype` names schema.org's own `Product` IRI. A product
/// nested in another item, such as a list or a page, does not count, and a page that lists several
/// products top-level, such as a category page marking each product card, marks up none. A script
/// that is not valid JSON shows nothing. The count alone, without [`describes_one_product`]'s
/// signs of a listing page: what a page that still marks up its product shows, so the crawler
/// takes no removal from it.
pub(crate) fn marks_up_one_product(html: &str) -> bool {
    ProductMarkup::of(&Html::parse_document(html)).marks_up_one_product()
}

/// Whether the page `html` fetched at `page_url` is a product page by what the pages of
/// `pattern` must show: under a markup requirement its own structured data [describes one
/// product](describes_one_product), under a product page selector the selector matches exactly one
/// element of it, and
/// any page is one under a pattern without either, or without a pattern
/// (`docs/crawler/extraction-and-review.md#product-markup-requirement`,
/// `#product-page-selector`).
pub fn shows_a_product_page(
    pattern: Option<&ProductUrlPattern>,
    html: &str,
    page_url: &Url,
) -> bool {
    match pattern {
        Some(pattern) if pattern.requires_product_markup() => describes_one_product(html, page_url),
        Some(pattern) => pattern
            .product_page_selector()
            .is_none_or(|selector| selector.matches_once(html)),
        None => true,
    }
}

/// Whether `html`, fetched from `page_url`, describes exactly one schema.org `Product` as the
/// page's own: it [marks up one product](marks_up_one_product), and no sign makes it a listing page
/// that marks up one item, as a category page that lists one item, or carries one `Product` for
/// search results, does. The page declares itself a list of things, a top-level schema.org
/// `CollectionPage` or `SearchResultsPage` in either format; or the product's `url`, in JSON-LD or
/// as its microdata `url` property, or else its absolute JSON-LD `@id`, names another page of the
/// site than every address of the page: `page_url`, and its canonical links, `hreflang` alternates
/// and `og:url` on the same site. A format whose product gives no `url`, or one of whose URLs names
/// the page, keeps the page, so a theme's microdata card of a related product does not outvote the
/// page's JSON-LD, nor a category link the product's own URL. Pages are told apart by the
/// [keys](url_keys) of the last path segment, so a product reached under a category path, or whose
/// URL adds its id or its variant's number, still describes the product of its page, while a
/// category and its item whose slugs share only a three-digit number, such as a hallmark, name
/// two pages. Addresses at the root, and a product `url` on another host or at the root, say
/// nothing either way.
pub fn describes_one_product(html: &str, page_url: &Url) -> bool {
    let document = Html::parse_document(html);
    let markup = ProductMarkup::of(&document);
    markup.marks_up_one_product()
        && !markup.declares_listing_page()
        && !markup.names_another_page(&document, page_url)
}

/// The page types that declare a page a list of things rather than one thing's page.
const LISTING_PAGE_TYPES: [SchemaOrgType; 2] = [
    SchemaOrgType::CollectionPage,
    SchemaOrgType::SearchResultsPage,
];

/// What a page's structured data says about its products, in each format.
struct ProductMarkup {
    json_ld: PageMarkup,
    microdata: PageMarkup,
}

impl ProductMarkup {
    fn of(document: &Html) -> Self {
        Self {
            json_ld: json_ld_markup(document),
            microdata: microdata_markup(document),
        }
    }

    fn formats(&self) -> [&PageMarkup; 2] {
        [&self.json_ld, &self.microdata]
    }

    fn marks_up_one_product(&self) -> bool {
        self.formats().iter().any(|format| format.products == 1)
            && self.formats().iter().all(|format| format.products <= 1)
    }

    fn declares_listing_page(&self) -> bool {
        self.formats()
            .iter()
            .any(|format| format.declares_listing_page)
    }

    /// Whether every format that marks up the product gives it a `url` that names another page of
    /// the site than every address of the page ([`page_keys`]).
    fn names_another_page(&self, document: &Html, page_url: &Url) -> bool {
        let page_keys = page_keys(document, page_url);
        !page_keys.names.is_empty()
            && self
                .formats()
                .iter()
                .filter(|format| format.products > 0)
                .all(|format| format.names_another_page(page_url, &page_keys))
    }
}

/// What one format of a page's structured data says: how many distinct products it describes at
/// its top level, the `url`s it gives them, and whether it declares the page a list of things.
#[derive(Debug, Default)]
struct PageMarkup {
    products: usize,
    product_urls: Vec<String>,
    declares_listing_page: bool,
}

impl PageMarkup {
    /// Whether the format's product URLs on `page_url`'s site, with or without `www.`, name
    /// another page and never the page: one shares no key with the page's addresses, and none
    /// shares one, so a stray link in a product block, such as its category's, does not outvote
    /// the product's own URL. A product URL on another host or at the root says nothing.
    fn names_another_page(&self, page_url: &Url, page_keys: &AddressKeys) -> bool {
        let product_keys: Vec<AddressKeys> = self
            .product_urls
            .iter()
            .filter_map(|product_url| page_url.join(product_url.trim()).ok())
            .filter(|product| site(product) == site(page_url))
            .map(|product| url_keys(&product))
            .filter(|keys| !keys.names.is_empty())
            .collect();
        !product_keys.is_empty()
            && product_keys
                .iter()
                .all(|keys| !keys.name_one_page(page_keys))
    }
}

/// The page's top-level JSON-LD: one product per `url`, or else per `@id`, and one per node naming
/// neither.
fn json_ld_markup(document: &Html) -> PageMarkup {
    let scripts: Vec<Value> = json_ld_scripts(document)
        .filter_map(|script| serde_json::from_str(&script).ok())
        .collect();
    let mut nodes = Vec::new();
    let mut declares_listing_page = false;
    for value in &scripts {
        nodes.extend(top_level_nodes(value, SchemaOrgType::Product));
        declares_listing_page |= LISTING_PAGE_TYPES
            .into_iter()
            .any(|kind| !top_level_nodes(value, kind).is_empty());
    }
    let identified: BTreeSet<String> = nodes.iter().filter_map(|node| identity(node)).collect();
    let anonymous = nodes.iter().filter(|node| identity(node).is_none()).count();
    PageMarkup {
        products: identified.len() + anonymous,
        product_urls: nodes.iter().flat_map(|node| json_ld_urls(node)).collect(),
        declares_listing_page,
    }
}

/// A JSON-LD node's `url`, a string or each string of an array; without one, its `@id` when that
/// is an absolute `http` or `https` URL, as WooCommerce's `<permalink>#product` is. A relative
/// `@id` such as `product-123` names no page.
fn json_ld_urls(node: &Map<String, Value>) -> Vec<String> {
    match node.get("url") {
        Some(Value::String(url)) => vec![url.clone()],
        Some(Value::Array(urls)) => urls
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(_) => Vec::new(),
        None => node
            .get("@id")
            .and_then(Value::as_str)
            .filter(|id| {
                Url::parse(id.trim()).is_ok_and(|id| matches!(id.scheme(), "http" | "https"))
            })
            .map(str::to_owned)
            .into_iter()
            .collect(),
    }
}

/// The text of each `<script type="application/ld+json">` of the page, in document order.
pub(crate) fn json_ld_scripts(document: &Html) -> impl Iterator<Item = String> + '_ {
    document
        .select(&SCRIPTS)
        .filter(|script| script.attr("type").is_some_and(is_json_ld_type))
        .map(|script| script.text().collect::<String>())
}

/// The identifiers of the page's top-level JSON-LD `Product` that the `json_ld_product`
/// extraction kind reads, each as a rule on the page's first `ld+json` script with a value would
/// read it. They are in no element the projection keeps, so the review agents are shown them
/// beside it.
pub fn json_ld_product_ids(html: &str) -> JsonLdProductIds {
    let document = Html::parse_document(html);
    let scripts: Vec<String> = json_ld_scripts(&document).collect();
    let read = |property| {
        scripts
            .iter()
            .find_map(|script| json_ld_product_value(script, property))
    };
    JsonLdProductIds {
        product_id: read(JsonLdProductProperty::ProductId),
        sku: read(JsonLdProductProperty::Sku),
    }
}

/// What the page's first top-level JSON-LD `Product` says about the content its page shows: the
/// structured data is a reference to check visible extractions against, never their source, since
/// shops often shorten its description and list one image of a larger gallery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct JsonLdProductReference {
    /// `description`, its whitespace collapsed; `None` when blank or absent.
    pub(crate) description: Option<String>,
    /// How many distinct images `image` names, as URLs or `ImageObject`s: a theme that lists the
    /// featured image twice names it once.
    pub(crate) image_count: usize,
}

pub(crate) fn json_ld_product_reference(document: &Html) -> JsonLdProductReference {
    json_ld_scripts(document)
        .filter_map(|script| serde_json::from_str::<Value>(script.trim()).ok())
        .find_map(|json| {
            top_level_nodes(&json, SchemaOrgType::Product)
                .first()
                .map(|node| reference_of(node))
        })
        .unwrap_or_default()
}

fn reference_of(node: &Map<String, Value>) -> JsonLdProductReference {
    let description = node
        .get("description")
        .and_then(Value::as_str)
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|text| !text.is_empty());
    let images: BTreeSet<String> = match node.get("image") {
        Some(Value::Array(images)) => images.iter().filter_map(image_url).collect(),
        Some(image) => image_url(image).into_iter().collect(),
        None => BTreeSet::new(),
    };
    let image_count = images.len();
    JsonLdProductReference {
        description,
        image_count,
    }
}

/// The URL of a JSON-LD image: a URL, or an `ImageObject`'s `url` or `contentUrl`.
fn image_url(image: &Value) -> Option<String> {
    let url = match image {
        Value::String(url) => url.as_str(),
        Value::Object(object) => ["url", "contentUrl"]
            .into_iter()
            .find_map(|key| object.get(key).and_then(Value::as_str))?,
        _ => return None,
    };
    Some(url.trim().to_owned()).filter(|url| !url.is_empty())
}

/// What names the product a node describes: its `url`, or else its `@id`.
fn identity(node: &Map<String, Value>) -> Option<String> {
    ["url", "@id"].into_iter().find_map(|key| {
        node.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| format!("{key} {name}"))
    })
}

fn is_json_ld_type(media_type: &str) -> bool {
    media_type
        .split(';')
        .next()
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("application/ld+json"))
}

/// Where a node lies relative to the page's top-level microdata items: the items whose element is
/// no property of another item, having no `itemprop`, as the HTML standard defines them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MicrodataScope {
    /// Inside no item.
    Outside,
    /// Among the properties of a top-level page item, a schema.org `WebPage` or one of its
    /// subtypes such as `ItemPage`, outside any item nested in it: the item's `mainEntity` is the
    /// page's own thing, so a `Product` there counts as a top-level one.
    Page,
    /// Among the properties of a top-level `Product`, outside any item nested in it.
    Product,
    /// Inside the element of a property of a top-level `Product` that names another thing but is
    /// no item, such as a `brand` holding a link to the brand's page: a `url` there is the shop's
    /// markup of that thing, not of the product's own page.
    OtherThing,
    /// Inside an item that is a property of another item, other than a page item's `mainEntity`
    /// `Product`, or inside a top-level item that is no `Product` and no page item.
    Nested,
}

/// The page's top-level microdata items: the items no property of another item, or inside no item,
/// that name `Product` in their `itemtype`, and the `mainEntity` `Product` of a top-level page item,
/// such as a JTL shop's `ItemPage`; the `url` property of each; and whether a top-level item names a listing page type. One
/// pass over the document tracks where each node lies, so a deeply nested page, which the shop
/// controls, costs no more than its size; looking up each item's ancestors would cost its depth for
/// every item.
fn microdata_markup(document: &Html) -> PageMarkup {
    let mut markup = PageMarkup::default();
    let mut pending = vec![(document.tree.root(), MicrodataScope::Outside)];
    while let Some((node, scope)) = pending.pop() {
        let element = ElementRef::wrap(node);
        if scope == MicrodataScope::Product
            && let Some(url) = element.and_then(url_property)
        {
            markup.product_urls.push(url);
        }
        let item_types = element
            .filter(|element| element.attr("itemscope").is_some())
            .map(|item| item.attr("itemtype").unwrap_or_default());
        let other_thing = element.is_some_and(names_another_thing);
        // An item whose element is no property of another item is a top-level item wherever it
        // lies, as a theme's `Product` inside a page-wide `WebPage` item is.
        let top_level = scope == MicrodataScope::Outside
            || element.is_some_and(|element| element.attr("itemprop").is_none());
        let inner = match (scope, item_types) {
            (_, Some(types)) if top_level && names_type(types, SchemaOrgType::Product) => {
                markup.products += 1;
                MicrodataScope::Product
            }
            (MicrodataScope::Page, Some(types))
                if element.is_some_and(is_main_entity)
                    && names_type(types, SchemaOrgType::Product) =>
            {
                markup.products += 1;
                MicrodataScope::Product
            }
            (_, Some(types)) if top_level => {
                markup.declares_listing_page |= LISTING_PAGE_TYPES
                    .into_iter()
                    .any(|kind| names_type(types, kind));
                if types
                    .split_ascii_whitespace()
                    .any(is_schema_org_web_page_iri)
                {
                    MicrodataScope::Page
                } else {
                    MicrodataScope::Nested
                }
            }
            (_, Some(_)) => MicrodataScope::Nested,
            (MicrodataScope::Product, None) if other_thing => MicrodataScope::OtherThing,
            (scope, None) => scope,
        };
        pending.extend(node.children().map(|child| (child, inner)));
    }
    markup
}

/// The properties of a `Product` whose value is another thing, with a page of its own.
const OTHER_THING_PROPERTIES: [&str; 14] = [
    "brand",
    "category",
    "manufacturer",
    "seller",
    "offers",
    "review",
    "aggregateRating",
    "isRelatedTo",
    "isSimilarTo",
    "isAccessoryOrSparePartFor",
    "isConsumableFor",
    "model",
    "author",
    "publisher",
];

/// Whether `element` is its item's `mainEntity` property.
fn is_main_entity(element: ElementRef<'_>) -> bool {
    element.attr("itemprop").is_some_and(|names| {
        names
            .split_ascii_whitespace()
            .any(|name| name == "mainEntity")
    })
}

/// Whether `element` is a property naming another thing than the product, by its `itemprop`.
fn names_another_thing(element: ElementRef<'_>) -> bool {
    element.attr("itemprop").is_some_and(|names| {
        names
            .split_ascii_whitespace()
            .any(|name| OTHER_THING_PROPERTIES.contains(&name))
    })
}

/// Whether a microdata `itemtype`, a list of IRIs, names schema.org's `kind`.
fn names_type(item_types: &str, kind: SchemaOrgType) -> bool {
    item_types
        .split_ascii_whitespace()
        .any(|name| is_schema_org_type_iri(name, kind))
}

/// The value of an element that is a microdata `url` property: a link's `href` or a `meta`
/// element's `content`.
fn url_property(element: ElementRef<'_>) -> Option<String> {
    let names_url = element
        .attr("itemprop")
        .is_some_and(|names| names.split_ascii_whitespace().any(|name| name == "url"));
    if !names_url {
        return None;
    }
    let value = match element.value().name() {
        "a" | "area" | "link" => element.attr("href"),
        "meta" => element.attr("content"),
        _ => None,
    }?;
    Some(value.trim().to_owned()).filter(|value| !value.is_empty())
}

static CANONICAL: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("link[rel][href]").unwrap_or_else(|error| panic!("{error}")));
static OG_URL: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("meta[property='og:url'][content]").unwrap_or_else(|error| panic!("{error}"))
});

/// The keys of the page's addresses: `page_url`, and each `rel=canonical` link, `hreflang`
/// alternate and `og:url`, resolved against `page_url`, on its site; an address at the root has
/// none. A translated page's markup often keeps the default language's URL, which its alternates
/// name; a category's alternates name the category's translations.
fn page_keys(document: &Html, page_url: &Url) -> AddressKeys {
    let canonicals = document
        .select(&CANONICAL)
        .filter(|link| {
            link.attr("rel").is_some_and(|rel| {
                rel.split_ascii_whitespace().any(|name| {
                    name.eq_ignore_ascii_case("canonical")
                        || (name.eq_ignore_ascii_case("alternate")
                            && link.attr("hreflang").is_some())
                })
            })
        })
        .filter_map(|link| link.attr("href"));
    let og_urls = document
        .select(&OG_URL)
        .filter_map(|meta| meta.attr("content"));
    canonicals
        .chain(og_urls)
        .filter_map(|address| page_url.join(address.trim()).ok())
        .filter(|address| site(address) == site(page_url))
        .chain([page_url.clone()])
        .map(|address| url_keys(&address))
        .fold(AddressKeys::default(), AddressKeys::union)
}

/// A URL's host without a leading `www.`.
fn site(url: &Url) -> Option<&str> {
    url.host_str()
        .map(|host| host.strip_prefix("www.").unwrap_or(host))
}

/// The keys of one or more addresses: the `names` that tell a page apart, and the `short_ids`, the
/// three-digit ids joined to a slug.
#[derive(Debug, Default, PartialEq, Eq)]
struct AddressKeys {
    names: BTreeSet<String>,
    short_ids: BTreeSet<String>,
}

impl AddressKeys {
    fn union(mut self, other: Self) -> Self {
        self.names.extend(other.names);
        self.short_ids.extend(other.short_ids);
        self
    }

    /// Whether the addresses of `self` and of `other` name one page: they share a name, or a
    /// three-digit id joined to one side's slug is the other side's id alone, as in `/l/123` and
    /// `/l/123-vase`. Two slugs that only end in one short number, such as the hallmark in
    /// `/gold-585/` and `/goldring-585/`, name two pages.
    fn name_one_page(&self, other: &Self) -> bool {
        !self.names.is_disjoint(&other.names)
            || !self.short_ids.is_disjoint(&other.names)
            || !other.short_ids.is_disjoint(&self.names)
    }
}

/// The keys a URL's page goes by, read from the last segment of its path that names a page:
/// percent-decoded, in lower case, `+` read as a space, without a file extension such as `.html`,
/// and past an `index` or `default` file. The whole segment is a name, and so is its slug: the
/// segment without the numeric ids shops join to it, as PrestaShop's `1-1-chair` for the default
/// variant of `1-chair`. Each id of at least four digits is another name, so `/l/12345` and
/// `/l/12345-vase` name one page, and so is each id of at least three digits of a segment of ids
/// alone; a three-digit id joined to a slug is a short id. A number that reads as a year from 1000
/// to 2099, as in `chair-1900`, is part of the slug, not an id. None at the root.
fn url_keys(url: &Url) -> AddressKeys {
    let Some(stem) = url.path_segments().and_then(|segments| {
        segments
            .rev()
            .map(|segment| {
                let decoded = percent_decoded(segment).to_lowercase().replace('+', " ");
                PAGE_EXTENSION.replace(&decoded, "").into_owned()
            })
            .find(|stem| !stem.is_empty() && stem != "index" && stem != "default")
    }) else {
        return AddressKeys::default();
    };
    if IDS_ONLY.is_match(&stem) {
        let ids = stem
            .split(['-', '_'])
            .filter(|id| id.len() >= 3)
            .map(str::to_owned);
        return AddressKeys {
            names: std::iter::once(stem.clone()).chain(ids).collect(),
            short_ids: BTreeSet::new(),
        };
    }
    let joined_ids: Vec<&str> = JOINED_IDS
        .find_iter(&stem)
        .flat_map(|joined| joined.as_str().split(['-', '_']))
        .filter(|id| id.len() >= 3)
        .collect();
    let slug = Some(JOINED_IDS.replace_all(&stem, "").into_owned()).filter(|slug| !slug.is_empty());
    // PrestaShop writes the default combination's id after the product's: `1234-5678-chair` is
    // the page `1234-chair`, also where the product id reads as a year.
    let without_combination = COMBINATION
        .captures(&stem)
        .map(|parts| format!("{}-{}", &parts[1], &parts[2]));
    let names = [Some(stem.clone()), slug, without_combination]
        .into_iter()
        .flatten()
        .chain(
            joined_ids
                .iter()
                .filter(|id| id.len() >= 4)
                .map(|id| (*id).to_owned()),
        )
        .collect();
    let short_ids = joined_ids
        .iter()
        .filter(|id| id.len() == 3)
        .map(|id| (*id).to_owned())
        .collect();
    AddressKeys { names, short_ids }
}

static PAGE_EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.(?:s?html?|php\d?|aspx?|jsp|cfm)$").unwrap_or_else(|error| panic!("{error}"))
});
/// A number a shop joins to a slug as an id: any number of digits but four that read as a year
/// from 1000 to 2099.
const ID: &str = r"(?:\d{1,3}|\d{5,}|0\d{3}|2[1-9]\d{2}|[3-9]\d{3})";
static JOINED_IDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^(?:{ID}[-_])+|(?:[-_]{ID})+$")).unwrap_or_else(|error| panic!("{error}"))
});
static COMBINATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d+)[-_]\d+[-_](.*\D.*)$").unwrap_or_else(|error| panic!("{error}"))
});
static IDS_ONLY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\d_-]+$").unwrap_or_else(|error| panic!("{error}")));

/// `text` with each `%XX` escape replaced by its byte, read as UTF-8 with any invalid sequence
/// replaced; an escape that is not two hex digits stays as written.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(head: &str, body: &str) -> String {
        format!("<!doctype html><html><head>{head}</head><body>{body}</body></html>")
    }

    fn url(address: &str) -> Url {
        Url::parse(address).unwrap_or_else(|error| panic!("{address}: {error}"))
    }

    /// Whether `html`, fetched from a product URL of the shop, describes one product.
    fn describes(html: &str) -> bool {
        describes_one_product(html, &url("https://shop.example/armoire/"))
    }

    fn json_ld(json: &str) -> String {
        page(
            &format!(r#"<script type="application/ld+json">{json}</script>"#),
            "<h1>Chair</h1>",
        )
    }

    #[rstest::rstest]
    #[case::bare_type(r#"{"@context": "https://schema.org", "@type": "Product", "name": "Chair"}"#)]
    #[case::type_iri(r#"{"@type": "http://schema.org/Product", "name": "Chair"}"#)]
    #[case::compact_type(
        r#"{"@context": {"schema": "https://schema.org/"}, "@type": "schema:Product"}"#
    )]
    #[case::type_array(r#"{"@type": ["Product", "Thing"], "name": "Chair"}"#)]
    #[case::in_graph(
        r#"{"@context": "https://schema.org", "@graph": [{"@type": "WebSite"}, {"@type": "BreadcrumbList"}, {"@type": "Product", "name": "Chair"}]}"#
    )]
    #[case::in_top_level_array(
        r#"[{"@type": "Organization"}, {"@type": "Product", "name": "Chair"}]"#
    )]
    #[case::graph_in_array(r#"[{"@graph": [{"@type": "Product", "name": "Chair"}]}]"#)]
    #[case::http_context(r#"{"@context": "http://schema.org/", "@type": "Product"}"#)]
    #[case::context_document(
        r#"{"@context": "https://schema.org/docs/jsonldcontext.jsonld", "@type": "Product"}"#
    )]
    #[case::schema_org_vocab(
        r#"{"@context": {"@vocab": "https://schema.org/"}, "@type": "Product"}"#
    )]
    #[case::compact_type_under_schema_org_context(
        r#"{"@context": "https://schema.org", "@type": "schema:Product"}"#
    )]
    #[case::another_prefix_bound_to_schema_org(
        r#"{"@context": {"s": {"@id": "http://www.schema.org"}}, "@type": "s:Product"}"#
    )]
    #[case::context_array(
        r#"{"@context": ["https://schema.org", {"shop": "https://example.com/ns#"}], "@type": "Product"}"#
    )]
    #[case::graph_member_inherits_the_context(
        r#"{"@context": "https://schema.org", "@graph": [{"@type": "Product"}]}"#
    )]
    #[case::null_context_resets_to_no_context(
        r#"{"@context": "https://example.com/vocab", "@graph": [{"@context": null, "@type": "Product"}]}"#
    )]
    fn should_find_one_product_in_json_ld(#[case] json: &str) {
        assert!(describes(&json_ld(json)), "{json}");
    }

    /// A page whose one item is typed `iri`, once in microdata and once in JSON-LD.
    fn items_typed(iri: &str) -> [(&'static str, String); 2] {
        [
            (
                "microdata",
                page("", &format!(r#"<div itemscope itemtype="{iri}"></div>"#)),
            ),
            ("JSON-LD", json_ld(&format!(r#"{{"@type": "{iri}"}}"#))),
        ]
    }

    #[rstest::rstest]
    #[case::https("https://schema.org/Product")]
    #[case::http("http://schema.org/Product")]
    #[case::www_host("https://www.schema.org/Product")]
    #[case::trailing_slash("https://schema.org/Product/")]
    #[case::scheme_and_host_in_another_case("HTTPS://WWW.Schema.Org/Product/")]
    fn should_find_one_product_when_its_type_is_schema_orgs_product_iri(#[case] iri: &str) {
        for (markup, html) in items_typed(iri) {
            assert!(describes(&html), "{markup} {iri}");
        }
    }

    /// Only schema.org's own address names its `Product`: a look-alike host or a path that merely
    /// ends in `schema.org/Product` names another vocabulary's type.
    #[rstest::rstest]
    #[case::look_alike_host("https://notschema.org/Product")]
    #[case::host_under_another_domain("https://schema.org.example.com/Product")]
    #[case::subdomain("https://shop.schema.org/Product")]
    #[case::schema_org_as_user_info("https://schema.org@example.com/Product")]
    #[case::schema_org_in_the_path("https://example.com/schema.org/Product")]
    #[case::schema_org_in_the_query("https://example.com/?type=https://schema.org/Product")]
    #[case::percent_encoded_host("https://schema%2Eorg/Product")]
    #[case::product_in_a_deeper_path("https://schema.org/extensions/Product")]
    #[case::two_trailing_slashes("https://schema.org/Product//")]
    #[case::query("https://schema.org/Product?ref=shop")]
    #[case::term_in_lower_case("https://schema.org/product")]
    #[case::another_scheme("ftp://schema.org/Product")]
    #[case::scheme_relative("//schema.org/Product")]
    #[case::without_scheme("schema.org/Product")]
    fn should_find_no_product_when_its_type_is_an_iri_outside_schema_org(#[case] iri: &str) {
        for (markup, html) in items_typed(iri) {
            assert!(!describes(&html), "{markup} {iri}");
        }
    }

    /// The bare `Product` and a compact `prefix:Product` are schema.org's only where the node's
    /// context maps them there; under another vocabulary they name that vocabulary's type.
    #[rstest::rstest]
    #[case::foreign_context(r#"{"@context": "https://example.com/vocab", "@type": "Product"}"#)]
    #[case::foreign_vocab(
        r#"{"@context": {"@vocab": "https://example.com/vocab#"}, "@type": "Product"}"#
    )]
    #[case::foreign_product_term(
        r#"{"@context": ["https://schema.org", {"Product": "https://example.com/vocab#Product"}], "@type": "Product"}"#
    )]
    #[case::foreign_schema_prefix(
        r#"{"@context": {"schema": "https://example.com/ns#"}, "@type": "schema:Product"}"#
    )]
    #[case::schema_prefix_rebound_after_schema_org(
        r#"{"@context": ["https://schema.org", {"schema": "https://example.com/ns#"}], "@type": "schema:Product"}"#
    )]
    #[case::unbound_schema_prefix(r#"{"@type": "schema:Product"}"#)]
    #[case::graph_member_under_foreign_context(
        r#"{"@context": "https://example.com/vocab", "@graph": [{"@type": "Product"}]}"#
    )]
    #[case::graph_member_with_its_own_foreign_context(
        r#"{"@context": "https://schema.org", "@graph": [{"@context": {"@vocab": "https://example.com/vocab#"}, "@type": "Product"}]}"#
    )]
    #[case::unreadable_context(r#"{"@context": 42, "@type": "Product"}"#)]
    fn should_find_no_product_when_its_context_maps_product_to_another_vocabulary(
        #[case] json: &str,
    ) {
        assert!(!describes(&json_ld(json)), "{json}");
    }

    /// A type IRI names schema.org's `Product` whatever the context.
    #[test]
    fn should_find_one_product_typed_by_iri_under_a_foreign_context() {
        let json =
            r#"{"@context": "https://example.com/vocab", "@type": "https://schema.org/Product"}"#;

        assert!(describes(&json_ld(json)), "{json}");
    }

    #[test]
    fn should_find_one_product_in_json_ld_with_a_charset_parameter_and_surrounding_whitespace() {
        let html = page(
            "<script type=\" Application/LD+JSON; charset=utf-8 \">\n  {\"@type\": \"Product\"}\n</script>",
            "",
        );

        assert!(describes(&html));
    }

    #[rstest::rstest]
    #[case::https(r#"<div itemscope itemtype="https://schema.org/Product"><h1 itemprop="name">Chair</h1></div>"#)]
    #[case::http(r#"<div itemscope itemtype="http://schema.org/Product"><span itemprop="name">Chair</span></div>"#)]
    #[case::with_another_type(
        r#"<div itemscope itemtype="https://schema.org/Thing https://schema.org/Product"></div>"#
    )]
    #[case::with_a_nested_offer(
        r#"<div itemscope itemtype="https://schema.org/Product"><div itemprop="offers" itemscope itemtype="https://schema.org/Offer"></div></div>"#
    )]
    fn should_find_one_product_in_microdata(#[case] body: &str) {
        assert!(describes(&page("", body)), "{body}");
    }

    /// An item contains every element below it, however many plain elements lie between them.
    #[test]
    fn should_tell_top_level_from_nested_microdata_items_through_deep_markup() {
        let wrapped = |outer: &str| {
            let plain = 200;
            page(
                "",
                &format!(
                    "<div {outer}>{}<span itemprop=\"makesOffer\" itemscope itemtype=\"https://schema.org/Product\"></span>{}</div>",
                    "<div>".repeat(plain),
                    "</div>".repeat(plain)
                ),
            )
        };

        assert!(describes(&wrapped("class=\"page\"")));
        assert!(!describes(&wrapped(
            "itemscope itemtype=\"https://schema.org/Organization\""
        )));
    }

    /// An item that is no property of another is a top-level item wherever it lies, as Shopware's
    /// `Product` inside the page-wide `WebPage` item of its `html` element is.
    #[test]
    fn should_find_a_microdata_product_that_is_no_property_inside_a_page_item() {
        let html = page(
            "",
            r#"<div itemscope itemtype="https://schema.org/WebPage"><nav itemscope itemtype="https://schema.org/SiteNavigationElement"><a itemprop="url" href="/moebel/">Möbel</a></nav><div itemscope itemtype="https://schema.org/Product"><meta itemprop="url" content="https://shop.example/armoire/"><h1 itemprop="name">Armoire</h1></div></div>"#,
        );

        assert!(describes(&html), "{html}");
    }

    /// A theme and a plugin often both describe the page's product; nodes naming the same `url`,
    /// or else the same `@id`, describe one product.
    #[rstest::rstest]
    #[case::same_url(
        r#"[{"@type": "Product", "@id": "https://antiques.example/item/1", "url": "https://antiques.example/item/1"}, {"@type": "Product", "@id": "/item/1#product", "url": "https://antiques.example/item/1"}]"#
    )]
    #[case::same_id(
        r##"{"@graph": [{"@type": "Product", "@id": "#product"}, {"@type": "Product", "@id": "#product"}]}"##
    )]
    fn should_count_nodes_of_the_same_product_once(#[case] json: &str) {
        assert!(describes(&json_ld(json)), "{json}");
    }

    #[test]
    fn should_count_one_product_described_in_both_json_ld_and_microdata() {
        let html = page(
            r#"<script type="application/ld+json">{"@type": "Product"}</script>"#,
            r#"<div itemscope itemtype="https://schema.org/Product"></div>"#,
        );

        assert!(describes(&html));
    }

    /// Without a schema.org `Product`, with only a product nested in another item, or with several
    /// top-level products, a page shows no product of its own.
    #[rstest::rstest]
    #[case::no_markup(page("", "<h1>Chair</h1><span class=\"price\">£120</span>"))]
    #[case::other_type(json_ld(r#"{"@type": "WebPage", "name": "Chairs"}"#))]
    #[case::product_subtype_name(json_ld(r#"{"@type": "ProductGroup"}"#))]
    #[case::type_naming_product_as_a_word(json_ld(r#"{"@type": "Product Listing"}"#))]
    #[case::product_without_type(json_ld(r#"{"name": "Product"}"#))]
    #[case::nested_in_a_list(json_ld(
        r#"{"@type": "ItemList", "itemListElement": [{"@type": "ListItem", "item": {"@type": "Product"}}]}"#
    ))]
    #[case::nested_as_main_entity(json_ld(
        r#"{"@type": "WebPage", "mainEntity": {"@type": "Product"}}"#
    ))]
    #[case::several_in_graph(json_ld(
        r#"{"@graph": [{"@type": "Product"}, {"@type": "Product"}]}"#
    ))]
    #[case::several_scripts(page(
        r#"<script type="application/ld+json">{"@type": "Product"}</script><script type="application/ld+json">{"@type": "Product"}</script>"#,
        ""
    ))]
    #[case::several_microdata_cards(page(
        "",
        r#"<div itemscope itemtype="https://schema.org/Product"></div><div itemscope itemtype="https://schema.org/Product"></div>"#
    ))]
    #[case::one_product_with_microdata_related_products(page(
        r#"<script type="application/ld+json">{"@type": "Product"}</script>"#,
        r#"<div itemscope itemtype="https://schema.org/Product"></div><div itemscope itemtype="https://schema.org/Product"></div>"#
    ))]
    #[case::microdata_nested_in_a_list(page(
        "",
        r#"<ul itemscope itemtype="https://schema.org/ItemList"><li itemprop="itemListElement" itemscope itemtype="https://schema.org/Product"></li></ul>"#
    ))]
    #[case::microdata_without_itemscope(page(
        "",
        r#"<div itemtype="https://schema.org/Product"></div>"#
    ))]
    #[case::microdata_of_another_vocabulary(page(
        "",
        r#"<div itemscope itemtype="https://example.com/Product-Listing"></div>"#
    ))]
    #[case::script_of_another_type(page(
        r#"<script type="application/json">{"@type": "Product"}</script>"#,
        ""
    ))]
    #[case::malformed_json_ld(json_ld(r#"{"@type": "Product", "name": "Chair""#))]
    #[case::malformed_and_valid_json_ld_of_no_product(page(
        r#"<script type="application/ld+json">{"@type": "Product",</script><script type="application/ld+json">{"@type": "Organization"}</script>"#,
        ""
    ))]
    fn should_find_no_product_page(#[case] html: String) {
        assert!(!describes(&html), "{html}");
    }

    /// A malformed script shows nothing, so a valid one next to it still decides.
    #[test]
    fn should_ignore_a_malformed_script_next_to_a_valid_product() {
        let html = page(
            r#"<script type="application/ld+json">{"@type": </script><script type="application/ld+json">{"@type": "Product"}</script>"#,
            "",
        );

        assert!(describes(&html));
    }

    fn canonical(address: &str) -> String {
        format!(r#"<link rel="canonical" href="{address}">"#)
    }

    /// A page fetched from `page_url` whose head holds `head` and whose JSON-LD `Product` names
    /// `product_url`.
    fn product_named(page_url: &str, head: &str, product_url: &str) -> (String, Url) {
        let html = page(
            &format!(
                r#"{head}<script type="application/ld+json">{{"@type": "Product", "url": "{product_url}"}}</script>"#
            ),
            "<h1>Chair</h1>",
        );
        (html, url(page_url))
    }

    /// A category page that lists one item, or carries one `Product` for search results, is no
    /// product page when its markup says so: it declares itself a list, or its product's `url`
    /// names another page of the site than every address of the page.
    #[rstest::rstest]
    #[case::woocommerce_category_without_canonical(product_named(
        "https://shop.example/mobilier/",
        "",
        "https://shop.example/armoire-parisienne/"
    ))]
    #[case::canonical_category(product_named(
        "https://shop.example/mobilier/?orderby=price",
        &canonical("https://shop.example/mobilier/"),
        "https://shop.example/armoire-parisienne/"
    ))]
    #[case::relative_url_of_another_page(product_named(
        "https://shop.example/mobilier/",
        "",
        "/mobilier/armoire-parisienne"
    ))]
    #[case::other_page_on_the_www_host(product_named(
        "https://www.shop.example/mobilier",
        "",
        "https://shop.example/armoire-parisienne"
    ))]
    #[case::og_url_and_canonical_of_the_category(product_named(
        "https://shop.example/mobilier/",
        r#"<link rel="canonical" href="https://shop.example/mobilier/"><meta property="og:url" content="https://shop.example/">"#,
        "https://shop.example/armoire/"
    ))]
    #[case::microdata_card_of_another_page((
        page(
            "",
            r#"<div itemscope itemtype="https://schema.org/Product"><a itemprop="url" href="/armoire/">Armoire</a></div>"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::microdata_url_as_meta((
        page(
            "",
            r#"<div itemscope itemtype="https://schema.org/Product"><meta itemprop="name url" content="https://shop.example/armoire/"></div>"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::collection_page_in_graph((
        json_ld(
            r#"{"@context": "https://schema.org", "@graph": [{"@type": "CollectionPage", "name": "Mobilier"}, {"@type": "Product", "name": "Armoire"}]}"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::collection_page_in_a_type_array((
        page(
            r#"<script type="application/ld+json">{"@type": ["WebPage", "CollectionPage"]}</script><script type="application/ld+json">{"@type": "Product"}</script>"#,
            ""
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::collection_page_by_a_schema_org_prefix((
        page(
            r#"<script type="application/ld+json">{"@context": {"s": "https://schema.org/"}, "@type": "s:CollectionPage"}</script><script type="application/ld+json">{"@type": "Product"}</script>"#,
            ""
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::search_results_page((
        json_ld(
            r#"[{"@type": "SearchResultsPage"}, {"@type": "Product", "offers": {"@type": "AggregateOffer", "lowPrice": "40", "highPrice": "900"}}]"#
        ),
        url("https://shop.example/recherche")
    ))]
    #[case::microdata_collection_page_beside_a_json_ld_product((
        page(
            r#"<script type="application/ld+json">{"@type": "Product"}</script>"#,
            r#"<div itemscope itemtype="https://schema.org/CollectionPage"><h1>Mobilier</h1></div>"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::microdata_card_whose_title_links_the_item((
        page(
            "",
            r#"<article itemscope itemtype="http://schema.org/Product"><h2 itemprop="name"><a href="/armoire/" itemprop="url" content="https://shop.example/armoire/">Armoire</a></h2><div itemprop="offers" itemscope itemtype="http://schema.org/Offer"><span itemprop="price">100</span></div></article>"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::item_named_after_the_category_and_a_year(product_named(
        "https://shop.example/stuhl/",
        "",
        "https://shop.example/stuhl-1900/"
    ))]
    #[case::canonical_on_another_site(product_named(
        "https://shop.example/mobilier/",
        &canonical("https://other.example/armoire/"),
        "https://shop.example/armoire/"
    ))]
    #[case::json_ld_url_array((
        json_ld(r#"{"@type": "Product", "url": ["https://shop.example/armoire/"]}"#),
        url("https://shop.example/mobilier/")
    ))]
    #[case::json_ld_and_microdata_of_the_same_item((
        page(
            r#"<script type="application/ld+json">{"@type": "Product", "url": "https://shop.example/armoire/"}</script>"#,
            r#"<div itemscope itemtype="https://schema.org/Product"><a itemprop="url" href="/armoire/">Armoire</a></div>"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    #[case::json_ld_card_named_by_its_id((
        json_ld(r#"{"@type": "Product", "@id": "https://shop.example/armoire-parisienne/#product"}"#),
        url("https://shop.example/mobilier/")
    ))]
    #[case::item_ending_in_the_category_s_hallmark(product_named(
        "https://shop.example/gold-585/",
        "",
        "https://shop.example/goldring-mit-saphir-585/"
    ))]
    #[case::item_ending_in_the_category_s_hallmark_after_other_words(product_named(
        "https://shop.example/silberschmuck-925/",
        "",
        "https://shop.example/kette-silber-925/"
    ))]
    #[case::item_starting_with_the_category_s_hallmark(product_named(
        "https://shop.example/800-silber/",
        "",
        "https://shop.example/800-silberne-zuckerdose/"
    ))]
    #[case::category_link_in_the_card_of_another_page((
        page(
            "",
            r#"<div itemscope itemtype="http://schema.org/Product"><a itemprop="url" href="/armoire/">Armoire</a><span itemprop="category"><a itemprop="url" href="/mobilier/">Mobilier</a></span></div>"#
        ),
        url("https://shop.example/mobilier/")
    ))]
    fn should_find_no_product_page_when_the_markup_shows_a_listing_page(
        #[case] fetched: (String, Url),
    ) {
        let (html, page_url) = fetched;

        assert!(
            !describes_one_product(&html, &page_url),
            "{page_url} {html}"
        );
    }

    /// A `CollectionPage` declares a list, so its `mainEntity` `Product` makes no product page.
    #[test]
    fn should_count_no_microdata_product_nested_in_a_collection_page() {
        let html = page(
            "",
            r#"<body itemscope itemtype="https://schema.org/CollectionPage"><div itemprop="mainEntity" itemscope itemtype="https://schema.org/Product"></div></body>"#,
        );

        assert!(!describes(&html));
    }

    /// The `mainEntity` `Product` of a page item is the page's own product, as a JTL shop marks up
    /// its item pages, and its `url` is read like a top-level product's.
    #[rstest::rstest]
    #[case::item_page("https://schema.org/ItemPage")]
    #[case::web_page("http://schema.org/WebPage")]
    fn should_describe_one_product_by_a_page_items_main_entity(#[case] page_type: &str) {
        let html = page(
            "",
            &format!(
                r#"<body itemscope itemtype="{page_type}"><div itemprop="mainEntity" itemscope itemtype="https://schema.org/Product"><meta itemprop="url" content="https://shop.example/armoire/"><h1 itemprop="name">Armoire</h1><div itemprop="offers" itemscope itemtype="https://schema.org/Offer"><span itemprop="price">100</span></div></div><div itemscope itemtype="https://schema.org/Organization"><meta itemprop="url" content="https://shop.example/"></div></body>"#
            ),
        );

        assert!(describes(&html), "{html}");
    }

    /// A page item's `mainEntity` `Product` whose `url` names another page, as a category's card of
    /// its one item does, makes no product page.
    #[test]
    fn should_find_no_product_page_when_a_page_items_main_entity_names_another_page() {
        let html = page(
            "",
            r#"<body itemscope itemtype="https://schema.org/ItemPage"><div itemprop="mainEntity" itemscope itemtype="https://schema.org/Product"><meta itemprop="url" content="https://shop.example/commode/"></div></body>"#,
        );

        assert!(!describes(&html));
    }

    /// Only a page item's `mainEntity` is the page's own thing: a `Product` in another of its
    /// properties, or nested in an item that is no page, is not counted.
    #[rstest::rstest]
    #[case::related_part(
        r#"<body itemscope itemtype="https://schema.org/WebPage"><div itemprop="hasPart" itemscope itemtype="https://schema.org/Product"></div></body>"#
    )]
    #[case::offer_catalogue(
        r#"<body itemscope itemtype="https://schema.org/Organization"><div itemprop="mainEntity" itemscope itemtype="https://schema.org/Product"></div></body>"#
    )]
    fn should_count_no_product_outside_a_page_items_main_entity(#[case] body: &str) {
        assert!(!describes(&page("", body)), "{body}");
    }

    /// The page's product keeps counting wherever its `url` names the page under one of its
    /// addresses, or says nothing about it.
    #[rstest::rstest]
    #[case::same_address(product_named(
        "https://shop.example/armoire/",
        "",
        "https://shop.example/armoire/"
    ))]
    #[case::trailing_slash_and_case(product_named(
        "https://shop.example/Armoire",
        "",
        "https://shop.example/armoire/"
    ))]
    #[case::case_of_a_non_ascii_slug(product_named(
        "https://shop.example/%C3%84rmel/",
        "",
        "https://shop.example/ärmel"
    ))]
    #[case::query_and_fragment(product_named(
        "https://shop.example/armoire/",
        "",
        "https://shop.example/armoire/?variant=1#product"
    ))]
    #[case::shopify_product_reached_under_a_collection(product_named(
        "https://shop.example/collections/vases/products/vase",
        &canonical("https://shop.example/products/vase"),
        "https://shop.example/products/vase"
    ))]
    #[case::prestashop_default_combination(product_named(
        "https://shop.example/men/1-hummingbird-printed-t-shirt.html",
        &canonical("https://shop.example/men/1-hummingbird-printed-t-shirt.html"),
        "https://shop.example/men/1-1-hummingbird-printed-t-shirt.html#/1-size-s/8-color-white"
    ))]
    #[case::variant_number_after_the_slug(product_named(
        "https://shop.example/kommode_123",
        "",
        "https://shop.example/kommode_123_456"
    ))]
    #[case::canonical_of_the_page_where_the_fetch_was_moved(product_named(
        "https://shop.example/old-path/",
        &canonical("https://shop.example/armoire/"),
        "https://shop.example/armoire/"
    ))]
    #[case::one_of_two_canonicals(product_named(
        "https://shop.example/p?id=7",
        r#"<link rel="canonical" href="https://shop.example/"><link rel="canonical" href="https://shop.example/armoire/">"#,
        "https://shop.example/armoire/"
    ))]
    #[case::relative_url(product_named("https://shop.example/armoire/", "", "/armoire/"))]
    #[case::fragment_only(product_named("https://shop.example/armoire/", "", "#product"))]
    #[case::another_host(product_named(
        "https://shop.example/armoire/",
        "",
        "https://marketplace.example/item/123"
    ))]
    #[case::product_url_at_the_root(product_named(
        "https://shop.example/armoire/",
        "",
        "https://shop.example/"
    ))]
    #[case::every_address_at_the_root(product_named(
        "https://shop.example/?p=12",
        &canonical("https://shop.example/"),
        "https://shop.example/armoire/"
    ))]
    #[case::microdata_url_of_the_page((
        page(
            "",
            r#"<div itemscope itemtype="https://schema.org/Product"><a itemprop="url" href="/armoire/">Armoire</a></div>"#
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::url_of_a_nested_offer((
        page(
            "",
            r#"<div itemscope itemtype="https://schema.org/Product"><div itemprop="offers" itemscope itemtype="https://schema.org/Offer"><a itemprop="url" href="/panier/">Buy</a></div></div>"#
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::link_inside_another_property((
        page(
            "",
            r#"<div itemscope itemtype="https://schema.org/Product"><span itemprop="brand"><a itemprop="url" href="/marke/thonet/">Thonet</a></span></div>"#
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::collection_page_nested_in_the_product((
        json_ld(r#"{"@type": "Product", "isRelatedTo": {"@type": "CollectionPage"}}"#),
        url("https://shop.example/armoire/")
    ))]
    #[case::collection_page_of_another_vocabulary((
        page(
            r#"<script type="application/ld+json">{"@context": {"@vocab": "https://example.com/ns#"}, "@type": "CollectionPage"}</script><script type="application/ld+json">{"@type": "Product"}</script>"#,
            ""
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::item_page((
        json_ld(
            r#"{"@context": "https://schema.org", "@graph": [{"@type": ["WebPage", "ItemPage"]}, {"@type": "Product"}]}"#
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::only_a_relative_canonical_names_the_product(product_named(
        "https://shop.example/p?id=7",
        &canonical("/armoire/"),
        "https://shop.example/armoire/"
    ))]
    #[case::only_og_url_names_the_product(product_named(
        "https://shop.example/p?id=7",
        r#"<meta property="og:url" content="https://shop.example/armoire/">"#,
        "/armoire/"
    ))]
    #[case::a_related_microdata_card_beside_the_json_ld_product((
        page(
            r#"<script type="application/ld+json">{"@type": "Product", "url": "https://shop.example/armoire/"}</script>"#,
            r#"<div itemscope itemtype="https://schema.org/Product"><a itemprop="url" href="/commode/">Commode</a></div>"#
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::ids_with_a_variant_number(product_named(
        "https://shop.example/p/10001",
        "",
        "https://shop.example/p/10001-1"
    ))]
    #[case::product_url_by_its_id(product_named(
        "https://shop.example/l/12345-vase-rot",
        "",
        "https://shop.example/l/12345"
    ))]
    #[case::plus_and_space(product_named(
        "https://shop.example/vase+rot",
        "",
        "https://shop.example/vase%20rot"
    ))]
    #[case::index_file(product_named(
        "https://shop.example/shop/vase/index.html",
        "",
        "https://shop.example/shop/vase/"
    ))]
    #[case::shtml_extension(product_named(
        "https://shop.example/vase.shtml",
        "",
        "https://shop.example/vase"
    ))]
    #[case::stray_category_link_in_the_product_block((
        page(
            "",
            r#"<div itemscope itemtype="http://schema.org/Product"><meta itemprop="url" content="https://shop.example/armoire/"><h1 itemprop="name">Armoire</h1><span itemprop="category"><a itemprop="url" href="/mobilier/">Mobilier</a></span></div>"#
        ),
        url("https://shop.example/armoire/")
    ))]
    #[case::url_array_with_a_translation((
        json_ld(r#"{"@type": "Product", "url": ["https://shop.example/armoire/", "https://shop.example/en/wardrobe/"]}"#),
        url("https://shop.example/armoire/")
    ))]
    #[case::translated_page_named_by_its_default_language(product_named(
        "https://shop.example/en/products/oak-chair",
        r#"<link rel="canonical" href="https://shop.example/en/products/oak-chair"><link rel="alternate" hreflang="de" href="https://shop.example/products/eichenstuhl">"#,
        "https://shop.example/products/eichenstuhl"
    ))]
    #[case::prestashop_combination_of_a_year_like_id(product_named(
        "https://shop.example/men/1234-kommode.html",
        "",
        "https://shop.example/men/1234-5678-kommode.html#/1-size-s"
    ))]
    #[case::id_of_the_page((
        json_ld(r#"{"@type": "Product", "@id": "https://shop.example/armoire/#product"}"#),
        url("https://shop.example/armoire/")
    ))]
    #[case::relative_id((
        json_ld(r#"{"@type": "Product", "@id": "product-123"}"#),
        url("https://shop.example/armoire/")
    ))]
    #[case::id_at_the_root((
        json_ld(r#"{"@type": "Product", "@id": "https://shop.example/#/schema/product/12"}"#),
        url("https://shop.example/armoire/")
    ))]
    #[case::short_id_alone(product_named(
        "https://shop.example/l/123",
        "",
        "https://shop.example/l/123-vase"
    ))]
    #[case::short_id_joined_to_the_page_s_slug(product_named(
        "https://shop.example/l/123-vase",
        "",
        "https://shop.example/l/123"
    ))]
    #[case::prestashop_combination_of_a_short_id(product_named(
        "https://shop.example/vasen/12-meissen-vase.html",
        "",
        "https://shop.example/vasen/12-1999-meissen-vase.html"
    ))]
    fn should_find_the_page_product_when_its_markup_names_no_other_page(
        #[case] fetched: (String, Url),
    ) {
        let (html, page_url) = fetched;

        assert!(describes_one_product(&html, &page_url), "{page_url} {html}");
    }

    #[rstest::rstest]
    #[case::plain_slug("https://shop.example/mobilier/", &["mobilier"], &[])]
    #[case::prestashop_ids("https://shop.example/men/1-1-hummingbird-printed-t-shirt.html", &["1-1-hummingbird-printed-t-shirt", "1-hummingbird-printed-t-shirt", "hummingbird-printed-t-shirt"], &[])]
    #[case::prestashop_combination("https://shop.example/men/1234-5678-kommode.html", &["1234-5678-kommode", "1234-kommode"], &[])]
    #[case::prestashop_combination_of_a_short_id("https://shop.example/vasen/12-1999-meissen-vase.html", &["12-1999-meissen-vase", "12-meissen-vase", "1999-meissen-vase"], &[])]
    #[case::year_is_part_of_the_slug("https://shop.example/stuhl-1900/", &["stuhl-1900"], &[])]
    #[case::ids_before_and_after("https://shop.example/12345-vase_678", &["12345", "12345-vase_678", "vase"], &["678"])]
    #[case::hallmark_after_the_slug("https://shop.example/gold-585/", &["gold", "gold-585"], &["585"])]
    #[case::ids_alone("https://shop.example/p/123-456", &["123", "123-456", "456"], &[])]
    #[case::decoded_and_lowercased("https://shop.example/%C3%84rmel-Bluse", &["ärmel-bluse"], &[])]
    #[case::past_an_index_file("https://shop.example/vase/index.php", &["vase"], &[])]
    #[case::root("https://shop.example/", &[], &[])]
    #[case::root_index_file("https://shop.example/index.php?route=product/product&product_id=42", &[], &[])]
    fn should_read_the_keys_a_page_goes_by(
        #[case] address: &str,
        #[case] names: &[&str],
        #[case] short_ids: &[&str],
    ) {
        let owned = |keys: &[&str]| keys.iter().map(|key| (*key).to_owned()).collect();

        assert_eq!(
            url_keys(&url(address)),
            AddressKeys {
                names: owned(names),
                short_ids: owned(short_ids),
            }
        );
    }

    #[rstest::rstest]
    #[case::percent_escapes("caf%C3%A9-%c3%a9", "café-é")]
    #[case::invalid_escapes("50%-off%zz%+5", "50%-off%zz%+5")]
    #[case::truncated_escape("chair%C", "chair%C")]
    fn should_decode_percent_escapes(#[case] text: &str, #[case] decoded: &str) {
        assert_eq!(percent_decoded(text), decoded);
    }

    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/html")
            .join(name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read fixture {}: {error}", path.display()))
    }

    /// Real shop pages, fetched from their product URLs: product pages marked up in JSON-LD, a
    /// WooCommerce or Yoast `@graph`, a Shopify page whose theme and app both describe the product,
    /// or microdata, show their product; product pages without structured product markup show none.
    #[rstest::rstest]
    #[case::woocommerce_graph(
        "antik-und-stil_available.html",
        "https://antik-und-stil.com/produkt/runder-esstisch-mit-marmorplatte-biedermeier-ca-1850-antik-stil/",
        true
    )]
    #[case::item_page_graph(
        "georgianantiques_available.html",
        "https://www.georgianantiques.net/product/pair-of-mid-victorian-figured-mahogany-three-drawer-jewellery-drawers/",
        true
    )]
    #[case::shopify_theme_and_app(
        "hickmet_poa.html",
        "https://hickmet.com/collections/bronze/products/demetre-chiparus-venetian-lady-9685",
        true
    )]
    #[case::shopify_product_group(
        "nicholaswells_available.html",
        "https://nicholaswells.com/products/borghese-vase",
        true
    )]
    #[case::single_node(
        "proantic_available.html",
        "https://www.proantic.com/1186805-vue-de-gdsank-danzig-ecole-hollandaise-1672-monogramme.html",
        true
    )]
    #[case::website_and_product(
        "chairish_available.html",
        "https://www.chairish.com/product/26206792/tall-pair-of-palm-beach-style-palm-tree-candle-holders",
        true
    )]
    #[case::microdata(
        "weitze_available.html",
        "https://www.weitze.net/militaria/00/Reichswehr_Wehrmacht_Paar_Schulterknoepfe_fuer_einen_Soldaten_der_6_Kompanie__405500.html",
        true
    )]
    #[case::yoast_graph_without_product(
        "collingeantiques_listed.html",
        "https://www.collingeantiques.com/product/walnut-dumb-waiter-c-1880/",
        false
    )]
    #[case::sold_page_without_product(
        "collingeantiques_sold.html",
        "https://www.collingeantiques.com/product/18th-c-dresser-base/",
        false
    )]
    #[case::no_structured_data(
        "lot-tissimo_listed.html",
        "https://www.lot-tissimo.com/de-de/auction-catalogues/kunstauktionshaus-leipzig/catalogue-id-leipzig10033/lot-a2850590-e73c-4cce-9386-b3fd00b49bfd",
        false
    )]
    fn should_read_the_product_markup_of_real_shop_pages(
        #[case] name: &str,
        #[case] page_url: &str,
        #[case] product: bool,
    ) {
        assert_eq!(
            describes_one_product(&fixture(name), &url(page_url)),
            product,
            "{name}"
        );
    }
}
