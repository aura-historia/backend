//! Maps stored aggregates into overview values, failing closed on values no valid state yields.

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
}

pub(crate) fn count(field: &'static str, value: i64) -> Result<u64, AdminOverviewRowMappingError> {
    u64::try_from(value).map_err(|source| AdminOverviewRowMappingError::Count { field, source })
}
