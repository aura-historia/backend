use application::error::box_error;
use sqlx::PgPool;
use time::Date;
use user_core::user_id::UserId;
use user_service::ports::{UserActivityWriteError, UserActivityWriter};

// One conditional statement that leaves `version` and `updated` alone; the condition keeps a
// late write from moving the day back and skips a day that is already recorded.
const RECORD_ACTIVE_DAY_SQL: &str = r#"
UPDATE users
SET last_active_on = $2
WHERE user_id = $1
  AND (last_active_on IS NULL OR last_active_on < $2)
"#;

#[derive(Debug, Clone)]
pub struct SqlxUserActivityWriter {
    pool: PgPool,
}

impl SqlxUserActivityWriter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait::async_trait]
impl UserActivityWriter for SqlxUserActivityWriter {
    async fn record_active_day(
        &self,
        user_id: UserId,
        day: Date,
    ) -> Result<(), UserActivityWriteError> {
        sqlx::query(RECORD_ACTIVE_DAY_SQL)
            .bind(user_id.into_uuid())
            .bind(day)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|source| UserActivityWriteError::TemporarilyUnavailable {
                source: box_error(source),
            })
    }
}
