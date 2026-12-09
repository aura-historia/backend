//! Estimated number of eligible ListingSources in a country, the ceiling that public coverage
//! compares its monitored count with.
use crate::ListingSourceType;
use geo::CountryCode;

/// An estimated number of eligible ListingSources of one type in one country. Zero is valid:
/// it states that no eligible source is expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EstimatedEligible(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("estimated eligible sources must be an integer from 0 through {max}", max = EstimatedEligible::MAX)]
pub struct InvalidEstimatedEligible;

impl EstimatedEligible {
    /// Far above any country's market for one type; a larger value is an input error.
    pub const MAX: u32 = 1_000_000;

    pub fn new(value: u64) -> Result<Self, InvalidEstimatedEligible> {
        u32::try_from(value)
            .ok()
            .filter(|value| *value <= Self::MAX)
            .map(Self)
            .ok_or(InvalidEstimatedEligible)
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

/// One optional estimate per ListingSourceType; `None` means that type is not estimated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EstimatedEligibleByType {
    dealers: Option<EstimatedEligible>,
    auction_houses: Option<EstimatedEligible>,
    marketplaces: Option<EstimatedEligible>,
    auction_platforms: Option<EstimatedEligible>,
}

impl EstimatedEligibleByType {
    pub fn get(&self, listing_source_type: ListingSourceType) -> Option<EstimatedEligible> {
        *self.slot(listing_source_type)
    }

    pub fn with(
        mut self,
        listing_source_type: ListingSourceType,
        estimate: Option<EstimatedEligible>,
    ) -> Self {
        *self.slot_mut(listing_source_type) = estimate;
        self
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn slot(&self, listing_source_type: ListingSourceType) -> &Option<EstimatedEligible> {
        match listing_source_type {
            ListingSourceType::Dealer => &self.dealers,
            ListingSourceType::AuctionHouse => &self.auction_houses,
            ListingSourceType::Marketplace => &self.marketplaces,
            ListingSourceType::AuctionPlatform => &self.auction_platforms,
        }
    }

    fn slot_mut(
        &mut self,
        listing_source_type: ListingSourceType,
    ) -> &mut Option<EstimatedEligible> {
        match listing_source_type {
            ListingSourceType::Dealer => &mut self.dealers,
            ListingSourceType::AuctionHouse => &mut self.auction_houses,
            ListingSourceType::Marketplace => &mut self.marketplaces,
            ListingSourceType::AuctionPlatform => &mut self.auction_platforms,
        }
    }
}

/// The administrators' basis and sources for a country's estimates. Never public.
///
/// Trimmed, nonblank, at most 4,000 UTF-8 bytes, and free of control characters other than tab
/// and line breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageEstimateNote(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidCoverageEstimateNote {
    #[error("coverage estimate note must not be blank")]
    Blank,
    #[error("coverage estimate note must not exceed {max} UTF-8 bytes", max = CoverageEstimateNote::MAX_BYTES)]
    TooLong,
    #[error(
        "coverage estimate note must not contain control characters other than tab and line breaks"
    )]
    ControlCharacter,
}

impl CoverageEstimateNote {
    pub const MAX_BYTES: usize = 4_000;

    pub fn new(value: &str) -> Result<Self, InvalidCoverageEstimateNote> {
        let value = value.trim();
        if value.is_empty() {
            return Err(InvalidCoverageEstimateNote::Blank);
        }
        if value.len() > Self::MAX_BYTES {
            return Err(InvalidCoverageEstimateNote::TooLong);
        }
        if value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        {
            return Err(InvalidCoverageEstimateNote::ControlCharacter);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A country's estimates of eligible ListingSources per type, with the note that explains them.
/// At least one type is estimated: a country without any estimate has no estimate at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingSourceCoverageEstimate {
    country: CountryCode,
    estimates: EstimatedEligibleByType,
    note: CoverageEstimateNote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a coverage estimate needs at least one estimated ListingSource type")]
pub struct EmptyCoverageEstimate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the coverage estimate does not estimate this ListingSource type")]
pub struct TypeNotEstimated;

impl ListingSourceCoverageEstimate {
    pub fn new(
        country: CountryCode,
        estimates: EstimatedEligibleByType,
        note: CoverageEstimateNote,
    ) -> Result<Self, EmptyCoverageEstimate> {
        if estimates.is_empty() {
            return Err(EmptyCoverageEstimate);
        }
        Ok(Self {
            country,
            estimates,
            note,
        })
    }

    pub const fn country(&self) -> CountryCode {
        self.country
    }

    pub const fn estimates(&self) -> EstimatedEligibleByType {
        self.estimates
    }

    pub fn note(&self) -> &CoverageEstimateNote {
        &self.note
    }

    /// Drops one type's estimate and keeps the note; `None` when no estimated type remains.
    pub fn without(
        self,
        listing_source_type: ListingSourceType,
    ) -> Result<Option<Self>, TypeNotEstimated> {
        if self.estimates.get(listing_source_type).is_none() {
            return Err(TypeNotEstimated);
        }
        let estimates = self.estimates.with(listing_source_type, None);
        Ok(Self::new(self.country, estimates, self.note).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn estimate(value: u64) -> EstimatedEligible {
        EstimatedEligible::new(value).unwrap_or_else(|error| panic!("valid estimate: {error}"))
    }

    fn note() -> CoverageEstimateNote {
        CoverageEstimateNote::new("Trade association directory")
            .unwrap_or_else(|error| panic!("valid note: {error}"))
    }

    #[test]
    fn should_bound_estimates_from_zero_through_the_maximum() {
        assert_eq!(0, estimate(0).get());
        assert_eq!(
            EstimatedEligible::MAX,
            estimate(u64::from(EstimatedEligible::MAX)).get()
        );
        assert_eq!(
            Err(InvalidEstimatedEligible),
            EstimatedEligible::new(u64::from(EstimatedEligible::MAX) + 1)
        );
        assert_eq!(
            Err(InvalidEstimatedEligible),
            EstimatedEligible::new(u64::MAX)
        );
    }

    #[test]
    fn should_trim_notes_and_reject_blank_oversized_or_control_text() {
        assert_eq!(
            "Basis:\n\tdirectory",
            CoverageEstimateNote::new("  Basis:\n\tdirectory \n")
                .unwrap_or_else(|error| panic!("valid note: {error}"))
                .as_str()
        );
        assert_eq!(
            Err(InvalidCoverageEstimateNote::Blank),
            CoverageEstimateNote::new(" \n ")
        );
        assert_eq!(
            Err(InvalidCoverageEstimateNote::TooLong),
            CoverageEstimateNote::new(&"ä".repeat(CoverageEstimateNote::MAX_BYTES / 2 + 1))
        );
        assert!(CoverageEstimateNote::new(&"a".repeat(CoverageEstimateNote::MAX_BYTES)).is_ok());
        assert_eq!(
            Err(InvalidCoverageEstimateNote::ControlCharacter),
            CoverageEstimateNote::new("a\0b")
        );
    }

    #[test]
    fn should_require_at_least_one_estimated_type() {
        assert_eq!(
            Err(EmptyCoverageEstimate),
            ListingSourceCoverageEstimate::new(
                CountryCode::DEU,
                EstimatedEligibleByType::default(),
                note()
            )
        );
        let zero = EstimatedEligibleByType::default()
            .with(ListingSourceType::AuctionHouse, Some(estimate(0)));
        assert!(ListingSourceCoverageEstimate::new(CountryCode::DEU, zero, note()).is_ok());
    }

    #[test]
    fn should_remove_one_type_and_drop_the_estimate_with_its_last_type() {
        let estimates = EstimatedEligibleByType::default()
            .with(ListingSourceType::Dealer, Some(estimate(1_500)))
            .with(ListingSourceType::AuctionHouse, Some(estimate(40)));
        let estimate = ListingSourceCoverageEstimate::new(CountryCode::GBR, estimates, note())
            .unwrap_or_else(|error| panic!("valid estimate: {error}"));

        assert_eq!(
            Err(TypeNotEstimated),
            estimate.clone().without(ListingSourceType::Marketplace)
        );
        let remaining = estimate
            .without(ListingSourceType::Dealer)
            .unwrap_or_else(|error| panic!("estimated type: {error}"))
            .unwrap_or_else(|| panic!("auction houses remain estimated"));
        assert_eq!(None, remaining.estimates().get(ListingSourceType::Dealer));
        assert_eq!(
            Some(40),
            remaining
                .estimates()
                .get(ListingSourceType::AuctionHouse)
                .map(EstimatedEligible::get)
        );
        assert_eq!(&note(), remaining.note());
        assert_eq!(Ok(None), remaining.without(ListingSourceType::AuctionHouse));
    }
}
