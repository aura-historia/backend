use crate::product_listing_management::types::DetailsData;
use content_notice_core::content_notice_id::ContentNoticeId;
use product_listing_core::listing_takedown::ListingTakedown;
use product_listing_service::ports::admin_product_listing_reader::AdminProductListingDetails;
use serde::Serialize;
use user_core::user_id::UserId;

/// The administrator's view of a listing: the details partners see, plus the takedown that only
/// administrators see (docs/product-listing.md#takedown).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdminDetailsData {
    #[serde(flatten)]
    details: DetailsData,
    #[serde(skip_serializing_if = "Option::is_none")]
    takedown: Option<TakedownData>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TakedownData {
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_notice_id: Option<ContentNoticeId>,
    #[serde(with = "time::serde::rfc3339")]
    taken_down_at: time::OffsetDateTime,
    taken_down_by: UserId,
}

/// A content notice reference that is not a valid notice ID is invalid persisted state.
#[derive(Debug, thiserror::Error)]
#[error("persisted takedown names an invalid content notice ID")]
pub(super) struct InvalidTakedownContentNotice;

impl TryFrom<AdminProductListingDetails> for AdminDetailsData {
    type Error = InvalidTakedownContentNotice;

    fn try_from(mut value: AdminProductListingDetails) -> Result<Self, Self::Error> {
        let takedown = value
            .takedown
            .take()
            .map(TakedownData::try_from)
            .transpose()?;
        Ok(Self {
            details: value.into(),
            takedown,
        })
    }
}

impl TryFrom<ListingTakedown> for TakedownData {
    type Error = InvalidTakedownContentNotice;

    fn try_from(value: ListingTakedown) -> Result<Self, Self::Error> {
        Ok(Self {
            reason: value.reason.code(),
            content_notice_id: value
                .reason
                .content_notice()
                .map(|notice| ContentNoticeId::try_from(notice.into_uuid()))
                .transpose()
                .map_err(|_| InvalidTakedownContentNotice)?,
            taken_down_at: value.taken_down_at,
            taken_down_by: value.taken_down_by,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use listing_source_core::ContentNoticeReference;
    use product_listing_core::listing_takedown::ListingTakedownReason;
    use serde_json::json;
    use time::macros::datetime;

    #[test]
    fn should_show_the_takedown_reason_notice_time_and_admin() {
        let notice = ContentNoticeId::new();
        let admin = UserId::new();
        let takedown = |reason| ListingTakedown {
            reason,
            taken_down_at: datetime!(2026-12-14 09:00 UTC),
            taken_down_by: admin,
        };

        let by_notice = TakedownData::try_from(takedown(ListingTakedownReason::ContentNotice(
            ContentNoticeReference::from_uuid(notice.into_uuid()),
        )))
        .unwrap();
        let by_admin = TakedownData::try_from(takedown(ListingTakedownReason::Admin)).unwrap();

        assert_eq!(
            json!({
                "reason": "CONTENT_NOTICE",
                "contentNoticeId": notice.to_string(),
                "takenDownAt": "2026-12-14T09:00:00Z",
                "takenDownBy": admin.to_string(),
            }),
            serde_json::to_value(by_notice).unwrap()
        );
        assert_eq!(
            json!({
                "reason": "ADMIN",
                "takenDownAt": "2026-12-14T09:00:00Z",
                "takenDownBy": admin.to_string(),
            }),
            serde_json::to_value(by_admin).unwrap()
        );
    }

    #[test]
    fn should_fail_closed_on_a_persisted_notice_reference_that_is_no_notice_id() {
        let takedown = ListingTakedown {
            reason: ListingTakedownReason::ContentNotice(ContentNoticeReference::from_uuid(
                uuid::Uuid::nil(),
            )),
            taken_down_at: datetime!(2026-12-14 09:00 UTC),
            taken_down_by: UserId::new(),
        };

        assert!(TakedownData::try_from(takedown).is_err());
    }
}
