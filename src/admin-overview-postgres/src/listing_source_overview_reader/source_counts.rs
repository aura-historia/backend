//! Exact counts of the current ListingSources, read live: the table holds one row per source.

use crate::row_mapping::{
    AdminOverviewRowMappingError, count, country, listing_source_type, platform_technology,
};
use admin_overview_service::{
    ports::AdminOverviewReadError,
    use_cases::get_admin_listing_source_overview::{
        AdminListingSourceCountryCount, AdminListingSourceCounts,
        AdminListingSourcePlatformTechnologyCount,
    },
};
use application::error::box_error;
use geo::CountryCode;
use listing_source_core::PlatformTechnology;
use std::{cmp::Reverse, collections::BTreeMap};

// A source's country is the one listing geography derives from its location default
// (`docs/geography.md`), as the admin ListingSource search `country` filter matches it: an
// active selected location with business-association or advertised-inventory evidence, its
// submitted country, otherwise the country of the accepted geocoding candidate bound to the
// location's current revision. The expression mirrors `LOCATED_IN_COUNTRY` in
// `listing-source-postgres`. Each join follows a primary key, so a source has at most one.
const SOURCE_COUNTS_SQL: &str = r#"
SELECT
    source.listing_source_type,
    located.country,
    source.platform_technology,
    COUNT(*)::bigint AS sources
FROM listing_sources source
LEFT JOIN LATERAL (
    SELECT COALESCE(
        location.geography->>'country',
        resolution.evidence->'candidates'->COALESCE(
            CASE WHEN binding.selected_generation = resolution.generation THEN binding.selected_candidate END,
            (resolution.evidence->>'accepted_index')::integer
        )->'description'->>'country'
    ) AS country
    FROM listing_source_location_defaults location_default
    JOIN party_locations location
      ON location.party_location_id = location_default.party_location_id
     AND location.party_id = location_default.party_id
    LEFT JOIN geo_resolution_bindings binding
      ON binding.subject_kind = 'PARTY_LOCATION'
     AND binding.subject_id = location.party_location_id
     AND binding.guard = location.revision
     AND binding.input_revision = location.input_revision
    LEFT JOIN geo_resolutions resolution
      ON resolution.resolution_id = binding.resolution_id
     AND NOT resolution.erased
    WHERE location_default.listing_source_id = source.listing_source_id
      AND location.lifecycle = 'ACTIVE'
      AND (location_default.business_evidence IS NOT NULL OR location_default.inventory_evidence IS NOT NULL)
) located ON true
GROUP BY 1, 2, 3
"#;

#[derive(Debug, sqlx::FromRow)]
pub(super) struct SourceGroupRow {
    listing_source_type: String,
    country: Option<String>,
    platform_technology: Option<String>,
    sources: i64,
}

pub(super) async fn read_source_counts(
    connection: &mut sqlx::PgConnection,
) -> Result<AdminListingSourceCounts, AdminOverviewReadError> {
    let rows = sqlx::query_as::<_, SourceGroupRow>(SOURCE_COUNTS_SQL)
        .fetch_all(&mut *connection)
        .await
        .map_err(|source| AdminOverviewReadError::TemporarilyUnavailable {
            source: box_error(source),
        })?;
    source_counts(rows).map_err(|source| AdminOverviewReadError::InvalidReadModel {
        source: box_error(source),
    })
}

fn source_counts(
    rows: Vec<SourceGroupRow>,
) -> Result<AdminListingSourceCounts, AdminOverviewRowMappingError> {
    let mut counts = AdminListingSourceCounts::default();
    let mut by_country = BTreeMap::<&'static str, (CountryCode, u64)>::new();
    let mut by_platform_technology = BTreeMap::<String, (PlatformTechnology, u64)>::new();
    for row in rows {
        let sources = count("listing_source_group", row.sources)?;
        counts.total += sources;
        *counts
            .by_type
            .get_mut(listing_source_type(&row.listing_source_type)?) += sources;
        match row.country.as_deref() {
            Some(code) => {
                let country = country(code)?;
                by_country.entry(country.alpha2()).or_insert((country, 0)).1 += sources;
            }
            None => counts.without_country += sources,
        }
        match row.platform_technology {
            Some(code) => {
                let platform_technology = platform_technology(&code)?;
                by_platform_technology
                    .entry(code)
                    .or_insert((platform_technology, 0))
                    .1 += sources;
            }
            None => counts.without_platform_technology += sources,
        }
    }
    // Stable sorts keep the code order of the maps among equal counts.
    counts.by_country = by_country
        .into_values()
        .map(|(country, sources)| AdminListingSourceCountryCount { country, sources })
        .collect();
    counts
        .by_country
        .sort_by_key(|entry| Reverse(entry.sources));
    counts.by_platform_technology = by_platform_technology
        .into_values()
        .map(
            |(platform_technology, sources)| AdminListingSourcePlatformTechnologyCount {
                platform_technology,
                sources,
            },
        )
        .collect();
    counts
        .by_platform_technology
        .sort_by_key(|entry| Reverse(entry.sources));
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use admin_overview_service::ByListingSourceType;

    fn row(
        listing_source_type: &str,
        country: Option<&str>,
        platform_technology: Option<&str>,
        sources: i64,
    ) -> SourceGroupRow {
        SourceGroupRow {
            listing_source_type: listing_source_type.to_owned(),
            country: country.map(str::to_owned),
            platform_technology: platform_technology.map(str::to_owned),
            sources,
        }
    }

    #[test]
    fn should_fold_source_groups_into_counts_ordered_by_most_sources() {
        let counts = source_counts(vec![
            row("DEALER", Some("FR"), Some("SHOPIFY"), 1),
            row("DEALER", Some("DE"), None, 2),
            row("AUCTION_HOUSE", Some("FR"), Some("WOOCOMMERCE"), 2),
            row("DEALER", None, Some("SHOPIFY"), 4),
        ])
        .unwrap_or_else(|error| panic!("source counts failed: {error}"));

        assert_eq!(9, counts.total);
        assert_eq!(
            ByListingSourceType {
                dealer: 7,
                auction_house: 2,
                marketplace: 0,
                auction_platform: 0,
            },
            counts.by_type
        );
        assert_eq!(
            vec![
                AdminListingSourceCountryCount {
                    country: CountryCode::FRA,
                    sources: 3,
                },
                AdminListingSourceCountryCount {
                    country: CountryCode::DEU,
                    sources: 2,
                },
            ],
            counts.by_country
        );
        assert_eq!(4, counts.without_country);
        let platforms: Vec<(&str, u64)> = counts
            .by_platform_technology
            .iter()
            .map(|entry| (entry.platform_technology.as_ref(), entry.sources))
            .collect();
        assert_eq!(vec![("SHOPIFY", 5), ("WOOCOMMERCE", 2)], platforms);
        assert_eq!(2, counts.without_platform_technology);
    }

    #[test]
    fn should_reject_invalid_persisted_source_attributes() {
        for invalid in [
            row("SELLER", None, None, 1),
            row("DEALER", Some("XX"), None, 1),
            row("DEALER", None, Some("shopify"), 1),
            row("DEALER", None, None, -1),
        ] {
            assert!(source_counts(vec![invalid]).is_err());
        }
    }
}
