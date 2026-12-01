//! Lifecycle contact properties that Loops workflows read for users with marketing consent.
//! [Marketing consent](../../../../docs/marketing-consent.md#lifecycle-properties) owns the
//! contract.

use application::error::BoxError;
use localization::Language;
use serde_email::Email;
use std::num::NonZeroU16;
use time::OffsetDateTime;
use user_core::{
    marketing_consent_sync_intent_id::MarketingConsentSyncIntentId, tier::UserTier, user_id::UserId,
};

/// The language lane of a lifecycle email. Loops sends lifecycle email in these languages only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LifecycleLanguage {
    De,
    En,
    Es,
    Fr,
    It,
}

impl LifecycleLanguage {
    pub const ALL: [Self; 5] = [Self::De, Self::En, Self::Es, Self::Fr, Self::It];

    /// No language, or one without a lane, is the English lane.
    pub fn from_preference(language: Option<Language>) -> Self {
        match language {
            Some(Language::De) => Self::De,
            Some(Language::Es) => Self::Es,
            Some(Language::Fr) => Self::Fr,
            Some(Language::It) => Self::It,
            _ => Self::En,
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|language| language.as_str() == code)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::De => "de",
            Self::En => "en",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::It => "it",
        }
    }
}

/// The properties a push writes besides `auraUserId`. Counts, dates and fixed values only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleProperties {
    pub language: LifecycleLanguage,
    pub account_created_at: OffsetDateTime,
    pub tier: UserTier,
    /// Saved searches that are active with email notifications on.
    pub search_alert_count: u32,
    /// Search matches the user rated with like or dislike.
    pub rated_match_count: u32,
    /// Active watchlist entries.
    pub watchlist_count: u32,
}

/// A user's Loops contact: the exact email and the contact ID a grant recorded for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleContact {
    pub user_id: UserId,
    pub email: Email,
    pub contact_id: String,
}

/// The last push the ledger recorded for a user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecyclePush {
    pub contact_id: String,
    pub properties: MarketingLifecycleProperties,
}

/// A user with local consent whose latest consent intent is an applied grant, with the
/// contact ID that grant recorded and the account facts the properties derive from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleSnapshot {
    pub contact: MarketingLifecycleContact,
    pub language: Option<Language>,
    pub account_created_at: OffsetDateTime,
    pub tier: UserTier,
    pub search_alert_count: u32,
    pub rated_match_count: u32,
    pub watchlist_count: u32,
    pub last_push: Option<MarketingLifecyclePush>,
}

impl MarketingLifecycleSnapshot {
    pub fn properties(&self) -> MarketingLifecycleProperties {
        MarketingLifecycleProperties {
            language: LifecycleLanguage::from_preference(self.language),
            account_created_at: self.account_created_at,
            tier: self.tier,
            search_alert_count: self.search_alert_count,
            rated_match_count: self.rated_match_count,
            watchlist_count: self.watchlist_count,
        }
    }

    /// Whether the last push wrote these properties to this contact.
    pub fn is_pushed(&self) -> bool {
        self.last_push.as_ref().is_some_and(|push| {
            push.contact_id == self.contact.contact_id && push.properties == self.properties()
        })
    }
}

/// A push record whose user no longer has local consent or no longer exists. `pushed_at`
/// identifies the record, so forgetting it never drops a newer push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleWithdrawal {
    pub contact: MarketingLifecycleContact,
    pub pushed_at: OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
pub enum MarketingLifecycleStoreError {
    #[error("lifecycle property store temporarily unavailable")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted lifecycle property state")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait MarketingLifecycleSnapshotReader: Send + Sync {
    /// Snapshots of eligible users after `after`, in user ID order, built by one query.
    async fn eligible_after(
        &self,
        after: Option<UserId>,
        limit: NonZeroU16,
    ) -> Result<Vec<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError>;

    /// The snapshot of the user whose latest consent intent is this applied grant, if any.
    async fn eligible_by_grant(
        &self,
        intent_id: MarketingConsentSyncIntentId,
    ) -> Result<Option<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError>;

    /// Push records after `after`, in user ID order, whose user lost local consent or was
    /// deleted.
    async fn withdrawn_after(
        &self,
        after: Option<UserId>,
        limit: NonZeroU16,
    ) -> Result<Vec<MarketingLifecycleWithdrawal>, MarketingLifecycleStoreError>;
}

/// Records which properties were last written to which contact, per user.
#[async_trait::async_trait]
pub trait MarketingLifecyclePushLedger: Send + Sync {
    async fn record(
        &self,
        contact: &MarketingLifecycleContact,
        properties: &MarketingLifecycleProperties,
    ) -> Result<(), MarketingLifecycleStoreError>;

    /// Drops exactly this record; a record written after it stays.
    async fn forget(
        &self,
        withdrawal: &MarketingLifecycleWithdrawal,
    ) -> Result<(), MarketingLifecycleStoreError>;
}

/// What a property write found at the provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketingLifecycleContactWrite {
    Written,
    /// No contact has the exact email; nothing was written.
    ContactMissing,
    /// The contact with the email has another contact ID; nothing was written.
    ContactMismatch,
    /// The contact carries another user's `auraUserId`; nothing was cleared.
    OtherAccount,
}

/// Do not include provider responses, credentials or email addresses in these errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MarketingLifecyclePropertyError {
    #[error("lifecycle property provider throttled the request (status {status:?})")]
    Throttled { status: Option<u16> },
    #[error("lifecycle property provider unavailable or its acceptance is unknown")]
    Unavailable,
    #[error("lifecycle property provider rejected the request (status {status:?})")]
    Rejected { status: Option<u16> },
    #[error("lifecycle property provider protocol failure (status {status:?})")]
    Protocol { status: Option<u16> },
}

impl MarketingLifecyclePropertyError {
    /// Throttling and unavailability affect every contact, so a run stops on them.
    pub const fn affects_every_contact(self) -> bool {
        matches!(self, Self::Throttled { .. } | Self::Unavailable)
    }

    /// The bounded lower-case class used by failure diagnostics.
    pub const fn diagnostic_category(self) -> &'static str {
        match self {
            Self::Throttled { .. } => "throttled",
            Self::Unavailable => "unavailable",
            Self::Rejected { .. } => "rejected",
            Self::Protocol { .. } => "protocol",
        }
    }

    pub const fn http_status(self) -> Option<u16> {
        match self {
            Self::Throttled { status } | Self::Rejected { status } | Self::Protocol { status } => {
                status
            }
            Self::Unavailable => None,
        }
    }
}

/// Writes lifecycle properties to an existing contact only. Implementations find the contact
/// by exact email first and never send subscription, mailing-list or email changes.
#[async_trait::async_trait]
pub trait MarketingLifecyclePropertyWriter: Send + Sync {
    /// Writes `auraUserId` and the properties, when the contact has the expected ID.
    async fn write(
        &self,
        contact: &MarketingLifecycleContact,
        properties: &MarketingLifecycleProperties,
    ) -> Result<MarketingLifecycleContactWrite, MarketingLifecyclePropertyError>;

    /// Clears every property the backend writes, lifecycle and profile, when the contact has
    /// the expected ID and no other user's `auraUserId`.
    async fn clear(
        &self,
        contact: &MarketingLifecycleContact,
    ) -> Result<MarketingLifecycleContactWrite, MarketingLifecyclePropertyError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_use_the_english_lane_when_the_user_has_no_language() {
        assert_eq!(
            LifecycleLanguage::En,
            LifecycleLanguage::from_preference(None)
        );
    }

    #[test]
    fn should_use_the_english_lane_for_a_language_without_a_lane() {
        assert_eq!(
            LifecycleLanguage::En,
            LifecycleLanguage::from_preference(Some(Language::Ja))
        );
    }

    #[test]
    fn should_keep_each_lane_language() {
        for (language, lane) in [
            (Language::De, LifecycleLanguage::De),
            (Language::En, LifecycleLanguage::En),
            (Language::Es, LifecycleLanguage::Es),
            (Language::Fr, LifecycleLanguage::Fr),
            (Language::It, LifecycleLanguage::It),
        ] {
            assert_eq!(lane, LifecycleLanguage::from_preference(Some(language)));
            assert_eq!(Some(lane), LifecycleLanguage::from_code(lane.as_str()));
        }
    }
}
