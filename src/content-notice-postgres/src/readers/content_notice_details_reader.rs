use crate::mapping::{CONTENT_NOTICE_COLUMNS, ContentNoticeRow, MappingError, content_notice};
use crate::sql_error::is_temporary;
use application::error::box_error;
use content_notice_core::content_notice_id::ContentNoticeId;
use content_notice_core::{
    content_notice::ContentNotice, content_notice_state::ContentNoticeState,
    content_notice_target::ContentNoticeTarget,
};
use content_notice_service::{
    ports::{
        ContentNoticeDetailsReadError, ContentNoticeDetailsReader,
        ContentNoticeDetailsReaderFactory,
    },
    use_cases::queries::get_admin_content_notice::{
        AdminContentNoticeDetails, ContentNoticeEmailDelivery, ContentNoticeEmailStatus,
        ContentNoticeRemovalStatus, CurrentContentNoticeTarget, CurrentListingSource,
        CurrentProductListing, ListingSourceListingJobView,
    },
};
use domain_primitives::versioned::Versioned;
use listing_source_core::{
    InvalidListingIngestionMethod, InvalidListingSourceSlug, ListingIngestionMethod,
    ListingSourceLifecycle, ListingSourceName, ListingSourceNameError, ListingSourceSlugId,
};
use notification_core::external_email::{ExternalEmailOrigin, ExternalEmailTemplate};
use platform_postgres::SqlxTransaction;
use product_listing_core::listing_lifecycle::ListingLifecycle;
use sqlx::{AssertSqlSafe, PgConnection};
use time::OffsetDateTime;

/// One statement over constant SQL: the notice, joined to its target as it is now, to the job
/// that brings a withdrawn source's listings in line, and to the deliveries of its receipt and
/// decision emails. The joins are left joins because a notice has no foreign keys and outlives
/// its target, and because its emails may be missing. The partner flag follows the public listing
/// source details: the operator party holds an ACTIVE partnership. An email is found by its
/// origin, which is unique per template, and a notice is decided once, so it has at most one
/// decision email (`docs/arch.md` allows readers this SQL coupling to the notification and
/// listing contexts' tables).
fn details_sql() -> String {
    format!(
        "WITH notice AS (SELECT {CONTENT_NOTICE_COLUMNS}, created, updated FROM content_notices WHERE content_notice_id = $1) \
         SELECT notice.*, \
         s.listing_source_id IS NOT NULL AS current_listing_source_exists, \
         s.name AS current_listing_source_name, \
         s.lifecycle AS current_listing_source_lifecycle, \
         s.listing_source_slug_id AS current_listing_source_slug_id, \
         ARRAY(SELECT m.ingestion_method FROM listing_source_ingestion_methods m WHERE m.listing_source_id = s.listing_source_id ORDER BY m.ingestion_method) AS current_ingestion_methods, \
         EXISTS (SELECT 1 FROM partnerships operator_partnership WHERE operator_partnership.party_id = s.operator_party_id AND operator_partnership.business_state = 'ACTIVE') AS current_listing_source_partner, \
         p.lifecycle AS current_product_listing_lifecycle, \
         COALESCE(s.withdrawal_reason = 'CONTENT_NOTICE' AND s.withdrawal_content_notice_id = notice.content_notice_id, false) AS listing_source_withdrawn_for_notice, \
         COALESCE(p.takedown_reason = 'CONTENT_NOTICE' AND p.takedown_content_notice_id = notice.content_notice_id, false) AS product_listing_taken_down_for_notice, \
         j.scheduled AS job_scheduled, j.total AS job_total, j.processed AS job_processed, \
         j.changed AS job_changed, j.failed_attempts AS job_failed_attempts, j.completed AS job_completed, \
         receipt.external_email_message_id IS NOT NULL AS receipt_exists, \
         receipt.status AS receipt_status, \
         receipt.attempt_count AS receipt_attempts, \
         receipt.delivered_at AS receipt_delivered_at, \
         decision_email.external_email_message_id IS NOT NULL AS decision_email_exists, \
         decision_email.status AS decision_email_status, \
         decision_email.attempt_count AS decision_email_attempts, \
         decision_email.delivered_at AS decision_email_delivered_at \
         FROM notice \
         LEFT JOIN listing_sources s ON s.listing_source_id = notice.listing_source_id \
         LEFT JOIN product_listings p ON p.product_listing_id = notice.product_listing_id \
         LEFT JOIN listing_source_listing_jobs j ON j.listing_source_id = s.listing_source_id \
         LEFT JOIN LATERAL (SELECT m.external_email_message_id, d.status, d.attempt_count, d.delivered_at \
             FROM external_email_messages m \
             LEFT JOIN notification_deliveries d ON d.external_email_message_id = m.external_email_message_id \
             WHERE m.origin_type = $2 AND m.origin_id = notice.content_notice_id AND m.template = $3) receipt ON true \
         LEFT JOIN LATERAL (SELECT m.external_email_message_id, d.status, d.attempt_count, d.delivered_at \
             FROM external_email_messages m \
             LEFT JOIN notification_deliveries d ON d.external_email_message_id = m.external_email_message_id \
             WHERE m.origin_type = $2 AND m.origin_id = notice.content_notice_id AND m.template = ANY($4)) decision_email ON true"
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxContentNoticeDetailsReaderFactory;

impl SqlxContentNoticeDetailsReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

struct Reader<'tx> {
    connection: &'tx mut PgConnection,
}

impl ContentNoticeDetailsReaderFactory<SqlxTransaction> for SqlxContentNoticeDetailsReaderFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ContentNoticeDetailsReader + 'tx {
        Reader {
            connection: tx.connection(),
        }
    }
}

#[derive(sqlx::FromRow)]
struct ContentNoticeDetailsRow {
    #[sqlx(flatten)]
    notice: ContentNoticeRow,
    created: OffsetDateTime,
    updated: OffsetDateTime,
    current_listing_source_exists: bool,
    current_listing_source_name: Option<String>,
    current_listing_source_lifecycle: Option<String>,
    current_listing_source_slug_id: Option<String>,
    current_ingestion_methods: Vec<String>,
    current_listing_source_partner: bool,
    current_product_listing_lifecycle: Option<String>,
    listing_source_withdrawn_for_notice: bool,
    product_listing_taken_down_for_notice: bool,
    #[sqlx(flatten)]
    job: ListingJobRow,
    receipt_exists: bool,
    receipt_status: Option<String>,
    receipt_attempts: Option<i32>,
    receipt_delivered_at: Option<OffsetDateTime>,
    decision_email_exists: bool,
    decision_email_status: Option<String>,
    decision_email_attempts: Option<i32>,
    decision_email_delivered_at: Option<OffsetDateTime>,
}

/// The listing job of the notice's listing source, all `None` when it has none.
#[derive(sqlx::FromRow)]
struct ListingJobRow {
    job_scheduled: Option<OffsetDateTime>,
    job_total: Option<i64>,
    job_processed: Option<i64>,
    job_changed: Option<i64>,
    job_failed_attempts: Option<i32>,
    job_completed: Option<OffsetDateTime>,
}

/// Why a joined row is not a valid detail view. Variants never carry the stored values.
#[derive(Debug, thiserror::Error)]
enum DetailsMappingError {
    #[error("invalid persisted content notice")]
    Notice(#[source] MappingError),
    #[error("current listing source row is incomplete")]
    IncompleteListingSource,
    #[error("invalid current ListingSource lifecycle persisted")]
    ListingSourceLifecycle,
    #[error("invalid listing job progress persisted")]
    ListingJob,
    #[error("invalid current ListingSource name persisted")]
    ListingSourceName(#[source] ListingSourceNameError),
    #[error("invalid current ListingSource slug persisted")]
    ListingSourceSlug(#[source] InvalidListingSourceSlug),
    #[error("invalid current ListingSource ingestion method persisted")]
    IngestionMethod(#[source] InvalidListingIngestionMethod),
    #[error("invalid current ProductListing lifecycle persisted")]
    Lifecycle,
    #[error("email message to the notifier has no delivery")]
    EmailWithoutDelivery,
    #[error("invalid email delivery status persisted")]
    EmailStatus,
    #[error("invalid email delivery attempt count persisted")]
    EmailAttempts,
    #[error("email delivery time does not match its status")]
    EmailDeliveredAt,
}

#[async_trait::async_trait]
impl ContentNoticeDetailsReader for Reader<'_> {
    async fn find_by_id(
        &mut self,
        content_notice_id: ContentNoticeId,
    ) -> Result<Option<AdminContentNoticeDetails>, ContentNoticeDetailsReadError> {
        let origin = ExternalEmailOrigin::ContentNotice(content_notice_id);
        sqlx::query_as::<_, ContentNoticeDetailsRow>(AssertSqlSafe(details_sql()))
            .bind(content_notice_id.into_uuid())
            .bind(origin.origin_type())
            .bind(ExternalEmailTemplate::ContentNoticeReceipt.as_str())
            .bind(
                [
                    ExternalEmailTemplate::ContentNoticeApproved,
                    ExternalEmailTemplate::ContentNoticeRejected,
                ]
                .map(ExternalEmailTemplate::as_str),
            )
            .fetch_optional(&mut *self.connection)
            .await
            .map_err(|source| {
                if is_temporary(&source) {
                    ContentNoticeDetailsReadError::TemporarilyUnavailable {
                        source: box_error(source),
                    }
                } else {
                    ContentNoticeDetailsReadError::InvalidReadModel {
                        source: box_error(source),
                    }
                }
            })?
            .map(details)
            .transpose()
            .map_err(|source| ContentNoticeDetailsReadError::InvalidReadModel {
                source: box_error(source),
            })
    }
}

fn details(row: ContentNoticeDetailsRow) -> Result<AdminContentNoticeDetails, DetailsMappingError> {
    let Versioned {
        value: notice,
        version,
    } = content_notice(row.notice).map_err(DetailsMappingError::Notice)?;
    let listing_source = row
        .current_listing_source_exists
        .then(|| {
            current_listing_source(
                row.current_listing_source_name,
                row.current_listing_source_lifecycle,
                row.current_listing_source_slug_id,
                row.current_ingestion_methods,
                row.current_listing_source_partner,
            )
        })
        .transpose()?;
    let product_listing = current_product_listing(row.current_product_listing_lifecycle)?;
    let receipt = row
        .receipt_exists
        .then(|| {
            email_delivery(
                row.receipt_status,
                row.receipt_attempts,
                row.receipt_delivered_at,
            )
        })
        .transpose()?;
    let decision_email = row
        .decision_email_exists
        .then(|| {
            email_delivery(
                row.decision_email_status,
                row.decision_email_attempts,
                row.decision_email_delivered_at,
            )
        })
        .transpose()?;
    let removal = removal_status(
        &notice,
        row.listing_source_withdrawn_for_notice,
        row.product_listing_taken_down_for_notice,
        row.job,
    )?;
    Ok(AdminContentNoticeDetails {
        notice: notice.into(),
        version,
        created: row.created,
        updated: row.updated,
        current_target: CurrentContentNoticeTarget {
            listing_source,
            product_listing,
        },
        receipt,
        decision_email,
        removal,
    })
}

/// The removal status of an approved notice: in force while its target is withdrawn or taken
/// down for this notice, with the listing job of a source withdrawn for it.
fn removal_status(
    notice: &ContentNotice,
    listing_source_withdrawn_for_notice: bool,
    product_listing_taken_down_for_notice: bool,
    job: ListingJobRow,
) -> Result<Option<ContentNoticeRemovalStatus>, DetailsMappingError> {
    if notice.state() != ContentNoticeState::Approved {
        return Ok(None);
    }
    Ok(Some(match notice.target() {
        ContentNoticeTarget::ListingSource { .. } => ContentNoticeRemovalStatus {
            in_force: listing_source_withdrawn_for_notice,
            listing_job: if listing_source_withdrawn_for_notice {
                listing_job(job)?
            } else {
                None
            },
        },
        ContentNoticeTarget::ProductListing { .. } => ContentNoticeRemovalStatus {
            in_force: product_listing_taken_down_for_notice,
            listing_job: None,
        },
    }))
}

/// The job's progress, or `None` when the source has no job row.
fn listing_job(
    row: ListingJobRow,
) -> Result<Option<ListingSourceListingJobView>, DetailsMappingError> {
    let count = |value: Option<i64>| {
        value
            .map(u64::try_from)
            .transpose()
            .map_err(|_| DetailsMappingError::ListingJob)
    };
    let Some(scheduled) = row.job_scheduled else {
        return Ok(None);
    };
    let (Some(processed), Some(changed), Some(failed_attempts)) = (
        count(row.job_processed)?,
        count(row.job_changed)?,
        row.job_failed_attempts,
    ) else {
        return Err(DetailsMappingError::ListingJob);
    };
    Ok(Some(ListingSourceListingJobView {
        scheduled,
        total: count(row.job_total)?,
        processed,
        changed,
        failed_attempts: u32::try_from(failed_attempts)
            .map_err(|_| DetailsMappingError::ListingJob)?,
        completed: row.job_completed,
    }))
}

/// The delivery of an existing email message. Every message has exactly one delivery, which
/// carries a delivery time exactly when it is delivered.
fn email_delivery(
    status: Option<String>,
    attempts: Option<i32>,
    delivered_at: Option<OffsetDateTime>,
) -> Result<ContentNoticeEmailDelivery, DetailsMappingError> {
    let (Some(status), Some(attempts)) = (status, attempts) else {
        return Err(DetailsMappingError::EmailWithoutDelivery);
    };
    let status =
        ContentNoticeEmailStatus::from_code(&status).ok_or(DetailsMappingError::EmailStatus)?;
    if (status == ContentNoticeEmailStatus::Delivered) != delivered_at.is_some() {
        return Err(DetailsMappingError::EmailDeliveredAt);
    }
    Ok(ContentNoticeEmailDelivery {
        status,
        attempts: u32::try_from(attempts).map_err(|_| DetailsMappingError::EmailAttempts)?,
        delivered_at,
    })
}

fn current_product_listing(
    lifecycle: Option<String>,
) -> Result<Option<CurrentProductListing>, DetailsMappingError> {
    lifecycle
        .map(|lifecycle| {
            ListingLifecycle::from_code(&lifecycle)
                .map(|lifecycle| CurrentProductListing { lifecycle })
                .ok_or(DetailsMappingError::Lifecycle)
        })
        .transpose()
}

fn current_listing_source(
    name: Option<String>,
    lifecycle: Option<String>,
    slug_id: Option<String>,
    ingestion_methods: Vec<String>,
    partner: bool,
) -> Result<CurrentListingSource, DetailsMappingError> {
    let (Some(name), Some(lifecycle), Some(slug_id)) = (name, lifecycle, slug_id) else {
        return Err(DetailsMappingError::IncompleteListingSource);
    };
    Ok(CurrentListingSource {
        name: ListingSourceName::try_from(name).map_err(DetailsMappingError::ListingSourceName)?,
        lifecycle: ListingSourceLifecycle::from_code(&lifecycle)
            .ok_or(DetailsMappingError::ListingSourceLifecycle)?,
        slug_id: ListingSourceSlugId::raw(slug_id)
            .map_err(DetailsMappingError::ListingSourceSlug)?,
        ingestion_methods: ingestion_methods
            .iter()
            .map(|method| method.parse::<ListingIngestionMethod>())
            .collect::<Result<_, _>>()
            .map_err(DetailsMappingError::IngestionMethod)?,
        partner,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_fail_closed_on_invalid_current_listing_source_values() {
        assert!(matches!(
            current_listing_source(
                Some("Antik".into()),
                Some("ACTIVE".into()),
                None,
                Vec::new(),
                false
            ),
            Err(DetailsMappingError::IncompleteListingSource)
        ));
        assert!(matches!(
            current_listing_source(
                Some("Antik".into()),
                Some("ACTIVE".into()),
                Some("Not a slug".into()),
                Vec::new(),
                false
            ),
            Err(DetailsMappingError::ListingSourceSlug(_))
        ));
        assert!(matches!(
            current_listing_source(
                Some("Antik".into()),
                Some("ACTIVE".into()),
                Some("antik".into()),
                vec!["CARRIER_PIGEON".into()],
                false
            ),
            Err(DetailsMappingError::IngestionMethod(_))
        ));
        assert!(matches!(
            current_listing_source(
                Some("Antik".into()),
                Some("PAUSED".into()),
                Some("antik".into()),
                Vec::new(),
                false
            ),
            Err(DetailsMappingError::ListingSourceLifecycle)
        ));
    }

    #[test]
    fn should_map_current_lifecycle_and_fail_closed_on_an_unknown_one() {
        assert_eq!(
            Some(CurrentProductListing {
                lifecycle: ListingLifecycle::Withdrawn
            }),
            current_product_listing(Some("WITHDRAWN".into())).unwrap()
        );
        assert_eq!(None, current_product_listing(None).unwrap());
        assert!(matches!(
            current_product_listing(Some("ARCHIVED".into())),
            Err(DetailsMappingError::Lifecycle)
        ));
    }

    #[test]
    fn should_map_current_listing_source_in_stored_order() {
        let source = current_listing_source(
            Some("Antik".into()),
            Some("WITHDRAWN".into()),
            Some("antik".into()),
            vec!["SHOPIFY".into(), "WEB_CRAWL".into()],
            true,
        )
        .unwrap();

        assert_eq!(
            vec![
                ListingIngestionMethod::Shopify,
                ListingIngestionMethod::WebCrawl
            ],
            source.ingestion_methods
        );
        assert_eq!("antik", source.slug_id.as_ref());
        assert_eq!(ListingSourceLifecycle::Withdrawn, source.lifecycle);
        assert!(source.partner);
    }

    #[test]
    fn should_map_email_delivery_and_fail_closed_on_invalid_values() {
        let delivered_at = OffsetDateTime::UNIX_EPOCH;
        assert_eq!(
            ContentNoticeEmailDelivery {
                status: ContentNoticeEmailStatus::Delivered,
                attempts: 1,
                delivered_at: Some(delivered_at),
            },
            email_delivery(Some("DELIVERED".into()), Some(1), Some(delivered_at)).unwrap()
        );
        assert_eq!(
            ContentNoticeEmailStatus::Failed,
            email_delivery(Some("FAILED".into()), Some(5), None)
                .unwrap()
                .status
        );
        assert!(matches!(
            email_delivery(None, None, None),
            Err(DetailsMappingError::EmailWithoutDelivery)
        ));
        assert!(matches!(
            email_delivery(Some("SUPPRESSED".into()), Some(0), None),
            Err(DetailsMappingError::EmailStatus)
        ));
        assert!(matches!(
            email_delivery(Some("PENDING".into()), Some(-1), None),
            Err(DetailsMappingError::EmailAttempts)
        ));
        for (status, delivered_at) in [("DELIVERED", None), ("PENDING", Some(delivered_at))] {
            assert!(matches!(
                email_delivery(Some(status.into()), Some(1), delivered_at),
                Err(DetailsMappingError::EmailDeliveredAt)
            ));
        }
    }
}
