//! The seeds a ListingSource's next crawl starts from besides its root: the frontier its previous crawl
//! left unvisited, and the URLs an incremental crawl does not fetch again: its product URLs and
//! the URLs retired as duplicates of another
//! (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).

use async_trait::async_trait;
use listing_source_core::ListingSourceId;
use sqlx::PgPool;
use std::collections::{BTreeSet, HashSet};
use url::Url;

use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::classification::url_metadata::{CrawlerDisposition, UrlClass};
use crate::spider::classification::url_metadata_repository::{
    UrlMetadataRepositoryError, UrlMetadataRepositoryImpl,
};
use crate::spider::crawled_root::{CrawlOutcomeWrite, CrawledRoot};
use crate::spider::discovery::frontier::MAX_FRONTIER_URLS;
use crate::spider::discovery::url_shape::{ShapeYield, ShapeYields};
use crate::spider::utils::url::CrawledUrl;

/// Most known product URLs an incremental crawl skips; a larger shop's further product pages are
/// fetched again, which costs requests but loses nothing.
pub const MAX_KNOWN_URLS: i64 = 100_000;

/// Most frontier URLs one statement looks up, deletes or inserts, so a large frontier is read and
/// written in short statements instead of one that holds its connection for seconds.
const FRONTIER_CHUNK: usize = 1_000;

/// Most URL shapes a crawl loads the yields of, those with the most judged pages first.
const MAX_LOADED_SHAPES: i64 = 10_000;

/// The pages a URL shape's stored yield is scaled down to: once a crawl's pages take the sum
/// beyond twice this, both counts are scaled down to it, the productive pages rounded to the
/// nearest, so each crawl weighs in by the pages it judged and older crawls fade. Scaling only
/// past twice the window rounds once per window of pages, so a shape that each crawl judges a few
/// pages of keeps its share instead of losing a productive page to every crawl's rounding.
const SHAPE_YIELD_WINDOW: i32 = 1_000;

/// Most pages of one shape one crawl adds, which keeps the stored sums far from overflowing.
const MAX_SHAPE_PAGES_PER_CRAWL: u32 = 1_000_000;

/// Days after which the yield of a shape no crawl judged since is deleted.
const SHAPE_YIELD_RETENTION_DAYS: i32 = 60;

/// The stored URLs an incremental crawl does not fetch again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownUrls {
    /// The source's product URLs, which the crawl reports as known product pages it found linked.
    pub products: Vec<Url>,
    /// The URLs retired as duplicates of another, which are no product pages of their own.
    pub retired: Vec<Url>,
}

#[async_trait]
#[mockall::automock]
pub trait CrawlFrontierRepository: Send + Sync {
    /// Collapses the source's stored product URLs that the crawler would now spell differently
    /// onto that spelling, so a crawl pass starts from rows the scheduler does not scrape twice.
    async fn collapse_unnormalized_product_urls(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<(), UrlMetadataRepositoryError>;

    /// The URLs the source's previous crawls left unvisited, the longest-waiting first, at most
    /// [`MAX_FRONTIER_URLS`], without any whose page the crawler retired as a duplicate since,
    /// under either trailing-slash spelling.
    async fn load_frontier(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Vec<Url>, sqlx::Error>;

    /// The product URLs the source already stores and the URLs it retired as duplicates, at most
    /// [`MAX_KNOWN_URLS`] together.
    async fn known_urls(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<KnownUrls, sqlx::Error>;

    /// Replaces the source's frontier with what its latest crawl, of `root`, left unvisited,
    /// while the source still has that crawl root. A URL already stored keeps the time it was
    /// first left unvisited.
    async fn replace_frontier(
        &self,
        root: &CrawledRoot,
        frontier: &[Url],
    ) -> Result<CrawlOutcomeWrite, sqlx::Error>;

    /// What the pages of each URL shape led the source's crawls under `product_pattern` to, at
    /// most [`MAX_LOADED_SHAPES`] shapes, those with the most judged pages first. A yield judged
    /// under another pattern says nothing about this one's product pages, and one no crawl
    /// judged for [`SHAPE_YIELD_RETENTION_DAYS`] is stale; neither is loaded.
    async fn load_shape_yields(
        &self,
        listing_source_id: &ListingSourceId,
        product_pattern: &ProductUrlPattern,
    ) -> Result<ShapeYields, sqlx::Error>;

    /// Adds what the pages of the crawl of `root` under `product_pattern` led to, by URL shape,
    /// to the source's yields, while the source still has that crawl root: a shape's yield under
    /// another pattern is replaced. Deletes the yields no crawl judged for
    /// [`SHAPE_YIELD_RETENTION_DAYS`].
    async fn record_shape_yields(
        &self,
        root: &CrawledRoot,
        product_pattern: &ProductUrlPattern,
        shape_yields: &ShapeYields,
    ) -> Result<CrawlOutcomeWrite, sqlx::Error>;
}

pub struct CrawlFrontierRepositoryImpl {
    pool: PgPool,
}

impl CrawlFrontierRepositoryImpl {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// What turns a stored frontier into the one a crawl left: the URLs to delete and to insert, each
/// sorted. URLs in both stay as they are.
#[derive(Debug, Default, PartialEq, Eq)]
struct FrontierChange<'a> {
    removed: Vec<&'a str>,
    added: Vec<&'a str>,
}

impl<'a> FrontierChange<'a> {
    fn between(stored: &'a BTreeSet<String>, left: &'a BTreeSet<&'a str>) -> Self {
        Self {
            removed: stored
                .iter()
                .map(String::as_str)
                .filter(|url| !left.contains(url))
                .collect(),
            added: left
                .iter()
                .copied()
                .filter(|url| !stored.contains(*url))
                .collect(),
        }
    }
}

/// Stored URLs were absolute when written; one that no longer parses is invalid persisted state.
fn persisted_urls(rows: Vec<String>) -> Result<Vec<Url>, sqlx::Error> {
    rows.into_iter()
        .map(|url| Url::parse(&url).map_err(|error| sqlx::Error::Decode(Box::new(error))))
        .collect()
}

#[async_trait]
impl CrawlFrontierRepository for CrawlFrontierRepositoryImpl {
    async fn collapse_unnormalized_product_urls(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<(), UrlMetadataRepositoryError> {
        UrlMetadataRepositoryImpl::new(self.pool.clone())
            .collapse_unnormalized_product_urls(listing_source_id)
            .await
    }

    async fn load_frontier(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<Vec<Url>, sqlx::Error> {
        let frontier = persisted_urls(
            sqlx::query_scalar::<_, String>(
                "SELECT url FROM listing_source_crawl_frontier
                 WHERE listing_source_id = $1
                 ORDER BY found_at, url
                 LIMIT $2",
            )
            .bind(listing_source_id.as_uuid())
            .bind(i64::try_from(MAX_FRONTIER_URLS).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await?,
        )?;
        // A URL stored before its spelling changed, such as a MakeShop product URL with its
        // category and tracking parameters, is crawled in the spelling the crawler stores, once,
        // and judged retired or not in that spelling.
        let mut loaded = HashSet::new();
        let frontier: Vec<Url> = frontier
            .into_iter()
            .map(|url| CrawledUrl::new(url).as_url().clone())
            .filter(|url| loaded.insert(url.clone()))
            .collect();
        // Storage may keep a retired page under either trailing-slash spelling.
        let spellings_of = |url: &Url| CrawledUrl::new(url.clone()).page_spellings();
        let mut retired = HashSet::new();
        for chunk in frontier.chunks(FRONTIER_CHUNK) {
            let spellings: Vec<String> = chunk
                .iter()
                .flat_map(spellings_of)
                .map(String::from)
                .collect();
            retired.extend(
                sqlx::query_scalar::<_, String>(
                    "SELECT url FROM listing_source_urls
                     WHERE url = ANY($1::text[]) AND crawler_disposition = $2",
                )
                .bind(&spellings)
                .bind(CrawlerDisposition::Duplicate.as_str())
                .fetch_all(&self.pool)
                .await?,
            );
        }
        Ok(frontier
            .into_iter()
            .filter(|url| {
                !spellings_of(url)
                    .iter()
                    .any(|spelling| retired.contains(spelling.as_str()))
            })
            .collect())
    }

    async fn known_urls(
        &self,
        listing_source_id: &ListingSourceId,
    ) -> Result<KnownUrls, sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, bool)>(
            "SELECT url, crawler_disposition = $3 AS retired FROM listing_source_urls
             WHERE listing_source_id = $1 AND (url_class = $2 OR crawler_disposition = $3)
             ORDER BY url
             LIMIT $4",
        )
        .bind(listing_source_id.as_uuid())
        .bind(UrlClass::ProductListing.as_str())
        .bind(CrawlerDisposition::Duplicate.as_str())
        .bind(MAX_KNOWN_URLS)
        .fetch_all(&self.pool)
        .await?;
        let (retired, products): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|(_, retired)| *retired);
        let urls = |rows: Vec<(String, bool)>| {
            persisted_urls(rows.into_iter().map(|(url, _)| url).collect())
        };
        Ok(KnownUrls {
            products: urls(products)?,
            retired: urls(retired)?,
        })
    }

    /// The share lock on the source row holds back a move to another root, which updates that
    /// row and drops the frontier, until the new frontier is committed; a move that committed
    /// first leaves no row on the crawled root to lock. Only the URLs that changed are written,
    /// at most [`FRONTIER_CHUNK`] per statement.
    async fn replace_frontier(
        &self,
        root: &CrawledRoot,
        frontier: &[Url],
    ) -> Result<CrawlOutcomeWrite, sqlx::Error> {
        let left: BTreeSet<&str> = frontier.iter().map(Url::as_str).collect();
        let mut transaction = self.pool.begin().await?;
        let source_has_root = sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM listing_sources
             WHERE listing_source_id = $1 AND crawl_root_url = $2
             FOR SHARE",
        )
        .bind(root.listing_source_id.as_uuid())
        .bind(&root.crawl_root_url)
        .fetch_optional(&mut *transaction)
        .await?
        .is_some();
        if !source_has_root {
            return Ok(CrawlOutcomeWrite::RootMoved);
        }
        let stored: BTreeSet<String> = sqlx::query_scalar(
            "SELECT url FROM listing_source_crawl_frontier WHERE listing_source_id = $1",
        )
        .bind(root.listing_source_id.as_uuid())
        .fetch_all(&mut *transaction)
        .await?
        .into_iter()
        .collect();
        let change = FrontierChange::between(&stored, &left);
        for removed in change.removed.chunks(FRONTIER_CHUNK) {
            sqlx::query(
                "DELETE FROM listing_source_crawl_frontier
                 WHERE listing_source_id = $1 AND url = ANY($2::text[])",
            )
            .bind(root.listing_source_id.as_uuid())
            .bind(removed)
            .execute(&mut *transaction)
            .await?;
        }
        for added in change.added.chunks(FRONTIER_CHUNK) {
            sqlx::query(
                "INSERT INTO listing_source_crawl_frontier (listing_source_id, url)
                 SELECT $1, url FROM UNNEST($2::text[]) AS frontier(url)
                 ON CONFLICT DO NOTHING",
            )
            .bind(root.listing_source_id.as_uuid())
            .bind(added)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(CrawlOutcomeWrite::Recorded)
    }

    async fn load_shape_yields(
        &self,
        listing_source_id: &ListingSourceId,
        product_pattern: &ProductUrlPattern,
    ) -> Result<ShapeYields, sqlx::Error> {
        let rows = sqlx::query_as::<_, (String, i32, i32)>(
            "SELECT shape, pages_visited, productive_pages
             FROM listing_source_crawl_url_shapes
             WHERE listing_source_id = $1 AND product_pattern = $3
               AND updated >= now() - make_interval(days => $4)
             ORDER BY pages_visited DESC, shape
             LIMIT $2",
        )
        .bind(listing_source_id.as_uuid())
        .bind(MAX_LOADED_SHAPES)
        .bind(judged_under(product_pattern))
        .bind(SHAPE_YIELD_RETENTION_DAYS)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(shape, pages, productive_pages)| {
                Ok((shape, persisted_yield(pages, productive_pages)?))
            })
            .collect()
    }

    /// Locks the source row like [`Self::replace_frontier`], so a move to another root that
    /// deletes the shapes cannot interleave.
    async fn record_shape_yields(
        &self,
        root: &CrawledRoot,
        product_pattern: &ProductUrlPattern,
        shape_yields: &ShapeYields,
    ) -> Result<CrawlOutcomeWrite, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let source_has_root = sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM listing_sources
             WHERE listing_source_id = $1 AND crawl_root_url = $2
             FOR SHARE",
        )
        .bind(root.listing_source_id.as_uuid())
        .bind(&root.crawl_root_url)
        .fetch_optional(&mut *transaction)
        .await?
        .is_some();
        if !source_has_root {
            return Ok(CrawlOutcomeWrite::RootMoved);
        }
        let mut shapes = Vec::with_capacity(shape_yields.len());
        let mut pages = Vec::with_capacity(shape_yields.len());
        let mut productive_pages = Vec::with_capacity(shape_yields.len());
        for (shape, yields) in shape_yields.iter().filter(|(_, yields)| yields.pages > 0) {
            let judged = yields.pages.min(MAX_SHAPE_PAGES_PER_CRAWL);
            shapes.push(shape);
            pages.push(i32::try_from(judged).unwrap_or(i32::MAX));
            productive_pages
                .push(i32::try_from(yields.productive_pages.min(judged)).unwrap_or(i32::MAX));
        }
        sqlx::query(
            "INSERT INTO listing_source_crawl_url_shapes AS stored
                 (listing_source_id, shape, product_pattern, pages_visited, productive_pages)
             SELECT $1, crawl.shape, $6,
                    CASE WHEN crawl.pages > 2 * $5 THEN $5 ELSE crawl.pages END,
                    CASE WHEN crawl.pages > 2 * $5
                         THEN (2 * $5 * crawl.productive::bigint + crawl.pages) / (2 * crawl.pages)
                         ELSE crawl.productive END
             FROM UNNEST($2::text[], $3::int[], $4::int[]) AS crawl(shape, pages, productive)
             ON CONFLICT (listing_source_id, shape) DO UPDATE SET
                 product_pattern = EXCLUDED.product_pattern,
                 pages_visited = CASE
                     WHEN stored.product_pattern <> EXCLUDED.product_pattern
                     THEN EXCLUDED.pages_visited
                     WHEN stored.pages_visited + EXCLUDED.pages_visited > 2 * $5 THEN $5
                     ELSE stored.pages_visited + EXCLUDED.pages_visited END,
                 productive_pages = CASE
                     WHEN stored.product_pattern <> EXCLUDED.product_pattern
                     THEN EXCLUDED.productive_pages
                     WHEN stored.pages_visited + EXCLUDED.pages_visited > 2 * $5
                     THEN (2 * $5 * (stored.productive_pages + EXCLUDED.productive_pages)::bigint
                           + stored.pages_visited + EXCLUDED.pages_visited)
                          / (2 * (stored.pages_visited + EXCLUDED.pages_visited))
                     ELSE stored.productive_pages + EXCLUDED.productive_pages END,
                 updated = now()",
        )
        .bind(root.listing_source_id.as_uuid())
        .bind(&shapes)
        .bind(&pages)
        .bind(&productive_pages)
        .bind(SHAPE_YIELD_WINDOW)
        .bind(judged_under(product_pattern))
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "DELETE FROM listing_source_crawl_url_shapes
             WHERE listing_source_id = $1 AND updated < now() - make_interval(days => $2)",
        )
        .bind(root.listing_source_id.as_uuid())
        .bind(SHAPE_YIELD_RETENTION_DAYS)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(CrawlOutcomeWrite::Recorded)
    }
}

/// How a shape yield stores the product pattern it was judged under: what the pattern takes, as
/// a JSON array of its matching, include and exclude, which no two patterns share.
fn judged_under(product_pattern: &ProductUrlPattern) -> String {
    serde_json::json!([
        product_pattern.matching().as_str(),
        product_pattern.include_source(),
        product_pattern.exclude_source(),
    ])
    .to_string()
}

/// A stored shape yield; counts the table's checks rule out are invalid persisted state.
fn persisted_yield(pages: i32, productive_pages: i32) -> Result<ShapeYield, sqlx::Error> {
    let invalid = || {
        sqlx::Error::Decode(format!("invalid URL shape yield {productive_pages}/{pages}").into())
    };
    let pages = u32::try_from(pages).map_err(|_| invalid())?;
    let productive_pages = u32::try_from(productive_pages).map_err(|_| invalid())?;
    if pages == 0 || productive_pages > pages {
        return Err(invalid());
    }
    Ok(ShapeYield {
        pages,
        productive_pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_fail_closed_on_a_stored_shape_yield_the_table_rules_out() {
        assert_eq!(
            persisted_yield(10, 2).unwrap(),
            ShapeYield {
                pages: 10,
                productive_pages: 2
            }
        );
        for (pages, productive_pages) in [(0, 0), (-1, 0), (5, -1), (5, 6)] {
            assert!(
                matches!(
                    persisted_yield(pages, productive_pages),
                    Err(sqlx::Error::Decode(_))
                ),
                "{productive_pages}/{pages}"
            );
        }
    }

    #[test]
    fn should_fail_closed_on_a_persisted_url_that_no_longer_parses() {
        let parsed = persisted_urls(vec!["https://shop.example/deep/1".to_string()]).unwrap();
        assert_eq!(parsed, [Url::parse("https://shop.example/deep/1").unwrap()]);

        let error = persisted_urls(vec![
            "https://shop.example/deep/1".to_string(),
            "/relative/2".to_string(),
        ])
        .unwrap_err();
        assert!(matches!(error, sqlx::Error::Decode(_)), "{error:?}");
    }

    #[test]
    fn should_write_only_changed_urls_when_a_crawl_replaces_the_frontier() {
        let stored: BTreeSet<String> = ["https://shop.example/a", "https://shop.example/b"]
            .map(String::from)
            .into();
        let left: BTreeSet<&str> = ["https://shop.example/c", "https://shop.example/b"].into();

        assert_eq!(
            FrontierChange::between(&stored, &left),
            FrontierChange {
                removed: vec!["https://shop.example/a"],
                added: vec!["https://shop.example/c"],
            }
        );
    }

    #[test]
    fn should_write_nothing_when_the_frontier_is_unchanged() {
        let stored: BTreeSet<String> = ["https://shop.example/a".to_string()].into();
        let left: BTreeSet<&str> = ["https://shop.example/a"].into();

        assert_eq!(
            FrontierChange::between(&stored, &left),
            FrontierChange::default()
        );
    }
}
