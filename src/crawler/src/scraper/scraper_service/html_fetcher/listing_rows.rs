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
    /// The page, no older than its own latest scrape, shows rows under the host's current rule,
    /// but none with the item's key: the item is gone from it.
    Gone,
    /// The page shows no row at all, which says nothing about the item.
    NoRows,
    /// The page shows the item's key on more than one row, so none is the item's.
    Ambiguous,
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
            Self::Ambiguous => "not found: the listing page shows its key on several rows",
            Self::NoRule => "not found: the host has no listing-row rule",
            Self::RuleUnavailable => "not found: the host's listing-row rule is unavailable",
        })
    }
}

/// Whether a read may be served from the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freshness {
    Cached,
    Fresh,
}

type PageSlot = Arc<tokio::sync::Mutex<Option<(Instant, FetchedHtml)>>>;

/// Why a host's rule could not be read or applied.
type RuleError = Arc<dyn std::error::Error + Send + Sync>;

/// A cached listing page and when its slot was created, for eviction.
struct CachedPage {
    created: Instant,
    slot: PageSlot,
}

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

    /// The rule of `url`'s host, read again when `freshness` asks for it or the cached one is
    /// older than [`RULE_TTL`]; the second value says whether it came from the cache.
    async fn rule_on(
        &self,
        url: &Url,
        freshness: Freshness,
    ) -> Result<(ListingRows, Freshness), (ListingRowFinding, Option<RuleError>)> {
        let host = canonical_crawl_host(url.host_str().unwrap_or_default());
        let cached = (freshness == Freshness::Cached)
            .then(|| {
                lock(&self.host_rules)
                    .get(&host)
                    .filter(|(read_at, _)| read_at.elapsed() < RULE_TTL)
                    .map(|(_, rule)| rule.clone())
            })
            .flatten();
        let (rule, read) = match cached {
            Some(rule) => (rule, Freshness::Cached),
            None => {
                let rule = self.rules.listing_rows_on(&host).await.map_err(|error| {
                    tracing::warn!(%host, error = %error, "Failed to read a host's listing-row rule");
                    (ListingRowFinding::RuleUnavailable, Some(RuleError::from(error)))
                })?;
                lock(&self.host_rules).insert(host, (Instant::now(), rule.clone()));
                (rule, Freshness::Fresh)
            }
        };
        rule.map(|rule| (rule, read))
            .ok_or((ListingRowFinding::NoRule, None))
    }

    fn page_slot(&self, page_url: &Url) -> PageSlot {
        let mut pages = lock(&self.pages);
        if !pages.contains_key(page_url) && pages.len() >= MAX_CACHED_PAGES {
            // Expired pages go first, then the oldest; a page a fetch still holds stays.
            pages.retain(|_, page| {
                Arc::strong_count(&page.slot) > 1 || page.created.elapsed() < LISTING_PAGE_TTL
            });
            if pages.len() >= MAX_CACHED_PAGES
                && let Some(oldest) = pages
                    .iter()
                    .filter(|(_, page)| Arc::strong_count(&page.slot) == 1)
                    .min_by_key(|(_, page)| page.created)
                    .map(|(url, _)| url.clone())
            {
                pages.remove(&oldest);
            }
        }
        Arc::clone(
            &pages
                .entry(page_url.clone())
                .or_insert_with(|| CachedPage {
                    created: Instant::now(),
                    slot: PageSlot::default(),
                })
                .slot,
        )
    }

    /// The listing page `page_url`, fetched at most once per [`LISTING_PAGE_TTL`]: concurrent
    /// fetches of one page wait for the first. A failed fetch is not kept.
    async fn listing_page(&self, page_url: &Url) -> Result<FetchedHtml, FetchError> {
        let slot = self.page_slot(page_url);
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

    /// The row `key` of the listing page `url` names. The page's copy is never older than the
    /// page's own latest scrape, which registered the item ([`Self::keep_listing_page`]), so an
    /// item it does not show is gone, once the host's rule, read again, agrees: a rule a human
    /// just changed never removes an item. A listing page that moved to a page without rows, such
    /// as a deleted category sent to the homepage, is answered as the shop answered it, so the
    /// scraper judges the redirect as for any product URL.
    async fn fetch_row(&self, url: &Url, key: &str) -> Result<FetchedHtml, FetchError> {
        let page_url = listing_page_url(url);
        let (mut rule, rule_read) = self
            .rule_on(url, Freshness::Cached)
            .await
            .map_err(|(finding, source)| row_error(url, finding, source))?;
        // A listing page that left its host takes its items along, so the redirect names the
        // item's URL there and counts as the item's own, as a product page's would.
        let page = match self.listing_page(&page_url).await {
            Err(FetchError::RedirectOffHost { target }) => {
                return Err(FetchError::RedirectOffHost {
                    target: item_url(&target, key),
                });
            }
            page => page?,
        };
        let mut lookup = rule.row(&page.html, key);
        if lookup == Ok(RowLookup::Gone) && rule_read == Freshness::Cached {
            (rule, _) = self
                .rule_on(url, Freshness::Fresh)
                .await
                .map_err(|(finding, source)| row_error(url, finding, source))?;
            lookup = rule.row(&page.html, key);
        }
        let moved = page.final_url != page_url;
        let finding = match lookup {
            Ok(RowLookup::Found(document)) => {
                // The item keeps its own URL unless its listing page moved.
                let final_url = if moved {
                    item_url(&page.final_url, key)
                } else {
                    url.clone()
                };
                return Ok(FetchedHtml::new(document, final_url, page.status));
            }
            Ok(RowLookup::NoRows) if moved => return Ok(page),
            Ok(RowLookup::Gone) => ListingRowFinding::Gone,
            Ok(RowLookup::NoRows) => ListingRowFinding::NoRows,
            Ok(RowLookup::Ambiguous) => ListingRowFinding::Ambiguous,
            Err(error) => {
                tracing::warn!(item_url = %url, error = %error, "A host's listing-row rule does not apply");
                return Err(row_error(
                    url,
                    ListingRowFinding::RuleUnavailable,
                    Some(Arc::new(error)),
                ));
            }
        };
        Err(row_error(url, finding, None))
    }

    /// Keeps `page`, fetched at `url` for its own scrape, as the copy its items read, under the
    /// URL asked for and the one it ended on, so no copy is older than the page's latest scrape
    /// and every item that scrape registers is on it. A copy an item's fetch still holds is
    /// dropped instead, so the next read fetches the page afresh.
    fn keep_listing_page(&self, url: &Url, page: &FetchedHtml) {
        let mut pages = lock(&self.pages);
        for page_url in [url, &page.final_url] {
            let Some(cached) = pages.get(page_url) else {
                continue;
            };
            let kept = cached
                .slot
                .try_lock()
                .map(|mut slot| *slot = Some((Instant::now(), page.clone())))
                .is_ok();
            if !kept {
                pages.remove(page_url);
            }
        }
    }
}

fn row_error(item_url: &Url, finding: ListingRowFinding, source: Option<RuleError>) -> FetchError {
    FetchError::ListingRow {
        item_url: item_url.clone(),
        finding,
        source,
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
        if let Some(key) = row_key(url) {
            return self.fetch_row(url, &key).await;
        }
        let page = self.inner.fetch(url).await?;
        self.keep_listing_page(url, &page);
        Ok(page)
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

    /// A shop whose listing page shows a third item from its second fetch on, counting the fetches.
    fn growing_store(fetches: Arc<AtomicUsize>) -> Arc<dyn HtmlFetcher> {
        let mut shop = MockHtmlFetcher::new();
        shop.expect_fetch().returning(move |url| {
            let html = if fetches.fetch_add(1, Ordering::SeqCst) == 0 {
                STORE.to_owned()
            } else {
                STORE.replace(
                    "</body>",
                    r#"<div id="cc-m-product-3"><h4>Neu</h4></div></body>"#,
                )
            };
            let page = FetchedHtml::new(html, url.clone(), reqwest::StatusCode::OK);
            Box::pin(async move { Ok(page) })
        });
        Arc::new(shop)
    }

    /// The listing page's scrape registers a new item after another item's scrape cached the page:
    /// the scrape's own fetch replaces the copy, so the new item is on it.
    #[tokio::test]
    async fn should_show_an_item_the_listing_page_scrape_registered_after_the_page_was_cached() {
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetcher = ListingRowFetcher::new(
            growing_store(Arc::clone(&fetches)),
            rules(Some(jimdo_rule())),
        );

        let first = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;
        let scrape = fetcher.fetch(&url("https://maisondora.de/gemaelde/")).await;
        let new_item = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-3",
            ))
            .await;

        assert!(first.is_ok() && scrape.is_ok());
        assert!(
            new_item.as_ref().is_ok_and(|row| row.html.contains("Neu")),
            "{new_item:?}"
        );
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            2,
            "the item read the scrape's copy"
        );
    }

    /// An item's fetch that still holds the copy cannot take the scrape's: the copy is dropped, so
    /// the next item fetches the page afresh rather than read one older than the scrape.
    #[tokio::test]
    async fn should_drop_a_copy_an_item_fetch_holds_when_the_listing_page_is_scraped() {
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetcher = ListingRowFetcher::new(
            growing_store(Arc::clone(&fetches)),
            rules(Some(jimdo_rule())),
        );
        let page_url = url("https://maisondora.de/gemaelde/");
        let first = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;
        let held = fetcher.page_slot(&page_url);
        let holding = held.lock().await;

        let scrape = fetcher.fetch(&page_url).await;
        drop(holding);
        let new_item = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-3",
            ))
            .await;

        assert!(first.is_ok() && scrape.is_ok());
        assert!(
            new_item.as_ref().is_ok_and(|row| row.html.contains("Neu")),
            "{new_item:?}"
        );
        assert_eq!(fetches.load(Ordering::SeqCst), 3);
    }

    /// Items gone from the page cost no further fetch of it, however many there are.
    #[tokio::test]
    async fn should_fetch_the_listing_page_once_for_every_item_it_no_longer_shows() {
        let fetches = Arc::new(AtomicUsize::new(0));
        let fetcher =
            ListingRowFetcher::new(store(Arc::clone(&fetches)), rules(Some(jimdo_rule())));

        let gone = futures::future::join_all((7..10).map(|key| {
            let item = url(&format!(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-{key}"
            ));
            let fetcher = &fetcher;
            async move { fetcher.fetch(&item).await }
        }))
        .await;

        assert!(gone.iter().all(|fetched| matches!(
            fetched,
            Err(FetchError::ListingRow {
                finding: ListingRowFinding::Gone,
                ..
            })
        )));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    /// A human changed the rule's key within the rule's cache time: the item, keyed by the new
    /// rule, is not judged gone under the old one.
    #[tokio::test]
    async fn should_read_the_rule_again_before_judging_an_item_gone() {
        let by_title = ListingRows {
            row: "div[id^=cc-m-product-]".to_owned(),
            key: RowKey::Text {
                selector: "h4".to_owned(),
            },
        };
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let mut rules = MockListingRowRules::new();
        rules.expect_listing_rows_on().returning(move |_| {
            let rule = if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                jimdo_rule()
            } else {
                by_title.clone()
            };
            Box::pin(async move { Ok(Some(rule)) })
        });
        let fetcher = ListingRowFetcher::new(store(Arc::new(AtomicUsize::new(0))), Arc::new(rules));
        let first = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;

        let renamed = fetcher
            .fetch(&url("https://maisondora.de/gemaelde/?aura-row=Stillleben"))
            .await;

        assert!(first.is_ok());
        assert!(
            renamed
                .as_ref()
                .is_ok_and(|row| row.html.contains("Stillleben")),
            "{renamed:?}"
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    /// A deleted category the shop sends to its homepage: the item is answered as the homepage, so
    /// the scraper judges the redirect as for any product URL.
    #[tokio::test]
    async fn should_answer_an_item_whose_listing_page_moved_to_a_page_without_rows_as_the_shop_did()
    {
        let mut shop = MockHtmlFetcher::new();
        shop.expect_fetch().returning(|_| {
            let page = FetchedHtml::new(
                "<html><body><h1>Willkommen</h1></body></html>".to_owned(),
                Url::parse("https://maisondora.de/").unwrap_or_else(|error| panic!("{error}")),
                reqwest::StatusCode::OK,
            );
            Box::pin(async move { Ok(page) })
        });
        let fetcher = ListingRowFetcher::new(Arc::new(shop), rules(Some(jimdo_rule())));

        let fetched = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;

        assert!(
            fetched
                .as_ref()
                .is_ok_and(|page| page.final_url.as_str() == "https://maisondora.de/"
                    && page.html.contains("Willkommen")),
            "{fetched:?}"
        );
    }

    /// A listing page that left its host takes its items along: the item's redirect names its URL
    /// on the new host, so it reads as the item's own move.
    #[tokio::test]
    async fn should_redirect_an_item_whose_listing_page_left_its_host_to_its_url_there() {
        let mut shop = MockHtmlFetcher::new();
        shop.expect_fetch().returning(|_| {
            Box::pin(async {
                Err(FetchError::RedirectOffHost {
                    target: Url::parse("https://maisondora.com/gemaelde/")
                        .unwrap_or_else(|error| panic!("{error}")),
                })
            })
        });
        let fetcher = ListingRowFetcher::new(Arc::new(shop), rules(Some(jimdo_rule())));

        let fetched = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;

        assert!(
            matches!(&fetched, Err(FetchError::RedirectOffHost { target })
                if target.as_str() == "https://maisondora.com/gemaelde/?aura-row=cc-m-product-1"),
            "{fetched:?}"
        );
    }

    /// A rule whose read fails keeps why, for the scraper's details.
    #[tokio::test]
    async fn should_keep_why_a_hosts_rule_could_not_be_read() {
        let mut rules = MockListingRowRules::new();
        rules.expect_listing_rows_on().returning(|_| {
            Box::pin(async { Err::<Option<ListingRows>, _>("database unavailable".into()) })
        });
        let fetcher = ListingRowFetcher::new(store(Arc::new(AtomicUsize::new(0))), Arc::new(rules));

        let fetched = fetcher
            .fetch(&url(
                "https://maisondora.de/gemaelde/?aura-row=cc-m-product-1",
            ))
            .await;

        assert!(
            matches!(&fetched, Err(FetchError::ListingRow {
                finding: ListingRowFinding::RuleUnavailable,
                source: Some(source),
                ..
            }) if source.to_string() == "database unavailable"),
            "{fetched:?}"
        );
    }

    #[tokio::test]
    async fn should_keep_the_item_url_as_requested_when_its_listing_page_did_not_move() {
        let fetcher = ListingRowFetcher::new(
            store(Arc::new(AtomicUsize::new(0))),
            rules(Some(jimdo_rule())),
        );
        let item = url("https://maisondora.de/gemaelde/?cat=a%20b&aura-row=cc-m-product-1");

        let fetched = fetcher.fetch(&item).await;

        assert!(fetched.is_ok_and(|row| row.final_url == item));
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
