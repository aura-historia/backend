use geo::{CountryCode, SpatialPosition, SpatialPrecision, SubdivisionCode};
use listing_source_core::{
    ListingSourceId, ListingSourceName, ListingSourceSlugId, ListingSourceType, ViewLink,
};
use party_core::{party_location::PartyLocationRole, party_name::PartyName};
#[cfg(test)]
use party_service::discovery::DerivedLocationFields;
use party_service::discovery::{PublicLocationAttribution, PublicPartyLocation};
use std::collections::BTreeSet;
use url::Url;

/// Safe ListingSource card shared by public collection and slug reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicListingSourceSummary {
    pub listing_source_id: ListingSourceId,
    pub listing_source_slug_id: ListingSourceSlugId,
    pub name: ListingSourceName,
    pub listing_source_type: ListingSourceType,
    /// Country of the source's location default, absent without one or when it is unknown.
    pub country: Option<CountryCode>,
    /// Subdivision of the source's location default, absent without one or when it is unknown.
    pub subdivision: Option<SubdivisionCode>,
    pub operator: PublicListingSourceOperatorSummary,
    pub website: Option<PublicListingSourceWebsite>,
    pub image: Option<Url>,
}

/// The source's own website. `view_link` is the link to send visitors to: `url` with the source's
/// referral or tracking applied, the way a ProductListing's view link is derived from its URL.
/// The two travel together so a view link never exists without the URL it was derived from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicListingSourceWebsite {
    pub url: Url,
    pub view_link: ViewLink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicListingSourceOperatorSummary {
    pub name: PartyName,
    /// Whether the operator Party currently has an active Partnership.
    pub partner: bool,
}

/// A source's public profile: its card and, when its location default selects a site with
/// public geography, where the source is located.
#[derive(Debug, Clone, PartialEq)]
pub struct PublicListingSourceProfile {
    pub source: PublicListingSourceSummary,
    pub location: Option<PublicListingSourceLocation>,
}

/// Normalized geography of the site a source's location default selects. It carries no address
/// text, label or applicability evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct PublicListingSourceLocation {
    pub country: Option<CountryCode>,
    pub subdivision: Option<SubdivisionCode>,
    pub roles: BTreeSet<PartyLocationRole>,
    /// Only a business premises located at premises precision, so a profile never pins a
    /// private, warehouse or correspondence address, or an approximate point, on a map.
    pub position: Option<SpatialPosition>,
    /// Present whenever a returned value, after withholding the point, is provider-derived.
    pub attribution: Option<PublicLocationAttribution>,
}

impl From<PublicPartyLocation> for PublicListingSourceLocation {
    fn from(location: PublicPartyLocation) -> Self {
        let business_premises = location
            .roles
            .contains(&PartyLocationRole::BusinessPremises);
        let position = location.position.filter(|position| {
            business_premises && position.precision() == SpatialPrecision::Premises
        });
        let derived = location.derived;
        let returns_derived =
            derived.country || derived.subdivision || (derived.position && position.is_some());
        Self {
            country: location.country,
            subdivision: location.subdivision,
            position,
            roles: location.roles,
            attribution: location.attribution.filter(|_| returns_derived),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::GeoPoint;
    use party_core::{party_id::PartyId, party_location_id::PartyLocationId};

    fn party_location(
        roles: impl IntoIterator<Item = PartyLocationRole>,
        precision: SpatialPrecision,
    ) -> PublicPartyLocation {
        PublicPartyLocation {
            party_id: PartyId::new(),
            party_name: "Operator".to_owned(),
            party_partner: false,
            location_id: PartyLocationId::new(),
            roles: roles.into_iter().collect(),
            country: Some(CountryCode::DEU),
            subdivision: Some(SubdivisionCode::new("DE-BY").unwrap()),
            position: Some(
                SpatialPosition::new(GeoPoint::new(48.137, 11.575).unwrap(), precision, None)
                    .unwrap(),
            ),
            basis: "ACCEPTED_DERIVED",
            derived: DerivedLocationFields {
                country: true,
                subdivision: true,
                position: true,
            },
            attribution: Some(PublicLocationAttribution {
                provider: "Provider".to_owned(),
                attribution_url: "https://example.test/attribution".to_owned(),
            }),
            distance_km: None,
        }
    }

    #[test]
    fn should_keep_point_when_business_premises_is_located_at_premises_precision() {
        let location = PublicListingSourceLocation::from(party_location(
            [
                PartyLocationRole::BusinessPremises,
                PartyLocationRole::Warehouse,
            ],
            SpatialPrecision::Premises,
        ));

        assert!(location.position.is_some());
        assert_eq!(Some(CountryCode::DEU), location.country);
        assert_eq!(
            Some("DE-BY"),
            location.subdivision.as_ref().map(|s| s.as_str())
        );
        assert!(location.attribution.is_some());
    }

    #[test]
    fn should_withhold_point_when_site_is_not_business_premises_or_point_is_approximate() {
        for (roles, precision) in [
            (
                vec![
                    PartyLocationRole::Warehouse,
                    PartyLocationRole::RegisteredAddress,
                    PartyLocationRole::Correspondence,
                ],
                SpatialPrecision::Premises,
            ),
            (vec![], SpatialPrecision::Premises),
            (
                vec![PartyLocationRole::BusinessPremises],
                SpatialPrecision::Street,
            ),
            (
                vec![PartyLocationRole::BusinessPremises],
                SpatialPrecision::Locality,
            ),
        ] {
            let location = PublicListingSourceLocation::from(party_location(roles, precision));

            assert_eq!(None, location.position, "{precision:?}");
            assert_eq!(Some(CountryCode::DEU), location.country);
        }
    }

    #[test]
    fn should_drop_attribution_when_the_only_derived_value_was_the_withheld_point() {
        let mut warehouse =
            party_location([PartyLocationRole::Warehouse], SpatialPrecision::Premises);
        warehouse.derived = DerivedLocationFields {
            country: false,
            subdivision: false,
            position: true,
        };
        let mut pinned = warehouse.clone();
        pinned.roles = BTreeSet::from([PartyLocationRole::BusinessPremises]);

        assert_eq!(
            None,
            PublicListingSourceLocation::from(warehouse).attribution
        );
        assert!(
            PublicListingSourceLocation::from(pinned)
                .attribution
                .is_some()
        );
    }
}
