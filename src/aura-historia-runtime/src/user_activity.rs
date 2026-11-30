use sqlx::PgPool;
use std::sync::Arc;
use user_postgres::SqlxUserActivityWriter;
use user_service::{
    ports::SystemUserActivityClock,
    use_cases::{RecordUserActivityHandler, RecordUserActivityUseCase},
};

/// One recorder per process: it remembers which users it recorded today, so every transport of
/// the process must share it.
pub(super) fn compose(pool: &PgPool) -> Arc<dyn RecordUserActivityUseCase> {
    Arc::new(RecordUserActivityHandler::new(
        SqlxUserActivityWriter::new(pool.clone()),
        SystemUserActivityClock,
    ))
}
