use crate::persisted_referral;
use application::error::{box_error, static_error};
use domain_primitives::object_id::ObjectIdError;
use listing_source_core::*;
use listing_source_service::ports::*;

use sqlx::PgConnection;
use std::collections::HashSet;

use time::OffsetDateTime;
use url::Url;

pub(crate) struct SqlxListingSourceRepository<'a> {
    pub(crate) connection: &'a mut PgConnection,
}
#[derive(sqlx::FromRow)]
struct SourceRow {
    listing_source_id: uuid::Uuid,
    listing_source_slug_id: String,
    name: String,
    listing_source_type: String,
    operator_party_id: uuid::Uuid,
    url: Option<String>,
    image: Option<String>,
    platform_technology: Option<String>,
    referral_configuration: Option<serde_json::Value>,
    lifecycle: String,
    withdrawal_reason: Option<String>,
    withdrawal_content_notice_id: Option<uuid::Uuid>,
    withdrawn_at: Option<OffsetDateTime>,
    withdrawn_by: Option<uuid::Uuid>,
    version: i64,
    created: OffsetDateTime,
    updated: OffsetDateTime,
}

/// The columns [`SourceRow`] reads, in every statement that returns a source.
macro_rules! source_columns {
    () => {
        "listing_source_id, listing_source_slug_id, name, listing_source_type, operator_party_id, url, image, platform_technology, referral_configuration, lifecycle, withdrawal_reason, withdrawal_content_notice_id, withdrawn_at, withdrawn_by, version, created, updated"
    };
}

#[derive(Debug, thiserror::Error)]
enum SourceRowMappingError {
    #[error("invalid ListingSource ID persisted")]
    ListingSourceId(#[source] ObjectIdError),
    #[error("invalid operator Party ID persisted")]
    OperatorPartyId(#[source] ObjectIdError),
    #[error("invalid withdrawing administrator ID persisted")]
    WithdrawnBy(#[source] ObjectIdError),
    #[error("invalid listing source lifecycle persisted")]
    Lifecycle,
    #[error("invalid listing source withdrawal persisted")]
    Withdrawal(#[source] InvalidListingSourceWithdrawalReason),
}

impl SourceRow {
    /// The withdrawal of a `WITHDRAWN` row; an `ACTIVE` row carries none.
    fn withdrawal(&self) -> Result<Option<ListingSourceWithdrawal>, SourceRowMappingError> {
        match ListingSourceLifecycle::from_code(&self.lifecycle) {
            Some(ListingSourceLifecycle::Active) => Ok(None),
            Some(ListingSourceLifecycle::Withdrawn) => {
                let (Some(code), Some(withdrawn_at), Some(withdrawn_by)) = (
                    self.withdrawal_reason.as_deref(),
                    self.withdrawn_at,
                    self.withdrawn_by,
                ) else {
                    return Err(SourceRowMappingError::Lifecycle);
                };
                Ok(Some(ListingSourceWithdrawal {
                    reason: ListingSourceWithdrawalReason::from_parts(
                        code,
                        self.withdrawal_content_notice_id
                            .map(ContentNoticeReference::from_uuid),
                    )
                    .map_err(SourceRowMappingError::Withdrawal)?,
                    withdrawn_at,
                    withdrawn_by: user_core::user_id::UserId::try_from(withdrawn_by)
                        .map_err(SourceRowMappingError::WithdrawnBy)?,
                }))
            }
            None => Err(SourceRowMappingError::Lifecycle),
        }
    }
}

#[derive(sqlx::FromRow)]
struct MethodRow {
    ingestion_method: String,
}
#[async_trait::async_trait]
impl ListingSourceRepository for SqlxListingSourceRepository<'_> {
    async fn find_by_id(
        &mut self,
        id: ListingSourceId,
    ) -> Result<Option<StoredListingSource>, ListingSourceRepositoryError> {
        let row = sqlx::query_as::<_, SourceRow>(concat!(
            "SELECT ",
            source_columns!(),
            " FROM listing_sources WHERE listing_source_id=$1"
        ))
        .bind(id.into_uuid())
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(db_read)?;
        match row {
            Some(row) => load(self.connection, row).await.map(Some),
            None => Ok(None),
        }
    }
    async fn find_by_slug(
        &mut self,
        slug: &ListingSourceSlugId,
    ) -> Result<Option<StoredListingSource>, ListingSourceRepositoryError> {
        let row = sqlx::query_as::<_, SourceRow>(concat!(
            "SELECT ",
            source_columns!(),
            " FROM listing_sources WHERE listing_source_slug_id=$1"
        ))
        .bind(slug.as_ref())
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(db_read)?;
        match row {
            Some(row) => load(self.connection, row).await.map(Some),
            None => Ok(None),
        }
    }
    async fn find_by_id_for_update(
        &mut self,
        id: ListingSourceId,
    ) -> Result<Option<StoredListingSource>, ListingSourceRepositoryError> {
        let row = sqlx::query_as::<_, SourceRow>(concat!(
            "SELECT ",
            source_columns!(),
            " FROM listing_sources WHERE listing_source_id=$1 FOR UPDATE"
        ))
        .bind(id.into_uuid())
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(db_read)?;
        match row {
            Some(row) => load(self.connection, row).await.map(Some),
            None => Ok(None),
        }
    }
    async fn find_withdrawn_by_site_host(
        &mut self,
        site_host: &str,
    ) -> Result<Option<ListingSourceId>, ListingSourceRepositoryError> {
        // Withdrawn sources are few, and the host rule lives in the domain type, so the sites
        // are compared here rather than in SQL.
        let withdrawn = sqlx::query_as::<_, (uuid::Uuid, String)>(
            "SELECT listing_source_id, url FROM listing_sources WHERE lifecycle = 'WITHDRAWN' AND url IS NOT NULL ORDER BY listing_source_id",
        )
        .fetch_all(&mut *self.connection)
        .await
        .map_err(db_read)?;
        for (listing_source_id, url) in withdrawn {
            let presentation = ListingSourcePresentation {
                url: Some(Url::parse(&url).map_err(invalid)?),
                image: None,
            };
            if presentation.site_host().as_deref() == Some(site_host) {
                return ListingSourceId::try_from(listing_source_id)
                    .map(Some)
                    .map_err(invalid);
            }
        }
        Ok(None)
    }
    async fn find_deletion_blocker(
        &mut self,
        id: ListingSourceId,
    ) -> Result<Option<ListingSourceDeletionBlocker>, ListingSourceRepositoryError> {
        let blocker = sqlx::query_scalar::<_, Option<String>>(
            r#"
            SELECT CASE
                WHEN EXISTS (SELECT 1 FROM auctions WHERE listing_source_id = $1)
                    THEN 'AUCTIONS'
                WHEN EXISTS (SELECT 1 FROM product_listings WHERE listing_source_id = $1)
                    THEN 'PRODUCT_LISTINGS'
                WHEN EXISTS (SELECT 1 FROM product_listing_raw_streams WHERE listing_source_id = $1)
                    THEN 'RAW_STREAMS'
                WHEN EXISTS (SELECT 1 FROM partnership_applications WHERE approved_listing_source_id = $1)
                    THEN 'APPROVED_APPLICATION'
                WHEN EXISTS (
                    SELECT 1 FROM partnership_applications
                    WHERE proposal->>'type' = 'EXISTING_LISTING_SOURCE'
                      AND proposal->>'listing_source_id' = $2
                ) THEN 'EXISTING_SOURCE_APPLICATION'
                ELSE NULL
            END
            "#,
        )
        .bind(id.into_uuid())
        .bind(id.as_uuid().to_string())
        .fetch_one(&mut *self.connection)
        .await
        .map_err(db_read)?;
        match blocker.as_deref() {
            None => Ok(None),
            Some("AUCTIONS") => Ok(Some(ListingSourceDeletionBlocker::Auctions)),
            Some("PRODUCT_LISTINGS") => Ok(Some(ListingSourceDeletionBlocker::ProductListings)),
            Some("RAW_STREAMS") => Ok(Some(ListingSourceDeletionBlocker::RawStreams)),
            Some("APPROVED_APPLICATION") => Ok(Some(
                ListingSourceDeletionBlocker::ApprovedPartnershipApplication,
            )),
            Some("EXISTING_SOURCE_APPLICATION") => Ok(Some(
                ListingSourceDeletionBlocker::ExistingSourcePartnershipApplication,
            )),
            Some(_) => Err(ListingSourceRepositoryError::InvalidPersistedState {
                source: box_error(ListingIngestionConfigurationMismatch),
            }),
        }
    }
    async fn delete_unused(
        &mut self,
        id: ListingSourceId,
        expected: ListingSourceStorageVersion,
    ) -> Result<(), ListingSourceRepositoryError> {
        let id = id.into_uuid();
        let expected = i64::try_from(expected.into_inner()).map_err(|error| {
            ListingSourceRepositoryError::InvalidPersistedState {
                source: box_error(error),
            }
        })?;
        // Cleanup is explicit, although these relationships also cascade as a schema backstop.
        sqlx::query("DELETE FROM listing_source_listing_jobs WHERE listing_source_id=$1")
            .bind(id)
            .execute(&mut *self.connection)
            .await
            .map_err(db_write)?;
        sqlx::query("DELETE FROM partnership_listing_source_grants WHERE listing_source_id=$1")
            .bind(id)
            .execute(&mut *self.connection)
            .await
            .map_err(db_write)?;
        sqlx::query("DELETE FROM listing_source_web_crawl_ingestion_configurations WHERE listing_source_id=$1")
            .bind(id).execute(&mut *self.connection).await.map_err(db_write)?;
        sqlx::query("DELETE FROM listing_source_shopify_ingestion_configurations WHERE listing_source_id=$1")
            .bind(id).execute(&mut *self.connection).await.map_err(db_write)?;
        sqlx::query("DELETE FROM listing_source_woocommerce_ingestion_configurations WHERE listing_source_id=$1")
            .bind(id).execute(&mut *self.connection).await.map_err(db_write)?;
        sqlx::query("DELETE FROM listing_source_ingestion_methods WHERE listing_source_id=$1")
            .bind(id)
            .execute(&mut *self.connection)
            .await
            .map_err(db_write)?;
        let result =
            sqlx::query("DELETE FROM listing_sources WHERE listing_source_id=$1 AND version=$2")
                .bind(id)
                .bind(expected)
                .execute(&mut *self.connection)
                .await
                .map_err(db_write)?;
        if result.rows_affected() != 1 {
            return Err(ListingSourceRepositoryError::ConcurrencyConflict);
        }
        Ok(())
    }
    async fn insert(
        &mut self,
        source: &ListingSource,
        configuration: &ListingSourceIngestionConfigurations,
    ) -> Result<StoredListingSource, ListingSourceRepositoryError> {
        configuration.validate_for(source).map_err(|_| {
            ListingSourceRepositoryError::InvalidPersistedState {
                source: box_error(ListingIngestionConfigurationMismatch),
            }
        })?;
        let referral_configuration = persisted_referral::to_json(source.referral_configuration());
        let row = sqlx::query_as::<_, SourceRow>(
            concat!(
                "INSERT INTO listing_sources (listing_source_id,listing_source_slug_id,name,listing_source_type,operator_party_id,url,image,platform_technology,referral_configuration) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (listing_source_slug_id) DO NOTHING RETURNING ",
                source_columns!()
            ),
        )
        .bind(source.id().into_uuid())
        .bind(source.slug_id().as_ref())
        .bind(source.name().as_ref())
        .bind(source.listing_source_type().as_str())
        .bind(source.operator_party_id().into_uuid())
        .bind(source.presentation().url.as_ref().map(Url::as_str))
        .bind(source.presentation().image.as_ref().map(Url::as_str))
        .bind(source.platform_technology().map(AsRef::as_ref))
        .bind(referral_configuration)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(db_write)?
        .ok_or_else(|| ListingSourceRepositoryError::SlugConflict {
            source: static_error("listing source slug already exists"),
        })?;
        write_configuration(self.connection, source.id(), configuration).await?;
        load(self.connection, row).await
    }
    async fn update(
        &mut self,
        source: &ListingSource,
        configuration: &ListingSourceIngestionConfigurations,
        expected: ListingSourceStorageVersion,
    ) -> Result<StoredListingSource, ListingSourceRepositoryError> {
        let existing_configuration =
            read_configuration(self.connection, source.id().into_uuid()).await?;
        configuration.validate_for(source).map_err(|_| {
            ListingSourceRepositoryError::InvalidPersistedState {
                source: box_error(ListingIngestionConfigurationMismatch),
            }
        })?;
        let expected = i64::try_from(expected.into_inner()).map_err(|error| {
            ListingSourceRepositoryError::InvalidPersistedState {
                source: box_error(error),
            }
        })?;
        let referral_configuration = persisted_referral::to_json(source.referral_configuration());
        let withdrawal = source.withdrawal();
        let row = sqlx::query_as::<_, SourceRow>(
            concat!(
                "UPDATE listing_sources SET name=$1,listing_source_type=$2,operator_party_id=$3,url=$4,image=$5,platform_technology=$6,referral_configuration=$7,lifecycle=$10,withdrawal_reason=$11,withdrawal_content_notice_id=$12,withdrawn_at=$13,withdrawn_by=$14,version=version+1,updated=aura_advance_updated(updated) WHERE listing_source_id=$8 AND version=$9 RETURNING ",
                source_columns!()
            ),
        )
        .bind(source.name().as_ref())
        .bind(source.listing_source_type().as_str())
        .bind(source.operator_party_id().into_uuid())
        .bind(source.presentation().url.as_ref().map(Url::as_str))
        .bind(source.presentation().image.as_ref().map(Url::as_str))
        .bind(source.platform_technology().map(AsRef::as_ref))
        .bind(referral_configuration)
        .bind(source.id().into_uuid())
        .bind(expected)
        .bind(source.lifecycle().as_str())
        .bind(withdrawal.map(|withdrawal| withdrawal.reason.code()))
        .bind(
            withdrawal
                .and_then(|withdrawal| withdrawal.reason.content_notice())
                .map(ContentNoticeReference::into_uuid),
        )
        .bind(withdrawal.map(|withdrawal| withdrawal.withdrawn_at))
        .bind(withdrawal.map(|withdrawal| withdrawal.withdrawn_by.into_uuid()))
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(db_write)?
        .ok_or(ListingSourceRepositoryError::ConcurrencyConflict)?;
        // Preserve acquisition bindings when an unrelated source edit retains identical
        // integration configuration. Real configuration replacement still fences imports.
        if &existing_configuration != configuration {
            sqlx::query("DELETE FROM listing_source_ingestion_methods WHERE listing_source_id=$1")
                .bind(source.id().into_uuid())
                .execute(&mut *self.connection)
                .await
                .map_err(db_write)?;
            sqlx::query(
                "DELETE FROM listing_source_web_crawl_ingestion_configurations WHERE listing_source_id=$1",
            )
            .bind(source.id().into_uuid())
            .execute(&mut *self.connection)
            .await
            .map_err(db_write)?;
            sqlx::query("DELETE FROM listing_source_shopify_ingestion_configurations WHERE listing_source_id=$1")
                .bind(source.id().into_uuid())
                .execute(&mut *self.connection)
                .await
                .map_err(db_write)?;
            sqlx::query(
                "DELETE FROM listing_source_woocommerce_ingestion_configurations WHERE listing_source_id=$1",
            )
            .bind(source.id().into_uuid())
            .execute(&mut *self.connection)
            .await
            .map_err(db_write)?;
            write_configuration(self.connection, source.id(), configuration).await?;
        }
        load(self.connection, row).await
    }
}
async fn load(
    connection: &mut PgConnection,
    row: SourceRow,
) -> Result<StoredListingSource, ListingSourceRepositoryError> {
    let listing_source_id = ListingSourceId::try_from(row.listing_source_id)
        .map_err(SourceRowMappingError::ListingSourceId)
        .map_err(invalid)?;
    let operator_party_id = party_core::party_id::PartyId::try_from(row.operator_party_id)
        .map_err(SourceRowMappingError::OperatorPartyId)
        .map_err(invalid)?;
    let methods = sqlx::query_as::<_, MethodRow>(
        "SELECT ingestion_method FROM listing_source_ingestion_methods WHERE listing_source_id=$1",
    )
    .bind(row.listing_source_id)
    .fetch_all(&mut *connection)
    .await
    .map_err(db_read)?
    .into_iter()
    .map(|row| row.ingestion_method.parse())
    .collect::<Result<HashSet<ListingIngestionMethod>, _>>()
    .map_err(
        |error| ListingSourceRepositoryError::InvalidPersistedState {
            source: box_error(error),
        },
    )?;
    let config = read_configuration(connection, row.listing_source_id).await?;
    let withdrawal = row.withdrawal().map_err(invalid)?;
    let source = ListingSource::rehydrate(RehydratedListingSourceState {
        id: listing_source_id,
        slug_id: row.listing_source_slug_id,
        name: row.name,
        listing_source_type: row.listing_source_type,
        operator_party_id,
        ingestion_methods: methods,
        presentation: ListingSourcePresentation {
            url: row
                .url
                .map(|value| Url::parse(&value))
                .transpose()
                .map_err(invalid)?,
            image: row
                .image
                .map(|value| Url::parse(&value))
                .transpose()
                .map_err(invalid)?,
        },
        platform_technology: row.platform_technology,
        referral_configuration: persisted_referral::from_json(row.referral_configuration.as_ref())
            .map_err(invalid)?,
        withdrawal,
    })
    .map_err(invalid)?;
    config.validate_for(&source).map_err(invalid)?;
    let version = ListingSourceStorageVersion::try_from(row.version).map_err(invalid)?;
    Ok(StoredListingSource {
        source,
        configuration: config,
        version,
        created: row.created,
        updated: row.updated,
    })
}
async fn write_configuration(
    connection: &mut PgConnection,
    id: ListingSourceId,
    configs: &ListingSourceIngestionConfigurations,
) -> Result<(), ListingSourceRepositoryError> {
    let id = id.into_uuid();
    for config in &configs.0 {
        sqlx::query("INSERT INTO listing_source_ingestion_methods (listing_source_id,ingestion_method) VALUES ($1,$2)").bind(id).bind(config.method().as_str()).execute(&mut *connection).await.map_err(db_write)?;
        match config {
            ListingIngestionConfiguration::Shopify {
                domain,
                currency,
                language,
            } => {
                sqlx::query("INSERT INTO listing_source_shopify_ingestion_configurations (listing_source_id,domain,currency,language) VALUES ($1,$2,$3,$4)").bind(id).bind(domain.as_str()).bind(currency.map(|v|v.as_str())).bind(language.map(|v|v.as_str())).execute(&mut *connection).await.map_err(db_write)?;
            }
            ListingIngestionConfiguration::Woocommerce {
                webhook_secret,
                currency,
                language,
            } => {
                sqlx::query("INSERT INTO listing_source_woocommerce_ingestion_configurations (listing_source_id,webhook_secret,currency,language) VALUES ($1,$2,$3,$4)").bind(id).bind(webhook_secret.as_str()).bind(currency.map(|v|v.as_str())).bind(language.map(|v|v.as_str())).execute(&mut *connection).await.map_err(db_write)?;
            }
            ListingIngestionConfiguration::WebCrawl { fallback_currency } => {
                sqlx::query("INSERT INTO listing_source_web_crawl_ingestion_configurations (listing_source_id,fallback_currency) VALUES ($1,$2)").bind(id).bind(fallback_currency.map(|v|v.as_str())).execute(&mut *connection).await.map_err(db_write)?;
            }
            ListingIngestionConfiguration::PartnerApi => {}
        }
    }
    Ok(())
}
async fn read_configuration(
    connection: &mut PgConnection,
    id: uuid::Uuid,
) -> Result<ListingSourceIngestionConfigurations, ListingSourceRepositoryError> {
    let methods = sqlx::query_as::<_, MethodRow>(
        "SELECT ingestion_method FROM listing_source_ingestion_methods WHERE listing_source_id=$1",
    )
    .bind(id)
    .fetch_all(&mut *connection)
    .await
    .map_err(db_read)?;
    let mut configs = Vec::new();
    for row in methods {
        match row.ingestion_method.parse().map_err(invalid)? {
            ListingIngestionMethod::WebCrawl => {
                let fallback_currency=sqlx::query_scalar::<_,Option<String>>("SELECT fallback_currency FROM listing_source_web_crawl_ingestion_configurations WHERE listing_source_id=$1").bind(id).fetch_optional(&mut *connection).await.map_err(db_read)?.ok_or_else(|| invalid(ListingIngestionConfigurationMismatch))?;
                configs.push(ListingIngestionConfiguration::WebCrawl {
                    fallback_currency: parse_optional_currency(fallback_currency.as_deref())?,
                });
            }
            ListingIngestionMethod::PartnerApi => {
                configs.push(ListingIngestionConfiguration::PartnerApi)
            }
            ListingIngestionMethod::Shopify => {
                let row=sqlx::query_as::<_,(String,Option<String>,Option<String>)>("SELECT domain,currency,language FROM listing_source_shopify_ingestion_configurations WHERE listing_source_id=$1").bind(id).fetch_optional(&mut *connection).await.map_err(db_read)?.ok_or_else(|| invalid(ListingIngestionConfigurationMismatch))?;
                configs.push(ListingIngestionConfiguration::Shopify {
                    domain: Domain::try_from(row.0).map_err(invalid)?,
                    currency: parse_optional_currency(row.1.as_deref())?,
                    language: parse_optional_language(row.2.as_deref())?,
                });
            }
            ListingIngestionMethod::Woocommerce => {
                let row=sqlx::query_as::<_,(String,Option<String>,Option<String>)>("SELECT webhook_secret,currency,language FROM listing_source_woocommerce_ingestion_configurations WHERE listing_source_id=$1").bind(id).fetch_optional(&mut *connection).await.map_err(db_read)?.ok_or_else(|| invalid(ListingIngestionConfigurationMismatch))?;
                configs.push(ListingIngestionConfiguration::Woocommerce {
                    webhook_secret: listing_source_core::WoocommerceWebhookSecret::try_from(row.0)
                        .map_err(invalid)?,
                    currency: parse_optional_currency(row.1.as_deref())?,
                    language: parse_optional_language(row.2.as_deref())?,
                });
            }
        }
    }
    let methods = configs
        .iter()
        .map(ListingIngestionConfiguration::method)
        .collect::<HashSet<_>>();
    let has_orphan_web_crawl = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM listing_source_web_crawl_ingestion_configurations WHERE listing_source_id=$1)",
    )
    .bind(id)
    .fetch_one(&mut *connection)
    .await
    .map_err(db_read)?
        && !methods.contains(&ListingIngestionMethod::WebCrawl);
    let has_orphan_shopify = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM listing_source_shopify_ingestion_configurations WHERE listing_source_id=$1)",
    )
    .bind(id)
    .fetch_one(&mut *connection)
    .await
    .map_err(db_read)?
        && !methods.contains(&ListingIngestionMethod::Shopify);
    let has_orphan_woocommerce = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM listing_source_woocommerce_ingestion_configurations WHERE listing_source_id=$1)",
    )
    .bind(id)
    .fetch_one(&mut *connection)
    .await
    .map_err(db_read)?
        && !methods.contains(&ListingIngestionMethod::Woocommerce);
    if has_orphan_web_crawl || has_orphan_shopify || has_orphan_woocommerce {
        return Err(invalid(ListingIngestionConfigurationMismatch));
    }
    let configurations = ListingSourceIngestionConfigurations(configs);
    configurations.methods().map_err(invalid)?;
    Ok(configurations)
}
fn parse_optional_currency(
    value: Option<&str>,
) -> Result<Option<money::Currency>, ListingSourceRepositoryError> {
    value
        .map(|currency| {
            money::Currency::from_code(currency)
                .ok_or_else(|| invalid(ListingIngestionConfigurationMismatch))
        })
        .transpose()
}

fn parse_optional_language(
    value: Option<&str>,
) -> Result<Option<localization::Language>, ListingSourceRepositoryError> {
    value
        .map(|language| {
            localization::Language::from_code(language)
                .ok_or_else(|| invalid(ListingIngestionConfigurationMismatch))
        })
        .transpose()
}

fn invalid(error: impl std::error::Error + Send + Sync + 'static) -> ListingSourceRepositoryError {
    ListingSourceRepositoryError::InvalidPersistedState {
        source: box_error(error),
    }
}
fn db_read(error: sqlx::Error) -> ListingSourceRepositoryError {
    ListingSourceRepositoryError::TemporarilyUnavailable {
        source: box_error(error),
    }
}
fn db_write(error: sqlx::Error) -> ListingSourceRepositoryError {
    match &error {
        sqlx::Error::Database(database_error)
            if database_error.constraint() == Some("listing_source_shopify_domain_unique") =>
        {
            ListingSourceRepositoryError::ShopifyDomainConflict {
                source: box_error(error),
            }
        }
        _ => ListingSourceRepositoryError::Internal {
            source: box_error(error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SqlxListingSourceReaders, SqlxListingSourceRepositoryFactory};
    use application::transaction::{Transaction, UnitOfWork};
    use listing_source_service::listing_source_creation::insert_new_listing_source;
    use listing_source_service::ports::{
        ListingSourceDetailsReader, ListingSourceRepository, ListingSourceRepositoryFactory,
        ShopifySourceReader, WebCrawlSourceReader, WoocommerceSignatureVerifier,
        WoocommerceSourceReader,
    };
    use party_core::{party_id::PartyId, party_name::PartyName};
    use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};

    const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

    async fn insert_user(pool: &sqlx::PgPool) -> uuid::Uuid {
        let user_id = uuid::Uuid::now_v7();
        sqlx::query(
            "INSERT INTO users (user_id, email, tier, role) VALUES ($1, $2, 'FREE', 'USER')",
        )
        .bind(user_id)
        .bind(format!("delete-test-{user_id}@example.test"))
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert proposal applicant: {error}"));
        user_id
    }

    fn existing_source_proposal(source_id: ListingSourceId) -> serde_json::Value {
        serde_json::json!({
            "type": "EXISTING_LISTING_SOURCE",
            "listing_source_id": source_id.as_uuid().to_string(),
        })
    }

    async fn wait_until_backend_waits_for_lock(pool: &sqlx::PgPool, backend_pid: i32) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let wait_event_type = sqlx::query_scalar::<_, String>(
                "SELECT COALESCE(wait_event_type, '') FROM pg_stat_activity WHERE pid = $1",
            )
            .bind(backend_pid)
            .fetch_optional(pool)
            .await
            .unwrap_or_else(|error| panic!("inspect concurrent backend state: {error}"));
            if wait_event_type.as_deref() == Some("Lock") {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("concurrent PostgreSQL backend did not wait for its row lock");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    async fn insert_basic_source(pool: &sqlx::PgPool, name: &str) -> (ListingSourceId, PartyId) {
        let source_id = ListingSourceId::new();
        let party_id = PartyId::new();
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(party_id.into_uuid())
            .bind(format!("delete-test-party-{}", party_id.as_uuid().simple()))
            .bind(format!("{name} operator"))
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("insert source operator: {error}"));
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $3, $4, 'DEALER')",
        )
        .bind(source_id.into_uuid())
        .bind(format!(
                    "delete-test-source-{}",
                    source_id.as_uuid().simple()
                ))
        .bind(name)
        .bind(party_id.into_uuid())
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert listing source: {error}"));
        sqlx::query(
            "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, 'PARTNER_API')",
        )
        .bind(source_id.into_uuid())
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert source ingestion method: {error}"));
        (source_id, party_id)
    }

    async fn insert_source_with_missing_declared_configuration(
        connection: &mut PgConnection,
        method: ListingIngestionMethod,
    ) -> ListingSource {
        let operator_party_id = PartyId::new();
        let source_id = ListingSourceId::new();
        let name =
            ListingSourceName::try_from(format!("Missing {} configuration", method.as_str()))
                .unwrap_or_else(|error| panic!("invalid test listing source name: {error}"));
        let slug_id = ListingSourceSlugId::candidates(&name)
            .next()
            .unwrap_or_else(|| panic!("test listing source name has no slug candidate"));
        let source = ListingSource::create(
            NewListingSource {
                id: source_id,
                name,
                listing_source_type: listing_source_core::ListingSourceType::Dealer,
                operator_party_id,
                ingestion_methods: HashSet::from([method]),
                presentation: ListingSourcePresentation::default(),
                platform_technology: None,
                referral_configuration: None,
            },
            slug_id,
        );
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(operator_party_id.into_uuid())
            .bind(format!(
                "missing-config-operator-{}",
                operator_party_id.as_uuid().simple()
            ))
            .bind(format!(
                "Missing {} configuration operator",
                method.as_str()
            ))
            .execute(&mut *connection)
            .await
            .unwrap_or_else(|error| panic!("insert missing-configuration operator: {error}"));
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, listing_source_type, operator_party_id) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(source.id().into_uuid())
        .bind(source.slug_id().as_ref())
        .bind(source.name().as_ref())
        .bind(source.listing_source_type().as_str())
        .bind(source.operator_party_id().into_uuid())
        .execute(&mut *connection)
        .await
        .unwrap_or_else(|error| panic!("insert missing-configuration source: {error}"));
        sqlx::query(
            "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
        )
        .bind(source.id().into_uuid())
        .bind(method.as_str())
        .execute(&mut *connection)
        .await
        .unwrap_or_else(|error| panic!("insert declared ingestion method: {error}"));
        source
    }

    fn configuration_for(method: ListingIngestionMethod) -> ListingSourceIngestionConfigurations {
        let configuration = match method {
            ListingIngestionMethod::WebCrawl => ListingIngestionConfiguration::WebCrawl {
                fallback_currency: None,
            },
            ListingIngestionMethod::Shopify => ListingIngestionConfiguration::Shopify {
                domain: Domain::try_from("missing-configuration.example")
                    .unwrap_or_else(|error| panic!("invalid test domain: {error}")),
                currency: None,
                language: None,
            },
            ListingIngestionMethod::Woocommerce => ListingIngestionConfiguration::Woocommerce {
                webhook_secret: listing_source_core::WoocommerceWebhookSecret::try_from(
                    "test-secret",
                )
                .unwrap_or_else(|error| panic!("invalid test webhook secret: {error}")),
                currency: None,
                language: None,
            },
            ListingIngestionMethod::PartnerApi => ListingIngestionConfiguration::PartnerApi,
        };
        ListingSourceIngestionConfigurations(vec![configuration])
    }

    fn assert_configuration_mismatch<T>(
        result: Result<T, ListingSourceRepositoryError>,
        method: ListingIngestionMethod,
    ) {
        match result {
            Err(ListingSourceRepositoryError::InvalidPersistedState { source }) => assert_eq!(
                ListingIngestionConfigurationMismatch.to_string(),
                source.to_string(),
                "wrong source for missing {} configuration",
                method.as_str()
            ),
            Err(error) => panic!(
                "missing {} configuration returned wrong error: {error}",
                method.as_str()
            ),
            Ok(_) => panic!("missing {} configuration was accepted", method.as_str()),
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_insert_same_named_source_under_next_slug_after_conflict_in_same_transaction() {
        let pool = get_postgres_client().await;
        let operator_party_id = PartyId::new();
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(operator_party_id.into_uuid())
            .bind("shared-operator")
            .bind("Shared Operator")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert operator party: {error}"));
        let new_source = || NewListingSource {
            id: ListingSourceId::new(),
            name: ListingSourceName::try_from("Shared Source")
                .unwrap_or_else(|error| panic!("invalid test listing source name: {error}")),
            listing_source_type: listing_source_core::ListingSourceType::Dealer,
            operator_party_id,
            ingestion_methods: HashSet::from([ListingIngestionMethod::WebCrawl]),
            presentation: ListingSourcePresentation::default(),
            platform_technology: None,
            referral_configuration: None,
        };
        let same_slug = ListingSource::create(
            new_source(),
            ListingSourceSlugId::raw("shared-source")
                .unwrap_or_else(|error| panic!("invalid test listing source slug: {error}")),
        );
        let configuration = configuration_for(ListingIngestionMethod::WebCrawl);
        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
        let sources = SqlxListingSourceRepositoryFactory::new();

        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin same-name inserts: {error}"));
        let mut repository = sources.in_transaction(&mut transaction);
        let first = insert_new_listing_source(&mut repository, new_source(), &configuration).await;
        let conflict = repository.insert(&same_slug, &configuration).await;
        let disambiguated =
            insert_new_listing_source(&mut repository, new_source(), &configuration).await;
        drop(repository);
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit same-name inserts: {error}"));

        assert!(matches!(
            first,
            Ok(ref stored) if stored.source.slug_id().as_ref() == "shared-source"
        ));
        assert!(matches!(
            conflict,
            Err(ListingSourceRepositoryError::SlugConflict { .. })
        ));
        assert!(matches!(
            disambiguated,
            Ok(ref stored) if stored.source.slug_id().as_ref() == "shared-source-2"
        ));
        let slugs = sqlx::query_scalar::<_, String>(
            "SELECT listing_source_slug_id FROM listing_sources ORDER BY listing_source_slug_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_else(|error| panic!("read committed listing source slugs: {error}"));
        assert_eq!(vec!["shared-source", "shared-source-2"], slugs);
        let conflicting_configuration = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM listing_source_ingestion_methods WHERE listing_source_id = $1",
        )
        .bind(same_slug.id().into_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("read conflicting source configuration: {error}"));
        assert_eq!(0, conflicting_configuration);
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_persist_and_read_operator_provider_configuration_and_webcrawl_source() {
        let pool = get_postgres_client().await;
        let operator_party_id = PartyId::new();
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(operator_party_id.into_uuid())
            .bind("operator")
            .bind("Operator")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert operator party: {error}"));

        let mut source = ListingSource::create(
            NewListingSource {
                id: ListingSourceId::new(),
                name: ListingSourceName::try_from("Provider Source")
                    .unwrap_or_else(|error| panic!("invalid test listing source name: {error}")),
                listing_source_type: listing_source_core::ListingSourceType::AuctionHouse,
                operator_party_id,
                ingestion_methods: HashSet::from([
                    ListingIngestionMethod::WebCrawl,
                    ListingIngestionMethod::Shopify,
                    ListingIngestionMethod::Woocommerce,
                ]),
                presentation: ListingSourcePresentation {
                    url: Some(
                        Url::parse("https://provider.example")
                            .unwrap_or_else(|error| panic!("test URL: {error}")),
                    ),
                    image: None,
                },
                platform_technology: Some(PlatformTechnology::try_from("BIGCOMMERCE").unwrap()),
                referral_configuration: None,
            },
            listing_source_core::ListingSourceSlugId::raw("provider-source")
                .unwrap_or_else(|error| panic!("invalid test listing source slug: {error}")),
        );
        let configuration = ListingSourceIngestionConfigurations(vec![
            ListingIngestionConfiguration::WebCrawl {
                fallback_currency: Some(money::Currency::Ars),
            },
            ListingIngestionConfiguration::Shopify {
                domain: Domain::try_from("shop.provider.example")
                    .unwrap_or_else(|error| panic!("test domain: {error}")),
                currency: Some(money::Currency::Ars),
                language: Some(localization::Language::En),
            },
            ListingIngestionConfiguration::Woocommerce {
                webhook_secret: listing_source_core::WoocommerceWebhookSecret::try_from(
                    "test-webhook-secret",
                )
                .unwrap_or_else(|error| panic!("invalid test webhook secret: {error}")),
                currency: Some(money::Currency::Ars),
                language: Some(localization::Language::De),
            },
        ]);
        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin transaction: {error}"));
        let stored = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut transaction)
            .insert(&source, &configuration)
            .await
            .unwrap_or_else(|error| panic!("insert listing source: {error}"));
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit transaction: {error}"));
        let partnership_id = uuid::Uuid::now_v7();
        sqlx::query("INSERT INTO partnerships (partnership_id, party_id) VALUES ($1, $2)")
            .bind(partnership_id)
            .bind(operator_party_id.into_uuid())
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert operator partnership: {error}"));
        sqlx::query(
            "INSERT INTO partnership_listing_source_grants (partnership_id, listing_source_id) VALUES ($1, $2)",
        )
        .bind(partnership_id)
        .bind(source.id().into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert listing source grant: {error}"));

        assert_eq!(source, stored.source);
        let mut read_tx = unit_of_work.begin().await.unwrap();
        let repository = SqlxListingSourceRepositoryFactory::new();
        assert_eq!(
            Some(&source),
            repository
                .in_transaction(&mut read_tx)
                .find_by_id(source.id())
                .await
                .unwrap()
                .as_ref()
                .map(|stored| &stored.source)
        );
        assert_eq!(
            Some(&source),
            repository
                .in_transaction(&mut read_tx)
                .find_by_slug(source.slug_id())
                .await
                .unwrap()
                .as_ref()
                .map(|stored| &stored.source)
        );
        read_tx.commit().await.unwrap();
        assert_eq!(configuration, stored.configuration);
        let name_search = sqlx::query_scalar::<_, String>(
            "SELECT name_search FROM listing_sources WHERE listing_source_id = $1",
        )
        .bind(source.id().into_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("read repository-created source name search: {error}"));
        assert_eq!("provider source", name_search);

        let readers = SqlxListingSourceReaders::new(pool.clone());
        let details = readers
            .find_details_by_id(source.id())
            .await
            .unwrap_or_else(|error| panic!("read listing source details: {error}"))
            .unwrap_or_else(|| panic!("listing source details missing"));
        assert_eq!(
            PartyName::try_from("Operator")
                .unwrap_or_else(|error| panic!("invalid test party name: {error}")),
            details.operator_name
        );
        assert_eq!(operator_party_id, details.operator_party_id);
        assert_eq!(ListingSourceType::AuctionHouse, details.listing_source_type);
        assert_eq!(source.ingestion_methods(), &details.ingestion_methods);
        assert_eq!(
            source.platform_technology(),
            details.platform_technology.as_ref()
        );
        let slug_details = readers
            .find_details_by_slug(source.slug_id())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(details, slug_details);

        let shopify = readers
            .find_by_domain(
                &Domain::try_from("shop.provider.example")
                    .unwrap_or_else(|error| panic!("test domain: {error}")),
            )
            .await
            .unwrap_or_else(|error| panic!("read Shopify source: {error}"))
            .unwrap_or_else(|| panic!("Shopify source missing"));
        assert_eq!(Some(money::Currency::Ars), shopify.currency);
        assert_eq!(Some(localization::Language::En), shopify.language);

        let woocommerce = readers
            .find_by_id(source.id())
            .await
            .unwrap_or_else(|error| panic!("read WooCommerce source: {error}"))
            .unwrap_or_else(|| panic!("WooCommerce source missing"));
        assert_eq!(Some(money::Currency::Ars), woocommerce.currency);
        assert_eq!(Some(localization::Language::De), woocommerce.language);

        let webcrawl = readers
            .list_sources()
            .await
            .unwrap_or_else(|error| panic!("list webcrawl sources: {error}"));
        assert!(webcrawl.iter().any(|candidate| {
            candidate.listing_source_id == source.id()
                && candidate.listing_source_name == *source.name()
                && candidate.listing_source_slug == *source.slug_id()
                && candidate.fallback_currency == Some(money::Currency::Ars)
        }));

        let body = b"payload";
        let signature = hmac_sha256(b"test-webhook-secret", body)
            .unwrap_or_else(|error| panic!("sign webhook: {error}"));
        assert_eq!(
            WoocommerceSignatureVerification::Valid,
            readers
                .verify(source.id(), body, &signature)
                .await
                .unwrap_or_else(|error| panic!("verify WooCommerce signature: {error}"))
        );

        source.replace_platform_technology(Some(PlatformTechnology::try_from("SHOPWARE").unwrap()));
        source.reclassify(ListingSourceType::Marketplace);
        source.replace_ingestion_methods(HashSet::from([ListingIngestionMethod::PartnerApi]));
        let updated_configuration =
            ListingSourceIngestionConfigurations(vec![ListingIngestionConfiguration::PartnerApi]);
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin update transaction: {error}"));
        let updated = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut transaction)
            .update(&source, &updated_configuration, stored.version)
            .await
            .unwrap_or_else(|error| panic!("update listing source: {error}"));
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit update transaction: {error}"));
        assert_eq!(updated_configuration, updated.configuration);
        assert_eq!(source, updated.source);
        let web_crawl_configured = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM listing_source_web_crawl_ingestion_configurations WHERE listing_source_id=$1)",
        )
        .bind(source.id().into_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("check deleted WebCrawl configuration: {error}"));
        assert!(!web_crawl_configured);
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_explicitly_remove_source_configuration_and_grants_when_deleting_unused_source()
    {
        let pool = get_postgres_client().await;
        let (source_id, party_id) = insert_basic_source(&pool, "Delete target").await;
        let (other_source_id, other_party_id) =
            insert_basic_source(&pool, "Unrelated source").await;

        sqlx::query("INSERT INTO listing_source_web_crawl_ingestion_configurations (listing_source_id, fallback_currency) VALUES ($1, 'EUR')")
            .bind(source_id.into_uuid())
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert WebCrawl configuration: {error}"));
        sqlx::query("INSERT INTO listing_source_shopify_ingestion_configurations (listing_source_id, domain) VALUES ($1, 'delete-target.example')")
            .bind(source_id.into_uuid())
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert Shopify configuration: {error}"));
        sqlx::query("INSERT INTO listing_source_woocommerce_ingestion_configurations (listing_source_id, webhook_secret) VALUES ($1, 'nonempty-secret')")
            .bind(source_id.into_uuid())
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert WooCommerce configuration: {error}"));
        for method in ["WEB_CRAWL", "SHOPIFY", "WOOCOMMERCE"] {
            sqlx::query(
                "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
            )
            .bind(source_id.into_uuid())
            .bind(method)
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert configured ingestion method: {error}"));
        }

        sqlx::query("INSERT INTO partnerships (partnership_id, party_id) VALUES ($1, $2)")
            .bind(uuid::Uuid::now_v7())
            .bind(party_id.into_uuid())
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert target partnership: {error}"));
        let grant_partnership_id = uuid::Uuid::now_v7();
        let grant_party_slug = format!("delete-test-grant-party-{}", source_id.as_uuid().simple());
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(uuid::Uuid::now_v7())
            .bind(&grant_party_slug)
            .bind("Grant party")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert grant party: {error}"));
        let grant_party_id = sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT party_id FROM parties WHERE party_slug_id = $1",
        )
        .bind(&grant_party_slug)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("find grant party: {error}"));
        sqlx::query("INSERT INTO partnerships (partnership_id, party_id) VALUES ($1, $2)")
            .bind(grant_partnership_id)
            .bind(grant_party_id)
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert grant partnership: {error}"));
        sqlx::query("INSERT INTO partnership_listing_source_grants (partnership_id, listing_source_id) VALUES ($1, $2)")
            .bind(grant_partnership_id)
            .bind(source_id.into_uuid())
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert target grant: {error}"));

        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin delete transaction: {error}"));
        let repository_factory = SqlxListingSourceRepositoryFactory::new();
        let mut repository = repository_factory.in_transaction(&mut transaction);
        let stored = repository
            .find_by_id_for_update(source_id)
            .await
            .unwrap_or_else(|error| panic!("lock listing source: {error}"))
            .unwrap_or_else(|| panic!("listing source missing before delete"));
        assert_eq!(
            None,
            repository
                .find_deletion_blocker(source_id)
                .await
                .unwrap_or_else(|error| panic!("check delete dependencies: {error}"))
        );
        repository
            .delete_unused(source_id, stored.version)
            .await
            .unwrap_or_else(|error| panic!("delete unused listing source: {error}"));
        drop(repository);
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit source deletion: {error}"));

        for query in [
            "SELECT EXISTS (SELECT 1 FROM listing_sources WHERE listing_source_id = $1)",
            "SELECT EXISTS (SELECT 1 FROM listing_source_ingestion_methods WHERE listing_source_id = $1)",
            "SELECT EXISTS (SELECT 1 FROM listing_source_web_crawl_ingestion_configurations WHERE listing_source_id = $1)",
            "SELECT EXISTS (SELECT 1 FROM listing_source_shopify_ingestion_configurations WHERE listing_source_id = $1)",
            "SELECT EXISTS (SELECT 1 FROM listing_source_woocommerce_ingestion_configurations WHERE listing_source_id = $1)",
            "SELECT EXISTS (SELECT 1 FROM partnership_listing_source_grants WHERE listing_source_id = $1)",
        ] {
            let exists = sqlx::query_scalar::<_, bool>(query)
                .bind(source_id.into_uuid())
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|error| panic!("check deleted source relation: {error}"));
            assert!(!exists, "deleted source relation remains");
        }
        let preserved = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM listing_sources WHERE listing_source_id = $1 AND operator_party_id = $2)",
        )
        .bind(other_source_id.into_uuid())
        .bind(other_party_id.into_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("check unrelated source: {error}"));
        assert!(preserved);
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_restrict_direct_source_delete_when_raw_stream_or_product_listing_exists() {
        let pool = get_postgres_client().await;
        let (raw_source_id, _) = insert_basic_source(&pool, "Raw blocker").await;
        sqlx::query("INSERT INTO product_listing_raw_streams (product_listing_raw_stream_id, listing_source_id, ingestion_method, source_record_key, source_record_key_sha256, latest_revision) VALUES ($1, $2, 'WEB_CRAWL', 'raw-only', $3, 0)")
            .bind(uuid::Uuid::now_v7())
            .bind(raw_source_id.into_uuid())
            .bind(vec![1_u8; 32])
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert raw stream: {error}"));
        let raw_error = sqlx::query("DELETE FROM listing_sources WHERE listing_source_id = $1")
            .bind(raw_source_id.into_uuid())
            .execute(&pool)
            .await
            .expect_err("raw-stream source delete must be restricted");
        assert!(matches!(
            raw_error,
            sqlx::Error::Database(ref error) if error.constraint() == Some("product_listing_raw_streams_listing_source_id_fkey")
        ));

        let (product_source_id, _) = insert_basic_source(&pool, "Product blocker").await;
        let product_listing_id = uuid::Uuid::now_v7();
        let event_id = uuid::Uuid::now_v7();
        let mut transaction = pool
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin product-listing seed transaction: {error}"));
        sqlx::query("INSERT INTO product_listings (product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id, embedding_source_event_id, listing_source_id, source_listing_id, lifecycle, url) VALUES ($1, $2, $3, $3, $3, $4, 'withdrawn-product', 'WITHDRAWN', 'https://delete-test.example/product')")
            .bind(product_listing_id)
            .bind(format!("withdrawn-product-{}", &product_listing_id.simple().to_string()[..6]))
            .bind(event_id)
            .bind(product_source_id.into_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap_or_else(|error| panic!("insert withdrawn product listing: {error}"));
        sqlx::query("INSERT INTO product_listing_events (event_id, product_listing_id, event_type, event_group, event_type_schema_version, payload, event_time) VALUES ($1, $2, 'PRODUCT_LISTING_DISCOVERED', 'DOMAIN', 1, $3, now())")
            .bind(event_id)
            .bind(product_listing_id)
            .bind(serde_json::json!({
                "title": null,
                "description": null,
                "listingSourceId": product_source_id.as_uuid().to_string(),
                "sourceListingId": "withdrawn-product",
                "pricing": {"price": null, "priceEstimateMin": null, "priceEstimateMax": null},
                "availability": null,
                "url": "https://delete-test.example/product",
                "imageCount": 0,
                "auction": null
            }))
            .execute(&mut *transaction)
            .await
            .unwrap_or_else(|error| panic!("insert withdrawn product event: {error}"));
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit product-listing seed: {error}"));
        let product_error = sqlx::query("DELETE FROM listing_sources WHERE listing_source_id = $1")
            .bind(product_source_id.into_uuid())
            .execute(&pool)
            .await
            .expect_err("product-listing source delete must be restricted");
        assert!(matches!(
            product_error,
            sqlx::Error::Database(ref error) if error.constraint() == Some("product_listings_listing_source_id_fkey")
        ));
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_return_auction_deletion_blocker_and_reject_direct_source_delete_when_auction_exists()
     {
        let pool = get_postgres_client().await;
        let party_id = PartyId::new();
        let source_id = ListingSourceId::new();
        let auction_id = uuid::Uuid::now_v7();
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(party_id.into_uuid())
            .bind(format!(
                "auction-blocker-party-{}",
                party_id.as_uuid().simple()
            ))
            .bind("Auction blocker operator")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert auction blocker party: {error}"));
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $3, $4, 'DEALER')",
        )
        .bind(source_id.into_uuid())
        .bind(format!(
            "auction-blocker-source-{}",
            source_id.as_uuid().simple()
        ))
        .bind("Auction blocker source")
        .bind(party_id.into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert auction blocker source: {error}"));
        sqlx::query(
            "INSERT INTO auctions (auction_id, listing_source_id, source_auction_id) VALUES ($1, $2, $3)",
        )
        .bind(auction_id)
        .bind(source_id.into_uuid())
        .bind("auction-blocker")
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert auction blocker auction: {error}"));

        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin auction blocker transaction: {error}"));
        let blocker = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut transaction)
            .find_deletion_blocker(source_id)
            .await
            .unwrap_or_else(|error| panic!("find auction deletion blocker: {error}"));
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit auction blocker transaction: {error}"));
        assert_eq!(Some(ListingSourceDeletionBlocker::Auctions), blocker);

        let delete_error = sqlx::query("DELETE FROM listing_sources WHERE listing_source_id = $1")
            .bind(source_id.into_uuid())
            .execute(&pool)
            .await
            .expect_err("auction source delete must be restricted");
        assert!(matches!(
            delete_error,
            sqlx::Error::Database(ref error)
                if error.constraint() == Some("auctions_listing_source_id_fkey")
        ));
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_reject_delayed_existing_source_proposal_after_source_delete_commits() {
        let pool = get_postgres_client().await;
        let (source_id, _) = insert_basic_source(&pool, "Delete race target").await;
        let applicant_user_id = insert_user(&pool).await;

        let mut delete_tx = pool
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin delete race transaction: {error}"));
        sqlx::query("SELECT 1 FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE")
            .bind(source_id.into_uuid())
            .execute(&mut *delete_tx)
            .await
            .unwrap_or_else(|error| panic!("lock delete race target: {error}"));

        let (proposal_pid_tx, proposal_pid_rx) = tokio::sync::oneshot::channel();
        let proposal_pool = pool.clone();
        let proposal = existing_source_proposal(source_id);
        let proposal_task = test_api::spawn_owned(async move {
            let mut tx = proposal_pool.begin().await?;
            let backend_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                .fetch_one(&mut *tx)
                .await?;
            let _ = proposal_pid_tx.send(backend_pid);
            sqlx::query(
                "INSERT INTO partnership_applications (partnership_application_id, applicant_user_id, business_state, proposal) VALUES ($1, $2, 'SUBMITTED', $3)",
            )
            .bind(uuid::Uuid::now_v7())
            .bind(applicant_user_id)
            .bind(proposal)
            .execute(&mut *tx)
            .await?;
            tx.commit().await
        });
        let proposal_pid = proposal_pid_rx
            .await
            .unwrap_or_else(|_| panic!("proposal transaction did not expose its backend"));
        wait_until_backend_waits_for_lock(&pool, proposal_pid).await;

        sqlx::query("DELETE FROM listing_sources WHERE listing_source_id = $1")
            .bind(source_id.into_uuid())
            .execute(&mut *delete_tx)
            .await
            .unwrap_or_else(|error| panic!("delete locked source: {error}"));
        delete_tx
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit source deletion: {error}"));

        let proposal_error = proposal_task
            .await
            .unwrap_or_else(|error| panic!("join delayed proposal task: {error}"))
            .expect_err("proposal must fail after committed source deletion");
        assert!(matches!(
            proposal_error,
            sqlx::Error::Database(ref error)
                if error.code().as_deref() == Some("23503")
                    && error.constraint() == Some("partnership_applications_existing_listing_source_id_fkey")
        ));
        let application_exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM partnership_applications WHERE applicant_user_id = $1)",
        )
        .bind(applicant_user_id)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("check delayed proposal persistence: {error}"));
        assert!(!application_exists);
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_observe_existing_source_proposal_after_its_key_share_lock_commits() {
        let pool = get_postgres_client().await;
        let (source_id, _) = insert_basic_source(&pool, "Proposal race target").await;
        let applicant_user_id = insert_user(&pool).await;
        let (proposal_ready_tx, proposal_ready_rx) = tokio::sync::oneshot::channel();
        let (commit_proposal_tx, commit_proposal_rx) = tokio::sync::oneshot::channel();
        let proposal_pool = pool.clone();
        let proposal = existing_source_proposal(source_id);
        let proposal_task = test_api::spawn_owned(async move {
            let mut tx = proposal_pool.begin().await?;
            sqlx::query(
                "INSERT INTO partnership_applications (partnership_application_id, applicant_user_id, business_state, proposal) VALUES ($1, $2, 'SUBMITTED', $3)",
            )
            .bind(uuid::Uuid::now_v7())
            .bind(applicant_user_id)
            .bind(proposal)
            .execute(&mut *tx)
            .await?;
            let _ = proposal_ready_tx.send(());
            let _ = commit_proposal_rx.await;
            tx.commit().await
        });
        proposal_ready_rx
            .await
            .unwrap_or_else(|_| panic!("proposal transaction did not acquire key-share lock"));

        let (delete_pid_tx, delete_pid_rx) = tokio::sync::oneshot::channel();
        let delete_pool = pool.clone();
        let delete_task = test_api::spawn_owned(async move {
            let mut tx = delete_pool.begin().await?;
            let backend_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
                .fetch_one(&mut *tx)
                .await?;
            let _ = delete_pid_tx.send(backend_pid);
            sqlx::query("SELECT 1 FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE")
                .bind(source_id.into_uuid())
                .execute(&mut *tx)
                .await?;
            let blocker = SqlxListingSourceRepository {
                connection: &mut tx,
            }
            .find_deletion_blocker(source_id)
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            Ok::<_, sqlx::Error>(blocker)
        });
        let delete_pid = delete_pid_rx
            .await
            .unwrap_or_else(|_| panic!("delete transaction did not expose its backend"));
        wait_until_backend_waits_for_lock(&pool, delete_pid).await;
        let _ = commit_proposal_tx.send(());

        proposal_task
            .await
            .unwrap_or_else(|error| panic!("join proposal transaction: {error}"))
            .unwrap_or_else(|error| panic!("commit proposal transaction: {error}"));
        let blocker = delete_task
            .await
            .unwrap_or_else(|error| panic!("join delete transaction: {error}"))
            .unwrap_or_else(|error| panic!("read delete blocker after proposal commit: {error}"));
        assert_eq!(
            Some(ListingSourceDeletionBlocker::ExistingSourcePartnershipApplication),
            blocker
        );
        let source_exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM listing_sources WHERE listing_source_id = $1)",
        )
        .bind(source_id.into_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("check proposal-won source: {error}"));
        assert!(source_exists);
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_fail_read_when_declared_ingestion_configuration_is_missing() {
        let pool = get_postgres_client().await;
        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());

        for method in [
            ListingIngestionMethod::WebCrawl,
            ListingIngestionMethod::Shopify,
            ListingIngestionMethod::Woocommerce,
        ] {
            let mut transaction = unit_of_work
                .begin()
                .await
                .unwrap_or_else(|error| panic!("begin missing-configuration read: {error}"));
            let source =
                insert_source_with_missing_declared_configuration(transaction.connection(), method)
                    .await;
            let result = SqlxListingSourceRepositoryFactory::new()
                .in_transaction(&mut transaction)
                .find_by_id(source.id())
                .await;

            assert_configuration_mismatch(result, method);
            drop(transaction);
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_fail_update_without_recreating_missing_declared_ingestion_configuration() {
        let pool = get_postgres_client().await;
        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool.clone());
        let expected = ListingSourceStorageVersion::try_from(1_i64)
            .unwrap_or_else(|error| panic!("invalid test storage version: {error}"));

        for method in [
            ListingIngestionMethod::WebCrawl,
            ListingIngestionMethod::Shopify,
            ListingIngestionMethod::Woocommerce,
        ] {
            let mut transaction = unit_of_work
                .begin()
                .await
                .unwrap_or_else(|error| panic!("begin missing-configuration update: {error}"));
            let source =
                insert_source_with_missing_declared_configuration(transaction.connection(), method)
                    .await;
            let configuration = configuration_for(method);
            let result = SqlxListingSourceRepositoryFactory::new()
                .in_transaction(&mut transaction)
                .update(&source, &configuration, expected)
                .await;

            assert_configuration_mismatch(result, method);

            let state = sqlx::query_as::<_, (i64, bool)>(
                r#"
                SELECT
                    version,
                    EXISTS (
                        SELECT 1
                        FROM listing_source_web_crawl_ingestion_configurations
                        WHERE listing_source_id = $1
                        UNION ALL
                        SELECT 1
                        FROM listing_source_shopify_ingestion_configurations
                        WHERE listing_source_id = $1
                        UNION ALL
                        SELECT 1
                        FROM listing_source_woocommerce_ingestion_configurations
                        WHERE listing_source_id = $1
                    )
                FROM listing_sources
                WHERE listing_source_id = $1
                "#,
            )
            .bind(source.id().into_uuid())
            .fetch_one(&mut *transaction.connection())
            .await
            .unwrap_or_else(|error| panic!("read source after rejected update: {error}"));
            assert_eq!((1, false), state, "update changed corrupted source");
            drop(transaction);
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_reject_orphan_web_crawl_configuration() {
        let pool = get_postgres_client().await;
        let operator_party_id = PartyId::new();
        let source_id = ListingSourceId::new();
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(operator_party_id.into_uuid())
            .bind(format!(
                "orphan-web-crawl-operator-{}",
                operator_party_id.as_uuid().simple()
            ))
            .bind("Orphan WebCrawl operator")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert operator party: {error}"));
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $3, $4, 'DEALER')",
        )
        .bind(source_id.into_uuid())
        .bind(format!(
            "orphan-web-crawl-source-{}",
            source_id.as_uuid().simple()
        ))
        .bind("Orphan WebCrawl source")
        .bind(operator_party_id.into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert listing source: {error}"));
        sqlx::query(
            "INSERT INTO listing_source_web_crawl_ingestion_configurations (listing_source_id) VALUES ($1)",
        )
        .bind(source_id.into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert orphan WebCrawl configuration: {error}"));

        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool);
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin transaction: {error}"));
        let result = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut transaction)
            .find_by_id(source_id)
            .await;

        assert!(matches!(
            result,
            Err(ListingSourceRepositoryError::InvalidPersistedState { .. })
        ));
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_reject_wrong_version_persisted_operator_party_id() {
        let pool = get_postgres_client().await;
        let operator_party_id = uuid::Uuid::new_v4();
        let source_id = ListingSourceId::new();
        let slug = ListingSourceSlugId::raw("wrong-version-operator-source")
            .unwrap_or_else(|error| panic!("valid test source slug: {error}"));
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(operator_party_id)
            .bind("wrong-version-source-operator")
            .bind("Wrong version source operator")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert wrong-version source operator: {error}"));
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $3, $4, 'DEALER')",
        )
        .bind(source_id.into_uuid())
        .bind(slug.as_ref())
        .bind("Wrong version operator source")
        .bind(operator_party_id)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert source with wrong-version operator: {error}"));

        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool);
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin wrong-version read transaction: {error}"));
        let result = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut transaction)
            .find_by_slug(&slug)
            .await;

        assert!(matches!(
            result,
            Err(ListingSourceRepositoryError::InvalidPersistedState { .. })
        ));
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_reject_wrong_version_persisted_listing_source_id() {
        let pool = get_postgres_client().await;
        let operator_party_id = PartyId::new();
        let slug = ListingSourceSlugId::raw("wrong-version-source")
            .unwrap_or_else(|error| panic!("valid test source slug: {error}"));
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(operator_party_id.into_uuid())
            .bind("wrong-version-source-operator")
            .bind("Wrong version source operator")
            .execute(&pool)
            .await
            .unwrap_or_else(|error| panic!("insert wrong-version source operator: {error}"));
        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $3, $4, 'DEALER')",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(slug.as_ref())
        .bind("Wrong version source")
        .bind(operator_party_id.into_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert wrong-version source: {error}"));

        let unit_of_work = platform_postgres::SqlxUnitOfWork::new(pool);
        let mut transaction = unit_of_work
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin wrong-version read transaction: {error}"));
        let result = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut transaction)
            .find_by_slug(&slug)
            .await;

        assert!(matches!(
            result,
            Err(ListingSourceRepositoryError::InvalidPersistedState { .. })
        ));
    }

    fn hmac_sha256(secret: &[u8], body: &[u8]) -> Result<Vec<u8>, openssl::error::ErrorStack> {
        use openssl::{hash::MessageDigest, pkey::PKey, sign::Signer};
        let key = PKey::hmac(secret)?;
        let mut signer = Signer::new(MessageDigest::sha256(), &key)?;
        signer.update(body)?;
        signer.sign_to_vec()
    }

    #[test]
    fn should_reject_unknown_or_noncanonical_persisted_currency_and_language() {
        assert!(parse_optional_currency(Some("INVALID")).is_err());
        assert!(parse_optional_currency(Some("eur")).is_err());
        assert!(parse_optional_language(Some("INVALID")).is_err());
    }

    #[aura_integration_test(services=[BUSINESS_SCHEMA], isolated = true)]
    async fn unrelated_source_edit_preserves_import_authority_and_woocommerce_configuration() {
        let pool = get_postgres_client().await;
        let (id, _) = insert_basic_source(&pool, "Shipping source").await;
        sqlx::query("INSERT INTO listing_source_ingestion_methods VALUES($1,'WOOCOMMERCE')")
            .bind(id.into_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO listing_source_woocommerce_ingestion_configurations(listing_source_id,webhook_secret) VALUES($1,'synthetic-secret')").bind(id.into_uuid()).execute(&pool).await.unwrap();
        let revision: i64 = sqlx::query_scalar(
            "SELECT revision FROM shipping_import_authority WHERE listing_source_id=$1",
        )
        .bind(id.into_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
        let uow = platform_postgres::SqlxUnitOfWork::new(pool.clone());
        let mut tx = uow.begin().await.unwrap();
        let stored = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut tx)
            .find_by_id(id)
            .await
            .unwrap()
            .unwrap();
        let mut source = stored.source;
        source.rename("Renamed source".try_into().unwrap());
        let renamed = SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut tx)
            .update(&source, &stored.configuration, stored.version)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let binding:String=sqlx::query_scalar("SELECT webhook_secret FROM listing_source_woocommerce_ingestion_configurations WHERE listing_source_id=$1").bind(id.into_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!("synthetic-secret", binding);
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT shipping_import_current($1,$2)")
                .bind(id.into_uuid())
                .bind(revision)
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        source.replace_ingestion_methods(HashSet::from([ListingIngestionMethod::PartnerApi]));
        let mut tx = uow.begin().await.unwrap();
        SqlxListingSourceRepositoryFactory::new()
            .in_transaction(&mut tx)
            .update(
                &source,
                &ListingSourceIngestionConfigurations(vec![
                    ListingIngestionConfiguration::PartnerApi,
                ]),
                renamed.version,
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(
            !sqlx::query_scalar::<_, bool>("SELECT shipping_import_current($1,$2)")
                .bind(id.into_uuid())
                .bind(revision)
                .fetch_one(&pool)
                .await
                .unwrap()
        );
    }
}
