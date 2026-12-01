//! Lifecycle contact properties that Loops workflows read for users with marketing consent.
//! [Marketing consent](../../../../docs/marketing-consent.md#lifecycle-properties) owns the
//! contract.

use application::error::BoxError;
use localization::Language;
use serde_email::Email;
use std::num::NonZeroU16;
use time::{Date, OffsetDateTime};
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

/// How recently a user was active, by UTC day. Loops filters take fixed dates only, so the
/// backend derives the stage and pushes it instead of the day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LifecycleEngagement {
    /// Active within the last 30 days.
    Active,
    /// No activity for 30 days.
    Dormant,
    /// No activity for 60 days.
    Lapsed,
}

impl LifecycleEngagement {
    pub const ALL: [Self; 3] = [Self::Active, Self::Dormant, Self::Lapsed];
    const DORMANT_AFTER_DAYS: i64 = 30;
    const LAPSED_AFTER_DAYS: i64 = 60;

    /// The stage on `today` of a user last active on `last_active_on`. The admin user overview
    /// counts the same days as active in the last 30.
    pub fn on(today: Date, last_active_on: Date) -> Self {
        let inactive_days = (today - last_active_on).whole_days();
        if inactive_days >= Self::LAPSED_AFTER_DAYS {
            Self::Lapsed
        } else if inactive_days >= Self::DORMANT_AFTER_DAYS {
            Self::Dormant
        } else {
            Self::Active
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|engagement| engagement.as_str() == code)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Dormant => "DORMANT",
            Self::Lapsed => "LAPSED",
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
    pub engagement: LifecycleEngagement,
}

/// A Loops contact the backend wrote to: the exact email and the contact's ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleContact {
    pub user_id: UserId,
    pub email: Email,
    pub contact_id: String,
}

/// The contact a push may write to, found by exact email.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecyclePushTarget {
    pub user_id: UserId,
    pub email: Email,
    /// The contact ID the user's latest applied grant recorded or, once housekeeping removed
    /// that grant, the one the last push wrote to. `None` when neither is known: then only a
    /// contact that is subscribed and on the newsletter list qualifies, as for a grant.
    pub contact_id: Option<String>,
}

/// The last push the ledger recorded for a user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecyclePush {
    pub contact_id: String,
    pub properties: MarketingLifecycleProperties,
    pub pushed_at: OffsetDateTime,
}

/// A user with local consent whose latest consent intent is an applied grant, or whose
/// completed intents housekeeping removed, with the account facts the properties derive from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketingLifecycleSnapshot {
    pub target: MarketingLifecyclePushTarget,
    /// When the latest grant was applied; `None` once housekeeping removed it.
    pub grant_applied_at: Option<OffsetDateTime>,
    pub language: Option<Language>,
    pub account_created_at: OffsetDateTime,
    pub tier: UserTier,
    pub search_alert_count: u32,
    pub rated_match_count: u32,
    pub watchlist_count: u32,
    /// The last UTC day the user was active; `None` before their first recorded activity.
    pub last_active_on: Option<Date>,
    /// The UTC day activity recording started. Activity before it was never recorded.
    pub activity_recorded_since: Date,
    /// The UTC day the snapshot was read.
    pub observed_on: Date,
    /// `None` also when a race with a withdrawal made the recorded push stale, or when the
    /// push predates a property it now carries.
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
            engagement: LifecycleEngagement::on(self.observed_on, self.counted_active_on()),
        }
    }

    /// The last active day, or for a user without recorded activity the later of account
    /// creation and the start of recording: counting from creation alone would make users who
    /// were active before recording started look dormant.
    fn counted_active_on(&self) -> Date {
        self.last_active_on.unwrap_or_else(|| {
            let created_on = self
                .account_created_at
                .to_offset(time::UtcOffset::UTC)
                .date();
            created_on.max(self.activity_recorded_since)
        })
    }

    /// Whether the last push wrote these properties to this contact after the latest grant.
    /// A grant can overwrite the contact's profile, including `language`, so a push before it
    /// no longer counts.
    pub fn is_pushed(&self) -> bool {
        self.last_push.as_ref().is_some_and(|push| {
            self.target.contact_id.as_deref() == Some(push.contact_id.as_str())
                && push.properties == self.properties()
                && self
                    .grant_applied_at
                    .is_none_or(|applied_at| push.pushed_at > applied_at)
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
    /// Snapshots of eligible users after `after`, in user ID order, built by one query. Users
    /// whose push was deferred are left out until the deferral ends.
    async fn eligible_after(
        &self,
        after: Option<UserId>,
        limit: NonZeroU16,
    ) -> Result<Vec<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError>;

    /// The snapshot of the user whose latest consent intent is this applied grant, if any,
    /// whether or not the user's push was deferred.
    async fn eligible_by_grant(
        &self,
        intent_id: MarketingConsentSyncIntentId,
    ) -> Result<Option<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError>;

    /// Push records after `after`, in user ID order, whose user lost local consent or was
    /// deleted. Records whose clear was deferred are left out until the deferral ends.
    async fn withdrawn_after(
        &self,
        after: Option<UserId>,
        limit: NonZeroU16,
    ) -> Result<Vec<MarketingLifecycleWithdrawal>, MarketingLifecycleStoreError>;
}

/// Records which properties were last written to which contact, per user.
#[async_trait::async_trait]
pub trait MarketingLifecyclePushLedger: Send + Sync {
    /// Records the push and ends any deferral of the user.
    async fn record(
        &self,
        contact: &MarketingLifecycleContact,
        properties: &MarketingLifecycleProperties,
    ) -> Result<(), MarketingLifecycleStoreError>;

    /// Drops exactly this record and reports whether it did; a record written after it stays.
    async fn forget(
        &self,
        withdrawal: &MarketingLifecycleWithdrawal,
    ) -> Result<bool, MarketingLifecycleStoreError>;

    /// Keeps the user's record for a later clear, but no longer as a current push.
    async fn mark_stale(&self, user_id: UserId) -> Result<(), MarketingLifecycleStoreError>;

    /// Leaves the user out of scheduled pushes for `delay`.
    async fn defer(
        &self,
        user_id: UserId,
        delay: time::Duration,
    ) -> Result<(), MarketingLifecycleStoreError>;

    /// Leaves this record out of scheduled clears for `delay`; a newer record is not deferred.
    async fn defer_clear(
        &self,
        withdrawal: &MarketingLifecycleWithdrawal,
        delay: time::Duration,
    ) -> Result<(), MarketingLifecycleStoreError>;
}

/// What a property write found at the provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarketingLifecycleContactWrite {
    Written {
        contact_id: String,
    },
    /// No contact has the exact email; nothing was written.
    ContactMissing,
    /// The contact with the email has another contact ID; nothing was written.
    ContactMismatch,
    /// The contact carries another user's `auraUserId`; nothing was written.
    OtherAccount,
    /// No contact ID was known and the contact is not subscribed to the newsletter list;
    /// nothing was written.
    Unconfirmed,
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
    /// The provider answered, but its answer about this contact cannot be used: several or
    /// mismatching contacts, an oversized ID, or an update reporting another contact.
    #[error("lifecycle property provider gave an unusable answer about a contact")]
    UnusableContact,
}

impl MarketingLifecyclePropertyError {
    /// Whether the failure is about one contact only. Every other failure, such as throttling,
    /// an outage, a rejected credential or a request Loops refuses for missing properties,
    /// would repeat for every contact, so a run stops on it.
    pub const fn concerns_one_contact(self) -> bool {
        matches!(self, Self::UnusableContact)
    }

    /// The bounded lower-case class used by failure diagnostics.
    pub const fn diagnostic_category(self) -> &'static str {
        match self {
            Self::Throttled { .. } => "throttled",
            Self::Unavailable => "unavailable",
            Self::Rejected { .. } => "rejected",
            Self::Protocol { .. } => "protocol",
            Self::UnusableContact => "unusable_contact",
        }
    }

    pub const fn http_status(self) -> Option<u16> {
        match self {
            Self::Throttled { status } | Self::Rejected { status } | Self::Protocol { status } => {
                status
            }
            Self::Unavailable | Self::UnusableContact => None,
        }
    }
}

/// Writes lifecycle properties to an existing contact only. Implementations find the contact
/// by exact email first and never send subscription, mailing-list or email changes.
#[async_trait::async_trait]
pub trait MarketingLifecyclePropertyWriter: Send + Sync {
    /// Writes `auraUserId` and the properties, when the contact has the target's ID or, without
    /// one, is subscribed to the newsletter list and carries no other user's `auraUserId`.
    async fn write(
        &self,
        target: &MarketingLifecyclePushTarget,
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
    use time::macros::{date, datetime};
    use user_core::{tier::UserTier, user_id::UserId};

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

    #[test]
    fn should_derive_the_engagement_stage_at_30_and_60_inactive_days() {
        let last_active_on = date!(2026 - 01 - 01);
        for (inactive_days, stage) in [
            (0, LifecycleEngagement::Active),
            (29, LifecycleEngagement::Active),
            (30, LifecycleEngagement::Dormant),
            (59, LifecycleEngagement::Dormant),
            (60, LifecycleEngagement::Lapsed),
            (400, LifecycleEngagement::Lapsed),
        ] {
            let today = last_active_on + time::Duration::days(inactive_days);
            assert_eq!(
                stage,
                LifecycleEngagement::on(today, last_active_on),
                "{inactive_days}"
            );
        }
    }

    #[test]
    fn should_round_trip_each_engagement_code_and_reject_others() {
        for stage in LifecycleEngagement::ALL {
            assert_eq!(Some(stage), LifecycleEngagement::from_code(stage.as_str()));
        }
        assert_eq!(None, LifecycleEngagement::from_code("active"));
    }

    fn snapshot(
        account_created_at: time::OffsetDateTime,
        last_active_on: Option<Date>,
        observed_on: Date,
    ) -> MarketingLifecycleSnapshot {
        MarketingLifecycleSnapshot {
            target: MarketingLifecyclePushTarget {
                user_id: UserId::new(),
                email: "ada@example.com".try_into().unwrap(),
                contact_id: Some("contact-1".to_owned()),
            },
            grant_applied_at: None,
            language: None,
            account_created_at,
            tier: UserTier::Free,
            search_alert_count: 0,
            rated_match_count: 0,
            watchlist_count: 0,
            last_active_on,
            activity_recorded_since: date!(2026 - 12 - 01),
            observed_on,
            last_push: None,
        }
    }

    #[test]
    fn should_count_from_the_recording_start_when_an_older_account_has_no_activity() {
        let older = datetime!(2025-06-01 10:00 UTC);

        for (observed_on, stage) in [
            (date!(2026 - 12 - 30), LifecycleEngagement::Active),
            (date!(2026 - 12 - 31), LifecycleEngagement::Dormant),
            (date!(2027 - 01 - 30), LifecycleEngagement::Lapsed),
        ] {
            assert_eq!(
                stage,
                snapshot(older, None, observed_on).properties().engagement,
                "{observed_on}"
            );
        }
    }

    #[test]
    fn should_count_from_account_creation_when_a_newer_account_has_no_activity() {
        let newer = datetime!(2027-01-10 23:30 -02:00);

        for (observed_on, stage) in [
            (date!(2027 - 02 - 09), LifecycleEngagement::Active),
            (date!(2027 - 02 - 10), LifecycleEngagement::Dormant),
        ] {
            assert_eq!(
                stage,
                snapshot(newer, None, observed_on).properties().engagement,
                "{observed_on}"
            );
        }
    }

    #[test]
    fn should_count_from_the_last_active_day_once_activity_was_recorded() {
        let older = datetime!(2025-06-01 10:00 UTC);

        let engagement = snapshot(older, Some(date!(2027 - 03 - 01)), date!(2027 - 03 - 31))
            .properties()
            .engagement;

        assert_eq!(LifecycleEngagement::Dormant, engagement);
    }
}
