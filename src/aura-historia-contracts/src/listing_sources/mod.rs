//! Public source search and detail contracts. Management fields have a separate owner.
pub mod coverage;
pub mod coverage_estimates;
pub mod cursor;
pub mod location_default;

use geo::{
    InvalidCountryCode, InvalidSubdivisionCode, SubdivisionCode, country_from_code,
    reference::ReferenceRelease,
};
use listing_source_core::{ListingSourceId, ListingSourceSlugId, ListingSourceType};
use listing_source_service::use_cases::queries::{
    get_public_listing_source_by_slug::GetPublicListingSourceBySlugRequest,
    public_listing_source::{
        PublicListingSourceLocation, PublicListingSourceProfile, PublicListingSourceSummary,
    },
    search_public_listing_sources::{
        DEFAULT_PUBLIC_LISTING_SOURCE_SEARCH_PAGE_SIZE, PublicListingSourceIngestion,
        PublicListingSourceSearchFilter, PublicListingSourceSearchFilterError,
        PublicListingSourceSearchQuery, PublicListingSourceSearchQueryError,
        SearchPublicListingSourcesRequest, SearchPublicListingSourcesRequestError,
        SearchPublicListingSourcesResult,
    },
};
use party_core::party_name::PartyName;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchPublicListingSourcesData {
    /// Optional source-name text; omission or whitespace browses, insufficient text returns no matches.
    #[serde(default)]
    pub query: Option<String>,
    /// Only providers of these types; omitted or empty includes every type.
    #[serde(default, rename = "type")]
    pub types: Vec<ListingSourceTypeData>,
    /// Only providers located in this country, an uppercase ISO 3166-1 alpha-2 code such as `DE`. A provider is located by its location default; providers without one never match.
    #[serde(default)]
    #[schemars(regex(pattern = r"^[A-Z]{2}$"))]
    pub country: Option<String>,
    /// Only providers located in this subdivision, an ISO 3166-2 code such as `DE-BY`. It must belong to `country` when both are given.
    #[serde(default)]
    pub subdivision: Option<String>,
    /// `true` for only the providers Aura Historia monitors, those with an ingestion method configured, whether or not they have listings right now; `false` for only those without one. Omitted includes both.
    #[serde(default)]
    pub ingested: Option<bool>,
    /// Number of providers per page, from 1 to 50 (default 21); continuations are bound to the query, filters and page size.
    #[serde(default = "default_size")]
    pub size: u8,
    /// Continuation from the previous page: pass back exactly as returned, with the same `query`, filters and `size`.
    #[serde(default)]
    pub search_after: Option<String>,
}

fn default_size() -> u8 {
    DEFAULT_PUBLIC_LISTING_SOURCE_SEARCH_PAGE_SIZE
}

/// The primary sales model of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ListingSourceTypeData {
    /// Sells its operator's own or consigned inventory at fixed prices.
    Dealer,
    /// Sells its operator's own or consigned inventory by auction.
    AuctionHouse,
    /// Hosts other sellers who sell at fixed prices.
    Marketplace,
    /// Hosts other sellers who sell by auction.
    AuctionPlatform,
}

impl From<ListingSourceType> for ListingSourceTypeData {
    fn from(value: ListingSourceType) -> Self {
        match value {
            ListingSourceType::Dealer => Self::Dealer,
            ListingSourceType::AuctionHouse => Self::AuctionHouse,
            ListingSourceType::Marketplace => Self::Marketplace,
            ListingSourceType::AuctionPlatform => Self::AuctionPlatform,
        }
    }
}

impl From<ListingSourceTypeData> for ListingSourceType {
    fn from(value: ListingSourceTypeData) -> Self {
        match value {
            ListingSourceTypeData::Dealer => Self::Dealer,
            ListingSourceTypeData::AuctionHouse => Self::AuctionHouse,
            ListingSourceTypeData::Marketplace => Self::Marketplace,
            ListingSourceTypeData::AuctionPlatform => Self::AuctionPlatform,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SourceSearchInputError {
    #[error("Query parameter is invalid.")]
    Query(#[source] PublicListingSourceSearchQueryError),
    #[error("Country must be an uppercase ISO 3166-1 alpha-2 code.")]
    Country(#[source] InvalidCountryCode),
    #[error("Subdivision must be an ISO 3166-2 code.")]
    Subdivision(#[source] InvalidSubdivisionCode),
    #[error("Subdivision must belong to the requested country.")]
    Filter(#[source] PublicListingSourceSearchFilterError),
    #[error(transparent)]
    Cursor(#[from] cursor::SourceCursorError),
    #[error("Search continuation is invalid for this request.")]
    Continuation(#[source] SearchPublicListingSourcesRequestError),
    #[error("Size must be an integer from 1 through 50.")]
    Size(#[source] SearchPublicListingSourcesRequestError),
}

impl SourceSearchInputError {
    pub fn field(&self) -> &'static str {
        match self {
            Self::Query(_) => "query",
            Self::Country(_) => "country",
            Self::Subdivision(_) | Self::Filter(_) => "subdivision",
            Self::Size(_) => "size",
            Self::Cursor(_) | Self::Continuation(_) => "searchAfter",
        }
    }
}

impl TryFrom<SearchPublicListingSourcesData> for SearchPublicListingSourcesRequest {
    type Error = SourceSearchInputError;
    fn try_from(data: SearchPublicListingSourcesData) -> Result<Self, Self::Error> {
        let query = PublicListingSourceSearchQuery::new(data.query)
            .map_err(SourceSearchInputError::Query)?;
        let country = data
            .country
            .as_deref()
            .map(|code| country_from_code(code, ReferenceRelease::CURRENT))
            .transpose()
            .map_err(SourceSearchInputError::Country)?;
        let subdivision = data
            .subdivision
            .as_deref()
            .map(SubdivisionCode::new)
            .transpose()
            .map_err(SourceSearchInputError::Subdivision)?;
        let ingestion = data.ingested.map(|ingested| {
            if ingested {
                PublicListingSourceIngestion::Ingested
            } else {
                PublicListingSourceIngestion::NotIngested
            }
        });
        let filter = PublicListingSourceSearchFilter::new(
            data.types.into_iter().map(Into::into),
            country,
            subdivision,
            ingestion,
        )
        .map_err(SourceSearchInputError::Filter)?;
        let continuation = data
            .search_after
            .as_deref()
            .map(cursor::parse_continuation)
            .transpose()?;
        Self::new(query, filter, data.size, continuation).map_err(|source| match source {
            source @ SearchPublicListingSourcesRequestError::PageSizeOutOfRange { .. } => {
                SourceSearchInputError::Size(source)
            }
            source => SourceSearchInputError::Continuation(source),
        })
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetPublicListingSourceBySlugData {
    /// Slug ID of the provider, the last segment of an Aura Historia provider page URL.
    pub listing_source_slug_id: String,
}

impl TryFrom<GetPublicListingSourceBySlugData> for GetPublicListingSourceBySlugRequest {
    type Error = listing_source_core::listing_source_slug_id::InvalidListingSourceSlug;
    fn try_from(data: GetPublicListingSourceBySlugData) -> Result<Self, Self::Error> {
        Ok(Self {
            slug_id: ListingSourceSlugId::raw(data.listing_source_slug_id)?,
        })
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceData {
    #[schemars(schema_with = "crate::wire::schema::listing_source_id")]
    listing_source_id: ListingSourceId,
    listing_source_slug_id: String,
    name: String,
    #[serde(rename = "type")]
    listing_source_type: ListingSourceTypeData,
    /// Uppercase ISO 3166-1 alpha-2 country where the provider is located, from its location default; omitted without one or when its country is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    country: Option<&'static str>,
    /// ISO 3166-2 subdivision where the provider is located, from its location default; omitted without one or when its subdivision is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    subdivision: Option<&'static str>,
    operator: PublicListingSourceOperatorData,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::wire::schema::optional_source_url")]
    url: Option<Url>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = crate::wire::description::VIEW_LINK)]
    view_link: Option<crate::values::ViewLinkData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::wire::schema::optional_url")]
    image: Option<Url>,
}

impl From<PublicListingSourceSummary> for PublicListingSourceData {
    fn from(value: PublicListingSourceSummary) -> Self {
        let (url, view_link) = value
            .website
            .map(|website| (website.url, website.view_link.into()))
            .unzip();
        Self {
            listing_source_id: value.listing_source_id,
            listing_source_slug_id: value.listing_source_slug_id.to_string(),
            name: value.name.to_string(),
            listing_source_type: value.listing_source_type.into(),
            country: value.country.map(|country| country.alpha2()),
            subdivision: value.subdivision.map(SubdivisionCode::as_str),
            operator: PublicListingSourceOperatorData::new(
                &value.operator.name,
                value.operator.partner,
            ),
            url,
            view_link,
            image: value.image,
        }
    }
}

/// A provider's public profile: its card plus where it is located.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceProfileData {
    #[serde(flatten)]
    source: PublicListingSourceData,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<PublicListingSourceLocationData>,
}

impl From<PublicListingSourceProfile> for PublicListingSourceProfileData {
    fn from(value: PublicListingSourceProfile) -> Self {
        Self {
            source: value.source.into(),
            location: value.location.map(Into::into),
        }
    }
}

/// Normalized geography of the site the provider's location default selects. `point` and
/// `precision` appear only at `PREMISES` precision, for a business premises or a dealer's site
/// that is not only a correspondence address; there is never address text.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceLocationData {
    #[serde(skip_serializing_if = "Option::is_none")]
    country: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subdivision: Option<&'static str>,
    #[schemars(schema_with = "crate::party_locations::management::roles_schema")]
    roles: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    point: Option<crate::party_locations::PointData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    precision: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: Option<crate::party_locations::PublicLocationAttributionData>,
}

impl From<PublicListingSourceLocation> for PublicListingSourceLocationData {
    fn from(value: PublicListingSourceLocation) -> Self {
        Self {
            country: value.country.map(|country| country.alpha2()),
            subdivision: value.subdivision.map(|subdivision| subdivision.as_str()),
            roles: value.roles.iter().map(|role| role.as_str()).collect(),
            point: value.position.map(|position| position.point().into()),
            precision: value.position.map(|position| position.precision().as_str()),
            attribution: value.attribution.map(Into::into),
        }
    }
}

/// The Party that operates a ListingSource, as shown wherever a source is presented publicly.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceOperatorData {
    name: String,
    /// `true` while the operator Party has an active Aura Historia Partnership, otherwise
    /// `false`, including after a Partnership is dissolved. Unrelated to ingestion methods and
    /// referral configuration.
    partner: bool,
}

impl PublicListingSourceOperatorData {
    pub fn new(name: &PartyName, partner: bool) -> Self {
        Self {
            name: name.as_ref().to_owned(),
            partner,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PublicListingSourceSearchCollectionData {
    items: Vec<PublicListingSourceData>,
    #[schemars(range(max = u64::MAX))]
    size: u64,
    /// Exact number of providers matching the query and filters on all pages together, counted with this page; it can change between pages while providers change.
    #[schemars(range(max = u64::MAX))]
    total: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    search_after: Option<String>,
}

impl PublicListingSourceSearchCollectionData {
    pub fn new(result: SearchPublicListingSourcesResult, search_after: Option<String>) -> Self {
        let items = result.items.into_iter().map(Into::into).collect::<Vec<_>>();
        Self {
            size: items.len() as u64,
            items,
            total: result.total,
            search_after,
        }
    }
}

pub mod administered;

pub mod shopify;
