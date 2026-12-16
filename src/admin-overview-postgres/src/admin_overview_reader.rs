use crate::row_mapping::{AdminOverviewRowMappingError, count};
use crate::{
    listing_source_ingestion_counts::read_listing_source_ingestion_counts,
    product_listing_counts::read_product_listing_counts,
};
use admin_overview_service::{
    ports::{AdminOverviewReadError, AdminOverviewReader, AdminOverviewReaderFactory},
    use_cases::get_admin_overview::{
        AdminOverview, AdminOverviewContentNoticeStateCounts, AdminOverviewContentNotices,
        AdminOverviewListingSources, AdminOverviewPartnershipApplicationStateCounts,
        AdminOverviewPartnershipApplications, AdminOverviewProductListings,
        AdminOverviewSearchFilters, AdminOverviewUserRoleCounts, AdminOverviewUserTierCounts,
        AdminOverviewUsers, AdminOverviewWatchlist,
    },
};
use application::error::box_error;
use platform_postgres::SqlxTransaction;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminOverviewReaderFactory;

struct SqlxAdminOverviewReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
struct AdminOverviewRow {
    users_total: i64,
    users_free: i64,
    users_pro: i64,
    users_ultimate: i64,
    users_user: i64,
    users_admin: i64,
    users_with_marketing_consent: i64,
    users_signups_last_7_days: i64,
    search_filters_active: i64,
    watchlist_active_entries: i64,
    partnership_applications_total: i64,
    partnership_applications_submitted: i64,
    partnership_applications_in_review: i64,
    partnership_applications_approved: i64,
    partnership_applications_rejected: i64,
    partnership_applications_withdrawn: i64,
    content_notices_total: i64,
    content_notices_submitted: i64,
    content_notices_approved: i64,
    content_notices_rejected: i64,
    parties_total: i64,
    partnerships_total: i64,
}

impl SqlxAdminOverviewReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminOverviewReaderFactory<SqlxTransaction> for SqlxAdminOverviewReaderFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminOverviewReader + 'tx {
        SqlxAdminOverviewReader {
            connection: tx.connection(),
        }
    }
}

const ADMIN_OVERVIEW_SQL: &str = r#"
WITH
user_counts AS (
    SELECT
        COUNT(*)::bigint AS users_total,
        COUNT(*) FILTER (WHERE tier = 'FREE')::bigint AS users_free,
        COUNT(*) FILTER (WHERE tier = 'PRO')::bigint AS users_pro,
        COUNT(*) FILTER (WHERE tier = 'ULTIMATE')::bigint AS users_ultimate,
        COUNT(*) FILTER (WHERE role = 'USER')::bigint AS users_user,
        COUNT(*) FILTER (WHERE role = 'ADMIN')::bigint AS users_admin,
        COUNT(*) FILTER (WHERE marketing_email_consent)::bigint AS users_with_marketing_consent,
        COUNT(*) FILTER (
            WHERE created > statement_timestamp() - interval '168 hours'
        )::bigint AS users_signups_last_7_days
    FROM users
),
search_filter_counts AS (
    SELECT COUNT(*)::bigint AS search_filters_active
    FROM search_filters
    WHERE state = 'ACTIVE'
),
watchlist_counts AS (
    SELECT COUNT(*)::bigint AS watchlist_active_entries
    FROM product_listing_watchlist
    WHERE state = 'ACTIVE'
),
partnership_application_counts AS (
    SELECT
        COUNT(*)::bigint AS partnership_applications_total,
        COUNT(*) FILTER (WHERE business_state = 'SUBMITTED')::bigint AS partnership_applications_submitted,
        COUNT(*) FILTER (WHERE business_state = 'IN_REVIEW')::bigint AS partnership_applications_in_review,
        COUNT(*) FILTER (WHERE business_state = 'APPROVED')::bigint AS partnership_applications_approved,
        COUNT(*) FILTER (WHERE business_state = 'REJECTED')::bigint AS partnership_applications_rejected,
        COUNT(*) FILTER (WHERE business_state = 'WITHDRAWN')::bigint AS partnership_applications_withdrawn
    FROM partnership_applications
),
content_notice_counts AS (
    SELECT
        COUNT(*)::bigint AS content_notices_total,
        COUNT(*) FILTER (WHERE business_state = 'SUBMITTED')::bigint AS content_notices_submitted,
        COUNT(*) FILTER (WHERE business_state = 'APPROVED')::bigint AS content_notices_approved,
        COUNT(*) FILTER (WHERE business_state = 'REJECTED')::bigint AS content_notices_rejected
    FROM content_notices
),
party_counts AS (
    SELECT COUNT(*)::bigint AS parties_total
    FROM parties
),
partnership_counts AS (
    SELECT COUNT(*)::bigint AS partnerships_total
    FROM partnerships
)
SELECT *
FROM user_counts
CROSS JOIN search_filter_counts
CROSS JOIN watchlist_counts
CROSS JOIN partnership_application_counts
CROSS JOIN content_notice_counts
CROSS JOIN party_counts
CROSS JOIN partnership_counts
"#;

#[async_trait::async_trait]
impl AdminOverviewReader for SqlxAdminOverviewReader<'_> {
    async fn read_overview(&mut self) -> Result<AdminOverview, AdminOverviewReadError> {
        let row = sqlx::query_as::<_, AdminOverviewRow>(ADMIN_OVERVIEW_SQL)
            .fetch_one(&mut *self.connection)
            .await
            .map_err(|source| AdminOverviewReadError::TemporarilyUnavailable {
                source: box_error(source),
            })?;

        let listing_sources = read_listing_source_ingestion_counts(self.connection).await?;
        let product_listings = read_product_listing_counts(self.connection).await?;

        row.into_overview(listing_sources, product_listings)
            .map_err(|source| AdminOverviewReadError::InvalidReadModel {
                source: box_error(source),
            })
    }
}

impl AdminOverviewRow {
    fn into_overview(
        self,
        listing_sources: AdminOverviewListingSources,
        product_listings: AdminOverviewProductListings,
    ) -> Result<AdminOverview, AdminOverviewRowMappingError> {
        Ok(AdminOverview {
            users: AdminOverviewUsers {
                total: count("users_total", self.users_total)?,
                by_tier: AdminOverviewUserTierCounts {
                    free: count("users_free", self.users_free)?,
                    pro: count("users_pro", self.users_pro)?,
                    ultimate: count("users_ultimate", self.users_ultimate)?,
                },
                by_role: AdminOverviewUserRoleCounts {
                    user: count("users_user", self.users_user)?,
                    admin: count("users_admin", self.users_admin)?,
                },
                with_marketing_consent: count(
                    "users_with_marketing_consent",
                    self.users_with_marketing_consent,
                )?,
                signups_last_7_days: count(
                    "users_signups_last_7_days",
                    self.users_signups_last_7_days,
                )?,
            },
            search_filters: AdminOverviewSearchFilters {
                active: count("search_filters_active", self.search_filters_active)?,
            },
            watchlist: AdminOverviewWatchlist {
                active_entries: count("watchlist_active_entries", self.watchlist_active_entries)?,
            },
            partnership_applications: AdminOverviewPartnershipApplications {
                total: count(
                    "partnership_applications_total",
                    self.partnership_applications_total,
                )?,
                by_state: AdminOverviewPartnershipApplicationStateCounts {
                    submitted: count(
                        "partnership_applications_submitted",
                        self.partnership_applications_submitted,
                    )?,
                    in_review: count(
                        "partnership_applications_in_review",
                        self.partnership_applications_in_review,
                    )?,
                    approved: count(
                        "partnership_applications_approved",
                        self.partnership_applications_approved,
                    )?,
                    rejected: count(
                        "partnership_applications_rejected",
                        self.partnership_applications_rejected,
                    )?,
                    withdrawn: count(
                        "partnership_applications_withdrawn",
                        self.partnership_applications_withdrawn,
                    )?,
                },
            },
            content_notices: AdminOverviewContentNotices {
                total: count("content_notices_total", self.content_notices_total)?,
                by_state: AdminOverviewContentNoticeStateCounts {
                    submitted: count("content_notices_submitted", self.content_notices_submitted)?,
                    approved: count("content_notices_approved", self.content_notices_approved)?,
                    rejected: count("content_notices_rejected", self.content_notices_rejected)?,
                },
            },
            parties_total: count("parties_total", self.parties_total)?,
            listing_sources,
            partnerships_total: count("partnerships_total", self.partnerships_total)?,
            product_listings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero_row() -> AdminOverviewRow {
        AdminOverviewRow {
            users_total: 0,
            users_free: 0,
            users_pro: 0,
            users_ultimate: 0,
            users_user: 0,
            users_admin: 0,
            users_with_marketing_consent: 0,
            users_signups_last_7_days: 0,
            search_filters_active: 0,
            watchlist_active_entries: 0,
            partnership_applications_total: 0,
            partnership_applications_submitted: 0,
            partnership_applications_in_review: 0,
            partnership_applications_approved: 0,
            partnership_applications_rejected: 0,
            partnership_applications_withdrawn: 0,
            content_notices_total: 0,
            content_notices_submitted: 0,
            content_notices_approved: 0,
            content_notices_rejected: 0,
            parties_total: 0,
            partnerships_total: 0,
        }
    }

    #[test]
    fn should_reject_negative_persisted_count() {
        let result = AdminOverviewRow {
            users_total: -1,
            ..zero_row()
        }
        .into_overview(
            AdminOverviewListingSources::default(),
            AdminOverviewProductListings::default(),
        );

        assert!(matches!(
            result,
            Err(AdminOverviewRowMappingError::Count { .. })
        ));
    }

    #[test]
    fn should_reject_negative_persisted_content_notice_count() {
        let result = AdminOverviewRow {
            content_notices_submitted: -1,
            ..zero_row()
        }
        .into_overview(
            AdminOverviewListingSources::default(),
            AdminOverviewProductListings::default(),
        );

        assert!(matches!(
            result,
            Err(AdminOverviewRowMappingError::Count {
                field: "content_notices_submitted",
                ..
            })
        ));
    }

    #[test]
    fn should_map_content_notice_counts() {
        let result = AdminOverviewRow {
            content_notices_total: 6,
            content_notices_submitted: 3,
            content_notices_approved: 2,
            content_notices_rejected: 1,
            ..zero_row()
        }
        .into_overview(
            AdminOverviewListingSources::default(),
            AdminOverviewProductListings::default(),
        );

        let overview = match result {
            Ok(overview) => overview,
            Err(error) => panic!("overview mapping failed: {error}"),
        };
        assert_eq!(
            AdminOverviewContentNotices {
                total: 6,
                by_state: AdminOverviewContentNoticeStateCounts {
                    submitted: 3,
                    approved: 2,
                    rejected: 1,
                },
            },
            overview.content_notices
        );
    }
}
