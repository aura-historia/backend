//! Transport-independent CDC route policy, validation and compact job construction.
mod delivery;
use geo_service::resolution::ResolutionId;
use std::collections::BTreeMap;

use aura_historia_jobs::jobs::{
    DomainJob, DomainJobPayload, IdempotencyKey, MarketingConsentSyncIntentCreatedJob,
    NotificationDeliveryCreatedJob, OrderingKey, ProductListingEventJob,
    ProductListingRawRevisionJob, SearchFilterMatchCreatedJob, WorkerQueue,
};
use domain_primitives::event_id::EventId;
use localization::Language;
use notification_core::notification_delivery_id::NotificationDeliveryId;
use product_listing_core::product_listing_raw_id::{
    ProductListingRawRevisionId, ProductListingRawStreamId,
};
use product_listing_core::{
    description::Description,
    listing_availability::ListingAvailability,
    listing_discoverability::{is_for_sale, returns_to_sale},
    product_listing_auction::LotNumber,
    product_listing_id::{ProductListingId, ProductListingKey},
    source_listing_id::SourceListingId,
    title::Title,
};
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use serde_json::{Map, Value};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tracing::warn;
use url::Url;
use user_core::marketing_consent_sync_intent_id::MarketingConsentSyncIntentId;
use user_core::user_id::UserId;
use uuid::Uuid;

/// The delivery outbox captures committed inserts only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Insert,
}

/// A committed source-row change. The delivery outbox's strict snapshot codec builds it from a
/// captured row whose columns and JSON types it has already checked.
#[derive(Debug, Clone, PartialEq)]
pub struct CdcChange {
    pub schema: Option<String>,
    pub table: String,
    pub operation: Operation,
    pub primary_key: BTreeMap<String, Value>,
    pub record: Option<Value>,
    pub old_record: Option<Value>,
    pub changed_columns: Vec<String>,
    pub commit_lsn: Option<String>,
    pub commit_timestamp: Option<String>,
}

pub fn route_change(change: &CdcChange) -> Result<Vec<DomainJob>, CdcRouteError> {
    // Routing reads inserts only; a new operation must be routed here explicitly.
    let Operation::Insert = change.operation;
    match CdcTable::from(change.table.as_str()) {
        CdcTable::ListingGeographyWakeups => {
            let row = required_row(change)?;
            let object = row
                .as_object()
                .ok_or(CdcRouteError::InvalidSourceContract("geography wake-up"))?;
            if object.len() != 2
                || !object.contains_key("work_id")
                || !object.contains_key("generation")
            {
                return Err(CdcRouteError::InvalidSourceContract(
                    "geography wake-up fields",
                ));
            }
            let id = required_string(row, "work_id")?;
            let work_id: product_listing_service::geography::GeographyWorkId =
                parse_canonical_storage_object_id(
                    &id,
                    || CdcRouteError::InvalidObjectId("work_id"),
                    || CdcRouteError::InvalidObjectId("work_id"),
                )?;
            let generation = required_integer(row, "generation")?;
            if generation <= 0 {
                return Err(CdcRouteError::InvalidSourceContract("geography generation"));
            }
            Ok(vec![domain_job(
                WorkerQueue::ListingGeography,
                IdempotencyKey::new(format!("listing-geography:{work_id}:{generation}")),
                OrderingKey::new(format!("listing-geography:{work_id}")),
                DomainJobPayload::ListingGeography(aura_historia_jobs::jobs::ListingGeographyJob {
                    work_id,
                    generation: generation as u64,
                }),
            )])
        }
        CdcTable::ListingShippingWakeups => {
            let row = required_row(change)?;
            let object = row
                .as_object()
                .ok_or(CdcRouteError::InvalidSourceContract("shipping wake-up"))?;
            if object.len() != 2
                || !object.contains_key("work_id")
                || !object.contains_key("generation")
            {
                return Err(CdcRouteError::InvalidSourceContract(
                    "shipping wake-up fields",
                ));
            }
            let id = required_string(row, "work_id")?;
            let work_id: product_listing_service::shipping_projection::ShippingWorkId =
                parse_canonical_storage_object_id(
                    &id,
                    || CdcRouteError::InvalidObjectId("work_id"),
                    || CdcRouteError::InvalidObjectId("work_id"),
                )?;
            let generation = required_integer(row, "generation")?;
            if generation <= 0 {
                return Err(CdcRouteError::InvalidSourceContract("shipping generation"));
            }
            Ok(vec![domain_job(
                WorkerQueue::ListingShipping,
                IdempotencyKey::new(format!("listing-shipping:{work_id}:{generation}")),
                OrderingKey::new(format!("listing-shipping:{work_id}")),
                DomainJobPayload::ListingShipping(aura_historia_jobs::jobs::ListingShippingJob {
                    work_id,
                    generation: generation as u64,
                }),
            )])
        }
        CdcTable::GeoResolutionWakeups => {
            let row = required_row(change)?;
            let id = required_string(row, "resolution_id")?;
            let resolution_id: ResolutionId = parse_canonical_storage_object_id(
                &id,
                || CdcRouteError::InvalidObjectId("resolution_id"),
                || CdcRouteError::InvalidObjectId("resolution_id"),
            )?;
            let generation = required_integer(row, "generation")?;
            if generation <= 0 {
                return Err(CdcRouteError::InvalidSourceContract(
                    "resolution generation",
                ));
            }
            Ok(vec![domain_job(
                WorkerQueue::GeoResolution,
                IdempotencyKey::new(format!("geo-resolution:{resolution_id}:{generation}")),
                OrderingKey::new(format!("geo-resolution:{resolution_id}")),
                DomainJobPayload::GeoResolution(aura_historia_jobs::jobs::GeoResolutionJob {
                    resolution_id,
                    generation: generation as u64,
                }),
            )])
        }
        CdcTable::UserIdentityDeletionRequests => {
            let row = required_row(change)?;
            if row
                .as_object()
                .is_none_or(|object| object.len() != 1 || !object.contains_key("user_id"))
            {
                return Err(CdcRouteError::InvalidSourceContract(
                    "user identity deletion request",
                ));
            }
            let user_id: UserId = parse_canonical_storage_object_id(
                &required_string(row, "user_id")?,
                || CdcRouteError::InvalidObjectId("user_id"),
                || CdcRouteError::InvalidObjectId("user_id"),
            )?;
            let key = format!("user-identity-deletion:{user_id}");
            Ok(vec![domain_job(
                WorkerQueue::UserIdentityDeletion,
                IdempotencyKey::new(key.clone()),
                OrderingKey::new(key),
                DomainJobPayload::UserIdentityDeletion(
                    aura_historia_jobs::UserIdentityDeletionJob { user_id },
                ),
            )])
        }
        CdcTable::ProductListingEvents => product_event_jobs(change),
        CdcTable::ProductListingRawRevisions => product_listing_raw_revision_job(change),
        CdcTable::SearchFilterMatches => search_filter_match_created_job(change),
        CdcTable::NotificationDeliveries => notification_delivery_created_job(change),
        CdcTable::MarketingEmailConsentSyncIntents => {
            marketing_consent_sync_intent_created_job(change)
        }
        CdcTable::Unknown(table) => {
            warn!("rejecting unregistered CDC table");
            Err(CdcRouteError::UnsupportedTableForWorker(table))
        }
        CdcTable::ProductListings | CdcTable::Users | CdcTable::ProductListingWatchlist => {
            Ok(Vec::new())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CdcTable {
    GeoResolutionWakeups,
    ListingGeographyWakeups,
    ListingShippingWakeups,
    UserIdentityDeletionRequests,
    ProductListingEvents,
    ProductListingRawRevisions,
    ProductListings,
    SearchFilterMatches,
    Users,
    ProductListingWatchlist,
    NotificationDeliveries,
    MarketingEmailConsentSyncIntents,
    Unknown(String),
}

impl From<&str> for CdcTable {
    fn from(value: &str) -> Self {
        match value {
            "listing_geography_wakeups" => Self::ListingGeographyWakeups,
            "listing_shipping_wakeups" => Self::ListingShippingWakeups,
            "user_identity_deletion_requests" => Self::UserIdentityDeletionRequests,
            "geo_resolution_wakeups" => Self::GeoResolutionWakeups,
            "product_listing_events" => Self::ProductListingEvents,
            "product_listing_raw_revisions" => Self::ProductListingRawRevisions,
            "product_listings" => Self::ProductListings,
            "search_filter_matches" => Self::SearchFilterMatches,
            "users" => Self::Users,
            "product_listing_watchlist" => Self::ProductListingWatchlist,
            "notification_deliveries" => Self::NotificationDeliveries,
            "marketing_email_consent_sync_intents" => Self::MarketingEmailConsentSyncIntents,
            other => Self::Unknown(other.to_owned()),
        }
    }
}

const PRODUCT_LISTING_EVENT_SCHEMA_VERSION: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProductListingRoutingEventKind {
    Discovered,
    Changed,
    Embedded,
    TranslatedTitles,
    GeographyUpdated,
    ShippingUpdated,
    ContentAssessed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProductListingEventRoutingFacts {
    event_id: EventId,
    product_listing_id: ProductListingId,
    event_kind: ProductListingRoutingEventKind,
    changes: ProductListingChangeFacts,
}

/// What a `PRODUCT_LISTING_CHANGED` payload changed, as far as routing cares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ProductListingChangeFacts {
    has_main_price_change: bool,
    has_availability_change: bool,
    has_image_change: bool,
    has_text_change: bool,
    /// The listing was not for sale and is again; see [`ProductListingChanged::returns_to_sale`].
    ///
    /// [`ProductListingChanged::returns_to_sale`]: product_listing_core::product_listing_event::ProductListingChanged::returns_to_sale
    returns_to_sale: bool,
}

fn product_event_routing_facts(
    change: &CdcChange,
) -> Result<ProductListingEventRoutingFacts, CdcRouteError> {
    let row = required_row(change)?;
    let event_id_value = required_product_event_string(row, "event_id")?;
    let event_id = parse_canonical_storage_object_id(
        &event_id_value,
        || CdcRouteError::InvalidEventId,
        || CdcRouteError::InvalidEventId,
    )?;
    let product_listing_id_value = required_product_event_string(row, "product_listing_id")?;
    let product_listing_id = parse_canonical_storage_object_id(
        &product_listing_id_value,
        || CdcRouteError::InvalidProductListingId,
        || CdcRouteError::InvalidProductListingId,
    )?;
    let event_type = required_product_event_string(row, "event_type")?;
    let event_group = required_product_event_string(row, "event_group")?;
    let schema_version = required_integer(row, "event_type_schema_version")?;
    let payload = row
        .get("payload")
        .ok_or(CdcRouteError::MissingColumn("payload"))?;

    if schema_version != PRODUCT_LISTING_EVENT_SCHEMA_VERSION {
        return Err(CdcRouteError::UnsupportedProductListingEventSchemaVersion { schema_version });
    }

    let mut shape = payload.clone();
    let delivery = if event_group == "DOMAIN" {
        shape
            .as_object_mut()
            .and_then(|object| object.remove("delivery"))
    } else {
        None
    };
    let delivery_changed = delivery.is_some() && event_type == "PRODUCT_LISTING_CHANGED";
    if let Some(delivery) = delivery {
        delivery::validate(&delivery, delivery_changed)?;
        if event_type == "PRODUCT_LISTING_DISCOVERED"
            && delivery.get("source_id") != payload.get("listingSourceId")
        {
            return Err(CdcRouteError::InvalidProductListingEventPayload);
        }
    }
    let payload = &shape;
    let event_kind = match (event_type.as_str(), event_group.as_str()) {
        ("PRODUCT_LISTING_DISCOVERED", "DOMAIN") => {
            validate_discovered_payload(payload)?;
            ProductListingRoutingEventKind::Discovered
        }
        ("PRODUCT_LISTING_CHANGED", "DOMAIN") => {
            let changes = if delivery_changed && payload.as_object().is_some_and(|o| o.is_empty()) {
                ProductListingChangeFacts::default()
            } else {
                validate_changed_payload(payload)?
            };
            return Ok(ProductListingEventRoutingFacts {
                event_id,
                product_listing_id,
                event_kind: ProductListingRoutingEventKind::Changed,
                changes,
            });
        }
        ("ENRICHMENT_GEOGRAPHY_UPDATED", "ENRICHMENT") => {
            if payload != &serde_json::json!({}) {
                return Err(CdcRouteError::InvalidSourceContract(
                    "geography enrichment payload",
                ));
            }
            ProductListingRoutingEventKind::GeographyUpdated
        }
        ("ENRICHMENT_SHIPPING_UPDATED", "ENRICHMENT") => {
            if payload != &serde_json::json!({}) {
                return Err(CdcRouteError::InvalidSourceContract(
                    "shipping enrichment payload",
                ));
            }
            ProductListingRoutingEventKind::ShippingUpdated
        }
        ("ENRICHMENT_CONTENT_ASSESSED", "ENRICHMENT") => {
            if payload != &serde_json::json!({}) {
                return Err(CdcRouteError::InvalidSourceContract(
                    "content assessment enrichment payload",
                ));
            }
            ProductListingRoutingEventKind::ContentAssessed
        }
        ("ENRICHMENT_EMBEDDED", "ENRICHMENT") => {
            validate_embedded_payload(payload)?;
            ProductListingRoutingEventKind::Embedded
        }
        ("ENRICHMENT_TRANSLATED_TITLES", "ENRICHMENT") => {
            validate_translated_payload(payload)?;
            ProductListingRoutingEventKind::TranslatedTitles
        }
        ("PRODUCT_LISTING_DISCOVERED" | "PRODUCT_LISTING_CHANGED", _)
        | ("ENRICHMENT_EMBEDDED" | "ENRICHMENT_TRANSLATED_TITLES", _) => {
            return Err(CdcRouteError::UnsupportedProductListingEvent {
                event_type,
                event_group,
            });
        }
        _ => {
            return Err(CdcRouteError::UnsupportedProductListingEvent {
                event_type,
                event_group,
            });
        }
    };

    Ok(ProductListingEventRoutingFacts {
        event_id,
        product_listing_id,
        event_kind,
        changes: ProductListingChangeFacts::default(),
    })
}

pub fn product_event_jobs(change: &CdcChange) -> Result<Vec<DomainJob>, CdcRouteError> {
    let facts = product_event_routing_facts(change)?;
    let base_job = ProductListingEventJob {
        event_id: facts.event_id,
        product_listing_id: facts.product_listing_id,
    };
    let projection = product_listing_projection_job(facts.event_id, facts.product_listing_id);
    let idempotency_key = projection.idempotency_key.clone();
    let ordering_key = projection.ordering_key.clone();

    let mut jobs = vec![projection];

    match facts.event_kind {
        ProductListingRoutingEventKind::Discovered => {
            for target_queue in [
                WorkerQueue::ProductListingContentAssessment,
                WorkerQueue::ProductListingEmbed,
                WorkerQueue::ProductListingTranslate,
            ] {
                jobs.push(domain_job(
                    target_queue,
                    idempotency_key.clone(),
                    ordering_key.clone(),
                    DomainJobPayload::ProductListingEvent(base_job.clone()),
                ));
            }
        }
        ProductListingRoutingEventKind::Changed => {
            if facts.changes.has_main_price_change || facts.changes.has_availability_change {
                jobs.push(domain_job(
                    WorkerQueue::WatchlistNotification,
                    idempotency_key.clone(),
                    ordering_key.clone(),
                    DomainJobPayload::ProductListingEvent(base_job.clone()),
                ));
            }
            if facts.changes.has_text_change {
                jobs.push(domain_job(
                    WorkerQueue::ProductListingContentAssessment,
                    idempotency_key.clone(),
                    ordering_key.clone(),
                    DomainJobPayload::ProductListingEvent(base_job.clone()),
                ));
            }
            // A listing back on sale catches up the enrichment skipped while it was not for sale.
            if facts.changes.has_text_change || facts.changes.returns_to_sale {
                jobs.push(domain_job(
                    WorkerQueue::ProductListingTranslate,
                    idempotency_key.clone(),
                    ordering_key.clone(),
                    DomainJobPayload::ProductListingEvent(base_job.clone()),
                ));
            }
            if facts.changes.has_image_change
                || facts.changes.has_text_change
                || facts.changes.returns_to_sale
            {
                jobs.push(domain_job(
                    WorkerQueue::ProductListingEmbed,
                    idempotency_key,
                    ordering_key,
                    DomainJobPayload::ProductListingEvent(base_job),
                ));
            }
        }
        ProductListingRoutingEventKind::Embedded
        | ProductListingRoutingEventKind::TranslatedTitles
        | ProductListingRoutingEventKind::GeographyUpdated
        | ProductListingRoutingEventKind::ShippingUpdated
        | ProductListingRoutingEventKind::ContentAssessed => {}
    }

    Ok(jobs)
}

/// The ProductListing projector job for one listing event. CDC routing and full reprojection
/// share its identity, so the projector deduplicates both the same way.
pub fn product_listing_projection_job(
    event_id: EventId,
    product_listing_id: ProductListingId,
) -> DomainJob {
    domain_job(
        WorkerQueue::ProductListingOpenSearch,
        IdempotencyKey::new(format!("product-event:{event_id}")),
        OrderingKey::new(format!("product:{product_listing_id}")),
        DomainJobPayload::ProductListingEvent(ProductListingEventJob {
            event_id,
            product_listing_id,
        }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProductListingLifecycleRoutingChange {
    Withdrawn,
    Restored,
}

fn validate_discovered_payload(value: &Value) -> Result<(), CdcRouteError> {
    let object = required_payload_object(value)?;
    require_exact_keys(
        object,
        &[
            "listingSourceId",
            "sourceListingId",
            "title",
            "description",
            "pricing",
            "availability",
            "url",
            "imageCount",
            "auction",
        ],
        "payload",
    )?;
    let source_listing_id =
        validate_source_listing_id(&require_string(object, "sourceListingId")?)?;
    validate_listing_source_id(
        &require_string(object, "listingSourceId")?,
        source_listing_id,
    )?;
    require_nullable_localized(object, "title", is_canonical_title)?;
    require_nullable_localized(object, "description", is_canonical_description)?;

    let pricing = require_object_field(object, "pricing")?;
    require_exact_keys(
        pricing,
        &["price", "priceEstimateMin", "priceEstimateMax"],
        "pricing",
    )?;
    validate_product_listing_price(
        pricing
            .get("price")
            .ok_or(CdcRouteError::MissingColumn("price"))?,
    )?;
    for field in ["priceEstimateMin", "priceEstimateMax"] {
        validate_price(
            pricing
                .get(field)
                .ok_or(CdcRouteError::MissingColumn(field))?,
        )?;
    }
    validate_nullable_availability(require_value(object, "availability")?, "availability")?;
    validate_canonical_url(&require_string(object, "url")?, "url")?;
    require_u64(object, "imageCount")?;
    validate_auction(require_value(object, "auction")?, "auction")?;
    Ok(())
}

fn validate_changed_payload(value: &Value) -> Result<ProductListingChangeFacts, CdcRouteError> {
    let object = required_payload_object(value)?;
    if object.is_empty() {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    require_known_keys(
        object,
        &[
            "title",
            "description",
            "pricing",
            "availability",
            "url",
            "images",
            "auction",
            "lifecycle",
            "saleObservation",
        ],
        "payload",
    )?;

    let mut changes = ProductListingChangeFacts::default();
    let mut availability_change = None;
    let mut lifecycle_change = None;
    for (field, value) in object {
        match field.as_str() {
            "title" | "description" => {
                validate_text_change(value, field)?;
                changes.has_text_change = true;
            }
            "pricing" => {
                let pricing = required_object(value)?;
                if pricing.is_empty() {
                    return Err(CdcRouteError::InvalidProductListingEventPayload);
                }
                require_known_keys(
                    pricing,
                    &["price", "priceEstimateMin", "priceEstimateMax"],
                    "pricing",
                )?;
                for (pricing_field, value) in pricing {
                    match pricing_field.as_str() {
                        "price" => {
                            validate_product_listing_price_change(value)?;
                            changes.has_main_price_change = true;
                        }
                        "priceEstimateMin" | "priceEstimateMax" => {
                            validate_price_change(value)?;
                        }
                        _ => return Err(CdcRouteError::InvalidProductListingEventPayload),
                    }
                }
            }
            "availability" => {
                availability_change = Some(validate_code_change(value)?);
                changes.has_availability_change = true;
            }
            "url" => validate_string_change(value)?,
            "images" => {
                let images = required_object(value)?;
                require_exact_keys(images, &["previousCount", "currentCount"], "images")?;
                require_u64(images, "previousCount")?;
                require_u64(images, "currentCount")?;
                changes.has_image_change = true;
            }
            "auction" => validate_auction_change(value)?,
            "lifecycle" => lifecycle_change = Some(validate_lifecycle(value)?),
            "saleObservation" => validate_sale_observation(value)?,
            _ => return Err(CdcRouteError::InvalidProductListingEventPayload),
        }
    }

    match (lifecycle_change, availability_change) {
        (Some(ProductListingLifecycleRoutingChange::Withdrawn), Some((_, Some(_)))) => {
            return Err(CdcRouteError::InconsistentProductListingEvent {
                rule: "withdrawal with current availability".to_owned(),
            });
        }
        (Some(ProductListingLifecycleRoutingChange::Restored), Some((Some(_), _))) => {
            return Err(CdcRouteError::InconsistentProductListingEvent {
                rule: "restoration with previous availability".to_owned(),
            });
        }
        _ => {}
    }
    changes.returns_to_sale = match (lifecycle_change, availability_change) {
        (Some(ProductListingLifecycleRoutingChange::Withdrawn), _) => false,
        (Some(ProductListingLifecycleRoutingChange::Restored), availability) => {
            is_for_sale(availability.and_then(|(_, current)| current))
        }
        (None, Some((previous, current))) => returns_to_sale(previous, current),
        (None, None) => false,
    };

    Ok(changes)
}

fn validate_text_change(value: &Value, field: &str) -> Result<(), CdcRouteError> {
    let change = required_object(value)?;
    require_exact_keys(change, &["previous", "current"], "text change")?;
    let canonical = if field == "title" {
        is_canonical_title
    } else {
        is_canonical_description
    };
    require_nullable_localized(change, "previous", canonical)?;
    require_nullable_localized(change, "current", canonical)?;
    let text = |value: &Value| -> Result<Option<String>, CdcRouteError> {
        if value.is_null() {
            return Ok(None);
        }
        let raw = require_string(required_object(value)?, "text")?;
        // Stored texts are compared: a title change that normalization presents as equal, such
        // as `𝐕𝐚𝐬𝐞` to `Vase`, is a valid stored event, and so is a side with no text left,
        // such as `🌿`, which is presented as absent. Only a stored empty title is invalid.
        if field == "title" && raw.is_empty() {
            return Err(CdcRouteError::InvalidProductListingEventPayload);
        }
        Ok(Some(raw))
    };
    let previous = text(&change["previous"])?;
    let current = text(&change["current"])?;
    let equal = match (&previous, &current) {
        (None, None) => true,
        (Some(previous), Some(current)) => {
            change["previous"]["language"] == change["current"]["language"]
                && previous.split_whitespace().eq(current.split_whitespace())
        }
        _ => false,
    };
    if equal {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    Ok(())
}

fn validate_product_listing_price_change(value: &Value) -> Result<(), CdcRouteError> {
    let change = required_object(value)?;
    require_exact_keys(change, &["previous", "current"], "price change")?;
    let previous = require_value(change, "previous")?;
    let current = require_value(change, "current")?;
    validate_product_listing_price(previous)?;
    validate_product_listing_price(current)?;
    if previous == current {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    Ok(())
}

fn validate_product_listing_price(value: &Value) -> Result<(), CdcRouteError> {
    if value.is_null() {
        return Ok(());
    }

    let object = required_object(value)?;
    match require_string(object, "type")?.as_str() {
        "MONETARY" => {
            require_exact_keys(
                object,
                &["type", "amount", "currency"],
                "product listing price",
            )?;
            require_u64(object, "amount")?;
            validate_currency(object)
        }
        "RANGE" => {
            require_exact_keys(
                object,
                &["type", "min", "max", "currency"],
                "product listing price",
            )?;
            if require_u64(object, "min")? >= require_u64(object, "max")? {
                return Err(invalid_product_listing_field("price.max"));
            }
            validate_currency(object)
        }
        "ON_REQUEST" => {
            require_exact_keys(object, &["type"], "product listing price")?;
            Ok(())
        }
        _ => Err(CdcRouteError::InvalidProductListingEventPayload),
    }
}

fn validate_price_change(value: &Value) -> Result<(), CdcRouteError> {
    let change = required_object(value)?;
    require_exact_keys(change, &["previous", "current"], "price change")?;
    let previous = require_value(change, "previous")?;
    let current = require_value(change, "current")?;
    validate_price(previous)?;
    validate_price(current)?;
    if previous == current {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    Ok(())
}

fn validate_price(value: &Value) -> Result<(), CdcRouteError> {
    if value.is_null() {
        return Ok(());
    }
    let object = required_object(value)?;
    require_exact_keys(object, &["amount", "currency"], "price")?;
    require_u64(object, "amount")?;
    validate_currency(object)
}

fn validate_currency(object: &Map<String, Value>) -> Result<(), CdcRouteError> {
    let currency = require_string(object, "currency")?;
    let parsed = money::Currency::from_code(currency.as_str())
        .ok_or_else(|| invalid_product_listing_field("price.currency"))?;
    if parsed.as_str() != currency {
        return Err(noncanonical_product_listing_field("price.currency"));
    }
    Ok(())
}

fn validate_code_change(
    value: &Value,
) -> Result<(Option<ListingAvailability>, Option<ListingAvailability>), CdcRouteError> {
    let change = required_object(value)?;
    require_exact_keys(change, &["previous", "current"], "availability change")?;
    let previous = validate_nullable_availability(
        require_value(change, "previous")?,
        "availability.previous",
    )?;
    let current =
        validate_nullable_availability(require_value(change, "current")?, "availability.current")?;
    if previous == current {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    Ok((previous, current))
}

fn validate_string_change(value: &Value) -> Result<(), CdcRouteError> {
    let change = required_object(value)?;
    require_exact_keys(change, &["previous", "current"], "url change")?;
    let previous = validate_canonical_url(&require_string(change, "previous")?, "url.previous")?;
    let current = validate_canonical_url(&require_string(change, "current")?, "url.current")?;
    if previous == current {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    Ok(())
}

fn validate_auction_change(value: &Value) -> Result<(), CdcRouteError> {
    let change = required_object(value)?;
    require_exact_keys(change, &["previous", "current"], "auction change")?;
    let previous = validate_auction(require_value(change, "previous")?, "auction.previous")?;
    let current = validate_auction(require_value(change, "current")?, "auction.current")?;
    if previous == current {
        return Err(CdcRouteError::InvalidProductListingEventPayload);
    }
    Ok(())
}

fn validate_auction(value: &Value, field: &str) -> Result<Option<Value>, CdcRouteError> {
    if value.is_null() {
        return Ok(None);
    }
    let object = required_object(value)?;
    require_exact_keys(
        object,
        &[
            "auctionId",
            "lotNumber",
            "cataloguePosition",
            "lotBiddingOpensAt",
            "lotScheduledClosesAt",
            "lotReportedClosedAt",
        ],
        field,
    )?;

    match require_value(object, "auctionId")? {
        Value::Null => {}
        Value::String(value) => {
            let auction_id = parse_canonical_storage_uuid(
                value,
                || invalid_product_listing_field(format!("{field}.auctionId")),
                || noncanonical_product_listing_field(format!("{field}.auctionId")),
            )?;
            if auction_id.get_version_num() != 7 {
                return Err(invalid_product_listing_field(format!("{field}.auctionId")));
            }
        }
        _ => return Err(invalid_product_listing_field(format!("{field}.auctionId"))),
    }
    match require_value(object, "lotNumber")? {
        Value::Null => {}
        Value::String(value) => {
            let parsed = LotNumber::try_from(value.as_str())
                .map_err(|_| invalid_product_listing_field(format!("{field}.lotNumber")))?;
            if parsed.as_str() != value {
                return Err(noncanonical_product_listing_field(format!(
                    "{field}.lotNumber"
                )));
            }
        }
        _ => return Err(invalid_product_listing_field(format!("{field}.lotNumber"))),
    }
    match require_value(object, "cataloguePosition")? {
        Value::Null => {}
        value => {
            let position = value.as_u64().ok_or_else(|| {
                invalid_product_listing_field(format!("{field}.cataloguePosition"))
            })?;
            if position == 0 || position > u64::from(u32::MAX) {
                return Err(invalid_product_listing_field(format!(
                    "{field}.cataloguePosition"
                )));
            }
        }
    }
    let bidding_opens = parse_nullable_timestamp(
        require_value(object, "lotBiddingOpensAt")?,
        format!("{field}.lotBiddingOpensAt").as_str(),
    )?;
    let scheduled_closes = parse_nullable_timestamp(
        require_value(object, "lotScheduledClosesAt")?,
        format!("{field}.lotScheduledClosesAt").as_str(),
    )?;
    let _reported_closed_at = parse_nullable_timestamp(
        require_value(object, "lotReportedClosedAt")?,
        format!("{field}.lotReportedClosedAt").as_str(),
    )?;
    if bidding_opens
        .zip(scheduled_closes)
        .is_some_and(|(open, close)| open > close)
    {
        return Err(CdcRouteError::InconsistentProductListingEvent {
            rule: format!("{field} bidding opens after scheduled close"),
        });
    }

    Ok(Some(value.clone()))
}

fn validate_lifecycle(
    value: &Value,
) -> Result<ProductListingLifecycleRoutingChange, CdcRouteError> {
    let object = required_object(value)?;
    let transition = require_string(object, "transition")?;
    match transition.as_str() {
        "WITHDRAWN" => {
            require_exact_keys(object, &["transition", "previousAvailability"], "lifecycle")?;
            validate_nullable_availability(
                require_value(object, "previousAvailability")?,
                "lifecycle.previousAvailability",
            )?;
            Ok(ProductListingLifecycleRoutingChange::Withdrawn)
        }
        "RESTORED" => {
            require_exact_keys(object, &["transition"], "lifecycle")?;
            Ok(ProductListingLifecycleRoutingChange::Restored)
        }
        _ => Err(invalid_product_listing_field("lifecycle.transition")),
    }
}

fn validate_sale_observation(value: &Value) -> Result<(), CdcRouteError> {
    let object = required_object(value)?;
    require_exact_keys(object, &["transition", "observation"], "saleObservation")?;
    let transition = require_string(object, "transition")?;
    if !matches!(transition.as_str(), "OBSERVED" | "RETRACTED") {
        return Err(invalid_product_listing_field("saleObservation.transition"));
    }
    let observation = require_object_field(object, "observation")?;
    require_exact_keys(
        observation,
        &["observedAt", "fxRateId"],
        "saleObservation.observation",
    )?;
    parse_canonical_timestamp(
        &require_string(observation, "observedAt")?,
        "saleObservation.observedAt",
    )?;
    let fx_rate_id = require_string(observation, "fxRateId")?;
    let _: fxrate_core::FxRateId = parse_canonical_storage_object_id(
        &fx_rate_id,
        || invalid_product_listing_field("saleObservation.fxRateId"),
        || noncanonical_product_listing_field("saleObservation.fxRateId"),
    )?;
    Ok(())
}

fn validate_embedded_payload(value: &Value) -> Result<(), CdcRouteError> {
    let object = required_payload_object(value)?;
    require_exact_keys(object, &["sourceEventId"], "payload")?;
    validate_canonical_event_id(&require_string(object, "sourceEventId")?)
}

fn validate_translated_payload(value: &Value) -> Result<(), CdcRouteError> {
    let object = required_payload_object(value)?;
    require_exact_keys(
        object,
        &["sourceEventId", "sourceLanguage", "targetLanguages"],
        "payload",
    )?;
    validate_canonical_event_id(&require_string(object, "sourceEventId")?)?;
    let source_language = require_string(object, "sourceLanguage")?;
    validate_language(&source_language, "sourceLanguage")?;
    let target_languages = object
        .get("targetLanguages")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_product_listing_field("targetLanguages"))?;
    if target_languages.is_empty() {
        return Err(invalid_product_listing_field("targetLanguages"));
    }
    for language in target_languages {
        let language = language
            .as_str()
            .ok_or_else(|| invalid_product_listing_field("targetLanguages"))?;
        validate_language(language, "targetLanguages")?;
    }
    Ok(())
}

fn required_payload_object(value: &Value) -> Result<&Map<String, Value>, CdcRouteError> {
    required_object(value)
}

fn required_object(value: &Value) -> Result<&Map<String, Value>, CdcRouteError> {
    value
        .as_object()
        .ok_or(CdcRouteError::InvalidProductListingEventPayload)
}

fn require_exact_keys(
    object: &Map<String, Value>,
    expected: &[&str],
    context: &str,
) -> Result<(), CdcRouteError> {
    for field in expected {
        if !object.contains_key(*field) {
            return Err(CdcRouteError::MissingProductListingEventField {
                field: format!("{context}.{field}"),
            });
        }
    }
    for field in object.keys() {
        if !expected.contains(&field.as_str()) {
            return Err(CdcRouteError::UnknownProductListingEventField {
                field: format!("{context}.{field}"),
            });
        }
    }
    Ok(())
}

fn require_known_keys(
    object: &Map<String, Value>,
    expected: &[&str],
    context: &str,
) -> Result<(), CdcRouteError> {
    for field in object.keys() {
        if !expected.contains(&field.as_str()) {
            return Err(CdcRouteError::UnknownProductListingEventField {
                field: format!("{context}.{field}"),
            });
        }
    }
    Ok(())
}

fn require_value<'a>(
    object: &'a Map<String, Value>,
    field: &'static str,
) -> Result<&'a Value, CdcRouteError> {
    object.get(field).ok_or(CdcRouteError::MissingColumn(field))
}

fn require_object_field<'a>(
    object: &'a Map<String, Value>,
    field: &'static str,
) -> Result<&'a Map<String, Value>, CdcRouteError> {
    required_object(require_value(object, field)?)
}

fn require_string(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<String, CdcRouteError> {
    require_value(object, field)?
        .as_str()
        .map(ToOwned::to_owned)
        .ok_or(CdcRouteError::InvalidProductListingEventPayload)
}

fn require_u64(object: &Map<String, Value>, field: &'static str) -> Result<u64, CdcRouteError> {
    require_value(object, field)?
        .as_u64()
        .ok_or(CdcRouteError::InvalidProductListingEventPayload)
}

fn require_nullable_localized(
    object: &Map<String, Value>,
    field: &'static str,
    is_canonical: fn(&str) -> bool,
) -> Result<(), CdcRouteError> {
    let value = require_value(object, field)?;
    if value.is_null() {
        return Ok(());
    }
    let localized = required_object(value)?;
    require_exact_keys(localized, &["language", "text"], field)?;
    let language = require_string(localized, "language")?;
    validate_language(&language, &format!("{field}.language"))?;
    let text = require_string(localized, "text")?;
    if !is_canonical(text.as_str()) {
        return Err(noncanonical_product_listing_field(format!("{field}.text")));
    }
    Ok(())
}

/// Events stored before typography normalization keep their original title text.
fn is_canonical_title(value: &str) -> bool {
    Title::has_canonical_structure(value)
}

fn is_canonical_description(value: &str) -> bool {
    Description::from(value).as_ref() == value
}

fn validate_listing_source_id(
    value: &str,
    source_listing_id: SourceListingId,
) -> Result<(), CdcRouteError> {
    let id = parse_canonical_storage_uuid(
        value,
        || invalid_product_listing_field("listingSourceId"),
        || noncanonical_product_listing_field("listingSourceId"),
    )?;
    let listing_source_id = id
        .try_into()
        .map_err(|_| invalid_product_listing_field("listingSourceId"))?;
    let _ = ProductListingKey::new(listing_source_id, source_listing_id);
    Ok(())
}

fn validate_source_listing_id(value: &str) -> Result<SourceListingId, CdcRouteError> {
    let id = SourceListingId::try_from(value)
        .map_err(|_| invalid_product_listing_field("sourceListingId"))?;
    if id.as_ref() != value {
        return Err(noncanonical_product_listing_field("sourceListingId"));
    }
    Ok(id)
}

fn validate_canonical_event_id(value: &str) -> Result<(), CdcRouteError> {
    let _: EventId = parse_canonical_storage_object_id(
        value,
        || invalid_product_listing_field("sourceEventId"),
        || noncanonical_product_listing_field("sourceEventId"),
    )?;
    Ok(())
}

fn parse_canonical_storage_uuid<F, N>(
    value: &str,
    invalid: F,
    noncanonical: N,
) -> Result<Uuid, CdcRouteError>
where
    F: Fn() -> CdcRouteError,
    N: Fn() -> CdcRouteError,
{
    let id = Uuid::parse_str(value).map_err(|_| invalid())?;
    if id.to_string() != value {
        return Err(noncanonical());
    }
    Ok(id)
}

fn parse_canonical_storage_object_id<T, F, N>(
    value: &str,
    invalid: F,
    noncanonical: N,
) -> Result<T, CdcRouteError>
where
    T: TryFrom<Uuid>,
    F: Fn() -> CdcRouteError,
    N: Fn() -> CdcRouteError,
{
    parse_canonical_storage_uuid(value, &invalid, noncanonical)?
        .try_into()
        .map_err(|_| invalid())
}

fn validate_language(value: &str, field: &str) -> Result<(), CdcRouteError> {
    Language::from_code(value)
        .map(|_| ())
        .ok_or_else(|| invalid_product_listing_field(field))
}

fn validate_nullable_availability(
    value: &Value,
    field: &str,
) -> Result<Option<ListingAvailability>, CdcRouteError> {
    if value.is_null() {
        return Ok(None);
    }
    let value = value
        .as_str()
        .ok_or_else(|| invalid_product_listing_field(field))?;
    let availability = ListingAvailability::from_code(value)
        .ok_or_else(|| invalid_product_listing_field(field))?;
    if availability.as_str() != value {
        return Err(noncanonical_product_listing_field(field));
    }
    Ok(Some(availability))
}

fn validate_canonical_url(value: &str, field: &str) -> Result<Url, CdcRouteError> {
    let url = Url::parse(value).map_err(|_| invalid_product_listing_field(field))?;
    if url.as_str() != value {
        return Err(noncanonical_product_listing_field(field));
    }
    Ok(url)
}

fn parse_nullable_timestamp(
    value: &Value,
    field: &str,
) -> Result<Option<OffsetDateTime>, CdcRouteError> {
    if value.is_null() {
        return Ok(None);
    }
    let value = value
        .as_str()
        .ok_or_else(|| invalid_product_listing_field(field))?;
    parse_canonical_timestamp(value, field).map(Some)
}

fn parse_canonical_timestamp(value: &str, field: &str) -> Result<OffsetDateTime, CdcRouteError> {
    let timestamp =
        OffsetDateTime::parse(value, &Rfc3339).map_err(|_| invalid_product_listing_field(field))?;
    let canonical = timestamp
        .format(&Rfc3339)
        .map_err(|_| invalid_product_listing_field(field))?;
    if canonical != value {
        return Err(noncanonical_product_listing_field(field));
    }
    Ok(timestamp)
}

fn invalid_product_listing_field(field: impl Into<String>) -> CdcRouteError {
    CdcRouteError::InvalidProductListingEventField {
        field: field.into(),
    }
}

fn noncanonical_product_listing_field(field: impl Into<String>) -> CdcRouteError {
    CdcRouteError::NonCanonicalProductListingEventField {
        field: field.into(),
    }
}

fn required_product_event_string(
    row: &Value,
    field: &'static str,
) -> Result<String, CdcRouteError> {
    row.as_object()
        .ok_or(CdcRouteError::MissingRow)?
        .get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or(CdcRouteError::MissingColumn(field))
}

pub fn search_filter_match_created_job(
    change: &CdcChange,
) -> Result<Vec<DomainJob>, CdcRouteError> {
    let row = required_row(change)?;
    let user_id: UserId = parse_canonical_storage_object_id(
        &required_string(row, "user_id")?,
        || CdcRouteError::InvalidObjectId("user_id"),
        || CdcRouteError::InvalidObjectId("user_id"),
    )?;
    let user_search_filter_id: UserSearchFilterId = parse_canonical_storage_object_id(
        &required_string(row, "user_search_filter_id")?,
        || CdcRouteError::InvalidObjectId("user_search_filter_id"),
        || CdcRouteError::InvalidObjectId("user_search_filter_id"),
    )?;
    let product_listing_id: ProductListingId = parse_canonical_storage_object_id(
        &required_string(row, "product_listing_id")?,
        || CdcRouteError::InvalidObjectId("product_listing_id"),
        || CdcRouteError::InvalidObjectId("product_listing_id"),
    )?;
    let origin_event_id: EventId = parse_canonical_storage_object_id(
        &required_string(row, "origin_event_id")?,
        || CdcRouteError::InvalidObjectId("origin_event_id"),
        || CdcRouteError::InvalidObjectId("origin_event_id"),
    )?;

    Ok(vec![domain_job(
        WorkerQueue::SearchFilterMatchNotification,
        IdempotencyKey::new(format!(
            "search-filter-match:{user_id}:{user_search_filter_id}:{product_listing_id}:{origin_event_id}"
        )),
        OrderingKey::new(format!("user:{user_id}")),
        DomainJobPayload::SearchFilterMatchCreated(SearchFilterMatchCreatedJob {
            user_id,
            user_search_filter_id,
            product_listing_id,
            origin_event_id,
        }),
    )])
}

pub fn product_listing_raw_revision_job(
    change: &CdcChange,
) -> Result<Vec<DomainJob>, CdcRouteError> {
    let row = required_row(change)?;
    let stream_id_value = required_string(row, "product_listing_raw_stream_id")?;
    let stream_id: ProductListingRawStreamId = parse_canonical_storage_object_id(
        &stream_id_value,
        || CdcRouteError::InvalidProductListingRawStreamId,
        || CdcRouteError::InvalidProductListingRawStreamId,
    )?;
    let revision_id_value = required_string(row, "product_listing_raw_revision_id")?;
    let revision_id: ProductListingRawRevisionId = parse_canonical_storage_object_id(
        &revision_id_value,
        || CdcRouteError::InvalidProductListingRawRevisionId,
        || CdcRouteError::InvalidProductListingRawRevisionId,
    )?;
    let revision = required_integer(row, "revision")?;
    let revision =
        u64::try_from(revision).map_err(|_| CdcRouteError::InvalidProductListingRawRevision)?;
    if revision == 0 {
        return Err(CdcRouteError::InvalidProductListingRawRevision);
    }

    Ok(vec![domain_job(
        WorkerQueue::ProductListingRawNormalization,
        IdempotencyKey::new(format!("product-listing-raw-revision:{revision_id}")),
        OrderingKey::new(format!("product-listing-raw-stream:{stream_id}")),
        DomainJobPayload::ProductListingRawRevision(ProductListingRawRevisionJob {
            product_listing_raw_stream_id: stream_id,
            product_listing_raw_revision_id: revision_id,
            revision,
        }),
    )])
}

pub fn notification_delivery_created_job(
    change: &CdcChange,
) -> Result<Vec<DomainJob>, CdcRouteError> {
    let row = required_row(change)?;
    let notification_delivery_id: NotificationDeliveryId = parse_canonical_storage_object_id(
        &required_string(row, "notification_delivery_id")?,
        || CdcRouteError::InvalidObjectId("notification_delivery_id"),
        || CdcRouteError::InvalidObjectId("notification_delivery_id"),
    )?;

    Ok(vec![domain_job(
        WorkerQueue::NotificationDelivery,
        IdempotencyKey::new(format!("notification-delivery:{notification_delivery_id}")),
        OrderingKey::new(format!("notification-delivery:{notification_delivery_id}")),
        DomainJobPayload::NotificationDeliveryCreated(NotificationDeliveryCreatedJob {
            notification_delivery_id,
        }),
    )])
}

pub fn marketing_consent_sync_intent_created_job(
    change: &CdcChange,
) -> Result<Vec<DomainJob>, CdcRouteError> {
    let row = required_row(change)?;
    let uuid_text = required_string(row, "intent_id")?;
    let uuid = parse_canonical_storage_uuid(
        &uuid_text,
        || CdcRouteError::InvalidMarketingConsentSyncIntentId,
        || CdcRouteError::NonCanonicalMarketingConsentSyncIntentId,
    )?;
    let marketing_consent_sync_intent_id = MarketingConsentSyncIntentId::try_from(uuid)
        .map_err(|_| CdcRouteError::InvalidMarketingConsentSyncIntentId)?;
    let recipient_key = required_string(row, "recipient_key")?;
    if !valid_marketing_consent_recipient_key(&recipient_key) {
        return Err(CdcRouteError::InvalidMarketingConsentRecipientKey);
    }
    let intent_id = marketing_consent_sync_intent_id.to_string();
    Ok(vec![domain_job(
        WorkerQueue::MarketingConsentSync,
        IdempotencyKey::new(format!("marketing-consent:{intent_id}")),
        OrderingKey::new(format!("marketing-email:{recipient_key}")),
        DomainJobPayload::MarketingConsentSyncIntentCreated(MarketingConsentSyncIntentCreatedJob {
            marketing_consent_sync_intent_id,
        }),
    )])
}

pub fn valid_marketing_consent_recipient_key(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn domain_job(
    target_queue: WorkerQueue,
    idempotency_key: IdempotencyKey,
    ordering_key: OrderingKey,
    payload: DomainJobPayload,
) -> DomainJob {
    DomainJob {
        target_queue,
        idempotency_key,
        ordering_key,
        payload,
    }
}

pub fn required_row(change: &CdcChange) -> Result<&Value, CdcRouteError> {
    change.record.as_ref().ok_or(CdcRouteError::MissingRow)
}

fn required_string(row: &Value, field: &'static str) -> Result<String, CdcRouteError> {
    row.get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or(CdcRouteError::MissingColumn(field))
}

fn required_integer(row: &Value, field: &'static str) -> Result<i64, CdcRouteError> {
    row.get(field)
        .and_then(Value::as_i64)
        .ok_or(CdcRouteError::MissingColumn(field))
}

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum CdcRouteError {
    #[error("CDC source record violates the supported contract: {0}")]
    InvalidSourceContract(&'static str),
    #[error("CDC table is not configured for this worker: {0}")]
    UnsupportedTableForWorker(String),
    #[error("CDC change has unsupported product listing event {event_type} in group {event_group}")]
    UnsupportedProductListingEvent {
        event_type: String,
        event_group: String,
    },
    #[error("CDC change has unsupported product listing event schema version {schema_version}")]
    UnsupportedProductListingEventSchemaVersion { schema_version: i64 },
    #[error("CDC change has an invalid product listing event ID")]
    InvalidEventId,
    #[error("CDC change has an invalid product listing ID")]
    InvalidProductListingId,
    #[error("CDC change has an invalid raw product listing stream ID")]
    InvalidProductListingRawStreamId,
    #[error("CDC change has an invalid raw product listing revision ID")]
    InvalidProductListingRawRevisionId,
    #[error("CDC change has an invalid raw product listing revision number")]
    InvalidProductListingRawRevision,
    #[error("CDC change has an invalid object ID in column {0}")]
    InvalidObjectId(&'static str),
    #[error("CDC change has an invalid marketing consent sync intent UUID")]
    InvalidMarketingConsentSyncIntentId,
    #[error("CDC change has a noncanonical marketing consent sync intent UUID")]
    NonCanonicalMarketingConsentSyncIntentId,
    #[error("CDC change has an invalid marketing consent recipient key")]
    InvalidMarketingConsentRecipientKey,

    #[error("CDC change has a missing ProductListing event field {field}")]
    MissingProductListingEventField { field: String },
    #[error("CDC change has an invalid ProductListing event field {field}")]
    InvalidProductListingEventField { field: String },
    #[error("CDC change has a noncanonical ProductListing event field {field}")]
    NonCanonicalProductListingEventField { field: String },
    #[error("CDC change has an unknown ProductListing event field {field}")]
    UnknownProductListingEventField { field: String },
    #[error("CDC change has an inconsistent ProductListing event: {rule}")]
    InconsistentProductListingEvent { rule: String },
    #[error("CDC change has a product listing event payload that is not an object")]
    InvalidProductListingEventPayload,
    #[error("CDC change missing row data")]
    MissingRow,
    #[error("CDC row missing required column {0}")]
    MissingColumn(&'static str),
}

impl CdcRouteError {
    /// A bounded label for failure custody and diagnostics; never row content.
    pub const fn class(&self) -> &'static str {
        match self {
            Self::UnsupportedTableForWorker(_) => "unsupported_source",
            Self::UnsupportedProductListingEvent { .. } => "unsupported_event",
            Self::UnsupportedProductListingEventSchemaVersion { .. } => "unsupported_event_version",
            Self::MissingProductListingEventField { .. }
            | Self::InvalidProductListingEventField { .. }
            | Self::NonCanonicalProductListingEventField { .. }
            | Self::UnknownProductListingEventField { .. }
            | Self::InconsistentProductListingEvent { .. }
            | Self::InvalidProductListingEventPayload => "invalid_event_payload",
            Self::InvalidEventId
            | Self::InvalidProductListingId
            | Self::InvalidProductListingRawStreamId
            | Self::InvalidProductListingRawRevisionId
            | Self::InvalidProductListingRawRevision
            | Self::InvalidObjectId(_)
            | Self::InvalidMarketingConsentSyncIntentId
            | Self::NonCanonicalMarketingConsentSyncIntentId
            | Self::InvalidMarketingConsentRecipientKey => "invalid_identity",
            Self::InvalidSourceContract(_) | Self::MissingRow | Self::MissingColumn(_) => {
                "invalid_source_row"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The committed insert the delivery outbox's snapshot codec builds from a captured row.
    fn change(table: &str, record: Value) -> CdcChange {
        CdcChange {
            schema: Some("public".into()),
            table: table.into(),
            operation: Operation::Insert,
            primary_key: BTreeMap::new(),
            record: Some(record),
            old_record: None,
            changed_columns: Vec::new(),
            commit_lsn: None,
            commit_timestamp: None,
        }
    }

    #[test]
    fn notification_delivery_insert_routes_only_the_delivery_id() {
        let row = json!({ "notification_delivery_id": "01900000-0000-7000-8000-000000000007" });

        let jobs = route_change(&change("notification_deliveries", row)).unwrap();

        assert_eq!(1, jobs.len());
        let body: Value =
            serde_json::from_str(&aura_historia_jobs::encode(&jobs[0]).unwrap()).unwrap();
        assert_eq!(
            json!({ "notification_delivery_id": "nd_01j0000000e008000000000007" }),
            body["payload"]
        );
    }

    #[test]
    fn user_identity_deletion_requests_route_only_compact_valid_rows() {
        let row = json!({"user_id": "01900000-0000-7000-8000-000000000009"});
        let source = change("user_identity_deletion_requests", row.clone());
        let jobs = route_change(&source).unwrap();
        assert_eq!(jobs, route_change(&source).unwrap());
        assert_eq!(1, jobs.len());
        assert_eq!(
            Some(aura_historia_jobs::WorkerScope::UserIdentityDeletion),
            jobs[0].target_queue.scope()
        );
        let body: Value =
            serde_json::from_str(&aura_historia_jobs::encode(&jobs[0]).unwrap()).unwrap();
        assert_eq!(1, body["payload"].as_object().unwrap().len());
        assert!(
            body["payload"]["user_id"]
                .as_str()
                .unwrap()
                .starts_with("usr_")
        );
        for row in [
            json!({"user_id":"bad"}),
            json!({"user_id":"01900000-0000-7000-8000-000000000009", "subject":"private"}),
            json!({}),
        ] {
            assert!(route_change(&change("user_identity_deletion_requests", row)).is_err());
        }
    }

    #[test]
    fn discovered_event_fanout_preserves_order_and_keys() {
        let jobs = route_change(&change(
            "product_listing_events",
            json!({
                "event_id": "01900000-0000-7000-8000-000000000004",
                "product_listing_id": "01900000-0000-7000-8000-000000000003",
                "event_type": "PRODUCT_LISTING_DISCOVERED",
                "event_group": "DOMAIN",
                "event_type_schema_version": 1,
                "payload": {
                    "listingSourceId": "01900000-0000-7000-8000-000000000001",
                    "sourceListingId": "fixture-source-id",
                    "title": null,
                    "description": null,
                    "pricing": {"price": null, "priceEstimateMin": null, "priceEstimateMax": null},
                    "availability": null,
                    "url": "https://example.test/product",
                    "imageCount": 0,
                    "auction": null
                }
            }),
        ))
        .unwrap();
        assert_eq!(
            jobs.iter().map(|job| job.target_queue).collect::<Vec<_>>(),
            vec![
                WorkerQueue::ProductListingOpenSearch,
                WorkerQueue::ProductListingContentAssessment,
                WorkerQueue::ProductListingEmbed,
                WorkerQueue::ProductListingTranslate,
            ]
        );
        assert!(
            jobs.iter()
                .all(|job| job.idempotency_key == jobs[0].idempotency_key
                    && job.ordering_key == jobs[0].ordering_key)
        );
    }

    #[test]
    fn discovered_event_accepts_titles_stored_before_typography_normalization() {
        let discovered = |title: &str| {
            change(
                "product_listing_events",
                json!({
                    "event_id": "01900000-0000-7000-8000-000000000004",
                    "product_listing_id": "01900000-0000-7000-8000-000000000003",
                    "event_type": "PRODUCT_LISTING_DISCOVERED",
                    "event_group": "DOMAIN",
                    "event_type_schema_version": 1,
                    "payload": {
                        "listingSourceId": "01900000-0000-7000-8000-000000000001",
                        "sourceListingId": "fixture-source-id",
                        "title": {"language": "de", "text": title},
                        "description": null,
                        "pricing": {"price": null, "priceEstimateMin": null, "priceEstimateMax": null},
                        "availability": null,
                        "url": "https://example.test/product",
                        "imageCount": 0,
                        "auction": null
                    }
                }),
            )
        };
        for title in ["Anrichte | 3360", "𝐄𝐢𝐧 𝐌ö𝐛𝐞𝐥 🌿✨Anrichte | 3360"] {
            assert_eq!(4, route_change(&discovered(title)).unwrap().len());
        }
        for title in ["anrichte", "Anrichte.", " Anrichte", "𝐄𝐢𝐧 Anrichte."] {
            assert!(matches!(
                route_change(&discovered(title)),
                Err(CdcRouteError::NonCanonicalProductListingEventField { field })
                    if field == "title.text"
            ));
        }
    }

    #[test]
    fn changed_event_routes_title_changes_whose_stored_texts_present_as_equal() {
        let changed = |previous: &str, current: &str| {
            change(
                "product_listing_events",
                json!({
                    "event_id": "01900000-0000-7000-8000-000000000004",
                    "product_listing_id": "01900000-0000-7000-8000-000000000003",
                    "event_type": "PRODUCT_LISTING_CHANGED",
                    "event_group": "DOMAIN",
                    "event_type_schema_version": 1,
                    "payload": {"title": {
                        "previous": {"language": "de", "text": previous},
                        "current": {"language": "de", "text": current}
                    }}
                }),
            )
        };
        for (previous, current) in [("𝐕𝐚𝐬𝐞", "Vase"), ("Ｖａｓｅ", "Vase"), ("Vase 🌿", "Vase")]
        {
            assert!(
                route_change(&changed(previous, current)).is_ok(),
                "{previous:?} -> {current:?}"
            );
        }
        for (previous, current) in [
            ("Antiker Stuhl", "Antiker Stuhl"),
            ("Antiker Stuhl", "Antiker  Stuhl"),
        ] {
            assert!(matches!(
                route_change(&changed(previous, current)),
                Err(CdcRouteError::InvalidProductListingEventPayload)
            ));
        }
    }

    #[test]
    fn changed_event_routes_title_changes_with_a_side_that_presents_without_text() {
        let changed = |previous: Value, current: Value| {
            change(
                "product_listing_events",
                json!({
                    "event_id": "01900000-0000-7000-8000-000000000004",
                    "product_listing_id": "01900000-0000-7000-8000-000000000003",
                    "event_type": "PRODUCT_LISTING_CHANGED",
                    "event_group": "DOMAIN",
                    "event_type_schema_version": 1,
                    "payload": {"title": {"previous": previous, "current": current}}
                }),
            )
        };
        let text = |language: &str, text: &str| json!({"language": language, "text": text});
        for (previous, current) in [
            (text("de", "🌿"), text("de", "Vase")),
            (text("de", "Vase"), text("de", "✨✨")),
            (text("de", "🌿"), text("de", "✨")),
            (text("de", "𝐕𝐚𝐬𝐞"), Value::Null),
            (Value::Null, text("de", "🌿")),
        ] {
            assert!(
                route_change(&changed(previous.clone(), current.clone())).is_ok(),
                "{previous} -> {current}"
            );
        }
        for (previous, current) in [
            (text("de", ""), text("de", "Vase")),
            (text("de", "Vase"), text("de", "")),
            (Value::Null, Value::Null),
        ] {
            assert!(
                matches!(
                    route_change(&changed(previous.clone(), current.clone())),
                    Err(CdcRouteError::InvalidProductListingEventPayload)
                ),
                "{previous} -> {current}"
            );
        }
    }

    #[test]
    fn changed_event_routes_title_changes_that_differ_only_by_language() {
        let changed = |previous: &str, previous_language: &str, current_language: &str| {
            change(
                "product_listing_events",
                json!({
                    "event_id": "01900000-0000-7000-8000-000000000004",
                    "product_listing_id": "01900000-0000-7000-8000-000000000003",
                    "event_type": "PRODUCT_LISTING_CHANGED",
                    "event_group": "DOMAIN",
                    "event_type_schema_version": 1,
                    "payload": {"title": {
                        "previous": {"language": previous_language, "text": previous},
                        "current": {"language": current_language, "text": "Vase"}
                    }}
                }),
            )
        };
        for previous in ["Vase", "𝐕𝐚𝐬𝐞"] {
            assert!(
                route_change(&changed(previous, "de", "en")).is_ok(),
                "{previous}"
            );
        }
    }

    #[test]
    fn changed_event_routes_the_same_jobs_for_a_title_change_that_presents_as_equal() {
        let changed = |previous: &str| {
            change(
                "product_listing_events",
                json!({
                    "event_id": "01900000-0000-7000-8000-000000000004",
                    "product_listing_id": "01900000-0000-7000-8000-000000000003",
                    "event_type": "PRODUCT_LISTING_CHANGED",
                    "event_group": "DOMAIN",
                    "event_type_schema_version": 1,
                    "payload": {"title": {
                        "previous": {"language": "de", "text": previous},
                        "current": {"language": "de", "text": "Vase"}
                    }}
                }),
            )
        };
        let queues = |previous: &str| {
            route_change(&changed(previous))
                .unwrap_or_else(|error| panic!("{previous:?}: {error}"))
                .into_iter()
                .map(|job| job.target_queue)
                .collect::<Vec<_>>()
        };

        // The work reads the current listing, so repeating it for a presented no-op is harmless.
        let expected = vec![
            WorkerQueue::ProductListingOpenSearch,
            WorkerQueue::ProductListingContentAssessment,
            WorkerQueue::ProductListingTranslate,
            WorkerQueue::ProductListingEmbed,
        ];
        assert_eq!(expected, queues("Antike Vase"));
        assert_eq!(expected, queues("𝐕𝐚𝐬𝐞"));
    }

    #[test]
    fn price_range_changes_route_to_watchlist_notifications_and_invalid_ranges_fail_closed() {
        let row = |current: Value| {
            change(
                "product_listing_events",
                json!({"event_id":"01900000-0000-7000-8000-000000000004","product_listing_id":"01900000-0000-7000-8000-000000000003","event_type":"PRODUCT_LISTING_CHANGED","event_group":"DOMAIN","event_type_schema_version":1,"payload":{"pricing":{"price":{"previous":{"type":"MONETARY","amount":120000,"currency":"EUR"},"current":current}}}}),
            )
        };
        let jobs = route_change(&row(
            json!({"type":"RANGE","min":100000,"max":150000,"currency":"EUR"}),
        ))
        .unwrap();
        assert!(
            jobs.iter()
                .any(|job| job.target_queue == WorkerQueue::WatchlistNotification)
        );
        for invalid in [
            json!({"type":"RANGE","min":150000,"max":100000,"currency":"EUR"}),
            json!({"type":"RANGE","min":100000,"max":100000,"currency":"EUR"}),
            json!({"type":"RANGE","min":100000,"max":150000,"currency":"eur"}),
            json!({"type":"RANGE","min":100000,"currency":"EUR"}),
            json!({"type":"RANGE","amount":100000,"min":100000,"max":150000,"currency":"EUR"}),
        ] {
            assert!(route_change(&row(invalid.clone())).is_err(), "{invalid}");
        }
    }

    #[test]
    fn text_changes_route_to_each_enrichment_consumer_once_without_text_only_notifications() {
        let text = json!({"previous":null,"current":{"text":"New text","language":"en"}});
        for payload in [
            json!({"title":text}),
            json!({"description":text}),
            json!({"title":text,"description":text}),
            json!({"title":text,"description":text,"images":{"previousCount":1,"currentCount":1},"pricing":{"price":{"previous":null,"current":{"type":"ON_REQUEST"}}}}),
        ] {
            let row = json!({"event_id":"01900000-0000-7000-8000-000000000004","product_listing_id":"01900000-0000-7000-8000-000000000003","event_type":"PRODUCT_LISTING_CHANGED","event_group":"DOMAIN","event_type_schema_version":1,"payload":payload});
            let jobs = route_change(&change("product_listing_events", row)).unwrap();
            let queues = jobs.iter().map(|job| job.target_queue).collect::<Vec<_>>();
            for queue in [
                WorkerQueue::ProductListingOpenSearch,
                WorkerQueue::ProductListingContentAssessment,
                WorkerQueue::ProductListingEmbed,
                WorkerQueue::ProductListingTranslate,
            ] {
                assert_eq!(queues.iter().filter(|q| **q == queue).count(), 1);
            }
            assert_eq!(
                queues.contains(&WorkerQueue::WatchlistNotification),
                payload.get("pricing").is_some()
            );
        }
    }

    #[test]
    fn returns_to_sale_route_embedding_and_translation_catch_up() {
        let catch_up = vec![
            WorkerQueue::ProductListingOpenSearch,
            WorkerQueue::WatchlistNotification,
            WorkerQueue::ProductListingTranslate,
            WorkerQueue::ProductListingEmbed,
        ];
        let watchlist_only = vec![
            WorkerQueue::ProductListingOpenSearch,
            WorkerQueue::WatchlistNotification,
        ];
        let availability =
            |previous: Value, current: Value| json!({"previous": previous, "current": current});
        for (payload, expected) in [
            (
                json!({"availability": availability(json!("SOLD_OUT"), json!("IN_STOCK"))}),
                &catch_up,
            ),
            (
                json!({"availability": availability(json!("OUT_OF_STOCK"), json!(null))}),
                &catch_up,
            ),
            (
                json!({"availability": availability(json!("UNAVAILABLE"), json!("RESERVED"))}),
                &catch_up,
            ),
            (
                json!({"availability": availability(json!("SOLD_OUT"), json!("OUT_OF_STOCK"))}),
                &watchlist_only,
            ),
            (
                json!({"availability": availability(json!("IN_STOCK"), json!("SOLD_OUT"))}),
                &watchlist_only,
            ),
            (
                json!({"availability": availability(json!(null), json!("AVAILABLE"))}),
                &watchlist_only,
            ),
            (
                json!({"availability": availability(json!("SOLD_OUT"), json!(null)),
                    "lifecycle": {"transition": "WITHDRAWN", "previousAvailability": "SOLD_OUT"}}),
                &watchlist_only,
            ),
            (
                json!({"availability": availability(json!(null), json!("AVAILABLE")),
                    "lifecycle": {"transition": "RESTORED"}}),
                &catch_up,
            ),
            (
                json!({"availability": availability(json!(null), json!("SOLD_OUT")),
                    "lifecycle": {"transition": "RESTORED"}}),
                &watchlist_only,
            ),
            (
                json!({"lifecycle": {"transition": "RESTORED"}}),
                &vec![
                    WorkerQueue::ProductListingOpenSearch,
                    WorkerQueue::ProductListingTranslate,
                    WorkerQueue::ProductListingEmbed,
                ],
            ),
        ] {
            let row = json!({"event_id":"01900000-0000-7000-8000-000000000004","product_listing_id":"01900000-0000-7000-8000-000000000003","event_type":"PRODUCT_LISTING_CHANGED","event_group":"DOMAIN","event_type_schema_version":1,"payload":payload});
            let jobs = route_change(&change("product_listing_events", row)).unwrap();
            assert_eq!(
                *expected,
                jobs.iter().map(|job| job.target_queue).collect::<Vec<_>>(),
                "{payload}"
            );
        }
    }

    #[test]
    fn text_change_cdc_rejects_incomplete_unknown_or_noncanonical_values() {
        for delta in [
            json!(null),
            json!({"current":null}),
            json!({"previous":null,"current":null}),
            json!({"previous":null,"current":{"text":"Title","language":"EN"}}),
            json!({"previous":null,"current":{"text":"Title","language":"en","extra":true}}),
        ] {
            let row = json!({"event_id":"01900000-0000-7000-8000-000000000004","product_listing_id":"01900000-0000-7000-8000-000000000003","event_type":"PRODUCT_LISTING_CHANGED","event_group":"DOMAIN","event_type_schema_version":1,"payload":{"title":delta}});
            assert!(route_change(&change("product_listing_events", row)).is_err());
        }
    }

    #[test]
    fn product_change_and_enrichment_routes_preserve_remaining_destinations() {
        let price = json!({"pricing": {"price": {"previous": null,
            "current": {"type": "MONETARY", "amount": 100, "currency": "EUR"}}}});
        let availability = json!({"availability": {"previous": null, "current": "AVAILABLE"}});
        let images = json!({"images": {"previousCount": 0, "currentCount": 1}});
        let mut combined = price.clone();
        combined
            .as_object_mut()
            .unwrap()
            .extend(availability.as_object().unwrap().clone());
        combined
            .as_object_mut()
            .unwrap()
            .extend(images.as_object().unwrap().clone());
        for (event_type, event_group, payload, expected) in [
            (
                "PRODUCT_LISTING_CHANGED",
                "DOMAIN",
                price,
                vec![
                    WorkerQueue::ProductListingOpenSearch,
                    WorkerQueue::WatchlistNotification,
                ],
            ),
            (
                "PRODUCT_LISTING_CHANGED",
                "DOMAIN",
                availability,
                vec![
                    WorkerQueue::ProductListingOpenSearch,
                    WorkerQueue::WatchlistNotification,
                ],
            ),
            (
                "PRODUCT_LISTING_CHANGED",
                "DOMAIN",
                images,
                vec![
                    WorkerQueue::ProductListingOpenSearch,
                    WorkerQueue::ProductListingEmbed,
                ],
            ),
            (
                "PRODUCT_LISTING_CHANGED",
                "DOMAIN",
                combined,
                vec![
                    WorkerQueue::ProductListingOpenSearch,
                    WorkerQueue::WatchlistNotification,
                    WorkerQueue::ProductListingEmbed,
                ],
            ),
            (
                "PRODUCT_LISTING_CHANGED",
                "DOMAIN",
                json!({"pricing": {"priceEstimateMin": {"previous": null, "current": {"amount": 100, "currency": "EUR"}}}}),
                vec![WorkerQueue::ProductListingOpenSearch],
            ),
            (
                "ENRICHMENT_EMBEDDED",
                "ENRICHMENT",
                json!({"sourceEventId": "01900000-0000-7000-8000-000000000003"}),
                vec![WorkerQueue::ProductListingOpenSearch],
            ),
            (
                "ENRICHMENT_TRANSLATED_TITLES",
                "ENRICHMENT",
                json!({"sourceEventId": "01900000-0000-7000-8000-000000000003", "sourceLanguage": "de", "targetLanguages": ["en"]}),
                vec![WorkerQueue::ProductListingOpenSearch],
            ),
            (
                "ENRICHMENT_GEOGRAPHY_UPDATED",
                "ENRICHMENT",
                json!({}),
                vec![WorkerQueue::ProductListingOpenSearch],
            ),
            (
                "ENRICHMENT_CONTENT_ASSESSED",
                "ENRICHMENT",
                json!({}),
                vec![WorkerQueue::ProductListingOpenSearch],
            ),
        ] {
            let jobs = route_change(&change(
                "product_listing_events",
                json!({
                    "event_id": "01900000-0000-7000-8000-000000000004",
                    "product_listing_id": "01900000-0000-7000-8000-000000000003",
                    "event_type": event_type,
                    "event_group": event_group,
                    "event_type_schema_version": 1,
                    "payload": payload,
                }),
            ))
            .unwrap();
            assert_eq!(
                expected,
                jobs.iter().map(|job| job.target_queue).collect::<Vec<_>>(),
                "{event_type}"
            );
            for job in &jobs {
                assert!(job.validate().is_ok());
                assert_eq!(job.idempotency_key, jobs[0].idempotency_key);
                assert_eq!(job.ordering_key, jobs[0].ordering_key);
            }
        }
    }

    #[test]
    fn raw_revision_fanout_has_stable_keys_and_typed_metadata() {
        let jobs = route_change(&change(
            "product_listing_raw_revisions",
            json!({
                "product_listing_raw_stream_id": "01900000-0000-7000-8000-000000000001",
                "product_listing_raw_revision_id": "01900000-0000-7000-8000-000000000002",
                "revision": 3,
            }),
        ))
        .unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(
            jobs[0].target_queue,
            WorkerQueue::ProductListingRawNormalization
        );
        assert_eq!(
            jobs[0].idempotency_key.as_str(),
            "product-listing-raw-revision:prr_01j0000000e008000000000002"
        );
        assert_eq!(
            jobs[0].ordering_key.as_str(),
            "product-listing-raw-stream:prs_01j0000000e008000000000001"
        );
        assert!(
            matches!(&jobs[0].payload, DomainJobPayload::ProductListingRawRevision(job) if job.revision == 3)
        );
    }

    #[test]
    fn removed_search_filter_source_fails_closed() {
        assert_eq!(
            CdcTable::Unknown("search_filters".into()),
            CdcTable::from("search_filters")
        );
        assert_eq!(
            Err(CdcRouteError::UnsupportedTableForWorker(
                "search_filters".into()
            )),
            route_change(&change("search_filters", json!({}))),
        );
    }

    #[test]
    fn tables_without_routes_produce_no_jobs() {
        for table in ["users", "product_listings", "product_listing_watchlist"] {
            assert!(
                route_change(&change(table, json!({}))).unwrap().is_empty(),
                "{table}"
            );
        }
    }

    #[test]
    fn consent_insert_creates_one_compact_schema_one_fifo_job() {
        let jobs = route_change(&change(
            "marketing_email_consent_sync_intents",
            json!({
                "intent_id": "01890a5d-ac96-774b-bf1d-d5586c639f75",
                "recipient_key": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            }),
        ))
        .unwrap();
        assert_eq!(1, jobs.len());
        let job = &jobs[0];
        assert_eq!(WorkerQueue::MarketingConsentSync, job.target_queue);
        assert_eq!(
            "marketing-consent:mci_01h455vb4pex5vy7enb1p677vn",
            job.idempotency_key.as_str()
        );
        assert_eq!(
            "marketing-email:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            job.ordering_key.as_str()
        );
        assert!(matches!(
            &job.payload,
            DomainJobPayload::MarketingConsentSyncIntentCreated(intent)
                if intent.marketing_consent_sync_intent_id.to_string() == "mci_01h455vb4pex5vy7enb1p677vn"
        ));
        let prepared = aura_historia_jobs::prepare(job).unwrap();
        let body: Value = serde_json::from_str(prepared.body()).unwrap();
        assert_eq!(1, body["schema_version"]);
        assert_eq!("marketing-consent-sync", body["scope"]);
        assert_eq!("MARKETING_CONSENT_SYNC_INTENT_CREATED", body["job_type"]);
        assert_eq!(
            "mci_01h455vb4pex5vy7enb1p677vn",
            body["payload"]["marketing_consent_sync_intent_id"]
        );
        assert_eq!(1, body["payload"].as_object().unwrap().len());
        let fifo = prepared.fifo_message_attributes().unwrap();
        assert_eq!(job.ordering_key.as_str(), fifo.message_group_id());
        assert_eq!(
            job.idempotency_key.as_str(),
            fifo.message_deduplication_id()
        );
        for forbidden in [
            "private@example.test",
            "profile_snapshot",
            "raw_token",
            "consent_proof",
            "source_key",
            "lease_token",
            "provider_payload",
        ] {
            assert!(!prepared.body().contains(forbidden));
        }
    }

    #[test]
    fn consent_jobs_group_by_recipient_and_replay_deterministically() {
        let first = change(
            "marketing_email_consent_sync_intents",
            json!({
                "intent_id": "01890a5d-ac96-774b-bf1d-d5586c639f75",
                "recipient_key": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            }),
        );
        let second = change(
            "marketing_email_consent_sync_intents",
            json!({
                "intent_id": "01890a5d-ac96-774b-bf1d-d5586c639f76",
                "recipient_key": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            }),
        );
        let different_recipient = change(
            "marketing_email_consent_sync_intents",
            json!({
                "intent_id": "01890a5d-ac96-774b-bf1d-d5586c639f77",
                "recipient_key": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            }),
        );
        let first_jobs = route_change(&first).unwrap();
        let second_jobs = route_change(&second).unwrap();
        let different_jobs = route_change(&different_recipient).unwrap();
        let first_job = &first_jobs[0];
        let second_job = &second_jobs[0];
        let different_job = &different_jobs[0];
        assert_eq!(first_job.ordering_key, second_job.ordering_key);
        assert_ne!(first_job.idempotency_key, second_job.idempotency_key);
        assert_ne!(first_job.ordering_key, different_job.ordering_key);

        let first_replay = aura_historia_jobs::prepare(&route_change(&first).unwrap()[0]).unwrap();
        // Prepared bytes and FIFO metadata contain no clock, Lambda request, or SQS message ID.
        let replay_after_dedup_window =
            aura_historia_jobs::prepare(&route_change(&first).unwrap()[0]).unwrap();
        assert_eq!(first_replay, replay_after_dedup_window);
    }

    #[test]
    fn consent_rejects_invalid_ids_or_recipient_keys() {
        for record in [
            json!({"recipient_key": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
            json!({"intent_id": "usr_01h455vb4pex5vy7enb1p677vn", "recipient_key": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
            json!({"intent_id": "01890a5d-ac96-474b-bf1d-d5586c639f75", "recipient_key": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}),
            json!({"intent_id": "01890a5d-ac96-774b-bf1d-d5586c639f75", "recipient_key": "short"}),
            json!({"intent_id": "01890a5d-ac96-774b-bf1d-d5586c639f75", "recipient_key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}),
        ] {
            assert!(route_change(&change("marketing_email_consent_sync_intents", record)).is_err());
        }
    }

    #[test]
    fn raw_revision_rejects_revision_zero() {
        let invalid = change(
            "product_listing_raw_revisions",
            json!({
                "product_listing_raw_stream_id": "01900000-0000-7000-8000-000000000001",
                "product_listing_raw_revision_id": "01900000-0000-7000-8000-000000000002",
                "revision": 0,
            }),
        );
        assert_eq!(
            route_change(&invalid).unwrap_err(),
            CdcRouteError::InvalidProductListingRawRevision
        );
    }

    #[test]
    fn delivery_projects_without_price_notifications_or_private_job_content() {
        let config = product_listing_core::delivery::ListingDelivery::inherited(
            "ls_01h455vb4pex5vy7enb1p677v1".parse().unwrap(),
        );
        let current = shipping_json::listing_delivery::encode::<
            crate::delivery::StoredDeliveryReferences,
        >(&config)
        .unwrap();
        let row = serde_json::json!({"event_id":"01900000-0000-7000-8000-000000000004","product_listing_id":"01900000-0000-7000-8000-000000000003","event_type":"PRODUCT_LISTING_CHANGED","event_group":"DOMAIN","event_type_schema_version":1,"payload":{"delivery":{"previous":null,"current":current}}});
        let jobs = route_change(&change("product_listing_events", row.clone())).unwrap();
        assert_eq!(
            vec![WorkerQueue::ProductListingOpenSearch],
            jobs.iter().map(|j| j.target_queue).collect::<Vec<_>>()
        );
        for job in jobs {
            let body = aura_historia_jobs::wire::encode(&job).unwrap();
            assert!(!body.contains("LISTING_DELIVERY") && !body.contains("selection"));
        }
        let mut unsupported = row.clone();
        unsupported["event_type_schema_version"] = serde_json::json!(2);
        assert!(route_change(&change("product_listing_events", unsupported)).is_err());
        let mut corrupt = row;
        corrupt["payload"]["delivery"]
            .as_object_mut()
            .unwrap()
            .remove("previous");
        assert!(route_change(&change("product_listing_events", corrupt)).is_err());
    }

    #[test]
    fn should_validate_optional_delivery_in_discovered_events() {
        use listing_source_core::ListingSourceId;

        let source = ListingSourceId::new();
        let delivery =
            shipping_json::listing_delivery::encode::<crate::delivery::StoredDeliveryReferences>(
                &product_listing_core::delivery::ListingDelivery::inherited(source),
            )
            .unwrap();
        let row = json!({
            "event_id": EventId::new().into_uuid(),
            "product_listing_id": ProductListingId::new().into_uuid(),
            "event_type": "PRODUCT_LISTING_DISCOVERED",
            "event_group": "DOMAIN",
            "event_type_schema_version": 1,
            "payload": {
                "listingSourceId": source.into_uuid(),
                "sourceListingId": "fixture-source-id",
                "title": null,
                "description": null,
                "pricing": {"price": null, "priceEstimateMin": null, "priceEstimateMax": null},
                "availability": null,
                "url": "https://example.test/product",
                "imageCount": 0,
                "auction": null
            }
        });
        let without_delivery =
            route_change(&change("product_listing_events", row.clone())).unwrap();
        let mut with_delivery = row;
        with_delivery["payload"]["delivery"] = delivery;
        assert_eq!(
            without_delivery,
            route_change(&change("product_listing_events", with_delivery.clone())).unwrap()
        );
        for (field, value) in [
            ("listingSourceId", json!(ListingSourceId::new().into_uuid())),
            ("delivery", Value::Null),
            ("unexpected", json!(true)),
        ] {
            let mut corrupt = with_delivery.clone();
            corrupt["payload"][field] = value;
            assert!(route_change(&change("product_listing_events", corrupt)).is_err());
        }
    }

    #[test]
    fn geography_routes_only_compact_work_and_actual_enrichment() {
        let row = serde_json::json!({"event_id":EventId::new().into_uuid(),"product_listing_id":ProductListingId::new().into_uuid(),"event_type":"ENRICHMENT_GEOGRAPHY_UPDATED","event_group":"ENRICHMENT","event_type_schema_version":1,"payload":{}});
        let jobs =
            route_change(&change("product_listing_events", row.clone())).expect("valid enrichment");
        assert_eq!(
            vec![WorkerQueue::ProductListingOpenSearch],
            jobs.iter().map(|j| j.target_queue).collect::<Vec<_>>()
        );
        let mut poison = row;
        poison["payload"] = serde_json::json!({"coordinates":[1,2]});
        assert!(route_change(&change("product_listing_events", poison)).is_err());
        let row = serde_json::json!({"work_id":product_listing_service::geography::GeographyWorkId::new().into_uuid(),"generation":2});
        let jobs = route_change(&change("listing_geography_wakeups", row.clone()))
            .expect("compact wake-up");
        assert_eq!(WorkerQueue::ListingGeography, jobs[0].target_queue);
        assert!(aura_historia_jobs::encode(&jobs[0]).is_ok());
        let mut poison = row.clone();
        poison["generation"] = serde_json::json!(0);
        assert!(route_change(&change("listing_geography_wakeups", poison)).is_err());
        let mut poison = row.clone();
        poison["generation"] = serde_json::json!("2");
        assert!(route_change(&change("listing_geography_wakeups", poison)).is_err());
        let mut poison = row;
        poison["address"] = serde_json::json!("must never enter a job");
        assert!(route_change(&change("listing_geography_wakeups", poison)).is_err());
    }

    #[test]
    fn shipping_routes_only_compact_work_and_actual_enrichment() {
        let row = serde_json::json!({"event_id":EventId::new().into_uuid(),"product_listing_id":ProductListingId::new().into_uuid(),"event_type":"ENRICHMENT_SHIPPING_UPDATED","event_group":"ENRICHMENT","event_type_schema_version":1,"payload":{}});
        let jobs =
            route_change(&change("product_listing_events", row.clone())).expect("valid enrichment");
        assert_eq!(
            vec![WorkerQueue::ProductListingOpenSearch],
            jobs.iter().map(|j| j.target_queue).collect::<Vec<_>>()
        );
        let mut poison = row;
        poison["payload"] = serde_json::json!({"coordinates":[1,2]});
        assert!(route_change(&change("product_listing_events", poison)).is_err());
        let row = serde_json::json!({"work_id":product_listing_service::shipping_projection::ShippingWorkId::new().into_uuid(),"generation":2});
        let jobs = route_change(&change("listing_shipping_wakeups", row.clone()))
            .expect("compact wake-up");
        assert_eq!(WorkerQueue::ListingShipping, jobs[0].target_queue);
        assert!(aura_historia_jobs::encode(&jobs[0]).is_ok());
        let mut poison = row.clone();
        poison["generation"] = serde_json::json!(0);
        assert!(route_change(&change("listing_shipping_wakeups", poison)).is_err());
        let mut poison = row.clone();
        poison["generation"] = serde_json::json!("2");
        assert!(route_change(&change("listing_shipping_wakeups", poison)).is_err());
        let mut poison = row;
        poison["address"] = serde_json::json!("must never enter a job");
        assert!(route_change(&change("listing_shipping_wakeups", poison)).is_err());
    }
}
