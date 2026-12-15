//! Service for fetching scraper candidates — product URLs that are due for re-scraping.
//!
//! A scraper candidate is a URL stored in `listing_source_urls` that is due for scraping by recency,
//! retry, and crawler disposition. Both active and sold URLs remain eligible so crawler evidence can
//! observe a later removal or restock. Page and schema hashes avoid needless extraction; the shared raw
//! normalization-input hash avoids needless operational raw captures.

use crate::scraper::same_product::are_spellings_of_one_page;
use crate::spider::classification::listing_rows::{ROW_PARAMETER, listing_rows_from_persisted};
use crate::spider::classification::product_url_pattern::{ProductUrlPattern, UrlPatternMatching};
use async_trait::async_trait;
use listing_source_core::ListingSourceId;
use sqlx::{PgPool, Row};
use time::OffsetDateTime;
use url::Url;

use crate::CrawlerReviewId;
use crate::network::policy::{DomainFailureKind, is_page_error_status};
use crate::scraper::css_selector::removed_page_schema::RemovedPageSchema;
use crate::scraper::css_selector::removed_page_schema_repository::share_stored_removed_page_schemas;
use crate::scraper::duplicate_retirement::{DuplicateRetirement, MAX_DECLARED_COPIES_PER_CARRIER};
use crate::scraper::removal_guard::{
    HeldBatch, MASS_REMOVAL_HELD_ERROR_KIND, MASS_REMOVAL_SELF_CONFIRMATION_HOURS,
    MassRemovalEpisode,
};
use crate::scraper::scraper_service::DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE;
use crate::spider::classification::url_metadata::{
    CrawlerDisposition, CrawlerUrlWriteOutcome, UrlClass,
};
use crate::spider::classification::url_metadata_repository::repoint_duplicates;
use crate::spider::utils::url::CrawledUrl;

// ---------------------------------------------------------------------------
// ScraperCandidate
// ---------------------------------------------------------------------------

/// A product URL eligible for scraping with only crawler-operational state.
#[derive(Clone)]
pub struct ScraperCandidate {
    pub listing_source_id: ListingSourceId,
    /// The host the ListingSource is crawled on (`docs/crawler/README.md#listingsource-scope`).
    pub crawl_host: String,
    pub listing_source_name: String,
    pub url_pattern: Option<ProductUrlPattern>,
    pub url: Url,
    /// Stable raw-stream identity retained when the crawler URL moves.
    pub source_record_key: String,
    /// The identity the URL's listing was first captured under, which its later scrapes keep.
    pub last_source_listing_id: Option<String>,
    /// The identity the selected schema extracted at the URL's last capture that extracted one,
    /// `None` before it was recorded.
    pub last_extracted_source_listing_id: Option<String>,
    /// The title the URL's last capture recorded, `None` before any capture recorded one.
    pub last_captured_title: Option<String>,
    pub last_scraped_hash: Option<String>,
    pub last_scraped_schema_fingerprint: Option<String>,
    pub last_captured_raw_input_sha256: Option<Vec<u8>>,
    pub scrape_health: ScrapeHealthSnapshot,
    pub is_circuit_probe: bool,
    /// The pending product-schema review the URL's last scrape waited on, if it did.
    pub schema_review_wait: Option<SchemaReviewWait>,
    /// The redirect target the URL's last scrape ended at without settling the URL, or with a
    /// shared-redirect removal the mass-removal guard held, if it did.
    pub unsettled_redirect: Option<UnsettledRedirect>,
    /// The shared redirect target whose sharing captured the URL's last removal, if it did
    /// (`docs/crawler/networking.md#redirect-removal-evidence`).
    pub removed_by_redirect_target: Option<Url>,
    /// The consecutive [page errors](crate::network::policy::is_page_error_status) the URL's
    /// fetches answered up to now, which grow its retry delay and finally park it.
    pub page_error_streak: u32,
    /// The page-directive refusals the URL's fetches answered in a row up to now, if its last
    /// outcome was one.
    pub page_directive_refusals: Option<PageDirectiveRefusalRun>,
    /// The identity conflicts (`SourceListingIdConflict`) the URL's scrapes recorded in a row up to
    /// now, which grow its retry delay; 0 when its last outcome was none
    /// (`docs/crawler/scheduling-and-retries.md#identity-conflicts`).
    pub identity_conflict_streak: u32,
    /// The ListingSource has a suspected or candidate domain move away from its crawl host, which
    /// a batch whose pages the crawl host serves clears (`docs/crawler/README.md#domain-moves`).
    pub domain_move_undecided: bool,
}

/// Refusals in a row, at least, after which a stored listing whose page refuses capture by its
/// robots directives is withdrawn (`docs/crawler/networking.md#page-robots-directives`).
pub const PAGE_DIRECTIVE_WITHDRAWAL_REFUSALS: u32 = 3;

/// How long, at least, a stored listing's page refuses capture before the listing is withdrawn:
/// a page a shop noindexed for a few days, such as a reserved item, keeps its listing.
pub const PAGE_DIRECTIVE_WITHDRAWAL_GRACE: time::Duration = time::Duration::hours(72);

/// The page-directive refusals a URL answered in a row, and when the first of them was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageDirectiveRefusalRun {
    pub refusals: u32,
    pub since: OffsetDateTime,
}

impl PageDirectiveRefusalRun {
    /// The run a refusal at `now` makes: it continues the URL's previous run, if its last outcome
    /// was a refusal, and starts one otherwise. The stored run follows the same rule.
    pub fn after(previous: Option<Self>, now: OffsetDateTime) -> Self {
        match previous {
            Some(previous) => Self {
                refusals: previous.refusals.saturating_add(1),
                since: previous.since,
            },
            None => Self {
                refusals: 1,
                since: now,
            },
        }
    }

    /// Whether the run is long enough to withdraw the listing: at least
    /// [`PAGE_DIRECTIVE_WITHDRAWAL_REFUSALS`] refusals over at least
    /// [`PAGE_DIRECTIVE_WITHDRAWAL_GRACE`].
    pub fn withdraws_listing(&self, now: OffsetDateTime) -> bool {
        self.refusals >= PAGE_DIRECTIVE_WITHDRAWAL_REFUSALS
            && now - self.since >= PAGE_DIRECTIVE_WITHDRAWAL_GRACE
    }
}

/// The pending product-schema review a URL waits on and how many consecutive scrapes have
/// waited on it. The streak drives the URL's growing retry delay while the review stays
/// pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaReviewWait {
    pub review_id: CrawlerReviewId,
    pub streak: u32,
}

impl SchemaReviewWait {
    /// The wait a scrape records when it waits on `review_id`: the streak continues only
    /// when the URL's previous scrape waited on the same review.
    pub fn after(previous: Option<SchemaReviewWait>, review_id: CrawlerReviewId) -> Self {
        let streak = match previous {
            Some(previous) if previous.review_id == review_id => previous.streak.saturating_add(1),
            _ => 1,
        };
        Self { review_id, streak }
    }
}

/// The target a URL's redirect led to without settling the URL, and how many consecutive scrapes
/// ended there. The streak drives the URL's growing recheck delay and keeps its warning to the
/// first scrape that met the target (`docs/crawler/networking.md#redirect-removal-evidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledRedirect {
    pub destination: Url,
    pub streak: u32,
}

impl UnsettledRedirect {
    /// The unsettled redirect a scrape records when it ends at `destination`: the streak
    /// continues only when the URL's previous scrape ended unsettled at the same target.
    pub fn after(previous: Option<&UnsettledRedirect>, destination: Url) -> Self {
        let streak = match previous {
            Some(previous) if previous.destination == destination => {
                previous.streak.saturating_add(1)
            }
            _ => 1,
        };
        Self {
            destination,
            streak,
        }
    }

    /// Whether this is the first scrape in a row that ended at the target.
    pub fn is_first(&self) -> bool {
        self.streak == 1
    }
}

/// A scrape that ended at a redirect nothing settles: recorded as scraped without a capture,
/// with the redirect it ended at and the time the URL is due again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledRedirectRequest {
    pub listing_source_id: ListingSourceId,
    pub url: Url,
    pub outcome_kind: String,
    pub outcome_message: String,
    pub redirect: UnsettledRedirect,
    pub next_retry_at: OffsetDateTime,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
}

/// A page-directive withdrawal the mass-removal guard held: the URL is recorded as scraped without
/// a capture under `outcome_kind`, and keeps the refusal run the withdrawal ended so its next
/// refusal continues it (`docs/crawler/networking.md#page-robots-directives`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldPageDirectiveWithdrawal {
    pub listing_source_id: ListingSourceId,
    pub url: Url,
    pub outcome_kind: String,
    pub outcome_message: String,
    pub refusals: PageDirectiveRefusalRun,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
}

/// Retry state for a page that waits on a pending product-schema review, written in the shape of
/// a URL failure but not counted as one, together with the wait it records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaReviewWaitRequest {
    pub url_failure: FetchFailureRequest,
    pub wait: SchemaReviewWait,
}

/// Metadata applied after durable raw capture for an HTTP redirect.
pub struct RedirectUrlMove {
    pub listing_source_id: ListingSourceId,
    pub original_url: Url,
    pub effective_url: Url,
    pub hash: String,
    pub schema_fingerprint: String,
    pub raw_input_sha256: Vec<u8>,
    pub source_listing_id: String,
    /// The identity the selected schema extracted; `None` when it extracted none, such as a sold
    /// page without the element, keeps the one recorded before, so a later swap to another
    /// product is still seen and the URL still [carries](IdentityCarrier) its identity.
    pub extracted_source_listing_id: Option<String>,
    pub title: Option<String>,
    pub disposition: CrawlerDisposition,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
}

/// What the crawler stores at the page a product URL redirected to, in either trailing-slash
/// spelling (`docs/crawler/networking.md#duplicate-targets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectDestination {
    /// No row stores the page: the redirected URL's row moves there.
    Unknown,
    /// Every row of the page is a product URL of the redirected URL's ListingSource
    /// that is not itself retired: the page is scraped under its own row, so the redirected URL
    /// is its duplicate.
    ProductOfListingSource,
    /// Every row of the page belongs to another ListingSource or is a non-product URL
    /// of the ListingSource that is not retired: the page is no product page of the
    /// ListingSource, as for any redirect to a non-product page.
    NotAProductOfListingSource,
    /// The page's rows disagree, or the ListingSource retired the page as a duplicate, whatever
    /// class it was stored with, so its canonical page may still carry the listing. Nothing
    /// proves either reading, so the URL is neither retired nor removed.
    Unsettled,
}

/// The product URL of a ListingSource that carries a source listing id another URL's page shows:
/// the earliest stored product URL of the ListingSource, not retired, whose page showed the
/// identity at its last capture (`last_extracted_source_listing_id`) and that was captured under
/// it, or under the hash of its URL because its page showed no identity then. Such a URL keeps
/// capturing under its hash, but a later spelling of its product is still its duplicate. A URL in
/// an identity conflict, one whose page identity is not yet recorded and one whose last capture
/// was a removal (which forgets the page identity) carry nothing, so two URLs whose pages swapped
/// identities never retire or strand each other, and a product that moved to another URL is not
/// judged against the page it left (`docs/crawler/scheduling-and-retries.md#captured-identity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityCarrier {
    pub url: Url,
    /// The title the carrier's last capture recorded.
    pub title: Option<String>,
}

/// Whether the URL `listing_source_urls carrier` was captured under the hash of its URL or of its
/// raw-stream key, the fallback of a page that showed no identity, as
/// [`is_url_hash_identity`](crate::scraper::raw_input::is_url_hash_identity) recognises it.
macro_rules! carrier_captured_under_url_hash {
    () => {
        r#"carrier.last_source_listing_id IN (
               encode(sha256(convert_to(carrier.url, 'UTF8')), 'hex'),
               encode(sha256(convert_to(carrier.raw_source_record_key, 'UTF8')), 'hex'))"#
    };
}

/// Whether the page of the URL `listing_source_urls carrier` showed `$identity` at its last capture
/// and the URL was captured under it, or under its URL hash, so it holds that identity whatever
/// else it carries. Both arms read `last_extracted_source_listing_id`, which
/// `idx_listing_source_urls_page_identity` serves.
macro_rules! carrier_shows_identity {
    ($identity:literal) => {
        concat!(
            "carrier.last_extracted_source_listing_id = ",
            $identity,
            "
           AND (carrier.last_source_listing_id = ",
            $identity,
            " OR ",
            carrier_captured_under_url_hash!(),
            ")"
        )
    };
}

/// Whether the URL `listing_source_urls carrier` carries `$identity`, as an [`IdentityCarrier`]
/// does, so every query that looks for a carrier reads one definition.
macro_rules! carries_identity {
    ($identity:literal) => {
        concat!(
            carrier_shows_identity!($identity),
            r#"
           AND carrier.last_error_kind IS DISTINCT FROM 'SourceListingIdConflict'
           AND carrier.url_class = 'product'
           AND carrier.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')"#
        )
    };
}

/// The [`IdentityCarrier`] of `source_listing_id` among the product URLs of `listing_source_id`
/// other than `excluding_url`, the earliest stored when several qualify.
pub async fn identity_carrier<'e, E>(
    executor: E,
    listing_source_id: &ListingSourceId,
    source_listing_id: &str,
    excluding_url: &Url,
) -> Result<Option<IdentityCarrier>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
    let row: Option<(String, Option<String>)> = sqlx::query_as(concat!(
        "SELECT carrier.url, carrier.last_captured_title
         FROM listing_source_urls carrier
         WHERE carrier.listing_source_id = $1
           AND carrier.url <> $3
           AND ",
        carries_identity!("$2"),
        "
         ORDER BY carrier.created, carrier.url
         LIMIT 1"
    ))
    .bind(listing_source_id_uuid)
    .bind(source_listing_id)
    .bind(excluding_url.as_str())
    .fetch_optional(executor)
    .await?;
    row.map(|(url, title)| {
        Url::parse(&url)
            .map(|url| IdentityCarrier { url, title })
            .map_err(|error| sqlx::Error::Decode(Box::new(error)))
    })
    .transpose()
}

/// The carrier of the listing row `row_item`, an item URL whose page shows no identity: the
/// earliest stored product URL of the ListingSource other than it that names the same row in
/// another spelling of its listing page ([`are_spellings_of_one_page`]), such as its language
/// directory, and carries a captured listing as an [`IdentityCarrier`] does: a product URL, not
/// retired, not in an identity conflict and without a removal the mass-removal guard holds, whose
/// last capture recorded a titled product (a captured removal clears the title, as it clears the
/// identity an [`IdentityCarrier`] shows, so an untitled row carries nothing and its spelling is
/// captured as a duplicate rather than retired against a withdrawn listing). Such a row is captured
/// under the hash of its own item URL, which no other spelling shares, so it is found by its
/// spelling instead (`docs/crawler/scheduling-and-retries.md#captured-identity`). A URL that names
/// no row has none.
pub async fn row_spelling_carrier<'e, E>(
    executor: E,
    listing_source_id: &ListingSourceId,
    row_item: &Url,
) -> Result<Option<IdentityCarrier>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let Some(key_parameter) = row_item.query().and_then(|query| {
        query
            .split('&')
            .find(|pair| pair.starts_with(&format!("{ROW_PARAMETER}=")))
    }) else {
        return Ok(None);
    };
    let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
    // The key's query pair, which an item URL ends with (`item_url`), narrows the source's URLs to
    // the rows of that key; the spelling of their listing pages is compared here, as the crawler
    // spells URLs.
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT carrier.url, carrier.last_captured_title
         FROM listing_source_urls carrier
         WHERE carrier.listing_source_id = $1
           AND carrier.url <> $2
           AND right(carrier.url, length($3) + 1) IN ('?' || $3, '&' || $3)
           AND carrier.last_source_listing_id IS NOT NULL
           AND carrier.last_captured_title IS NOT NULL
           AND COALESCE(carrier.last_error_kind, '') NOT IN ('SourceListingIdConflict', $4)
           AND carrier.url_class = 'product'
           AND carrier.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
         ORDER BY carrier.created, carrier.url",
    )
    .bind(listing_source_id_uuid)
    .bind(row_item.as_str())
    .bind(key_parameter)
    .bind(MASS_REMOVAL_HELD_ERROR_KIND)
    .fetch_all(executor)
    .await?;
    for (url, title) in rows {
        let url = Url::parse(&url).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        if are_spellings_of_one_page(&url, row_item) {
            return Ok(Some(IdentityCarrier { url, title }));
        }
    }
    Ok(None)
}

/// A product URL of a ListingSource that a scraped page's head names as itself, by its canonical
/// link or a language alternate, and that carries a captured listing of its own: a product URL,
/// not retired, not in an identity conflict and without a removal the mass-removal guard holds,
/// whose last capture recorded a product (an
/// identity, a raw input and a title; a captured removal clears the title)
/// (`docs/crawler/scheduling-and-retries.md#declared-copies`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredCarrier {
    pub url: Url,
    /// The identity the carrier's listing was captured under.
    pub source_listing_id: String,
    /// The URLs retired as its declared copies so far.
    pub declared_copies: u64,
}

/// The declared copies a sweep put back into scraping, for one ListingSource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RearmedDeclaredCopies {
    pub listing_source_id: ListingSourceId,
    pub urls: u64,
}

/// The page whose head declares the pages a [`DeclaredCarrier`] is looked up among.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclaringPage<'a> {
    /// A page whose listing was never captured: any declared carrier counts.
    FirstScrape { url: &'a Url },
    /// A page captured under `captured_identity` whose last capture is its removal, so it has
    /// no listing left to keep: any carrier of another identity counts, even one stored after
    /// it. A URL that carries `captured_identity` shows the page's own product, which the page
    /// restores by its capture.
    Returning {
        url: &'a Url,
        captured_identity: &'a str,
    },
    /// A page whose listing was captured under `captured_identity`: only a carrier of another
    /// identity counts, and only one stored before every live URL that carries
    /// `captured_identity` (earlier `created`, then the lower URL), so of two captured pages that
    /// name each other only the later one gives way. Withdrawing the page withdraws the listing
    /// of its identity, which every URL carrying that identity shares, so the earliest of them
    /// whose last capture recorded a product decides, not the page alone.
    Captured {
        url: &'a Url,
        captured_identity: &'a str,
    },
}

impl DeclaringPage<'_> {
    fn url(&self) -> &Url {
        match self {
            Self::FirstScrape { url }
            | Self::Returning { url, .. }
            | Self::Captured { url, .. } => url,
        }
    }

    fn captured_identity(&self) -> Option<&str> {
        match self {
            Self::FirstScrape { .. } => None,
            Self::Returning {
                captured_identity, ..
            }
            | Self::Captured {
                captured_identity, ..
            } => Some(captured_identity),
        }
    }

    /// Whether only a carrier stored before the page's identity's earliest live URL counts.
    fn needs_earlier_carrier(&self) -> bool {
        matches!(self, Self::Captured { .. })
    }
}

/// The earliest stored [`DeclaredCarrier`] of `page` among the product URLs of
/// `listing_source_id` stored under one of `declared` (each in every
/// [page spelling](CrawledUrl::page_spellings)), never the page itself in any spelling. A carrier
/// with fewer than [`MAX_DECLARED_COPIES_PER_CARRIER`] declared copies comes first, so one that
/// has the most it takes is answered only when every carrier the head names has.
pub async fn declared_carrier<'e, E>(
    executor: E,
    listing_source_id: &ListingSourceId,
    page: DeclaringPage<'_>,
    declared: &[Url],
) -> Result<Option<DeclaredCarrier>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let spellings = |url: &Url| {
        CrawledUrl::new(url.clone())
            .page_spellings()
            .into_iter()
            .map(String::from)
    };
    let declared: Vec<String> = declared.iter().flat_map(spellings).collect();
    let page_spellings: Vec<String> = spellings(page.url()).collect();
    let row: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT url, last_source_listing_id, declared_copies
         FROM (
         SELECT carrier.url, carrier.last_source_listing_id, carrier.created,
                (SELECT count(*)
                 FROM listing_source_urls copy
                 WHERE copy.listing_source_id = $1
                   AND copy.duplicate_of_url = carrier.url
                   AND copy.duplicate_evidence IN ('CANONICAL_LINK_OTHER_IDENTITY',
                                                   'LANGUAGE_ALTERNATE_OTHER_IDENTITY'))
                    AS declared_copies
         FROM listing_source_urls carrier
         WHERE carrier.listing_source_id = $1
           AND carrier.url = ANY($2)
           AND carrier.url <> ALL($3)
           AND carrier.url_class = 'product'
           AND carrier.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
           AND COALESCE(carrier.last_error_kind, '') NOT IN ('SourceListingIdConflict', $6)
           AND carrier.last_source_listing_id IS NOT NULL
           AND carrier.last_captured_raw_input_sha256 IS NOT NULL
           AND carrier.last_captured_title IS NOT NULL
           AND ($4::text IS NULL OR (
               carrier.last_source_listing_id <> $4
               AND (NOT $8::boolean OR (carrier.created, carrier.url) < (
                   SELECT keeper.created, keeper.url
                   FROM listing_source_urls keeper
                   WHERE keeper.listing_source_id = $1
                     AND keeper.url_class = 'product'
                     AND keeper.last_source_listing_id = $4
                     AND (keeper.url = $5
                          OR (keeper.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
                              AND keeper.last_captured_title IS NOT NULL))
                   ORDER BY keeper.created, keeper.url
                   LIMIT 1))))
         ) AS carriers
         ORDER BY declared_copies >= $7, created, url
         LIMIT 1",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(&declared)
    .bind(&page_spellings)
    .bind(page.captured_identity())
    .bind(page.url().as_str())
    .bind(MASS_REMOVAL_HELD_ERROR_KIND)
    .bind(MAX_DECLARED_COPIES_PER_CARRIER as i64)
    .bind(page.needs_earlier_carrier())
    .fetch_optional(executor)
    .await?;
    row.map(|(url, source_listing_id, declared_copies)| {
        Ok(DeclaredCarrier {
            url: Url::parse(&url).map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            source_listing_id,
            declared_copies: u64::try_from(declared_copies)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
        })
    })
    .transpose()
}

/// Puts back into scraping every product URL retired as a [declared copy](DeclaredCarrier) whose
/// carrier no longer carries a listing: its row is gone, retired or no product URL, its last
/// capture is a removal, or it never captured (a batch claimant whose capture failed). A carrier
/// whose removal is only being captured (a captured URL whose capture was forgotten) or held, or
/// that is in an identity conflict, still carries. The copy is set `ACTIVE` without its
/// retirement record, failure state and page hash and scraper-context fingerprint, due at once,
/// so its next scrape judges it again: retired as the copy of another carrier, or captured
/// (`docs/crawler/scheduling-and-retries.md#declared-copies`).
pub async fn rearm_declared_copies_of_gone_carriers<'e, E>(
    executor: E,
) -> Result<Vec<RearmedDeclaredCopies>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    let rows: Vec<(uuid::Uuid, i64)> = sqlx::query_as(
        "WITH rearmed AS (
             UPDATE listing_source_urls copy
             SET crawler_disposition = 'ACTIVE',
                 duplicate_of_url = NULL,
                 duplicate_evidence = NULL,
                 duplicate_retired_at = NULL,
                 last_scraped = NULL,
                 last_scraped_hash = NULL,
                 last_scraped_schema_fingerprint = NULL,
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 identity_conflict_streak = 0,
                 identity_conflict_since = NULL,
                 identity_conflict_last = NULL,
                 identity_conflict_carried_identity = NULL,
                 last_error_kind = NULL,
                 last_error_message = NULL,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 updated = NOW()
             WHERE copy.crawler_disposition = 'DUPLICATE'
               AND copy.url_class = 'product'
               AND copy.duplicate_evidence IN ('CANONICAL_LINK_OTHER_IDENTITY',
                                               'LANGUAGE_ALTERNATE_OTHER_IDENTITY')
               AND NOT EXISTS (
                   SELECT 1
                   FROM listing_source_urls carrier
                   WHERE carrier.listing_source_id = copy.listing_source_id
                     AND carrier.url = copy.duplicate_of_url
                     AND carrier.url_class = 'product'
                     AND carrier.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
                     AND (carrier.last_captured_title IS NOT NULL
                          OR (carrier.last_captured_raw_input_sha256 IS NULL
                              AND carrier.last_source_listing_id IS NOT NULL)))
             RETURNING copy.listing_source_id)
         SELECT listing_source_id, count(*) FROM rearmed GROUP BY listing_source_id",
    )
    .fetch_all(executor)
    .await?;
    rows.into_iter()
        .map(|(listing_source_id, urls)| {
            Ok(RearmedDeclaredCopies {
                listing_source_id: ListingSourceId::try_from(listing_source_id).map_err(
                    |source| {
                        sqlx::Error::Decode(Box::new(PersistedListingSourceIdError {
                            value: listing_source_id,
                            source,
                        }))
                    },
                )?,
                urls: u64::try_from(urls).map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            })
        })
        .collect()
}

/// Durable completion state for one ordinary crawler scrape.
#[derive(Debug, Clone)]
pub struct ScrapeCompletion {
    pub listing_source_id: ListingSourceId,
    pub url: Url,
    pub hash: String,
    pub schema_fingerprint: String,
    pub raw_input_sha256: Vec<u8>,
    pub source_listing_id: String,
    /// The identity the selected schema extracted; `None` when it extracted none, such as a sold
    /// page without the element, keeps the one recorded before, so a later swap to another
    /// product is still seen and the URL still [carries](IdentityCarrier) its identity.
    pub extracted_source_listing_id: Option<String>,
    /// The page showed another identity than at its previous capture under unchanged schemas,
    /// which records when (`page_identity_changed_at`).
    pub page_identity_changed: bool,
    /// The title the capture recorded; `None` keeps the one recorded before, as the capture
    /// leaves the listing's title unchanged.
    pub title: Option<String>,
    pub disposition: CrawlerDisposition,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
}

/// Durable completion state for one verified removal whose raw delete is captured
/// ([`ScraperCandidateService::mark_removed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalCompletion {
    pub listing_source_id: ListingSourceId,
    pub url: Url,
    pub raw_input_sha256: Vec<u8>,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
    /// The stored removed-page templates whose match withdrew the page; empty for a removal the
    /// shop's response showed.
    pub removed_by_templates: Vec<RemovedPageSchema>,
    /// The shared redirect target whose sharing showed the removal, if it did.
    pub removed_by_redirect_target: Option<Url>,
    /// The retirement the removal completes: a [declared copy](DeclaredCarrier) of another
    /// URL's captured listing is withdrawn and retired as that URL's duplicate in one write, so
    /// it never keeps the removal live without the retirement, or the reverse.
    pub retired_as_duplicate: Option<DuplicateRetirement>,
}

/// A schema-seed URL together with the raw-input fence observed when it was
/// selected. The fence is used if the seed later produces a transport failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaSeedCandidate {
    pub url: Url,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
}

/// The scraper health columns of a ListingSource, which fence every scrape-circuit
/// write. A streak without `next_scrape_at` is recorded evidence: the ListingSource
/// is scraped normally and the evidence counts towards opening the circuit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrapeHealthSnapshot {
    pub scrape_failure_streak: i32,
    pub last_scrape_error_kind: Option<String>,
    pub next_scrape_at: Option<OffsetDateTime>,
}

/// The two independently fenced writes performed when a circuit-opening fetch
/// failure is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrapeCircuitOpenOutcome {
    pub url_failure: CrawlerUrlWriteOutcome,
    pub scrape_circuit: CrawlerUrlWriteOutcome,
    /// The streak known to have been persisted when the scrape-circuit write applied.
    /// This is `None` when the scrape-circuit write was stale.
    pub persisted_failure_streak: Option<u32>,
}

/// URL-level failure state to persist. Keeping the URL and its fence together
/// prevents a seed failure from accidentally using the primary candidate's
/// optimistic-concurrency token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchFailureRequest {
    pub listing_source_id: ListingSourceId,
    pub url: Url,
    pub error_kind: String,
    pub error_message: String,
    pub status_code: Option<i32>,
    pub next_retry_at: OffsetDateTime,
    pub expected_last_captured_raw_input_sha256: Option<Vec<u8>>,
}

/// An identity conflict (`SourceListingIdConflict`) a scrape records on its URL: the failure, and
/// the identity its page showed that another product URL carried or claimed, `None` for a
/// conflict no other URL stands behind (a redirect, or a page identity change). The conflict is
/// released once no other URL carries that identity
/// (`docs/crawler/scheduling-and-retries.md#identity-conflicts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityConflictRequest {
    pub url_failure: FetchFailureRequest,
    pub carried_identity: Option<String>,
}

/// The independently fenced URL and scrape-circuit writes for a circuit-opening
/// failure. The URL request identifies the actual failing URL; the scrape-health
/// snapshot remains the candidate ListingSource's complete optimistic-concurrency
/// fence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrapeCircuitOpenRequest {
    pub url_failure: FetchFailureRequest,
    pub expected_scrape_health: ScrapeHealthSnapshot,
    pub scrape_error_kind: DomainFailureKind,
    pub scrape_status_code: Option<i32>,
    /// End of the scrape-circuit cooldown. `None` records the kind and streak as
    /// evidence while the ListingSource stays open for scraping.
    pub next_scrape_at: Option<OffsetDateTime>,
    /// The move a circuit that opened on a run of pages redirecting to one other host detected:
    /// an opened circuit records it as a candidate domain move for an operator
    /// (`docs/crawler/README.md#domain-moves`).
    pub detected_domain_move: Option<crate::domain_move::DetectedDomainMove>,
}

/// Calculates the next scrape failure streak from one candidate snapshot.
///
/// A streak is consecutive only for the same persisted scrape failure kind.
pub fn next_scrape_failure_streak(
    expected_scrape_health: &ScrapeHealthSnapshot,
    scrape_error_kind: DomainFailureKind,
) -> u32 {
    if expected_scrape_health.last_scrape_error_kind.as_deref() == Some(scrape_error_kind.as_str())
    {
        expected_scrape_health
            .scrape_failure_streak
            .max(0)
            .saturating_add(1) as u32
    } else {
        1
    }
}

/// Per-ListingSource LLM usage snapshot for operational logging.
pub struct ListingSourceLlmUsage {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    pub llm_calls_count: i64,
}

// ---------------------------------------------------------------------------
// Trait
// ---------------------------------------------------------------------------

/// How long, in days, the verdict that a never-captured URL answers a page with no product keeps the
/// URL `other` before a crawl stores it by the pattern again and the scraper checks it once more.
pub const NO_PRODUCT_VERDICT_DAYS: i32 = 30;

#[async_trait]
#[mockall::automock]
pub trait ScraperCandidateService: Send + Sync {
    async fn get_candidates(
        &self,
        source_limit: i64,
        urls_per_source: i64,
        excluded_listing_source_ids: &[ListingSourceId],
    ) -> Result<Vec<ScraperCandidate>, sqlx::Error>;
    /// Counts the URLs due for scraping, by the same eligibility rule as
    /// [`ScraperCandidateService::get_candidates`].
    async fn count_due_urls(&self) -> Result<u64, sqlx::Error>;
    /// The end of the confirmation of the ListingSource's mass removal that admits `batch`, while
    /// it is still in the future, else `None`: the mass-removal guard captures the batch's
    /// removals under it (`docs/crawler/scheduling-and-retries.md#mass-removal-guard`). An
    /// operator's confirmation admits every batch; the scraper's own, given on the shop's answers,
    /// admits only a batch whose removals are [all the shop's answers](HeldBatch::shop_answered).
    /// Read when a batch's removals are a mass removal, so a confirmation or its revocation applies
    /// to the next batch.
    async fn mass_removal_confirmed_until(
        &self,
        listing_source_id: &ListingSourceId,
        batch: HeldBatch,
    ) -> Result<Option<OffsetDateTime>, sqlx::Error>;
    /// Records that `batch` of the ListingSource held a mass removal now, in the source's
    /// [episode](MassRemovalEpisode) of holds, and, once the episode
    /// [confirms itself](MassRemovalEpisode::confirms_itself), confirms the mass removal as
    /// `SYSTEM` for [`MASS_REMOVAL_SELF_CONFIRMATION_HOURS`], ends the episode and makes the
    /// source's held removals due at once, in one transaction under the source's row lock. A
    /// confirmation that [admits](ScraperCandidateService::mass_removal_confirmed_until) `batch`,
    /// given meanwhile by another batch or an operator, is answered as it stands, and an
    /// operator's veto records nothing.
    async fn record_mass_removal_hold(
        &self,
        listing_source_id: &ListingSourceId,
        batch: HeldBatch,
    ) -> Result<MassRemovalHold, sqlx::Error>;
    /// Returns a random sample of product URLs for a ListingSource, other than the stored URLs
    /// `excluded_urls` names, to seed first-time schema generation with additional page layouts.
    /// A URL is drawn only while its retry is due and it recorded no fetch failure or
    /// schema-generation outcome since its last completed scrape; waiting on a product-schema
    /// review is neither.
    ///
    /// This query intentionally uses `ORDER BY RANDOM()` because the path is
    /// only used on schema cache misses, which are rare (typically one-time per
    /// ListingSource unless schema rows are reset).
    async fn get_random_product_urls_for_schema_seed(
        &self,
        listing_source_id: &ListingSourceId,
        excluded_urls: &[String],
        limit: i64,
    ) -> Result<Vec<SchemaSeedCandidate>, sqlx::Error>;
    async fn mark_as_scraped(
        &self,
        completion: ScrapeCompletion,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// The [carrier](IdentityCarrier) of `source_listing_id` among the ListingSource's product
    /// URLs other than `excluding_url`.
    async fn identity_carrier(
        &self,
        listing_source_id: &ListingSourceId,
        source_listing_id: &str,
        excluding_url: &Url,
    ) -> Result<Option<IdentityCarrier>, sqlx::Error>;
    /// The [carrier](row_spelling_carrier) of the listing row `row_item`, whose page shows no
    /// identity, among the ListingSource's other spellings of its row.
    async fn row_spelling_carrier(
        &self,
        listing_source_id: &ListingSourceId,
        row_item: &Url,
    ) -> Result<Option<IdentityCarrier>, sqlx::Error>;
    /// The [declared carrier](DeclaredCarrier) of `page` among the ListingSource's product URLs
    /// stored under one of `declared`, the pages its head names.
    async fn declared_carrier<'a>(
        &self,
        listing_source_id: &ListingSourceId,
        page: DeclaringPage<'a>,
        declared: &[Url],
    ) -> Result<Option<DeclaredCarrier>, sqlx::Error>;
    /// Puts back into scraping the declared copies whose carrier no longer carries a listing
    /// ([`rearm_declared_copies_of_gone_carriers`]).
    async fn rearm_declared_copies_of_gone_carriers(
        &self,
    ) -> Result<Vec<RearmedDeclaredCopies>, sqlx::Error>;
    /// What the crawler stores at the page a scrape of a URL of `listing_source_id` was
    /// redirected to, read before any raw observation is queued.
    async fn redirect_destination(
        &self,
        listing_source_id: &ListingSourceId,
        effective_url: &Url,
    ) -> Result<RedirectDestination, sqlx::Error>;
    /// Apply a redirect move only when the destination is still absent.
    async fn move_redirected_url(
        &self,
        redirect_move: RedirectUrlMove,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// Forgets the URL's last capture before a verified removal is captured: the page hash,
    /// scraper-context fingerprint and captured raw-input hash become `NULL`, and with them the
    /// title and the page identity, so the URL no longer [carries](IdentityCarrier) its identity
    /// for a product that moved to another URL. Neither a failed
    /// removal capture nor a failed [`mark_removed`](Self::mark_removed) afterwards can then
    /// leave the URL matching the product capture before the removal, which would skip a page
    /// that comes back unchanged and leave the listing removed.
    async fn forget_capture_before_removal(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// Records a verified removal whose raw delete is durably captured, or was captured by an
    /// earlier check, and makes the URL eligible for later rechecks. It forgets the page hash and
    /// scraper-context fingerprint of the last product scrape, so a page that comes back
    /// unchanged is extracted and captured again instead of skipped, and its title and page
    /// identity, so the URL [carries](IdentityCarrier) nothing until a capture shows a product
    /// again. A removal that
    /// `removed_by_templates` captured is recorded with them; when the stored list no longer
    /// holds one of them unchanged, retired or narrowed since the page was matched, the URL is
    /// left due at once, as the change's re-arm leaves the removals it finds. A removal a shared
    /// redirect target showed records that target (`removed_by_redirect_target`), so the evidence
    /// outlives the write. A removal that completes a retirement (`retired_as_duplicate`) leaves
    /// the URL `DUPLICATE` with its retirement record instead of eligible for rechecks.
    async fn mark_removed(
        &self,
        completion: &RemovalCompletion,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// Stores `urls`, the item URLs a listing page under `pattern`'s listing-row rule shows, as
    /// product URLs of the ListingSource, as the spider stores the links it finds
    /// (`docs/crawler/extraction-and-review.md#listing-rows`). Refused, storing nothing, when
    /// `pattern` is no longer the ListingSource's live pattern.
    async fn register_listing_row_urls(
        &self,
        listing_source_id: &ListingSourceId,
        pattern: &ProductUrlPattern,
        urls: &[Url],
    ) -> Result<
        (),
        crate::spider::classification::url_metadata_repository::UrlMetadataRepositoryError,
    >;
    /// Touch a page/schema fast-path scrape without changing the raw input or disposition.
    async fn touch_scraped(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        hash: &str,
        schema_fingerprint: &str,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// Records an identity conflict on its URL as [`mark_fetch_failure`](Self::mark_fetch_failure)
    /// records a failure, together with the identity the page showed.
    async fn mark_identity_conflict(
        &self,
        request: &IdentityConflictRequest,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// Retires a live product URL as `DUPLICATE`, recording the URL it duplicates, the evidence
    /// and the time, so the retirement can be found and undone.
    async fn retire_as_duplicate(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        retirement: &DuplicateRetirement,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    async fn set_class(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        url_class: UrlClass,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    /// Classifies the URL, whose listing was never captured, as other on the verdict that it
    /// answers a page with no product, such as an empty document, and keeps it other through crawls and URL-pattern approvals for
    /// [`NO_PRODUCT_VERDICT_DAYS`].
    async fn rule_no_product_page(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;
    #[allow(clippy::too_many_arguments)]
    async fn mark_fetch_failure(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        error_kind: &str,
        error_message: &str,
        status_code: Option<i32>,
        next_retry_at: OffsetDateTime,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;

    /// Records that the product page `url` redirected to the same page on another host while the
    /// scrape circuit stayed closed, as evidence of a domain move
    /// (`docs/crawler/README.md#domain-moves`); `true` when this page makes the move a candidate
    /// for an operator.
    async fn record_domain_move_evidence(
        &self,
        listing_source_id: &ListingSourceId,
        detected: &crate::domain_move::DetectedDomainMove,
        url: &Url,
    ) -> Result<bool, sqlx::Error>;

    /// Clears the suspected or candidate domain move of `listing_source_id` away from
    /// `crawl_host`, because the crawl host served the source's pages again; `true` when a move
    /// was cleared.
    async fn clear_undecided_domain_move(
        &self,
        listing_source_id: &ListingSourceId,
        crawl_host: &str,
    ) -> Result<bool, sqlx::Error>;

    /// Records URL failure state and attempts to open the scrape circuit.
    ///
    /// The result keeps the URL and scrape-circuit write outcomes separate because a
    /// current URL failure may commit even when the scrape-health snapshot is stale.
    /// The scrape-circuit update is fenced by the candidate's complete health snapshot.
    #[allow(clippy::too_many_arguments)]
    async fn mark_fetch_failure_and_open_scrape_circuit(
        &self,
        request: ScrapeCircuitOpenRequest,
    ) -> Result<ScrapeCircuitOpenOutcome, sqlx::Error> {
        let url_failure = request.url_failure;
        let url_failure_outcome = self
            .mark_fetch_failure(
                &url_failure.listing_source_id,
                &url_failure.url,
                &url_failure.error_kind,
                &url_failure.error_message,
                url_failure.status_code,
                url_failure.next_retry_at,
                url_failure
                    .expected_last_captured_raw_input_sha256
                    .as_deref(),
            )
            .await?;
        Ok(ScrapeCircuitOpenOutcome {
            url_failure: url_failure_outcome,
            scrape_circuit: CrawlerUrlWriteOutcome::NoopStale,
            persisted_failure_streak: None,
        })
    }

    /// Closes a recovering circuit if the candidate still owns the observed
    /// health snapshot. The default is a no-op for adapters without scrape-circuit
    /// persistence; the Postgres implementation provides the fence.
    async fn close_scrape_circuit(
        &self,
        _listing_source_id: &ListingSourceId,
        _expected_scrape_health: &ScrapeHealthSnapshot,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        Ok(CrawlerUrlWriteOutcome::NoopStale)
    }

    /// Records URL retry state for a page that waits on a pending product-schema review,
    /// including the review it waits on and the consecutive-wait streak. The wait is no failure
    /// and leaves the URL's failure count as it was. The write is
    /// [`NoopStale`](CrawlerUrlWriteOutcome::NoopStale) once that review is no longer pending,
    /// so a scrape that overlapped the verdict on the review cannot hold back a page the verdict
    /// released.
    async fn mark_waiting_on_schema_review(
        &self,
        request: SchemaReviewWaitRequest,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;

    /// Record a non-HTTP scraper failure (schema error, implausible fresh extraction, etc.).
    ///
    /// Unlike [`mark_fetch_failure`] this does **not** increment `failure_count` or
    /// set a `next_retry_at` backoff — these errors are not caused by the remote
    /// server being unavailable and should not suppress future fetches.
    async fn mark_scraper_failure(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        error_kind: &str,
        error_message: &str,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;

    /// Records a scrape that evaluated the page but has nothing to capture, such as a page
    /// that leaves a required value empty. The URL counts as scraped, so it returns at its
    /// normal scrape interval instead of after a retry cooldown, and keeps `outcome_kind` and
    /// `outcome_message` as its last error until a later scrape completes. Page, schema and
    /// raw-input hashes stay those of the last completed scrape, so the next scrape
    /// evaluates the page again. Any unsettled redirect the URL recorded ends with it.
    async fn mark_scraped_without_capture(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        outcome_kind: &str,
        outcome_message: &str,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;

    /// Counts, up to `limit`, the other product URLs of the ListingSource that stand at
    /// `target`: their last scrape ended there without a schema judging it
    /// (`RedirectTargetUnverified`) or with a removal the mass-removal guard held, or their last
    /// removal was captured on it.
    async fn count_urls_at_redirect_target(
        &self,
        listing_source_id: &ListingSourceId,
        target: &Url,
        excluded_url: &Url,
        limit: u64,
    ) -> Result<u64, sqlx::Error>;

    /// Records a scrape that ended at a redirect nothing settles, as
    /// [`mark_scraped_without_capture`](Self::mark_scraped_without_capture) does, together with
    /// the redirect's target and streak, and holds the URL back until `next_retry_at`.
    async fn mark_unsettled_redirect(
        &self,
        request: UnsettledRedirectRequest,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;

    /// Records a held page-directive withdrawal, as
    /// [`mark_scraped_without_capture`](Self::mark_scraped_without_capture) does, together with
    /// the refusal run it keeps.
    async fn mark_page_directive_withdrawal_held(
        &self,
        request: HeldPageDirectiveWithdrawal,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error>;

    /// Increment per-ListingSource LLM call counter used by schema generation flows.
    async fn increment_listing_source_llm_calls(
        &self,
        listing_source_id: &ListingSourceId,
        delta: i64,
    ) -> Result<(), sqlx::Error>;

    /// Try to increment per-ListingSource LLM call counter if the configured max would
    /// not be exceeded. Returns `true` when incremented, `false` when blocked
    /// by the limit.
    async fn try_increment_listing_source_llm_calls_with_limit(
        &self,
        listing_source_id: &ListingSourceId,
        delta: i64,
        max_calls: i64,
    ) -> Result<bool, sqlx::Error>;

    /// Returns whether the per-ListingSource LLM-call budget is already exhausted.
    async fn is_listing_source_llm_budget_exhausted(
        &self,
        listing_source_id: &ListingSourceId,
        max_calls: i64,
    ) -> Result<bool, sqlx::Error>;

    /// Returns per-ListingSource LLM call counts for the provided ListingSource IDs.
    async fn get_listing_source_llm_usage(
        &self,
        listing_source_ids: Vec<ListingSourceId>,
    ) -> Result<Vec<ListingSourceLlmUsage>, sqlx::Error>;
}

// ---------------------------------------------------------------------------
// Implementation
// ---------------------------------------------------------------------------

pub struct ScraperCandidateServiceImpl {
    pool: PgPool,
    max_llm_calls_per_listing_source: i64,
}

impl ScraperCandidateServiceImpl {
    pub fn new(pool: PgPool) -> Self {
        Self::new_with_max_llm_calls_per_listing_source(
            pool,
            DEFAULT_MAX_LLM_CALLS_PER_LISTING_SOURCE,
        )
    }

    pub fn new_with_max_llm_calls_per_listing_source(
        pool: PgPool,
        max_llm_calls_per_listing_source: i64,
    ) -> Self {
        Self {
            pool,
            max_llm_calls_per_listing_source,
        }
    }

    /// Writes URL failure state, fenced on the raw-input hash the candidate observed. Only a
    /// page waiting on a schema review records a review wait, and only while that product-schema
    /// review of the URL's ListingSource is still pending; every other failure clears the wait.
    /// Candidate selection reads a wait only while `last_error_kind` is still
    /// `PendingSchemaReview`, so writes that leave the columns cannot extend a streak either.
    ///
    /// A wait is no failure: it leaves `failure_count` as it was, so a page that only waited on a
    /// review stays a [schema seed](ScraperCandidateService::get_random_product_urls_for_schema_seed)
    /// once the review releases it. Every other failure counts one more.
    ///
    /// A [page error](is_page_error_status) adds one to the URL's `page_error_streak`, and any
    /// other failure, a wait included, resets it, as every completed scrape does
    /// (`docs/crawler/scheduling-and-retries.md#fetch-retries`).
    ///
    /// An identity conflict (`SourceListingIdConflict`) continues the URL's run of conflicts,
    /// which records its streak, its start, its latest conflict and the identity that conflict's
    /// page showed, and any other failure ends it. Candidate selection reads the run only while
    /// `last_error_kind` is still the conflict, so a write that leaves the columns ends it as
    /// well.
    ///
    /// A page-directive refusal continues the URL's [refusal run](PageDirectiveRefusalRun) and
    /// any other failure ends it. Every other outcome write ends the run as well, except a held
    /// page-directive withdrawal, which keeps it; so the stored run is always the current one.
    ///
    /// The pending check share-locks the review row before the URL row is written. Approval and
    /// rejection lock the review row first and release the waiting pages last, so a wait written
    /// while either verdict commits waits for it and then finds the review closed, instead of
    /// passing a check that read the review before the verdict committed and overwriting the page
    /// the verdict just released.
    async fn update_url_failure(
        &self,
        failure: UrlFailureUpdate<'_>,
        schema_review_wait: Option<SchemaReviewWait>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*failure.listing_source_id).into();
        let streak = schema_review_wait.map_or(Ok(0), |wait| i32::try_from(wait.streak));
        let streak = streak.map_err(|error| sqlx::Error::Encode(Box::new(error)))?;

        let result = sqlx::query(
            "/* crawler_url_failure_write */
             UPDATE listing_source_urls
             SET failure_count = CASE WHEN $8::uuid IS NULL
                                      THEN failure_count + 1
                                      ELSE failure_count END,
                 page_error_streak = CASE WHEN $10 THEN page_error_streak + 1 ELSE 0 END,
                 last_error_kind = $3,
                 last_error_message = $4,
                 last_status_code = $5,
                 next_retry_at = $6,
                 schema_review_waited_on = $8,
                 schema_review_wait_streak = $9,
                 updated = NOW(),
                 page_directive_refusal_streak =
                     CASE WHEN $3 <> 'PageDirectiveDisallowed' THEN 0
                          WHEN last_error_kind IN ('PageDirectiveDisallowed', 'MassRemovalHeld')
                          THEN page_directive_refusal_streak + 1
                          ELSE 1 END,
                 page_directive_refused_since =
                     CASE WHEN $3 <> 'PageDirectiveDisallowed' THEN NULL
                          WHEN last_error_kind IN ('PageDirectiveDisallowed', 'MassRemovalHeld')
                          THEN COALESCE(page_directive_refused_since, NOW())
                          ELSE NOW() END,
                 identity_conflict_streak =
                     CASE WHEN $3 <> 'SourceListingIdConflict' THEN 0
                          WHEN last_error_kind = 'SourceListingIdConflict'
                          THEN identity_conflict_streak + 1
                          ELSE 1 END,
                 identity_conflict_since =
                     CASE WHEN $3 <> 'SourceListingIdConflict' THEN NULL
                          WHEN last_error_kind = 'SourceListingIdConflict'
                          THEN COALESCE(identity_conflict_since, NOW())
                          ELSE NOW() END,
                 identity_conflict_last =
                     CASE WHEN $3 <> 'SourceListingIdConflict' THEN NULL ELSE NOW() END,
                 identity_conflict_carried_identity =
                     CASE WHEN $3 <> 'SourceListingIdConflict' THEN NULL ELSE $11 END
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $7::bytea
               AND ($8::uuid IS NULL OR EXISTS (
                   SELECT 1
                   FROM crawler_reviews cr
                   WHERE cr.review_id = $8
                     AND cr.listing_source_id = $1
                     AND cr.artifact_type = 'PRODUCT_SCHEMA'
                     AND cr.status = 'PENDING_REVIEW'
                   FOR SHARE
               ))",
        )
        .bind(listing_source_id_uuid)
        .bind(failure.url.to_string())
        .bind(failure.error_kind)
        .bind(failure.error_message)
        .bind(failure.status_code)
        .bind(failure.next_retry_at)
        .bind(failure.expected_last_captured_raw_input_sha256)
        .bind(schema_review_wait.map(|wait| *wait.review_id.as_uuid()))
        .bind(streak)
        .bind(is_page_error_kind(failure.error_kind))
        .bind(failure.identity_conflict_carried_identity)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }
}

/// Whether a persisted URL error kind names a [page error](is_page_error_status), such as
/// `HTTP_500`.
fn is_page_error_kind(error_kind: &str) -> bool {
    error_kind
        .strip_prefix("HTTP_")
        .and_then(|status| status.parse::<u16>().ok())
        .is_some_and(is_page_error_status)
}

/// The consecutive page errors a stored URL answered: its `page_error_streak` while its latest
/// outcome was a page error, and none otherwise
/// (`docs/crawler/scheduling-and-retries.md#fetch-retries`). A negative streak is invalid
/// persisted state and fails closed.
fn page_error_streak_from_row(
    page_error_streak: i32,
    last_error_kind: Option<&str>,
) -> Result<u32, sqlx::Error> {
    let page_error_streak =
        u32::try_from(page_error_streak).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    Ok(if last_error_kind.is_some_and(is_page_error_kind) {
        page_error_streak
    } else {
        0
    })
}

/// Decodes a stored page-directive refusal run, failing closed when its count and start
/// disagree.
fn page_directive_refusal_run_from_row(
    refusals: i32,
    since: Option<OffsetDateTime>,
) -> Result<Option<PageDirectiveRefusalRun>, sqlx::Error> {
    match (u32::try_from(refusals), since) {
        (Ok(0), None) => Ok(None),
        (Ok(refusals), Some(since)) if refusals > 0 => {
            Ok(Some(PageDirectiveRefusalRun { refusals, since }))
        }
        _ => Err(sqlx::Error::Decode(
            "persisted crawler page-directive refusal run is invalid".into(),
        )),
    }
}

/// The URL failure columns one fenced failure write sets.
struct UrlFailureUpdate<'a> {
    listing_source_id: &'a ListingSourceId,
    url: &'a Url,
    error_kind: &'a str,
    error_message: &'a str,
    status_code: Option<i32>,
    next_retry_at: OffsetDateTime,
    expected_last_captured_raw_input_sha256: Option<&'a [u8]>,
    /// The identity an identity conflict's page showed that another URL carried or claimed.
    identity_conflict_carried_identity: Option<&'a str>,
}

impl<'a> UrlFailureUpdate<'a> {
    /// The update that records `failure`, no identity conflict's carried identity among it.
    fn of(failure: &'a FetchFailureRequest) -> Self {
        Self {
            listing_source_id: &failure.listing_source_id,
            url: &failure.url,
            error_kind: &failure.error_kind,
            error_message: &failure.error_message,
            status_code: failure.status_code,
            next_retry_at: failure.next_retry_at,
            expected_last_captured_raw_input_sha256: failure
                .expected_last_captured_raw_input_sha256
                .as_deref(),
            identity_conflict_carried_identity: None,
        }
    }
}

/// What the crawler stores at `effective_url`, the page a product URL of the ListingSource
/// redirected to, in either trailing-slash spelling
/// (`docs/crawler/networking.md#duplicate-targets`).
pub(crate) async fn stored_redirect_destination<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: &ListingSourceId,
    effective_url: &Url,
) -> Result<RedirectDestination, sqlx::Error> {
    let (rows, products, foreign): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*),
                COUNT(*) FILTER (
                    WHERE listing_source_id = $2
                      AND url_class = 'product'
                      AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')),
                COUNT(*) FILTER (
                    WHERE listing_source_id <> $2
                       OR (url_class <> 'product' AND crawler_disposition <> 'DUPLICATE'))
         FROM listing_source_urls
         WHERE url = ANY($1::text[])",
    )
    .bind(destination_spellings(effective_url))
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_one(executor)
    .await?;
    Ok(match rows {
        0 => RedirectDestination::Unknown,
        rows if products == rows => RedirectDestination::ProductOfListingSource,
        rows if foreign == rows => RedirectDestination::NotAProductOfListingSource,
        _ => RedirectDestination::Unsettled,
    })
}

/// A ListingSource's stored listing-row rule or product page selector does not decode or apply.
#[derive(Debug, thiserror::Error)]
#[error("the stored listing-row rule or product page selector is invalid")]
struct InvalidStoredPageReading(#[source] application::error::BoxError);

/// The live URL pattern a scraper candidate carries from its ListingSource's columns, `None`
/// without one or when a stored regex does not decode. A stored listing-row rule or product page
/// selector that does not decode or apply fails instead: without it a listing page, or any page
/// the pattern takes, would be captured as a product.
fn scraper_candidate_pattern(
    include: Option<&str>,
    exclude: Option<&str>,
    matching: Option<&str>,
    requires_product_markup: bool,
    listing_rows: Option<serde_json::Value>,
    product_page_selector: Option<&str>,
) -> Result<Option<ProductUrlPattern>, InvalidStoredPageReading> {
    let listing_rows = listing_rows_from_persisted(listing_rows)
        .map_err(|error| InvalidStoredPageReading(Box::new(error)))?;
    let has_rule = listing_rows.is_some() || product_page_selector.is_some();
    match UrlPatternMatching::from_persisted_column(matching).and_then(|matching| {
        ProductUrlPattern::from_stored(
            include,
            exclude,
            matching,
            requires_product_markup,
            listing_rows,
            product_page_selector,
        )
    }) {
        Ok(pattern) => Ok(pattern),
        Err(error) if has_rule => Err(InvalidStoredPageReading(Box::new(error))),
        Err(_) => Ok(None),
    }
}

/// The URLs a redirect destination may already be stored under: its page with or without the
/// trailing slash names one page (`docs/crawler/networking.md#stored-urls`), so a row under either
/// spelling makes the destination known instead of gaining a second row for the page.
fn destination_spellings(effective_url: &Url) -> Vec<String> {
    CrawledUrl::new(effective_url.clone())
        .page_spellings()
        .into_iter()
        .map(String::from)
        .collect()
}

/// Decodes a persisted review wait, failing closed when the review id and streak disagree.
fn schema_review_wait_from_row(
    review_id: Option<uuid::Uuid>,
    streak: i32,
) -> Result<Option<SchemaReviewWait>, sqlx::Error> {
    let invalid = |message: &'static str| sqlx::Error::Decode(message.into());
    match (review_id, u32::try_from(streak)) {
        (None, Ok(0)) => Ok(None),
        (Some(review_id), Ok(streak)) if streak > 0 => Ok(Some(SchemaReviewWait {
            review_id: CrawlerReviewId::try_from(review_id)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
            streak,
        })),
        _ => Err(invalid("persisted crawler schema review wait is invalid")),
    }
}

/// Decodes the shared redirect target a candidate row's last removal was captured on; a stored
/// target that does not parse fails closed.
fn removed_by_redirect_target_from_row(target: Option<String>) -> Result<Option<Url>, sqlx::Error> {
    target
        .map(|target| {
            Url::parse(&target).map_err(|_| {
                sqlx::Error::Decode("persisted crawler removal redirect target is invalid".into())
            })
        })
        .transpose()
}

/// Decodes the unsettled redirect a candidate row carries; a row whose last scrape did not end
/// at one carries neither target nor streak. Anything else fails closed.
fn unsettled_redirect_from_row(
    target: Option<String>,
    streak: i32,
) -> Result<Option<UnsettledRedirect>, sqlx::Error> {
    let invalid = || sqlx::Error::Decode("persisted crawler unsettled redirect is invalid".into());
    match (target, u32::try_from(streak)) {
        (None, Ok(0)) => Ok(None),
        (Some(target), Ok(streak)) if streak > 0 => Ok(Some(UnsettledRedirect {
            destination: Url::parse(&target).map_err(|_| invalid())?,
            streak,
        })),
        _ => Err(invalid()),
    }
}

#[derive(sqlx::FromRow)]
struct ScraperCandidateRow {
    listing_source_id: uuid::Uuid,
    crawl_host: String,
    listing_source_name: String,

    url_pattern: Option<String>,
    url_pattern_exclude: Option<String>,
    url_pattern_matching: Option<String>,
    url_pattern_requires_product_markup: bool,
    url_pattern_listing_rows: Option<serde_json::Value>,
    url_pattern_product_page_selector: Option<String>,
    url: String,
    source_record_key: String,
    last_scraped_hash: Option<String>,
    last_scraped_schema_fingerprint: Option<String>,
    last_captured_raw_input_sha256: Option<Vec<u8>>,
    scrape_failure_streak: i32,
    last_scrape_error_kind: Option<String>,
    next_scrape_at: Option<OffsetDateTime>,
    is_circuit_probe: bool,
    last_source_listing_id: Option<String>,
    last_extracted_source_listing_id: Option<String>,
    last_captured_title: Option<String>,
    schema_review_waited_on: Option<uuid::Uuid>,
    schema_review_wait_streak: i32,
    unsettled_redirect_target: Option<String>,
    unsettled_redirect_streak: i32,
    removed_by_redirect_target: Option<String>,
    page_error_streak: i32,
    last_error_kind: Option<String>,
    page_directive_refusal_streak: i32,
    page_directive_refused_since: Option<OffsetDateTime>,
    identity_conflict_streak: i32,
    domain_move_undecided: bool,
}

/// The ListingSource conditions of scraper eligibility over `listing_sources s`: crawling is
/// enabled, the source has a crawl root, it has LLM budget left (`$1`, the per-ListingSource LLM
/// call cap) and its scrape circuit is not cooling down.
macro_rules! scrapable_source_conditions {
    () => {
        r#"s.crawl_enabled = TRUE
          AND s.crawl_host IS NOT NULL
          AND s.llm_calls_count < $1
          AND (s.scrape_failure_streak = 0
               OR s.next_scrape_at IS NULL
               OR s.next_scrape_at <= NOW())"#
    };
}

/// Whether the ListingSource `listing_sources s` stores a product schema the scraper caches.
macro_rules! has_product_schema {
    () => {
        r#"EXISTS (
                  SELECT 1
                  FROM listing_source_product_schemas ps
                  WHERE ps.listing_source_id = s.listing_source_id
                    AND (jsonb_typeof(ps.product_schema) <> 'array'
                         OR jsonb_array_length(ps.product_schema) > 0)
              )"#
    };
}

/// Whether the ListingSource `listing_sources s` waits on its first product schema: it has no
/// product schema while its product-schema review is pending, so none of its URLs is scraped
/// until the review is decided.
macro_rules! awaits_first_product_schema {
    () => {
        concat!(
            "(NOT ",
            has_product_schema!(),
            r#"
              AND EXISTS (
                  SELECT 1
                  FROM crawler_reviews cr
                  WHERE cr.listing_source_id = s.listing_source_id
                    AND cr.artifact_type = 'PRODUCT_SCHEMA'
                    AND cr.status = 'PENDING_REVIEW'
              ))"#
        )
    };
}

/// Whether a page of the ListingSource `listing_sources s` waits on a pending schema review and
/// its retry delay has not passed. Every page of the source fails the same cached schemas, so the
/// source is held back as a whole until the first waiting page returns; the reviewer's decision
/// clears the waiting pages' delays and so releases it at once.
macro_rules! holds_on_schema_review_wait {
    () => {
        r#"EXISTS (
                  SELECT 1
                  FROM listing_source_urls w
                  WHERE w.listing_source_id = s.listing_source_id
                    AND w.last_error_kind = 'PendingSchemaReview'
                    AND w.next_retry_at > NOW()
              )"#
    };
}

/// Whether a URL `listing_source_urls su` names a listing never captured while the live schema
/// audit holds its ListingSource's new listings back: a pending audit review
/// (`schema_audit_required`, `review::schema_audit::SCHEMA_AUDIT_REASON`) found something the
/// approval guard refuses in the live schemas, such as the shop's name in every title, and a
/// listing first captured now would keep it in its permanent slug. One opened only for hints or a
/// human's request records `holds_new_listings` false and holds nothing; one that records no flag
/// holds. Captured listings keep updating.
macro_rules! holds_new_listing_for_schema_audit {
    () => {
        r#"(su.last_source_listing_id IS NULL
              AND EXISTS (
                  SELECT 1
                  FROM crawler_reviews cr
                  WHERE cr.listing_source_id = s.listing_source_id
                    AND cr.artifact_type = 'PRODUCT_SCHEMA'
                    AND cr.status = 'PENDING_REVIEW'
                    AND cr.reason = 'schema_audit_required'
                    AND COALESCE(
                        (cr.validation_summary->'schema_audit'->>'holds_new_listings')::boolean,
                        TRUE)
              ))"#
    };
}

/// Whether the identity conflict a URL `listing_source_urls su` last recorded is released, so the
/// URL is due at once instead of at the end of its growing retry delay
/// (`docs/crawler/scheduling-and-retries.md#identity-conflicts`): the product schemas of its
/// ListingSource changed, or were removed, since that conflict, so the next scrape may derive the
/// captured identity again; or no other live product URL holds the identity the conflicted page
/// showed any more: none carries it ([`IdentityCarrier`]) and none captured under it is parked in
/// a conflict of its own, as when the carrier was retired or captured a removal. A parked carrier
/// captured under the identity still holds it: its conflict may end and its page show its product
/// again, and releasing the URL meanwhile would let a different product that reuses the code write
/// the carrier's listing. A parked URL captured under its URL hash holds nothing: it writes no
/// listing under the identity, whatever its page shows.
macro_rules! identity_conflict_released {
    () => {
        concat!(
            r#"(su.last_error_kind = 'SourceListingIdConflict'
                   AND su.identity_conflict_last IS NOT NULL
                   AND (NOT EXISTS (
                            SELECT 1
                            FROM listing_source_product_schemas ps
                            WHERE ps.listing_source_id = su.listing_source_id
                              AND ps.updated <= su.identity_conflict_last
                        )
                        OR (su.identity_conflict_carried_identity IS NOT NULL
                            AND NOT EXISTS (
                                SELECT 1
                                FROM listing_source_urls carrier
                                WHERE carrier.listing_source_id = su.listing_source_id
                                  AND carrier.url <> su.url
                                  AND carrier.url_class = 'product'
                                  AND carrier.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
                                  AND ((carrier.last_source_listing_id
                                            = su.identity_conflict_carried_identity
                                        AND carrier.last_error_kind = 'SourceListingIdConflict')
                                       OR ("#,
            carrier_shows_identity!("su.identity_conflict_carried_identity"),
            r#"
                                           AND (carrier.last_source_listing_id
                                                    = su.identity_conflict_carried_identity
                                                OR carrier.last_error_kind
                                                    IS DISTINCT FROM 'SourceListingIdConflict')))
                            ))))"#
        )
    };
}

/// The ListingSources the scraper may scrape now, with what each candidate carries of its
/// source. Binds `$1`, the per-ListingSource LLM call cap, and `$2`, the ListingSource IDs to
/// leave out. A source waiting on its first product schema, or held back by a page waiting on a
/// schema review, is left out as a whole.
macro_rules! scrapable_sources_cte {
    () => {
        concat!(
            r#"
    WITH scrapable_sources AS (
        SELECT
            s.listing_source_id, s.crawl_host,
            s.listing_source_name, s.url_pattern, s.url_pattern_exclude, s.url_pattern_matching,
            s.url_pattern_requires_product_markup, s.url_pattern_listing_rows,
            s.url_pattern_product_page_selector,
            s.scrape_failure_streak,
            s.last_scrape_error_kind,
            s.next_scrape_at,
            (s.scrape_failure_streak > 0
                AND s.next_scrape_at IS NOT NULL
                AND s.next_scrape_at <= NOW()) AS is_circuit_probe
        FROM listing_sources s
        WHERE "#,
            scrapable_source_conditions!(),
            r#"
          AND NOT "#,
            awaits_first_product_schema!(),
            r#"
          AND NOT "#,
            holds_on_schema_review_wait!(),
            r#"
          AND NOT (s.listing_source_id = ANY($2))
    )"#
        )
    };
}

/// Whether the URL `listing_source_urls su` of the scrapable source `s` is due for scraping,
/// shared by every query that selects or counts due URLs so their definitions cannot drift. A
/// URL whose redirect target no cached schema could judge (`RedirectTargetUnverified`) waits out
/// its recheck delay only while its ListingSource stores no product schema: once one is stored,
/// however it got there, the target can be judged, so the URL is due at its scrape interval.
///
/// The class, disposition and last-scrape conditions are spelled exactly as the predicates and
/// keys of `idx_listing_source_urls_scrape_due`, where each source's due URLs are one range, and
/// `idx_listing_source_urls_scrape_due_since`, which an exact count of every due URL reads: a URL
/// never scraped sorts as scraped at `-infinity`, before every scraped one.
macro_rules! due_url_conditions {
    () => {
        concat!(
            r#"su.url_class = 'product'
          AND su.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
          AND COALESCE(su.last_scraped, '-infinity'::timestamptz) < NOW() - INTERVAL '1 day'
          AND (su.next_retry_at IS NULL OR su.next_retry_at <= NOW()
               OR (su.last_error_kind = 'RedirectTargetUnverified' AND "#,
            has_product_schema!(),
            r#")
               OR "#,
            identity_conflict_released!(),
            r#")
          AND NOT "#,
            holds_new_listing_for_schema_audit!()
        )
    };
}

/// The first due URLs, in scrape order, of the selected source `s` among those `partition`
/// admits, at most as many as the source sends: one probe URL for a source whose scrape circuit
/// cooldown has ended, `$4` otherwise. The scraper takes a source's pages waiting on a schema
/// review after its other due pages, an order no single index key provides, so
/// [`SCRAPER_CANDIDATE_QUERY`] reads the two partitions separately: each is one range of
/// `idx_listing_source_urls_scrape_due` (the waiting pages are also found through
/// `idx_listing_source_urls_pending_schema_review`), read in key order up to the limit instead
/// of reading and sorting every due URL of the source.
macro_rules! first_due_urls_of_source {
    ($partition:literal) => {
        concat!(
            r#"SELECT su.*
             FROM listing_source_urls su
             WHERE su.listing_source_id = s.listing_source_id
               AND "#,
            due_url_conditions!(),
            r#"
               AND "#,
            $partition,
            r#"
             ORDER BY COALESCE(su.last_scraped, '-infinity'::timestamptz), su.url
             LIMIT CASE WHEN s.is_circuit_probe THEN 1 ELSE $4 END"#
        )
    };
}

/// Binds `$3`, the number of ListingSources, and `$4`, the URLs per ListingSource, after the
/// [`scrapable_sources_cte`] parameters. It picks the sources at random among those with a due
/// URL first and then reads the first due URLs of each, so the work of a call grows with the
/// sources and URLs it returns, not with how many URLs are due over all sources or in one source.
///
/// The sources are shuffled before their due URLs are looked up, and the lookups stop once `$3`
/// sources have one: a source's lookup reads past every URL at the head of its due range that
/// waits out a retry delay, which a failed scrape leaves there because it does not move
/// `last_scraped`, so looking up every scrapable source on every call read thousands of such
/// URLs for each of the few sources that hold them (#3378). The first `$3` sources with a due URL
/// in a random order are a random choice among all of them, as shuffling after the lookups was.
const SCRAPER_CANDIDATE_QUERY: &str = concat!(
    scrapable_sources_cte!(),
    r#",
    selected_sources AS (
        SELECT s.*
        -- Postgres keeps the order of a subquery with its own `ORDER BY` and runs the lateral
        -- lookup for one source after the other until the `LIMIT` is met.
        FROM (SELECT * FROM scrapable_sources ORDER BY random()) s
        -- One due URL per source, looked up source by source: an `EXISTS` here is planned
        -- as a join over every due URL of every source.
        CROSS JOIN LATERAL (
            SELECT 1
            FROM listing_source_urls su
            WHERE su.listing_source_id = s.listing_source_id
              AND "#,
    due_url_conditions!(),
    r#"
            LIMIT 1
        ) due
        LIMIT $3
    )
    SELECT
        s.listing_source_id, s.crawl_host, s.listing_source_name,
        s.url_pattern, s.url_pattern_exclude, s.url_pattern_matching,
        s.url_pattern_requires_product_markup, s.url_pattern_listing_rows,
        s.url_pattern_product_page_selector, u.url,
        u.source_record_key,
        u.last_scraped_hash,
        u.last_scraped_schema_fingerprint,
        u.last_captured_raw_input_sha256,
        s.scrape_failure_streak, s.last_scrape_error_kind, s.next_scrape_at, s.is_circuit_probe,
        u.last_source_listing_id, u.last_extracted_source_listing_id, u.last_captured_title,
        u.schema_review_waited_on,
        u.schema_review_wait_streak, u.unsettled_redirect_target, u.unsettled_redirect_streak,
        u.removed_by_redirect_target,
        u.page_error_streak, u.last_error_kind,
        u.page_directive_refusal_streak, u.page_directive_refused_since,
        u.identity_conflict_streak,
        EXISTS (
            SELECT 1
            FROM listing_source_domain_moves m
            WHERE m.listing_source_id = s.listing_source_id
              AND m.state IN ('SUSPECTED', 'CANDIDATE')
              AND m.from_host = s.crawl_host
        ) AS domain_move_undecided
    FROM selected_sources s
    CROSS JOIN LATERAL (
        SELECT
            su.url,
            su.raw_source_record_key AS source_record_key,
            su.last_scraped_hash,
            su.last_scraped_schema_fingerprint,
            su.last_captured_raw_input_sha256,
            su.last_source_listing_id,
            su.last_extracted_source_listing_id,
            su.last_captured_title,
            CASE WHEN su.last_error_kind = 'PendingSchemaReview'
                 THEN su.schema_review_waited_on END AS schema_review_waited_on,
            CASE WHEN su.last_error_kind = 'PendingSchemaReview'
                 THEN su.schema_review_wait_streak ELSE 0 END AS schema_review_wait_streak,
            CASE WHEN su.last_error_kind IN ('RedirectTargetUnverified',
                                              'RedirectDestinationUnsettled',
                                              'MassRemovalHeld')
                 THEN su.unsettled_redirect_target END AS unsettled_redirect_target,
            CASE WHEN su.last_error_kind IN ('RedirectTargetUnverified',
                                              'RedirectDestinationUnsettled',
                                              'MassRemovalHeld')
                 THEN su.unsettled_redirect_streak ELSE 0 END AS unsettled_redirect_streak,
            su.removed_by_redirect_target,
            su.page_error_streak,
            su.last_error_kind,
            CASE WHEN su.last_error_kind IN ('PageDirectiveDisallowed', 'MassRemovalHeld')
                 THEN su.page_directive_refusal_streak ELSE 0 END
                 AS page_directive_refusal_streak,
            CASE WHEN su.last_error_kind IN ('PageDirectiveDisallowed', 'MassRemovalHeld')
                 THEN su.page_directive_refused_since END AS page_directive_refused_since,
            CASE WHEN su.last_error_kind = 'SourceListingIdConflict'
                 THEN su.identity_conflict_streak ELSE 0 END AS identity_conflict_streak,
            row_number() OVER (
                ORDER BY (su.last_error_kind = 'PendingSchemaReview') IS TRUE,
                         COALESCE(su.last_scraped, '-infinity'::timestamptz), su.url
            ) AS source_url_rank
        FROM (
            ("#,
    first_due_urls_of_source!("su.last_error_kind IS DISTINCT FROM 'PendingSchemaReview'"),
    r#")
            UNION ALL
            ("#,
    first_due_urls_of_source!("su.last_error_kind = 'PendingSchemaReview'"),
    r#")
        ) su
        ORDER BY (su.last_error_kind = 'PendingSchemaReview') IS TRUE,
                 COALESCE(su.last_scraped, '-infinity'::timestamptz), su.url
        LIMIT CASE WHEN s.is_circuit_probe THEN 1 ELSE $4 END
    ) u
    ORDER BY s.listing_source_id, u.source_url_rank, u.url
    "#
);

// Declared after the query macros above, which its queries expand.
mod due_url_count;

#[async_trait]
impl ScraperCandidateService for ScraperCandidateServiceImpl {
    async fn get_candidates(
        &self,
        source_limit: i64,
        urls_per_source: i64,
        excluded_listing_source_ids: &[ListingSourceId],
    ) -> Result<Vec<ScraperCandidate>, sqlx::Error> {
        let excluded_listing_source_uuids: Vec<uuid::Uuid> = excluded_listing_source_ids
            .iter()
            .map(|listing_source_id| uuid::Uuid::from(*listing_source_id))
            .collect();
        let rows = sqlx::query_as::<_, ScraperCandidateRow>(SCRAPER_CANDIDATE_QUERY)
            .bind(self.max_llm_calls_per_listing_source)
            .bind(excluded_listing_source_uuids)
            .bind(source_limit)
            .bind(urls_per_source)
            .fetch_all(&self.pool)
            .await?;

        let mut candidates = Vec::new();
        // The sources whose invalid rule was logged, so a source warns once per read, not once
        // per due URL.
        let mut invalid_rules = std::collections::HashSet::new();
        for row in rows {
            let Some(url) = Url::parse(&row.url).ok() else {
                continue;
            };
            let schema_review_wait = schema_review_wait_from_row(
                row.schema_review_waited_on,
                row.schema_review_wait_streak,
            )?;
            let unsettled_redirect = unsettled_redirect_from_row(
                row.unsettled_redirect_target,
                row.unsettled_redirect_streak,
            )?;
            let removed_by_redirect_target =
                removed_by_redirect_target_from_row(row.removed_by_redirect_target)?;
            let page_error_streak =
                page_error_streak_from_row(row.page_error_streak, row.last_error_kind.as_deref())?;
            let page_directive_refusals = page_directive_refusal_run_from_row(
                row.page_directive_refusal_streak,
                row.page_directive_refused_since,
            )?;
            let identity_conflict_streak = u32::try_from(row.identity_conflict_streak)
                .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
            let url_pattern = match scraper_candidate_pattern(
                row.url_pattern.as_deref(),
                row.url_pattern_exclude.as_deref(),
                row.url_pattern_matching.as_deref(),
                row.url_pattern_requires_product_markup,
                row.url_pattern_listing_rows.clone(),
                row.url_pattern_product_page_selector.as_deref(),
            ) {
                Ok(url_pattern) => url_pattern,
                Err(error) => {
                    if invalid_rules.insert(row.listing_source_id) {
                        crate::logging::warn_in_source!(
                            listing_source_id = %row.listing_source_id,
                            error = ?error,
                            "Not scraping a ListingSource whose stored listing-row rule or product page selector is invalid"
                        );
                    }
                    continue;
                }
            };
            candidates.push(ScraperCandidate {
                listing_source_id: ListingSourceId::try_from(row.listing_source_id)
                    .map_err(|error| sqlx::Error::Decode(Box::new(error)))?,
                crawl_host: row.crawl_host,
                listing_source_name: row.listing_source_name,
                url_pattern,
                url,
                source_record_key: row.source_record_key,
                last_scraped_hash: row.last_scraped_hash,
                last_scraped_schema_fingerprint: row.last_scraped_schema_fingerprint,
                last_captured_raw_input_sha256: row.last_captured_raw_input_sha256,
                scrape_health: ScrapeHealthSnapshot {
                    scrape_failure_streak: row.scrape_failure_streak,
                    last_scrape_error_kind: row.last_scrape_error_kind,
                    next_scrape_at: row.next_scrape_at,
                },
                is_circuit_probe: row.is_circuit_probe,
                last_source_listing_id: row.last_source_listing_id,
                last_extracted_source_listing_id: row.last_extracted_source_listing_id,
                last_captured_title: row.last_captured_title,
                schema_review_wait,
                unsettled_redirect,
                removed_by_redirect_target,
                page_error_streak,
                page_directive_refusals,
                identity_conflict_streak,
                domain_move_undecided: row.domain_move_undecided,
            });
        }

        Ok(candidates)
    }

    async fn count_due_urls(&self) -> Result<u64, sqlx::Error> {
        due_url_count::count_due_urls(&self.pool, self.max_llm_calls_per_listing_source).await
    }

    async fn get_random_product_urls_for_schema_seed(
        &self,
        listing_source_id: &ListingSourceId,
        excluded_urls: &[String],
        limit: i64,
    ) -> Result<Vec<SchemaSeedCandidate>, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let rows: Vec<(String, Option<Vec<u8>>)> = sqlx::query_as(
            r#"
            SELECT su.url, su.last_captured_raw_input_sha256
            FROM listing_source_urls su
            JOIN listing_sources s ON s.listing_source_id = su.listing_source_id
            WHERE s.crawl_enabled = TRUE
              AND s.crawl_host IS NOT NULL
              AND su.listing_source_id = $1
              AND su.url_class = 'product'
              AND su.crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
              AND su.url <> ALL($2::text[])
              AND (su.next_retry_at IS NULL OR su.next_retry_at <= NOW())
              AND su.failure_count = 0
              AND (s.scrape_failure_streak = 0
                   OR s.next_scrape_at IS NULL
                   OR s.next_scrape_at <= NOW())
            -- Intentional: schema seeding runs on a rare path (typically once per
            -- ListingSource), so ORDER BY RANDOM() keeps this simple. If rows per ListingSource grow
            -- to millions, switch to TABLESAMPLE BERNOULLI or keyset-random.
            ORDER BY RANDOM()
            LIMIT $3
            "#,
        )
        .bind(listing_source_id_uuid)
        .bind(excluded_urls)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .filter_map(|(raw_url, expected_last_captured_raw_input_sha256)| {
                Url::parse(&raw_url).ok().map(|url| SchemaSeedCandidate {
                    url,
                    expected_last_captured_raw_input_sha256,
                })
            })
            .collect())
    }

    async fn mark_as_scraped(
        &self,
        completion: ScrapeCompletion,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let ScrapeCompletion {
            listing_source_id,
            url,
            hash,
            schema_fingerprint,
            raw_input_sha256,
            source_listing_id,
            extracted_source_listing_id,
            page_identity_changed,
            title,
            disposition,
            expected_last_captured_raw_input_sha256,
        } = completion;
        let listing_source_id_uuid: uuid::Uuid = listing_source_id.into();
        let url_str = url.to_string();

        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped = NOW(),
                 last_scraped_hash = $3,
                 last_scraped_schema_fingerprint = $4,
                 last_captured_raw_input_sha256 = $5,
                 last_source_listing_id = $6,
                 last_extracted_source_listing_id = COALESCE($10, last_extracted_source_listing_id),
                 page_identity_changed_at = CASE WHEN $11 THEN NOW()
                                                 ELSE page_identity_changed_at END,
                 last_captured_title = COALESCE($9, last_captured_title),
                 removed_by_templates = NULL,
                 removed_by_redirect_target = NULL,
                 crawler_disposition = $7,
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 last_error_kind = NULL,
                 last_error_message = NULL,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 schema_review_waited_on = NULL,
                 schema_review_wait_streak = 0,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $8::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url_str)
        .bind(&hash)
        .bind(&schema_fingerprint)
        .bind(&raw_input_sha256)
        .bind(&source_listing_id)
        .bind(disposition.as_str())
        .bind(expected_last_captured_raw_input_sha256.as_deref())
        .bind(&title)
        .bind(&extracted_source_listing_id)
        .bind(page_identity_changed)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn identity_carrier(
        &self,
        listing_source_id: &ListingSourceId,
        source_listing_id: &str,
        excluding_url: &Url,
    ) -> Result<Option<IdentityCarrier>, sqlx::Error> {
        identity_carrier(
            &self.pool,
            listing_source_id,
            source_listing_id,
            excluding_url,
        )
        .await
    }

    async fn row_spelling_carrier(
        &self,
        listing_source_id: &ListingSourceId,
        row_item: &Url,
    ) -> Result<Option<IdentityCarrier>, sqlx::Error> {
        row_spelling_carrier(&self.pool, listing_source_id, row_item).await
    }

    async fn declared_carrier<'a>(
        &self,
        listing_source_id: &ListingSourceId,
        page: DeclaringPage<'a>,
        declared: &[Url],
    ) -> Result<Option<DeclaredCarrier>, sqlx::Error> {
        declared_carrier(&self.pool, listing_source_id, page, declared).await
    }

    async fn rearm_declared_copies_of_gone_carriers(
        &self,
    ) -> Result<Vec<RearmedDeclaredCopies>, sqlx::Error> {
        rearm_declared_copies_of_gone_carriers(&self.pool).await
    }

    async fn redirect_destination(
        &self,
        listing_source_id: &ListingSourceId,
        effective_url: &Url,
    ) -> Result<RedirectDestination, sqlx::Error> {
        stored_redirect_destination(&self.pool, listing_source_id, effective_url).await
    }

    async fn move_redirected_url(
        &self,
        redirect_move: RedirectUrlMove,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let RedirectUrlMove {
            listing_source_id,
            original_url,
            effective_url,
            hash,
            schema_fingerprint,
            raw_input_sha256,
            source_listing_id,
            extracted_source_listing_id,
            title,
            disposition,
            expected_last_captured_raw_input_sha256,
        } = redirect_move;
        if original_url == effective_url {
            return Err(sqlx::Error::Protocol(
                "redirected crawler URL move requires distinct URLs".to_owned(),
            ));
        }

        let listing_source_id_uuid: uuid::Uuid = listing_source_id.into();
        let mut transaction = self.pool.begin().await?;
        let source_identity: Option<Option<String>> = sqlx::query_scalar(
            "SELECT last_source_listing_id
             FROM listing_source_urls
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $3::bytea
             FOR UPDATE",
        )
        .bind(listing_source_id_uuid)
        .bind(original_url.to_string())
        .bind(expected_last_captured_raw_input_sha256.as_deref())
        .fetch_optional(&mut *transaction)
        .await?;

        let Some(source_identity) = source_identity else {
            return Ok(CrawlerUrlWriteOutcome::NoopStale);
        };
        if source_identity
            .as_deref()
            .is_some_and(|identity| identity != source_listing_id)
        {
            return Err(sqlx::Error::Protocol(
                "redirect source identity conflicts with the established crawler identity"
                    .to_owned(),
            ));
        }

        let destination_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM listing_source_urls WHERE url = ANY($1::text[]))",
        )
        .bind(destination_spellings(&effective_url))
        .fetch_one(&mut *transaction)
        .await?;
        if destination_exists {
            return Err(sqlx::Error::Protocol(
                "redirect destination already known".to_owned(),
            ));
        }

        let moved = sqlx::query(
            "UPDATE listing_source_urls
             SET url = $3,
                 last_source_listing_id = $4,
                 last_extracted_source_listing_id = COALESCE($11, last_extracted_source_listing_id),
                 last_captured_title = COALESCE($10, last_captured_title),
                 removed_by_templates = NULL,
                 removed_by_redirect_target = NULL,
                 last_scraped = NOW(),
                 last_scraped_hash = $5,
                 last_scraped_schema_fingerprint = $6,
                 last_captured_raw_input_sha256 = $7,
                 crawler_disposition = $8,
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 last_error_kind = NULL,
                 last_error_message = NULL,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $9::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(original_url.to_string())
        .bind(effective_url.to_string())
        .bind(&source_listing_id)
        .bind(&hash)
        .bind(&schema_fingerprint)
        .bind(&raw_input_sha256)
        .bind(disposition.as_str())
        .bind(expected_last_captured_raw_input_sha256.as_deref())
        .bind(&title)
        .bind(&extracted_source_listing_id)
        .execute(&mut *transaction)
        .await?;
        if moved.rows_affected() != 1 {
            return Ok(CrawlerUrlWriteOutcome::NoopStale);
        }
        repoint_duplicates(
            &mut *transaction,
            &listing_source_id,
            &[original_url.to_string()],
            &[effective_url.to_string()],
        )
        .await?;
        transaction.commit().await?;
        Ok(CrawlerUrlWriteOutcome::Applied)
    }

    async fn forget_capture_before_removal(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped_hash = NULL,
                 last_scraped_schema_fingerprint = NULL,
                 last_captured_raw_input_sha256 = NULL,
                 last_captured_title = NULL,
                 last_extracted_source_listing_id = NULL,
                 removed_by_templates = NULL,
                 removed_by_redirect_target = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $3::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url.to_string())
        .bind(expected_last_captured_raw_input_sha256)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn mark_removed(
        &self,
        completion: &RemovalCompletion,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let RemovalCompletion {
            listing_source_id,
            url,
            raw_input_sha256,
            expected_last_captured_raw_input_sha256,
            removed_by_templates,
            removed_by_redirect_target,
            retired_as_duplicate,
        } = completion;
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let mut transaction = self.pool.begin().await?;
        // A scrape that matched a template the reviewer retires or narrows before this write
        // commits would otherwise record a removal the approval's re-arm never saw. The share
        // lock orders the write against the approval, which locks the stored templates before it
        // re-arms: either the approval re-arms this removal, or the write sees the new list and
        // leaves the URL due at once, as the re-arm would have.
        let templates_still_stored = removed_by_templates.is_empty() || {
            let stored = share_stored_removed_page_schemas(&mut transaction, listing_source_id)
                .await?
                .unwrap_or_default();
            removed_by_templates
                .iter()
                .all(|template| stored.contains(template))
        };
        let removed_by_templates = (!removed_by_templates.is_empty())
            .then(|| serde_json::to_value(removed_by_templates))
            .transpose()
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped = CASE WHEN $6::boolean THEN NOW() END,
                 last_scraped_hash = NULL,
                 last_scraped_schema_fingerprint = NULL,
                 last_captured_raw_input_sha256 = $3,
                 last_captured_title = NULL,
                 last_extracted_source_listing_id = NULL,
                 removed_by_templates = $5,
                 removed_by_redirect_target = $7,
                 crawler_disposition = CASE WHEN $8::text IS NULL THEN 'ACTIVE' ELSE $10 END,
                 duplicate_of_url = $8,
                 duplicate_evidence = $9,
                 duplicate_retired_at = CASE WHEN $8::text IS NULL THEN NULL ELSE NOW() END,
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 last_error_kind = NULL,
                 last_error_message = NULL,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $4::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url.to_string())
        .bind(raw_input_sha256.as_slice())
        .bind(expected_last_captured_raw_input_sha256.as_deref())
        .bind(removed_by_templates)
        .bind(templates_still_stored)
        .bind(removed_by_redirect_target.as_ref().map(Url::as_str))
        .bind(
            retired_as_duplicate
                .as_ref()
                .map(|retirement| retirement.duplicate_of.as_str()),
        )
        .bind(
            retired_as_duplicate
                .as_ref()
                .map(|retirement| retirement.evidence.as_str()),
        )
        .bind(CrawlerDisposition::Duplicate.as_str())
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn register_listing_row_urls(
        &self,
        listing_source_id: &ListingSourceId,
        pattern: &ProductUrlPattern,
        urls: &[Url],
    ) -> Result<
        (),
        crate::spider::classification::url_metadata_repository::UrlMetadataRepositoryError,
    > {
        use crate::spider::classification::url_metadata::UrlClass;
        use crate::spider::classification::url_metadata_repository::{
            DiscoveredUrl, UrlMetadataRepository, UrlMetadataRepositoryImpl,
        };
        let links: Vec<DiscoveredUrl> = urls
            .iter()
            .map(|url| DiscoveredUrl {
                url: url.clone(),
                url_class: UrlClass::ProductListing,
                canonical: None,
            })
            .collect();
        UrlMetadataRepositoryImpl::new(self.pool.clone())
            .upsert_links_batch(listing_source_id, &links, Some(pattern))
            .await
            .map(|_| ())
    }

    async fn touch_scraped(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        hash: &str,
        schema_fingerprint: &str,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let url_str = url.to_string();

        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped = NOW(),
                 last_scraped_hash = $3,
                 last_scraped_schema_fingerprint = $4,
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 last_error_kind = NULL,
                 last_error_message = NULL,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $5::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url_str)
        .bind(hash)
        .bind(schema_fingerprint)
        .bind(expected_last_captured_raw_input_sha256)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn retire_as_duplicate(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        retirement: &DuplicateRetirement,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let url_str = url.to_string();
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET crawler_disposition = $3,
                 duplicate_of_url = $5,
                 duplicate_evidence = $6,
                 duplicate_retired_at = NOW(),
                 next_retry_at = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $4::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url_str)
        .bind(CrawlerDisposition::Duplicate.as_str())
        .bind(expected_last_captured_raw_input_sha256)
        .bind(retirement.duplicate_of.as_str())
        .bind(retirement.evidence.as_str())
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn set_class(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        url_class: UrlClass,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let url_str = url.to_string();
        let url_class_str = url_class.to_string();

        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET url_class = $3,
                 next_retry_at = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $4::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url_str)
        .bind(url_class_str)
        .bind(expected_last_captured_raw_input_sha256)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn rule_no_product_page(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET url_class = 'other',
                 next_retry_at = NULL,
                 no_product_until = NOW() + make_interval(days => $3),
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NULL",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(url.to_string())
        .bind(NO_PRODUCT_VERDICT_DAYS)
        .execute(&self.pool)
        .await?;
        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn mark_fetch_failure(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        error_kind: &str,
        error_message: &str,
        status_code: Option<i32>,
        next_retry_at: OffsetDateTime,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        self.update_url_failure(
            UrlFailureUpdate {
                listing_source_id,
                url,
                error_kind,
                error_message,
                status_code,
                next_retry_at,
                expected_last_captured_raw_input_sha256,
                identity_conflict_carried_identity: None,
            },
            None,
        )
        .await
    }

    async fn mark_identity_conflict(
        &self,
        request: &IdentityConflictRequest,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        self.update_url_failure(
            UrlFailureUpdate {
                identity_conflict_carried_identity: request.carried_identity.as_deref(),
                ..UrlFailureUpdate::of(&request.url_failure)
            },
            None,
        )
        .await
    }

    async fn mark_waiting_on_schema_review(
        &self,
        request: SchemaReviewWaitRequest,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let SchemaReviewWaitRequest { url_failure, wait } = request;
        self.update_url_failure(UrlFailureUpdate::of(&url_failure), Some(wait))
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_domain_move_evidence(
        &self,
        listing_source_id: &ListingSourceId,
        detected: &crate::domain_move::DetectedDomainMove,
        url: &Url,
    ) -> Result<bool, sqlx::Error> {
        let promoted = crate::domain_move::repository::record_evidence(
            &self.pool,
            listing_source_id,
            detected,
            url,
        )
        .await?;
        if promoted {
            detected.warn_candidate(listing_source_id);
        }
        Ok(promoted)
    }

    async fn clear_undecided_domain_move(
        &self,
        listing_source_id: &ListingSourceId,
        crawl_host: &str,
    ) -> Result<bool, sqlx::Error> {
        crate::domain_move::repository::clear_undecided(&self.pool, listing_source_id, crawl_host)
            .await
    }

    async fn mark_fetch_failure_and_open_scrape_circuit(
        &self,
        request: ScrapeCircuitOpenRequest,
    ) -> Result<ScrapeCircuitOpenOutcome, sqlx::Error> {
        let url_failure = request.url_failure;
        let url_failure_outcome = self
            .mark_fetch_failure(
                &url_failure.listing_source_id,
                &url_failure.url,
                &url_failure.error_kind,
                &url_failure.error_message,
                url_failure.status_code,
                url_failure.next_retry_at,
                url_failure
                    .expected_last_captured_raw_input_sha256
                    .as_deref(),
            )
            .await?;

        let next_streak =
            next_scrape_failure_streak(&request.expected_scrape_health, request.scrape_error_kind);
        let circuit_result = sqlx::query(
            "UPDATE listing_sources
             SET scrape_failure_streak = $1,
                 last_scrape_error_kind = $2,
                 last_scrape_status_code = $3,
                 next_scrape_at = $4,
                 scrape_failing_since = CASE
                     WHEN scrape_failure_streak = 0
                          OR last_scrape_error_kind IS DISTINCT FROM $2 THEN NOW()
                     ELSE scrape_failing_since
                 END
             WHERE listing_source_id = $8
               AND scrape_failure_streak = $5
               AND next_scrape_at IS NOT DISTINCT FROM $6
               AND last_scrape_error_kind IS NOT DISTINCT FROM $7",
        )
        .bind(i32::try_from(next_streak).expect("scrape failure streak must fit persisted INT"))
        .bind(request.scrape_error_kind.as_str())
        .bind(request.scrape_status_code)
        .bind(request.next_scrape_at)
        .bind(request.expected_scrape_health.scrape_failure_streak)
        .bind(request.expected_scrape_health.next_scrape_at)
        .bind(
            request
                .expected_scrape_health
                .last_scrape_error_kind
                .as_deref(),
        )
        .bind(url_failure.listing_source_id.as_uuid())
        .execute(&self.pool)
        .await?;

        let scrape_circuit = if circuit_result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        };

        if scrape_circuit == CrawlerUrlWriteOutcome::NoopStale {
            tracing::debug!(
                listing_source_id = %url_failure.listing_source_id,
                "Skipped stale scrape circuit opening"
            );
        } else if let Some(detected) = &request.detected_domain_move {
            // The circuit opening stands; a candidate that could not be recorded is detected again
            // by the next redirecting pages.
            match crate::domain_move::repository::record_candidate(
                &self.pool,
                &url_failure.listing_source_id,
                detected,
            )
            .await
            {
                Ok(true) => detected.warn_candidate(&url_failure.listing_source_id),
                Ok(false) => {}
                Err(error) => tracing::warn!(
                    event = "crawler.domain_move_candidate_write_failed",
                    listing_source_id = %url_failure.listing_source_id,
                    error = %error,
                    "Failed to record a candidate domain move after opening the scrape circuit"
                ),
            }
        }
        Ok(ScrapeCircuitOpenOutcome {
            url_failure: url_failure_outcome,
            scrape_circuit,
            persisted_failure_streak: (scrape_circuit == CrawlerUrlWriteOutcome::Applied)
                .then_some(next_streak),
        })
    }

    async fn close_scrape_circuit(
        &self,
        listing_source_id: &ListingSourceId,
        expected_scrape_health: &ScrapeHealthSnapshot,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        if expected_scrape_health.scrape_failure_streak <= 0 {
            return Ok(CrawlerUrlWriteOutcome::Applied);
        }

        let result = sqlx::query(
            "UPDATE listing_sources
             SET scrape_failure_streak = 0,
                 last_scrape_error_kind = NULL,
                 last_scrape_status_code = NULL,
                 next_scrape_at = NULL,
                 scrape_failing_since = NULL
             WHERE listing_source_id = $4
               AND scrape_failure_streak = $1
               AND next_scrape_at IS NOT DISTINCT FROM $2
               AND last_scrape_error_kind IS NOT DISTINCT FROM $3",
        )
        .bind(expected_scrape_health.scrape_failure_streak)
        .bind(expected_scrape_health.next_scrape_at)
        .bind(expected_scrape_health.last_scrape_error_kind.as_deref())
        .bind(listing_source_id.as_uuid())
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn mark_scraper_failure(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        error_kind: &str,
        error_message: &str,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let listing_source_id_uuid: uuid::Uuid = (*listing_source_id).into();
        let url_str = url.to_string();

        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_error_kind = $3,
                 last_error_message = $4,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $5::bytea",
        )
        .bind(listing_source_id_uuid)
        .bind(url_str)
        .bind(error_kind)
        .bind(error_message)
        .bind(expected_last_captured_raw_input_sha256)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn mark_scraped_without_capture(
        &self,
        listing_source_id: &ListingSourceId,
        url: &Url,
        outcome_kind: &str,
        outcome_message: &str,
        expected_last_captured_raw_input_sha256: Option<&[u8]>,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped = NOW(),
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 last_error_kind = $3,
                 last_error_message = $4,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 unsettled_redirect_target = NULL,
                 unsettled_redirect_streak = 0,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $5::bytea",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(url.as_str())
        .bind(outcome_kind)
        .bind(outcome_message)
        .bind(expected_last_captured_raw_input_sha256)
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn count_urls_at_redirect_target(
        &self,
        listing_source_id: &ListingSourceId,
        target: &Url,
        excluded_url: &Url,
        limit: u64,
    ) -> Result<u64, sqlx::Error> {
        let limit = i64::try_from(limit).map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM (
                 SELECT 1
                 FROM listing_source_urls
                 WHERE listing_source_id = $1
                   AND url <> $3
                   AND url_class = 'product'
                   AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
                   AND ((unsettled_redirect_target = $2
                         AND last_error_kind IN ('RedirectTargetUnverified', 'MassRemovalHeld'))
                        OR removed_by_redirect_target = $2)
                 LIMIT $4
             ) urls_at_target",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(target.as_str())
        .bind(excluded_url.as_str())
        .bind(limit)
        .fetch_one(&self.pool)
        .await?;
        u64::try_from(count).map_err(|error| sqlx::Error::Decode(Box::new(error)))
    }

    async fn mark_unsettled_redirect(
        &self,
        request: UnsettledRedirectRequest,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let streak = i32::try_from(request.redirect.streak)
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped = NOW(),
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = 0,
                 page_directive_refused_since = NULL,
                 last_error_kind = $3,
                 last_error_message = $4,
                 last_status_code = NULL,
                 next_retry_at = $5,
                 unsettled_redirect_target = $6,
                 unsettled_redirect_streak = $7,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $8::bytea",
        )
        .bind(uuid::Uuid::from(request.listing_source_id))
        .bind(request.url.as_str())
        .bind(&request.outcome_kind)
        .bind(&request.outcome_message)
        .bind(request.next_retry_at)
        .bind(request.redirect.destination.as_str())
        .bind(streak)
        .bind(request.expected_last_captured_raw_input_sha256.as_deref())
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn mark_page_directive_withdrawal_held(
        &self,
        request: HeldPageDirectiveWithdrawal,
    ) -> Result<CrawlerUrlWriteOutcome, sqlx::Error> {
        let refusals = i32::try_from(request.refusals.refusals)
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?;
        let result = sqlx::query(
            "UPDATE listing_source_urls
             SET last_scraped = NOW(),
                 failure_count = 0,
                 page_error_streak = 0,
                 page_directive_refusal_streak = $5,
                 page_directive_refused_since = $6,
                 last_error_kind = $3,
                 last_error_message = $4,
                 last_status_code = NULL,
                 next_retry_at = NULL,
                 unsettled_redirect_target = NULL,
                 unsettled_redirect_streak = 0,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND url = $2
               AND url_class = 'product'
               AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')
               AND last_captured_raw_input_sha256 IS NOT DISTINCT FROM $7::bytea",
        )
        .bind(uuid::Uuid::from(request.listing_source_id))
        .bind(request.url.as_str())
        .bind(&request.outcome_kind)
        .bind(&request.outcome_message)
        .bind(refusals)
        .bind(request.refusals.since)
        .bind(request.expected_last_captured_raw_input_sha256.as_deref())
        .execute(&self.pool)
        .await?;

        Ok(if result.rows_affected() == 1 {
            CrawlerUrlWriteOutcome::Applied
        } else {
            CrawlerUrlWriteOutcome::NoopStale
        })
    }

    async fn increment_listing_source_llm_calls(
        &self,
        listing_source_id: &ListingSourceId,
        delta: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE listing_sources
             SET llm_calls_count = llm_calls_count + $2,
                 updated = NOW()
             WHERE listing_source_id = $1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(delta)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    async fn try_increment_listing_source_llm_calls_with_limit(
        &self,
        listing_source_id: &ListingSourceId,
        delta: i64,
        max_calls: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE listing_sources
             SET llm_calls_count = llm_calls_count + $2,
                 updated = NOW()
             WHERE listing_source_id = $1
               AND llm_calls_count + $2 <= $3",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(delta)
        .bind(max_calls)
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected() > 0)
    }

    async fn is_listing_source_llm_budget_exhausted(
        &self,
        listing_source_id: &ListingSourceId,
        max_calls: i64,
    ) -> Result<bool, sqlx::Error> {
        let exhausted = sqlx::query_scalar::<_, bool>(
            "SELECT llm_calls_count >= $2
             FROM listing_sources
             WHERE listing_source_id = $1",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(max_calls)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(false);

        Ok(exhausted)
    }

    async fn record_mass_removal_hold(
        &self,
        listing_source_id: &ListingSourceId,
        batch: HeldBatch,
    ) -> Result<MassRemovalHold, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT NOW() AS now, mass_removal_held_since, mass_removal_last_held, \
                    mass_removal_live_pages, mass_removal_self_confirmation_vetoed, \
                    CASE WHEN mass_removal_confirmed_until > NOW() \
                              AND (mass_removal_confirmed_by <> 'SYSTEM' OR $2) \
                         THEN mass_removal_confirmed_until END AS confirmed_until \
             FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(batch.shop_answered)
        .fetch_one(&mut *transaction)
        .await?;
        if let Some(confirmed_until) = row.try_get("confirmed_until")? {
            return Ok(MassRemovalHold::Confirmed { confirmed_until });
        }
        if row.try_get("mass_removal_self_confirmation_vetoed")? {
            return Ok(MassRemovalHold::Vetoed);
        }
        let previous = stored_mass_removal_episode(&row)?;
        let episode = MassRemovalEpisode::after_hold(previous, batch, row.try_get("now")?);
        let Some(episode) = episode.filter(MassRemovalEpisode::confirms_itself) else {
            sqlx::query(
                "UPDATE listing_sources \
                 SET mass_removal_held_since = $2, mass_removal_last_held = $3, \
                     mass_removal_live_pages = $4 \
                 WHERE listing_source_id = $1",
            )
            .bind(uuid::Uuid::from(*listing_source_id))
            .bind(episode.map(|episode| episode.held_since))
            .bind(episode.map(|episode| episode.last_held))
            .bind(episode.map(|episode| i64::try_from(episode.live_pages).unwrap_or(i64::MAX)))
            .execute(&mut *transaction)
            .await?;
            transaction.commit().await?;
            return Ok(MassRemovalHold::Held(episode));
        };
        let confirmed_until = sqlx::query_scalar::<_, OffsetDateTime>(
            "UPDATE listing_sources \
             SET mass_removal_confirmed_until = NOW() + make_interval(hours => $2), \
                 mass_removal_confirmed_by = 'SYSTEM', \
                 mass_removal_held_since = NULL, mass_removal_last_held = NULL, \
                 mass_removal_live_pages = NULL, \
                 updated = NOW() \
             WHERE listing_source_id = $1 \
             RETURNING mass_removal_confirmed_until",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(i32::try_from(MASS_REMOVAL_SELF_CONFIRMATION_HOURS).unwrap_or(i32::MAX))
        .fetch_one(&mut *transaction)
        .await?;
        let rearmed_held_urls = rearm_held_removals(&mut *transaction, listing_source_id).await?;
        transaction.commit().await?;
        Ok(MassRemovalHold::SelfConfirmed {
            episode,
            confirmed_until,
            rearmed_held_urls,
        })
    }

    async fn mass_removal_confirmed_until(
        &self,
        listing_source_id: &ListingSourceId,
        batch: HeldBatch,
    ) -> Result<Option<OffsetDateTime>, sqlx::Error> {
        sqlx::query_scalar::<_, OffsetDateTime>(
            "SELECT mass_removal_confirmed_until
             FROM listing_sources
             WHERE listing_source_id = $1
               AND mass_removal_confirmed_until > NOW()
               AND (mass_removal_confirmed_by <> 'SYSTEM' OR $2)",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .bind(batch.shop_answered)
        .fetch_optional(&self.pool)
        .await
    }

    async fn get_listing_source_llm_usage(
        &self,
        listing_source_ids: Vec<ListingSourceId>,
    ) -> Result<Vec<ListingSourceLlmUsage>, sqlx::Error> {
        if listing_source_ids.is_empty() {
            return Ok(Vec::new());
        }

        let ids: Vec<uuid::Uuid> = listing_source_ids
            .into_iter()
            .map(uuid::Uuid::from)
            .collect();
        let rows: Vec<(uuid::Uuid, Option<String>, i64)> = sqlx::query_as(
            "SELECT listing_source_id, listing_source_name, llm_calls_count
             FROM listing_sources
             WHERE listing_source_id = ANY($1::uuid[])",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|(id, name, llm_calls_count)| {
                let listing_source_id = ListingSourceId::try_from(id).map_err(|source| {
                    sqlx::Error::Decode(Box::new(PersistedListingSourceIdError {
                        value: id,
                        source,
                    }))
                })?;
                Ok(ListingSourceLlmUsage {
                    listing_source_id,
                    listing_source_name: name.unwrap_or_else(|| listing_source_id.to_string()),
                    llm_calls_count,
                })
            })
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("invalid persisted ListingSourceId UUID `{value}`")]
struct PersistedListingSourceIdError {
    value: uuid::Uuid,
    #[source]
    source: domain_primitives::object_id::ObjectIdError,
}

#[cfg(test)]
mod candidate_query_tests {
    use super::{
        DomainFailureKind, SCRAPER_CANDIDATE_QUERY, SchemaReviewWait, ScrapeHealthSnapshot,
        is_page_error_kind, next_scrape_failure_streak, page_error_streak_from_row,
        schema_review_wait_from_row,
    };
    use crate::CrawlerReviewId;

    #[test]
    fn should_select_active_and_sold_urls_for_scraping() {
        assert!(
            SCRAPER_CANDIDATE_QUERY.contains("crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD')")
        );
    }

    #[test]
    fn should_shuffle_the_sources_before_looking_up_their_due_urls() {
        let selection = &SCRAPER_CANDIDATE_QUERY[SCRAPER_CANDIDATE_QUERY
            .find("selected_sources AS (")
            .expect("the query selects its sources in a CTE")..];
        let lookup = selection
            .find(") due")
            .expect("the selection looks up a due URL per source");

        assert!(
            selection[..lookup]
                .contains("FROM (SELECT * FROM scrapable_sources ORDER BY random()) s")
        );
        assert!(!selection[lookup..].contains("random()"));
    }

    #[test]
    fn should_select_by_listing_source_and_return_one_probe() {
        assert!(SCRAPER_CANDIDATE_QUERY.contains("s.listing_source_id = ANY($2)"));
        assert!(SCRAPER_CANDIDATE_QUERY.contains("s.scrape_failure_streak = 0"));
        assert!(
            SCRAPER_CANDIDATE_QUERY
                .contains("LIMIT CASE WHEN s.is_circuit_probe THEN 1 ELSE $4 END")
        );
    }

    /// Recorded evidence (a streak without a cooldown) keeps the whole batch.
    #[test]
    fn should_probe_only_a_source_whose_cooldown_expired() {
        assert!(SCRAPER_CANDIDATE_QUERY.contains(
            "(s.scrape_failure_streak > 0\n                AND s.next_scrape_at IS NOT NULL\n                AND s.next_scrape_at <= NOW()) AS is_circuit_probe"
        ));
    }

    #[test]
    fn should_increment_only_same_kind_scrape_failure_streaks() {
        let expected = ScrapeHealthSnapshot {
            scrape_failure_streak: 2,
            last_scrape_error_kind: Some("HTTP_429".to_owned()),
            next_scrape_at: None,
        };

        assert_eq!(
            next_scrape_failure_streak(&expected, DomainFailureKind::Http429),
            3
        );
        assert_eq!(
            next_scrape_failure_streak(&expected, DomainFailureKind::Timeout),
            1
        );

        let timeout = ScrapeHealthSnapshot {
            scrape_failure_streak: 1,
            last_scrape_error_kind: Some("TIMEOUT".to_owned()),
            next_scrape_at: None,
        };
        assert_eq!(
            next_scrape_failure_streak(&timeout, DomainFailureKind::Timeout),
            2
        );
    }

    #[test]
    fn should_decode_a_persisted_schema_review_wait() {
        let review_id = CrawlerReviewId::new();

        assert_eq!(schema_review_wait_from_row(None, 0).unwrap(), None);
        assert_eq!(
            schema_review_wait_from_row(Some(*review_id.as_uuid()), 3).unwrap(),
            Some(SchemaReviewWait {
                review_id,
                streak: 3
            })
        );
    }

    #[test]
    fn should_fail_closed_on_an_inconsistent_persisted_schema_review_wait() {
        let review_uuid = *CrawlerReviewId::new().as_uuid();

        for (waited_on, streak) in [
            (None, 2),
            (Some(review_uuid), 0),
            (Some(review_uuid), -1),
            (Some(uuid::Uuid::new_v4()), 1),
        ] {
            assert!(
                matches!(
                    schema_review_wait_from_row(waited_on, streak),
                    Err(sqlx::Error::Decode(_))
                ),
                "{waited_on:?} with streak {streak} must not decode"
            );
        }
    }

    #[test]
    fn should_start_scrape_failure_streak_at_one_after_recovery() {
        let expected = ScrapeHealthSnapshot {
            scrape_failure_streak: 0,
            last_scrape_error_kind: None,
            next_scrape_at: None,
        };

        assert_eq!(
            next_scrape_failure_streak(&expected, DomainFailureKind::Http429),
            1
        );
    }

    #[test]
    fn should_read_the_page_error_streak_as_the_run_when_the_latest_failure_was_a_page_error() {
        assert_eq!(page_error_streak_from_row(4, Some("HTTP_500")).unwrap(), 4);
        assert_eq!(page_error_streak_from_row(2, Some("HTTP_502")).unwrap(), 2);
        assert_eq!(page_error_streak_from_row(3, Some("HTTP_400")).unwrap(), 3);
    }

    #[test]
    fn should_read_no_page_error_run_when_the_latest_failure_was_another_kind() {
        for kind in [
            None,
            Some("HTTP_503"),
            Some("HTTP_429"),
            Some("HTTP_403"),
            Some("Timeout"),
            Some("BotChallenge"),
            Some("PendingSchemaReview"),
        ] {
            assert_eq!(page_error_streak_from_row(4, kind).unwrap(), 0, "{kind:?}");
        }
    }

    #[test]
    fn should_fail_closed_on_a_negative_persisted_page_error_streak() {
        assert!(matches!(
            page_error_streak_from_row(-1, Some("HTTP_500")),
            Err(sqlx::Error::Decode(_))
        ));
    }

    #[test]
    fn should_count_only_persisted_page_error_kinds_into_the_page_error_streak() {
        for kind in ["HTTP_500", "HTTP_502", "HTTP_400", "HTTP_422", "HTTP_505"] {
            assert!(is_page_error_kind(kind), "{kind}");
        }
        for kind in [
            "HTTP_404",
            "HTTP_410",
            "HTTP_503",
            "HTTP_429",
            "HTTP_403",
            "HTTP_",
            "HTTP_abc",
            "Timeout",
            "BotChallenge",
            "PendingSchemaReview",
        ] {
            assert!(!is_page_error_kind(kind), "{kind}");
        }
    }
}

/// The episode of holds `row` stores, from its `mass_removal_held_since`,
/// `mass_removal_last_held` and `mass_removal_live_pages`; a partial or negative one fails closed.
fn stored_mass_removal_episode(
    row: &sqlx::postgres::PgRow,
) -> Result<Option<MassRemovalEpisode>, sqlx::Error> {
    let held_since: Option<OffsetDateTime> = row.try_get("mass_removal_held_since")?;
    let last_held: Option<OffsetDateTime> = row.try_get("mass_removal_last_held")?;
    let live_pages: Option<i64> = row.try_get("mass_removal_live_pages")?;
    match (held_since, last_held, live_pages) {
        (None, None, None) => Ok(None),
        (Some(held_since), Some(last_held), Some(live_pages)) => Ok(Some(MassRemovalEpisode {
            held_since,
            last_held,
            live_pages: u64::try_from(live_pages).map_err(|error| sqlx::Error::ColumnDecode {
                index: "mass_removal_live_pages".to_owned(),
                source: Box::new(error),
            })?,
        })),
        _ => Err(sqlx::Error::ColumnDecode {
            index: "mass_removal_held_since".to_owned(),
            source: "a partial mass-removal episode".into(),
        }),
    }
}

/// What recording a held mass removal did, as [`ScraperCandidateService::record_mass_removal_hold`]
/// answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MassRemovalHold {
    /// The removal stays held; the source's episode of holds as it now stands, `None` when the
    /// batch [ended it](MassRemovalEpisode::after_hold).
    Held(Option<MassRemovalEpisode>),
    /// An operator revoked a confirmation of the source's mass removal: the removal stays held
    /// and the scraper records no episode until an operator confirms one.
    Vetoed,
    /// Another batch or an operator confirmed the source's mass removal until `confirmed_until`
    /// since the batch read the confirmation: the batch captures its removals.
    Confirmed { confirmed_until: OffsetDateTime },
    /// The episode lasted long enough: the scraper confirmed the mass removal until
    /// `confirmed_until`, so the batch captures its removals, and made the source's
    /// `rearmed_held_urls` held removals due at once, this batch's URLs held by earlier batches
    /// among them.
    SelfConfirmed {
        episode: MassRemovalEpisode,
        confirmed_until: OffsetDateTime,
        rearmed_held_urls: u64,
    },
}

/// Makes the ListingSource's URLs whose removal the mass-removal guard held due at once, so the
/// next batches scrape them again under a confirmation of the mass removal instead of waiting for
/// their scrape interval. Answers how many it made due.
pub(crate) async fn rearm_held_removals<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    listing_source_id: &ListingSourceId,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE listing_source_urls \
         SET last_scraped = NULL, updated = NOW() \
         WHERE listing_source_id = $1 \
           AND url_class = 'product' \
           AND crawler_disposition IN ('ACTIVE', 'DORMANT_SOLD') \
           AND last_error_kind = $2",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(MASS_REMOVAL_HELD_ERROR_KIND)
    .execute(executor)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).unwrap()
    }

    #[test]
    fn should_continue_the_streak_when_the_redirect_ends_at_the_same_target() {
        let error_page = url("https://shop.example/error.aspx?aspxerrorpath=/producto.aspx");
        let first = UnsettledRedirect::after(None, error_page.clone());
        let second = UnsettledRedirect::after(Some(&first), error_page.clone());

        assert_eq!(first.streak, 1);
        assert!(first.is_first());
        assert_eq!(second.streak, 2);
        assert!(!second.is_first());
        assert_eq!(second.destination, error_page);
    }

    #[test]
    fn should_restart_the_streak_when_the_redirect_target_changes() {
        let previous = UnsettledRedirect {
            destination: url("https://shop.example/error.aspx"),
            streak: 4,
        };

        let next = UnsettledRedirect::after(Some(&previous), url("https://shop.example/sold"));

        assert_eq!(next.streak, 1);
        assert_eq!(next.destination, url("https://shop.example/sold"));
    }

    #[test]
    fn should_decode_an_unsettled_redirect_only_from_a_consistent_row() {
        assert_eq!(unsettled_redirect_from_row(None, 0).unwrap(), None);
        assert_eq!(
            unsettled_redirect_from_row(Some("https://shop.example/error.aspx".to_owned()), 3)
                .unwrap(),
            Some(UnsettledRedirect {
                destination: url("https://shop.example/error.aspx"),
                streak: 3,
            })
        );
        for (target, streak) in [
            (None, 1),
            (Some("https://shop.example/error.aspx".to_owned()), 0),
            (Some("https://shop.example/error.aspx".to_owned()), -1),
            (Some("not a url".to_owned()), 1),
        ] {
            assert!(
                unsettled_redirect_from_row(target.clone(), streak).is_err(),
                "{target:?} with streak {streak}"
            );
        }
    }

    #[test]
    fn should_decode_a_removal_redirect_target_only_when_it_parses() {
        assert_eq!(removed_by_redirect_target_from_row(None).unwrap(), None);
        assert_eq!(
            removed_by_redirect_target_from_row(Some("https://shop.example/error.aspx".to_owned()))
                .unwrap(),
            Some(url("https://shop.example/error.aspx"))
        );
        assert!(removed_by_redirect_target_from_row(Some("not a url".to_owned())).is_err());
    }

    mod page_directive_refusal_run {
        use super::*;

        fn hours(hours: i64) -> time::Duration {
            time::Duration::hours(hours)
        }

        /// The runs a URL refused daily, at its 24-hour cooldown, records from `start` on.
        fn daily_refusals(start: OffsetDateTime, refusals: u32) -> PageDirectiveRefusalRun {
            (1..refusals).fold(PageDirectiveRefusalRun::after(None, start), |run, _| {
                PageDirectiveRefusalRun::after(Some(run), start)
            })
        }

        #[test]
        fn should_keep_the_listing_below_the_threshold() {
            let start = OffsetDateTime::now_utc();

            assert!(!daily_refusals(start, 3).withdraws_listing(start + hours(48)));
            assert!(!daily_refusals(start, 2).withdraws_listing(start + hours(96)));
            assert!(!daily_refusals(start, 4).withdraws_listing(start + hours(71)));
        }

        #[test]
        fn should_withdraw_the_listing_at_the_threshold() {
            let start = OffsetDateTime::now_utc();

            let run = daily_refusals(start, 4);

            assert_eq!(run.since, start);
            assert!(run.withdraws_listing(start + hours(72)));
            assert!(daily_refusals(start, 3).withdraws_listing(start + hours(72)));
        }

        /// A successful scrape ends the run: the next refusal starts a new one, which the stored
        /// run reads as none while the URL's last outcome is no refusal.
        #[test]
        fn should_start_over_after_a_successful_scrape() {
            let start = OffsetDateTime::now_utc();
            let after_success = start + hours(72);

            let run = PageDirectiveRefusalRun::after(None, after_success);

            assert_eq!(run.refusals, 1);
            assert_eq!(run.since, after_success);
            assert!(!run.withdraws_listing(after_success + hours(72)));
        }

        #[test]
        fn should_decode_a_stored_run_and_fail_closed_on_a_broken_one() {
            let since = OffsetDateTime::now_utc();

            assert_eq!(page_directive_refusal_run_from_row(0, None).unwrap(), None);
            assert_eq!(
                page_directive_refusal_run_from_row(2, Some(since)).unwrap(),
                Some(PageDirectiveRefusalRun { refusals: 2, since })
            );
            assert!(page_directive_refusal_run_from_row(0, Some(since)).is_err());
            assert!(page_directive_refusal_run_from_row(2, None).is_err());
            assert!(page_directive_refusal_run_from_row(-1, Some(since)).is_err());
        }
    }

    mod stored_listing_rows {
        use super::super::*;

        /// Without its rule the source's listing pages would be captured as products.
        #[test]
        fn should_refuse_a_candidate_whose_stored_listing_row_rule_is_invalid() {
            let pattern = |rows: serde_json::Value| {
                scraper_candidate_pattern(
                    Some("/shop/"),
                    None,
                    Some("PATH_AND_QUERY_FULL_MATCH"),
                    false,
                    Some(rows),
                    None,
                )
            };

            let undecodable = pattern(serde_json::json!({"row": "div["}))
                .expect_err("a rule without a key does not decode");
            assert!(
                std::error::Error::source(&undecodable).is_some(),
                "the refusal keeps why the rule did not decode"
            );
            assert!(
                pattern(
                    serde_json::json!({"row": "div[", "key": {"type": "ATTRIBUTE", "name": "id"}})
                )
                .is_err()
            );
            assert!(
                pattern(serde_json::json!({"row": "div.item", "key": {"type": "ATTRIBUTE", "name": "id"}}))
                    .is_ok_and(|pattern| pattern.is_some_and(|pattern| pattern.listing_rows().is_some()))
            );
        }

        /// Without its selector every page the source's pattern takes would be captured as a
        /// product.
        #[test]
        fn should_refuse_a_candidate_whose_stored_product_page_selector_is_invalid() {
            let pattern = |selector| {
                scraper_candidate_pattern(
                    Some("/[^/]+/"),
                    None,
                    Some("PATH_AND_QUERY_FULL_MATCH"),
                    false,
                    None,
                    Some(selector),
                )
            };

            assert!(pattern("body").is_err());
            assert!(pattern("body.single-post").is_ok_and(|pattern| {
                pattern.is_some_and(|pattern| pattern.product_page_selector().is_some())
            }));
        }
    }
}
