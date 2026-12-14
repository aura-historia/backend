//! The fixed-seed block sample of the ProductListing table that admin statistics read when
//! measuring every listing would read the whole table.
//!
//! From a sample's exact limit of estimated listings on, it reads a random share of the table's
//! blocks sized to about its target listings, so its cost stays flat as the catalogue grows.
//! The seed is fixed, so repeated measurements read the same blocks and the figures move only
//! as the data changes. Below the limit, or before the table was ever analyzed, it reads every
//! block and the measurement is exact.

use crate::row_mapping::AdminOverviewRowMappingError;
use admin_overview_service::use_cases::get_admin_product_listing_overview::AdminProductListingMeasurement;

/// Any fixed seed keeps the sampled blocks stable between measurements.
pub(crate) const SAMPLE_SEED: f64 = 3181.0;

// `reltuples` is -1 until the table was first vacuumed or analyzed. It only sizes the sample.
const ESTIMATED_LISTINGS_SQL: &str =
    "SELECT reltuples::float8 FROM pg_class WHERE oid = 'product_listings'::regclass";

/// How large a table one measurement still reads completely, and how many listings it reads
/// from a larger one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ListingSample {
    /// Tables with fewer estimated listings are measured completely.
    pub(crate) exact_below: f64,
    /// Listings of every lifecycle a sample reads.
    pub(crate) target_listings: f64,
}

/// How one measurement reads the table: `TABLESAMPLE SYSTEM (percent) REPEATABLE (SAMPLE_SEED)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ListingSamplePlan {
    pub(crate) measurement: AdminProductListingMeasurement,
    /// The share of the table's blocks to read, in percent; 100 reads every block.
    pub(crate) percent: f32,
}

impl ListingSample {
    /// Sizes the sample from the planner's estimate of the table.
    pub(crate) async fn plan(
        &self,
        connection: &mut sqlx::PgConnection,
    ) -> Result<ListingSamplePlan, sqlx::Error> {
        let estimated_listings: f64 = sqlx::query_scalar(ESTIMATED_LISTINGS_SQL)
            .fetch_one(&mut *connection)
            .await?;
        Ok(self.plan_for(estimated_listings))
    }

    /// Reads every block when the table is below the exact limit or the target would cover it.
    fn plan_for(&self, estimated_listings: f64) -> ListingSamplePlan {
        if estimated_listings.is_nan()
            || estimated_listings < self.exact_below
            || estimated_listings <= self.target_listings
        {
            return ListingSamplePlan {
                measurement: AdminProductListingMeasurement::Exact,
                percent: 100.0,
            };
        }
        ListingSamplePlan {
            measurement: AdminProductListingMeasurement::Sample,
            percent: (self.target_listings / estimated_listings * 100.0) as f32,
        }
    }
}

/// The persisted value of each [`AdminProductListingMeasurement`].
pub(crate) fn measurement_code(measurement: AdminProductListingMeasurement) -> &'static str {
    match measurement {
        AdminProductListingMeasurement::Exact => "EXACT",
        AdminProductListingMeasurement::Sample => "SAMPLE",
    }
}

impl ListingSamplePlan {
    /// The inverse sampling fraction: a count in the sample times it estimates the count in the
    /// table without bias, since every block is read with the same probability.
    pub(crate) fn scale(&self) -> f64 {
        100.0 / f64::from(self.percent)
    }
}

/// Reads a persisted [`measurement_code`] back, rejecting any other value.
pub(crate) fn measurement_from_code(
    field: &'static str,
    code: &str,
) -> Result<AdminProductListingMeasurement, AdminOverviewRowMappingError> {
    match code {
        "EXACT" => Ok(AdminProductListingMeasurement::Exact),
        "SAMPLE" => Ok(AdminProductListingMeasurement::Sample),
        _ => Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "unknown persisted measurement",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: ListingSample = ListingSample {
        exact_below: 100_000.0,
        target_listings: 10_000.0,
    };

    fn plan(measurement: AdminProductListingMeasurement, percent: f32) -> ListingSamplePlan {
        ListingSamplePlan {
            measurement,
            percent,
        }
    }

    #[test]
    fn should_measure_exactly_below_the_limit_and_before_the_first_analysis() {
        for estimated_listings in [-1.0, 0.0, 99_999.0, f64::NAN] {
            assert_eq!(
                plan(AdminProductListingMeasurement::Exact, 100.0),
                SAMPLE.plan_for(estimated_listings),
                "{estimated_listings}"
            );
        }
    }

    #[test]
    fn should_measure_exactly_when_the_target_covers_the_table() {
        let generous = ListingSample {
            exact_below: 0.0,
            target_listings: 500.0,
        };
        for estimated_listings in [0.0, 500.0] {
            assert_eq!(
                plan(AdminProductListingMeasurement::Exact, 100.0),
                generous.plan_for(estimated_listings),
                "{estimated_listings}"
            );
        }
    }

    #[test]
    fn should_size_the_sample_to_the_target_from_the_limit_on() {
        assert_eq!(
            plan(AdminProductListingMeasurement::Sample, 10.0),
            SAMPLE.plan_for(100_000.0)
        );
        assert_eq!(
            plan(AdminProductListingMeasurement::Sample, 0.5),
            SAMPLE.plan_for(2_000_000.0)
        );
    }

    #[test]
    fn should_scale_sample_counts_up_by_the_inverse_sampling_fraction() {
        assert_eq!(1.0, SAMPLE.plan_for(0.0).scale());
        assert_eq!(20.0, SAMPLE.plan_for(200_000.0).scale());
    }

    #[test]
    fn should_read_back_each_persisted_measurement_and_reject_others() {
        for measurement in [
            AdminProductListingMeasurement::Exact,
            AdminProductListingMeasurement::Sample,
        ] {
            assert_eq!(
                Ok(measurement),
                measurement_from_code("measurement", measurement_code(measurement))
                    .map_err(|error| error.to_string())
            );
        }
        assert!(measurement_from_code("measurement", "sample").is_err());
    }
}
