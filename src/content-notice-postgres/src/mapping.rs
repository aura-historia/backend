use content_notice_core::{
    additional_url::{AdditionalUrl, AdditionalUrlError, AdditionalUrls, AdditionalUrlsError},
    bounded_text::BoundedTextError,
    content_notice::{ContentNotice, ContentNoticeInvariantError, RehydratedContentNoticeState},
    content_notice_decision::{
        ContentNoticeDecision, ContentNoticeDecisionOutcome, ContentNoticeRemovalEffect,
    },
    content_notice_id::ContentNoticeId,
    content_notice_state::ContentNoticeState,
    content_notice_target::{
        ContentNoticeTarget, ContentNoticeTargetType, ListingSourceSnapshot,
        ProductListingSnapshot, ProductListingTitleSnapshot, TargetSnapshot,
    },
    good_faith_statement_version::GoodFaithStatementVersion,
    notice_explanation::NoticeExplanation,
    reason_category::ReasonCategory,
    rejection_reason::RejectionReason,
    submitter::{Submitter, SubmitterEmail, SubmitterEmailError, SubmitterName},
    submitter_role::SubmitterRole,
};
use content_notice_service::ports::{ContentNoticeStorageVersion, VersionedContentNotice};
use content_notice_service::use_cases::queries::list_admin_content_notices::ContentNoticeSummary;
use domain_primitives::{object_id::ObjectIdError, versioned::Versioned};
use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceNameError};
use localization::Language;
use product_listing_core::product_listing_id::ProductListingId;
use sqlx::types::time::OffsetDateTime;
use url::Url;
use user_core::user_id::UserId;

pub(crate) const CONTENT_NOTICE_COLUMNS: &str = "content_notice_id, target_type, listing_source_id, product_listing_id, listing_source_name, listing_source_url, listing_source_partner, product_listing_title, product_listing_url, submitter_role, reason_category, explanation, additional_urls, submitter_name, submitter_email, submitter_language, good_faith_statement_version, business_state, decided_at, decided_by, decision_effect, rejection_reason, version";

#[derive(sqlx::FromRow)]
pub(crate) struct ContentNoticeRow {
    content_notice_id: uuid::Uuid,
    target_type: String,
    listing_source_id: uuid::Uuid,
    product_listing_id: Option<uuid::Uuid>,
    listing_source_name: String,
    listing_source_url: Option<String>,
    listing_source_partner: bool,
    product_listing_title: Option<String>,
    product_listing_url: Option<String>,
    submitter_role: String,
    reason_category: String,
    explanation: Option<String>,
    additional_urls: Vec<String>,
    submitter_name: Option<String>,
    submitter_email: Option<String>,
    submitter_language: String,
    good_faith_statement_version: String,
    business_state: String,
    decided_at: Option<OffsetDateTime>,
    decided_by: Option<uuid::Uuid>,
    decision_effect: Option<String>,
    rejection_reason: Option<String>,
    version: i64,
}

pub(crate) const CONTENT_NOTICE_SUMMARY_COLUMNS: &str = "content_notice_id, target_type, listing_source_id, product_listing_id, listing_source_name, listing_source_partner, product_listing_title, submitter_role, reason_category, submitter_name, submitter_email, business_state, created";

#[derive(sqlx::FromRow)]
pub(crate) struct ContentNoticeSummaryRow {
    content_notice_id: uuid::Uuid,
    target_type: String,
    listing_source_id: uuid::Uuid,
    product_listing_id: Option<uuid::Uuid>,
    listing_source_name: String,
    listing_source_partner: bool,
    product_listing_title: Option<String>,
    submitter_role: String,
    reason_category: String,
    submitter_name: Option<String>,
    submitter_email: Option<String>,
    business_state: String,
    created: OffsetDateTime,
}

/// Why a stored row is not a valid notice. Variants never carry the stored values, which can
/// be personal data.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MappingError {
    #[error("invalid ContentNotice ID persisted")]
    ContentNoticeId(#[source] ObjectIdError),
    #[error("invalid target ListingSource ID persisted")]
    ListingSourceId(#[source] ObjectIdError),
    #[error("invalid target ProductListing ID persisted")]
    ProductListingId(#[source] ObjectIdError),
    #[error("invalid content notice target persisted")]
    Target,
    #[error("invalid listing source name snapshot persisted")]
    ListingSourceName(#[source] ListingSourceNameError),
    #[error("invalid listing source URL snapshot persisted")]
    ListingSourceUrl(#[source] url::ParseError),
    #[error("invalid product listing title snapshot persisted")]
    ProductListingTitle(#[source] BoundedTextError),
    #[error("invalid product listing URL snapshot persisted")]
    ProductListingUrl(#[source] url::ParseError),
    #[error("invalid submitter role persisted")]
    SubmitterRole,
    #[error("invalid reason category persisted")]
    ReasonCategory,
    #[error("invalid explanation persisted")]
    Explanation(#[source] BoundedTextError),
    #[error("invalid additional URL persisted")]
    AdditionalUrl(#[source] AdditionalUrlError),
    #[error("invalid additional URL list persisted")]
    AdditionalUrls(#[source] AdditionalUrlsError),
    #[error("invalid submitter name persisted")]
    SubmitterName(#[source] BoundedTextError),
    #[error("invalid submitter email persisted")]
    SubmitterEmail(#[source] SubmitterEmailError),
    #[error("invalid submitter language persisted")]
    SubmitterLanguage,
    #[error("invalid good-faith statement version persisted")]
    GoodFaithStatementVersion,
    #[error("invalid content notice state persisted")]
    State,
    #[error("invalid content notice decision persisted")]
    Decision,
    #[error("invalid deciding administrator persisted")]
    DecidedBy(#[source] ObjectIdError),
    #[error("invalid rejection reason persisted")]
    RejectionReason(#[source] BoundedTextError),
    #[error("invalid content notice version persisted")]
    Version,
    #[error("persisted content notice breaks an invariant")]
    Invariant(#[source] ContentNoticeInvariantError),
}

pub(crate) fn content_notice(
    row: ContentNoticeRow,
) -> Result<VersionedContentNotice, MappingError> {
    let version =
        ContentNoticeStorageVersion::try_from(row.version).map_err(|_| MappingError::Version)?;
    let target = target(
        &row.target_type,
        row.listing_source_id,
        row.product_listing_id,
    )?;
    let target_snapshot = target_snapshot(&row)?;
    let notice = ContentNotice::rehydrate(RehydratedContentNoticeState {
        id: ContentNoticeId::try_from(row.content_notice_id)
            .map_err(MappingError::ContentNoticeId)?,
        target,
        target_snapshot,
        submitter_role: SubmitterRole::from_code(&row.submitter_role)
            .ok_or(MappingError::SubmitterRole)?,
        reason_category: ReasonCategory::from_code(&row.reason_category)
            .ok_or(MappingError::ReasonCategory)?,
        explanation: row
            .explanation
            .map(NoticeExplanation::try_from)
            .transpose()
            .map_err(MappingError::Explanation)?,
        additional_urls: additional_urls(row.additional_urls)?,
        submitter: Submitter {
            name: submitter_name(row.submitter_name)?,
            email: submitter_email(row.submitter_email)?,
            language: Language::from_code(&row.submitter_language)
                .ok_or(MappingError::SubmitterLanguage)?,
        },
        good_faith_statement_version: GoodFaithStatementVersion::from_code(
            &row.good_faith_statement_version,
        )
        .ok_or(MappingError::GoodFaithStatementVersion)?,
        state: ContentNoticeState::from_code(&row.business_state).ok_or(MappingError::State)?,
        decision: decision(
            row.decided_at,
            row.decided_by,
            row.decision_effect,
            row.rejection_reason,
        )?,
    })
    .map_err(MappingError::Invariant)?;
    Ok(Versioned::new(notice, version))
}

/// The stored decision: none while all decision columns are empty, otherwise the time, the
/// administrator and exactly one of the removal effect (approval) or the reason (rejection).
fn decision(
    decided_at: Option<OffsetDateTime>,
    decided_by: Option<uuid::Uuid>,
    effect: Option<String>,
    reason: Option<String>,
) -> Result<Option<ContentNoticeDecision>, MappingError> {
    let (decided_at, decided_by) = match (decided_at, decided_by) {
        (None, None) if effect.is_none() && reason.is_none() => return Ok(None),
        (Some(decided_at), Some(decided_by)) => (decided_at, decided_by),
        _ => return Err(MappingError::Decision),
    };
    let outcome = match (effect, reason) {
        (Some(effect), None) => ContentNoticeDecisionOutcome::Approved {
            effect: ContentNoticeRemovalEffect::from_code(&effect).ok_or(MappingError::Decision)?,
        },
        (None, Some(reason)) => ContentNoticeDecisionOutcome::Rejected {
            reason: RejectionReason::try_from(reason).map_err(MappingError::RejectionReason)?,
        },
        _ => return Err(MappingError::Decision),
    };
    Ok(Some(ContentNoticeDecision {
        outcome,
        decided_at,
        decided_by: UserId::try_from(decided_by).map_err(MappingError::DecidedBy)?,
    }))
}

pub(crate) fn target(
    target_type: &str,
    listing_source_id: uuid::Uuid,
    product_listing_id: Option<uuid::Uuid>,
) -> Result<ContentNoticeTarget, MappingError> {
    let listing_source_id =
        ListingSourceId::try_from(listing_source_id).map_err(MappingError::ListingSourceId)?;
    match (
        ContentNoticeTargetType::from_code(target_type),
        product_listing_id,
    ) {
        (Some(ContentNoticeTargetType::ListingSource), None) => {
            Ok(ContentNoticeTarget::ListingSource { listing_source_id })
        }
        (Some(ContentNoticeTargetType::ProductListing), Some(product_listing_id)) => {
            Ok(ContentNoticeTarget::ProductListing {
                product_listing_id: ProductListingId::try_from(product_listing_id)
                    .map_err(MappingError::ProductListingId)?,
                listing_source_id,
            })
        }
        _ => Err(MappingError::Target),
    }
}

pub(crate) fn content_notice_summary(
    row: ContentNoticeSummaryRow,
) -> Result<ContentNoticeSummary, MappingError> {
    let target = target(
        &row.target_type,
        row.listing_source_id,
        row.product_listing_id,
    )?;
    let product_listing_title = row
        .product_listing_title
        .map(ProductListingTitleSnapshot::try_from)
        .transpose()
        .map_err(MappingError::ProductListingTitle)?;
    if product_listing_title.is_some() && target.product_listing_id().is_none() {
        return Err(MappingError::Target);
    }
    Ok(ContentNoticeSummary {
        id: ContentNoticeId::try_from(row.content_notice_id)
            .map_err(MappingError::ContentNoticeId)?,
        state: ContentNoticeState::from_code(&row.business_state).ok_or(MappingError::State)?,
        created: row.created,
        target,
        listing_source_name: ListingSourceName::try_from(row.listing_source_name.as_str())
            .map_err(MappingError::ListingSourceName)?,
        product_listing_title,
        listing_source_partner: row.listing_source_partner,
        submitter_role: SubmitterRole::from_code(&row.submitter_role)
            .ok_or(MappingError::SubmitterRole)?,
        reason_category: ReasonCategory::from_code(&row.reason_category)
            .ok_or(MappingError::ReasonCategory)?,
        submitter_name: submitter_name(row.submitter_name)?,
        submitter_email: submitter_email(row.submitter_email)?,
    })
}

fn submitter_name(value: Option<String>) -> Result<Option<SubmitterName>, MappingError> {
    value
        .map(SubmitterName::try_from)
        .transpose()
        .map_err(MappingError::SubmitterName)
}

fn submitter_email(value: Option<String>) -> Result<Option<SubmitterEmail>, MappingError> {
    value
        .map(SubmitterEmail::try_from)
        .transpose()
        .map_err(MappingError::SubmitterEmail)
}

fn target_snapshot(row: &ContentNoticeRow) -> Result<TargetSnapshot, MappingError> {
    let listing_source = ListingSourceSnapshot {
        name: ListingSourceName::try_from(row.listing_source_name.as_str())
            .map_err(MappingError::ListingSourceName)?,
        url: row
            .listing_source_url
            .as_deref()
            .map(Url::parse)
            .transpose()
            .map_err(MappingError::ListingSourceUrl)?,
        partner: row.listing_source_partner,
    };
    let product_listing = match (&row.product_listing_url, &row.product_listing_title) {
        (Some(url), title) => Some(ProductListingSnapshot {
            title: title
                .as_deref()
                .map(ProductListingTitleSnapshot::try_from)
                .transpose()
                .map_err(MappingError::ProductListingTitle)?,
            url: Url::parse(url).map_err(MappingError::ProductListingUrl)?,
        }),
        (None, None) => None,
        (None, Some(_)) => return Err(MappingError::Target),
    };
    Ok(TargetSnapshot {
        listing_source,
        product_listing,
    })
}

fn additional_urls(values: Vec<String>) -> Result<AdditionalUrls, MappingError> {
    values
        .into_iter()
        .map(AdditionalUrl::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(MappingError::AdditionalUrl)?
        .try_into()
        .map_err(MappingError::AdditionalUrls)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECIDED_AT: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;

    fn admin() -> uuid::Uuid {
        UserId::new().into_uuid()
    }

    #[test]
    fn should_map_no_decision_an_approval_and_a_rejection() -> Result<(), MappingError> {
        let by = admin();

        assert_eq!(None, decision(None, None, None, None)?);
        assert_eq!(
            Some(ContentNoticeDecisionOutcome::Approved {
                effect: ContentNoticeRemovalEffect::AlreadyRemoved,
            }),
            decision(
                Some(DECIDED_AT),
                Some(by),
                Some("ALREADY_REMOVED".to_owned()),
                None
            )?
            .map(|decision| decision.outcome)
        );
        let rejection = decision(Some(DECIDED_AT), Some(by), None, Some("Lawful".to_owned()))?
            .ok_or(MappingError::Decision)?;
        assert_eq!(DECIDED_AT, rejection.decided_at);
        assert_eq!(by, rejection.decided_by.into_uuid());
        assert!(matches!(
            rejection.outcome,
            ContentNoticeDecisionOutcome::Rejected { reason } if reason.as_str() == "Lawful"
        ));
        Ok(())
    }

    #[test]
    fn should_fail_closed_on_an_inconsistent_or_invalid_stored_decision() {
        let by = admin();
        let effect = || Some("REMOVED".to_owned());
        let reason = || Some("Lawful".to_owned());
        for (decided_at, decided_by, effect, reason) in [
            (None, None, effect(), None),
            (None, None, None, reason()),
            (Some(DECIDED_AT), None, effect(), None),
            (None, Some(by), effect(), None),
            (Some(DECIDED_AT), Some(by), None, None),
            (Some(DECIDED_AT), Some(by), effect(), reason()),
            (Some(DECIDED_AT), Some(by), Some("removed".to_owned()), None),
        ] {
            assert!(matches!(
                decision(decided_at, decided_by, effect, reason),
                Err(MappingError::Decision)
            ));
        }
        assert!(matches!(
            decision(Some(DECIDED_AT), Some(by), None, Some(" ".to_owned())),
            Err(MappingError::RejectionReason(_))
        ));
        assert!(matches!(
            decision(Some(DECIDED_AT), Some(uuid::Uuid::nil()), effect(), None),
            Err(MappingError::DecidedBy(_))
        ));
    }
}
