//! The shared opening of a stored-calculation refresh: the admin overviews read aggregates
//! that a scheduled refresh stores, so a dashboard request never scans whole tables.

use std::time::Duration;

const RAISE_TIMEOUTS_SQL: &str =
    "SELECT set_config('statement_timeout', $1, true), set_config('lock_timeout', $1, true)";

/// How a refresh of one stored calculation serializes with concurrent ones and decides whether
/// its stored calculation is still current.
pub(crate) struct StoredCalculation {
    /// The transaction's statement and lock timeout, so a refresh can wait for a concurrent one
    /// to finish instead of failing, and its aggregate is not cut off at the pool's bound.
    pub(crate) timeout: &'static str,
    /// Takes a lock that serializes refreshes without blocking readers: a refresh that waited
    /// for another one finds its calculation current and stores nothing.
    pub(crate) serialize_refreshes_sql: &'static str,
    /// Whether the stored calculation is younger than `$1` seconds, by the database clock that
    /// also wrote it.
    pub(crate) current_sql: &'static str,
}

impl StoredCalculation {
    /// Raises the transaction's timeouts, waits for concurrent refreshes and returns whether the
    /// stored calculation is younger than `max_age`, so the caller can skip recalculating.
    pub(crate) async fn begin_refresh(
        &self,
        connection: &mut sqlx::PgConnection,
        max_age: Duration,
    ) -> Result<bool, sqlx::Error> {
        begin_serialized(connection, self.timeout, self.serialize_refreshes_sql).await?;
        sqlx::query_scalar(self.current_sql)
            .bind(max_age.as_secs_f64())
            .fetch_one(&mut *connection)
            .await
    }
}

/// Raises the transaction's statement and lock timeouts to `timeout`, then takes the lock of
/// `serialize_sql`, so a calculation can wait for a concurrent one instead of failing.
pub(crate) async fn begin_serialized(
    connection: &mut sqlx::PgConnection,
    timeout: &'static str,
    serialize_sql: &'static str,
) -> Result<(), sqlx::Error> {
    sqlx::query(RAISE_TIMEOUTS_SQL)
        .bind(timeout)
        .execute(&mut *connection)
        .await?;
    sqlx::query(serialize_sql).execute(&mut *connection).await?;
    Ok(())
}
