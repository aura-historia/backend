//! Fetching an item URL of a listing-row rule as its row
//! (`docs/crawler/extraction-and-review.md#listing-rows`). [`ListingRowFetcher`] wraps the
//! crawler's fetcher, so the scraper, its schema seeds and the review server all see an item as
//! the row alone; every other URL passes through unchanged.

use super::{DomainFetchStats, FetchError, FetchedHtml, HtmlFetcher};
use crate::network::policy::canonical_crawl_host;
use crate::spider::classification::listing_rows::{
    ListingRowRules, ListingRows, RowLookup, item_url, listing_page_url, row_key,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// How long a fetched listing page serves the items on it, so a scrape of its items fetches it
/// once rather than once per item.
const LISTING_PAGE_TTL: Duration = Duration::from_secs(10 * 60);
/// How long a host's rule is reused before it is read again.
const RULE_TTL: Duration = Duration::from_secs(60);
/// The most listing pages kept at once.
const MAX_CACHED_PAGES: usize = 64;

/// Why an item URL's listing page served no row for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingRowFinding {
    /// The page shows rows, but none with the item's key: the item is gone from it.
    Gone,
    /// The page shows no row at all, which says nothing about the item.
    NoRows,
    /// The host's ListingSource has no listing-row rule, so the URL names no row.
    NoRule,
    /// The host's rule could not be read or applied.
    RuleUnavailable,
}

impl std::fmt::Display for ListingRowFinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Gone => "is gone from its listing page",
            Self::NoRows => "not found: the listing page shows no rows",
            Self::NoRule => "not found: the host has no listing-row rule",
            Self::RuleUnavailable => "not found: the host's listing-row rule is unavailable",
        })
    }
}

type CachedPage = Arc<tokio::sync::Mutex<Option<(Instant, FetchedHtml)>>>;

pub struct ListingRowFetcher {
    inner: Arc<dyn HtmlFetcher>,
    rules: Arc<dyn ListingRowRules>,
    host_rules: Mutex<HashMap<String, (Instant, Option<ListingRows>)>>,
    pages: Mutex<HashMap<Url, CachedPage>>,
}

impl ListingRowFetcher {
    pub fn new(inner: Arc<dyn HtmlFetcher>, rules: Arc<dyn ListingRowRules>) -> Self {
        Self {
            inner,
            rules,
            host_rules: Mutex::new(HashMap::new()),
            pages: Mutex::new(HashMap::new()),
        }
    }

    async fn rule_on(&self, url: &Url) -> Result<ListingRows, ListingRowFinding> {
        let host = canonical_crawl_host(url.host_str().unwrap_or_default());
        let cached = lock(&self.host_rules)
            .get(&host)
            .filter(|(read_at, _)| read_at.elapsed() < RULE_TTL)
            .map(|(_, rule)| rule.clone());
        let rule = match cached {
            Some(rule) => rule,
            None => {
                let rule = self.rules.listing_rows_on(&host).await.map_err(|error| {
                    tracing::warn!(%host, error = %error, "Failed to read a host's listing-row rule");
                    ListingRowFinding::RuleUnavailable
                })?;
                lock(&self.host_rules).insert(host, (Instant::now(), rule.clone()));
                rule
            }
        };
        rule.ok_or(ListingRowFinding::NoRule)
    }

    /// The listing page `page_url`, fetched at most once per [`LISTING_PAGE_TTL`]: concurrent
    /// fetches of one page wait for the first. A failed fetch is not kept.
    async fn listing_page(&self, page_url: &Url) -> Result<FetchedHtml, FetchError> {
        let slot = {
            let mut pages = lock(&self.pages);
            if pages.len() >= MAX_CACHED_PAGES {
                // Pages no fetch holds are dropped; the cache only spares refetches within a
                // scrape of one page's items.
                pages.retain(|_, slot| Arc::strong_count(slot) > 1);
            }
            Arc::clone(pages.entry(page_url.clone()).or_default())
        };
        let mut cached = slot.lock().await;
        if let Some((fetched_at, page)) = cached.as_ref()
            && fetched_at.elapsed() < LISTING_PAGE_TTL
        {
            return Ok(page.clone());
        }
        let page = self.inner.fetch(page_url).await?;
        *cached = Some((Instant::now(), page.clone()));
        Ok(page)
    }

    async fn fetch_row(&self, url: &Url, key: &str) -> Result<FetchedHtml, FetchError> {
        let finding = |finding| FetchError::ListingRow {
            item_url: url.clone(),
            finding,
        };
        let rule = self.rule_on(url).await.map_err(finding)?;
        let page = self.listing_page(&listing_page_url(url)).await?;
        match rule.row(&page.html, key) {
            Ok(RowLookup::Found(document)) => Ok(FetchedHtml::new(
                document,
                item_url(&page.final_url, key),
                page.status,
            )),
            Ok(RowLookup::Gone) => Err(finding(ListingRowFinding::Gone)),
            Ok(RowLookup::NoRows) => Err(finding(ListingRowFinding::NoRows)),
            Err(_) => Err(finding(ListingRowFinding::RuleUnavailable)),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[async_trait::async_trait]
impl HtmlFetcher for ListingRowFetcher {
    async fn fetch(&self, url: &Url) -> Result<FetchedHtml, FetchError> {
        match row_key(url) {
            Some(key) => self.fetch_row(url, &key).await,
            None => self.inner.fetch(url).await,
        }
    }

    fn domain_fetch_stats(&self, domain: &str) -> Option<DomainFetchStats> {
        self.inner.domain_fetch_stats(domain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::scraper_service::html_fetcher::MockHtmlFetcher;
    use crate::spider::classification::listing_rows::{MockListingRowRules, RowKey};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const STORE: &str = r#"<html><body>
        <div id="cc-m-product-1"><h4>Landschaft 1942</h4></div>
        <div id="cc-m-product-2"><h4>Stillleben</h4></div></body></html>"#;

    fn jimdo_rule() -> ListingRows {
        ListingRows {
            row: "div[id^=cc-m-product-]".to_owned(),
            key: RowKey::Attribute {
                name: "id".to_owned(),
            },
        }
    }

    fn rules(rule: Option<ListingRows>) -> Arc<dyn ListingRowRules> {
        let mut rules = MockListingRowRules::new();
        rules.expect_listing_rows_on().returning(move |_| {
            let rule = rule.clone();
            Box::pin(async move { Ok(rule) })
        });
        Arc::new(rules)
    }

    /// A shop serving `STORE` at every URL, counting the fetches.
    fn store(fetches: Arc<AtomicUsize>) -> Arc<dyn HtmlFetcher> {
        let mut fetcher = MockHtmlFetcher::new();
        fetcher.expect_fetch().returning(move |url| {
            fetches.fetch_add(1, Ordering::SeqCst);
            let page = FetchedHtml::new(STORE.to_owned(), url.clone(), reqwest::StatusCode::OK);
            Box::pin(async move { Ok(page) })
        });
        Arc::new(fetcher)
    }

    fn url(spelling: &str) -> Url {
        Url::parse(spelling).unwrap_or_else(|error| panic!("{spelling}: {error}"))
    }

    #[tokio::test]
    async fn should_serve_each_item_as_its_row_from_one_fetch_of_the_listing_page() {
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetcher =
            ListingRowFetcher::new(store(Arc::clone(&fetches)), rules(Some(jimdo_rule())));

        let first = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;
        let second = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-2",
            ))
            .await;

        let first = first.unwrap_or_else(|error| panic!("{error}"));
        assert!(first.html.contains("Landschaft 1942") && !first.html.contains("Stillleben"));
        assert_eq!(
            first.final_url.as_str(),
            "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1"
        );
        assert!(second.is_ok_and(|row| row.html.contains("Stillleben")));
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            1,
            "one fetch of the listing page"
        );
    }

    #[tokio::test]
    async fn should_report_an_item_its_listing_page_no_longer_shows_as_gone() {
        let fetcher = ListingRowFetcher::new(
            store(Arc::new(AtomicUsize::new(0))),
            rules(Some(jimdo_rule())),
        );

        let fetched = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-9",
            ))
            .await;

        assert!(matches!(
            fetched,
            Err(FetchError::ListingRow {
                finding: ListingRowFinding::Gone,
                ..
            })
        ));
    }

    /// Without a rule the shop would answer the whole listing page, which is no item.
    #[tokio::test]
    async fn should_fetch_no_item_url_on_a_host_without_a_rule() {
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetcher = ListingRowFetcher::new(store(Arc::clone(&fetches)), rules(None));

        let fetched = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;

        assert!(matches!(
            fetched,
            Err(FetchError::ListingRow {
                finding: ListingRowFinding::NoRule,
                ..
            })
        ));
        assert_eq!(fetches.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn should_pass_every_other_url_through() {
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetcher = ListingRowFetcher::new(store(Arc::clone(&fetches)), rules(None));

        let fetched = fetcher.fetch(&url("https://maisondora.de/gemaelde/")).await;

        assert!(fetched.is_ok_and(|page| page.html == STORE));
    }
}
