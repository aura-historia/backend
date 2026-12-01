//! The lifecycle property snapshot reader and push ledger
//! ([contract](../../../docs/marketing-consent.md#lifecycle-properties)).

use crate::mapping::{parse_optional_language, parse_tier};
use application::error::box_error;
use serde_email::Email;
use sqlx::{FromRow, PgPool};
use std::num::NonZeroU16;
use time::OffsetDateTime;
use user_core::{marketing_consent_sync_intent_id::MarketingConsentSyncIntentId, user_id::UserId};
use user_service::ports::{
    LifecycleLanguage, MarketingLifecycleContact, MarketingLifecycleProperties,
    MarketingLifecyclePush, MarketingLifecyclePushLedger, MarketingLifecycleSnapshot,
    MarketingLifecycleSnapshotReader, MarketingLifecycleStoreError, MarketingLifecycleWithdrawal,
};

/// Builds the snapshot query around a `candidate (user_id, provider_contact_id)` selection.
/// A candidate has local consent, and its latest consent intent is a grant that was applied
/// and recorded a contact ID.
macro_rules! snapshot_sql {
    ($candidates:expr) => {
        concat!(
            "WITH candidate AS (",
            $candidates,
            r#"
)
SELECT
    u.user_id,
    u.email,
    u.language,
    u.created,
    u.tier,
    candidate.provider_contact_id,
    (SELECT count(*) FROM search_filters f
        WHERE f.user_id = u.user_id AND f.state = 'ACTIVE' AND f.notifications) AS search_alert_count,
    (SELECT count(*) FROM search_filter_matches m
        WHERE m.user_id = u.user_id AND m.feedback IS NOT NULL) AS rated_match_count,
    (SELECT count(*) FROM product_listing_watchlist w
        WHERE w.user_id = u.user_id AND w.state = 'ACTIVE') AS watchlist_count,
    p.provider_contact_id AS pushed_contact_id,
    p.language AS pushed_language,
    p.account_created_at AS pushed_account_created_at,
    p.tier AS pushed_tier,
    p.search_alert_count AS pushed_search_alert_count,
    p.rated_match_count AS pushed_rated_match_count,
    p.watchlist_count AS pushed_watchlist_count
FROM candidate
JOIN users u ON u.user_id = candidate.user_id
LEFT JOIN marketing_lifecycle_property_pushes p ON p.user_id = candidate.user_id
ORDER BY u.user_id
"#
        )
    };
}

macro_rules! latest_applied_grant {
    () => {
        r#"
CROSS JOIN LATERAL (
    SELECT i.intent_id, i.desired, i.status, i.provider_contact_id
    FROM marketing_email_consent_sync_intents i
    WHERE i.user_id = u.user_id
    ORDER BY i.intent_sequence DESC
    LIMIT 1
) latest
WHERE u.marketing_email_consent
  AND latest.desired
  AND latest.status = 'APPLIED'
  AND latest.provider_contact_id IS NOT NULL
"#
    };
}

const ELIGIBLE_AFTER_SQL: &str = snapshot_sql!(concat!(
    "SELECT u.user_id, latest.provider_contact_id FROM users u",
    latest_applied_grant!(),
    "  AND ($1::uuid IS NULL OR u.user_id > $1) ORDER BY u.user_id LIMIT $2"
));

const ELIGIBLE_BY_GRANT_SQL: &str = snapshot_sql!(concat!(
    "SELECT u.user_id, latest.provider_contact_id ",
    "FROM marketing_email_consent_sync_intents grant_intent ",
    "JOIN users u ON u.user_id = grant_intent.user_id",
    latest_applied_grant!(),
    "  AND grant_intent.intent_id = $1 AND latest.intent_id = grant_intent.intent_id"
));

const WITHDRAWN_AFTER_SQL: &str = r#"
SELECT p.user_id, p.email, p.provider_contact_id, p.pushed_at
FROM marketing_lifecycle_property_pushes p
LEFT JOIN users u ON u.user_id = p.user_id
WHERE (u.user_id IS NULL OR NOT u.marketing_email_consent)
  AND ($1::uuid IS NULL OR p.user_id > $1)
ORDER BY p.user_id
LIMIT $2
"#;

const RECORD_SQL: &str = r#"
INSERT INTO marketing_lifecycle_property_pushes (
    user_id, email, provider_contact_id, language, account_created_at, tier,
    search_alert_count, rated_match_count, watchlist_count, pushed_at
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, clock_timestamp())
ON CONFLICT (user_id) DO UPDATE SET
    email = EXCLUDED.email,
    provider_contact_id = EXCLUDED.provider_contact_id,
    language = EXCLUDED.language,
    account_created_at = EXCLUDED.account_created_at,
    tier = EXCLUDED.tier,
    search_alert_count = EXCLUDED.search_alert_count,
    rated_match_count = EXCLUDED.rated_match_count,
    watchlist_count = EXCLUDED.watchlist_count,
    pushed_at = EXCLUDED.pushed_at
"#;

const FORGET_SQL: &str =
    "DELETE FROM marketing_lifecycle_property_pushes WHERE user_id = $1 AND pushed_at = $2";

#[derive(Debug, Clone)]
pub struct SqlxMarketingLifecycleSnapshotReader {
    pool: PgPool,
}

impl SqlxMarketingLifecycleSnapshotReader {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, Clone)]
pub struct SqlxMarketingLifecyclePushLedger {
    pool: PgPool,
}

impl SqlxMarketingLifecyclePushLedger {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, FromRow)]
struct SnapshotRow {
    user_id: uuid::Uuid,
    email: String,
    language: Option<String>,
    created: OffsetDateTime,
    tier: String,
    provider_contact_id: String,
    search_alert_count: i64,
    rated_match_count: i64,
    watchlist_count: i64,
    pushed_contact_id: Option<String>,
    pushed_language: Option<String>,
    pushed_account_created_at: Option<OffsetDateTime>,
    pushed_tier: Option<String>,
    pushed_search_alert_count: Option<i32>,
    pushed_rated_match_count: Option<i32>,
    pushed_watchlist_count: Option<i32>,
}

#[derive(Debug, FromRow)]
struct WithdrawalRow {
    user_id: uuid::Uuid,
    email: String,
    provider_contact_id: String,
    pushed_at: OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
enum LifecycleRowMappingError {
    #[error("invalid lifecycle user identifier")]
    UserId(#[source] domain_primitives::object_id::ObjectIdError),
    #[error("invalid lifecycle contact email")]
    Email,
    #[error("invalid lifecycle user language")]
    Language,
    #[error("invalid lifecycle tier")]
    Tier,
    #[error("lifecycle count out of range")]
    Count,
    #[error("incomplete lifecycle push record")]
    IncompletePush,
}

impl TryFrom<SnapshotRow> for MarketingLifecycleSnapshot {
    type Error = LifecycleRowMappingError;

    fn try_from(row: SnapshotRow) -> Result<Self, Self::Error> {
        let last_push = match row.pushed_contact_id {
            None => None,
            Some(contact_id) => Some(MarketingLifecyclePush {
                contact_id,
                properties: MarketingLifecycleProperties {
                    language: row
                        .pushed_language
                        .as_deref()
                        .and_then(LifecycleLanguage::from_code)
                        .ok_or(LifecycleRowMappingError::IncompletePush)?,
                    account_created_at: row
                        .pushed_account_created_at
                        .ok_or(LifecycleRowMappingError::IncompletePush)?,
                    tier: row
                        .pushed_tier
                        .as_deref()
                        .map(parse_tier)
                        .ok_or(LifecycleRowMappingError::IncompletePush)?
                        .map_err(|_| LifecycleRowMappingError::Tier)?,
                    search_alert_count: stored_count(row.pushed_search_alert_count)?,
                    rated_match_count: stored_count(row.pushed_rated_match_count)?,
                    watchlist_count: stored_count(row.pushed_watchlist_count)?,
                },
            }),
        };
        Ok(Self {
            contact: contact(row.user_id, &row.email, row.provider_contact_id)?,
            language: parse_optional_language(row.language.as_deref())
                .map_err(|_| LifecycleRowMappingError::Language)?,
            account_created_at: row.created,
            tier: parse_tier(&row.tier).map_err(|_| LifecycleRowMappingError::Tier)?,
            search_alert_count: counted(row.search_alert_count)?,
            rated_match_count: counted(row.rated_match_count)?,
            watchlist_count: counted(row.watchlist_count)?,
            last_push,
        })
    }
}

impl TryFrom<WithdrawalRow> for MarketingLifecycleWithdrawal {
    type Error = LifecycleRowMappingError;

    fn try_from(row: WithdrawalRow) -> Result<Self, Self::Error> {
        Ok(Self {
            contact: contact(row.user_id, &row.email, row.provider_contact_id)?,
            pushed_at: row.pushed_at,
        })
    }
}

fn contact(
    user_id: uuid::Uuid,
    email: &str,
    contact_id: String,
) -> Result<MarketingLifecycleContact, LifecycleRowMappingError> {
    Ok(MarketingLifecycleContact {
        user_id: UserId::try_from(user_id).map_err(LifecycleRowMappingError::UserId)?,
        email: Email::try_from(email).map_err(|_| LifecycleRowMappingError::Email)?,
        contact_id,
    })
}

fn counted(value: i64) -> Result<u32, LifecycleRowMappingError> {
    u32::try_from(value).map_err(|_| LifecycleRowMappingError::Count)
}

fn stored_count(value: Option<i32>) -> Result<u32, LifecycleRowMappingError> {
    let value = value.ok_or(LifecycleRowMappingError::IncompletePush)?;
    u32::try_from(value).map_err(|_| LifecycleRowMappingError::Count)
}

fn count_param(value: u32) -> Result<i32, MarketingLifecycleStoreError> {
    i32::try_from(value).map_err(
        |source| MarketingLifecycleStoreError::InvalidPersistedState {
            source: box_error(source),
        },
    )
}

fn unavailable(source: sqlx::Error) -> MarketingLifecycleStoreError {
    MarketingLifecycleStoreError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

fn map_rows<R, T>(rows: Vec<R>) -> Result<Vec<T>, MarketingLifecycleStoreError>
where
    T: TryFrom<R, Error = LifecycleRowMappingError>,
{
    rows.into_iter()
        .map(T::try_from)
        .collect::<Result<_, _>>()
        .map_err(
            |source| MarketingLifecycleStoreError::InvalidPersistedState {
                source: box_error(source),
            },
        )
}

#[async_trait::async_trait]
impl MarketingLifecycleSnapshotReader for SqlxMarketingLifecycleSnapshotReader {
    async fn eligible_after(
        &self,
        after: Option<UserId>,
        limit: NonZeroU16,
    ) -> Result<Vec<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError> {
        let rows = sqlx::query_as::<_, SnapshotRow>(ELIGIBLE_AFTER_SQL)
            .bind(after.map(UserId::into_uuid))
            .bind(i64::from(limit.get()))
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        map_rows(rows)
    }

    async fn eligible_by_grant(
        &self,
        intent_id: MarketingConsentSyncIntentId,
    ) -> Result<Option<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError> {
        let row = sqlx::query_as::<_, SnapshotRow>(ELIGIBLE_BY_GRANT_SQL)
            .bind(intent_id.into_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(unavailable)?;
        Ok(map_rows(row.into_iter().collect())?.pop())
    }

    async fn withdrawn_after(
        &self,
        after: Option<UserId>,
        limit: NonZeroU16,
    ) -> Result<Vec<MarketingLifecycleWithdrawal>, MarketingLifecycleStoreError> {
        let rows = sqlx::query_as::<_, WithdrawalRow>(WITHDRAWN_AFTER_SQL)
            .bind(after.map(UserId::into_uuid))
            .bind(i64::from(limit.get()))
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        map_rows(rows)
    }
}

#[async_trait::async_trait]
impl MarketingLifecyclePushLedger for SqlxMarketingLifecyclePushLedger {
    async fn record(
        &self,
        contact: &MarketingLifecycleContact,
        properties: &MarketingLifecycleProperties,
    ) -> Result<(), MarketingLifecycleStoreError> {
        sqlx::query(RECORD_SQL)
            .bind(contact.user_id.into_uuid())
            .bind(AsRef::<str>::as_ref(&contact.email))
            .bind(&contact.contact_id)
            .bind(properties.language.as_str())
            .bind(properties.account_created_at)
            .bind(properties.tier.as_str())
            .bind(count_param(properties.search_alert_count)?)
            .bind(count_param(properties.rated_match_count)?)
            .bind(count_param(properties.watchlist_count)?)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(unavailable)
    }

    async fn forget(
        &self,
        withdrawal: &MarketingLifecycleWithdrawal,
    ) -> Result<(), MarketingLifecycleStoreError> {
        sqlx::query(FORGET_SQL)
            .bind(withdrawal.contact.user_id.into_uuid())
            .bind(withdrawal.pushed_at)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(unavailable)
    }
}
