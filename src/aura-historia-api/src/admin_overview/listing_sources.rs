use super::{
    AdminOverviewListingSourceMethodAssignmentCountsData, AdminProductListingMeasurementData,
    CountDistributionData, ListingSourceTypeData, WithHistoryData, authenticate,
    requested_history_days, respond,
};
use crate::state::AdminOverviewState;
use admin_overview_service::AdminDailyListingSourceStatistics;
use admin_overview_service::use_cases::get_admin_listing_source_overview::{
    AdminListingSourceActivity, AdminListingSourceCountryCount, AdminListingSourceCounts,
    AdminListingSourceGroupStatistics, AdminListingSourceListingStatistics,
    AdminListingSourceOverview, AdminListingSourcePlatformTechnologyCount,
    AdminListingSourcePresence, AdminListingsPerSource,
};
use axum::{
    extract::{RawQuery, State},
    http::HeaderMap,
    response::Response,
};
use serde::Serialize;
use time::OffsetDateTime;

const ADMIN_LISTING_SOURCE_OVERVIEW_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourceOverviewData {
    schema_version: u8,
    sources: AdminListingSourceCountsData,
    /// Omitted until the first calculation is stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    listing_statistics: Option<AdminListingSourceListingStatisticsData>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourceCountsData {
    total: u64,
    by_type: ListingSourceTypeData<u64>,
    by_country: Vec<AdminListingSourceCountryCountData>,
    without_country: u64,
    by_platform_technology: Vec<AdminListingSourcePlatformTechnologyCountData>,
    without_platform_technology: u64,
    without_ingestion_method: u64,
    method_assignments: AdminOverviewListingSourceMethodAssignmentCountsData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourceCountryCountData {
    country: &'static str,
    sources: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourcePlatformTechnologyCountData {
    platform_technology: String,
    sources: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourceListingStatisticsData {
    #[serde(with = "time::serde::rfc3339")]
    as_of: OffsetDateTime,
    listings_per_source_measurement: AdminProductListingMeasurementData,
    all: AdminListingSourceGroupStatisticsData,
    by_type: ListingSourceTypeData<AdminListingSourceGroupStatisticsData>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourceGroupStatisticsData {
    presence: AdminListingSourcePresenceData,
    listings_per_source: AdminListingsPerSourceData,
    activity: AdminListingSourceActivityData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourcePresenceData {
    with_active_listings: u64,
    only_withdrawn_listings: u64,
    without_listings: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingsPerSourceData {
    total: CountDistributionData,
    active: CountDistributionData,
    withdrawn: CountDistributionData,
    active_sold_or_unavailable: CountDistributionData,
    active_other: CountDistributionData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminListingSourceActivityData {
    listings_created_last_7_days: u64,
    sources_with_new_listings_last_7_days: u64,
    quiet_sources: u64,
}

impl From<AdminListingSourceOverview> for AdminListingSourceOverviewData {
    fn from(value: AdminListingSourceOverview) -> Self {
        Self {
            schema_version: ADMIN_LISTING_SOURCE_OVERVIEW_SCHEMA_VERSION,
            sources: value.sources.into(),
            listing_statistics: value.listing_statistics.map(Into::into),
        }
    }
}

impl From<AdminListingSourceCounts> for AdminListingSourceCountsData {
    fn from(value: AdminListingSourceCounts) -> Self {
        Self {
            total: value.total,
            by_type: value.by_type.into(),
            by_country: value.by_country.into_iter().map(Into::into).collect(),
            without_country: value.without_country,
            by_platform_technology: value
                .by_platform_technology
                .into_iter()
                .map(Into::into)
                .collect(),
            without_platform_technology: value.without_platform_technology,
            without_ingestion_method: value.without_ingestion_method,
            method_assignments: value.method_assignments.into(),
        }
    }
}

impl From<AdminListingSourceCountryCount> for AdminListingSourceCountryCountData {
    fn from(value: AdminListingSourceCountryCount) -> Self {
        Self {
            country: value.country.alpha2(),
            sources: value.sources,
        }
    }
}

impl From<AdminListingSourcePlatformTechnologyCount>
    for AdminListingSourcePlatformTechnologyCountData
{
    fn from(value: AdminListingSourcePlatformTechnologyCount) -> Self {
        Self {
            platform_technology: value.platform_technology.as_ref().to_owned(),
            sources: value.sources,
        }
    }
}

impl From<AdminListingSourceListingStatistics> for AdminListingSourceListingStatisticsData {
    fn from(value: AdminListingSourceListingStatistics) -> Self {
        Self {
            as_of: value.as_of,
            listings_per_source_measurement: value.listings_per_source_measurement.into(),
            all: value.all.into(),
            by_type: value.by_type.into(),
        }
    }
}

impl From<AdminListingSourceGroupStatistics> for AdminListingSourceGroupStatisticsData {
    fn from(value: AdminListingSourceGroupStatistics) -> Self {
        Self {
            presence: value.presence.into(),
            listings_per_source: value.listings_per_source.into(),
            activity: value.activity.into(),
        }
    }
}

impl From<AdminListingSourcePresence> for AdminListingSourcePresenceData {
    fn from(value: AdminListingSourcePresence) -> Self {
        Self {
            with_active_listings: value.with_active_listings,
            only_withdrawn_listings: value.only_withdrawn_listings,
            without_listings: value.without_listings,
        }
    }
}

impl From<AdminListingsPerSource> for AdminListingsPerSourceData {
    fn from(value: AdminListingsPerSource) -> Self {
        Self {
            total: value.total.into(),
            active: value.active.into(),
            withdrawn: value.withdrawn.into(),
            active_sold_or_unavailable: value.active_sold_or_unavailable.into(),
            active_other: value.active_other.into(),
        }
    }
}

impl From<AdminListingSourceActivity> for AdminListingSourceActivityData {
    fn from(value: AdminListingSourceActivity) -> Self {
        Self {
            listings_created_last_7_days: value.listings_created_last_7_days,
            sources_with_new_listings_last_7_days: value.sources_with_new_listings_last_7_days,
            quiet_sources: value.quiet_sources,
        }
    }
}

/// A recorded day's ListingSource figures, as the ListingSource overview's history reports them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailyListingSourceStatisticsData {
    total: u64,
    by_type: ListingSourceTypeData<u64>,
    with_new_listings: u64,
}

impl From<AdminDailyListingSourceStatistics> for AdminDailyListingSourceStatisticsData {
    fn from(value: AdminDailyListingSourceStatistics) -> Self {
        Self {
            total: value.total,
            by_type: value.by_type.into(),
            with_new_listings: value.with_new_listings,
        }
    }
}

pub(crate) async fn get_admin_listing_source_overview(
    State(state): State<AdminOverviewState>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return *response,
    };
    let history_days = match requested_history_days(raw_query.as_deref()) {
        Ok(history_days) => history_days,
        Err(response) => return *response,
    };
    respond::<
        WithHistoryData<AdminListingSourceOverviewData, AdminDailyListingSourceStatisticsData>,
        _,
    >(
        state
            .use_cases
            .get_listing_source_overview
            .execute(&context, history_days)
            .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin_overview::test_support::{
        get, history, history_json, test_router, unused_use_cases,
    };
    use crate::state::AdminOverviewUseCases;
    use admin_overview_service::use_cases::get_admin_listing_source_overview::AdminListingSourceOverviewWithHistory;
    use admin_overview_service::use_cases::get_admin_overview::AdminOverviewListingSourceMethodAssignmentCounts;
    use admin_overview_service::use_cases::get_admin_product_listing_overview::AdminProductListingMeasurement;
    use admin_overview_service::{
        AdminCountDistribution, AdminHistoryDays, AdminOverviewQueryError,
        AdminOverviewWithHistory, ByListingSourceType, GetAdminListingSourceOverviewUseCase,
    };
    use application::operation_context::OperationContext;
    use axum::http::StatusCode;
    use geo::CountryCode;
    use listing_source_core::PlatformTechnology;
    use serde_json::json;
    use std::sync::Arc;
    use time::macros::datetime;

    struct Fixed(AdminListingSourceOverview);

    #[async_trait::async_trait]
    impl GetAdminListingSourceOverviewUseCase for Fixed {
        async fn execute(
            &self,
            _: &OperationContext,
            _: AdminHistoryDays,
        ) -> Result<AdminListingSourceOverviewWithHistory, AdminOverviewQueryError> {
            Ok(AdminOverviewWithHistory {
                overview: self.0.clone(),
                history: history(AdminDailyListingSourceStatistics {
                    total: 4,
                    by_type: ByListingSourceType {
                        dealer: 3,
                        auction_house: 1,
                        ..Default::default()
                    },
                    with_new_listings: 2,
                }),
            })
        }
    }

    fn sources() -> AdminListingSourceCounts {
        AdminListingSourceCounts {
            total: 4,
            by_type: ByListingSourceType {
                dealer: 3,
                auction_house: 1,
                ..Default::default()
            },
            by_country: vec![AdminListingSourceCountryCount {
                country: CountryCode::DEU,
                sources: 3,
            }],
            without_country: 1,
            by_platform_technology: vec![AdminListingSourcePlatformTechnologyCount {
                platform_technology: PlatformTechnology::try_from("SHOPIFY")
                    .unwrap_or_else(|error| panic!("invalid platform technology: {error}")),
                sources: 2,
            }],
            without_platform_technology: 2,
            without_ingestion_method: 1,
            method_assignments: AdminOverviewListingSourceMethodAssignmentCounts {
                web_crawl: 2,
                shopify: 1,
                ..Default::default()
            },
        }
    }

    async fn overview_body(overview: AdminListingSourceOverview) -> serde_json::Value {
        let router = test_router(AdminOverviewUseCases {
            get_listing_source_overview: Arc::new(Fixed(overview)),
            ..unused_use_cases()
        });
        let (status, body) = get(router, "/v1/admin/listing-sources/overview").await;
        assert_eq!(StatusCode::OK, status);
        body
    }

    #[tokio::test]
    async fn should_return_live_counts_without_statistics_before_the_first_calculation() {
        let body = overview_body(AdminListingSourceOverview {
            sources: sources(),
            listing_statistics: None,
        })
        .await;

        assert_eq!(
            json!({
                "schemaVersion": 1,
                "sources": {
                    "total": 4,
                    "byType": {
                        "dealer": 3, "auctionHouse": 1, "marketplace": 0, "auctionPlatform": 0
                    },
                    "byCountry": [{ "country": "DE", "sources": 3 }],
                    "withoutCountry": 1,
                    "byPlatformTechnology": [{ "platformTechnology": "SHOPIFY", "sources": 2 }],
                    "withoutPlatformTechnology": 2,
                    "withoutIngestionMethod": 1,
                    "methodAssignments": {
                        "webCrawl": 2, "shopify": 1, "woocommerce": 0, "partnerApi": 0
                    }
                },
                "history": history_json(json!({
                    "total": 4,
                    "byType": {
                        "dealer": 3, "auctionHouse": 1, "marketplace": 0, "auctionPlatform": 0
                    },
                    "withNewListings": 2
                }))
            }),
            body
        );
    }

    #[tokio::test]
    async fn should_return_stored_statistics_with_their_calculation_time() {
        let group = AdminListingSourceGroupStatistics {
            presence: AdminListingSourcePresence {
                with_active_listings: 2,
                only_withdrawn_listings: 1,
                without_listings: 1,
            },
            listings_per_source: AdminListingsPerSource {
                total: AdminCountDistribution {
                    mean: 2.5,
                    median: 2.0,
                    p90: 3.6,
                    max: 4,
                },
                ..Default::default()
            },
            activity: AdminListingSourceActivity {
                listings_created_last_7_days: 4,
                sources_with_new_listings_last_7_days: 1,
                quiet_sources: 1,
            },
        };
        let body = overview_body(AdminListingSourceOverview {
            sources: sources(),
            listing_statistics: Some(AdminListingSourceListingStatistics {
                as_of: datetime!(2026-11-29 06:00:01.5 UTC),
                listings_per_source_measurement: AdminProductListingMeasurement::Sample,
                all: group,
                by_type: ByListingSourceType {
                    dealer: group,
                    ..Default::default()
                },
            }),
        })
        .await;

        let statistics = &body["listingStatistics"];
        assert_eq!(json!("2026-11-29T06:00:01.5Z"), statistics["asOf"]);
        assert_eq!(json!("SAMPLE"), statistics["listingsPerSourceMeasurement"]);
        let zero = json!({ "mean": 0.0, "median": 0.0, "p90": 0.0, "max": 0 });
        assert_eq!(
            json!({
                "presence": {
                    "withActiveListings": 2, "onlyWithdrawnListings": 1, "withoutListings": 1
                },
                "listingsPerSource": {
                    "total": { "mean": 2.5, "median": 2.0, "p90": 3.6, "max": 4 },
                    "active": zero,
                    "withdrawn": zero,
                    "activeSoldOrUnavailable": zero,
                    "activeOther": zero
                },
                "activity": {
                    "listingsCreatedLast7Days": 4,
                    "sourcesWithNewListingsLast7Days": 1,
                    "quietSources": 1
                }
            }),
            statistics["all"]
        );
        assert_eq!(statistics["all"], statistics["byType"]["dealer"]);
        assert_eq!(
            json!({ "withActiveListings": 0, "onlyWithdrawnListings": 0, "withoutListings": 0 }),
            statistics["byType"]["auctionPlatform"]["presence"]
        );
    }
}
