use super::{
    AdminOverviewProductListingLifecycleCountsData, AdminOverviewProductListingsData,
    ListingSourceTypeData, WithHistoryData, authenticate, requested_history_days, respond,
};
use crate::state::AdminOverviewState;
use admin_overview_service::use_cases::get_admin_product_listing_overview::{
    AdminAvailabilityShares, AdminPriceKindShares, AdminProductListingContentStatistics,
    AdminProductListingCoverage, AdminProductListingMeasurement, AdminProductListingOverview,
    AdminValueDistribution,
};
use admin_overview_service::{
    AdminDailyProductListingCoverage, AdminDailyProductListingStatistics,
};
use axum::{
    extract::{RawQuery, State},
    http::HeaderMap,
    response::Response,
};
use serde::Serialize;

const ADMIN_PRODUCT_LISTING_OVERVIEW_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminProductListingOverviewData {
    schema_version: u8,
    counts: AdminOverviewProductListingsData,
    measurement: AdminProductListingMeasurementData,
    all: AdminProductListingContentStatisticsData,
    by_type: ListingSourceTypeData<AdminProductListingContentStatisticsData>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum AdminProductListingMeasurementData {
    Exact,
    Sample,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminProductListingContentStatisticsData {
    listings: u64,
    title_length: AdminValueDistributionData,
    description_length: AdminValueDistributionData,
    image_count: AdminValueDistributionData,
    coverage: AdminProductListingCoverageData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminValueDistributionData {
    mean: f64,
    p10: f64,
    median: f64,
    p90: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminProductListingCoverageData {
    title: f64,
    description: f64,
    images: f64,
    availability: f64,
    by_availability: AdminAvailabilitySharesData,
    embedding: f64,
    price: AdminPriceKindSharesData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminAvailabilitySharesData {
    available: f64,
    in_stock: f64,
    limited_availability: f64,
    back_order: f64,
    made_to_order: f64,
    pre_order: f64,
    pre_sale: f64,
    unavailable: f64,
    reserved: f64,
    out_of_stock: f64,
    sold_out: f64,
}

impl From<AdminAvailabilityShares> for AdminAvailabilitySharesData {
    fn from(value: AdminAvailabilityShares) -> Self {
        Self {
            available: value.available,
            in_stock: value.in_stock,
            limited_availability: value.limited_availability,
            back_order: value.back_order,
            made_to_order: value.made_to_order,
            pre_order: value.pre_order,
            pre_sale: value.pre_sale,
            unavailable: value.unavailable,
            reserved: value.reserved,
            out_of_stock: value.out_of_stock,
            sold_out: value.sold_out,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminPriceKindSharesData {
    monetary: f64,
    range: f64,
    on_request: f64,
    none: f64,
}

impl From<AdminProductListingOverview> for AdminProductListingOverviewData {
    fn from(value: AdminProductListingOverview) -> Self {
        Self {
            schema_version: ADMIN_PRODUCT_LISTING_OVERVIEW_SCHEMA_VERSION,
            counts: value.counts.into(),
            measurement: value.measurement.into(),
            all: value.all.into(),
            by_type: value.by_type.into(),
        }
    }
}

impl From<AdminProductListingMeasurement> for AdminProductListingMeasurementData {
    fn from(value: AdminProductListingMeasurement) -> Self {
        match value {
            AdminProductListingMeasurement::Exact => Self::Exact,
            AdminProductListingMeasurement::Sample => Self::Sample,
        }
    }
}

impl From<AdminProductListingContentStatistics> for AdminProductListingContentStatisticsData {
    fn from(value: AdminProductListingContentStatistics) -> Self {
        Self {
            listings: value.listings,
            title_length: value.title_length.into(),
            description_length: value.description_length.into(),
            image_count: value.image_count.into(),
            coverage: value.coverage.into(),
        }
    }
}

impl From<AdminValueDistribution> for AdminValueDistributionData {
    fn from(value: AdminValueDistribution) -> Self {
        Self {
            mean: value.mean,
            p10: value.p10,
            median: value.median,
            p90: value.p90,
        }
    }
}

impl From<AdminProductListingCoverage> for AdminProductListingCoverageData {
    fn from(value: AdminProductListingCoverage) -> Self {
        Self {
            title: value.title,
            description: value.description,
            images: value.images,
            availability: value.availability,
            by_availability: value.by_availability.into(),
            embedding: value.embedding,
            price: value.price.into(),
        }
    }
}

impl From<AdminPriceKindShares> for AdminPriceKindSharesData {
    fn from(value: AdminPriceKindShares) -> Self {
        Self {
            monetary: value.monetary,
            range: value.range,
            on_request: value.on_request,
            none: value.none,
        }
    }
}

/// A recorded day's ProductListing figures, as the ProductListing overview's history reports
/// them.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailyProductListingStatisticsData {
    total: u64,
    by_lifecycle: AdminOverviewProductListingLifecycleCountsData,
    created: u64,
    coverage: AdminDailyProductListingCoverageData,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminDailyProductListingCoverageData {
    measurement: AdminProductListingMeasurementData,
    images: f64,
    availability: f64,
    embedding: f64,
}

impl From<AdminDailyProductListingStatistics> for AdminDailyProductListingStatisticsData {
    fn from(value: AdminDailyProductListingStatistics) -> Self {
        Self {
            total: value.total,
            by_lifecycle: value.by_lifecycle.into(),
            created: value.created,
            coverage: value.coverage.into(),
        }
    }
}

impl From<AdminDailyProductListingCoverage> for AdminDailyProductListingCoverageData {
    fn from(value: AdminDailyProductListingCoverage) -> Self {
        Self {
            measurement: value.measurement.into(),
            images: value.images,
            availability: value.availability,
            embedding: value.embedding,
        }
    }
}

pub(crate) async fn get_admin_product_listing_overview(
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
        WithHistoryData<AdminProductListingOverviewData, AdminDailyProductListingStatisticsData>,
        _,
    >(
        state
            .use_cases
            .get_product_listing_overview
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
    use admin_overview_service::use_cases::get_admin_overview::{
        AdminOverviewProductListingLifecycleCounts, AdminOverviewProductListings,
    };
    use admin_overview_service::use_cases::get_admin_product_listing_overview::AdminProductListingOverviewWithHistory;
    use admin_overview_service::{
        AdminHistoryDays, AdminOverviewQueryError, AdminOverviewWithHistory, ByListingSourceType,
        GetAdminProductListingOverviewUseCase,
    };
    use application::operation_context::OperationContext;
    use axum::http::StatusCode;
    use serde_json::json;
    use std::sync::Arc;

    struct Fixed(AdminProductListingOverview);

    #[async_trait::async_trait]
    impl GetAdminProductListingOverviewUseCase for Fixed {
        async fn execute(
            &self,
            _: &OperationContext,
            _: AdminHistoryDays,
        ) -> Result<AdminProductListingOverviewWithHistory, AdminOverviewQueryError> {
            Ok(AdminOverviewWithHistory {
                overview: self.0.clone(),
                history: history(AdminDailyProductListingStatistics {
                    total: 120,
                    by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                        active: 100,
                        withdrawn: 20,
                    },
                    created: 15,
                    coverage: AdminDailyProductListingCoverage {
                        measurement: AdminProductListingMeasurement::Exact,
                        images: 0.75,
                        availability: 0.5,
                        embedding: 0.25,
                    },
                }),
            })
        }
    }

    #[tokio::test]
    async fn should_return_the_measurement_with_content_statistics_by_type() {
        let statistics = AdminProductListingContentStatistics {
            listings: 8,
            title_length: AdminValueDistribution {
                mean: 42.5,
                p10: 12.0,
                median: 40.0,
                p90: 77.3,
            },
            coverage: AdminProductListingCoverage {
                title: 1.0,
                description: 0.75,
                images: 0.875,
                availability: 0.5,
                by_availability: AdminAvailabilityShares {
                    available: 0.375,
                    sold_out: 0.125,
                    ..Default::default()
                },
                embedding: 1.0,
                price: AdminPriceKindShares {
                    monetary: 0.5,
                    range: 0.125,
                    on_request: 0.25,
                    none: 0.125,
                },
            },
            ..Default::default()
        };
        let router = test_router(AdminOverviewUseCases {
            get_product_listing_overview: Arc::new(Fixed(AdminProductListingOverview {
                counts: AdminOverviewProductListings {
                    total: 12,
                    by_lifecycle: AdminOverviewProductListingLifecycleCounts {
                        active: 10,
                        withdrawn: 2,
                    },
                    active_without_availability: 10,
                    ..Default::default()
                },
                measurement: AdminProductListingMeasurement::Sample,
                all: statistics,
                by_type: ByListingSourceType {
                    dealer: statistics,
                    ..Default::default()
                },
            })),
            ..unused_use_cases()
        });

        let (status, body) = get(router, "/v1/admin/product-listings/overview").await;

        assert_eq!(StatusCode::OK, status);
        assert_eq!(json!(1), body["schemaVersion"]);
        assert_eq!(json!("SAMPLE"), body["measurement"]);
        assert_eq!(json!(12), body["counts"]["total"]);
        assert_eq!(
            json!({ "active": 10, "withdrawn": 2 }),
            body["counts"]["byLifecycle"]
        );
        assert_eq!(json!(10), body["counts"]["activeWithoutAvailability"]);
        assert_eq!(json!(0), body["counts"]["activeAvailability"]["soldOut"]);
        let zero = json!({ "mean": 0.0, "p10": 0.0, "median": 0.0, "p90": 0.0 });
        assert_eq!(
            json!({
                "listings": 8,
                "titleLength": { "mean": 42.5, "p10": 12.0, "median": 40.0, "p90": 77.3 },
                "descriptionLength": zero,
                "imageCount": zero,
                "coverage": {
                    "title": 1.0,
                    "description": 0.75,
                    "images": 0.875,
                    "availability": 0.5,
                    "byAvailability": {
                        "available": 0.375, "inStock": 0.0, "limitedAvailability": 0.0,
                        "backOrder": 0.0, "madeToOrder": 0.0, "preOrder": 0.0, "preSale": 0.0,
                        "unavailable": 0.0, "reserved": 0.0, "outOfStock": 0.0, "soldOut": 0.125
                    },
                    "embedding": 1.0,
                    "price": { "monetary": 0.5, "range": 0.125, "onRequest": 0.25, "none": 0.125 }
                }
            }),
            body["all"]
        );
        assert_eq!(body["all"], body["byType"]["dealer"]);
        assert_eq!(json!(0), body["byType"]["marketplace"]["listings"]);
        assert_eq!(
            history_json(json!({
                "total": 120,
                "byLifecycle": { "active": 100, "withdrawn": 20 },
                "created": 15,
                "coverage": {
                    "measurement": "EXACT",
                    "images": 0.75,
                    "availability": 0.5,
                    "embedding": 0.25
                }
            })),
            body["history"]
        );
    }
}
