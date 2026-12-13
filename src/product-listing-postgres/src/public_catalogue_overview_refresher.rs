use crate::readers::PublicCatalogueOverviewRow;
use application::error::box_error;
use platform_postgres::SqlxTransaction;
use product_listing_service::{
    ports::{
        PublicCatalogueOverviewRefreshError, PublicCatalogueOverviewRefresher,
        PublicCatalogueOverviewRefresherFactory,
    },
    use_cases::{
        commands::refresh_public_catalogue_overview::PublicCatalogueOverviewRefresh,
        queries::get_public_catalogue_overview::PublicCatalogueOverview,
    },
};
use std::time::Duration;

/// Scans every live listing once, so it is far above the pool's statement default; the hourly
/// `ops backend-cleanup` run that refreshes it allows for it.
pub const PUBLIC_CATALOGUE_OVERVIEW_REFRESH_STATEMENT_TIMEOUT: &str = "480s";

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxPublicCatalogueOverviewRefresherFactory;

struct SqlxPublicCatalogueOverviewRefresher<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

impl SqlxPublicCatalogueOverviewRefresherFactory {
    pub fn new() -> Self {
        Self
    }
}

impl PublicCatalogueOverviewRefresherFactory<SqlxTransaction>
    for SqlxPublicCatalogueOverviewRefresherFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl PublicCatalogueOverviewRefresher + 'tx {
        SqlxPublicCatalogueOverviewRefresher {
            connection: tx.connection(),
        }
    }
}

// A read-only statement, so PostgreSQL may scan the listings with parallel workers; a statement
// that also writes never runs in parallel. It fixes the snapshot and `as_of`. Grouping first
// keeps the distinct counts over a few source/language/country combinations instead of sorting
// every live listing per metric; language sets are combined only after that aggregation.
// A ListingSource has exactly one type, so the per-type source counts partition
// `sources_indexed`. A withdrawn source is hidden publicly, so none of its listings count, even
// before its listing job has withdrawn them.
// The window is a fixed 168 hours so the session time zone cannot change its length.
// `countries` counts where the sources of the counted listings are located: the effective
// advertised-inventory country, otherwise the associated-business country. It makes no
// claim about where an object is held.
const CALCULATE_SQL: &str = r#"
WITH live_groups AS (
    SELECT
        listing.listing_source_id,
        source.listing_source_type,
        listing.title_language,
        listing.description_language,
        COALESCE(
            geography.geography #>> '{inventory,country}',
            geography.geography #>> '{business,country}'
        ) AS source_country,
        COUNT(*) AS live_objects,
        COUNT(*) FILTER (
            WHERE listing.created > statement_timestamp() - interval '168 hours'
              AND listing.created <= statement_timestamp()
        ) AS new_objects
    FROM product_listings listing
    JOIN listing_sources source
      ON source.listing_source_id = listing.listing_source_id
    LEFT JOIN product_listing_geographies geography
      ON geography.product_listing_id = listing.product_listing_id
    WHERE listing.lifecycle = 'ACTIVE'
      AND source.lifecycle = 'ACTIVE'
    GROUP BY 1, 2, 3, 4, 5
),
languages AS (
    SELECT title_language AS language FROM live_groups WHERE title_language IS NOT NULL
    UNION
    SELECT description_language FROM live_groups WHERE description_language IS NOT NULL
)
SELECT
    statement_timestamp() AS as_of,
    COUNT(DISTINCT listing_source_id)::bigint AS sources_indexed,
    COUNT(DISTINCT listing_source_id) FILTER (
        WHERE listing_source_type = 'DEALER'
    )::bigint AS dealer_sources_indexed,
    COUNT(DISTINCT listing_source_id) FILTER (
        WHERE listing_source_type = 'AUCTION_HOUSE'
    )::bigint AS auction_house_sources_indexed,
    COUNT(DISTINCT listing_source_id) FILTER (
        WHERE listing_source_type = 'MARKETPLACE'
    )::bigint AS marketplace_sources_indexed,
    COUNT(DISTINCT listing_source_id) FILTER (
        WHERE listing_source_type = 'AUCTION_PLATFORM'
    )::bigint AS auction_platform_sources_indexed,
    COALESCE(SUM(live_objects), 0)::bigint AS live_objects,
    COUNT(DISTINCT source_country)::bigint AS countries,
    (SELECT COUNT(*) FROM languages)::bigint AS languages,
    COALESCE(SUM(new_objects), 0)::bigint AS new_objects_last_7_days
FROM live_groups
"#;

// Takes the row lock only after the calculation, and an older calculation never replaces a
// newer one from a concurrent refresh.
const STORE_SQL: &str = r#"
INSERT INTO public_catalogue_overview (
    as_of, sources_indexed, dealer_sources_indexed, auction_house_sources_indexed,
    marketplace_sources_indexed, auction_platform_sources_indexed, live_objects, countries,
    languages, new_objects_last_7_days
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
ON CONFLICT (singleton) DO UPDATE SET
    as_of = EXCLUDED.as_of,
    sources_indexed = EXCLUDED.sources_indexed,
    dealer_sources_indexed = EXCLUDED.dealer_sources_indexed,
    auction_house_sources_indexed = EXCLUDED.auction_house_sources_indexed,
    marketplace_sources_indexed = EXCLUDED.marketplace_sources_indexed,
    auction_platform_sources_indexed = EXCLUDED.auction_platform_sources_indexed,
    live_objects = EXCLUDED.live_objects,
    countries = EXCLUDED.countries,
    languages = EXCLUDED.languages,
    new_objects_last_7_days = EXCLUDED.new_objects_last_7_days
WHERE public_catalogue_overview.as_of < EXCLUDED.as_of
"#;

#[async_trait::async_trait]
impl PublicCatalogueOverviewRefresher for SqlxPublicCatalogueOverviewRefresher<'_> {
    async fn refresh_if_older_than(
        &mut self,
        max_age: Duration,
    ) -> Result<Option<PublicCatalogueOverviewRefresh>, PublicCatalogueOverviewRefreshError> {
        // Compare with the database clock that also wrote `as_of`.
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public_catalogue_overview WHERE as_of > clock_timestamp() - make_interval(secs => $1))",
        )
        .bind(max_age.as_secs_f64())
        .fetch_one(&mut *self.connection)
        .await
        .map_err(temporary)?;
        if current {
            return Ok(None);
        }

        sqlx::query("SELECT set_config('statement_timeout', $1, true)")
            .bind(PUBLIC_CATALOGUE_OVERVIEW_REFRESH_STATEMENT_TIMEOUT)
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let calculated = sqlx::query_as::<_, PublicCatalogueOverviewRow>(CALCULATE_SQL)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let overview = PublicCatalogueOverview::try_from(calculated).map_err(|source| {
            PublicCatalogueOverviewRefreshError::InvalidReadModel {
                source: box_error(source),
            }
        })?;
        let stored = self.store(calculated).await?;

        Ok(Some(PublicCatalogueOverviewRefresh { overview, stored }))
    }
}

impl SqlxPublicCatalogueOverviewRefresher<'_> {
    /// Whether the calculation replaced the stored one; `false` when a newer one is stored.
    async fn store(
        &mut self,
        calculated: PublicCatalogueOverviewRow,
    ) -> Result<bool, PublicCatalogueOverviewRefreshError> {
        let stored = sqlx::query(STORE_SQL)
            .bind(calculated.as_of)
            .bind(calculated.sources_indexed)
            .bind(calculated.dealer_sources_indexed)
            .bind(calculated.auction_house_sources_indexed)
            .bind(calculated.marketplace_sources_indexed)
            .bind(calculated.auction_platform_sources_indexed)
            .bind(calculated.live_objects)
            .bind(calculated.countries)
            .bind(calculated.languages)
            .bind(calculated.new_objects_last_7_days)
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?
            .rows_affected();
        Ok(stored == 1)
    }
}

fn temporary(source: sqlx::Error) -> PublicCatalogueOverviewRefreshError {
    PublicCatalogueOverviewRefreshError::TemporarilyUnavailable {
        source: box_error(source),
    }
}
