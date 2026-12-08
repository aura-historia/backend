//! Test-only helpers shared by the frontier's test modules.

use regex::{Regex, RegexSet};
use spider::CaseInsensitiveString;
use std::sync::Arc;
use url::Url;

use super::{CrawlSeeds, FollowRules, FoundLinks, FrontierOrder, FrontierSeeds, MAX_SEED_URLS};
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::discovery::known_pages::{KnownPageAnswers, KnownPages};
use crate::spider::discovery::website_spider::configured_host_whitelist;

pub(super) fn url(path: &str) -> Url {
    Url::parse(&format!("https://shop.example{path}")).unwrap()
}

/// The rules Spider follows links by on a crawl of `https://shop.example/`.
pub(super) fn follow_rules(deny: &str) -> FollowRules {
    let root = url("/");
    let host_whitelist = Regex::new(&configured_host_whitelist(&root).unwrap()).unwrap();
    FollowRules::new(
        root,
        host_whitelist,
        Arc::new(RegexSet::new([deny]).unwrap()),
    )
}

pub(super) fn spellings(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| url(path).to_string()).collect()
}

/// The carried frontier `paths`, longest-waiting first.
pub(super) fn carried(paths: &[&str]) -> FrontierSeeds {
    FrontierSeeds::split(spellings(paths), &FrontierOrder::default(), MAX_SEED_URLS)
}

pub(super) fn seeded(seeds: &FrontierSeeds) -> Vec<String> {
    seeds.seeded().cloned().collect()
}

pub(super) fn deferred(seeds: &FrontierSeeds) -> Vec<String> {
    seeds
        .carried()
        .skip(seeds.seeded().len())
        .map(|(_, url)| url.clone())
        .collect()
}

/// The order of a ListingSource whose product pages match `/product/` and whose earlier crawls
/// found the pages of `unproductive` shapes leading to no new product page.
pub(super) fn order_demoting(unproductive: &[&str]) -> FrontierOrder {
    FrontierOrder::new(
        Some(ProductUrlPattern::parse(r"/product/").unwrap()),
        unproductive
            .iter()
            .map(|shape| {
                let yields = crate::spider::discovery::url_shape::ShapeYield {
                    pages: 500,
                    productive_pages: 0,
                };
                ((*shape).to_owned(), yields)
            })
            .collect(),
    )
}

pub(super) fn page_links(paths: &[&str]) -> Vec<CaseInsensitiveString> {
    paths
        .iter()
        .map(|path| CaseInsensitiveString::from(*path))
        .collect()
}

/// The stored product pages of a ListingSource storing `/product/stored-1/`.
pub(super) fn stored_product_pages() -> KnownPages {
    KnownPages::new(
        &url("/"),
        &CrawlSeeds {
            known: vec![url("/product/stored-1/")],
            ..CrawlSeeds::default()
        },
    )
}

/// The found links of a crawl that knows the [stored product pages](stored_product_pages)
/// and remembers at most `max_links` links.
pub(super) fn judging_found_links(max_links: usize) -> FoundLinks {
    judging_found_links_in(order_demoting(&[]), max_links)
}

pub(super) fn judging_found_links_in(order: FrontierOrder, max_links: usize) -> FoundLinks {
    FoundLinks::bounded(
        Arc::new(follow_rules(r"/denied")),
        order,
        Some(Arc::new(KnownPageAnswers::new(stored_product_pages()))),
        max_links,
    )
}

/// What the crawl of `found` judged, by shape.
pub(super) fn judged_shapes(found: &FoundLinks) -> Vec<(String, u32, u32)> {
    let discovery = found.frontier(&FrontierSeeds::default(), &stored_product_pages());
    let mut judged: Vec<_> = discovery
        .shape_yields
        .iter()
        .map(|(shape, yields)| (shape.to_owned(), yields.pages, yields.productive_pages))
        .collect();
    judged.sort();
    judged
}
