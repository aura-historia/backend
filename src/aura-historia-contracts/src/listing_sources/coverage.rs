use listing_source_service::use_cases::queries::get_public_listing_source_coverage::{
    ListingSourceCountsByType, PublicListingSourceCountryCoverage, PublicListingSourceCoverage,
    PublicListingSourceSubdivisionCoverage,
};
use schemars::JsonSchema;
use serde::Serialize;
use time::OffsetDateTime;

/// Providers Aura Historia monitors, those with at least one ingestion method configured, by type
/// and by where they are located. The countries plus `withoutCountry` add up to `total`, and
/// within each country its subdivisions plus `withoutSubdivision` add up to its `sources`.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceCoverageData {
    /// UTC database time at which every count was taken.
    #[serde(with = "time::serde::rfc3339")]
    #[schemars(schema_with = "crate::wire::schema::datetime")]
    as_of: OffsetDateTime,
    /// Every monitored provider.
    total: ListingSourceCountsByTypeData,
    /// Monitored providers whose location default gives no country.
    without_country: ListingSourceCountsByTypeData,
    /// Countries with at least one monitored provider, ordered by country code.
    by_country: Vec<PublicListingSourceCountryCoverageData>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceCountryCoverageData {
    /// Uppercase ISO 3166-1 alpha-2 country code.
    #[schemars(regex(pattern = r"^[A-Z]{2}$"))]
    country: &'static str,
    /// Monitored providers located in the country.
    sources: ListingSourceCountsByTypeData,
    /// Monitored providers in the country whose location default gives no subdivision.
    without_subdivision: ListingSourceCountsByTypeData,
    /// Subdivisions with at least one monitored provider, ordered by subdivision code.
    by_subdivision: Vec<PublicListingSourceSubdivisionCoverageData>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceSubdivisionCoverageData {
    /// ISO 3166-2 subdivision code of the country.
    #[schemars(regex(pattern = r"^[A-Z]{2}-[A-Z0-9]{1,3}$"))]
    subdivision: &'static str,
    /// Monitored providers located in the subdivision.
    sources: ListingSourceCountsByTypeData,
}

/// Providers per type; every provider has exactly one type, and every type is present.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListingSourceCountsByTypeData {
    #[schemars(range(max = u64::MAX))]
    dealers: u64,
    #[schemars(range(max = u64::MAX))]
    auction_houses: u64,
    #[schemars(range(max = u64::MAX))]
    marketplaces: u64,
    #[schemars(range(max = u64::MAX))]
    auction_platforms: u64,
}

impl From<&PublicListingSourceCoverage> for PublicListingSourceCoverageData {
    fn from(value: &PublicListingSourceCoverage) -> Self {
        Self {
            as_of: value.as_of(),
            total: value.total().into(),
            without_country: value.without_country().into(),
            by_country: value.by_country().iter().map(Into::into).collect(),
        }
    }
}

impl From<&PublicListingSourceCountryCoverage> for PublicListingSourceCountryCoverageData {
    fn from(value: &PublicListingSourceCountryCoverage) -> Self {
        Self {
            country: value.country().alpha2(),
            sources: value.sources().into(),
            without_subdivision: value.without_subdivision().into(),
            by_subdivision: value.by_subdivision().iter().map(Into::into).collect(),
        }
    }
}

impl From<&PublicListingSourceSubdivisionCoverage> for PublicListingSourceSubdivisionCoverageData {
    fn from(value: &PublicListingSourceSubdivisionCoverage) -> Self {
        Self {
            subdivision: value.subdivision().as_str(),
            sources: value.sources().into(),
        }
    }
}

impl From<ListingSourceCountsByType> for ListingSourceCountsByTypeData {
    fn from(value: ListingSourceCountsByType) -> Self {
        Self {
            dealers: value.dealers,
            auction_houses: value.auction_houses,
            marketplaces: value.marketplaces,
            auction_platforms: value.auction_platforms,
        }
    }
}
