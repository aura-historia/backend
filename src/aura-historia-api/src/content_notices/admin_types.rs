use crate::listing_sources::types::ListingSourceListingJobData;
use content_notice_core::{
    content_notice_decision::{ContentNoticeDecision, ContentNoticeDecisionOutcome},
    content_notice_id::ContentNoticeId,
    content_notice_target::{ContentNoticeTarget, TargetSnapshot},
    submitter::Submitter,
};
use content_notice_service::use_cases::{
    commands::decide_content_notice::DecideContentNoticeResult,
    queries::{
        get_admin_content_notice::{
            AdminContentNoticeDetails, ContentNoticeEmailDelivery, ContentNoticeRemovalStatus,
            CurrentContentNoticeTarget, CurrentListingSource, CurrentProductListing,
        },
        list_admin_content_notices::ContentNoticeSummary,
    },
};
use listing_source_core::{ListingIngestionMethod, ListingSourceId, ListingSourceLifecycle};
use product_listing_core::product_listing_id::ProductListingId;
use serde::Serialize;
use time::OffsetDateTime;
use user_core::user_id::UserId;

/// The answer to a decision: the decided notice's state, the version a later read sees and the
/// recorded decision. It can carry the rejection reason, so it deliberately has no `Debug`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DecidedContentNoticeData {
    content_notice_id: ContentNoticeId,
    state: &'static str,
    version: u64,
    decision: ContentNoticeDecisionData,
}

impl From<DecideContentNoticeResult> for DecidedContentNoticeData {
    fn from(result: DecideContentNoticeResult) -> Self {
        Self {
            content_notice_id: result.content_notice_id,
            state: result.state.as_str(),
            version: result.version.into_inner(),
            decision: result.decision.into(),
        }
    }
}

/// An administrator's final decision. An approval names what the removal found when it was
/// decided; a rejection carries the reason sent to the notifier.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ContentNoticeDecisionData {
    outcome: &'static str,
    #[serde(with = "time::serde::rfc3339")]
    decided_at: OffsetDateTime,
    decided_by: UserId,
    #[serde(skip_serializing_if = "Option::is_none")]
    removal_effect: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rejection_reason: Option<String>,
}

impl From<ContentNoticeDecision> for ContentNoticeDecisionData {
    fn from(decision: ContentNoticeDecision) -> Self {
        let (outcome, removal_effect, rejection_reason) = match decision.outcome {
            ContentNoticeDecisionOutcome::Approved { effect } => {
                ("APPROVED", Some(effect.as_str()), None)
            }
            ContentNoticeDecisionOutcome::Rejected { reason } => {
                ("REJECTED", None, Some(String::from(reason)))
            }
        };
        Self {
            outcome,
            decided_at: decision.decided_at,
            decided_by: decision.decided_by,
            removal_effect,
            rejection_reason,
        }
    }
}

/// Admin review queue row. It carries the submitter's name and email, so it deliberately has
/// no `Debug`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContentNoticeSummaryData {
    content_notice_id: ContentNoticeId,
    state: &'static str,
    #[serde(with = "time::serde::rfc3339")]
    created: OffsetDateTime,
    target: ContentNoticeTargetData,
    listing_source_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    product_listing_title: Option<String>,
    partner: bool,
    submitter_role: &'static str,
    reason_category: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitter_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitter_email: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all_fields = "camelCase")]
pub(super) enum ContentNoticeTargetData {
    #[serde(rename = "LISTING_SOURCE")]
    ListingSource { listing_source_id: ListingSourceId },
    #[serde(rename = "PRODUCT_LISTING")]
    ProductListing {
        listing_source_id: ListingSourceId,
        product_listing_id: ProductListingId,
    },
}

impl From<ContentNoticeTarget> for ContentNoticeTargetData {
    fn from(target: ContentNoticeTarget) -> Self {
        match target {
            ContentNoticeTarget::ListingSource { listing_source_id } => {
                Self::ListingSource { listing_source_id }
            }
            ContentNoticeTarget::ProductListing {
                product_listing_id,
                listing_source_id,
            } => Self::ProductListing {
                listing_source_id,
                product_listing_id,
            },
        }
    }
}

impl From<ContentNoticeSummary> for ContentNoticeSummaryData {
    fn from(summary: ContentNoticeSummary) -> Self {
        Self {
            content_notice_id: summary.id,
            state: summary.state.as_str(),
            created: summary.created,
            target: summary.target.into(),
            listing_source_name: summary.listing_source_name.as_ref().to_owned(),
            product_listing_title: summary
                .product_listing_title
                .map(|title| title.as_str().to_owned()),
            partner: summary.listing_source_partner,
            submitter_role: summary.submitter_role.as_str(),
            reason_category: summary.reason_category.as_str(),
            submitter_name: summary.submitter_name.map(|name| name.as_str().to_owned()),
            submitter_email: summary
                .submitter_email
                .map(|email| email.as_str().to_owned()),
        }
    }
}

/// One notice for admin review: what was submitted, the target as it was then and the target
/// as it is now. It carries the submitter's contact and free text, so it deliberately has no
/// `Debug`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdminContentNoticeDetailsData {
    content_notice_id: ContentNoticeId,
    state: &'static str,
    #[serde(with = "time::serde::rfc3339")]
    created: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated: OffsetDateTime,
    version: u64,
    target: ContentNoticeTargetData,
    target_snapshot: TargetSnapshotData,
    current_target: CurrentTargetData,
    submitter_role: &'static str,
    reason_category: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    explanation: Option<String>,
    additional_urls: Vec<String>,
    submitter: SubmitterData,
    good_faith_statement: &'static str,
    /// Omitted only when no receipt was enqueued, as for a notice without an email address.
    #[serde(skip_serializing_if = "Option::is_none")]
    receipt: Option<EmailDeliveryData>,
    /// Present exactly once the notice is decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    decision: Option<ContentNoticeDecisionData>,
    /// Omitted while the notice is undecided and when no decision email was enqueued, as for a
    /// notice without an email address.
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_email: Option<EmailDeliveryData>,
    /// Present exactly for an approved notice.
    #[serde(skip_serializing_if = "Option::is_none")]
    removal: Option<RemovalData>,
}

/// The delivery of an email to the notifier.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailDeliveryData {
    status: &'static str,
    attempts: u32,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    delivered_at: Option<OffsetDateTime>,
}

/// Where the removal of an approved notice stands now: an administrator can reinstate the source
/// or lift the takedown later.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemovalData {
    in_force: bool,
    /// The job that withdraws the listings of a source withdrawn for this notice, while it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    listing_job: Option<ListingSourceListingJobData>,
}

impl From<ContentNoticeRemovalStatus> for RemovalData {
    fn from(removal: ContentNoticeRemovalStatus) -> Self {
        Self {
            in_force: removal.in_force,
            // A job is reported only while the source is withdrawn for this notice.
            listing_job: removal.listing_job.map(|job| {
                ListingSourceListingJobData::new(ListingSourceLifecycle::Withdrawn, job)
            }),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TargetSnapshotData {
    listing_source_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    listing_source_url: Option<String>,
    partner: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    product_listing_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    product_listing_url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CurrentTargetData {
    listing_source: CurrentData<CurrentListingSourceData>,
    /// Present exactly for a notice about a product listing.
    #[serde(skip_serializing_if = "Option::is_none")]
    product_listing: Option<CurrentData<CurrentProductListingData>>,
}

/// A target part as it is now: `exists` and, only while it exists, its current values.
#[derive(Serialize)]
struct CurrentData<T> {
    exists: bool,
    #[serde(flatten)]
    current: Option<T>,
}

impl<T> CurrentData<T> {
    fn of<S>(current: Option<S>, map: impl FnOnce(S) -> T) -> Self {
        Self {
            exists: current.is_some(),
            current: current.map(map),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CurrentListingSourceData {
    name: String,
    lifecycle: &'static str,
    slug_id: String,
    ingestion_methods: Vec<&'static str>,
    partner: bool,
}

#[derive(Serialize)]
struct CurrentProductListingData {
    lifecycle: &'static str,
}

/// A notice without name and email is anonymous; without an email the notifier gets no
/// receipt and cannot be answered.
#[derive(Serialize)]
struct SubmitterData {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    language: &'static str,
}

impl From<AdminContentNoticeDetails> for AdminContentNoticeDetailsData {
    fn from(details: AdminContentNoticeDetails) -> Self {
        let notice = details.notice;
        let target = notice.target;
        Self {
            content_notice_id: notice.id,
            state: notice.state.as_str(),
            created: details.created,
            updated: details.updated,
            version: details.version.into_inner(),
            target: target.into(),
            target_snapshot: (&notice.target_snapshot).into(),
            current_target: CurrentTargetData::new(target, details.current_target),
            submitter_role: notice.submitter_role.as_str(),
            reason_category: notice.reason_category.as_str(),
            explanation: notice.explanation.map(String::from),
            additional_urls: notice
                .additional_urls
                .as_slice()
                .iter()
                .map(|url| url.as_str().to_owned())
                .collect(),
            submitter: (&notice.submitter).into(),
            good_faith_statement: notice.good_faith_statement_version.as_str(),
            receipt: details.receipt.map(EmailDeliveryData::from),
            decision: notice.decision.map(ContentNoticeDecisionData::from),
            decision_email: details.decision_email.map(EmailDeliveryData::from),
            removal: details.removal.map(RemovalData::from),
        }
    }
}

impl From<ContentNoticeEmailDelivery> for EmailDeliveryData {
    fn from(delivery: ContentNoticeEmailDelivery) -> Self {
        Self {
            status: delivery.status.as_str(),
            attempts: delivery.attempts,
            delivered_at: delivery.delivered_at,
        }
    }
}

impl From<&TargetSnapshot> for TargetSnapshotData {
    fn from(snapshot: &TargetSnapshot) -> Self {
        let listing_source = &snapshot.listing_source;
        let product_listing = snapshot.product_listing.as_ref();
        Self {
            listing_source_name: listing_source.name.as_ref().to_owned(),
            listing_source_url: listing_source
                .url
                .as_ref()
                .map(|url| url.as_str().to_owned()),
            partner: listing_source.partner,
            product_listing_title: product_listing
                .and_then(|listing| listing.title.as_ref())
                .map(|title| title.as_str().to_owned()),
            product_listing_url: product_listing.map(|listing| listing.url.as_str().to_owned()),
        }
    }
}

impl CurrentTargetData {
    fn new(target: ContentNoticeTarget, current: CurrentContentNoticeTarget) -> Self {
        Self {
            listing_source: CurrentData::of(current.listing_source, CurrentListingSourceData::from),
            product_listing: target
                .product_listing_id()
                .map(|_| CurrentData::of(current.product_listing, CurrentProductListingData::from)),
        }
    }
}

impl From<CurrentListingSource> for CurrentListingSourceData {
    fn from(source: CurrentListingSource) -> Self {
        Self {
            name: source.name.as_ref().to_owned(),
            lifecycle: source.lifecycle.as_str(),
            slug_id: source.slug_id.as_ref().to_owned(),
            ingestion_methods: source
                .ingestion_methods
                .into_iter()
                .map(ListingIngestionMethod::as_str)
                .collect(),
            partner: source.partner,
        }
    }
}

impl From<CurrentProductListing> for CurrentProductListingData {
    fn from(listing: CurrentProductListing) -> Self {
        Self {
            lifecycle: listing.lifecycle.as_str(),
        }
    }
}

impl From<&Submitter> for SubmitterData {
    fn from(submitter: &Submitter) -> Self {
        Self {
            name: submitter.name.as_ref().map(|name| name.as_str().to_owned()),
            email: submitter
                .email
                .as_ref()
                .map(|email| email.as_str().to_owned()),
            language: submitter.language.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use content_notice_core::{
        content_notice_state::ContentNoticeState,
        content_notice_target::ProductListingTitleSnapshot,
        reason_category::ReasonCategory,
        submitter::{SubmitterEmail, SubmitterName},
        submitter_role::SubmitterRole,
    };
    use listing_source_core::ListingSourceName;
    use serde_json::json;
    use time::macros::datetime;

    fn summary(target: ContentNoticeTarget) -> ContentNoticeSummary {
        ContentNoticeSummary {
            id: ContentNoticeId::new(),
            state: ContentNoticeState::Submitted,
            created: datetime!(2026-11-13 10:44:18.123 UTC),
            target,
            listing_source_name: ListingSourceName::try_from("Antik Shop").unwrap(),
            product_listing_title: target
                .product_listing_id()
                .map(|_| ProductListingTitleSnapshot::try_from("Jugendstil-Vase").unwrap()),
            listing_source_partner: false,
            submitter_role: SubmitterRole::Provider,
            reason_category: ReasonCategory::ProviderOptOut,
            submitter_name: Some(SubmitterName::try_from("Erika Mustermann").unwrap()),
            submitter_email: Some(SubmitterEmail::try_from("erika@antik.example").unwrap()),
        }
    }

    #[test]
    fn should_serialize_product_listing_summary() {
        let listing_source_id = ListingSourceId::new();
        let product_listing_id = ProductListingId::new();
        let summary = summary(ContentNoticeTarget::ProductListing {
            product_listing_id,
            listing_source_id,
        });
        let id = summary.id;

        assert_eq!(
            json!({
                "contentNoticeId": id.to_string(),
                "state": "SUBMITTED",
                "created": "2026-11-13T10:44:18.123Z",
                "target": {
                    "type": "PRODUCT_LISTING",
                    "listingSourceId": listing_source_id.to_string(),
                    "productListingId": product_listing_id.to_string(),
                },
                "listingSourceName": "Antik Shop",
                "productListingTitle": "Jugendstil-Vase",
                "partner": false,
                "submitterRole": "PROVIDER",
                "reasonCategory": "PROVIDER_OPT_OUT",
                "submitterName": "Erika Mustermann",
                "submitterEmail": "erika@antik.example",
            }),
            serde_json::to_value(ContentNoticeSummaryData::from(summary)).unwrap()
        );
    }

    #[test]
    fn should_omit_listing_fields_for_listing_source_summary() {
        let listing_source_id = ListingSourceId::new();

        let data = serde_json::to_value(ContentNoticeSummaryData::from(summary(
            ContentNoticeTarget::ListingSource { listing_source_id },
        )))
        .unwrap();

        assert_eq!(
            json!({"type": "LISTING_SOURCE", "listingSourceId": listing_source_id.to_string()}),
            data["target"]
        );
        assert!(data.get("productListingTitle").is_none());
    }

    #[test]
    fn should_omit_name_and_email_of_an_anonymous_notice() {
        let mut anonymous = summary(ContentNoticeTarget::ListingSource {
            listing_source_id: ListingSourceId::new(),
        });
        anonymous.submitter_role = SubmitterRole::IllegalContentReporter;
        anonymous.reason_category = ReasonCategory::IllegalContent;
        anonymous.submitter_name = None;
        anonymous.submitter_email = None;
        let submitter = Submitter {
            name: None,
            email: None,
            language: localization::Language::De,
        };

        let summary = serde_json::to_value(ContentNoticeSummaryData::from(anonymous)).unwrap();
        let submitter = serde_json::to_value(SubmitterData::from(&submitter)).unwrap();

        assert!(summary.get("submitterName").is_none(), "{summary}");
        assert!(summary.get("submitterEmail").is_none(), "{summary}");
        assert_eq!(json!({ "language": "de" }), submitter);
    }

    mod details {
        use super::super::*;
        use content_notice_core::{
            additional_url::{AdditionalUrl, AdditionalUrls},
            content_notice::{ContentNotice, NewContentNotice},
            content_notice_target::{
                ListingSourceSnapshot, ProductListingSnapshot, ProductListingTitleSnapshot,
            },
            good_faith_statement_version::GoodFaithStatementVersion,
            notice_explanation::NoticeExplanation,
            reason_category::ReasonCategory,
            submitter::{SubmitterEmail, SubmitterName},
            submitter_role::SubmitterRole,
        };
        use content_notice_core::{
            content_notice_decision::ContentNoticeRemovalEffect,
            content_notice_state::ContentNoticeState, rejection_reason::RejectionReason,
        };
        use content_notice_service::{
            ports::ContentNoticeStorageVersion,
            use_cases::queries::get_admin_content_notice::{
                ContentNoticeEmailStatus, ListingSourceListingJobView,
            },
        };
        use listing_source_core::{ListingSourceName, ListingSourceSlugId};
        use localization::Language;
        use product_listing_core::listing_lifecycle::ListingLifecycle;
        use serde_json::{Value, json};
        use time::macros::datetime;
        use url::Url;

        fn details(
            target: ContentNoticeTarget,
            current_target: CurrentContentNoticeTarget,
        ) -> AdminContentNoticeDetails {
            let listing_target = target.product_listing_id().is_some();
            let notice = ContentNotice::submit(NewContentNotice {
                id: ContentNoticeId::new(),
                target,
                target_snapshot: TargetSnapshot {
                    listing_source: ListingSourceSnapshot {
                        name: ListingSourceName::try_from("Antik Shop").unwrap(),
                        url: Some(Url::parse("https://antik.example/").unwrap()),
                        partner: false,
                    },
                    product_listing: listing_target.then(|| ProductListingSnapshot {
                        title: Some(
                            ProductListingTitleSnapshot::try_from("Jugendstil-Vase").unwrap(),
                        ),
                        url: Url::parse("https://antik.example/vase").unwrap(),
                    }),
                },
                submitter_role: if listing_target {
                    SubmitterRole::RightsHolder
                } else {
                    SubmitterRole::Provider
                },
                reason_category: if listing_target {
                    ReasonCategory::RightsInfringement
                } else {
                    ReasonCategory::ProviderOptOut
                },
                explanation: listing_target
                    .then(|| NoticeExplanation::try_from("Das Foto ist meins.").unwrap()),
                additional_urls: AdditionalUrls::try_from(vec![
                    AdditionalUrl::try_from("https://photo.example/vase").unwrap(),
                ])
                .unwrap(),
                submitter: Submitter {
                    name: Some(SubmitterName::try_from("Erika Mustermann").unwrap()),
                    email: Some(SubmitterEmail::try_from("erika@antik.example").unwrap()),
                    language: Language::De,
                },
                good_faith_statement_version: GoodFaithStatementVersion::GoodFaithV1,
            })
            .unwrap();
            AdminContentNoticeDetails {
                notice: notice.into(),
                version: ContentNoticeStorageVersion::default(),
                created: datetime!(2026-11-13 10:44:18.123 UTC),
                updated: datetime!(2026-11-14 08:00 UTC),
                current_target,
                receipt: None,
                decision_email: None,
                removal: None,
            }
        }

        fn current_source() -> CurrentListingSource {
            CurrentListingSource {
                name: ListingSourceName::try_from("Antik Shop GmbH").unwrap(),
                lifecycle: ListingSourceLifecycle::Active,
                slug_id: ListingSourceSlugId::raw("antik-shop").unwrap(),
                ingestion_methods: vec![ListingIngestionMethod::WebCrawl],
                partner: true,
            }
        }

        fn serialize(details: AdminContentNoticeDetails) -> Value {
            serde_json::to_value(AdminContentNoticeDetailsData::from(details)).unwrap()
        }

        #[test]
        fn should_serialize_product_listing_notice_with_snapshot_and_current_target() {
            let listing_source_id = ListingSourceId::new();
            let product_listing_id = ProductListingId::new();
            let details = details(
                ContentNoticeTarget::ProductListing {
                    product_listing_id,
                    listing_source_id,
                },
                CurrentContentNoticeTarget {
                    listing_source: Some(current_source()),
                    product_listing: Some(CurrentProductListing {
                        lifecycle: ListingLifecycle::Withdrawn,
                    }),
                },
            );
            let id = details.notice.id;

            assert_eq!(
                json!({
                    "contentNoticeId": id.to_string(),
                    "state": "SUBMITTED",
                    "created": "2026-11-13T10:44:18.123Z",
                    "updated": "2026-11-14T08:00:00Z",
                    "version": 1,
                    "target": {
                        "type": "PRODUCT_LISTING",
                        "listingSourceId": listing_source_id.to_string(),
                        "productListingId": product_listing_id.to_string(),
                    },
                    "targetSnapshot": {
                        "listingSourceName": "Antik Shop",
                        "listingSourceUrl": "https://antik.example/",
                        "partner": false,
                        "productListingTitle": "Jugendstil-Vase",
                        "productListingUrl": "https://antik.example/vase",
                    },
                    "currentTarget": {
                        "listingSource": {
                            "exists": true,
                            "name": "Antik Shop GmbH",
                            "lifecycle": "ACTIVE",
                            "slugId": "antik-shop",
                            "ingestionMethods": ["WEB_CRAWL"],
                            "partner": true,
                        },
                        "productListing": {"exists": true, "lifecycle": "WITHDRAWN"},
                    },
                    "submitterRole": "RIGHTS_HOLDER",
                    "reasonCategory": "RIGHTS_INFRINGEMENT",
                    "explanation": "Das Foto ist meins.",
                    "additionalUrls": ["https://photo.example/vase"],
                    "submitter": {
                        "name": "Erika Mustermann",
                        "email": "erika@antik.example",
                        "language": "de",
                    },
                    "goodFaithStatement": "GOOD_FAITH_V1",
                }),
                serialize(details)
            );
        }

        #[test]
        fn should_serialize_the_receipt_delivery_with_its_time_only_once_delivered() {
            let receipt = |status, attempts, delivered_at| {
                let mut details = details(
                    ContentNoticeTarget::ListingSource {
                        listing_source_id: ListingSourceId::new(),
                    },
                    CurrentContentNoticeTarget {
                        listing_source: None,
                        product_listing: None,
                    },
                );
                details.receipt = Some(ContentNoticeEmailDelivery {
                    status,
                    attempts,
                    delivered_at,
                });
                serialize(details)["receipt"].clone()
            };

            assert_eq!(
                json!({"status": "PENDING", "attempts": 0}),
                receipt(ContentNoticeEmailStatus::Pending, 0, None)
            );
            assert_eq!(
                json!({
                    "status": "DELIVERED",
                    "attempts": 1,
                    "deliveredAt": "2026-11-13T10:44:20.5Z",
                }),
                receipt(
                    ContentNoticeEmailStatus::Delivered,
                    1,
                    Some(datetime!(2026-11-13 10:44:20.5 UTC))
                )
            );
            assert_eq!(
                json!({"status": "FAILED", "attempts": 5}),
                receipt(ContentNoticeEmailStatus::Failed, 5, None)
            );
        }

        #[test]
        fn should_omit_absent_explanation_listing_fields_and_values_of_gone_targets() {
            let source_notice = serialize(details(
                ContentNoticeTarget::ListingSource {
                    listing_source_id: ListingSourceId::new(),
                },
                CurrentContentNoticeTarget {
                    listing_source: None,
                    product_listing: None,
                },
            ));
            let gone_listing = serialize(details(
                ContentNoticeTarget::ProductListing {
                    product_listing_id: ProductListingId::new(),
                    listing_source_id: ListingSourceId::new(),
                },
                CurrentContentNoticeTarget {
                    listing_source: None,
                    product_listing: None,
                },
            ));

            assert!(source_notice.get("explanation").is_none());
            assert_eq!(
                json!({
                    "listingSourceName": "Antik Shop",
                    "listingSourceUrl": "https://antik.example/",
                    "partner": false,
                }),
                source_notice["targetSnapshot"]
            );
            assert_eq!(
                json!({"listingSource": {"exists": false}}),
                source_notice["currentTarget"]
            );
            assert_eq!(
                json!({
                    "listingSource": {"exists": false},
                    "productListing": {"exists": false},
                }),
                gone_listing["currentTarget"]
            );
        }
        fn decided(
            outcome: ContentNoticeDecisionOutcome,
            state: ContentNoticeState,
        ) -> AdminContentNoticeDetails {
            let mut details = details(
                ContentNoticeTarget::ListingSource {
                    listing_source_id: ListingSourceId::new(),
                },
                CurrentContentNoticeTarget {
                    listing_source: Some(current_source()),
                    product_listing: None,
                },
            );
            details.notice.state = state;
            details.notice.decision = Some(ContentNoticeDecision {
                outcome,
                decided_at: datetime!(2026-12-16 09:15:30.25 UTC),
                decided_by: UserId::new(),
            });
            details.decision_email = Some(ContentNoticeEmailDelivery {
                status: ContentNoticeEmailStatus::Pending,
                attempts: 0,
                delivered_at: None,
            });
            details
        }

        #[test]
        fn should_serialize_an_approval_with_its_removal_and_the_progress_of_its_listing_job() {
            let mut approved = decided(
                ContentNoticeDecisionOutcome::Approved {
                    effect: ContentNoticeRemovalEffect::Removed,
                },
                ContentNoticeState::Approved,
            );
            approved.removal = Some(ContentNoticeRemovalStatus {
                in_force: true,
                listing_job: Some(ListingSourceListingJobView {
                    scheduled: datetime!(2026-12-16 09:15:30.25 UTC),
                    total: Some(120),
                    processed: 40,
                    changed: 38,
                    failed_attempts: 0,
                    completed: None,
                }),
            });
            let decided_by = approved.notice.decision.as_ref().unwrap().decided_by;

            let data = serialize(approved);

            assert_eq!(json!("APPROVED"), data["state"]);
            assert_eq!(
                json!({
                    "outcome": "APPROVED",
                    "decidedAt": "2026-12-16T09:15:30.25Z",
                    "decidedBy": decided_by.to_string(),
                    "removalEffect": "REMOVED",
                }),
                data["decision"]
            );
            assert_eq!(
                json!({"status": "PENDING", "attempts": 0}),
                data["decisionEmail"]
            );
            assert_eq!(
                json!({
                    "inForce": true,
                    "listingJob": {
                        "action": "WITHDRAW_LISTINGS",
                        "state": "RUNNING",
                        "processed": 40,
                        "changed": 38,
                        "total": 120,
                        "failedAttempts": 0,
                        "scheduledAt": "2026-12-16T09:15:30.25Z",
                    },
                }),
                data["removal"]
            );
        }

        #[test]
        fn should_serialize_a_rejection_with_its_reason_and_without_a_removal() {
            let data = serialize(decided(
                ContentNoticeDecisionOutcome::Rejected {
                    reason: RejectionReason::try_from("Das Foto ist gemeinfrei.\nEs bleibt.")
                        .unwrap(),
                },
                ContentNoticeState::Rejected,
            ));

            assert_eq!(json!("REJECTED"), data["decision"]["outcome"]);
            assert_eq!(
                json!("Das Foto ist gemeinfrei.\nEs bleibt."),
                data["decision"]["rejectionReason"]
            );
            assert!(data["decision"].get("removalEffect").is_none(), "{data}");
            assert!(data.get("removal").is_none(), "{data}");
        }

        #[test]
        fn should_omit_decision_fields_of_an_undecided_notice() {
            let data = serialize(details(
                ContentNoticeTarget::ListingSource {
                    listing_source_id: ListingSourceId::new(),
                },
                CurrentContentNoticeTarget {
                    listing_source: None,
                    product_listing: None,
                },
            ));

            for field in ["decision", "decisionEmail", "removal"] {
                assert!(data.get(field).is_none(), "{field}: {data}");
            }
        }

        #[test]
        fn should_answer_a_decision_with_the_state_version_and_decision() {
            let content_notice_id = ContentNoticeId::new();
            let decided_by = UserId::new();

            let data =
                serde_json::to_value(DecidedContentNoticeData::from(DecideContentNoticeResult {
                    content_notice_id,
                    state: ContentNoticeState::Approved,
                    version: ContentNoticeStorageVersion::INITIAL.next(),
                    decision: ContentNoticeDecision {
                        outcome: ContentNoticeDecisionOutcome::Approved {
                            effect: ContentNoticeRemovalEffect::TargetNotFound,
                        },
                        decided_at: datetime!(2026-12-16 09:15 UTC),
                        decided_by,
                    },
                }))
                .unwrap();

            assert_eq!(
                json!({
                    "contentNoticeId": content_notice_id.to_string(),
                    "state": "APPROVED",
                    "version": 2,
                    "decision": {
                        "outcome": "APPROVED",
                        "decidedAt": "2026-12-16T09:15:00Z",
                        "decidedBy": decided_by.to_string(),
                        "removalEffect": "TARGET_NOT_FOUND",
                    },
                }),
                data
            );
        }
    }
}
