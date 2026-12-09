//! Persistence of the administrators' coverage estimates, one row per country.
use application::error::box_error;
use geo::{CountryCode, InvalidCountryCode, country_from_code, reference::ReferenceRelease};
use listing_source_core::{
    CoverageEstimateNote, EstimatedEligible, EstimatedEligibleByType, InvalidCoverageEstimateNote,
    InvalidEstimatedEligible, ListingSourceCoverageEstimate, ListingSourceType,
};
use listing_source_service::{
    ports::{
        CoverageEstimatePersistenceError, ListingSourceCoverageEstimateReader,
        ListingSourceCoverageEstimateReaderFactory, ListingSourceCoverageEstimateRepository,
        ListingSourceCoverageEstimateRepositoryFactory,
    },
    use_cases::{
        coverage_estimates::ListingSourceCoverageEstimateDetails,
        queries::get_public_listing_source_coverage::PublicListingSourceCoverageEstimate,
    },
};
use platform_postgres::SqlxTransaction;
use time::{OffsetDateTime, UtcOffset};

macro_rules! columns {
    () => {
        "country_code, dealers, auction_houses, marketplaces, auction_platforms, note, estimated_at"
    };
}

const FIND_FOR_UPDATE_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    " FROM listing_source_coverage_estimates WHERE country_code = $1 FOR UPDATE"
);

/// Stamps the estimate with the time of this change only when an estimated value changes:
/// `estimated_at` is public, the note is not, so restating the same values or editing only the
/// note keeps it.
const REPLACE_SQL: &str = concat!(
    "INSERT INTO listing_source_coverage_estimates AS stored (",
    columns!(),
    ") VALUES ($1, $2, $3, $4, $5, $6, statement_timestamp()) ON CONFLICT (country_code) DO UPDATE SET dealers = EXCLUDED.dealers, auction_houses = EXCLUDED.auction_houses, marketplaces = EXCLUDED.marketplaces, auction_platforms = EXCLUDED.auction_platforms, note = EXCLUDED.note, estimated_at = CASE WHEN (stored.dealers, stored.auction_houses, stored.marketplaces, stored.auction_platforms) IS DISTINCT FROM (EXCLUDED.dealers, EXCLUDED.auction_houses, EXCLUDED.marketplaces, EXCLUDED.auction_platforms) THEN EXCLUDED.estimated_at ELSE stored.estimated_at END RETURNING ",
    columns!()
);

const LIST_SQL: &str = concat!(
    "SELECT ",
    columns!(),
    " FROM listing_source_coverage_estimates ORDER BY country_code"
);

const PUBLIC_ESTIMATES_SQL: &str = "SELECT country_code, dealers, auction_houses, marketplaces, auction_platforms, estimated_at FROM listing_source_coverage_estimates";

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxListingSourceCoverageEstimateFactory;

impl ListingSourceCoverageEstimateRepositoryFactory<SqlxTransaction>
    for SqlxListingSourceCoverageEstimateFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ListingSourceCoverageEstimateRepository + 'tx {
        SqlxCoverageEstimates {
            connection: tx.connection(),
        }
    }
}

impl ListingSourceCoverageEstimateReaderFactory<SqlxTransaction>
    for SqlxListingSourceCoverageEstimateFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ListingSourceCoverageEstimateReader + 'tx {
        SqlxCoverageEstimates {
            connection: tx.connection(),
        }
    }
}

struct SqlxCoverageEstimates<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
struct EstimatesRow {
    country_code: String,
    dealers: Option<i64>,
    auction_houses: Option<i64>,
    marketplaces: Option<i64>,
    auction_platforms: Option<i64>,
    estimated_at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
struct EstimateRow {
    #[sqlx(flatten)]
    estimates: EstimatesRow,
    note: String,
}

#[derive(Debug, thiserror::Error)]
enum EstimateRowMappingError {
    #[error("invalid coverage estimate country persisted")]
    Country(#[source] InvalidCountryCode),
    #[error("invalid coverage estimate persisted")]
    Estimate(#[source] InvalidEstimatedEligible),
    #[error("coverage estimate without an estimated type persisted")]
    Empty,
    #[error("invalid coverage estimate note persisted")]
    Note(#[source] InvalidCoverageEstimateNote),
    #[error("coverage estimate note persisted untrimmed")]
    NoteNotCanonical,
}

#[async_trait::async_trait]
impl ListingSourceCoverageEstimateRepository for SqlxCoverageEstimates<'_> {
    async fn find_for_update(
        &mut self,
        country: CountryCode,
    ) -> Result<Option<ListingSourceCoverageEstimate>, CoverageEstimatePersistenceError> {
        let row = sqlx::query_as::<_, EstimateRow>(FIND_FOR_UPDATE_SQL)
            .bind(country.alpha2())
            .fetch_optional(&mut *self.connection)
            .await
            .map_err(temporary)?;
        row.map(map_estimate).transpose().map_err(invalid)
    }

    async fn replace(
        &mut self,
        estimate: &ListingSourceCoverageEstimate,
    ) -> Result<ListingSourceCoverageEstimateDetails, CoverageEstimatePersistenceError> {
        let estimates = estimate.estimates();
        let column = |listing_source_type| {
            estimates
                .get(listing_source_type)
                .map(|value| i64::from(value.get()))
        };
        let row = sqlx::query_as::<_, EstimateRow>(REPLACE_SQL)
            .bind(estimate.country().alpha2())
            .bind(column(ListingSourceType::Dealer))
            .bind(column(ListingSourceType::AuctionHouse))
            .bind(column(ListingSourceType::Marketplace))
            .bind(column(ListingSourceType::AuctionPlatform))
            .bind(estimate.note().as_str())
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        map_details(row).map_err(invalid)
    }

    async fn remove(
        &mut self,
        country: CountryCode,
    ) -> Result<bool, CoverageEstimatePersistenceError> {
        let result =
            sqlx::query("DELETE FROM listing_source_coverage_estimates WHERE country_code = $1")
                .bind(country.alpha2())
                .execute(&mut *self.connection)
                .await
                .map_err(temporary)?;
        Ok(result.rows_affected() > 0)
    }
}

#[async_trait::async_trait]
impl ListingSourceCoverageEstimateReader for SqlxCoverageEstimates<'_> {
    async fn list_estimates(
        &mut self,
    ) -> Result<Vec<ListingSourceCoverageEstimateDetails>, CoverageEstimatePersistenceError> {
        sqlx::query_as::<_, EstimateRow>(LIST_SQL)
            .fetch_all(&mut *self.connection)
            .await
            .map_err(temporary)?
            .into_iter()
            .map(map_details)
            .collect::<Result<_, _>>()
            .map_err(invalid)
    }
}

/// Every country's public estimate, without its note, in the caller's snapshot.
pub(crate) async fn read_public_estimates(
    connection: &mut sqlx::PgConnection,
) -> Result<Vec<PublicListingSourceCoverageEstimate>, CoverageEstimatePersistenceError> {
    sqlx::query_as::<_, EstimatesRow>(PUBLIC_ESTIMATES_SQL)
        .fetch_all(connection)
        .await
        .map_err(temporary)?
        .into_iter()
        .map(map_public)
        .collect::<Result<_, _>>()
        .map_err(invalid)
}

fn map_public(
    row: EstimatesRow,
) -> Result<PublicListingSourceCoverageEstimate, EstimateRowMappingError> {
    let country = country_from_code(&row.country_code, ReferenceRelease::CURRENT)
        .map_err(EstimateRowMappingError::Country)?;
    let estimate = |value: Option<i64>| {
        value
            .map(|value| {
                u64::try_from(value)
                    .map_err(|_| InvalidEstimatedEligible)
                    .and_then(EstimatedEligible::new)
            })
            .transpose()
            .map_err(EstimateRowMappingError::Estimate)
    };
    let estimated_eligible = EstimatedEligibleByType::default()
        .with(ListingSourceType::Dealer, estimate(row.dealers)?)
        .with(
            ListingSourceType::AuctionHouse,
            estimate(row.auction_houses)?,
        )
        .with(ListingSourceType::Marketplace, estimate(row.marketplaces)?)
        .with(
            ListingSourceType::AuctionPlatform,
            estimate(row.auction_platforms)?,
        );
    if estimated_eligible.is_empty() {
        return Err(EstimateRowMappingError::Empty);
    }
    Ok(PublicListingSourceCoverageEstimate {
        country,
        estimated_eligible,
        estimated_at: row.estimated_at.to_offset(UtcOffset::UTC),
    })
}

fn map_details(
    row: EstimateRow,
) -> Result<ListingSourceCoverageEstimateDetails, EstimateRowMappingError> {
    let note = CoverageEstimateNote::new(&row.note).map_err(EstimateRowMappingError::Note)?;
    // Notes are stored trimmed; rehydration must not normalize a changed row silently.
    if note.as_str() != row.note {
        return Err(EstimateRowMappingError::NoteNotCanonical);
    }
    let public = map_public(row.estimates)?;
    Ok(ListingSourceCoverageEstimateDetails {
        country: public.country,
        estimates: public.estimated_eligible,
        note,
        estimated_at: public.estimated_at,
    })
}

fn map_estimate(
    row: EstimateRow,
) -> Result<ListingSourceCoverageEstimate, EstimateRowMappingError> {
    let details = map_details(row)?;
    ListingSourceCoverageEstimate::new(details.country, details.estimates, details.note)
        .map_err(|_| EstimateRowMappingError::Empty)
}

fn temporary(source: sqlx::Error) -> CoverageEstimatePersistenceError {
    CoverageEstimatePersistenceError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

fn invalid(source: EstimateRowMappingError) -> CoverageEstimatePersistenceError {
    CoverageEstimatePersistenceError::InvalidPersistedState {
        source: box_error(source),
    }
}
