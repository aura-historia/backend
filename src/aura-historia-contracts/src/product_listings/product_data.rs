use crate::listing_sources::PublicListingSourceOperatorData;
use crate::shipping::listing::{
    ListingShippingDetailData, ListingShippingProjection, ListingShippingSummaryData,
    PersonalizedShippingDetailData, PersonalizedShippingSummaryData,
};
use crate::values::{LocalizedTextData, PriceData, ProductListingPriceData};
use auction_core::{AuctionFormat, AuctionId, AuctionReportedStatus, AuctionSchedule};

use domain_primitives::event_id::EventId;

use fxrate_core::FxRateId;
use listing_source_core::ListingSourceId;

use notification_core::{
    notification_id::NotificationId, presentation::NotificationImagePresentation,
};
use product_listing_core::listing_availability::ListingAvailability;
use product_listing_core::listing_lifecycle::ListingLifecycle;
use product_listing_core::product_listing::{ProductListingAuction, ProductListingPricing};
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_core::product_listing_slug_id::ProductListingSlugId;

use product_listing_core::content_policy::ContentPolicyDecision;
use product_listing_core::source_listing_id::SourceListingId;
use product_listing_service::listing_text::ListingText;
use product_listing_service::ports::{ListingSourceSummary, ProductListingAuctionSummary};
use product_listing_service::shipping::{AdvertisedShipping, PersonalizedShipping};
use product_listing_service::use_cases::{
    DisplayProductListingPricing, PersonalizedProductListingDetailsView,
    PersonalizedProductListingSummary, ProductListingDetailsView, ProductListingImageView,
    ProductListingPricingPresentation, ProductListingPricingValuation, ProductListingSummary,
    ProductListingSummaryPriceValuation,
};
use product_listing_service::user_state::{
    ContentVisibilityUserState, NotificationUserState, ProductListingUserStateView,
    SearchFilterUserState, WatchlistUserState,
};
use schemars::JsonSchema;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use search_filter_core::user_search_filter_name::UserSearchFilterName;
use serde::Serialize;

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PersonalizedData<ItemData, UserStateData> {
    pub item: ItemData,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_state: Option<UserStateData>,
}

use time::OffsetDateTime;
use url::Url;

/// A listing text as the source published it and as shown for the requested language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListingTextData {
    /// Text as the source published it, normalized: styled letters and digits are presented as
    /// ordinary text, emoji and ornamental symbols are removed, a title written entirely in
    /// capitals is capitalized word by word and truncation ellipses remain stable. Omitted where the response does not carry the original, such as search and
    /// similar-listing summaries and notification payloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    original: Option<LocalizedTextData>,
    /// Text to show for the requested language. Chosen from the translations and the original in
    /// the order requested language, `en`, `de`, then any other language, so it can be the
    /// original itself. Always present; compare its `language` with `original.language` to tell
    /// whether the text was translated.
    localized: LocalizedTextData,
}

impl<T: Into<String>> From<ListingText<T>> for ListingTextData {
    fn from(text: ListingText<T>) -> Self {
        Self {
            original: text.original.map(Into::into),
            localized: text.localized.into(),
        }
    }
}

/// `Shipping` and `Images` follow the response purpose: complete by default, bounded in collections.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProductListingDetailsData<
    Shipping = ListingShippingDetailData,
    Images = ProductListingImagesData,
> {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Shipping")]
    shipping: Option<Shipping>,
    #[schemars(schema_with = "crate::wire::schema::product_listing_id")]
    product_listing_id: ProductListingId,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    product_listing_title_slug_id: Option<ProductListingSlugId>,
    #[schemars(schema_with = "crate::wire::schema::event_id")]
    event_id: EventId,
    source: ListingSourceSummaryData,
    #[serde(serialize_with = "crate::wire::source_listing_id::serialize")]
    #[schemars(with = "String")]
    source_listing_id: SourceListingId,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<ListingTextData>,
    pricing: ProductListingPricingPresentationData,
    #[serde(
        with = "crate::wire::listing::availability_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::listing::availability_option_schema")]
    availability: Option<ListingAvailability>,
    #[serde(with = "crate::wire::listing::lifecycle")]
    #[schemars(schema_with = "crate::wire::listing::lifecycle_schema")]
    lifecycle: ListingLifecycle,
    #[schemars(schema_with = "crate::wire::schema::source_url")]
    url: Url,
    #[schemars(description = crate::wire::description::VIEW_LINK)]
    view_link: crate::values::ViewLinkData,
    #[serde(flatten)]
    images: Images,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_policy: Option<ContentPolicyData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auction: Option<AuctionSummaryData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lot: Option<ProductListingLotData>,
    /// Where the listing's provider advertises its inventory: the effective advertised-inventory
    /// geography that geographic search summaries return, without `point`, `precision` and
    /// `distanceKm`. Omitted when the listing has none, or when only coordinates locate it.
    #[serde(skip_serializing_if = "Option::is_none")]
    geography: Option<crate::geographic_search::ListingGeographyData>,
    #[serde(with = "time::serde::rfc3339")]
    #[schemars(schema_with = "crate::wire::schema::datetime")]
    created: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[schemars(schema_with = "crate::wire::schema::datetime")]
    updated: OffsetDateTime,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProductListingUserStateData<Shipping = PersonalizedShippingDetailData> {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Shipping")]
    shipping: Option<Shipping>,
    #[serde(skip_serializing_if = "Option::is_none")]
    watchlist: Option<WatchlistUserStateData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_visibility: Option<ContentVisibilityUserStateData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notification: Option<NotificationUserStateData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    search_filter: Option<SearchFilterUserStateData>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct WatchlistUserStateData {
    watching: bool,
    notifications: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ContentVisibilityUserStateData {
    show_unassessed_or_sensitive_content: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct NotificationUserStateData {
    #[schemars(schema_with = "crate::wire::schema::notification_ids")]
    unseen_notification_ids: Vec<NotificationId>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SearchFilterUserStateData {
    matched: bool,
    /// Deprecated: always `false`. No plan hides saved-search matches; the field stays until
    /// clients stop reading it.
    #[schemars(extend("deprecated" = true))]
    hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::wire::schema::optional_user_search_filter_id")]
    user_search_filter_id: Option<UserSearchFilterId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    user_search_filter_name: Option<UserSearchFilterName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    match_feedback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shipping_match_valuation: Option<crate::shipping::listing::ShippingMatchValuationData>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ListingSourceSummaryData {
    #[schemars(schema_with = "crate::wire::schema::listing_source_id")]
    listing_source_id: ListingSourceId,
    name: String,
    slug_id: String,
    operator: PublicListingSourceOperatorData,
}

impl From<ListingSourceSummary> for ListingSourceSummaryData {
    fn from(source: ListingSourceSummary) -> Self {
        Self {
            listing_source_id: source.listing_source_id,
            name: source.name.as_ref().to_owned(),
            slug_id: source.slug_id.to_string(),
            operator: PublicListingSourceOperatorData::new(
                &source.operator.name,
                source.operator.partner,
            ),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProductListingSummaryData {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ListingShippingSummaryData")]
    shipping: Option<ListingShippingSummaryData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    geography: Option<crate::geographic_search::ListingGeographyData>,
    #[schemars(schema_with = "crate::wire::schema::product_listing_id")]
    product_listing_id: ProductListingId,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    product_listing_title_slug_id: Option<ProductListingSlugId>,
    #[schemars(schema_with = "crate::wire::schema::event_id")]
    event_id: EventId,
    source: ListingSourceSummaryData,
    #[serde(serialize_with = "crate::wire::source_listing_id::serialize")]
    #[schemars(with = "String")]
    source_listing_id: SourceListingId,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::wire::schema::optional_auction_id")]
    auction_id: Option<AuctionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<ListingTextData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_price: Option<ProductListingPriceData>,
    price_valuation: ProductListingSummaryPriceValuationData,
    #[serde(
        with = "crate::wire::listing::availability_option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::listing::availability_option_schema")]
    availability: Option<ListingAvailability>,
    #[serde(with = "crate::wire::listing::lifecycle")]
    #[schemars(schema_with = "crate::wire::listing::lifecycle_schema")]
    lifecycle: ListingLifecycle,
    #[schemars(schema_with = "crate::wire::schema::source_url")]
    url: Url,
    #[schemars(description = crate::wire::description::VIEW_LINK)]
    view_link: crate::values::ViewLinkData,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<ProductListingImageData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_policy: Option<ContentPolicyData>,
    #[serde(with = "time::serde::rfc3339")]
    #[schemars(schema_with = "crate::wire::schema::datetime")]
    updated: OffsetDateTime,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProductListingPricingPresentationData {
    source: ProductListingPricingData,
    display: ProductListingPricingData,
    valuation: ProductListingPricingValuationData,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProductListingPricingData {
    #[serde(skip_serializing_if = "Option::is_none")]
    price: Option<ProductListingPriceData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    price_estimate_min: Option<PriceData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    price_estimate_max: Option<PriceData>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
enum ProductListingPricingValuationData {
    Current {
        #[serde(rename = "fxRateId")]
        #[schemars(schema_with = "crate::wire::schema::fx_rate_id")]
        fx_rate_id: FxRateId,
        #[serde(rename = "capturedAt", with = "time::serde::rfc3339")]
        #[schemars(schema_with = "crate::wire::schema::datetime")]
        captured_at: OffsetDateTime,
    },
    SaleObservation {
        #[serde(rename = "fxRateId")]
        #[schemars(schema_with = "crate::wire::schema::fx_rate_id")]
        fx_rate_id: FxRateId,
        #[serde(rename = "capturedAt", with = "time::serde::rfc3339")]
        #[schemars(schema_with = "crate::wire::schema::datetime")]
        captured_at: OffsetDateTime,
        #[serde(rename = "observedAt", with = "time::serde::rfc3339")]
        #[schemars(schema_with = "crate::wire::schema::datetime")]
        observed_at: OffsetDateTime,
    },
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
enum ProductListingSummaryPriceValuationData {
    Current {
        #[serde(rename = "fxRateId")]
        #[schemars(schema_with = "crate::wire::schema::fx_rate_id")]
        fx_rate_id: FxRateId,
        #[serde(rename = "capturedAt", with = "time::serde::rfc3339")]
        #[schemars(schema_with = "crate::wire::schema::datetime")]
        captured_at: OffsetDateTime,
    },
    SaleObservation {
        #[serde(rename = "fxRateId")]
        #[schemars(schema_with = "crate::wire::schema::fx_rate_id")]
        fx_rate_id: FxRateId,
        #[serde(rename = "observedAt", with = "time::serde::rfc3339")]
        #[schemars(schema_with = "crate::wire::schema::datetime")]
        observed_at: OffsetDateTime,
    },
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProductListingImageData {
    #[schemars(schema_with = "crate::wire::schema::optional_url")]
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<Url>,
}

/// A listing image representation selected by the response's purpose.
pub trait ListingImagesProjection {
    fn project(images: Vec<ProductListingImageView>) -> Self;
}

/// Every listing image, for single-listing reads.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ProductListingImagesData {
    images: Vec<ProductListingImageData>,
}

impl ListingImagesProjection for ProductListingImagesData {
    fn project(images: Vec<ProductListingImageView>) -> Self {
        Self {
            images: images.into_iter().map(Into::into).collect(),
        }
    }
}

/// Only the first listing image, for collection reads; omitted when the listing has none.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ProductListingPrimaryImageData {
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<ProductListingImageData>,
}

impl ListingImagesProjection for ProductListingPrimaryImageData {
    fn project(images: Vec<ProductListingImageView>) -> Self {
        Self {
            image: images.into_iter().next().map(Into::into),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(tag = "decision", rename_all = "SCREAMING_SNAKE_CASE")]
enum ContentPolicyData {
    Allowed,
    RequiresConsent { category: &'static str },
}

impl From<ContentPolicyDecision> for ContentPolicyData {
    fn from(value: ContentPolicyDecision) -> Self {
        match value {
            ContentPolicyDecision::Allowed => Self::Allowed,
            ContentPolicyDecision::RequiresConsent(category) => Self::RequiresConsent {
                category: category.as_str(),
            },
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProductListingAuctionData {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::wire::schema::optional_auction_id")]
    auction_id: Option<AuctionId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lot_number: Option<String>,
    #[schemars(range(max = u32::MAX))]
    #[serde(skip_serializing_if = "Option::is_none")]
    catalogue_position: Option<u32>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    bidding_opens: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    scheduled_closes: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    reported_closed_at: Option<OffsetDateTime>,
}

impl<Shipping, Images> ProductListingDetailsData<Shipping, Images>
where
    Shipping: ListingShippingProjection<Source = AdvertisedShipping>,
    Images: ListingImagesProjection,
{
    fn from_view(view: ProductListingDetailsView) -> Self {
        Self {
            shipping: view.shipping.and_then(Shipping::project),
            product_listing_id: view.product_listing_id,
            product_listing_title_slug_id: view.product_listing_title_slug_id,
            event_id: view.event_id,
            source: view.source.into(),
            source_listing_id: view.source_listing_id,
            title: view.title.map(Into::into),
            pricing: view.pricing.into(),
            availability: view.availability,
            lifecycle: view.lifecycle,
            url: view.url,
            view_link: view.view_link.into(),
            images: Images::project(view.images),
            content_policy: view.content_policy.map(Into::into),
            auction: view.auction.map(Into::into),
            lot: view.lot.map(Into::into),
            geography: view
                .geography
                .and_then(crate::geographic_search::ListingGeographyData::place),
            created: view.created,
            updated: view.updated,
        }
    }
}

impl<Shipping, Images> From<ProductListingDetailsView>
    for ProductListingDetailsData<Shipping, Images>
where
    Shipping: ListingShippingProjection<Source = AdvertisedShipping>,
    Images: ListingImagesProjection,
{
    fn from(view: ProductListingDetailsView) -> Self {
        Self::from_view(view)
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ProductListingLotData {
    #[serde(skip_serializing_if = "Option::is_none")]
    lot_number: Option<String>,
    #[schemars(range(max = u32::MAX))]
    #[serde(skip_serializing_if = "Option::is_none")]
    catalogue_position: Option<u32>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    bidding_opens: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    scheduled_closes: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    reported_closed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AuctionSummaryData {
    #[schemars(schema_with = "crate::wire::schema::auction_id")]
    auction_id: AuctionId,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<LocalizedTextData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reported_status: Option<&'static str>,
    schedule: AuctionScheduleData,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AuctionScheduleData {
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    bidding_opens: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    live_starts: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    lots_begin_closing: Option<OffsetDateTime>,
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "crate::wire::schema::optional_datetime")]
    scheduled_end: Option<OffsetDateTime>,
}

impl From<ProductListingAuctionSummary> for AuctionSummaryData {
    fn from(value: ProductListingAuctionSummary) -> Self {
        Self {
            auction_id: value.auction_id,
            name: value.name.map(|name| LocalizedTextData {
                text: name.payload.as_ref().to_owned(),
                language: name.localization,
            }),
            format: value.format.map(AuctionFormat::as_str),
            reported_status: value.reported_status.map(AuctionReportedStatus::as_str),
            schedule: value.schedule.into(),
        }
    }
}

impl From<AuctionSchedule> for AuctionScheduleData {
    fn from(value: AuctionSchedule) -> Self {
        Self {
            bidding_opens: value.bidding_opens(),
            live_starts: value.live_starts(),
            lots_begin_closing: value.lots_begin_closing(),
            scheduled_end: value.scheduled_end(),
        }
    }
}

impl From<product_listing_service::ports::ProductListingLot> for ProductListingLotData {
    fn from(lot: product_listing_service::ports::ProductListingLot) -> Self {
        Self {
            lot_number: lot.lot_number.map(Into::into),
            catalogue_position: lot.catalogue_position.map(|position| position.value()),
            bidding_opens: lot.bidding_opens,
            scheduled_closes: lot.scheduled_closes,
            reported_closed_at: lot.reported_closed_at,
        }
    }
}

impl From<ProductListingAuction> for ProductListingAuctionData {
    fn from(auction: ProductListingAuction) -> Self {
        Self {
            auction_id: auction.auction_id(),
            lot_number: auction.lot_number().map(ToString::to_string),
            catalogue_position: auction
                .catalogue_position()
                .map(|position| position.value()),
            bidding_opens: auction.bidding_opens(),
            scheduled_closes: auction.scheduled_closes(),
            reported_closed_at: auction.reported_closed_at(),
        }
    }
}

impl From<ProductListingPricingPresentation> for ProductListingPricingPresentationData {
    fn from(pricing: ProductListingPricingPresentation) -> Self {
        Self {
            source: pricing.source.into(),
            display: pricing.display.into(),
            valuation: pricing.valuation.into(),
        }
    }
}

impl From<ProductListingPricing> for ProductListingPricingData {
    fn from(pricing: ProductListingPricing) -> Self {
        Self {
            price: pricing.price.map(Into::into),
            price_estimate_min: pricing.price_estimate_min.map(Into::into),
            price_estimate_max: pricing.price_estimate_max.map(Into::into),
        }
    }
}

impl From<DisplayProductListingPricing> for ProductListingPricingData {
    fn from(pricing: DisplayProductListingPricing) -> Self {
        Self {
            price: pricing.price.map(Into::into),
            price_estimate_min: pricing.price_estimate_min.map(Into::into),
            price_estimate_max: pricing.price_estimate_max.map(Into::into),
        }
    }
}

impl From<ProductListingSummaryPriceValuation> for ProductListingSummaryPriceValuationData {
    fn from(valuation: ProductListingSummaryPriceValuation) -> Self {
        match valuation {
            ProductListingSummaryPriceValuation::Current {
                fx_rate_id,
                captured_at,
            } => Self::Current {
                fx_rate_id,
                captured_at,
            },
            ProductListingSummaryPriceValuation::SaleObservation {
                fx_rate_id,
                observed_at,
            } => Self::SaleObservation {
                fx_rate_id,
                observed_at,
            },
        }
    }
}

impl From<ProductListingPricingValuation> for ProductListingPricingValuationData {
    fn from(valuation: ProductListingPricingValuation) -> Self {
        match valuation {
            ProductListingPricingValuation::Current {
                fx_rate_id,
                captured_at,
            } => Self::Current {
                fx_rate_id,
                captured_at,
            },
            ProductListingPricingValuation::SaleObservation {
                fx_rate_id,
                captured_at,
                observed_at,
            } => Self::SaleObservation {
                fx_rate_id,
                captured_at,
                observed_at,
            },
        }
    }
}

impl<Shipping: ListingShippingProjection<Source = PersonalizedShipping>>
    From<ProductListingUserStateView> for ProductListingUserStateData<Shipping>
{
    fn from(state: ProductListingUserStateView) -> Self {
        Self {
            shipping: state.shipping.and_then(Shipping::project),
            watchlist: state.watchlist.map(Into::into),
            content_visibility: state.content_visibility.map(Into::into),
            notification: state.notification.map(Into::into),
            search_filter: state.search_filter.map(Into::into),
        }
    }
}

impl From<WatchlistUserState> for WatchlistUserStateData {
    fn from(state: WatchlistUserState) -> Self {
        Self {
            watching: state.watching,
            notifications: state.notifications,
        }
    }
}

impl From<ContentVisibilityUserState> for ContentVisibilityUserStateData {
    fn from(state: ContentVisibilityUserState) -> Self {
        Self {
            show_unassessed_or_sensitive_content: state.show_unassessed_or_sensitive_content,
        }
    }
}

impl From<NotificationUserState> for NotificationUserStateData {
    fn from(state: NotificationUserState) -> Self {
        Self {
            unseen_notification_ids: state.unseen_notification_ids,
        }
    }
}

impl From<SearchFilterUserState> for SearchFilterUserStateData {
    fn from(state: SearchFilterUserState) -> Self {
        Self {
            matched: state.matched,
            hidden: false,
            user_search_filter_id: state.user_search_filter_id,
            user_search_filter_name: state.user_search_filter_name,
            match_feedback: state.match_feedback,
            shipping_match_valuation: state.shipping_match_valuation.map(Into::into),
        }
    }
}

impl ProductListingSummaryData {
    fn from_view(summary: ProductListingSummary) -> Self {
        Self {
            shipping: summary
                .shipping
                .and_then(ListingShippingSummaryData::project),
            product_listing_id: summary.product_listing_id,
            product_listing_title_slug_id: summary.product_listing_title_slug_id,
            event_id: summary.event_id,
            source: summary.source.into(),
            source_listing_id: summary.source_listing_id,
            auction_id: summary.auction_id,
            title: summary.title.map(ListingText::localized).map(Into::into),
            display_price: summary.display_price.map(Into::into),
            price_valuation: summary.price_valuation.into(),
            availability: summary.availability,
            lifecycle: summary.lifecycle,
            url: summary.url,
            view_link: summary.view_link.into(),
            image: summary.image.map(Into::into),
            content_policy: summary.content_policy.map(Into::into),
            geography: summary.geography.map(Into::into),
            updated: summary.updated,
        }
    }
}

impl From<ProductListingSummary> for ProductListingSummaryData {
    fn from(summary: ProductListingSummary) -> Self {
        Self::from_view(summary)
    }
}

impl ProductListingImageData {
    pub fn from_presented(image: NotificationImagePresentation) -> Self {
        Self { url: image.url }
    }
}

impl From<ProductListingImageView> for ProductListingImageData {
    fn from(image: ProductListingImageView) -> Self {
        Self { url: image.url }
    }
}

pub type PersonalizedProductListingDetailsData =
    PersonalizedData<ProductListingDetailsData, ProductListingUserStateData>;
/// A detail-shaped listing inside a collection carries the bounded collection shipping and only
/// its first image.
pub type PersonalizedProductListingCollectionDetailsData = PersonalizedData<
    ProductListingDetailsData<ListingShippingSummaryData, ProductListingPrimaryImageData>,
    ProductListingUserStateData<PersonalizedShippingSummaryData>,
>;
pub type PersonalizedProductListingSummaryData = PersonalizedData<
    ProductListingSummaryData,
    ProductListingUserStateData<PersonalizedShippingSummaryData>,
>;

fn personalized_details<Public, Images, Private>(
    personalized: PersonalizedProductListingDetailsView,
) -> PersonalizedData<ProductListingDetailsData<Public, Images>, ProductListingUserStateData<Private>>
where
    Public: ListingShippingProjection<Source = AdvertisedShipping>,
    Images: ListingImagesProjection,
    Private: ListingShippingProjection<Source = PersonalizedShipping>,
{
    PersonalizedData {
        item: ProductListingDetailsData::from_view(personalized.item),
        user_state: personalized.user_state.map(Into::into),
    }
}

/// A single listing read with complete advertised terms.
pub fn personalized_product_details_data(
    personalized: PersonalizedProductListingDetailsView,
) -> PersonalizedProductListingDetailsData {
    personalized_details(personalized)
}

/// A detail-shaped collection item with bounded shipping.
pub fn personalized_product_collection_details_data(
    personalized: PersonalizedProductListingDetailsView,
) -> PersonalizedProductListingCollectionDetailsData {
    personalized_details(personalized)
}

pub fn personalized_product_summary_data(
    personalized: PersonalizedProductListingSummary,
) -> PersonalizedProductListingSummaryData {
    PersonalizedData {
        item: ProductListingSummaryData::from_view(personalized.item),
        user_state: personalized.user_state.map(Into::into),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use auction_core::AuctionName;
    use localization::Localized;
    use time::macros::datetime;

    #[test]
    fn should_serialize_only_safe_full_detail_auction_parent_fields_with_exact_timestamps() {
        let auction_id = AuctionId::new();
        let summary = ProductListingAuctionSummary {
            auction_id,
            name: Some(Localized::new(
                localization::Language::En,
                AuctionName::try_from("Autumn Decorative Arts")
                    .unwrap_or_else(|error| panic!("valid test auction name: {error}")),
            )),
            format: Some(AuctionFormat::Timed),
            reported_status: Some(AuctionReportedStatus::Scheduled),
            schedule: AuctionSchedule::new(
                None,
                Some(datetime!(2026-10-18 16:00 UTC)),
                None,
                Some(datetime!(2026-10-19 16:00 UTC)),
            )
            .unwrap_or_else(|error| panic!("valid test auction schedule: {error}")),
        };

        let value = serde_json::to_value(AuctionSummaryData::from(summary))
            .unwrap_or_else(|error| panic!("serialize auction summary: {error}"));

        assert_eq!(
            Some(&serde_json::Value::String(auction_id.to_string())),
            value.get("auctionId")
        );
        assert_eq!(
            Some(&serde_json::Value::String("TIMED".to_owned())),
            value.get("format")
        );
        assert_eq!(
            Some(&serde_json::Value::String("SCHEDULED".to_owned())),
            value.get("reportedStatus")
        );
        assert_eq!(
            Some(&serde_json::Value::String(
                "2026-10-18T16:00:00Z".to_owned()
            )),
            value.pointer("/schedule/liveStarts")
        );
        assert_eq!(
            Some(&serde_json::Value::String(
                "2026-10-19T16:00:00Z".to_owned()
            )),
            value.pointer("/schedule/scheduledEnd")
        );
        assert!(value.get("sourceAuctionId").is_none());
        assert!(value.get("version").is_none());
    }

    #[test]
    fn should_serialize_deprecated_hidden_flag_as_false() -> Result<(), serde_json::Error> {
        let data = SearchFilterUserStateData::from(SearchFilterUserState {
            matched: true,
            ..Default::default()
        });
        let schema = serde_json::to_value(schemars::schema_for!(SearchFilterUserStateData))?;

        assert_eq!(
            Some(&serde_json::Value::Bool(false)),
            serde_json::to_value(data)?.get("hidden")
        );
        assert_eq!(
            Some(&serde_json::Value::Bool(true)),
            schema.pointer("/properties/hidden/deprecated")
        );
        Ok(())
    }

    #[test]
    fn should_omit_undisclosed_user_state_sections() -> Result<(), serde_json::Error> {
        let data = ProductListingUserStateData::<PersonalizedShippingDetailData>::from(
            ProductListingUserStateView {
                notification: Some(NotificationUserState {
                    unseen_notification_ids: Vec::new(),
                }),
                ..Default::default()
            },
        );

        assert_eq!(
            serde_json::json!({"notification": {"unseenNotificationIds": []}}),
            serde_json::to_value(data)?
        );
        Ok(())
    }

    #[test]
    fn should_serialize_a_presented_redacted_image() {
        let data = ProductListingImageData::from(
            product_listing_service::use_cases::ProductListingImageView { url: None },
        );
        assert_eq!(data.url, None);
    }

    #[test]
    fn should_serialize_listing_source_operator_partner_status()
    -> Result<(), Box<dyn std::error::Error>> {
        let listing_source_id = ListingSourceId::new();
        let source = ListingSourceSummary {
            listing_source_id,
            name: listing_source_core::ListingSourceName::try_from("Ada Antiques")?,
            slug_id: listing_source_core::ListingSourceSlugId::raw("ada-antiques")?,
            operator: product_listing_service::ports::ListingSourceOperatorSummary {
                name: party_core::party_name::PartyName::try_from("Ada Antiques GmbH")?,
                partner: true,
            },
        };

        assert_eq!(
            serde_json::json!({
                "listingSourceId": listing_source_id,
                "name": "Ada Antiques",
                "slugId": "ada-antiques",
                "operator": {"name": "Ada Antiques GmbH", "partner": true}
            }),
            serde_json::to_value(ListingSourceSummaryData::from(source))?
        );
        Ok(())
    }
}
