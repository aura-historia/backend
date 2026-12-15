#![allow(dead_code)]

use crate::title_translation_revision;
use crate::{
    object_id::try_from_uuid,
    product_listing_auction::{
        ProductListingAuctionParts, auction_from_parts, auction_write_parts,
    },
};
use application::error::box_error;
use domain_primitives::event_id::EventId;
use domain_primitives::versioned::Versioned;

use indexmap::IndexSet;
use listing_source_core::ContentNoticeReference;
use localization::Language;
use localization::Localized;
use money::Currency;
use money::{MonetaryAmount, Price};
use product_listing_core::description::Description;
use product_listing_core::listing_availability::ListingAvailability;
use product_listing_core::listing_lifecycle::ListingLifecycle;
use product_listing_core::listing_takedown::{ListingTakedown, ListingTakedownReason};
use product_listing_core::product_listing::{
    ListingSaleObservation, ProductListing, ProductListingPricing, RehydratedProductListingState,
};
use product_listing_core::product_listing_id::{ProductListingId, ProductListingKey};
use product_listing_core::product_listing_image::ProductListingImage;
use product_listing_core::product_listing_price::{PriceRange, ProductListingPrice};
use product_listing_core::product_listing_slug_id::ProductListingSlugId;

use product_listing_core::source_listing_id::SourceListingId;
use product_listing_core::title::Title;
use product_listing_service::ports::product_listing_repository::{
    ProductListingContentSourceEffect, ProductListingRepository, ProductListingRepositoryError,
    ProductListingRepositoryFactory, ProductListingStorageVersion, ProductListingWriteEffects,
    VersionedProductListing,
};
use serde::{Deserialize, Serialize};

use sqlx::PgConnection;

use time::OffsetDateTime;
use url::Url;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxProductListingRepositoryFactory;

struct SqlxProductListingRepository<'tx> {
    connection: &'tx mut PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
struct ProductListingRow {
    product_listing_id: uuid::Uuid,
    product_listing_title_slug_id: String,
    version: i64,
    current_event_id: uuid::Uuid,
    listing_source_id: uuid::Uuid,
    source_listing_id: String,
    title_text: Option<String>,
    title_language: Option<String>,
    description_text: Option<String>,
    description_language: Option<String>,
    price_kind: Option<String>,
    price_amount: Option<i64>,
    price_max_amount: Option<i64>,
    price_currency: Option<String>,
    price_estimate_min_amount: Option<i64>,
    price_estimate_min_currency: Option<String>,
    price_estimate_max_amount: Option<i64>,
    price_estimate_max_currency: Option<String>,
    sale_observation_fx_rate_id: Option<uuid::Uuid>,
    sale_observed_at: Option<OffsetDateTime>,
    availability: Option<String>,
    lifecycle: String,
    takedown_reason: Option<String>,
    takedown_content_notice_id: Option<uuid::Uuid>,
    taken_down_at: Option<OffsetDateTime>,
    taken_down_by: Option<uuid::Uuid>,
    url: String,
    product_images: serde_json::Value,
    delivery_configuration: Option<serde_json::Value>,
    embedding: Option<Vec<f32>>,
    auction_id: Option<uuid::Uuid>,
    lot_number: Option<String>,
    catalogue_position: Option<i64>,
    lot_bidding_opens_at: Option<OffsetDateTime>,
    lot_scheduled_closes_at: Option<OffsetDateTime>,
    lot_reported_closed_at: Option<OffsetDateTime>,
    created: OffsetDateTime,
    updated: OffsetDateTime,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProductListingImageJson {
    url: String,
}

impl SqlxProductListingRepositoryFactory {
    pub fn new() -> Self {
        Self
    }
}

impl ProductListingRepositoryFactory<platform_postgres::SqlxTransaction>
    for SqlxProductListingRepositoryFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut platform_postgres::SqlxTransaction,
    ) -> impl ProductListingRepository + 'tx {
        SqlxProductListingRepository {
            connection: tx.connection(),
        }
    }
}

enum TitleTranslationEffect {
    Keep,
    Carry { replaced: EventId },
    Discard,
}

impl SqlxProductListingRepository<'_> {
    /// The listing's content revision at `expected_version`; a newer version is a conflict.
    async fn content_source_at_version(
        &mut self,
        id: ProductListingId,
        expected_version: i64,
    ) -> Result<EventId, ProductListingRepositoryError> {
        let content_source = sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT content_source_event_id FROM product_listings WHERE product_listing_id = $1 AND version = $2 FOR UPDATE",
        )
        .bind(id.as_uuid())
        .bind(expected_version)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(ProductListingUpdateSqlxError)?
        .ok_or(ProductListingRepositoryError::ConcurrencyConflict)?;
        try_from_uuid(content_source, "content source event ID")
            .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)
    }

    async fn find_by_id_scoped(
        &mut self,
        id: ProductListingId,
        source: Option<listing_source_core::ListingSourceId>,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        let row = sqlx::query_as::<_, ProductListingRow>(
            r#"
            SELECT
                product_listings.product_listing_id, product_listing_title_slug_id, version, current_event_id, product_listings.listing_source_id, source_listing_id,
                title_text, title_language, description_text, description_language,
                price_kind, price_amount, price_max_amount, price_currency, price_estimate_min_amount,
                price_estimate_min_currency, price_estimate_max_amount,
                price_estimate_max_currency, sale_observation_fx_rate_id, sale_observed_at, availability, lifecycle,
                takedown_reason, takedown_content_notice_id, taken_down_at, taken_down_by, url,
                product_images, delivery_configuration, embedding,
                auction_id, lot_number, catalogue_position, lot_bidding_opens_at,
                lot_scheduled_closes_at, lot_reported_closed_at,
                product_listings.created, product_listings.updated
            FROM product_listings
            WHERE product_listings.product_listing_id = $1
              AND ($2::uuid IS NULL OR product_listings.listing_source_id = $2)
            "#,
        )
        .bind(id.as_uuid())
        .bind(source.as_ref().map(|source| source.as_uuid()))
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(ProductListingLookupByIdSqlxError)?;

        row.map(TryInto::try_into).transpose()
    }
}

#[async_trait::async_trait]
impl ProductListingRepository for SqlxProductListingRepository<'_> {
    async fn find_by_id(
        &mut self,
        id: ProductListingId,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        self.find_by_id_scoped(id, None).await
    }

    async fn find_by_id_in_source(
        &mut self,
        source: listing_source_core::ListingSourceId,
        id: ProductListingId,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        self.find_by_id_scoped(id, Some(source)).await
    }

    async fn find_by_key(
        &mut self,
        key: &ProductListingKey,
    ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
        let row = sqlx::query_as::<_, ProductListingRow>(
            r#"
            SELECT
                product_listings.product_listing_id, product_listing_title_slug_id, version, current_event_id, product_listings.listing_source_id, source_listing_id,
                title_text, title_language, description_text, description_language,
                price_kind, price_amount, price_max_amount, price_currency, price_estimate_min_amount,
                price_estimate_min_currency, price_estimate_max_amount,
                price_estimate_max_currency, sale_observation_fx_rate_id, sale_observed_at, availability, lifecycle,
                takedown_reason, takedown_content_notice_id, taken_down_at, taken_down_by, url,
                product_images, delivery_configuration, embedding,
                auction_id, lot_number, catalogue_position, lot_bidding_opens_at,
                lot_scheduled_closes_at, lot_reported_closed_at,
                product_listings.created, product_listings.updated
            FROM product_listings
            WHERE product_listings.listing_source_id = $1
              AND product_listings.source_listing_id = $2
            "#,
        )
        .bind(key.listing_source_id.as_uuid())
        .bind(key.source_listing_id.as_ref())
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(ProductListingLookupByKeySqlxError)?;

        row.map(TryInto::try_into).transpose()
    }

    async fn insert(
        &mut self,
        product: &ProductListing,
        current_event_id: EventId,
    ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
        let pricing = product.pricing();
        let title = product.title();
        let description = product.description();
        let (price_kind, price_amount, price_max_amount, price_currency) =
            product_listing_price_to_parts(pricing.price)
                .map_err(|_| ProductListingRepositoryError::ProductListingInsertFailed)?;
        let price_estimate_min_amount = pricing
            .price_estimate_min
            .map(|value| amount_to_i64(value.monetary_amount))
            .transpose()
            .map_err(|_| ProductListingRepositoryError::ProductListingInsertFailed)?;
        let price_estimate_max_amount = pricing
            .price_estimate_max
            .map(|value| amount_to_i64(value.monetary_amount))
            .transpose()
            .map_err(|_| ProductListingRepositoryError::ProductListingInsertFailed)?;
        let product_images = images_to_json(product.images())
            .map_err(|_| ProductListingRepositoryError::ProductListingInsertFailed)?;
        let auction = auction_write_parts(product.auction());
        let version = sqlx::query_scalar::<_, i64>(
            r#"
            INSERT INTO product_listings (
                product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id,
                embedding_source_event_id, listing_source_id, source_listing_id, title_text, title_language,
                description_text, description_language, price_kind, price_amount, price_currency,
                price_estimate_min_amount, price_estimate_min_currency, price_estimate_max_amount,
                price_estimate_max_currency, sale_observation_fx_rate_id, sale_observed_at,
                availability, lifecycle, url, product_images,
                auction_id, lot_number, catalogue_position, lot_bidding_opens_at,
                lot_scheduled_closes_at, lot_reported_closed_at, delivery_configuration,
                price_max_amount
            ) VALUES (
                $1, $2, $3, $3, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30
            )
            RETURNING version
            "#,
        )
        .bind(product.id().as_uuid())
        .bind(product.title_slug_id().as_ref().to_owned())
        .bind(current_event_id.as_uuid())
        .bind(product.listing_source_id().as_uuid())
        .bind(product.source_listing_id().as_ref().to_owned())
        .bind(title.map(|value| value.payload.as_ref().to_owned()))
        .bind(title.map(|value| value.localization.as_str().to_owned()))
        .bind(description.map(|value| value.payload.as_ref().to_owned()))
        .bind(description.map(|value| value.localization.as_str().to_owned()))
        .bind(price_kind)
        .bind(price_amount)
        .bind(price_currency)
        .bind(price_estimate_min_amount)
        .bind(
            pricing
                .price_estimate_min
                .map(|value| value.currency.as_str().to_owned()),
        )
        .bind(price_estimate_max_amount)
        .bind(
            pricing
                .price_estimate_max
                .map(|value| value.currency.as_str().to_owned()),
        )
        .bind(
            product
                .sale_observation()
                .map(|value| value.fx_rate_id().into_uuid()),
        )
        .bind(product.sale_observation().map(|value| value.observed_at()))
        .bind(product.availability().map(ListingAvailability::as_str))
        .bind(product.lifecycle().as_str())
        .bind(product.url().to_string())
        .bind(product_images)
        .bind(auction.auction_id)
        .bind(auction.lot_number)
        .bind(auction.catalogue_position)
        .bind(auction.lot_bidding_opens_at)
        .bind(auction.lot_scheduled_closes_at)
        .bind(auction.lot_reported_closed_at)
        .bind(product.delivery().map(crate::delivery_codec::encode).transpose().map_err(|source|ProductListingRepositoryError::InvalidDeliveryPersisted {source})?)
        .bind(price_max_amount)
        .fetch_one(&mut *self.connection)
        .await
        .map_err(ProductListingInsertSqlxError)?;

        let version = ProductListingStorageVersion::try_from(version)
            .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?;
        Ok(Versioned::new(product.clone(), version))
    }

    async fn update(
        &mut self,
        product: &ProductListing,
        expected_version: ProductListingStorageVersion,
        current_event_id: EventId,
        effects: ProductListingWriteEffects,
    ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
        let pricing = product.pricing();
        let title = product.title();
        let description = product.description();
        let (price_kind, price_amount, price_max_amount, price_currency) =
            product_listing_price_to_parts(pricing.price)
                .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        let price_estimate_min_amount = pricing
            .price_estimate_min
            .map(|value| amount_to_i64(value.monetary_amount))
            .transpose()
            .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        let price_estimate_max_amount = pricing
            .price_estimate_max
            .map(|value| amount_to_i64(value.monetary_amount))
            .transpose()
            .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        let product_images = images_to_json(product.images())
            .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        let auction = auction_write_parts(product.auction());
        let takedown = TakedownParts::of(product);
        let expected_version = i64::try_from(expected_version.into_inner())
            .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        // The replaced revision is read before the update overwrites it.
        let translations = match effects.content_source {
            ProductListingContentSourceEffect::Keep => TitleTranslationEffect::Keep,
            ProductListingContentSourceEffect::AdvanceKeepingTitle => {
                TitleTranslationEffect::Carry {
                    replaced: self
                        .content_source_at_version(product.id(), expected_version)
                        .await?,
                }
            }
            ProductListingContentSourceEffect::AdvanceWithNewTitle => {
                TitleTranslationEffect::Discard
            }
        };
        let version = sqlx::query_scalar::<_, i64>(
            r#"
            UPDATE product_listings
            SET
                current_event_id = $1,
                embedding_source_event_id = CASE WHEN $2 THEN $1 ELSE embedding_source_event_id END,
                content_source_event_id = CASE WHEN $29 THEN $1 ELSE content_source_event_id END,
                title_text = $3,
                title_language = $4,
                description_text = $5,
                description_language = $6,
                price_kind = $7,
                price_amount = $8,
                price_max_amount = $30,
                price_currency = $9,
                price_estimate_min_amount = $10,
                price_estimate_min_currency = $11,
                price_estimate_max_amount = $12,
                price_estimate_max_currency = $13,
                sale_observation_fx_rate_id = $14,
                sale_observed_at = $15,
                availability = $16,
                lifecycle = $17,
                url = $18,
                product_images = $19,
                auction_id = $20,
                lot_number = $21,
                catalogue_position = $22,
                lot_bidding_opens_at = $23,
                lot_scheduled_closes_at = $24,
                lot_reported_closed_at = $25,
                delivery_configuration = $28,
                takedown_reason = $31,
                takedown_content_notice_id = $32,
                taken_down_at = $33,
                taken_down_by = $34,
                version = version + 1,
                projection_version = projection_version + 1,
                updated = aura_advance_updated(updated)
            WHERE product_listing_id = $26 AND version = $27
            RETURNING version
            "#,
        )
        .bind(current_event_id.as_uuid())
        .bind(effects.advance_embedding_source)
        .bind(title.map(|value| value.payload.as_ref().to_owned()))
        .bind(title.map(|value| value.localization.as_str().to_owned()))
        .bind(description.map(|value| value.payload.as_ref().to_owned()))
        .bind(description.map(|value| value.localization.as_str().to_owned()))
        .bind(price_kind)
        .bind(price_amount)
        .bind(price_currency)
        .bind(price_estimate_min_amount)
        .bind(
            pricing
                .price_estimate_min
                .map(|value| value.currency.as_str().to_owned()),
        )
        .bind(price_estimate_max_amount)
        .bind(
            pricing
                .price_estimate_max
                .map(|value| value.currency.as_str().to_owned()),
        )
        .bind(
            product
                .sale_observation()
                .map(|value| value.fx_rate_id().into_uuid()),
        )
        .bind(product.sale_observation().map(|value| value.observed_at()))
        .bind(product.availability().map(ListingAvailability::as_str))
        .bind(product.lifecycle().as_str())
        .bind(product.url().to_string())
        .bind(product_images)
        .bind(auction.auction_id)
        .bind(auction.lot_number)
        .bind(auction.catalogue_position)
        .bind(auction.lot_bidding_opens_at)
        .bind(auction.lot_scheduled_closes_at)
        .bind(auction.lot_reported_closed_at)
        .bind(product.id().as_uuid())
        .bind(expected_version)
        .bind(
            product
                .delivery()
                .map(crate::delivery_codec::encode)
                .transpose()
                .map_err(
                    |source| ProductListingRepositoryError::InvalidDeliveryPersisted { source },
                )?,
        )
        .bind(effects.content_source.advances())
        .bind(price_max_amount)
        .bind(takedown.reason)
        .bind(takedown.content_notice_id)
        .bind(takedown.taken_down_at)
        .bind(takedown.taken_down_by)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(ProductListingUpdateSqlxError)?
        .ok_or(ProductListingRepositoryError::ConcurrencyConflict)?;

        match translations {
            TitleTranslationEffect::Keep => Ok(()),
            TitleTranslationEffect::Carry { replaced } => {
                title_translation_revision::carry_title_translations(
                    self.connection,
                    product.id(),
                    replaced,
                    current_event_id,
                )
                .await
            }
            TitleTranslationEffect::Discard => {
                title_translation_revision::discard_title_translations(
                    self.connection,
                    product.id(),
                )
                .await
            }
        }
        .map_err(ProductListingUpdateSqlxError)?;

        let version = ProductListingStorageVersion::try_from(version)
            .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?;
        Ok(Versioned::new(product.clone(), version))
    }

    async fn keep_withdrawn(
        &mut self,
        product: &ProductListing,
        expected_version: ProductListingStorageVersion,
    ) -> Result<(), ProductListingRepositoryError> {
        let expected_version = i64::try_from(expected_version.into_inner())
            .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        // The record goes before the listing, in the order the listings job consumes it before
        // restoring the listing, so either this withdrawal or the restore wins, never both.
        sqlx::query(
            "DELETE FROM listing_source_withdrawn_listings \
             WHERE listing_source_id = $1 AND product_listing_id = $2",
        )
        .bind(product.listing_source_id().into_uuid())
        .bind(product.id().as_uuid())
        .execute(&mut *self.connection)
        .await
        .map_err(ProductListingUpdateSqlxError)?;
        sqlx::query_scalar::<_, i32>(
            "SELECT 1 FROM product_listings \
             WHERE product_listing_id = $1 AND version = $2 FOR UPDATE",
        )
        .bind(product.id().as_uuid())
        .bind(expected_version)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(ProductListingUpdateSqlxError)?
        .ok_or(ProductListingRepositoryError::ConcurrencyConflict)?;
        Ok(())
    }

    async fn record_takedown(
        &mut self,
        product: &ProductListing,
        expected_version: ProductListingStorageVersion,
    ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
        self.keep_withdrawn(product, expected_version).await?;
        let expected_version = i64::try_from(expected_version.into_inner())
            .map_err(|_| ProductListingRepositoryError::ProductListingUpdateFailed)?;
        let takedown = TakedownParts::of(product);
        // Nothing projected changes, so neither the projection version nor the current event
        // moves.
        let version = sqlx::query_scalar::<_, i64>(
            r#"
            UPDATE product_listings
            SET
                takedown_reason = $1,
                takedown_content_notice_id = $2,
                taken_down_at = $3,
                taken_down_by = $4,
                version = version + 1,
                updated = aura_advance_updated(updated)
            WHERE product_listing_id = $5 AND version = $6
            RETURNING version
            "#,
        )
        .bind(takedown.reason)
        .bind(takedown.content_notice_id)
        .bind(takedown.taken_down_at)
        .bind(takedown.taken_down_by)
        .bind(product.id().as_uuid())
        .bind(expected_version)
        .fetch_optional(&mut *self.connection)
        .await
        .map_err(ProductListingUpdateSqlxError)?
        .ok_or(ProductListingRepositoryError::ConcurrencyConflict)?;
        let version = ProductListingStorageVersion::try_from(version)
            .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?;
        Ok(Versioned::new(product.clone(), version))
    }
}

/// The takedown columns of a listing, all `NULL` when it is not taken down.
struct TakedownParts {
    reason: Option<&'static str>,
    content_notice_id: Option<uuid::Uuid>,
    taken_down_at: Option<OffsetDateTime>,
    taken_down_by: Option<uuid::Uuid>,
}

impl TakedownParts {
    fn of(product: &ProductListing) -> Self {
        let takedown = product.takedown();
        Self {
            reason: takedown.map(|takedown| takedown.reason.code()),
            content_notice_id: takedown
                .and_then(|takedown| takedown.reason.content_notice())
                .map(ContentNoticeReference::into_uuid),
            taken_down_at: takedown.map(|takedown| takedown.taken_down_at),
            taken_down_by: takedown.map(|takedown| takedown.taken_down_by.into_uuid()),
        }
    }
}

/// Rebuilds a takedown from its columns: all absent, or a consistent reason with its time and
/// administrator.
pub(crate) fn takedown_from_parts(
    reason: Option<&str>,
    content_notice_id: Option<uuid::Uuid>,
    taken_down_at: Option<OffsetDateTime>,
    taken_down_by: Option<uuid::Uuid>,
) -> Result<Option<ListingTakedown>, ProductListingRepositoryError> {
    let invalid = || ProductListingRepositoryError::InvalidListingTakedownPersisted;
    match (reason, taken_down_at, taken_down_by) {
        (None, None, None) if content_notice_id.is_none() => Ok(None),
        (Some(reason), Some(taken_down_at), Some(taken_down_by)) => Ok(Some(ListingTakedown {
            reason: ListingTakedownReason::from_parts(
                reason,
                content_notice_id.map(ContentNoticeReference::from_uuid),
            )
            .map_err(|_| invalid())?,
            taken_down_at,
            taken_down_by: try_from_uuid(taken_down_by, "takedown administrator")
                .map_err(|_| invalid())?,
        })),
        _ => Err(invalid()),
    }
}

impl TryFrom<ProductListingRow> for VersionedProductListing {
    type Error = ProductListingRepositoryError;

    fn try_from(row: ProductListingRow) -> Result<Self, Self::Error> {
        let _created = row.created;
        let _updated = row.updated;
        let title = localized_title_from_row(&row)?;
        let description = localized_description_from_row(&row)?;
        let source_listing_id = SourceListingId::try_from(row.source_listing_id)
            .map_err(|_| ProductListingRepositoryError::InvalidSourceListingIdPersisted)?;
        let auction = auction_from_parts(ProductListingAuctionParts {
            auction_id: row.auction_id,
            lot_number: row.lot_number,
            catalogue_position: row.catalogue_position,
            lot_bidding_opens_at: row.lot_bidding_opens_at,
            lot_scheduled_closes_at: row.lot_scheduled_closes_at,
            lot_reported_closed_at: row.lot_reported_closed_at,
        })
        .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?;
        let product = ProductListing::rehydrate(RehydratedProductListingState {
            delivery: row
                .delivery_configuration
                .map(crate::delivery_codec::decode)
                .transpose()
                .map_err(
                    |source| ProductListingRepositoryError::InvalidDeliveryPersisted { source },
                )?,
            id: try_from_uuid(row.product_listing_id, "ProductListing ID")
                .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?,
            title_slug_id: ProductListingSlugId::raw(&row.product_listing_title_slug_id)
                .map_err(|_| ProductListingRepositoryError::InvalidProductListingSlugPersisted)?,
            listing_source_id: try_from_uuid(row.listing_source_id, "ListingSource ID")
                .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?,
            source_listing_id,
            title,
            description,
            pricing: ProductListingPricing {
                price: product_listing_price_from_parts(
                    row.price_kind,
                    row.price_amount,
                    row.price_max_amount,
                    row.price_currency,
                )?,
                price_estimate_min: price_from_parts(
                    row.price_estimate_min_amount,
                    row.price_estimate_min_currency,
                )?,
                price_estimate_max: price_from_parts(
                    row.price_estimate_max_amount,
                    row.price_estimate_max_currency,
                )?,
            },
            sale_observation: sale_observation_from_parts(
                row.sale_observed_at,
                row.sale_observation_fx_rate_id,
            )?,
            availability: parse_listing_availability(row.availability.as_deref())?,
            lifecycle: parse_listing_lifecycle(&row.lifecycle)?,
            takedown: takedown_from_parts(
                row.takedown_reason.as_deref(),
                row.takedown_content_notice_id,
                row.taken_down_at,
                row.taken_down_by,
            )?,
            url: Url::parse(&row.url)
                .map_err(|_| ProductListingRepositoryError::InvalidProductListingUrlPersisted)?,
            images: images_from_json(row.product_images)?,
            auction,
        })
        .map_err(|error| match error {
            product_listing_core::product_listing::RehydrateProductListingError::DeliverySourceMismatch => {
                ProductListingRepositoryError::InvalidDeliveryPersisted { source: box_error(error) }
            }
            _ => ProductListingRepositoryError::InvalidAggregateStatePersisted,
        })?;

        let _current_event_id = try_from_uuid::<EventId>(row.current_event_id, "current event ID")
            .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?;
        Ok(Versioned {
            value: product,
            version: ProductListingStorageVersion::try_from(row.version)
                .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?,
        })
    }
}

pub(crate) fn sale_observation_from_parts(
    observed_at: Option<OffsetDateTime>,
    fx_rate_id: Option<uuid::Uuid>,
) -> Result<Option<ListingSaleObservation>, ProductListingRepositoryError> {
    match (observed_at, fx_rate_id) {
        (Some(observed_at), Some(fx_rate_id)) => Ok(Some(ListingSaleObservation::new(
            observed_at,
            try_from_uuid(fx_rate_id, "sale observation FX rate ID")
                .map_err(|_| ProductListingRepositoryError::InvalidAggregateStatePersisted)?,
        ))),
        (None, None) => Ok(None),
        _ => Err(ProductListingRepositoryError::InvalidAggregateStatePersisted),
    }
}

fn amount_to_i64(amount: MonetaryAmount) -> Result<i64, ()> {
    i64::try_from(u64::from(amount)).map_err(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProductListingPriceKind {
    Monetary,
    Range,
    OnRequest,
}

impl ProductListingPriceKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Monetary => "MONETARY",
            Self::Range => "RANGE",
            Self::OnRequest => "ON_REQUEST",
        }
    }

    fn parse(value: &str) -> Result<Self, ProductListingRepositoryError> {
        match value {
            "MONETARY" => Ok(Self::Monetary),
            "RANGE" => Ok(Self::Range),
            "ON_REQUEST" => Ok(Self::OnRequest),
            _ => Err(ProductListingRepositoryError::InvalidProductListingPriceKindPersisted),
        }
    }
}

/// The price columns of a listing: kind, amount (a range's lower bound), a range's upper bound
/// and currency.
type ProductListingPriceParts = (
    Option<&'static str>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

fn product_listing_price_to_parts(
    price: Option<ProductListingPrice>,
) -> Result<ProductListingPriceParts, ()> {
    match price {
        None => Ok((None, None, None, None)),
        Some(ProductListingPrice::Monetary(price)) => Ok((
            Some(ProductListingPriceKind::Monetary.as_str()),
            Some(amount_to_i64(price.monetary_amount)?),
            None,
            Some(price.currency.as_str().to_owned()),
        )),
        Some(ProductListingPrice::Range(range)) => Ok((
            Some(ProductListingPriceKind::Range.as_str()),
            Some(amount_to_i64(range.min().monetary_amount)?),
            Some(amount_to_i64(range.max().monetary_amount)?),
            Some(range.currency().as_str().to_owned()),
        )),
        Some(ProductListingPrice::OnRequest) => Ok((
            Some(ProductListingPriceKind::OnRequest.as_str()),
            None,
            None,
            None,
        )),
    }
}

pub(crate) fn product_listing_price_from_parts(
    kind: Option<String>,
    amount: Option<i64>,
    max_amount: Option<i64>,
    currency: Option<String>,
) -> Result<Option<ProductListingPrice>, ProductListingRepositoryError> {
    let Some(kind) = kind else {
        return match (amount, max_amount, currency) {
            (None, None, None) => Ok(None),
            _ => Err(ProductListingRepositoryError::InvalidProductListingPricePersisted),
        };
    };

    match (
        ProductListingPriceKind::parse(&kind)?,
        amount,
        max_amount,
        currency,
    ) {
        (ProductListingPriceKind::Monetary, Some(amount), None, Some(currency)) => Ok(Some(
            ProductListingPrice::Monetary(persisted_price(amount, &currency)?),
        )),
        (ProductListingPriceKind::Range, Some(min), Some(max), Some(currency)) => PriceRange::new(
            persisted_price(min, &currency)?,
            persisted_price(max, &currency)?,
        )
        .map(|range| Some(ProductListingPrice::Range(range)))
        .map_err(|_| ProductListingRepositoryError::InvalidProductListingPricePersisted),
        (ProductListingPriceKind::OnRequest, None, None, None) => {
            Ok(Some(ProductListingPrice::OnRequest))
        }
        _ => Err(ProductListingRepositoryError::InvalidProductListingPricePersisted),
    }
}

fn persisted_price(amount: i64, currency: &str) -> Result<Price, ProductListingRepositoryError> {
    let amount = u64::try_from(amount)
        .map_err(|_| ProductListingRepositoryError::NegativePriceAmountPersisted)?;
    Ok(Price::new(
        MonetaryAmount::from(amount),
        parse_currency(currency)?,
    ))
}

pub(crate) fn price_from_parts(
    amount: Option<i64>,
    currency: Option<String>,
) -> Result<Option<Price>, ProductListingRepositoryError> {
    match (amount, currency) {
        (Some(amount), Some(currency)) => {
            let amount = u64::try_from(amount)
                .map_err(|_| ProductListingRepositoryError::NegativePriceAmountPersisted)?;
            Ok(Some(Price::new(
                MonetaryAmount::from(amount),
                parse_currency(&currency)?,
            )))
        }
        (None, None) => Ok(None),
        _ => Err(ProductListingRepositoryError::IncompletePricePersisted),
    }
}

fn localized_title_from_row(
    row: &ProductListingRow,
) -> Result<Option<Localized<Language, Title>>, ProductListingRepositoryError> {
    match (&row.title_text, &row.title_language) {
        (Some(text), Some(language)) => Ok(Some(Localized::new(
            parse_title_language(language)?,
            Title::from(text),
        ))),
        (None, None) => Ok(None),
        _ => Err(ProductListingRepositoryError::IncompleteTitlePersisted),
    }
}

fn localized_description_from_row(
    row: &ProductListingRow,
) -> Result<Option<Localized<Language, Description>>, ProductListingRepositoryError> {
    match (&row.description_text, &row.description_language) {
        (Some(text), Some(language)) => Ok(Some(Localized::new(
            parse_description_language(language)?,
            Description::from(text),
        ))),
        (None, None) => Ok(None),
        _ => Err(ProductListingRepositoryError::IncompleteDescriptionPersisted),
    }
}

fn images_to_json(images: &IndexSet<ProductListingImage>) -> Result<serde_json::Value, ()> {
    let images = images
        .iter()
        .map(|image| ProductListingImageJson {
            url: image.url().to_string(),
        })
        .collect::<Vec<_>>();
    serde_json::to_value(images).map_err(|_| ())
}

pub(crate) fn images_from_json(
    value: serde_json::Value,
) -> Result<IndexSet<ProductListingImage>, ProductListingRepositoryError> {
    let images: Vec<ProductListingImageJson> = serde_json::from_value(value)
        .map_err(|_| ProductListingRepositoryError::InvalidProductListingImagesPersisted)?;
    images
        .into_iter()
        .map(|image| {
            Ok(ProductListingImage::new(Url::parse(&image.url).map_err(
                |_| ProductListingRepositoryError::InvalidProductListingImageUrlPersisted,
            )?))
        })
        .collect()
}

fn parse_title_language(value: &str) -> Result<Language, ProductListingRepositoryError> {
    parse_language(
        value,
        ProductListingRepositoryError::InvalidTitleLanguagePersisted,
    )
}

fn parse_description_language(value: &str) -> Result<Language, ProductListingRepositoryError> {
    parse_language(
        value,
        ProductListingRepositoryError::InvalidDescriptionLanguagePersisted,
    )
}

fn parse_language(
    value: &str,
    error: ProductListingRepositoryError,
) -> Result<Language, ProductListingRepositoryError> {
    Language::from_code(value).ok_or(error)
}

fn parse_currency(value: &str) -> Result<Currency, ProductListingRepositoryError> {
    Currency::from_code(value).ok_or(ProductListingRepositoryError::InvalidPriceCurrencyPersisted)
}

pub(crate) fn parse_listing_availability(
    value: Option<&str>,
) -> Result<Option<ListingAvailability>, ProductListingRepositoryError> {
    value
        .map(|value| {
            ListingAvailability::from_code(value)
                .ok_or(ProductListingRepositoryError::InvalidListingAvailabilityPersisted)
        })
        .transpose()
}

pub(crate) fn parse_listing_lifecycle(
    value: &str,
) -> Result<ListingLifecycle, ProductListingRepositoryError> {
    ListingLifecycle::from_code(value)
        .ok_or(ProductListingRepositoryError::InvalidListingLifecyclePersisted)
}

struct ProductListingLookupByIdSqlxError(sqlx::Error);
#[derive(Debug, thiserror::Error)]
#[error("product lookup by listing-source identity query failed")]
struct ProductListingLookupByKeySqlxError(#[source] sqlx::Error);
struct ProductListingInsertSqlxError(sqlx::Error);
struct ProductListingUpdateSqlxError(sqlx::Error);

impl From<ProductListingLookupByIdSqlxError> for ProductListingRepositoryError {
    fn from(value: ProductListingLookupByIdSqlxError) -> Self {
        let ProductListingLookupByIdSqlxError(error) = value;
        crate::query_error::repository_query_error(error)
    }
}

impl From<ProductListingLookupByKeySqlxError> for ProductListingRepositoryError {
    fn from(error: ProductListingLookupByKeySqlxError) -> Self {
        Self::ProductListingLookupByKeyFailed {
            source: box_error(error),
        }
    }
}

impl From<ProductListingInsertSqlxError> for ProductListingRepositoryError {
    fn from(error: ProductListingInsertSqlxError) -> Self {
        match error.0 {
            sqlx::Error::Database(db_error)
                if db_error.constraint()
                    == Some("product_listings_listing_source_listing_unique") =>
            {
                Self::SourceListingAlreadyExists
            }
            sqlx::Error::Database(db_error)
                if db_error.constraint() == Some("product_listings_title_slug_unique") =>
            {
                Self::ProductListingTitleSlugAlreadyExists
            }
            _ => Self::ProductListingInsertFailed,
        }
    }
}

impl From<ProductListingUpdateSqlxError> for ProductListingRepositoryError {
    fn from(value: ProductListingUpdateSqlxError) -> Self {
        let ProductListingUpdateSqlxError(error) = value;
        match &error {
            sqlx::Error::Database(db_error)
                if db_error.constraint()
                    == Some("product_listings_listing_source_listing_unique") =>
            {
                Self::SourceListingAlreadyExists
            }
            _ => crate::query_error::repository_query_error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use listing_source_core::ListingSourceId;
    use serde_json::json;
    use strum::IntoEnumIterator;

    #[test]
    fn should_preserve_key_lookup_sqlx_source() {
        let error =
            ProductListingLookupByKeySqlxError(sqlx::Error::Protocol("test failure".to_owned()));

        let mapped: ProductListingRepositoryError = error.into();

        let source = match mapped {
            ProductListingRepositoryError::ProductListingLookupByKeyFailed { source } => source,
            error => panic!("unexpected error: {error:?}"),
        };
        assert_eq!(
            "product lookup by listing-source identity query failed",
            source.to_string()
        );
        assert!(
            std::error::Error::source(source.as_ref())
                .is_some_and(|error| error.to_string().contains("test failure"))
        );
    }

    #[test]
    fn should_map_complete_and_empty_prices_from_parts() {
        let price = match price_from_parts(Some(123), Some("EUR".to_owned())) {
            Ok(Some(price)) => price,
            Ok(None) => panic!("missing mapped price"),
            Err(error) => panic!("failed to map price: {error:?}"),
        };
        let empty = match price_from_parts(None, None) {
            Ok(value) => value,
            Err(error) => panic!("failed to map empty price: {error:?}"),
        };

        assert_eq!(MonetaryAmount::from(123_u64), price.monetary_amount);
        assert_eq!(Currency::Eur, price.currency);
        assert_eq!(None, empty);
    }

    fn eur() -> Option<String> {
        Some("EUR".to_owned())
    }

    fn kind(kind: &str) -> Option<String> {
        Some(kind.to_owned())
    }

    #[test]
    fn should_map_all_product_listing_price_states_from_parts() {
        let range = PriceRange::from_amounts(Currency::Eur, 100_u64, 150_u64)
            .unwrap_or_else(|error| panic!("valid range: {error}"));
        assert!(matches!(
            product_listing_price_from_parts(None, None, None, None),
            Ok(None)
        ));
        assert!(matches!(
            product_listing_price_from_parts(kind("MONETARY"), Some(123), None, eur()),
            Ok(Some(ProductListingPrice::Monetary(price)))
                if price == Price::new(MonetaryAmount::from(123_u64), Currency::Eur)
        ));
        assert!(matches!(
            product_listing_price_from_parts(kind("RANGE"), Some(100), Some(150), eur()),
            Ok(Some(ProductListingPrice::Range(parsed))) if parsed == range
        ));
        assert!(matches!(
            product_listing_price_from_parts(kind("ON_REQUEST"), None, None, None),
            Ok(Some(ProductListingPrice::OnRequest))
        ));
        assert_eq!(
            Ok((Some("RANGE"), Some(100), Some(150), eur())),
            product_listing_price_to_parts(Some(ProductListingPrice::Range(range)))
        );
    }

    #[test]
    fn should_reject_corrupt_product_listing_price_parts() {
        for parts in [
            (None, Some(1), None, None),
            (None, None, Some(2), None),
            (None, None, None, eur()),
            (kind("MONETARY"), None, None, eur()),
            (kind("MONETARY"), Some(1), None, None),
            (kind("MONETARY"), Some(1), Some(2), eur()),
            (kind("RANGE"), Some(1), None, eur()),
            (kind("RANGE"), None, Some(2), eur()),
            (kind("RANGE"), Some(1), Some(2), None),
            (kind("RANGE"), Some(2), Some(2), eur()),
            (kind("RANGE"), Some(3), Some(2), eur()),
            (kind("ON_REQUEST"), Some(1), None, None),
            (kind("ON_REQUEST"), None, Some(1), None),
            (kind("ON_REQUEST"), None, None, eur()),
            (kind("UNKNOWN"), None, None, None),
        ] {
            assert!(
                product_listing_price_from_parts(
                    parts.0.clone(),
                    parts.1,
                    parts.2,
                    parts.3.clone()
                )
                .is_err(),
                "{parts:?}"
            );
        }
        assert!(matches!(
            product_listing_price_from_parts(kind("MONETARY"), Some(-1), None, eur()),
            Err(ProductListingRepositoryError::NegativePriceAmountPersisted)
        ));
        assert!(matches!(
            product_listing_price_from_parts(kind("RANGE"), Some(-1), Some(2), eur()),
            Err(ProductListingRepositoryError::NegativePriceAmountPersisted)
        ));
        assert!(matches!(
            product_listing_price_from_parts(
                kind("MONETARY"),
                Some(1),
                None,
                Some("NOPE".to_owned()),
            ),
            Err(ProductListingRepositoryError::InvalidPriceCurrencyPersisted)
        ));
    }

    #[test]
    fn should_reject_incomplete_negative_and_invalid_price_parts() {
        assert!(matches!(
            price_from_parts(Some(123), None),
            Err(ProductListingRepositoryError::IncompletePricePersisted)
        ));
        assert!(matches!(
            price_from_parts(Some(-1), Some("EUR".to_owned())),
            Err(ProductListingRepositoryError::NegativePriceAmountPersisted)
        ));
        assert!(matches!(
            price_from_parts(Some(123), Some("NOPE".to_owned())),
            Err(ProductListingRepositoryError::InvalidPriceCurrencyPersisted)
        ));
        assert!(matches!(
            price_from_parts(Some(123), Some("eur".to_owned())),
            Err(ProductListingRepositoryError::InvalidPriceCurrencyPersisted)
        ));
    }

    #[test]
    fn should_map_source_identity_language_and_image_branches() {
        let row = product_row();
        let title = match localized_title_from_row(&row) {
            Ok(Some(value)) => value,
            Ok(None) => panic!("missing title"),
            Err(error) => panic!("failed to map title: {error:?}"),
        };
        let description = match localized_description_from_row(&row) {
            Ok(Some(value)) => value,
            Ok(None) => panic!("missing description"),
            Err(error) => panic!("failed to map description: {error:?}"),
        };
        let images = match images_from_json(row.product_images.clone()) {
            Ok(value) => value,
            Err(error) => panic!("failed to map images: {error:?}"),
        };

        assert_eq!(Language::En, title.localization);
        assert_eq!(Language::De, description.localization);
        assert_eq!(1, images.len());
    }

    #[test]
    fn should_reject_incomplete_language_and_invalid_image_branches() {
        let mut row = product_row();
        row.title_language = None;
        assert!(matches!(
            localized_title_from_row(&row),
            Err(ProductListingRepositoryError::IncompleteTitlePersisted)
        ));

        row.title_language = Some("xx".to_owned());
        assert!(matches!(
            localized_title_from_row(&row),
            Err(ProductListingRepositoryError::InvalidTitleLanguagePersisted)
        ));

        let mut row = product_row();
        row.description_text = None;
        assert!(matches!(
            localized_description_from_row(&row),
            Err(ProductListingRepositoryError::IncompleteDescriptionPersisted)
        ));

        row.description_text = Some("description".to_owned());
        row.description_language = Some("xx".to_owned());
        assert!(matches!(
            localized_description_from_row(&row),
            Err(ProductListingRepositoryError::InvalidDescriptionLanguagePersisted)
        ));

        assert!(matches!(
            images_from_json(json!({"not": "array"})),
            Err(ProductListingRepositoryError::InvalidProductListingImagesPersisted)
        ));
        assert!(matches!(
            images_from_json(json!([{ "url": "not a url" }])),
            Err(ProductListingRepositoryError::InvalidProductListingImageUrlPersisted)
        ));
        assert!(matches!(
            images_from_json(json!([{ "url": "https://example.com/a.jpg", "extra": "BAD" }])),
            Err(ProductListingRepositoryError::InvalidProductListingImagesPersisted)
        ));
    }

    #[test]
    fn should_map_all_canonical_listing_enum_values() {
        for availability in ListingAvailability::iter() {
            assert_eq!(
                Some(availability),
                parse_availability(Some(availability.as_str()))
            );
        }
        assert_eq!(None, parse_availability(None));
        for lifecycle in ListingLifecycle::iter() {
            assert_eq!(lifecycle, parse_lifecycle(lifecycle.as_str()));
        }
    }

    #[test]
    fn should_reject_invalid_availability_lifecycle_and_product_row_values() {
        assert!(matches!(
            parse_listing_availability(Some("BAD")),
            Err(ProductListingRepositoryError::InvalidListingAvailabilityPersisted)
        ));
        assert!(matches!(
            parse_listing_lifecycle("BAD"),
            Err(ProductListingRepositoryError::InvalidListingLifecyclePersisted)
        ));

        let mut row = product_row();
        row.url = "http://[::1".to_owned();
        assert!(matches!(
            VersionedProductListing::try_from(row),
            Err(ProductListingRepositoryError::InvalidProductListingUrlPersisted)
        ));
    }

    #[test]
    fn should_rebuild_a_takedown_only_from_consistent_columns() {
        let notice = uuid::Uuid::now_v7();
        let admin = uuid::Uuid::now_v7();
        let at = Some(OffsetDateTime::UNIX_EPOCH);

        assert!(matches!(
            takedown_from_parts(None, None, None, None),
            Ok(None)
        ));
        assert!(matches!(
            takedown_from_parts(Some("CONTENT_NOTICE"), Some(notice), at, Some(admin)),
            Ok(Some(ListingTakedown {
                reason: ListingTakedownReason::ContentNotice(reference),
                ..
            })) if reference.into_uuid() == notice
        ));
        for (reason, notice, at, admin) in [
            (None, Some(notice), None, None),
            (Some("ADMIN"), None, None, Some(admin)),
            (Some("ADMIN"), Some(notice), at, Some(admin)),
            (Some("CONTENT_NOTICE"), None, at, Some(admin)),
            (Some("UNKNOWN"), None, at, Some(admin)),
            (Some("ADMIN"), None, at, Some(uuid::Uuid::nil())),
        ] {
            assert!(matches!(
                takedown_from_parts(reason, notice, at, admin),
                Err(ProductListingRepositoryError::InvalidListingTakedownPersisted)
            ));
        }
    }

    fn parse_availability(value: Option<&str>) -> Option<ListingAvailability> {
        match parse_listing_availability(value) {
            Ok(availability) => availability,
            Err(error) => panic!("failed to parse listing availability: {error:?}"),
        }
    }

    fn parse_lifecycle(value: &str) -> ListingLifecycle {
        match parse_listing_lifecycle(value) {
            Ok(lifecycle) => lifecycle,
            Err(error) => panic!("failed to parse lifecycle: {error:?}"),
        }
    }

    fn product_row() -> ProductListingRow {
        let now = OffsetDateTime::now_utc();
        let title_slug = ProductListingSlugId::raw("unit-product-a1b2c3")
            .unwrap_or_else(|error| panic!("valid product listing title slug: {error}"))
            .as_ref()
            .to_owned();
        let source_listing_id = SourceListingId::try_from("unit-product")
            .unwrap_or_else(|error| panic!("valid source listing ID: {error}"));
        ProductListingRow {
            delivery_configuration: None,
            product_listing_id: ProductListingId::new().into_uuid(),
            product_listing_title_slug_id: title_slug,
            version: 1,
            current_event_id: EventId::new().into_uuid(),
            listing_source_id: ListingSourceId::new().into_uuid(),
            source_listing_id: source_listing_id.to_string(),
            title_text: Some("title".to_owned()),
            title_language: Some("en".to_owned()),
            description_text: Some("description".to_owned()),
            description_language: Some("de".to_owned()),
            price_kind: Some("MONETARY".to_owned()),
            price_amount: Some(1_200),
            price_max_amount: None,
            price_currency: Some("EUR".to_owned()),
            price_estimate_min_amount: None,
            price_estimate_min_currency: None,
            price_estimate_max_amount: None,
            price_estimate_max_currency: None,
            sale_observation_fx_rate_id: None,
            sale_observed_at: None,
            availability: Some("AVAILABLE".to_owned()),
            lifecycle: "ACTIVE".to_owned(),
            takedown_reason: None,
            takedown_content_notice_id: None,
            taken_down_at: None,
            taken_down_by: None,
            url: "https://example.com/unit-product".to_owned(),
            product_images: json!([{ "url": "https://example.com/unit-product.jpg" }]),
            embedding: None,
            auction_id: None,
            lot_number: None,
            catalogue_position: None,
            lot_bidding_opens_at: None,
            lot_scheduled_closes_at: None,
            lot_reported_closed_at: None,
            created: now,
            updated: now,
        }
    }
}
