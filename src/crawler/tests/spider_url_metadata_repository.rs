use crawler::scraper::candidate_service::{ScraperCandidateService, ScraperCandidateServiceImpl};
use crawler::spider::classification::product_url_pattern::ProductUrlPattern;
use crawler::spider::classification::url_metadata::{
    CrawlerDisposition, CrawlerUrlWriteOutcome, UrlClass,
};
use crawler::spider::classification::url_metadata_repository::{
    DiscoveredUrl, UrlMetadataRepository, UrlMetadataRepositoryError, UrlMetadataRepositoryImpl,
};
use crawler::spider::crawl_frontier_repository::{
    CrawlFrontierRepository, CrawlFrontierRepositoryImpl,
};
use crawler::spider::crawled_root::CrawledRoot;
use listing_source_core::ListingSourceId;
use test_api::*;
use url::Url;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");

fn discovered(urls: &[Url], classes: &[UrlClass]) -> Vec<DiscoveredUrl> {
    assert_eq!(urls.len(), classes.len());
    urls.iter()
        .zip(classes)
        .map(|(url, class)| DiscoveredUrl {
            url: url.clone(),
            url_class: *class,
            canonical: None,
        })
        .collect()
}

/// A crawl-enabled ListingSource crawled from `https://{crawl_host}/`.
async fn insert_source(pool: &sqlx::PgPool, listing_source_id: ListingSourceId, crawl_host: &str) {
    insert_source_with_crawl_scope(pool, listing_source_id, Some(crawl_host), true).await;
}

/// A ListingSource with the crawl root `https://{crawl_host}/`, or without a crawl root.
async fn insert_source_with_crawl_scope(
    pool: &sqlx::PgPool,
    listing_source_id: ListingSourceId,
    crawl_host: Option<&str>,
    crawl_enabled: bool,
) {
    sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, crawl_root_url, crawl_host) \
         VALUES ($1, 'Test source', 'test-source', $2, 'https://' || $3 || '/', $3)",
    )
    .bind(listing_source_id.as_uuid())
    .bind(crawl_enabled)
    .bind(crawl_host)
    .execute(pool)
    .await
    .unwrap();
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_insert_and_update_url_for_its_same_owner() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "same-owner.example.com").await;
    let url = Url::parse("https://same-owner.example.com/products/1").unwrap();

    let inserted = repository
        .upsert_link(&listing_source_id, &url, &UrlClass::ProductListing)
        .await
        .unwrap();
    assert_eq!(inserted.listing_source_id, listing_source_id);
    assert_eq!(inserted.url, url);
    assert_eq!(inserted.url_class, UrlClass::ProductListing);
    assert_eq!(inserted.disposition, CrawlerDisposition::Active);
    assert!(inserted.last_scraped.is_none());
    assert!(inserted.last_scraped_hash.is_none());
    assert!(inserted.newly_stored, "the first store of the URL");

    let updated = repository
        .upsert_link(&listing_source_id, &url, &UrlClass::Other)
        .await
        .unwrap();
    assert_eq!(updated.listing_source_id, listing_source_id);
    assert_eq!(updated.url, url);
    assert_eq!(updated.url_class, UrlClass::Other);
    assert_eq!(updated.disposition, CrawlerDisposition::Active);
    assert!(!updated.newly_stored, "a URL stored before");
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM listing_source_urls WHERE listing_source_id = $1 AND url = $2",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_transition_owned_url_to_dormant_without_reactivation() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "presence.example.com").await;
    let url = Url::parse("https://presence.example.com/products/1").unwrap();
    repository
        .upsert_link(&listing_source_id, &url, &UrlClass::ProductListing)
        .await
        .unwrap();

    assert_eq!(
        repository
            .set_disposition(&listing_source_id, &url, CrawlerDisposition::DormantSold)
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::Applied
    );

    assert_eq!(
        repository
            .set_disposition(&listing_source_id, &url, CrawlerDisposition::Active)
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::NoopStale
    );
    let disposition: String = sqlx::query_scalar(
        "SELECT crawler_disposition FROM listing_source_urls \
         WHERE listing_source_id = $1 AND url = $2",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(disposition, CrawlerDisposition::DormantSold.as_str());
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_dormant_sold_url_absorbing_during_rediscovery_and_active_update() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "absorbing.example.com").await;
    let url = Url::parse("https://absorbing.example.com/products/1").unwrap();
    repository
        .upsert_link(&listing_source_id, &url, &UrlClass::ProductListing)
        .await
        .unwrap();

    assert_eq!(
        repository
            .set_disposition(&listing_source_id, &url, CrawlerDisposition::DormantSold)
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::Applied
    );

    let rediscovered = repository
        .upsert_link(&listing_source_id, &url, &UrlClass::Other)
        .await
        .unwrap();
    assert_eq!(rediscovered.disposition, CrawlerDisposition::DormantSold);
    assert_eq!(rediscovered.url_class, UrlClass::ProductListing);

    assert_eq!(
        repository
            .set_disposition(&listing_source_id, &url, CrawlerDisposition::Active)
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::NoopStale
    );
    let disposition: String = sqlx::query_scalar(
        "SELECT crawler_disposition FROM listing_source_urls \
         WHERE listing_source_id = $1 AND url = $2",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(disposition, CrawlerDisposition::DormantSold.as_str());
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_upsert_valid_url_batch_on_the_crawl_host() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "batch.example.com").await;
    let first = Url::parse("https://batch.example.com/products/1").unwrap();
    let second = Url::parse("https://batch.example.com/products/2").unwrap();

    let records = repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(
                &[first.clone(), second.clone()],
                &[UrlClass::ProductListing, UrlClass::Category],
            ),
            None,
        )
        .await
        .unwrap();

    assert_eq!(records.len(), 2);
    assert!(records.iter().any(|record| {
        record.listing_source_id == listing_source_id
            && record.url == first
            && record.url_class == UrlClass::ProductListing
            && record.disposition == CrawlerDisposition::Active
    }));
    assert!(records.iter().any(|record| {
        record.listing_source_id == listing_source_id
            && record.url == second
            && record.url_class == UrlClass::Category
            && record.disposition == CrawlerDisposition::Active
    }));
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_reject_duplicate_urls_in_batch_without_persisting_any_row() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "duplicates.example.com").await;
    let url = Url::parse("https://duplicates.example.com/products/1").unwrap();

    let result = repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(
                &[url.clone(), url.clone()],
                &[UrlClass::ProductListing, UrlClass::Other],
            ),
            None,
        )
        .await;

    assert!(matches!(
        result,
        Err(UrlMetadataRepositoryError::Database {
            source: sqlx::Error::Database(_)
        })
    ));
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM listing_source_urls WHERE listing_source_id = $1 AND url = $2",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_delete_urls_when_their_listing_source_is_deleted() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "cascade.example.com").await;
    let url = Url::parse("https://cascade.example.com/products/1").unwrap();
    repository
        .upsert_link(&listing_source_id, &url, &UrlClass::ProductListing)
        .await
        .unwrap();

    sqlx::query("DELETE FROM listing_sources WHERE listing_source_id = $1")
        .bind(listing_source_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM listing_source_urls WHERE url = $1")
        .bind(url.as_str())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

/// A ListingSource without a crawl root owns no URLs, not even those on another source's crawl
/// host.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_reject_new_url_when_listing_source_has_no_crawl_root() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let source_a = ListingSourceId::new();
    let source_b = ListingSourceId::new();
    insert_source_with_crawl_scope(&pool, source_a, None, true).await;
    insert_source(&pool, source_b, "b.example.com").await;
    let url = Url::parse("https://b.example.com/product/1").unwrap();

    let result = repository
        .upsert_link(&source_a, &url, &UrlClass::ProductListing)
        .await;
    assert!(
        matches!(
            result,
            Err(UrlMetadataRepositoryError::ListingSourceNotCrawled { listing_source_id })
                if listing_source_id == source_a
        ),
        "{result:?}"
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM listing_source_urls")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_reject_cross_source_url_claim_when_url_is_off_the_requesting_crawl_host() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let source_a = ListingSourceId::new();
    let source_b = ListingSourceId::new();
    insert_source(&pool, source_a, "shared.example.com").await;
    insert_source(&pool, source_b, "b.example.com").await;
    let url = Url::parse("https://shared.example.com/product/1").unwrap();

    repository
        .upsert_link(&source_a, &url, &UrlClass::ProductListing)
        .await
        .unwrap();
    let conflict = repository
        .upsert_link(&source_b, &url, &UrlClass::Other)
        .await;
    assert!(
        matches!(
            conflict,
            Err(UrlMetadataRepositoryError::UrlHostDoesNotMatchCrawlHost { ref crawl_host, .. })
                if crawl_host == "b.example.com"
        ),
        "{conflict:?}"
    );

    let row: (uuid::Uuid, String) = sqlx::query_as(
        "SELECT listing_source_id, url_class FROM listing_source_urls WHERE url = $1",
    )
    .bind(url.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.0, *source_a.as_uuid());
    assert_eq!(row.1, "product");
}

/// A shop's bare and `www.` hosts are one crawl host, which two crawl-enabled ListingSources
/// never share.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_reject_second_crawl_enabled_source_on_the_same_canonical_crawl_host() {
    let pool = get_postgres_client().await;
    insert_source(&pool, ListingSourceId::new(), "example.com").await;

    let duplicate = sqlx::query(
        "INSERT INTO listing_sources \
         (listing_source_id, listing_source_name, listing_source_slug, crawl_enabled, crawl_root_url, crawl_host) \
         VALUES ($1, 'Test source', 'test-source', TRUE, $2, $3)",
    )
    .bind(ListingSourceId::new().as_uuid())
    .bind("https://www.example.com/")
    .bind("example.com")
    .execute(&pool)
    .await;

    assert!(duplicate.is_err());
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_roll_back_batch_when_one_url_is_off_the_crawl_host() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let source_a = ListingSourceId::new();
    let source_b = ListingSourceId::new();
    insert_source(&pool, source_a, "shared.example.com").await;
    insert_source(&pool, source_b, "batch-b.example.com").await;
    let conflicting = Url::parse("https://shared.example.com/product/1").unwrap();
    let fresh = Url::parse("https://batch-b.example.com/product/2").unwrap();
    repository
        .upsert_link(&source_a, &conflicting, &UrlClass::ProductListing)
        .await
        .unwrap();

    let result = repository
        .upsert_links_batch(
            &source_b,
            &discovered(
                &[conflicting.clone(), fresh.clone()],
                &[UrlClass::Other, UrlClass::ProductListing],
            ),
            None,
        )
        .await;
    assert!(
        matches!(
            result,
            Err(UrlMetadataRepositoryError::UrlHostDoesNotMatchCrawlHost { .. })
        ),
        "{result:?}"
    );
    let fresh_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM listing_source_urls WHERE url = $1")
            .bind(fresh.as_str())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(fresh_count, 0);
}

/// A ListingSource that left the crawl scope keeps its crawl root and its URLs, so a source
/// crawling the same host now finds them owned by another ListingSource, and its batch writes
/// nothing.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_roll_back_batch_when_one_url_is_owned_by_another_listing_source() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let retired_source = ListingSourceId::new();
    let crawled_source = ListingSourceId::new();
    insert_source_with_crawl_scope(&pool, retired_source, Some("shared.example.com"), false).await;
    insert_source(&pool, crawled_source, "shared.example.com").await;
    let owned = Url::parse("https://shared.example.com/product/1").unwrap();
    let fresh = Url::parse("https://shared.example.com/product/2").unwrap();
    repository
        .upsert_link(&retired_source, &owned, &UrlClass::ProductListing)
        .await
        .unwrap();

    let result = repository
        .upsert_links_batch(
            &crawled_source,
            &discovered(
                &[owned.clone(), fresh.clone()],
                &[UrlClass::Other, UrlClass::ProductListing],
            ),
            None,
        )
        .await;
    assert!(
        matches!(
            result,
            Err(UrlMetadataRepositoryError::UrlOwnedByAnotherListingSource {
                requested_listing_source_id,
                current_listing_source_id,
                ..
            }) if requested_listing_source_id == crawled_source
                && current_listing_source_id == retired_source
        ),
        "{result:?}"
    );
    let rows: Vec<(String, uuid::Uuid, String)> = sqlx::query_as(
        "SELECT url, listing_source_id, url_class FROM listing_source_urls ORDER BY url",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(
            owned.to_string(),
            *retired_source.as_uuid(),
            "product".to_owned()
        )]
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_accept_bare_and_www_hosts_of_the_crawl_host_but_reject_other_subdomains() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let source = ListingSourceId::new();
    insert_source(&pool, source, "example.com").await;

    repository
        .upsert_link(
            &source,
            &Url::parse("https://www.example.com/products/1").unwrap(),
            &UrlClass::ProductListing,
        )
        .await
        .unwrap();
    let result = repository
        .upsert_link(
            &source,
            &Url::parse("https://catalog.example.com/products/2").unwrap(),
            &UrlClass::ProductListing,
        )
        .await;

    assert!(
        matches!(
            result,
            Err(UrlMetadataRepositoryError::UrlHostDoesNotMatchCrawlHost { .. })
        ),
        "{result:?}"
    );
}

async fn insert_scraped_url(pool: &sqlx::PgPool, listing_source_id: ListingSourceId, url: &str) {
    sqlx::query(
        "INSERT INTO listing_source_urls \
         (listing_source_id, url, raw_source_record_key, url_class, last_scraped, last_scraped_hash, last_source_listing_id) \
         VALUES ($1, $2, $2, 'product', NOW(), 'content-hash', 'sku-1')",
    )
    .bind(listing_source_id.as_uuid())
    .bind(url)
    .execute(pool)
    .await
    .unwrap();
}

type StoredRow = (String, String, Option<String>, Option<String>);

async fn stored_rows(pool: &sqlx::PgPool, listing_source_id: ListingSourceId) -> Vec<StoredRow> {
    sqlx::query_as(
        "SELECT url, raw_source_record_key, last_scraped_hash, last_source_listing_id \
         FROM listing_source_urls WHERE listing_source_id = $1 ORDER BY url COLLATE \"C\"",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(pool)
    .await
    .unwrap()
}

fn scraped_row(url: &str, raw_source_record_key: &str) -> StoredRow {
    (
        url.to_owned(),
        raw_source_record_key.to_owned(),
        Some("content-hash".to_owned()),
        Some("sku-1".to_owned()),
    )
}

/// The spelling the crawler stored before it kept the fetched encoding, and the fetched one.
const LEGACY_SPELLING: &str = "https://spelling.example.com/collections/vendors?q=A%2C+B";
const FETCHED_SPELLING: &str = "https://spelling.example.com/collections/vendors?q=A%2C%20B";

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_row_stored_under_earlier_spelling_when_spider_rediscovers_fetched_url() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "spelling.example.com").await;
    insert_scraped_url(&pool, listing_source_id, LEGACY_SPELLING).await;
    let fetched = Url::parse(FETCHED_SPELLING).unwrap();

    let records = repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(std::slice::from_ref(&fetched), &[UrlClass::Category]),
            None,
        )
        .await
        .unwrap();

    assert_eq!(records.len(), 1);
    assert_eq!(records[0].url, fetched);
    assert_eq!(records[0].url_class, UrlClass::Category);
    assert!(records[0].last_scraped.is_some());
    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![scraped_row(FETCHED_SPELLING, LEGACY_SPELLING)]
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_row_under_earlier_spelling_when_shop_links_that_spelling_too() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "spelling.example.com").await;
    insert_scraped_url(&pool, listing_source_id, LEGACY_SPELLING).await;

    repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(
                &[
                    Url::parse(FETCHED_SPELLING).unwrap(),
                    Url::parse(LEGACY_SPELLING).unwrap(),
                ],
                &[UrlClass::Category, UrlClass::Category],
            ),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![
            (
                FETCHED_SPELLING.to_owned(),
                FETCHED_SPELLING.to_owned(),
                None,
                None,
            ),
            scraped_row(LEGACY_SPELLING, LEGACY_SPELLING),
        ]
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_leave_row_under_earlier_spelling_when_fetched_url_already_has_a_row() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "spelling.example.com").await;
    insert_scraped_url(&pool, listing_source_id, LEGACY_SPELLING).await;
    insert_scraped_url(&pool, listing_source_id, FETCHED_SPELLING).await;

    repository
        .upsert_link(
            &listing_source_id,
            &Url::parse(FETCHED_SPELLING).unwrap(),
            &UrlClass::Category,
        )
        .await
        .unwrap();

    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![
            scraped_row(FETCHED_SPELLING, FETCHED_SPELLING),
            scraped_row(LEGACY_SPELLING, LEGACY_SPELLING),
        ]
    );
}

/// The spelling the crawler stored while it dropped trailing slashes, and the one the shop links.
const UNSLASHED_SPELLING: &str = "https://slash.example.com/product/106/papier-mache-tray";
const SLASHED_SPELLING: &str = "https://slash.example.com/product/106/papier-mache-tray/";

async fn upsert_batch(
    repository: &UrlMetadataRepositoryImpl,
    listing_source_id: ListingSourceId,
    urls: &[&str],
) -> Vec<String> {
    let urls = urls
        .iter()
        .map(|url| Url::parse(url).unwrap())
        .collect::<Vec<_>>();
    repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&urls, &vec![UrlClass::ProductListing; urls.len()]),
            None,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|record| record.url.to_string())
        .collect()
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_row_stored_without_trailing_slash_when_spider_rediscovers_slashed_url() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "slash.example.com").await;
    insert_scraped_url(&pool, listing_source_id, UNSLASHED_SPELLING).await;

    let records = upsert_batch(&repository, listing_source_id, &[SLASHED_SPELLING]).await;

    assert_eq!(records, vec![SLASHED_SPELLING.to_owned()]);
    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![scraped_row(SLASHED_SPELLING, UNSLASHED_SPELLING)]
    );
}

/// A row stored while the crawler re-encoded queries and dropped the trailing slash moves to the
/// fetched spelling once no row holds the spelling without the slash.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_row_stored_re_encoded_without_trailing_slash_to_slashed_url() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "slash.example.com").await;
    let legacy = "https://slash.example.com/collections/vendors?q=A%2C+B";
    let fetched = "https://slash.example.com/collections/vendors/?q=A%2C%20B";
    insert_scraped_url(&pool, listing_source_id, legacy).await;

    upsert_batch(&repository, listing_source_id, &[fetched]).await;

    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![scraped_row(fetched, legacy)]
    );
}

/// A page with rows under both earlier spellings keeps the more recent one: the row stored without
/// the slash moves, and the re-encoded one stays put, since the fetched spelling has a row by then.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_only_unslashed_row_when_re_encoded_row_of_the_page_exists_too() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "slash.example.com").await;
    let re_encoded = "https://slash.example.com/collections/vendors?q=A%2C+B";
    let unslashed = "https://slash.example.com/collections/vendors?q=A%2C%20B";
    let fetched = "https://slash.example.com/collections/vendors/?q=A%2C%20B";
    insert_scraped_url(&pool, listing_source_id, re_encoded).await;
    insert_scraped_url(&pool, listing_source_id, unslashed).await;

    let records = upsert_batch(&repository, listing_source_id, &[fetched]).await;

    assert_eq!(records, vec![fetched.to_owned()]);
    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![
            scraped_row(fetched, unslashed),
            scraped_row(re_encoded, re_encoded),
        ]
    );
}

/// A shop that links a page with and without the trailing slash keeps one row under the slashed
/// spelling, whether both arrive in one batch or the unslashed one arrives after the slashed one
/// was stored, and a row stored without the slash moves to it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_one_row_under_slashed_spelling_when_shop_links_both_spellings() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "slash.example.com").await;
    insert_scraped_url(&pool, listing_source_id, UNSLASHED_SPELLING).await;

    let both = upsert_batch(
        &repository,
        listing_source_id,
        &[UNSLASHED_SPELLING, SLASHED_SPELLING],
    )
    .await;
    let unslashed_later = upsert_batch(&repository, listing_source_id, &[UNSLASHED_SPELLING]).await;

    assert_eq!(both, vec![SLASHED_SPELLING.to_owned()]);
    assert_eq!(unslashed_later, vec![SLASHED_SPELLING.to_owned()]);
    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![scraped_row(SLASHED_SPELLING, UNSLASHED_SPELLING)]
    );
}

#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_both_spellings_once_under_slashed_one_when_page_is_new() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "slash.example.com").await;

    let records = upsert_batch(
        &repository,
        listing_source_id,
        &[UNSLASHED_SPELLING, SLASHED_SPELLING],
    )
    .await;

    assert_eq!(records, vec![SLASHED_SPELLING.to_owned()]);
    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![(
            SLASHED_SPELLING.to_owned(),
            SLASHED_SPELLING.to_owned(),
            None,
            None
        )]
    );
}

const SHOP: &str = "https://canonical.example.com";

fn shop_url(path: &str) -> Url {
    Url::parse(&format!("{SHOP}{path}")).unwrap()
}

fn product(path: &str, canonical: Option<&str>) -> DiscoveredUrl {
    DiscoveredUrl {
        url: shop_url(path),
        url_class: UrlClass::ProductListing,
        canonical: canonical.map(shop_url),
    }
}

async fn dispositions(
    pool: &sqlx::PgPool,
    listing_source_id: ListingSourceId,
) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT url, crawler_disposition FROM listing_source_urls \
         WHERE listing_source_id = $1 ORDER BY url COLLATE \"C\"",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn canonical_shop(pool: &sqlx::PgPool) -> ListingSourceId {
    let listing_source_id = ListingSourceId::new();
    insert_source(pool, listing_source_id, "canonical.example.com").await;
    listing_source_id
}

/// A Shopify shop links each product under its collections too. The page is stored under its
/// canonical `/products/` URL, and a row an earlier crawl stored under the collection URL moves
/// there with its scrape state and raw-capture identity.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_a_shopify_collection_url_row_to_its_canonical_product_url() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    let collection_url = format!("{SHOP}/collections/chairs/products/oak-chair");
    insert_scraped_url(&pool, listing_source_id, &collection_url).await;

    let stored = repository
        .upsert_links_batch(
            &listing_source_id,
            &[product(
                "/collections/chairs/products/oak-chair",
                Some("/products/oak-chair"),
            )],
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        stored
            .iter()
            .map(|row| row.url.to_string())
            .collect::<Vec<_>>(),
        vec![format!("{SHOP}/products/oak-chair")]
    );
    assert_eq!(
        stored_rows(&pool, listing_source_id).await,
        vec![scraped_row(
            &format!("{SHOP}/products/oak-chair"),
            &collection_url
        )]
    );
}

/// When the canonical URL already has a row, the duplicate's row is retired as `DUPLICATE`, which
/// the scraper never selects, and a crawl that finds the duplicate again leaves it retired.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_retire_a_duplicate_row_when_its_canonical_url_is_stored() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    for path in [
        "/collections/chairs/products/oak-chair",
        "/products/oak-chair/",
    ] {
        insert_scraped_url(&pool, listing_source_id, &format!("{SHOP}{path}")).await;
    }

    repository
        .upsert_links_batch(
            &listing_source_id,
            &[product(
                "/collections/chairs/products/oak-chair",
                Some("/products/oak-chair"),
            )],
            None,
        )
        .await
        .unwrap();
    let rediscovered = repository
        .upsert_link(
            &listing_source_id,
            &shop_url("/collections/chairs/products/oak-chair"),
            &UrlClass::ProductListing,
        )
        .await
        .unwrap();

    assert_eq!(rediscovered.disposition, CrawlerDisposition::Duplicate);
    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        vec![
            (
                format!("{SHOP}/collections/chairs/products/oak-chair"),
                "DUPLICATE".to_owned()
            ),
            (format!("{SHOP}/products/oak-chair/"), "ACTIVE".to_owned()),
        ],
        "the canonical page keeps its row under its stored spelling"
    );
}

/// A language copy and Shopify collection copies found in one batch with their canonical page
/// collapse to one row, the canonical page's; the first existing duplicate row moves there and the
/// others are retired.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_collapse_duplicates_of_one_page_in_a_batch_onto_one_row() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    for path in ["/collections/a/products/bowl", "/en/products/bowl"] {
        insert_scraped_url(&pool, listing_source_id, &format!("{SHOP}{path}")).await;
    }

    let stored = repository
        .upsert_links_batch(
            &listing_source_id,
            &[
                product("/en/products/bowl", Some("/products/bowl")),
                product("/collections/a/products/bowl", Some("/products/bowl")),
                product("/products/bowl", None),
                product("/collections/b/products/bowl", Some("/products/bowl")),
            ],
            None,
        )
        .await
        .unwrap();

    assert_eq!(stored.len(), 1);
    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        vec![
            (format!("{SHOP}/en/products/bowl"), "DUPLICATE".to_owned()),
            (format!("{SHOP}/products/bowl"), "ACTIVE".to_owned()),
        ]
    );
    assert_eq!(
        stored_rows(&pool, listing_source_id).await[1],
        scraped_row(
            &format!("{SHOP}/products/bowl"),
            &format!("{SHOP}/collections/a/products/bowl")
        ),
        "the first duplicate row in URL order moved to the canonical URL"
    );
}

/// A canonical URL that another ListingSource owns, that is no URL of the source's crawl host, or that
/// is itself canonicalized in the batch does not move identity: the page is stored as fetched.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_a_page_as_fetched_when_its_canonical_url_cannot_take_it() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    let other_source = ListingSourceId::new();
    insert_source(&pool, other_source, "other.example.com").await;
    insert_scraped_url(&pool, other_source, &format!("{SHOP}/products/owned")).await;

    repository
        .upsert_links_batch(
            &listing_source_id,
            &[
                product("/collections/a/products/owned", Some("/products/owned")),
                DiscoveredUrl {
                    canonical: Some(
                        Url::parse("https://elsewhere.example.com/products/x").unwrap(),
                    ),
                    ..product("/collections/a/products/x", None)
                },
                product(
                    "/collections/a/products/chain",
                    Some("/collections/b/products/chain"),
                ),
                product("/collections/b/products/chain", Some("/products/chain")),
            ],
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        dispositions(&pool, listing_source_id)
            .await
            .into_iter()
            .map(|(url, _)| url)
            .collect::<Vec<_>>(),
        vec![
            format!("{SHOP}/collections/a/products/chain"),
            format!("{SHOP}/collections/a/products/owned"),
            format!("{SHOP}/collections/a/products/x"),
            format!("{SHOP}/collections/b/products/chain"),
        ]
    );
}

/// A canonical URL stored as a non-product row is a duplicate target only when the write that
/// stores the page reclassifies it as a product URL, which it does for `ACTIVE` rows alone
/// (`docs/crawler/networking.md#duplicate-targets`): a `DORMANT_SOLD` category row keeps its
/// class, so the page is stored as fetched and its row is not retired.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_canonicalize_onto_a_stored_non_product_row_only_when_the_write_makes_it_a_product()
{
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    for (path, disposition) in [
        ("/products/active-category", "ACTIVE"),
        ("/products/dormant-category", "DORMANT_SOLD"),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class, crawler_disposition) \
             VALUES ($1, $2, $2, 'category', $3)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(format!("{SHOP}{path}"))
        .bind(disposition)
        .execute(&pool)
        .await
        .unwrap();
    }
    for path in [
        "/collections/a/products/active-category",
        "/collections/a/products/dormant-category",
    ] {
        insert_scraped_url(&pool, listing_source_id, &format!("{SHOP}{path}")).await;
    }

    repository
        .upsert_links_batch(
            &listing_source_id,
            &[
                product(
                    "/collections/a/products/active-category",
                    Some("/products/active-category"),
                ),
                product(
                    "/collections/a/products/dormant-category",
                    Some("/products/dormant-category"),
                ),
            ],
            None,
        )
        .await
        .unwrap();

    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT url, url_class, crawler_disposition FROM listing_source_urls \
         WHERE listing_source_id = $1 ORDER BY url COLLATE \"C\"",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    let row = |path: &str, class: &str, disposition: &str| {
        (
            format!("{SHOP}{path}"),
            class.to_owned(),
            disposition.to_owned(),
        )
    };
    assert_eq!(
        rows,
        vec![
            row(
                "/collections/a/products/active-category",
                "product",
                "DUPLICATE"
            ),
            row(
                "/collections/a/products/dormant-category",
                "product",
                "ACTIVE"
            ),
            row("/products/active-category", "product", "ACTIVE"),
            row("/products/dormant-category", "category", "DORMANT_SOLD"),
        ]
    );
}

/// A canonical URL that is only another spelling of the page itself, or of a page the batch
/// canonicalizes too, is no canonical URL: no row is retired for it and nothing is stored along
/// the chain.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_store_a_page_as_fetched_when_its_canonical_url_is_its_own_page_or_a_chain() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    insert_scraped_url(&pool, listing_source_id, &format!("{SHOP}/products/self/")).await;

    repository
        .upsert_links_batch(
            &listing_source_id,
            &[
                product("/products/self", Some("/products/self/")),
                product("/collections/a/products/chain", Some("/products/chain/")),
                product("/products/chain", Some("/products/chain-1")),
            ],
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        vec![
            (
                format!("{SHOP}/collections/a/products/chain"),
                "ACTIVE".to_owned()
            ),
            (format!("{SHOP}/products/chain"), "ACTIVE".to_owned()),
            (format!("{SHOP}/products/self/"), "ACTIVE".to_owned()),
        ]
    );
}

/// The canonical URL's own row is never retired as a duplicate of itself, also when it is the
/// earlier, re-encoded spelling of the duplicate (`+` for `%20`).
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_canonical_row_when_it_is_an_earlier_spelling_of_the_duplicate() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    let canonical = format!("{SHOP}/product?name=oak+chair");
    insert_scraped_url(&pool, listing_source_id, &canonical).await;

    let stored = repository
        .upsert_links_batch(
            &listing_source_id,
            &[DiscoveredUrl {
                url: shop_url("/product?name=oak%20chair"),
                url_class: UrlClass::ProductListing,
                canonical: Some(Url::parse(&canonical).unwrap()),
            }],
            None,
        )
        .await
        .unwrap();

    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].disposition, CrawlerDisposition::Active);
    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        vec![(canonical, "ACTIVE".to_owned())]
    );
}

/// Two pages that name each other canonical in different batches leave one of them active: a
/// canonical URL already retired as a duplicate takes no page.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_one_row_active_when_two_pages_name_each_other_canonical() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    for path in ["/products/a", "/products/b"] {
        insert_scraped_url(&pool, listing_source_id, &format!("{SHOP}{path}")).await;
    }

    for (page, canonical) in [
        ("/products/a", "/products/b"),
        ("/products/b", "/products/a"),
    ] {
        repository
            .upsert_links_batch(&listing_source_id, &[product(page, Some(canonical))], None)
            .await
            .unwrap();
    }

    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        vec![
            (format!("{SHOP}/products/a"), "DUPLICATE".to_owned()),
            (format!("{SHOP}/products/b"), "ACTIVE".to_owned()),
        ]
    );
}

/// A retired duplicate stays retired: its row does not move onto a canonical URL that has no row,
/// which is stored as a new active row instead.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_not_move_a_retired_duplicate_row_onto_its_canonical_url() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    let retired = format!("{SHOP}/collections/a/products/vase");
    insert_scraped_url(&pool, listing_source_id, &retired).await;
    sqlx::query("UPDATE listing_source_urls SET crawler_disposition = 'DUPLICATE' WHERE url = $1")
        .bind(&retired)
        .execute(&pool)
        .await
        .unwrap();

    let stored = repository
        .upsert_links_batch(
            &listing_source_id,
            &[product(
                "/collections/a/products/vase",
                Some("/products/vase"),
            )],
            None,
        )
        .await
        .unwrap();

    assert_eq!(stored[0].url, shop_url("/products/vase"));
    assert_eq!(stored[0].disposition, CrawlerDisposition::Active);
    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        vec![
            (retired, "DUPLICATE".to_owned()),
            (format!("{SHOP}/products/vase"), "ACTIVE".to_owned()),
        ]
    );
}

/// Rows stored before `cur` counted as a presentation parameter keep it in their URL. A pass of
/// the source moves such a row to the URL without it while no row has that URL, retires it as a
/// `DUPLICATE` while one does, and leaves every other row alone: retired rows, rows that are no
/// product and rows of other sources.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_collapse_product_rows_stored_under_a_spelling_the_crawler_no_longer_produces() {
    let pool = get_postgres_client().await;
    let repository = CrawlFrontierRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    let other_source = ListingSourceId::new();
    insert_source(&pool, other_source, "other-shop.example.com").await;
    for path in [
        "/item/twin-1?cur=EUR",
        "/item/twin-1",
        "/item/alone-2?cur=GBP",
        "/item/paged-3?cur=EUR&page=2",
        "/item/clean-4",
    ] {
        insert_scraped_url(&pool, listing_source_id, &format!("{SHOP}{path}")).await;
    }
    insert_scraped_url(
        &pool,
        other_source,
        "https://other-shop.example.com/item/other-5?cur=EUR",
    )
    .await;
    sqlx::query(
        "INSERT INTO listing_source_urls (listing_source_id, url, raw_source_record_key, url_class, crawler_disposition) \
         VALUES ($1, $2, $2, 'product', 'DUPLICATE'), ($1, $3, $3, 'other', 'ACTIVE')",
    )
    .bind(listing_source_id.as_uuid())
    .bind(format!("{SHOP}/item/retired-6?cur=EUR"))
    .bind(format!("{SHOP}/item/not-product-7?cur=EUR"))
    .execute(&pool)
    .await
    .unwrap();

    repository
        .collapse_unnormalized_product_urls(&listing_source_id)
        .await
        .unwrap();
    repository
        .collapse_unnormalized_product_urls(&listing_source_id)
        .await
        .unwrap();

    let expected = [
        ("/item/alone-2", "ACTIVE"),
        ("/item/clean-4", "ACTIVE"),
        ("/item/not-product-7?cur=EUR", "ACTIVE"),
        ("/item/paged-3?page=2", "ACTIVE"),
        ("/item/retired-6?cur=EUR", "DUPLICATE"),
        ("/item/twin-1", "ACTIVE"),
        ("/item/twin-1?cur=EUR", "DUPLICATE"),
    ]
    .map(|(path, disposition)| (format!("{SHOP}{path}"), disposition.to_owned()));
    assert_eq!(
        dispositions(&pool, listing_source_id).await,
        expected.to_vec()
    );
    assert_eq!(
        dispositions(&pool, other_source).await,
        vec![(
            "https://other-shop.example.com/item/other-5?cur=EUR".to_owned(),
            "ACTIVE".to_owned()
        )]
    );
    let moved = stored_rows(&pool, listing_source_id)
        .await
        .into_iter()
        .find(|row| row.0.ends_with("/item/alone-2"))
        .unwrap();
    assert_eq!(
        moved,
        scraped_row(
            &format!("{SHOP}/item/alone-2"),
            &format!("{SHOP}/item/alone-2?cur=GBP")
        ),
        "a moved row keeps its scrape state and raw-capture identity"
    );
}

/// A moved row takes its duplicates along: a declared copy retired against the old spelling
/// names the row under its new URL, so the scraper does not take its carrier for gone.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_repoint_the_duplicates_of_a_collapsed_product_row() {
    let pool = get_postgres_client().await;
    let repository = CrawlFrontierRepositoryImpl::new(pool.clone());
    let listing_source_id = canonical_shop(&pool).await;
    let carrier = format!("{SHOP}/item/carrier-1?cur=EUR");
    let copy = format!("{SHOP}/en/item/copy-2");
    insert_scraped_url(&pool, listing_source_id, &carrier).await;
    sqlx::query(
        "INSERT INTO listing_source_urls (listing_source_id, url, raw_source_record_key, url_class, \
             crawler_disposition, duplicate_of_url, duplicate_evidence, duplicate_retired_at) \
         VALUES ($1, $2, $2, 'product', 'DUPLICATE', $3, 'LANGUAGE_ALTERNATE_OTHER_IDENTITY', NOW())",
    )
    .bind(listing_source_id.as_uuid())
    .bind(&copy)
    .bind(&carrier)
    .execute(&pool)
    .await
    .unwrap();

    repository
        .collapse_unnormalized_product_urls(&listing_source_id)
        .await
        .unwrap();

    let duplicate_of: Option<String> =
        sqlx::query_scalar("SELECT duplicate_of_url FROM listing_source_urls WHERE url = $1")
            .bind(&copy)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(duplicate_of, Some(format!("{SHOP}/item/carrier-1")));
}

/// Only active product rows whose last scrape captured a product page vouch for a stored URL
/// pattern (#2953): not a removal, a never-scraped row, a retired duplicate or another class.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_answer_the_active_product_urls_whose_last_scrape_captured_a_product() {
    const SHOP: &str = "https://captured.example.com";
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "captured.example.com").await;
    for (path, class, disposition, scraped_ago, hash) in [
        ("/prod_older", "product", "ACTIVE", Some(2), Some("hash")),
        ("/prod_newer", "product", "ACTIVE", Some(1), Some("hash")),
        ("/prod_removed", "product", "ACTIVE", Some(1), None),
        ("/prod_unscraped", "product", "ACTIVE", None, None),
        (
            "/prod_duplicate",
            "product",
            "DUPLICATE",
            Some(1),
            Some("hash"),
        ),
        ("/category", "category", "ACTIVE", Some(1), Some("hash")),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class, crawler_disposition, \
              last_scraped, last_scraped_hash) \
             VALUES ($1, $2, $2, $3, $4, NOW() - make_interval(hours => $5), $6)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(format!("{SHOP}{path}"))
        .bind(class)
        .bind(disposition)
        .bind(scraped_ago)
        .bind(hash)
        .execute(&pool)
        .await
        .unwrap();
    }

    let captured = repository
        .captured_product_urls(&listing_source_id, 10)
        .await
        .unwrap();
    let first = repository
        .captured_product_urls(&listing_source_id, 1)
        .await
        .unwrap();

    assert_eq!(
        captured,
        [format!("{SHOP}/prod_newer"), format!("{SHOP}/prod_older")]
    );
    assert_eq!(first, [format!("{SHOP}/prod_newer")]);
}

/// A crawl batch waits for an approval that holds the ListingSource row and stores another
/// pattern, then reads the stored one: a batch classified under the pattern the crawl began with
/// is refused with the live pattern and stores nothing, so it cannot undo the approval's
/// classification.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_refuse_a_batch_classified_under_a_pattern_an_approval_replaced_meanwhile() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "patterned.example.com").await;
    sqlx::query(
        "UPDATE listing_sources SET url_pattern = '/item/', url_pattern_state = 'MATCHED', \
         url_pattern_matching = 'FULL_URL_SEARCH' WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let crawl_pattern = ProductUrlPattern::parse("/item/").unwrap();
    let gift_card = Url::parse("https://patterned.example.com/item/gift-card").unwrap();
    let mut approval = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE")
        .bind(listing_source_id.as_uuid())
        .execute(&mut *approval)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE listing_sources SET url_pattern_exclude = 'gift-card' WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .execute(&mut *approval)
    .await
    .unwrap();

    let batch = {
        let repository = UrlMetadataRepositoryImpl::new(pool.clone());
        let links = discovered(
            std::slice::from_ref(&gift_card),
            &[UrlClass::ProductListing],
        );
        let crawl_pattern = crawl_pattern.clone();
        tokio::spawn(async move {
            repository
                .upsert_links_batch(&listing_source_id, &links, Some(&crawl_pattern))
                .await
        })
    };
    // The batch must wait for the approval's row lock, not merely run after its commit.
    let mut waiting = false;
    for _ in 0..200 {
        waiting = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        waiting,
        "the batch did not wait for the approval's row lock"
    );
    approval.commit().await.unwrap();
    let refused = batch.await.unwrap();

    let Err(UrlMetadataRepositoryError::PatternChangedDuringCrawl { live: Some(live) }) = refused
    else {
        panic!("expected a refusal with the live pattern, got {refused:?}");
    };
    assert_eq!(live.exclude_source(), Some("gift-card"));
    let stored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM listing_source_urls WHERE listing_source_id = $1")
            .bind(listing_source_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, 0, "a refused batch stores nothing");
    repository
        .upsert_links_batch(
            &listing_source_id,
            &discovered(&[gift_card], &[UrlClass::Other]),
            Some(&live),
        )
        .await
        .unwrap();
}

async fn stored_class(pool: &sqlx::PgPool, url: &Url) -> String {
    sqlx::query_scalar("SELECT url_class FROM listing_source_urls WHERE url = $1")
        .bind(url.as_str())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The scraper's verdict that a never-captured URL answers an empty document keeps it `other`
/// through crawls, which would otherwise store it as a product URL again and have it fetched every
/// crawl, until the verdict expires and the next crawl stores it by its class again. A captured
/// listing takes no verdict.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_a_url_ruled_an_empty_document_other_until_the_verdict_expires() {
    let pool = get_postgres_client().await;
    let repository = UrlMetadataRepositoryImpl::new(pool.clone());
    let candidates = ScraperCandidateServiceImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "legacy.example.com").await;
    let legacy = Url::parse("https://legacy.example.com/detail.asp?autonumber=7").unwrap();
    let captured = Url::parse("https://legacy.example.com/detail.asp?autonumber=8").unwrap();
    let links = discovered(
        &[legacy.clone(), captured.clone()],
        &[UrlClass::ProductListing, UrlClass::ProductListing],
    );
    let crawl = || repository.upsert_links_batch(&listing_source_id, &links, None);
    crawl().await.unwrap();
    sqlx::query(
        "UPDATE listing_source_urls SET last_captured_raw_input_sha256 = decode(repeat('04', 32), 'hex') \
         WHERE url = $1",
    )
    .bind(captured.as_str())
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        candidates
            .rule_no_product_page(&listing_source_id, &legacy)
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::Applied
    );
    assert_eq!(
        candidates
            .rule_no_product_page(&listing_source_id, &captured)
            .await
            .unwrap(),
        CrawlerUrlWriteOutcome::NoopStale
    );
    crawl().await.unwrap();
    assert_eq!(stored_class(&pool, &legacy).await, "other");
    assert_eq!(stored_class(&pool, &captured).await, "product");

    sqlx::query(
        "UPDATE listing_source_urls SET no_product_until = NOW() - INTERVAL '1 second' \
         WHERE url = $1",
    )
    .bind(legacy.as_str())
    .execute(&pool)
    .await
    .unwrap();
    crawl().await.unwrap();
    assert_eq!(stored_class(&pool, &legacy).await, "product");
}

/// The row a shop's current spelling already has gives way to a captured variant when it carries
/// no capture, and to any variant when it is retired, so the collapse never retires the only row
/// that carries a listing (#3191 review: a bare MakeShop row stored and retired as a duplicate
/// of the captured variant before the spelling changed). A captured row there keeps its place.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_move_a_captured_variant_onto_a_current_spelling_whose_row_carries_no_capture() {
    const MAKESHOP: &str = "https://giveway.example.com/shop/shopdetail.html";
    let pool = get_postgres_client().await;
    let repository = CrawlFrontierRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "giveway.example.com").await;
    let url = |query: &str| format!("{MAKESHOP}?{query}");
    // (url, disposition, class, captured)
    for (stored, disposition, class, captured) in [
        // a bare row retired as a duplicate of the captured variant
        (url("branduid=1"), "DUPLICATE", "product", false),
        (
            url("branduid=1&xcode=002&GfDT=a"),
            "ACTIVE",
            "product",
            true,
        ),
        // a bare active row that was never captured
        (url("branduid=2"), "ACTIVE", "product", false),
        (url("branduid=2&xcode=003"), "ACTIVE", "product", true),
        // a retired bare row and an uncaptured variant
        (url("branduid=3"), "DUPLICATE", "product", false),
        (url("branduid=3&xcode=004"), "ACTIVE", "product", false),
        // a captured bare row keeps its place
        (url("branduid=4"), "ACTIVE", "product", true),
        (url("branduid=4&xcode=005"), "ACTIVE", "product", true),
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls \
             (listing_source_id, url, raw_source_record_key, url_class, crawler_disposition, \
              last_captured_raw_input_sha256) \
             VALUES ($1, $2, $2, $3, $4, CASE WHEN $5 THEN decode(repeat('04', 32), 'hex') END)",
        )
        .bind(listing_source_id.as_uuid())
        .bind(&stored)
        .bind(class)
        .bind(disposition)
        .bind(captured)
        .execute(&pool)
        .await
        .unwrap();
    }

    repository
        .collapse_unnormalized_product_urls(&listing_source_id)
        .await
        .unwrap();

    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT url, raw_source_record_key, url_class, crawler_disposition FROM listing_source_urls \
         WHERE listing_source_id = $1 ORDER BY url COLLATE \"C\"",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    let row = |stored: String, key: String, class: &str, disposition: &str| {
        (stored, key, class.to_owned(), disposition.to_owned())
    };
    assert_eq!(
        rows,
        vec![
            row(
                url("branduid=1"),
                url("branduid=1&xcode=002&GfDT=a"),
                "product",
                "ACTIVE"
            ),
            row(
                url("branduid=2"),
                url("branduid=2&xcode=003"),
                "product",
                "ACTIVE"
            ),
            row(
                url("branduid=3"),
                url("branduid=3&xcode=004"),
                "product",
                "ACTIVE"
            ),
            row(url("branduid=4"), url("branduid=4"), "product", "ACTIVE"),
            row(
                url("branduid=4&xcode=005"),
                url("branduid=4&xcode=005"),
                "product",
                "DUPLICATE"
            ),
        ]
    );
}

/// A MakeShop shop links one product under dozens of parameter variants (#3168: geochangsa stored
/// 47,019 product rows for 2,237 products). A pass collapses them onto the URL with the
/// `branduid` alone, and the row whose listing was captured is the one that moves there, so the
/// capture identity survives; the other variants retire as `DUPLICATE`. The frontier a truncated
/// crawl left is crawled in that spelling, once per product.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_collapse_makeshop_product_variants_onto_the_branduid_keeping_the_captured_row() {
    const MAKESHOP: &str = "https://makeshop.example.com/shop/shopdetail.html";
    let pool = get_postgres_client().await;
    let repository = CrawlFrontierRepositoryImpl::new(pool.clone());
    let listing_source_id = ListingSourceId::new();
    insert_source(&pool, listing_source_id, "makeshop.example.com").await;
    let variant = |query: &str| format!("{MAKESHOP}?{query}");
    let captured = variant("branduid=7&xcode=002&mcode=001&GfDT=bm93");
    for query in [
        "branduid=7&search=&xcode=001&GfDT=aaaa",
        "branduid=7&xcode=002&mcode=001&GfDT=bm93",
        "xcode=011&branduid=7&current_category=011",
    ] {
        sqlx::query(
            "INSERT INTO listing_source_urls (listing_source_id, url, raw_source_record_key, url_class) \
             VALUES ($1, $2, $2, 'product')",
        )
        .bind(listing_source_id.as_uuid())
        .bind(variant(query))
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "UPDATE listing_source_urls SET last_captured_raw_input_sha256 = decode(repeat('04', 32), 'hex') \
         WHERE url = $1",
    )
    .bind(&captured)
    .execute(&pool)
    .await
    .unwrap();

    repository
        .collapse_unnormalized_product_urls(&listing_source_id)
        .await
        .unwrap();

    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT url, raw_source_record_key, crawler_disposition FROM listing_source_urls \
         WHERE listing_source_id = $1 AND crawler_disposition = 'ACTIVE'",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [(variant("branduid=7"), captured.clone(), "ACTIVE".to_owned())]
    );
    assert_eq!(
        dispositions(&pool, listing_source_id)
            .await
            .iter()
            .filter(|(_, disposition)| disposition == "DUPLICATE")
            .count(),
        2
    );

    let root = CrawledRoot::new(
        listing_source_id,
        "https://makeshop.example.com/".to_owned(),
    );
    repository
        .replace_frontier(
            &root,
            &[
                Url::parse(&variant("branduid=8&GfDT=x")).unwrap(),
                Url::parse(&variant("branduid=8&xcode=003")).unwrap(),
                Url::parse(&variant("branduid=9&GfDT=y")).unwrap(),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        repository.load_frontier(&listing_source_id).await.unwrap(),
        [
            Url::parse(&variant("branduid=8")).unwrap(),
            Url::parse(&variant("branduid=9")).unwrap(),
        ]
    );
}
