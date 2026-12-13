use strum::IntoEnumIterator;
use time::OffsetDateTime;
use user_core::user_id::UserId;

/// Whether a ListingSource is listed on Aura Historia. A withdrawn source is hidden from every
/// public read and refused by every ingestion path, while its configuration is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum_macros::EnumIter)]
pub enum ListingSourceLifecycle {
    Active,
    Withdrawn,
}

impl ListingSourceLifecycle {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Withdrawn => "WITHDRAWN",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        Self::iter().find(|lifecycle| lifecycle.as_str() == value)
    }
}

/// The content notice a withdrawal carries out. `content-notice-core` owns the notice and its
/// identifier and depends on this crate, so a withdrawal names the notice by its UUID only: a
/// plain identifier without a foreign key, the way notices name their targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentNoticeReference(uuid::Uuid);

impl ContentNoticeReference {
    pub const fn from_uuid(value: uuid::Uuid) -> Self {
        Self(value)
    }

    pub const fn into_uuid(self) -> uuid::Uuid {
        self.0
    }
}

/// Why a ListingSource was withdrawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingSourceWithdrawalReason {
    /// An administrator withdrew the source on their own decision.
    Admin,
    /// An administrator approved a content notice about the whole provider.
    ContentNotice(ContentNoticeReference),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid listing source withdrawal reason")]
pub struct InvalidListingSourceWithdrawalReason;

impl ListingSourceWithdrawalReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Admin => "ADMIN",
            Self::ContentNotice(_) => "CONTENT_NOTICE",
        }
    }

    pub const fn content_notice(self) -> Option<ContentNoticeReference> {
        match self {
            Self::Admin => None,
            Self::ContentNotice(notice) => Some(notice),
        }
    }

    /// Rebuilds a reason from its code and notice. A notice belongs to `CONTENT_NOTICE` only, and
    /// `CONTENT_NOTICE` requires one.
    pub fn from_parts(
        code: &str,
        content_notice: Option<ContentNoticeReference>,
    ) -> Result<Self, InvalidListingSourceWithdrawalReason> {
        match (code, content_notice) {
            ("ADMIN", None) => Ok(Self::Admin),
            ("CONTENT_NOTICE", Some(notice)) => Ok(Self::ContentNotice(notice)),
            _ => Err(InvalidListingSourceWithdrawalReason),
        }
    }
}

/// The decision that withdrew a ListingSource: why, when and by which administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingSourceWithdrawal {
    pub reason: ListingSourceWithdrawalReason,
    pub withdrawn_at: OffsetDateTime,
    pub withdrawn_by: UserId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn should_round_trip_unique_canonical_lifecycle_codes() {
        let codes = ListingSourceLifecycle::iter()
            .map(ListingSourceLifecycle::as_str)
            .collect::<HashSet<_>>();

        assert_eq!(ListingSourceLifecycle::iter().count(), codes.len());
        for lifecycle in ListingSourceLifecycle::iter() {
            assert_eq!(
                Some(lifecycle),
                ListingSourceLifecycle::from_code(lifecycle.as_str())
            );
        }
        assert_eq!(None, ListingSourceLifecycle::from_code("withdrawn"));
    }

    #[test]
    fn should_rebuild_withdrawal_reason_only_from_a_consistent_code_and_notice() {
        let notice = ContentNoticeReference::from_uuid(uuid::Uuid::now_v7());

        assert_eq!(
            Ok(ListingSourceWithdrawalReason::Admin),
            ListingSourceWithdrawalReason::from_parts("ADMIN", None)
        );
        assert_eq!(
            Ok(ListingSourceWithdrawalReason::ContentNotice(notice)),
            ListingSourceWithdrawalReason::from_parts("CONTENT_NOTICE", Some(notice))
        );
        for (code, notice) in [
            ("ADMIN", Some(notice)),
            ("CONTENT_NOTICE", None),
            ("admin", None),
        ] {
            assert_eq!(
                Err(InvalidListingSourceWithdrawalReason),
                ListingSourceWithdrawalReason::from_parts(code, notice)
            );
        }
    }

    #[test]
    fn should_round_trip_reason_through_its_code_and_notice() {
        let notice = ContentNoticeReference::from_uuid(uuid::Uuid::now_v7());
        for reason in [
            ListingSourceWithdrawalReason::Admin,
            ListingSourceWithdrawalReason::ContentNotice(notice),
        ] {
            assert_eq!(
                Ok(reason),
                ListingSourceWithdrawalReason::from_parts(reason.code(), reason.content_notice())
            );
        }
    }
}
