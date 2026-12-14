use super::public_listing_source::{
    PublicListingSourceMappingError, ingestion_method_of_source, map_location, source_location,
};
use crate::coverage_estimate::read_public_estimates;
use application::error::box_error;
use listing_source_service::{
    ports::{
        CoverageEstimatePersistenceError, PublicListingSourceCoverageReadError,
        PublicListingSourceCoverageReader, PublicListingSourceCoverageReaderFactory,
    },
    use_cases::queries::get_public_listing_source_coverage::{
        PublicListingSourceCoverage, PublicListingSourceCoverageGroup,
        PublicListingSourceCoverageLocation,
    },
};
use platform_postgres::SqlxTransaction;
use time::{OffsetDateTime, UtcOffset};

/// Bounds the count of every monitored source, which reads each source once with its location
/// default, within the public read budget's request timeout. The opt-in search performance
/// harness times it (about 75 ms at p95 for 100,000 sources on local PostgreSQL 16).
const STATEMENT_TIMEOUT: &str = "300ms";

/// Fixes the snapshot, so its time is the time the counts describe.
const AS_OF_SQL: &str = "SELECT statement_timestamp(), set_config('statement_timeout', $1, true)";

/// Monitored sources per type and derived location: the `ingested=true` scope of the public
/// search, located by the same derivation as its `country` and `subdivision` filters. Withdrawn
/// sources are hidden publicly and never counted.
const COVERAGE_SQL: &str = concat!(
    "SELECT s.listing_source_type, located.country, located.subdivision, count(*)::bigint AS sources FROM listing_sources s LEFT JOIN",
    source_location!(),
    " WHERE s.lifecycle = 'ACTIVE' AND EXISTS",
    ingestion_method_of_source!(),
    " GROUP BY 1, 2, 3"
);

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxPublicListingSourceCoverageReaderFactory;

impl SqlxPublicListingSourceCoverageReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl PublicListingSourceCoverageReaderFactory<SqlxTransaction>
    for SqlxPublicListingSourceCoverageReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl PublicListingSourceCoverageReader + 'tx {
        SqlxPublicListingSourceCoverageReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxPublicListingSourceCoverageReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
struct CoverageGroupRow {
    listing_source_type: String,
    country: Option<String>,
    subdivision: Option<String>,
    sources: i64,
}

#[derive(Debug, thiserror::Error)]
enum CoverageGroupRowMappingError {
    #[error("invalid public ListingSource coverage count persisted")]
    Sources,
    #[error("invalid public ListingSource type persisted")]
    ListingSourceType(#[source] listing_source_core::InvalidListingSourceType),
    #[error("invalid public ListingSource location persisted")]
    Location(#[source] PublicListingSourceMappingError),
}

#[async_trait::async_trait]
impl PublicListingSourceCoverageReader for SqlxPublicListingSourceCoverageReader<'_> {
    async fn read_coverage(
        &mut self,
    ) -> Result<PublicListingSourceCoverage, PublicListingSourceCoverageReadError> {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let (as_of, _): (OffsetDateTime, String) = sqlx::query_as(AS_OF_SQL)
            .bind(STATEMENT_TIMEOUT)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(temporary)?;
        let groups = sqlx::query_as::<_, CoverageGroupRow>(COVERAGE_SQL)
            .fetch_all(&mut *self.connection)
            .await
            .map_err(temporary)?
            .into_iter()
            .map(map_group)
            .collect::<Result<Vec<_>, _>>()
            .map_err(
                |source| PublicListingSourceCoverageReadError::InvalidReadModel {
                    source: box_error(source),
                },
            )?;
        let estimates = read_public_estimates(&mut *self.connection)
            .await
            .map_err(|error| match error {
                CoverageEstimatePersistenceError::TemporarilyUnavailable { source } => {
                    PublicListingSourceCoverageReadError::TemporarilyUnavailable { source }
                }
                CoverageEstimatePersistenceError::InvalidPersistedState { source } => {
                    PublicListingSourceCoverageReadError::InvalidReadModel { source }
                }
            })?;

        Ok(PublicListingSourceCoverage::tally(
            as_of.to_offset(UtcOffset::UTC),
            groups,
            estimates,
        ))
    }
}

fn map_group(
    row: CoverageGroupRow,
) -> Result<PublicListingSourceCoverageGroup, CoverageGroupRowMappingError> {
    let sources = u64::try_from(row.sources)
        .ok()
        .filter(|sources| *sources > 0)
        .ok_or(CoverageGroupRowMappingError::Sources)?;
    let listing_source_type = row
        .listing_source_type
        .parse()
        .map_err(CoverageGroupRowMappingError::ListingSourceType)?;
    let location = match map_location(row.country.as_deref(), row.subdivision.as_deref())
        .map_err(CoverageGroupRowMappingError::Location)?
    {
        // No `country` filter matches a source without a derived country, so neither does its
        // subdivision count in one.
        (None, _) => PublicListingSourceCoverageLocation::Unlocated,
        (Some(country), None) => PublicListingSourceCoverageLocation::Country(country),
        (Some(_), Some(subdivision)) => {
            PublicListingSourceCoverageLocation::Subdivision(subdivision)
        }
    };

    Ok(PublicListingSourceCoverageGroup {
        listing_source_type,
        location,
        sources,
    })
}

fn temporary(source: sqlx::Error) -> PublicListingSourceCoverageReadError {
    PublicListingSourceCoverageReadError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::CountryCode;
    use listing_source_core::ListingSourceType;

    fn row(
        listing_source_type: &str,
        country: Option<&str>,
        subdivision: Option<&str>,
        sources: i64,
    ) -> CoverageGroupRow {
        CoverageGroupRow {
            listing_source_type: listing_source_type.to_owned(),
            country: country.map(str::to_owned),
            subdivision: subdivision.map(str::to_owned),
            sources,
        }
    }

    fn location(row: CoverageGroupRow) -> PublicListingSourceCoverageLocation {
        map_group(row)
            .unwrap_or_else(|error| panic!("valid coverage group: {error}"))
            .location
    }

    #[test]
    fn should_locate_a_group_by_the_facts_the_search_filters_match() {
        assert_eq!(
            PublicListingSourceCoverageLocation::Unlocated,
            location(row("DEALER", None, None, 1))
        );
        assert_eq!(
            PublicListingSourceCoverageLocation::Country(CountryCode::DEU),
            location(row("DEALER", Some("DE"), None, 1))
        );
        assert!(matches!(
            location(row("DEALER", Some("DE"), Some("DE-BY"), 1)),
            PublicListingSourceCoverageLocation::Subdivision(subdivision)
                if subdivision.as_str() == "DE-BY"
        ));
        assert_eq!(
            PublicListingSourceCoverageLocation::Unlocated,
            location(row("DEALER", None, Some("DE-BY"), 1))
        );
        let group = map_group(row("AUCTION_PLATFORM", None, None, 7))
            .unwrap_or_else(|error| panic!("valid coverage group: {error}"));
        assert_eq!(
            (ListingSourceType::AuctionPlatform, 7),
            (group.listing_source_type, group.sources)
        );
    }

    #[test]
    fn should_reject_invalid_persisted_groups() {
        for (invalid, expected) in [
            (row("SELLER", None, None, 1), "type"),
            (row("DEALER", Some("XX"), None, 1), "location"),
            (row("DEALER", Some("AT"), Some("DE-BY"), 1), "location"),
            (row("DEALER", Some("DE"), Some("DE-XX"), 1), "location"),
            (row("DEALER", None, None, 0), "count"),
            (row("DEALER", None, None, -1), "count"),
        ] {
            let error = map_group(invalid).err();
            assert!(
                matches!(
                    (&error, expected),
                    (
                        Some(CoverageGroupRowMappingError::ListingSourceType(_)),
                        "type"
                    ) | (Some(CoverageGroupRowMappingError::Location(_)), "location")
                        | (Some(CoverageGroupRowMappingError::Sources), "count")
                ),
                "{expected}: {error:?}"
            );
        }
    }
}
