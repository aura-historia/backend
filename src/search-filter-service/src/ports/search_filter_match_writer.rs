use application::error::BoxError;
use search_filter_core::SearchFilterProductListingMatch;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SearchFilterMatchBatchPersistResult {
    pub inserted: usize,
    pub already_exists: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchFilterMatchWriteError {
    #[error("search filter match persistence failed")]
    WriteFailed {
        #[source]
        source: BoxError,
    },
    #[error("persisted search filter match state is invalid")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait SearchFilterMatchWriter: Send {
    async fn insert_for_run(
        &mut self,
        product_matches: &[SearchFilterProductListingMatch],
        window_end: time::OffsetDateTime,
    ) -> Result<SearchFilterMatchBatchPersistResult, SearchFilterMatchWriteError>;
}

pub trait SearchFilterMatchWriterFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl SearchFilterMatchWriter + 'tx;
}
