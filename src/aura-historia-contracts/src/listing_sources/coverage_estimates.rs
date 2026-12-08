//! Administrative coverage estimates: the estimated number of eligible providers per country
//! and type, with the note that explains them. Only the estimates themselves are public, through
//! [`super::coverage`].
use super::coverage::EstimatedEligibleByTypeData;
use geo::{CountryCode, InvalidCountryCode, country_from_code, reference::ReferenceRelease};
use listing_source_core::{
    CoverageEstimateNote, EmptyCoverageEstimate, EstimatedEligible, EstimatedEligibleByType,
    InvalidCoverageEstimateNote, InvalidEstimatedEligible, InvalidListingSourceType,
    ListingSourceCoverageEstimate, ListingSourceType,
};
use listing_source_service::use_cases::coverage_estimates::{
    ListingSourceCoverageEstimateDetails, ReplaceCoverageEstimateCommand,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// Replaces a country's estimates whole. A type that is omitted or `null` is not estimated; at
/// least one type must be estimated.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutListingSourceCoverageEstimateData {
    pub estimated_eligible: EstimatedEligibleByTypeInputData,
    /// Basis and sources of the estimates, for administrators only; trimmed, at most 4,000
    /// UTF-8 bytes.
    pub note: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EstimatedEligibleByTypeInputData {
    #[serde(default)]
    #[schemars(range(max = EstimatedEligible::MAX))]
    pub dealers: Option<u64>,
    #[serde(default)]
    #[schemars(range(max = EstimatedEligible::MAX))]
    pub auction_houses: Option<u64>,
    #[serde(default)]
    #[schemars(range(max = EstimatedEligible::MAX))]
    pub marketplaces: Option<u64>,
    #[serde(default)]
    #[schemars(range(max = EstimatedEligible::MAX))]
    pub auction_platforms: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
pub enum CoverageEstimateInputError {
    #[error("Country must be an uppercase ISO 3166-1 alpha-2 code.")]
    Country(#[source] InvalidCountryCode),
    #[error("Listing source type must be DEALER, AUCTION_HOUSE, MARKETPLACE or AUCTION_PLATFORM.")]
    ListingSourceType(#[source] InvalidListingSourceType),
    #[error("Each estimate must be an integer from 0 through 1000000.")]
    Estimate(#[source] InvalidEstimatedEligible),
    #[error("At least one listing source type must be estimated.")]
    Empty(#[source] EmptyCoverageEstimate),
    #[error(
        "Note must be nonblank text of at most 4000 UTF-8 bytes without control characters other than tab and line breaks."
    )]
    Note(#[source] InvalidCoverageEstimateNote),
}

/// Parses a `{country}` path segment strictly: uppercase ISO 3166-1 alpha-2 only.
pub fn parse_country(raw: &str) -> Result<CountryCode, CoverageEstimateInputError> {
    country_from_code(raw, ReferenceRelease::CURRENT).map_err(CoverageEstimateInputError::Country)
}

/// Parses a `{listingSourceType}` path segment such as `DEALER`.
pub fn parse_listing_source_type(
    raw: &str,
) -> Result<ListingSourceType, CoverageEstimateInputError> {
    raw.parse()
        .map_err(CoverageEstimateInputError::ListingSourceType)
}

impl PutListingSourceCoverageEstimateData {
    pub fn into_command(
        self,
        country: CountryCode,
    ) -> Result<ReplaceCoverageEstimateCommand, CoverageEstimateInputError> {
        let input = self.estimated_eligible;
        let mut estimates = EstimatedEligibleByType::default();
        for (listing_source_type, value) in [
            (ListingSourceType::Dealer, input.dealers),
            (ListingSourceType::AuctionHouse, input.auction_houses),
            (ListingSourceType::Marketplace, input.marketplaces),
            (ListingSourceType::AuctionPlatform, input.auction_platforms),
        ] {
            let estimate = value
                .map(EstimatedEligible::new)
                .transpose()
                .map_err(CoverageEstimateInputError::Estimate)?;
            estimates = estimates.with(listing_source_type, estimate);
        }
        let note =
            CoverageEstimateNote::new(&self.note).map_err(CoverageEstimateInputError::Note)?;
        let estimate = ListingSourceCoverageEstimate::new(country, estimates, note)
            .map_err(CoverageEstimateInputError::Empty)?;
        Ok(ReplaceCoverageEstimateCommand { estimate })
    }
}

/// A country's estimates with the administrators' note.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListingSourceCoverageEstimateData {
    /// Uppercase ISO 3166-1 alpha-2 country code.
    #[schemars(regex(pattern = r"^[A-Z]{2}$"))]
    country: &'static str,
    /// At least one type is present.
    estimated_eligible: EstimatedEligibleByTypeData,
    note: String,
    /// UTC time an estimated value of the country last changed; a note-only change keeps it.
    #[serde(with = "time::serde::rfc3339")]
    #[schemars(schema_with = "crate::wire::schema::datetime")]
    estimated_at: OffsetDateTime,
}

impl From<ListingSourceCoverageEstimateDetails> for ListingSourceCoverageEstimateData {
    fn from(value: ListingSourceCoverageEstimateDetails) -> Self {
        Self {
            country: value.country.alpha2(),
            estimated_eligible: value.estimates.into(),
            note: value.note.as_str().to_owned(),
            estimated_at: value.estimated_at,
        }
    }
}

/// Every country's estimates, ordered by country code.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListingSourceCoverageEstimateCollectionData {
    items: Vec<ListingSourceCoverageEstimateData>,
}

impl From<Vec<ListingSourceCoverageEstimateDetails>>
    for ListingSourceCoverageEstimateCollectionData
{
    fn from(value: Vec<ListingSourceCoverageEstimateDetails>) -> Self {
        Self {
            items: value.into_iter().map(Into::into).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn command(
        body: serde_json::Value,
    ) -> Result<ReplaceCoverageEstimateCommand, CoverageEstimateInputError> {
        serde_json::from_value::<PutListingSourceCoverageEstimateData>(body)
            .unwrap_or_else(|error| panic!("well-formed body: {error}"))
            .into_command(CountryCode::GBR)
    }

    #[test]
    fn should_estimate_the_given_types_and_leave_omitted_or_null_types_unestimated() {
        let command = command(json!({
            "estimatedEligible": {"dealers": 1500, "auctionHouses": 0, "marketplaces": null},
            "note": " BADA and LAPADA directories "
        }))
        .unwrap_or_else(|error| panic!("valid input: {error}"));

        let estimates = command.estimate.estimates();
        assert_eq!(
            [Some(1_500), Some(0), None, None],
            [
                ListingSourceType::Dealer,
                ListingSourceType::AuctionHouse,
                ListingSourceType::Marketplace,
                ListingSourceType::AuctionPlatform,
            ]
            .map(|listing_source_type| estimates.get(listing_source_type).map(|e| e.get()))
        );
        assert_eq!(CountryCode::GBR, command.estimate.country());
        assert_eq!(
            "BADA and LAPADA directories",
            command.estimate.note().as_str()
        );
    }

    #[test]
    fn should_reject_invalid_estimates_and_notes() {
        for (body, expected) in [
            (json!({"estimatedEligible": {}, "note": "n"}), "empty"),
            (
                json!({"estimatedEligible": {"dealers": null}, "note": "n"}),
                "empty",
            ),
            (
                json!({"estimatedEligible": {"dealers": 1_000_001}, "note": "n"}),
                "estimate",
            ),
            (
                json!({"estimatedEligible": {"dealers": 1}, "note": " "}),
                "note",
            ),
        ] {
            let error = command(body.clone()).err();
            assert!(
                matches!(
                    (&error, expected),
                    (Some(CoverageEstimateInputError::Empty(_)), "empty")
                        | (Some(CoverageEstimateInputError::Estimate(_)), "estimate")
                        | (Some(CoverageEstimateInputError::Note(_)), "note")
                ),
                "{body}: {error:?}"
            );
        }
        for malformed in [
            json!({"estimatedEligible": {"dealers": -1}, "note": "n"}),
            json!({"estimatedEligible": {"dealers": 1.5}, "note": "n"}),
            json!({"estimatedEligible": {"sellers": 1}, "note": "n"}),
            json!({"estimatedEligible": {"dealers": 1}}),
            json!({"estimatedEligible": {"dealers": 1}, "note": "n", "estimatedAt": "2026-12-08T12:00:00Z"}),
        ] {
            assert!(
                serde_json::from_value::<PutListingSourceCoverageEstimateData>(malformed.clone())
                    .is_err(),
                "{malformed}"
            );
        }
    }

    #[test]
    fn should_parse_path_segments_strictly() {
        assert_eq!(
            CountryCode::CHE,
            parse_country("CH").unwrap_or_else(|error| panic!("{error}"))
        );
        for invalid in ["ch", "CHE", "XX", ""] {
            assert!(parse_country(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            ListingSourceType::AuctionHouse,
            parse_listing_source_type("AUCTION_HOUSE").unwrap_or_else(|error| panic!("{error}"))
        );
        assert!(parse_listing_source_type("dealer").is_err());
    }
}
