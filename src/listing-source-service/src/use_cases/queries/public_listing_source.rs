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
    /// Only a site the profile may pin ([`pins_site`]) located at premises precision, so a
    /// profile never puts a correspondence address or an approximate point on a map.
    pub position: Option<SpatialPosition>,
    /// Present whenever a returned value, after withholding the point, is provider-derived.
    pub attribution: Option<PublicLocationAttribution>,
}

/// Whether a source's profile may pin its site on a map: a business premises, and for a dealer
/// also any site with another role than correspondence, such as its imprint address. A dealer
/// sells from the address it publishes, and the dealer inventory policy already places its stock
/// there (`docs/geography.md`). A site without roles or used only for correspondence is never
/// pinned.
fn pins_site(source_type: ListingSourceType, roles: &BTreeSet<PartyLocationRole>) -> bool {
    roles.contains(&PartyLocationRole::BusinessPremises)
        || (source_type == ListingSourceType::Dealer
            && roles
                .iter()
                .any(|role| *role != PartyLocationRole::Correspondence))
}

impl PublicListingSourceLocation {
    /// The public location of the site a source of `source_type` selects.
    pub fn of_source(source_type: ListingSourceType, location: PublicPartyLocation) -> Self {
        let pinned = pins_site(source_type, &location.roles);
        let position = location
            .position
            .filter(|position| pinned && position.precision() == SpatialPrecision::Premises);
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

    fn located(
        source_type: ListingSourceType,
        roles: impl IntoIterator<Item = PartyLocationRole>,
        precision: SpatialPrecision,
    ) -> PublicListingSourceLocation {
        PublicListingSourceLocation::of_source(source_type, party_location(roles, precision))
    }

    #[test]
    fn should_keep_point_when_business_premises_is_located_at_premises_precision() {
        for source_type in [ListingSourceType::Dealer, ListingSourceType::AuctionHouse] {
            let location = located(
                source_type,
                [
                    PartyLocationRole::BusinessPremises,
                    PartyLocationRole::Warehouse,
                ],
                SpatialPrecision::Premises,
            );

            assert!(location.position.is_some(), "{source_type:?}");
            assert_eq!(Some(CountryCode::DEU), location.country);
            assert_eq!(
                Some("DE-BY"),
                location.subdivision.as_ref().map(|s| s.as_str())
            );
            assert!(location.attribution.is_some());
        }
    }

    #[test]
    fn should_keep_point_when_a_dealer_site_can_hold_stock() {
        for roles in [
            vec![PartyLocationRole::RegisteredAddress],
            vec![
                PartyLocationRole::RegisteredAddress,
                PartyLocationRole::Correspondence,
            ],
            vec![PartyLocationRole::Warehouse],
        ] {
            let location = located(
                ListingSourceType::Dealer,
                roles.clone(),
                SpatialPrecision::Premises,
            );

            assert!(location.position.is_some(), "{roles:?}");
        }
    }

    #[test]
    fn should_withhold_point_when_site_is_not_pinned_or_point_is_approximate() {
        for (source_type, roles, precision) in [
            (
                ListingSourceType::Dealer,
                vec![PartyLocationRole::Correspondence],
                SpatialPrecision::Premises,
            ),
            (
                ListingSourceType::Dealer,
                vec![],
                SpatialPrecision::Premises,
            ),
            (
                ListingSourceType::AuctionHouse,
                vec![
                    PartyLocationRole::Warehouse,
                    PartyLocationRole::RegisteredAddress,
                    PartyLocationRole::Correspondence,
                ],
                SpatialPrecision::Premises,
            ),
            (
                ListingSourceType::Marketplace,
                vec![PartyLocationRole::RegisteredAddress],
                SpatialPrecision::Premises,
            ),
            (
                ListingSourceType::Dealer,
                vec![PartyLocationRole::BusinessPremises],
                SpatialPrecision::Street,
            ),
            (
                ListingSourceType::Dealer,
                vec![PartyLocationRole::RegisteredAddress],
                SpatialPrecision::Locality,
            ),
        ] {
            let location = located(source_type, roles.clone(), precision);

            assert_eq!(
                None, location.position,
                "{source_type:?} {roles:?} {precision:?}"
            );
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
            PublicListingSourceLocation::of_source(ListingSourceType::AuctionHouse, warehouse)
                .attribution
        );
        assert!(
            PublicListingSourceLocation::of_source(ListingSourceType::AuctionHouse, pinned)
                .attribution
                .is_some()
        );
    }
}
