use crate::description::Description;
use crate::listing_availability::ListingAvailability;
use crate::listing_lifecycle::ListingLifecycle;
use crate::listing_takedown::ListingTakedown;
pub use crate::product_listing_auction::{
    CataloguePosition, InvalidCataloguePosition, InvalidLotNumber, InvalidProductListingAuction,
    LotNumber, ProductListingAuction,
};
use crate::product_listing_event::{
    ProductListingChanged, ProductListingDiscovered, ProductListingEventPayload,
    ProductListingImageCount, ProductListingImageCountConversionError,
    ProductListingLifecycleChange,
};
use crate::product_listing_id::ProductListingId;
use crate::product_listing_image::ProductListingImage;
use crate::product_listing_price::ProductListingPrice;
use crate::product_listing_slug_id::ProductListingSlugId;
use crate::source_listing_id::SourceListingId;
use crate::title::Title;
use domain_primitives::change_outcome::ChangeOutcome;
use fxrate_core::FxRateId;
use indexmap::IndexSet;
use listing_source_core::ListingSourceId;
use localization::{Language, Localized};
use money::Price;
use time::OffsetDateTime;
use url::Url;

#[derive(Debug, Clone, PartialEq)]
pub struct ProductListing {
    id: ProductListingId,
    title_slug_id: ProductListingSlugId,
    listing_source_id: ListingSourceId,
    source_listing_id: SourceListingId,
    title: Option<Localized<Language, Title>>,
    description: Option<Localized<Language, Description>>,
    pricing: ProductListingPricing,
    sale_observation: Option<ListingSaleObservation>,
    availability: Option<ListingAvailability>,
    lifecycle: ListingLifecycle,
    takedown: Option<ListingTakedown>,
    url: Url,
    images: IndexSet<ProductListingImage>,
    auction: Option<ProductListingAuction>,
    delivery: Option<crate::delivery::ListingDelivery>,
    pending_event_payload: Option<ProductListingEventPayload>,
    pending_image_baseline: Option<IndexSet<ProductListingImage>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewProductListing {
    pub id: ProductListingId,
    pub title_slug_id: ProductListingSlugId,
    pub listing_source_id: ListingSourceId,
    pub source_listing_id: SourceListingId,
    pub title: Option<Localized<Language, Title>>,
    pub description: Option<Localized<Language, Description>>,
    pub pricing: ProductListingPricing,
    pub availability: Option<ListingAvailability>,
    pub url: Url,
    pub images: IndexSet<ProductListingImage>,
    pub auction: Option<ProductListingAuction>,
}

#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct RehydratedProductListingState {
    pub id: ProductListingId,
    pub title_slug_id: ProductListingSlugId,
    pub listing_source_id: ListingSourceId,
    pub source_listing_id: SourceListingId,
    pub title: Option<Localized<Language, Title>>,
    pub description: Option<Localized<Language, Description>>,
    pub pricing: ProductListingPricing,
    pub sale_observation: Option<ListingSaleObservation>,
    pub availability: Option<ListingAvailability>,
    pub lifecycle: ListingLifecycle,
    pub takedown: Option<ListingTakedown>,
    pub url: Url,
    pub images: IndexSet<ProductListingImage>,
    pub auction: Option<ProductListingAuction>,
    pub delivery: Option<crate::delivery::ListingDelivery>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProductListingPricing {
    pub price: Option<ProductListingPrice>,
    pub price_estimate_min: Option<Price>,
    pub price_estimate_max: Option<Price>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum_macros::EnumIter)]
pub enum ProductListingPriceValuationBasis {
    Current,
    Event,
    SaleObservation,
}

impl ProductListingPriceValuationBasis {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "CURRENT",
            Self::Event => "EVENT",
            Self::SaleObservation => "SALE_OBSERVATION",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingSaleObservation {
    observed_at: OffsetDateTime,
    fx_rate_id: FxRateId,
}

impl ListingSaleObservation {
    pub const fn new(observed_at: OffsetDateTime, fx_rate_id: FxRateId) -> Self {
        Self {
            observed_at,
            fx_rate_id,
        }
    }

    pub const fn observed_at(self) -> OffsetDateTime {
        self.observed_at
    }

    pub const fn fx_rate_id(self) -> FxRateId {
        self.fx_rate_id
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RehydrateProductListingError {
    #[error("product listing title slug is invalid")]
    InvalidTitleSlugId,
    #[error("delivery configuration belongs to another source")]
    DeliverySourceMismatch,
    #[error("withdrawn listing has availability")]
    WithdrawnListingHasAvailability,
    #[error("taken-down listing is not withdrawn")]
    TakenDownListingNotWithdrawn,
    #[error("product listing image count exceeds u64")]
    ImageCountOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChangeListingAvailabilityError {
    #[error("listing is withdrawn")]
    ListingWithdrawn,
    #[error("product listing image count exceeds u64")]
    ImageCountOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChangeProductListingError {
    #[error("title must contain text")]
    EmptyTitle,
    #[error("listing is withdrawn")]
    ListingWithdrawn,
    /// Only lifting the takedown restores the listing.
    #[error("listing is taken down")]
    ListingTakenDown,
    #[error("product listing image count exceeds u64")]
    ImageCountOverflow,
    #[error("initial discovery cannot contain a lifecycle change")]
    InitialDiscoveryLifecycleChange,
    #[error("delivery configuration belongs to another source")]
    DeliverySourceMismatch,
    #[error("a different pending sale observation transition already exists")]
    ConflictingPendingObservation,
}

impl From<ProductListingImageCountConversionError> for ChangeProductListingError {
    fn from(_: ProductListingImageCountConversionError) -> Self {
        Self::ImageCountOverflow
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RecordListingSaleObservationError {
    #[error("a different sale observation already exists")]
    ConflictingExistingObservation,
    #[error("initial discovery cannot contain a sale observation")]
    InitialDiscoverySaleObservation,
    #[error("a different pending sale observation transition already exists")]
    ConflictingPendingObservation,
    #[error("product listing image count exceeds u64")]
    ImageCountOverflow,
}

impl ProductListing {
    /// Creates a listing from explicit, deterministic identity values.
    pub fn create(input: NewProductListing) -> Result<Self, RehydrateProductListingError> {
        let auction = ProductListingAuction::normalize(input.auction);
        let mut listing = Self::rehydrate(RehydratedProductListingState {
            delivery: None,
            id: input.id,
            title_slug_id: input.title_slug_id,
            listing_source_id: input.listing_source_id,
            source_listing_id: input.source_listing_id,
            title: input.title,
            description: input.description,
            pricing: input.pricing,
            sale_observation: None,
            availability: input.availability,
            lifecycle: ListingLifecycle::Active,
            takedown: None,
            url: input.url,
            images: input.images,
            auction,
        })?;
        listing.pending_event_payload = Some(ProductListingEventPayload::Discovered(
            listing
                .discovered_event()
                .map_err(|_| RehydrateProductListingError::ImageCountOverflow)?,
        ));
        Ok(listing)
    }

    #[doc(hidden)]
    pub fn rehydrate(
        state: RehydratedProductListingState,
    ) -> Result<Self, RehydrateProductListingError> {
        if state.lifecycle == ListingLifecycle::Withdrawn && state.availability.is_some() {
            return Err(RehydrateProductListingError::WithdrawnListingHasAvailability);
        }
        if state.takedown.is_some() && state.lifecycle != ListingLifecycle::Withdrawn {
            return Err(RehydrateProductListingError::TakenDownListingNotWithdrawn);
        }
        if state
            .delivery
            .as_ref()
            .is_some_and(|v| v.source_id() != state.listing_source_id)
        {
            return Err(RehydrateProductListingError::DeliverySourceMismatch);
        }
        Ok(Self {
            delivery: state.delivery.filter(|v| {
                v != &crate::delivery::ListingDelivery::inherited(state.listing_source_id)
            }),
            id: state.id,
            title_slug_id: state.title_slug_id,
            listing_source_id: state.listing_source_id,
            source_listing_id: state.source_listing_id,
            // A title without text, such as one made only of pictographs, is absent.
            title: state
                .title
                .filter(|title| !title.payload.as_ref().is_empty()),
            description: state.description,
            pricing: state.pricing,
            sale_observation: state.sale_observation,
            availability: state.availability,
            lifecycle: state.lifecycle,
            takedown: state.takedown,
            url: state.url,
            images: state.images,
            auction: ProductListingAuction::normalize(state.auction),
            pending_event_payload: None,
            pending_image_baseline: None,
        })
    }

    pub fn set_availability(
        &mut self,
        availability: ListingAvailability,
    ) -> Result<ChangeOutcome, ChangeListingAvailabilityError> {
        self.ensure_active_availability()?;
        if self.availability == Some(availability) {
            return Ok(ChangeOutcome::Unchanged);
        }
        self.change_availability(Some(availability))
            .map_err(|_| ChangeListingAvailabilityError::ImageCountOverflow)?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn clear_availability(&mut self) -> Result<ChangeOutcome, ChangeListingAvailabilityError> {
        self.ensure_active_availability()?;
        if self.availability.is_none() {
            return Ok(ChangeOutcome::Unchanged);
        }
        self.change_availability(None)
            .map_err(|_| ChangeListingAvailabilityError::ImageCountOverflow)?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn withdraw(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        if self.lifecycle == ListingLifecycle::Withdrawn {
            return Ok(ChangeOutcome::Unchanged);
        }
        if matches!(
            self.pending_event_payload,
            Some(ProductListingEventPayload::Discovered(_))
        ) {
            return Err(ChangeProductListingError::InitialDiscoveryLifecycleChange);
        }
        let previous_availability = self.availability;
        self.lifecycle = ListingLifecycle::Withdrawn;
        self.availability = None;
        self.coalesce_pending_change(|changed| {
            changed.change_availability(previous_availability, None);
            changed.change_lifecycle(ProductListingLifecycleChange::Withdrawn {
                previous_availability,
            });
        })?;
        Ok(ChangeOutcome::Changed)
    }

    /// Takes the listing down: withdraws it if it is active and marks it so that nothing but
    /// [`Self::lift_takedown`] restores it. A listing that is already withdrawn changes only by
    /// the mark, without a change event. A listing already taken down keeps its first takedown.
    pub fn take_down(
        &mut self,
        takedown: ListingTakedown,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        if self.takedown.is_some() {
            return Ok(ChangeOutcome::Unchanged);
        }
        self.withdraw()?;
        self.takedown = Some(takedown);
        Ok(ChangeOutcome::Changed)
    }

    /// Removes the takedown and restores the listing like [`Self::restore`].
    pub fn lift_takedown(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        let Some(takedown) = self.takedown.take() else {
            return Ok(ChangeOutcome::Unchanged);
        };
        if let Err(error) = self.restore() {
            self.takedown = Some(takedown);
            return Err(error);
        }
        Ok(ChangeOutcome::Changed)
    }

    pub fn restore(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        if self.takedown.is_some() {
            return Err(ChangeProductListingError::ListingTakenDown);
        }
        if self.lifecycle == ListingLifecycle::Active {
            return Ok(ChangeOutcome::Unchanged);
        }
        self.lifecycle = ListingLifecycle::Active;
        self.availability = None;
        self.coalesce_pending_change(|changed| {
            changed.change_lifecycle(ProductListingLifecycleChange::Restored);
        })?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn record_sale_observation(
        &mut self,
        observation: ListingSaleObservation,
    ) -> Result<ChangeOutcome, RecordListingSaleObservationError> {
        if matches!(
            self.pending_event_payload,
            Some(ProductListingEventPayload::Discovered(_))
        ) {
            return Err(RecordListingSaleObservationError::InitialDiscoverySaleObservation);
        }
        match self.sale_observation {
            None => {
                if let Some(ProductListingEventPayload::Changed(changed)) =
                    &self.pending_event_payload
                {
                    changed
                        .validate_sale_observation_change(None, Some(observation))
                        .map_err(|_| {
                            RecordListingSaleObservationError::ConflictingPendingObservation
                        })?;
                }
                self.sale_observation = Some(observation);
                self.coalesce_pending_change(|changed| {
                    changed.change_sale_observation(None, Some(observation));
                })
                .map_err(|_| RecordListingSaleObservationError::ImageCountOverflow)?;
                Ok(ChangeOutcome::Changed)
            }
            Some(existing) if existing == observation => Ok(ChangeOutcome::Unchanged),
            Some(_) => Err(RecordListingSaleObservationError::ConflictingExistingObservation),
        }
    }

    pub fn retract_sale_observation(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        let Some(observation) = self.sale_observation else {
            return Ok(ChangeOutcome::Unchanged);
        };
        if let Some(ProductListingEventPayload::Changed(changed)) = &self.pending_event_payload {
            changed
                .validate_sale_observation_change(Some(observation), None)
                .map_err(|_| ChangeProductListingError::ConflictingPendingObservation)?;
        }
        self.sale_observation = None;
        self.coalesce_pending_change(|changed| {
            changed.change_sale_observation(Some(observation), None);
        })?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn replace_title(
        &mut self,
        title: Option<Localized<Language, Title>>,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        if title
            .as_ref()
            .is_some_and(|v| v.payload.as_ref().is_empty())
        {
            return Err(ChangeProductListingError::EmptyTitle);
        }
        if equivalent_localized_text(self.title.as_ref(), title.as_ref()) {
            return Ok(ChangeOutcome::Unchanged);
        }
        let title = match &self.pending_event_payload {
            Some(ProductListingEventPayload::Changed(changed)) => changed
                .title()
                .filter(|v| equivalent_localized_text(v.previous().as_ref(), title.as_ref()))
                .map_or(title.clone(), |v| v.previous().clone()),
            _ => title,
        };
        let previous = std::mem::replace(&mut self.title, title.clone());
        self.coalesce_pending_change(|changed| changed.change_title(previous, title))?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn replace_description(
        &mut self,
        description: Option<Localized<Language, Description>>,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        if equivalent_localized_text(self.description.as_ref(), description.as_ref()) {
            return Ok(ChangeOutcome::Unchanged);
        }
        let description = match &self.pending_event_payload {
            Some(ProductListingEventPayload::Changed(changed)) => changed
                .description()
                .filter(|v| equivalent_localized_text(v.previous().as_ref(), description.as_ref()))
                .map_or(description.clone(), |v| v.previous().clone()),
            _ => description,
        };
        let previous = std::mem::replace(&mut self.description, description.clone());
        self.coalesce_pending_change(|changed| changed.change_description(previous, description))?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn replace_pricing(
        &mut self,
        pricing: ProductListingPricing,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        if self.pricing == pricing {
            return Ok(ChangeOutcome::Unchanged);
        }
        let previous = self.pricing;
        self.pricing = pricing;
        self.coalesce_pending_change(|changed| {
            if previous.price != pricing.price {
                changed.change_price(previous.price, pricing.price);
            }
            if previous.price_estimate_min != pricing.price_estimate_min {
                changed.change_price_estimate_min(
                    previous.price_estimate_min,
                    pricing.price_estimate_min,
                );
            }
            if previous.price_estimate_max != pricing.price_estimate_max {
                changed.change_price_estimate_max(
                    previous.price_estimate_max,
                    pricing.price_estimate_max,
                );
            }
        })?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn set_price(&mut self, price: Price) -> Result<ChangeOutcome, ChangeProductListingError> {
        let mut pricing = self.pricing;
        pricing.price = Some(ProductListingPrice::Monetary(price));
        self.replace_pricing(pricing)
    }

    pub fn set_price_on_request(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        let mut pricing = self.pricing;
        pricing.price = Some(ProductListingPrice::OnRequest);
        self.replace_pricing(pricing)
    }

    pub fn clear_price(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        let mut pricing = self.pricing;
        pricing.price = None;
        self.replace_pricing(pricing)
    }

    pub fn change_url(&mut self, url: Url) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        if self.url == url {
            return Ok(ChangeOutcome::Unchanged);
        }
        let previous = self.url.clone();
        self.url = url;
        let current = self.url.clone();
        self.coalesce_pending_change(|changed| changed.change_url(previous, current))?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn replace_images(
        &mut self,
        images: IndexSet<ProductListingImage>,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        if self.images.iter().eq(images.iter()) {
            return Ok(ChangeOutcome::Unchanged);
        }
        let previous_images = self.images.clone();
        let previous_count = ProductListingImageCount::try_from(previous_images.len())
            .map_err(|_| ChangeProductListingError::ImageCountOverflow)?;
        let current_count = ProductListingImageCount::try_from(images.len())
            .map_err(|_| ChangeProductListingError::ImageCountOverflow)?;
        let initial_discovery = matches!(
            self.pending_event_payload,
            Some(ProductListingEventPayload::Discovered(_))
        );
        if !initial_discovery && self.pending_image_baseline.is_none() {
            self.pending_image_baseline = Some(previous_images);
        }
        let image_previous_count = self
            .pending_image_baseline
            .as_ref()
            .map(|baseline| ProductListingImageCount::try_from(baseline.len()))
            .transpose()
            .map_err(|_| ChangeProductListingError::ImageCountOverflow)?
            .unwrap_or(previous_count);
        self.images = images;
        let image_changed = self
            .pending_image_baseline
            .as_ref()
            .is_some_and(|baseline| !baseline.iter().eq(self.images.iter()));
        self.coalesce_pending_change(|changed| {
            if image_changed {
                changed.set_image_count_change(image_previous_count, current_count);
            } else {
                changed.clear_image_count();
            }
        })?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn replace_auction(
        &mut self,
        auction: Option<ProductListingAuction>,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        let auction = ProductListingAuction::normalize(auction);
        if self.auction == auction {
            return Ok(ChangeOutcome::Unchanged);
        }
        let previous = self.auction.clone();
        self.auction = auction.clone();
        self.coalesce_pending_change(|changed| changed.change_auction(previous, auction))?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn delivery(&self) -> Option<&crate::delivery::ListingDelivery> {
        self.delivery.as_ref()
    }

    pub fn set_delivery(
        &mut self,
        delivery: crate::delivery::ListingDelivery,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.replace_delivery(Some(delivery))
    }
    pub fn clear_delivery(&mut self) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.replace_delivery(
            self.delivery
                .as_ref()
                .and_then(crate::delivery::ListingDelivery::cleared),
        )
    }
    pub fn replace_delivery(
        &mut self,
        delivery: Option<crate::delivery::ListingDelivery>,
    ) -> Result<ChangeOutcome, ChangeProductListingError> {
        self.ensure_active_mutation()?;
        if delivery
            .as_ref()
            .is_some_and(|v| v.source_id() != self.listing_source_id)
        {
            return Err(ChangeProductListingError::DeliverySourceMismatch);
        }
        let delivery = delivery
            .filter(|v| v != &crate::delivery::ListingDelivery::inherited(self.listing_source_id));
        if self.delivery == delivery {
            return Ok(ChangeOutcome::Unchanged);
        }
        let previous = self.delivery.clone();
        self.delivery = delivery.clone();
        self.coalesce_pending_change(|changed| changed.change_delivery(previous, delivery))?;
        Ok(ChangeOutcome::Changed)
    }

    pub fn take_pending_event_payload(&mut self) -> Option<ProductListingEventPayload> {
        self.pending_image_baseline = None;
        self.pending_event_payload.take()
    }

    pub fn id(&self) -> ProductListingId {
        self.id
    }
    pub fn title_slug_id(&self) -> &ProductListingSlugId {
        &self.title_slug_id
    }
    pub fn listing_source_id(&self) -> ListingSourceId {
        self.listing_source_id
    }
    pub fn source_listing_id(&self) -> &SourceListingId {
        &self.source_listing_id
    }
    pub fn title(&self) -> Option<&Localized<Language, Title>> {
        self.title.as_ref()
    }
    pub fn description(&self) -> Option<&Localized<Language, Description>> {
        self.description.as_ref()
    }
    pub fn pricing(&self) -> ProductListingPricing {
        self.pricing
    }
    pub fn sale_observation(&self) -> Option<ListingSaleObservation> {
        self.sale_observation
    }
    pub fn availability(&self) -> Option<ListingAvailability> {
        self.availability
    }
    pub fn lifecycle(&self) -> ListingLifecycle {
        self.lifecycle
    }
    pub fn takedown(&self) -> Option<ListingTakedown> {
        self.takedown
    }
    pub fn url(&self) -> &Url {
        &self.url
    }
    pub fn images(&self) -> &IndexSet<ProductListingImage> {
        &self.images
    }
    pub fn auction(&self) -> Option<&ProductListingAuction> {
        self.auction.as_ref()
    }

    fn ensure_active_availability(&self) -> Result<(), ChangeListingAvailabilityError> {
        if self.lifecycle == ListingLifecycle::Withdrawn {
            Err(ChangeListingAvailabilityError::ListingWithdrawn)
        } else {
            Ok(())
        }
    }

    fn ensure_active_mutation(&self) -> Result<(), ChangeProductListingError> {
        if self.lifecycle == ListingLifecycle::Withdrawn {
            Err(ChangeProductListingError::ListingWithdrawn)
        } else {
            Ok(())
        }
    }

    fn change_availability(
        &mut self,
        current: Option<ListingAvailability>,
    ) -> Result<(), ProductListingImageCountConversionError> {
        let previous = self.availability;
        if previous == current {
            return Ok(());
        }
        self.availability = current;
        self.coalesce_pending_change(|changed| changed.change_availability(previous, current))
    }

    fn discovered_event(
        &self,
    ) -> Result<ProductListingDiscovered, ProductListingImageCountConversionError> {
        Ok(ProductListingDiscovered::new(
            self.listing_source_id,
            self.source_listing_id.clone(),
            self.title.clone(),
            self.description.clone(),
            self.pricing,
            self.availability,
            self.url.clone(),
            ProductListingImageCount::try_from(self.images.len())?,
            self.auction.clone(),
            self.delivery.clone(),
        ))
    }

    fn coalesce_pending_change(
        &mut self,
        change: impl FnOnce(&mut ProductListingChanged),
    ) -> Result<(), ProductListingImageCountConversionError> {
        if matches!(
            self.pending_event_payload,
            Some(ProductListingEventPayload::Discovered(_))
        ) {
            self.pending_event_payload = Some(ProductListingEventPayload::Discovered(
                self.discovered_event()?,
            ));
            return Ok(());
        }

        let mut changed = match self.pending_event_payload.take() {
            Some(ProductListingEventPayload::Changed(changed)) => changed,
            None => ProductListingChanged::empty(),
            Some(ProductListingEventPayload::Discovered(_)) => return Ok(()),
        };
        change(&mut changed);
        self.pending_event_payload =
            (!changed.is_empty()).then_some(ProductListingEventPayload::Changed(changed));
        Ok(())
    }
}

pub(crate) fn equivalent_localized_text<T: AsRef<str>>(
    previous: Option<&Localized<Language, T>>,
    current: Option<&Localized<Language, T>>,
) -> bool {
    match (previous, current) {
        (None, None) => true,
        (Some(previous), Some(current)) => {
            previous.localization == current.localization
                && previous
                    .payload
                    .as_ref()
                    .split_whitespace()
                    .eq(current.payload.as_ref().split_whitespace())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_listing_event::{ProductListingEventType, ValueChange};

    fn input() -> NewProductListing {
        NewProductListing {
            id: ProductListingId::new(),
            title_slug_id: ProductListingSlugId::raw("listing-a1b2c3")
                .unwrap_or_else(|error| panic!("valid test title slug: {error}")),
            listing_source_id: ListingSourceId::new(),
            source_listing_id: SourceListingId::try_from("source-listing-id")
                .unwrap_or_else(|error| panic!("valid source listing ID: {error}")),
            title: None,
            description: None,
            pricing: ProductListingPricing::default(),
            availability: None,
            url: Url::parse("https://shop.example/listing")
                .unwrap_or_else(|error| panic!("URL: {error}")),
            images: IndexSet::new(),
            auction: None,
        }
    }

    fn rehydrated() -> ProductListing {
        let source = input();
        ProductListing::rehydrate(RehydratedProductListingState {
            delivery: None,
            id: source.id,
            title_slug_id: source.title_slug_id,
            listing_source_id: source.listing_source_id,
            source_listing_id: source.source_listing_id,
            title: source.title,
            description: source.description,
            pricing: source.pricing,
            sale_observation: None,
            availability: source.availability,
            lifecycle: ListingLifecycle::Active,
            takedown: None,
            url: source.url,
            images: source.images,
            auction: source.auction,
        })
        .unwrap_or_else(|error| panic!("rehydrate: {error}"))
    }

    fn eur_price(amount: u64) -> Price {
        Price::new(money::MonetaryAmount::from(amount), money::Currency::Eur)
    }

    fn observation() -> ListingSaleObservation {
        ListingSaleObservation::new(OffsetDateTime::UNIX_EPOCH, FxRateId::new())
    }

    #[test]
    fn should_normalize_an_empty_auction_context_to_no_auction_facts() {
        let mut source = input();
        source.auction = ProductListingAuction::new(None, None, None, None, None, None)
            .unwrap_or_else(|error| panic!("auction: {error}"));

        let listing =
            ProductListing::create(source).unwrap_or_else(|error| panic!("create: {error}"));

        assert!(listing.auction().is_none());
    }

    #[test]
    fn should_emit_discovered_with_semantic_facts_and_image_count() {
        let mut source = input();
        source.pricing.price = Some(ProductListingPrice::from(eur_price(100)));
        source.availability = Some(ListingAvailability::InStock);
        source.images.insert(ProductListingImage::new(
            Url::parse("https://shop.example/a.jpg").unwrap_or_else(|error| panic!("URL: {error}")),
        ));
        let source_listing_id = source.source_listing_id.clone();

        let mut listing =
            ProductListing::create(source).unwrap_or_else(|error| panic!("create: {error}"));

        let Some(ProductListingEventPayload::Discovered(discovered)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected discovered payload");
        };
        assert_eq!(
            ProductListingEventType::Discovered,
            ProductListingEventPayload::Discovered(discovered.clone()).event_type()
        );
        assert_eq!(&source_listing_id, discovered.source_listing_id());
        assert_eq!(
            Some(ProductListingPrice::from(eur_price(100))),
            discovered.pricing().price
        );
        assert_eq!(
            Some(ListingAvailability::InStock),
            discovered.availability()
        );
        assert_eq!(1, discovered.image_count().value());
    }

    #[test]
    fn should_treat_a_title_without_text_as_absent() {
        let mut source = input();
        source.title = Some(Localized::new(Language::En, Title::from("🌿✨")));

        let mut listing =
            ProductListing::create(source).unwrap_or_else(|error| panic!("create: {error}"));

        assert!(listing.title().is_none());
        let Some(ProductListingEventPayload::Discovered(discovered)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected discovered payload");
        };
        assert!(discovered.title().is_none());
    }

    #[test]
    fn should_update_discovered_to_final_creation_side_state_without_second_event() {
        let mut listing =
            ProductListing::create(input()).unwrap_or_else(|error| panic!("create: {error}"));
        let replacement_url =
            Url::parse("https://shop.example/final").unwrap_or_else(|error| panic!("URL: {error}"));

        listing
            .set_price(eur_price(150))
            .unwrap_or_else(|error| panic!("set price: {error}"));
        listing
            .set_availability(ListingAvailability::InStock)
            .unwrap_or_else(|error| panic!("set availability: {error}"));
        listing
            .change_url(replacement_url.clone())
            .unwrap_or_else(|error| panic!("change URL: {error}"));

        let Some(ProductListingEventPayload::Discovered(discovered)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected one discovered payload");
        };
        assert_eq!(
            Some(ProductListingPrice::from(eur_price(150))),
            discovered.pricing().price
        );
        assert_eq!(
            Some(ListingAvailability::InStock),
            discovered.availability()
        );
        assert_eq!(&replacement_url, discovered.url());

        assert_eq!(None, listing.take_pending_event_payload());
    }

    #[test]
    fn should_distinguish_on_request_price_transitions() {
        let mut listing = rehydrated();

        assert_eq!(Ok(ChangeOutcome::Changed), listing.set_price_on_request());
        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(Some(&None), changed.price().map(ValueChange::previous));
        assert_eq!(
            Some(&Some(ProductListingPrice::OnRequest)),
            changed.price().map(ValueChange::current)
        );

        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.set_price(eur_price(100))
        );
        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(
            Some(&Some(ProductListingPrice::OnRequest)),
            changed.price().map(ValueChange::previous)
        );
        assert_eq!(
            Some(&Some(ProductListingPrice::from(eur_price(100)))),
            changed.price().map(ValueChange::current)
        );

        assert_eq!(Ok(ChangeOutcome::Changed), listing.set_price_on_request());
        assert_eq!(Ok(ChangeOutcome::Unchanged), listing.set_price_on_request());
        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(
            Some(&Some(ProductListingPrice::from(eur_price(100)))),
            changed.price().map(ValueChange::previous)
        );
        assert_eq!(
            Some(&Some(ProductListingPrice::OnRequest)),
            changed.price().map(ValueChange::current)
        );

        assert_eq!(Ok(ChangeOutcome::Changed), listing.clear_price());
        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(
            Some(&Some(ProductListingPrice::OnRequest)),
            changed.price().map(ValueChange::previous)
        );
        assert_eq!(Some(&None), changed.price().map(ValueChange::current));
    }

    #[test]
    fn should_coalesce_split_price_changes_and_remove_net_zero_dimensions() {
        let mut listing = rehydrated();
        listing
            .replace_pricing(ProductListingPricing {
                price: Some(ProductListingPrice::from(eur_price(100))),
                price_estimate_min: Some(eur_price(80)),
                price_estimate_max: Some(eur_price(120)),
            })
            .unwrap_or_else(|error| panic!("replace pricing: {error}"));
        listing
            .replace_pricing(ProductListingPricing {
                price: Some(ProductListingPrice::from(eur_price(150))),
                price_estimate_min: None,
                price_estimate_max: Some(eur_price(120)),
            })
            .unwrap_or_else(|error| panic!("replace pricing: {error}"));

        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(Some(&None), changed.price().map(ValueChange::previous));
        assert_eq!(
            Some(&Some(ProductListingPrice::from(eur_price(150)))),
            changed.price().map(ValueChange::current)
        );
        assert_eq!(None, changed.price_estimate_min());
        assert_eq!(
            Some(&None),
            changed.price_estimate_max().map(ValueChange::previous)
        );
        assert_eq!(
            Some(&Some(eur_price(120))),
            changed.price_estimate_max().map(ValueChange::current)
        );
    }

    #[test]
    fn should_coalesce_availability_url_and_auction_with_first_previous_and_final_current() {
        let mut listing = rehydrated();
        let first_url = listing.url().clone();
        let final_url =
            Url::parse("https://shop.example/final").unwrap_or_else(|error| panic!("URL: {error}"));
        let first_auction = None;
        let final_auction = ProductListingAuction::new(
            None,
            Some(LotNumber::try_from("42").unwrap_or_else(|error| panic!("lot number: {error}"))),
            Some(
                CataloguePosition::new(7)
                    .unwrap_or_else(|error| panic!("catalogue position: {error}")),
            ),
            Some(OffsetDateTime::UNIX_EPOCH),
            Some(OffsetDateTime::UNIX_EPOCH + time::Duration::hours(1)),
            None,
        )
        .unwrap_or_else(|error| panic!("auction: {error}"));

        listing
            .set_availability(ListingAvailability::Available)
            .unwrap_or_else(|error| panic!("set availability: {error}"));
        listing
            .change_url(final_url.clone())
            .unwrap_or_else(|error| panic!("change URL: {error}"));
        listing
            .replace_auction(final_auction.clone())
            .unwrap_or_else(|error| panic!("replace auction: {error}"));

        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(
            Some(&None),
            changed.availability().map(ValueChange::previous)
        );
        assert_eq!(
            Some(&Some(ListingAvailability::Available)),
            changed.availability().map(ValueChange::current)
        );
        assert_eq!(Some(&first_url), changed.url().map(ValueChange::previous));
        assert_eq!(Some(&final_url), changed.url().map(ValueChange::current));
        assert_eq!(
            Some(&first_auction),
            changed.auction().map(ValueChange::previous)
        );
        assert_eq!(
            Some(&final_auction),
            changed.auction().map(ValueChange::current)
        );
    }

    #[test]
    fn should_keep_image_change_when_replacement_preserves_count() {
        let mut source = input();
        source.images.insert(ProductListingImage::new(
            Url::parse("https://shop.example/old.jpg")
                .unwrap_or_else(|error| panic!("URL: {error}")),
        ));
        let mut listing = ProductListing::rehydrate(RehydratedProductListingState {
            delivery: None,
            id: source.id,
            title_slug_id: source.title_slug_id,
            listing_source_id: source.listing_source_id,
            source_listing_id: source.source_listing_id,
            title: source.title,
            description: source.description,
            pricing: source.pricing,
            sale_observation: None,
            availability: source.availability,
            lifecycle: ListingLifecycle::Active,
            takedown: None,
            url: source.url,
            images: source.images,
            auction: source.auction,
        })
        .unwrap_or_else(|error| panic!("rehydrate: {error}"));
        let mut replacement = IndexSet::new();
        replacement.insert(ProductListingImage::new(
            Url::parse("https://shop.example/new.jpg")
                .unwrap_or_else(|error| panic!("URL: {error}")),
        ));

        listing
            .replace_images(replacement)
            .unwrap_or_else(|error| panic!("replace images: {error}"));
        let mut second_replacement = IndexSet::new();
        second_replacement.insert(ProductListingImage::new(
            Url::parse("https://shop.example/final.jpg")
                .unwrap_or_else(|error| panic!("URL: {error}")),
        ));
        listing
            .replace_images(second_replacement)
            .unwrap_or_else(|error| panic!("replace images: {error}"));

        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert_eq!(None, changed.availability());
        assert_eq!(
            Some(1),
            changed
                .image_count()
                .map(|change| change.previous_count().value())
        );
        assert_eq!(
            Some(1),
            changed
                .image_count()
                .map(|change| change.current_count().value())
        );
    }

    #[test]
    fn should_emit_image_change_for_reordering_and_cancel_return_to_original_order() {
        let mut listing = rehydrated();
        let original = [
            "https://shop.example/first.jpg",
            "https://shop.example/second.jpg",
        ]
        .into_iter()
        .map(|value| ProductListingImage::new(Url::parse(value).unwrap()))
        .collect::<IndexSet<_>>();
        listing.replace_images(original.clone()).unwrap();
        listing.take_pending_event_payload();
        let reordered = original.iter().rev().cloned().collect::<IndexSet<_>>();

        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.replace_images(reordered.clone())
        );
        assert!(listing.images().iter().eq(reordered.iter()));
        assert_eq!(
            Ok(ChangeOutcome::Unchanged),
            listing.replace_images(reordered.clone())
        );
        let Some(ProductListingEventPayload::Changed(changes)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected image change");
        };
        let change = changes.image_count().unwrap();
        assert_eq!(2, change.previous_count().value());
        assert_eq!(2, change.current_count().value());

        // Within one revision, returning to the starting order is a net no-op.
        listing.replace_images(original).unwrap();
        listing.replace_images(reordered).unwrap();
        assert!(listing.take_pending_event_payload().is_none());
    }

    #[test]
    fn should_coalesce_lifecycle_changes_and_preserve_withdrawn_previous_availability() {
        let mut listing = rehydrated();
        listing
            .set_availability(ListingAvailability::SoldOut)
            .unwrap_or_else(|error| panic!("set availability: {error}"));
        assert_eq!(Ok(ChangeOutcome::Changed), listing.withdraw());

        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected changed payload");
        };
        assert!(matches!(
            changed.lifecycle(),
            Some(ProductListingLifecycleChange::Withdrawn {
                previous_availability: Some(ListingAvailability::SoldOut)
            })
        ));
        assert_eq!(None, changed.availability());

        let mut listing = rehydrated();
        assert_eq!(Ok(ChangeOutcome::Changed), listing.withdraw());
        assert_eq!(Ok(ChangeOutcome::Changed), listing.restore());
        assert_eq!(None, listing.take_pending_event_payload());

        let withdrawn = input();
        let mut restored = ProductListing::rehydrate(RehydratedProductListingState {
            delivery: None,
            id: withdrawn.id,
            title_slug_id: withdrawn.title_slug_id,
            listing_source_id: withdrawn.listing_source_id,
            source_listing_id: withdrawn.source_listing_id,
            title: withdrawn.title,
            description: withdrawn.description,
            pricing: withdrawn.pricing,
            sale_observation: None,
            availability: None,
            lifecycle: ListingLifecycle::Withdrawn,
            takedown: None,
            url: withdrawn.url,
            images: withdrawn.images,
            auction: withdrawn.auction,
        })
        .unwrap_or_else(|error| panic!("rehydrate: {error}"));
        assert_eq!(Ok(ChangeOutcome::Changed), restored.restore());
        let Some(ProductListingEventPayload::Changed(changed)) =
            restored.take_pending_event_payload()
        else {
            panic!("expected restored payload");
        };
        assert!(matches!(
            changed.lifecycle(),
            Some(ProductListingLifecycleChange::Restored)
        ));
    }

    #[test]
    fn should_coalesce_sale_observations_and_retractions() {
        let mut listing = rehydrated();
        let observation = observation();
        listing
            .record_sale_observation(observation)
            .unwrap_or_else(|error| panic!("record sale: {error}"));
        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected observed payload");
        };
        assert_eq!(
            Some(&None),
            changed.sale_observation().map(ValueChange::previous)
        );

        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.retract_sale_observation()
        );
        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected retracted payload");
        };
        assert_eq!(
            Some(&Some(observation)),
            changed.sale_observation().map(ValueChange::previous)
        );
        assert_eq!(
            Some(&None),
            changed.sale_observation().map(ValueChange::current)
        );

        let mut listing = rehydrated();
        listing
            .record_sale_observation(observation)
            .unwrap_or_else(|error| panic!("record sale: {error}"));
        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.retract_sale_observation()
        );
        assert_eq!(None, listing.take_pending_event_payload());

        let source = input();
        let mut listing = ProductListing::rehydrate(RehydratedProductListingState {
            delivery: None,
            id: source.id,
            title_slug_id: source.title_slug_id,
            listing_source_id: source.listing_source_id,
            source_listing_id: source.source_listing_id,
            title: source.title,
            description: source.description,
            pricing: source.pricing,
            sale_observation: Some(observation),
            availability: source.availability,
            lifecycle: ListingLifecycle::Active,
            takedown: None,
            url: source.url,
            images: source.images,
            auction: source.auction,
        })
        .unwrap_or_else(|error| panic!("rehydrate: {error}"));
        listing
            .retract_sale_observation()
            .unwrap_or_else(|error| panic!("retract sale observation: {error}"));
        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.record_sale_observation(observation)
        );
        assert_eq!(None, listing.take_pending_event_payload());

        listing
            .retract_sale_observation()
            .unwrap_or_else(|error| panic!("retract sale observation: {error}"));
        let before_invalid_correction = listing.clone();
        let different_observation = ListingSaleObservation::new(
            OffsetDateTime::UNIX_EPOCH + time::Duration::hours(1),
            FxRateId::new(),
        );
        assert_eq!(
            Err(RecordListingSaleObservationError::ConflictingPendingObservation),
            listing.record_sale_observation(different_observation)
        );
        assert_eq!(before_invalid_correction, listing);
    }

    #[test]
    fn should_reject_lifecycle_change_during_initial_discovery() {
        let mut listing = ProductListing::create(input())
            .unwrap_or_else(|error| panic!("create listing: {error}"));

        assert_eq!(
            Err(ChangeProductListingError::InitialDiscoveryLifecycleChange),
            listing.withdraw()
        );
        assert_eq!(ListingLifecycle::Active, listing.lifecycle());
        assert!(matches!(
            listing.take_pending_event_payload(),
            Some(ProductListingEventPayload::Discovered(_))
        ));
    }

    #[test]
    fn should_reject_sale_observation_during_initial_discovery() {
        let mut listing = ProductListing::create(input())
            .unwrap_or_else(|error| panic!("create listing: {error}"));

        assert_eq!(
            Err(RecordListingSaleObservationError::InitialDiscoverySaleObservation),
            listing.record_sale_observation(observation())
        );
        assert_eq!(None, listing.sale_observation());
        assert!(matches!(
            listing.take_pending_event_payload(),
            Some(ProductListingEventPayload::Discovered(_))
        ));
    }

    #[test]
    fn should_emit_standalone_lot_close_previous_and_current_values_only_for_a_real_change() {
        let mut listing = rehydrated();
        let scheduled_closes = OffsetDateTime::UNIX_EPOCH + time::Duration::hours(2);
        let lot_facts =
            ProductListingAuction::new(None, None, None, None, Some(scheduled_closes), None)
                .unwrap_or_else(|error| panic!("auction facts: {error}"));

        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.replace_auction(lot_facts.clone())
        );

        let Some(ProductListingEventPayload::Changed(changed)) =
            listing.take_pending_event_payload()
        else {
            panic!("expected lot close change event");
        };
        let change = changed
            .auction()
            .unwrap_or_else(|| panic!("expected auction fact values"));
        assert_eq!(&None, change.previous());
        assert_eq!(&lot_facts, change.current());
        assert_eq!(
            None,
            change
                .current()
                .as_ref()
                .and_then(ProductListingAuction::auction_id)
        );
        assert_eq!(
            Some(scheduled_closes),
            change
                .current()
                .as_ref()
                .and_then(ProductListingAuction::scheduled_closes)
        );

        assert_eq!(
            Ok(ChangeOutcome::Unchanged),
            listing.replace_auction(change.current().clone())
        );
        assert_eq!(None, listing.take_pending_event_payload());
    }

    #[test]
    fn should_coalesce_listing_auction_facts_replacement_and_clear() {
        let mut listing = rehydrated();
        let auction = ProductListingAuction::new(
            None,
            Some(LotNumber::try_from("42").unwrap_or_else(|error| panic!("lot number: {error}"))),
            None,
            None,
            None,
            None,
        )
        .unwrap_or_else(|error| panic!("auction facts: {error}"));

        assert_eq!(
            Ok(ChangeOutcome::Changed),
            listing.replace_auction(auction.clone())
        );
        assert_eq!(Ok(ChangeOutcome::Changed), listing.replace_auction(None));
        assert_eq!(None, listing.take_pending_event_payload());
        assert_eq!(None, listing.auction());
    }

    #[test]
    fn should_reject_mutation_of_withdrawn_listing_without_pending_event() {
        let mut listing = rehydrated();
        listing
            .withdraw()
            .unwrap_or_else(|error| panic!("withdraw: {error}"));
        listing.take_pending_event_payload();

        assert_eq!(
            Err(ChangeListingAvailabilityError::ListingWithdrawn),
            listing.set_availability(ListingAvailability::InStock)
        );
        assert_eq!(
            Err(ChangeProductListingError::ListingWithdrawn),
            listing.replace_pricing(ProductListingPricing::default())
        );
        assert_eq!(None, listing.take_pending_event_payload());
    }
    #[test]
    fn delivery_changes_coalesce_without_editing_unrelated_facts_or_restoring_listings() {
        use crate::delivery::{DeliveryIntegration, ListingDelivery};
        use shipping_core::{
            inputs::ListingRateInputs,
            selection::{ComponentOverride, DeliveryOverrides, ProfileSelection},
            terms::ShippingPolicy,
        };
        let mut listing = rehydrated();
        let before = listing.clone();
        assert_eq!(
            ChangeOutcome::Unchanged,
            listing
                .replace_delivery(Some(ListingDelivery::inherited(
                    listing.listing_source_id()
                )))
                .unwrap()
        );
        assert!(listing.take_pending_event_payload().is_none());
        let delivery = ListingDelivery::new(
            listing.listing_source_id(),
            DeliveryIntegration::Source,
            Some(ProfileSelection::InheritSourceDefault),
            ListingRateInputs::default(),
            DeliveryOverrides {
                shipping: ComponentOverride::Replace(ShippingPolicy::Prohibited),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            ChangeOutcome::Changed,
            listing.replace_delivery(Some(delivery.clone())).unwrap()
        );
        assert_eq!(before.pricing(), listing.pricing());
        assert_eq!(before.auction(), listing.auction());
        assert_eq!(before.images(), listing.images());
        assert_eq!(before.title(), listing.title());
        assert_eq!(before.url(), listing.url());
        assert_eq!(before.availability(), listing.availability());
        let event = listing.take_pending_event_payload().unwrap();
        let ProductListingEventPayload::Changed(change) = event else {
            panic!("changed")
        };
        assert!(change.delivery().is_some());
        assert!(
            change.price().is_none() && change.auction().is_none() && change.lifecycle().is_none()
        );
        assert_eq!(
            ChangeOutcome::Unchanged,
            listing.replace_delivery(Some(delivery.clone())).unwrap()
        );
        assert!(listing.take_pending_event_payload().is_none());
        listing.replace_delivery(None).unwrap();
        listing.replace_delivery(Some(delivery.clone())).unwrap();
        assert!(listing.take_pending_event_payload().is_none());
        listing.withdraw().unwrap();
        listing.take_pending_event_payload();
        assert_eq!(
            Err(ChangeProductListingError::ListingWithdrawn),
            listing.replace_delivery(None)
        );
        assert_eq!(ListingLifecycle::Withdrawn, listing.lifecycle());
        assert!(listing.take_pending_event_payload().is_none());
        let foreign = ListingDelivery::inherited(listing_source_core::ListingSourceId::new());
        let mut active = before;
        assert_eq!(
            Err(ChangeProductListingError::DeliverySourceMismatch),
            active.replace_delivery(Some(foreign))
        );
        assert!(active.delivery().is_none());
    }
    #[test]
    fn should_record_full_original_text_for_set_replace_language_change_and_clear() {
        let mut listing = rehydrated();
        let slug = listing.title_slug_id().clone();
        let id = listing.id();
        let titles = [
            Some(Localized::new(Language::En, Title::from("Old vase"))),
            Some(Localized::new(Language::En, Title::from("Blue vase"))),
            Some(Localized::new(Language::De, Title::from("Blue vase"))),
            None,
        ];
        let descriptions = [
            Some(Localized::new(
                Language::Fr,
                Description::from("Premier paragraphe\n\nDeuxième paragraphe"),
            )),
            Some(Localized::new(
                Language::Fr,
                Description::from("Nouvelle description"),
            )),
            Some(Localized::new(
                Language::En,
                Description::from("Nouvelle description"),
            )),
            None,
        ];
        let mut previous_title = None;
        let mut previous_description = None;
        for (title, description) in titles.into_iter().zip(descriptions) {
            assert!(listing.replace_title(title.clone()).unwrap().changed());
            assert!(
                listing
                    .replace_description(description.clone())
                    .unwrap()
                    .changed()
            );
            let Some(ProductListingEventPayload::Changed(changes)) =
                listing.take_pending_event_payload()
            else {
                panic!("one changed event")
            };
            assert_eq!(
                changes.title().unwrap(),
                &ValueChange::new(previous_title, title.clone())
            );
            assert_eq!(
                changes.description().unwrap(),
                &ValueChange::new(previous_description, description.clone())
            );
            assert_eq!(listing.title(), title.as_ref());
            assert_eq!(listing.description(), description.as_ref());
            previous_title = title;
            previous_description = description;
        }
        assert_eq!(listing.id(), id);
        assert_eq!(listing.title_slug_id(), &slug);
    }

    #[test]
    fn should_preserve_stored_formatting_for_whitespace_noops_even_with_price_edits() {
        let mut listing = rehydrated();
        let title = Localized::new(Language::En, Title::from("Old vase"));
        let description = Localized::new(
            Language::En,
            Description::from("Old  vase\n\nTwo paragraphs"),
        );
        listing.replace_title(Some(title.clone())).unwrap();
        listing
            .replace_description(Some(description.clone()))
            .unwrap();
        listing.take_pending_event_payload();
        assert!(
            !listing
                .replace_title(Some(Localized::new(
                    Language::En,
                    Title::from("  Old  vase  ")
                )))
                .unwrap()
                .changed()
        );
        assert!(
            !listing
                .replace_description(Some(Localized::new(
                    Language::En,
                    Description::from("Old vase \t Two   paragraphs")
                )))
                .unwrap()
                .changed()
        );
        assert!(listing.take_pending_event_payload().is_none());
        listing.set_price_on_request().unwrap();
        listing
            .replace_description(Some(Localized::new(
                Language::En,
                Description::from("Old vase Two paragraphs"),
            )))
            .unwrap();
        let Some(ProductListingEventPayload::Changed(changes)) =
            listing.take_pending_event_payload()
        else {
            panic!("price event")
        };
        assert!(changes.price().is_some());
        assert!(!changes.has_text_change());
        assert_eq!(listing.description(), Some(&description));
        assert_eq!(listing.title(), Some(&title));
    }

    #[test]
    fn should_coalesce_text_to_first_previous_and_final_current_and_remove_net_zero() {
        let mut listing = rehydrated();
        let original = Localized::new(
            Language::En,
            Description::from("Old  vase\n\nOriginal paragraph"),
        );
        listing.replace_description(Some(original.clone())).unwrap();
        listing.take_pending_event_payload();
        listing
            .replace_description(Some(Localized::new(
                Language::En,
                Description::from("Intermediate"),
            )))
            .unwrap();
        let final_description = Localized::new(
            Language::Fr,
            Description::from("Final text\n\nNew paragraph"),
        );
        listing
            .replace_description(Some(final_description.clone()))
            .unwrap();
        let Some(ProductListingEventPayload::Changed(changes)) =
            listing.take_pending_event_payload()
        else {
            panic!("text event")
        };
        assert_eq!(
            changes.description().unwrap(),
            &ValueChange::new(Some(original), Some(final_description.clone()))
        );
        listing.replace_description(None).unwrap();
        listing
            .replace_description(Some(Localized::new(
                Language::Fr,
                Description::from("Final text New paragraph"),
            )))
            .unwrap();
        assert_eq!(listing.description(), Some(&final_description));
        assert!(listing.take_pending_event_payload().is_none());
        listing
            .replace_title(Some(Localized::new(Language::En, Title::from("Oldvase"))))
            .unwrap();
        listing.replace_title(None).unwrap();
        assert!(listing.take_pending_event_payload().is_none());
    }

    #[test]
    fn should_preserve_word_boundaries_and_reject_invalid_or_withdrawn_text_writes() {
        let mut listing = rehydrated();
        listing
            .replace_title(Some(Localized::new(Language::En, Title::from("Old vase"))))
            .unwrap();
        listing.take_pending_event_payload();
        assert!(
            listing
                .replace_title(Some(Localized::new(Language::En, Title::from("Oldvase"))))
                .unwrap()
                .changed()
        );
        assert_eq!(
            listing.replace_title(Some(Localized::new(Language::En, Title::from("🌿✨")))),
            Err(ChangeProductListingError::EmptyTitle)
        );
        assert_eq!(listing.title().unwrap().payload.as_ref(), "Oldvase");
        listing.take_pending_event_payload();
        listing.withdraw().unwrap();
        listing.take_pending_event_payload();
        assert_eq!(
            listing.replace_title(None),
            Err(ChangeProductListingError::ListingWithdrawn)
        );
        assert_eq!(
            listing.replace_description(None),
            Err(ChangeProductListingError::ListingWithdrawn)
        );
        assert!(listing.take_pending_event_payload().is_none());
    }

    fn takedown() -> ListingTakedown {
        ListingTakedown {
            reason: crate::listing_takedown::ListingTakedownReason::Admin,
            taken_down_at: OffsetDateTime::UNIX_EPOCH,
            taken_down_by: user_core::user_id::UserId::new(),
        }
    }

    fn lifecycle_change(listing: &mut ProductListing) -> Option<ProductListingLifecycleChange> {
        match listing.take_pending_event_payload() {
            Some(ProductListingEventPayload::Changed(changed)) => changed.lifecycle().cloned(),
            Some(ProductListingEventPayload::Discovered(_)) => panic!("unexpected discovery"),
            None => None,
        }
    }

    #[test]
    fn should_withdraw_and_mark_an_active_listing_when_it_is_taken_down() {
        let mut listing = rehydrated();
        listing
            .set_availability(ListingAvailability::InStock)
            .unwrap_or_else(|error| panic!("set availability: {error}"));
        listing.take_pending_event_payload();
        let takedown = takedown();

        assert_eq!(Ok(ChangeOutcome::Changed), listing.take_down(takedown));

        assert_eq!(ListingLifecycle::Withdrawn, listing.lifecycle());
        assert_eq!(None, listing.availability());
        assert_eq!(Some(takedown), listing.takedown());
        assert_eq!(
            Some(ProductListingLifecycleChange::Withdrawn {
                previous_availability: Some(ListingAvailability::InStock)
            }),
            lifecycle_change(&mut listing)
        );
    }

    #[test]
    fn should_mark_a_withdrawn_listing_without_a_change_event_and_keep_the_first_takedown() {
        let mut listing = rehydrated();
        listing
            .withdraw()
            .unwrap_or_else(|error| panic!("withdraw: {error}"));
        listing.take_pending_event_payload();
        let first = takedown();

        assert_eq!(Ok(ChangeOutcome::Changed), listing.take_down(first));
        assert_eq!(None, listing.take_pending_event_payload());
        assert_eq!(Ok(ChangeOutcome::Unchanged), listing.take_down(takedown()));
        assert_eq!(Some(first), listing.takedown());
    }

    #[test]
    fn should_restore_a_taken_down_listing_only_when_the_takedown_is_lifted() {
        let mut listing = rehydrated();
        listing
            .take_down(takedown())
            .unwrap_or_else(|error| panic!("take down: {error}"));
        listing.take_pending_event_payload();

        assert_eq!(
            Err(ChangeProductListingError::ListingTakenDown),
            listing.restore()
        );
        assert_eq!(ListingLifecycle::Withdrawn, listing.lifecycle());
        assert_eq!(None, listing.take_pending_event_payload());

        assert_eq!(Ok(ChangeOutcome::Changed), listing.lift_takedown());
        assert_eq!(ListingLifecycle::Active, listing.lifecycle());
        assert_eq!(None, listing.takedown());
        assert_eq!(
            Some(ProductListingLifecycleChange::Restored),
            lifecycle_change(&mut listing)
        );
        assert_eq!(Ok(ChangeOutcome::Unchanged), listing.lift_takedown());
    }

    #[test]
    fn should_reject_persisted_state_when_a_taken_down_listing_is_active() {
        let source = input();
        let state = |lifecycle| RehydratedProductListingState {
            delivery: None,
            id: source.id,
            title_slug_id: source.title_slug_id.clone(),
            listing_source_id: source.listing_source_id,
            source_listing_id: source.source_listing_id.clone(),
            title: None,
            description: None,
            pricing: ProductListingPricing::default(),
            sale_observation: None,
            availability: None,
            lifecycle,
            takedown: Some(takedown()),
            url: source.url.clone(),
            images: IndexSet::new(),
            auction: None,
        };

        assert_eq!(
            Err(RehydrateProductListingError::TakenDownListingNotWithdrawn),
            ProductListing::rehydrate(state(ListingLifecycle::Active))
        );
        assert!(ProductListing::rehydrate(state(ListingLifecycle::Withdrawn)).is_ok());
    }
}
