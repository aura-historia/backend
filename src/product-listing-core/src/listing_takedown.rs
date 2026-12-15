//! A takedown keeps a ProductListing withdrawn until an administrator lifts it
//! (docs/product-listing.md#takedown).

use listing_source_core::ContentNoticeReference;
use time::OffsetDateTime;
use user_core::user_id::UserId;

/// Why a ProductListing was taken down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingTakedownReason {
    /// An administrator took the listing down on their own decision.
    Admin,
    /// An administrator approved a content notice about this listing.
    ContentNotice(ContentNoticeReference),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid listing takedown reason")]
pub struct InvalidListingTakedownReason;

impl ListingTakedownReason {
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
    ) -> Result<Self, InvalidListingTakedownReason> {
        match (code, content_notice) {
            ("ADMIN", None) => Ok(Self::Admin),
            ("CONTENT_NOTICE", Some(notice)) => Ok(Self::ContentNotice(notice)),
            _ => Err(InvalidListingTakedownReason),
        }
    }
}

/// The decision that took a ProductListing down: why, when and by which administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingTakedown {
    pub reason: ListingTakedownReason,
    pub taken_down_at: OffsetDateTime,
    pub taken_down_by: UserId,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_rebuild_takedown_reason_only_from_a_consistent_code_and_notice() {
        let notice = ContentNoticeReference::from_uuid(uuid::Uuid::now_v7());

        for reason in [
            ListingTakedownReason::Admin,
            ListingTakedownReason::ContentNotice(notice),
        ] {
            assert_eq!(
                Ok(reason),
                ListingTakedownReason::from_parts(reason.code(), reason.content_notice())
            );
        }
        for (code, notice) in [
            ("ADMIN", Some(notice)),
            ("CONTENT_NOTICE", None),
            ("admin", None),
            ("WITHDRAWN", None),
        ] {
            assert_eq!(
                Err(InvalidListingTakedownReason),
                ListingTakedownReason::from_parts(code, notice)
            );
        }
    }
}
