//! Maps stored aggregates into overview values, failing closed on values no valid state yields.

use admin_overview_service::{
    AdminWindowCounts,
    use_cases::get_admin_search_filter_overview::{
        AdminSearchFilterMatchingRun, AdminSearchFilterMatchingRunStatus,
    },
};
use geo::{CountryCode, InvalidCountryCode, country_from_code, reference::ReferenceRelease};
use listing_source_core::{
    InvalidListingSourceType, ListingSourceType, PlatformTechnology, PlatformTechnologyError,
};
use time::OffsetDateTime;

#[derive(Debug, thiserror::Error)]
pub(crate) enum AdminOverviewRowMappingError {
    #[error("invalid persisted {field} count")]
    Count {
        field: &'static str,
        #[source]
        source: std::num::TryFromIntError,
    },
    #[error("invalid {column} planner statistics: {reason}")]
    Statistics {
        column: &'static str,
        reason: &'static str,
    },
    #[error("invalid {field} measure: {reason}")]
    Measure {
        field: &'static str,
        reason: &'static str,
    },
    #[error("invalid persisted listing source type")]
    ListingSourceType(#[source] InvalidListingSourceType),
    #[error("invalid persisted listing source country")]
    Country(#[source] InvalidCountryCode),
    #[error("invalid persisted platform technology")]
    PlatformTechnology(#[source] PlatformTechnologyError),
}

pub(crate) fn count(field: &'static str, value: i64) -> Result<u64, AdminOverviewRowMappingError> {
    u64::try_from(value).map_err(|source| AdminOverviewRowMappingError::Count { field, source })
}

/// A finite, non-negative statistic such as a mean or percentile.
pub(crate) fn measure(
    field: &'static str,
    value: f64,
) -> Result<f64, AdminOverviewRowMappingError> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "not a finite non-negative number",
        })
    }
}

/// A statistic of a group that is `NULL` exactly when the group has no value to measure.
pub(crate) fn group_measure(
    field: &'static str,
    value: Option<f64>,
    measured: u64,
) -> Result<f64, AdminOverviewRowMappingError> {
    match (value, measured) {
        (None, 0) => Ok(0.0),
        (Some(value), 1..) => measure(field, value),
        (None, 1..) | (Some(_), 0) => Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "presence disagrees with the measured count",
        }),
    }
}

/// Percentiles of a group, `NULL` exactly when the group has no value to measure.
pub(crate) fn group_percentiles<const N: usize>(
    field: &'static str,
    values: Option<Vec<f64>>,
    measured: u64,
) -> Result<[f64; N], AdminOverviewRowMappingError> {
    match (values, measured) {
        (None, 0) => Ok([0.0; N]),
        (Some(values), 1..) => {
            let values: [f64; N] =
                values
                    .try_into()
                    .map_err(|_| AdminOverviewRowMappingError::Measure {
                        field,
                        reason: "unexpected number of percentiles",
                    })?;
            for value in values {
                measure(field, value)?;
            }
            Ok(values)
        }
        (None, 1..) | (Some(_), 0) => Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "presence disagrees with the measured count",
        }),
    }
}

/// A count aggregate of a group, such as a maximum, `NULL` exactly when the group is empty.
pub(crate) fn group_count(
    field: &'static str,
    value: Option<i64>,
    measured: u64,
) -> Result<u64, AdminOverviewRowMappingError> {
    match (value, measured) {
        (None, 0) => Ok(0),
        (Some(value), 1..) => count(field, value),
        (None, 1..) | (Some(_), 0) => Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "presence disagrees with the measured count",
        }),
    }
}

/// Counts of each window, which must contain the shorter ones.
pub(crate) fn windows(
    field: &'static str,
    last_24_hours: i64,
    last_7_days: i64,
    last_30_days: i64,
) -> Result<AdminWindowCounts, AdminOverviewRowMappingError> {
    let counts = AdminWindowCounts {
        last_24_hours: count(field, last_24_hours)?,
        last_7_days: count(field, last_7_days)?,
        last_30_days: count(field, last_30_days)?,
    };
    if counts.last_24_hours > counts.last_7_days || counts.last_7_days > counts.last_30_days {
        return Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "a window counts more than a longer one",
        });
    }
    Ok(counts)
}

/// A matching run read from nullable columns: none when there is no run, whose saved searches
/// then count zero.
pub(crate) fn matching_run(
    window_end: Option<OffsetDateTime>,
    status: Option<&str>,
    filters: i64,
    failed_filters: i64,
) -> Result<Option<AdminSearchFilterMatchingRun>, AdminOverviewRowMappingError> {
    let (filters, failed_filters) = (
        count("matching_run_filters", filters)?,
        count("matching_run_failed_filters", failed_filters)?,
    );
    let (window_end, status) = match (window_end, status) {
        (None, None) if filters == 0 => return Ok(None),
        (Some(window_end), Some(status)) => (window_end, status),
        _ => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "matching_run",
                reason: "a run without its window or status",
            });
        }
    };
    let status = match status {
        "RUNNING" => AdminSearchFilterMatchingRunStatus::Running,
        "COMPLETED" => AdminSearchFilterMatchingRunStatus::Completed,
        "INTERRUPTED" => AdminSearchFilterMatchingRunStatus::Interrupted,
        _ => {
            return Err(AdminOverviewRowMappingError::Measure {
                field: "matching_run_status",
                reason: "unknown persisted status",
            });
        }
    };
    if failed_filters > filters {
        return Err(AdminOverviewRowMappingError::Measure {
            field: "matching_run_failed_filters",
            reason: "more than the run's saved searches",
        });
    }
    Ok(Some(AdminSearchFilterMatchingRun {
        window_end,
        status,
        filters,
        failed_filters,
    }))
}

pub(crate) fn listing_source_type(
    value: &str,
) -> Result<ListingSourceType, AdminOverviewRowMappingError> {
    value
        .parse()
        .map_err(AdminOverviewRowMappingError::ListingSourceType)
}

pub(crate) fn country(value: &str) -> Result<CountryCode, AdminOverviewRowMappingError> {
    country_from_code(value, ReferenceRelease::CURRENT)
        .map_err(AdminOverviewRowMappingError::Country)
}

pub(crate) fn platform_technology(
    value: &str,
) -> Result<PlatformTechnology, AdminOverviewRowMappingError> {
    PlatformTechnology::try_from(value).map_err(AdminOverviewRowMappingError::PlatformTechnology)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reject_measures_no_aggregate_yields() {
        for value in [-0.5, f64::NAN, f64::INFINITY] {
            assert!(measure("mean", value).is_err(), "{value}");
        }
        assert!(matches!(measure("mean", 0.0), Ok(0.0)));
    }

    #[test]
    fn should_read_a_missing_group_aggregate_as_zero_only_for_an_empty_group() {
        assert!(matches!(group_measure("mean", None, 0), Ok(0.0)));
        assert!(matches!(group_measure("mean", Some(2.5), 3), Ok(2.5)));
        assert!(group_measure("mean", None, 3).is_err());
        assert!(group_measure("mean", Some(2.5), 0).is_err());
        assert!(matches!(group_count("max", None, 0), Ok(0)));
        assert!(matches!(group_count("max", Some(4), 3), Ok(4)));
        assert!(group_count("max", None, 3).is_err());
        assert!(matches!(
            group_percentiles::<2>("percentiles", None, 0),
            Ok([0.0, 0.0])
        ));
        assert!(matches!(
            group_percentiles::<2>("percentiles", Some(vec![1.5, 9.0]), 3),
            Ok([1.5, 9.0])
        ));
        assert!(group_percentiles::<2>("percentiles", None, 3).is_err());
    }

    #[test]
    fn should_reject_windows_where_a_shorter_one_counts_more() {
        assert!(windows("signups", 1, 2, 2).is_ok());
        assert!(windows("signups", 3, 2, 2).is_err());
        assert!(windows("signups", 1, 3, 2).is_err());
        assert!(windows("signups", -1, 2, 2).is_err());
    }

    #[test]
    fn should_reject_percentiles_no_aggregate_yields() {
        for values in [vec![1.0], vec![1.0, 2.0, 3.0], vec![1.0, f64::NAN]] {
            assert!(group_percentiles::<2>("percentiles", Some(values), 3).is_err());
        }
    }
}
