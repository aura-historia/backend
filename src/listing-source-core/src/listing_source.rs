use std::collections::HashSet;

use domain_primitives::change_outcome::ChangeOutcome;
use party_core::party_id::PartyId;
use url::Url;

use crate::{
    InvalidListingSourceSlug, InvalidListingSourceType, ListingIngestionMethod, ListingSourceId,
    ListingSourceLifecycle, ListingSourceName, ListingSourceNameError, ListingSourceSlugId,
    ListingSourceType, ListingSourceWithdrawal, PlatformTechnology, PlatformTechnologyError,
    ReferralConfiguration, ReferralUrlError, ViewLink, view_link,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListingSourcePresentation {
    pub url: Option<Url>,
    pub image: Option<Url>,
}

impl ListingSourcePresentation {
    /// The host of the source's site, compared without case, a trailing dot or a leading `www.`,
    /// so `https://www.Example.com/shop` and `http://example.com` name the same provider.
    pub fn site_host(&self) -> Option<String> {
        let host = self
            .url
            .as_ref()?
            .host_str()?
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let host = host.strip_prefix("www.").map(str::to_owned).unwrap_or(host);
        (!host.is_empty()).then_some(host)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewListingSource {
    pub id: ListingSourceId,
    pub name: ListingSourceName,
    pub listing_source_type: ListingSourceType,
    pub operator_party_id: PartyId,
    pub ingestion_methods: HashSet<ListingIngestionMethod>,
    pub presentation: ListingSourcePresentation,
    pub platform_technology: Option<PlatformTechnology>,
    pub referral_configuration: Option<ReferralConfiguration>,
}

#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct RehydratedListingSourceState {
    pub id: ListingSourceId,
    pub slug_id: String,
    pub name: String,
    pub listing_source_type: String,
    pub operator_party_id: PartyId,
    pub ingestion_methods: HashSet<ListingIngestionMethod>,
    pub presentation: ListingSourcePresentation,
    pub platform_technology: Option<String>,
    pub referral_configuration: Option<ReferralConfiguration>,
    pub withdrawal: Option<ListingSourceWithdrawal>,
}

#[derive(Debug, thiserror::Error)]
pub enum RehydrateListingSourceError {
    #[error("invalid persisted listing source slug")]
    InvalidSlug(#[source] InvalidListingSourceSlug),
    #[error("invalid persisted listing source name")]
    InvalidName(#[source] ListingSourceNameError),
    #[error("invalid persisted listing source type")]
    InvalidListingSourceType(#[source] InvalidListingSourceType),
    #[error("invalid persisted platform technology")]
    InvalidPlatformTechnology(#[source] PlatformTechnologyError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListingSource {
    id: ListingSourceId,
    slug_id: ListingSourceSlugId,
    name: ListingSourceName,
    listing_source_type: ListingSourceType,
    operator_party_id: PartyId,
    ingestion_methods: HashSet<ListingIngestionMethod>,
    presentation: ListingSourcePresentation,
    platform_technology: Option<PlatformTechnology>,
    referral_configuration: Option<ReferralConfiguration>,
    /// Present exactly while the source is withdrawn.
    withdrawal: Option<ListingSourceWithdrawal>,
}

impl ListingSource {
    /// Creates a ListingSource under `slug_id`, which callers pick from
    /// [`ListingSourceSlugId::candidates`] for its name. The slug never changes afterwards, not
    /// even when the ListingSource is renamed.
    pub fn create(input: NewListingSource, slug_id: ListingSourceSlugId) -> Self {
        Self {
            slug_id,
            id: input.id,
            name: input.name,
            listing_source_type: input.listing_source_type,
            operator_party_id: input.operator_party_id,
            ingestion_methods: input.ingestion_methods,
            presentation: input.presentation,
            platform_technology: input.platform_technology,
            referral_configuration: input.referral_configuration,
            withdrawal: None,
        }
    }

    #[doc(hidden)]
    pub fn rehydrate(
        state: RehydratedListingSourceState,
    ) -> Result<Self, RehydrateListingSourceError> {
        Ok(Self {
            id: state.id,
            slug_id: ListingSourceSlugId::raw(state.slug_id)
                .map_err(RehydrateListingSourceError::InvalidSlug)?,
            name: ListingSourceName::try_from(state.name)
                .map_err(RehydrateListingSourceError::InvalidName)?,
            listing_source_type: state
                .listing_source_type
                .parse()
                .map_err(RehydrateListingSourceError::InvalidListingSourceType)?,
            operator_party_id: state.operator_party_id,
            ingestion_methods: state.ingestion_methods,
            presentation: state.presentation,
            platform_technology: state
                .platform_technology
                .map(PlatformTechnology::try_from)
                .transpose()
                .map_err(RehydrateListingSourceError::InvalidPlatformTechnology)?,
            referral_configuration: state.referral_configuration,
            withdrawal: state.withdrawal,
        })
    }

    /// Takes the source off Aura Historia under `withdrawal`. Withdrawing a withdrawn source keeps
    /// the decision that withdrew it.
    pub fn withdraw(&mut self, withdrawal: ListingSourceWithdrawal) -> ChangeOutcome {
        if self.withdrawal.is_some() {
            return ChangeOutcome::Unchanged;
        }
        self.withdrawal = Some(withdrawal);
        ChangeOutcome::Changed
    }

    /// Lists a withdrawn source again with its configuration unchanged.
    pub fn reinstate(&mut self) -> ChangeOutcome {
        ChangeOutcome::from(self.withdrawal.take().is_some())
    }

    pub fn rename(&mut self, name: ListingSourceName) -> ChangeOutcome {
        replace(&mut self.name, name)
    }

    pub fn reclassify(&mut self, listing_source_type: ListingSourceType) -> ChangeOutcome {
        replace(&mut self.listing_source_type, listing_source_type)
    }

    pub fn replace_ingestion_methods(
        &mut self,
        methods: HashSet<ListingIngestionMethod>,
    ) -> ChangeOutcome {
        replace(&mut self.ingestion_methods, methods)
    }

    pub fn replace_presentation(
        &mut self,
        presentation: ListingSourcePresentation,
    ) -> ChangeOutcome {
        replace(&mut self.presentation, presentation)
    }

    pub fn replace_platform_technology(
        &mut self,
        platform: Option<PlatformTechnology>,
    ) -> ChangeOutcome {
        replace(&mut self.platform_technology, platform)
    }

    pub fn replace_referral_configuration(
        &mut self,
        config: Option<ReferralConfiguration>,
    ) -> ChangeOutcome {
        replace(&mut self.referral_configuration, config)
    }

    pub fn view_link(&self, deeplink: &Url) -> Result<ViewLink, ReferralUrlError> {
        view_link(self.referral_configuration.as_ref(), deeplink)
    }

    pub fn id(&self) -> ListingSourceId {
        self.id
    }

    pub fn slug_id(&self) -> &ListingSourceSlugId {
        &self.slug_id
    }

    pub fn name(&self) -> &ListingSourceName {
        &self.name
    }

    pub fn listing_source_type(&self) -> ListingSourceType {
        self.listing_source_type
    }

    pub fn operator_party_id(&self) -> PartyId {
        self.operator_party_id
    }

    pub fn ingestion_methods(&self) -> &HashSet<ListingIngestionMethod> {
        &self.ingestion_methods
    }

    pub fn presentation(&self) -> &ListingSourcePresentation {
        &self.presentation
    }

    pub fn platform_technology(&self) -> Option<&PlatformTechnology> {
        self.platform_technology.as_ref()
    }

    pub fn referral_configuration(&self) -> Option<&ReferralConfiguration> {
        self.referral_configuration.as_ref()
    }

    pub fn lifecycle(&self) -> ListingSourceLifecycle {
        if self.withdrawal.is_some() {
            ListingSourceLifecycle::Withdrawn
        } else {
            ListingSourceLifecycle::Active
        }
    }

    pub fn withdrawal(&self) -> Option<&ListingSourceWithdrawal> {
        self.withdrawal.as_ref()
    }
}

fn replace<T: PartialEq>(current: &mut T, replacement: T) -> ChangeOutcome {
    if *current == replacement {
        ChangeOutcome::Unchanged
    } else {
        *current = replacement;
        ChangeOutcome::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ListingSourceWithdrawalReason;

    fn listing_source_name(value: &str) -> ListingSourceName {
        ListingSourceName::try_from(value)
            .unwrap_or_else(|error| panic!("invalid test listing source name: {error}"))
    }

    #[test]
    fn should_preserve_slug_when_renaming_listing_source() {
        let name = listing_source_name("Antik und Stil");
        let slug_id = ListingSourceSlugId::candidates(&name)
            .next()
            .unwrap_or_else(|| panic!("listing source name has no slug candidate"));
        let mut source = ListingSource::create(
            NewListingSource {
                id: ListingSourceId::new(),
                name,
                listing_source_type: ListingSourceType::Dealer,
                operator_party_id: PartyId::new(),
                ingestion_methods: HashSet::new(),
                presentation: ListingSourcePresentation::default(),
                platform_technology: None,
                referral_configuration: None,
            },
            slug_id,
        );

        assert!(
            source
                .rename(listing_source_name("Neue Identität"))
                .changed()
        );

        assert_eq!("antik-und-stil", source.slug_id().as_ref());
        assert_eq!("Neue Identität", source.name().as_ref());
    }

    fn active_source() -> ListingSource {
        let name = listing_source_name("Antik und Stil");
        let slug_id = ListingSourceSlugId::candidates(&name)
            .next()
            .unwrap_or_else(|| panic!("listing source name has no slug candidate"));
        ListingSource::create(
            NewListingSource {
                id: ListingSourceId::new(),
                name,
                listing_source_type: ListingSourceType::Dealer,
                operator_party_id: PartyId::new(),
                ingestion_methods: HashSet::from([ListingIngestionMethod::WebCrawl]),
                presentation: ListingSourcePresentation::default(),
                platform_technology: None,
                referral_configuration: None,
            },
            slug_id,
        )
    }

    fn withdrawal(reason: ListingSourceWithdrawalReason) -> ListingSourceWithdrawal {
        ListingSourceWithdrawal {
            reason,
            withdrawn_at: time::OffsetDateTime::UNIX_EPOCH,
            withdrawn_by: user_core::user_id::UserId::new(),
        }
    }

    #[test]
    fn should_keep_the_first_withdrawal_when_withdrawing_a_withdrawn_source() {
        let mut source = active_source();
        let first = withdrawal(ListingSourceWithdrawalReason::Admin);
        let notice = crate::ContentNoticeReference::from_uuid(uuid::Uuid::now_v7());

        assert_eq!(ChangeOutcome::Changed, source.withdraw(first));
        assert_eq!(
            ChangeOutcome::Unchanged,
            source.withdraw(withdrawal(ListingSourceWithdrawalReason::ContentNotice(
                notice
            )))
        );

        assert_eq!(ListingSourceLifecycle::Withdrawn, source.lifecycle());
        assert_eq!(Some(&first), source.withdrawal());
    }

    #[test]
    fn should_keep_configuration_and_clear_the_withdrawal_when_reinstating() {
        let mut source = active_source();
        let methods = source.ingestion_methods().clone();
        source.withdraw(withdrawal(ListingSourceWithdrawalReason::Admin));

        assert_eq!(ChangeOutcome::Changed, source.reinstate());
        assert_eq!(ChangeOutcome::Unchanged, source.reinstate());

        assert_eq!(ListingSourceLifecycle::Active, source.lifecycle());
        assert_eq!(None, source.withdrawal());
        assert_eq!(&methods, source.ingestion_methods());
    }

    #[test]
    fn should_compare_site_hosts_without_case_trailing_dot_or_www() {
        let host = |url: &str| {
            ListingSourcePresentation {
                url: Some(Url::parse(url).unwrap_or_else(|error| panic!("test URL: {error}"))),
                image: None,
            }
            .site_host()
        };

        assert_eq!(
            Some("example.com".to_owned()),
            host("https://www.Example.com/shop")
        );
        assert_eq!(Some("example.com".to_owned()), host("http://example.com."));
        assert_eq!(
            Some("shop.example.com".to_owned()),
            host("https://shop.example.com")
        );
        assert_eq!(None, ListingSourcePresentation::default().site_host());
    }

    #[test]
    fn should_reject_invalid_persisted_listing_source_name_and_slug() {
        let state = RehydratedListingSourceState {
            id: ListingSourceId::new(),
            slug_id: "historic--source".to_owned(),
            name: "\u{2003}".to_owned(),
            listing_source_type: "DEALER".to_owned(),
            operator_party_id: PartyId::new(),
            ingestion_methods: HashSet::new(),
            presentation: ListingSourcePresentation::default(),
            platform_technology: None,
            referral_configuration: None,
            withdrawal: None,
        };

        assert!(matches!(
            ListingSource::rehydrate(state),
            Err(RehydrateListingSourceError::InvalidSlug(_))
        ));

        let state = RehydratedListingSourceState {
            id: ListingSourceId::new(),
            slug_id: "historic-source".to_owned(),
            name: "\u{2003}".to_owned(),
            listing_source_type: "DEALER".to_owned(),
            operator_party_id: PartyId::new(),
            ingestion_methods: HashSet::new(),
            presentation: ListingSourcePresentation::default(),
            platform_technology: None,
            referral_configuration: None,
            withdrawal: None,
        };

        assert!(matches!(
            ListingSource::rehydrate(state),
            Err(RehydrateListingSourceError::InvalidName(_))
        ));
    }

    #[test]
    fn should_reject_unknown_persisted_listing_source_type() {
        let state = RehydratedListingSourceState {
            id: ListingSourceId::new(),
            slug_id: "historic-source".to_owned(),
            name: "Historic Source".to_owned(),
            listing_source_type: "SELLER".to_owned(),
            operator_party_id: PartyId::new(),
            ingestion_methods: HashSet::new(),
            presentation: ListingSourcePresentation::default(),
            platform_technology: None,
            referral_configuration: None,
            withdrawal: None,
        };

        assert!(matches!(
            ListingSource::rehydrate(state),
            Err(RehydrateListingSourceError::InvalidListingSourceType(_))
        ));
    }

    #[test]
    fn should_reject_noncanonical_persisted_platform_technology() {
        let state = RehydratedListingSourceState {
            id: ListingSourceId::new(),
            slug_id: "historic-source".to_owned(),
            name: "Historic Source".to_owned(),
            listing_source_type: "DEALER".to_owned(),
            operator_party_id: PartyId::new(),
            ingestion_methods: HashSet::new(),
            presentation: ListingSourcePresentation::default(),
            platform_technology: Some("shopify".to_owned()),
            referral_configuration: None,
            withdrawal: None,
        };

        assert!(matches!(
            ListingSource::rehydrate(state),
            Err(RehydrateListingSourceError::InvalidPlatformTechnology(
                PlatformTechnologyError::InvalidIdentifier
            ))
        ));
    }
}
