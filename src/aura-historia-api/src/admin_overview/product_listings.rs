use super::{ListingSourceTypeData, authenticate, respond};
use crate::state::AdminOverviewState;
use admin_overview_service::use_cases::get_admin_product_listing_overview::{
    AdminPriceKindShares, AdminProductListingContentStatistics, AdminProductListingCoverage,
    AdminProductListingMeasurement, AdminProductListingOverview, AdminValueDistribution,
};
use axum::{extract::State, http::HeaderMap, response::Response};
use serde::Serialize;

const ADMIN_PRODUCT_LISTING_OVERVIEW_SCHEMA_VERSION: u8 = 1;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminProductListingOverviewData {
    schema_version: u8,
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
    embedding: f64,
    price: AdminPriceKindSharesData,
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

pub(crate) async fn get_admin_product_listing_overview(
    State(state): State<AdminOverviewState>,
    headers: HeaderMap,
) -> Response {
    let context = match authenticate(&state, &headers).await {
        Ok(context) => context,
        Err(response) => return *response,
    };
    respond::<AdminProductListingOverviewData, _>(
        state.get_product_listing_overview.execute(&context).await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin_overview::test_support::{Unused, get, test_router};
    use admin_overview_service::{
        AdminOverviewQueryError, ByListingSourceType, GetAdminProductListingOverviewUseCase,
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
        ) -> Result<AdminProductListingOverview, AdminOverviewQueryError> {
            Ok(self.0.clone())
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
        let router = test_router(
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(Fixed(AdminProductListingOverview {
                measurement: AdminProductListingMeasurement::Sample,
                all: statistics,
                by_type: ByListingSourceType {
                    dealer: statistics,
                    ..Default::default()
                },
            })),
        );

        let (status, body) = get(router, "/v1/admin/product-listings/overview").await;

        assert_eq!(StatusCode::OK, status);
        assert_eq!(json!(1), body["schemaVersion"]);
        assert_eq!(json!("SAMPLE"), body["measurement"]);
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
                    "embedding": 1.0,
                    "price": { "monetary": 0.5, "range": 0.125, "onRequest": 0.25, "none": 0.125 }
                }
            }),
            body["all"]
        );
        assert_eq!(body["all"], body["byType"]["dealer"]);
        assert_eq!(json!(0), body["byType"]["marketplace"]["listings"]);
    }
}
