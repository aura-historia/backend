use application::error::BoxError;
use async_trait::async_trait;
use domain_primitives::event_id::EventId;
use listing_source_core::ListingSourceId;
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_core::source_listing_id::SourceListingId;
use product_listing_normalization::ProductListingNormalizationInput;
use product_listing_service::ports::{ProductListingRawRevisionId, ProductListingRawStreamId};
use time::OffsetDateTime;

#[derive(Debug, Clone, PartialEq)]
pub struct ProductListingRawRevision {
    /// Original crawler acquisition. Historical captures may have no acquisition evidence.
    pub acquired_at: Option<OffsetDateTime>,
    pub product_listing_raw_revision_id: ProductListingRawRevisionId,
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
    pub revision: u64,
    pub input: ProductListingNormalizationInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductListingRawNormalizationHead {
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
    pub listing_source_id: ListingSourceId,
    pub last_processed_revision: u64,
    pub product_listing_id: Option<ProductListingId>,
    pub source_listing_id: Option<SourceListingId>,
    /// The stream's ListingSource is withdrawn, read under a lock held with the head: its
    /// revisions are refused, so a revision captured before the withdrawal changes no listing.
    pub listing_source_withdrawn: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProductListingRawNormalizationWork {
    pub head: ProductListingRawNormalizationHead,
    /// The exact next revision while the stream head is locked. `None` is an idempotent wake-up.
    pub next_revision: Option<ProductListingRawRevision>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductListingRawNormalizationOutcome {
    Applied,
    NoChange,
    Ignored,
    Rejected,
}

impl ProductListingRawNormalizationOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "APPLIED",
            Self::NoChange => "NO_CHANGE",
            Self::Ignored => "IGNORED",
            Self::Rejected => "REJECTED",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [Self::Applied, Self::NoChange, Self::Ignored, Self::Rejected]
            .into_iter()
            .find(|outcome| outcome.as_str() == code)
    }
}

/// A stream whose head has processed its latest revision, locked so that revision can be
/// normalized again by a newer normalizer (docs/normalization-replay.md#production-reapplication).
#[derive(Debug, Clone, PartialEq)]
pub struct ProductListingRawReapplicationWork {
    pub head: ProductListingRawNormalizationHead,
    /// The latest revision, which the head has already processed.
    pub revision: ProductListingRawRevision,
    /// The outcome recorded by the newest normalizer version that processed the revision.
    pub recorded_outcome: ProductListingRawNormalizationOutcome,
}

/// Scans the next `limit` streams in ID order, so a page costs the same however few qualify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReapplicableProductListingRawStreamPageRequest {
    pub after: Option<ProductListingRawStreamId>,
    pub limit: u32,
    pub listing_source_id: Option<ListingSourceId>,
    pub normalizer_version: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReapplicableProductListingRawStreamPage {
    /// The scanned streams whose latest revision may be reapplied, in ID order.
    pub reapplicable: Vec<ProductListingRawStreamId>,
    /// Scanned streams that would qualify, but another stream bound to the same listing has
    /// processed a revision captured at the same time or later.
    pub superseded: Vec<ProductListingRawStreamId>,
    /// The last scanned stream; `None` when nothing was left to scan.
    pub last_scanned: Option<ProductListingRawStreamId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductListingRawNormalizationCompletion {
    pub product_listing_raw_revision_id: ProductListingRawRevisionId,
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
    pub revision: u64,
    pub normalizer_version: u16,
    pub outcome: ProductListingRawNormalizationOutcome,
    pub product_listing_id: Option<ProductListingId>,
    pub product_listing_event_id: Option<EventId>,
    pub error_code: Option<&'static str>,
    pub next_product_listing_id: Option<ProductListingId>,
    pub next_source_listing_id: Option<SourceListingId>,
}

#[derive(Debug, thiserror::Error)]
pub enum ProductListingRawNormalizationPortError {
    #[error("raw normalization persistence failed")]
    Persistence {
        #[source]
        source: BoxError,
    },
    #[error("raw normalization persisted state is invalid")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
}

/// Locks one raw stream and returns only its immediate next revision.
#[async_trait]
pub trait ProductListingRawNormalizationWriter: Send {
    async fn lock_next(
        &mut self,
        product_listing_raw_stream_id: ProductListingRawStreamId,
    ) -> Result<ProductListingRawNormalizationWork, ProductListingRawNormalizationPortError>;

    async fn complete(
        &mut self,
        completion: ProductListingRawNormalizationCompletion,
    ) -> Result<(), ProductListingRawNormalizationPortError>;

    /// Locks a stream whose head has processed its latest revision, an `UPSERT` that
    /// `normalizer_version` has not normalized yet. `None` when the stream does not qualify.
    async fn lock_reapplication(
        &mut self,
        product_listing_raw_stream_id: ProductListingRawStreamId,
        normalizer_version: u16,
    ) -> Result<Option<ProductListingRawReapplicationWork>, ProductListingRawNormalizationPortError>;

    /// Records the completion of a reapplied revision and the head's binding, without moving the
    /// head, which must still stand at that revision.
    async fn complete_reapplication(
        &mut self,
        completion: ProductListingRawNormalizationCompletion,
    ) -> Result<(), ProductListingRawNormalizationPortError>;

    /// Whether another stream bound to `product_listing_id` has processed a revision captured at
    /// the same time as or later than this stream's processed revision. Reapplying this stream
    /// would then overwrite that newer state with an older one.
    async fn is_superseded(
        &mut self,
        product_listing_raw_stream_id: ProductListingRawStreamId,
        product_listing_id: ProductListingId,
    ) -> Result<bool, ProductListingRawNormalizationPortError>;
}

pub trait ProductListingRawNormalizationWriterFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut Tx,
    ) -> impl ProductListingRawNormalizationWriter + 'tx;
}

/// Reads a possible next revision before the short write transaction. The handler locks and
/// revalidates it before any canonical mutation.
#[async_trait]
pub trait ProductListingRawRevisionReader: Send + Sync {
    async fn find_next_revision(
        &self,
        product_listing_raw_stream_id: ProductListingRawStreamId,
    ) -> Result<Option<ProductListingRawRevision>, ProductListingRawNormalizationPortError>;
}

/// Pages streams whose latest revision may be reapplied, without locking them.
#[async_trait]
pub trait ReapplicableProductListingRawStreamReader: Send + Sync {
    async fn list_reapplicable_streams(
        &self,
        request: ReapplicableProductListingRawStreamPageRequest,
    ) -> Result<ReapplicableProductListingRawStreamPage, ProductListingRawNormalizationPortError>;
}

/// One bounded recovery candidate. It carries only scheduling metadata, never source payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingProductListingRawStream {
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
    pub oldest_pending_at: OffsetDateTime,
}

impl PendingProductListingRawStream {
    pub fn cursor(self) -> PendingProductListingRawStreamCursor {
        PendingProductListingRawStreamCursor {
            oldest_pending_at: self.oldest_pending_at,
            product_listing_raw_stream_id: self.product_listing_raw_stream_id,
        }
    }
}

/// Non-durable keyset position in the stable pending-stream ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingProductListingRawStreamCursor {
    pub oldest_pending_at: OffsetDateTime,
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
}

/// Bounded recovery page request. A missing cursor starts or safely wraps the global traversal;
/// capped streams return through the use-case result for worker-local continuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingProductListingRawStreamPageRequest {
    pub limit: u32,
    pub cursor: Option<PendingProductListingRawStreamCursor>,
}

/// One keyset page of pending streams. No cursor means the global traversal safely wraps on its
/// next run; it does not represent worker-local stream continuations.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingProductListingRawStreamPage {
    pub streams: Vec<PendingProductListingRawStream>,
    pub next_cursor: Option<PendingProductListingRawStreamCursor>,
}

/// Bounded recovery query over oldest-pending time then stream ID.
#[async_trait]
pub trait PendingProductListingRawStreamReader: Send + Sync {
    async fn list_pending_stream_page(
        &self,
        request: PendingProductListingRawStreamPageRequest,
    ) -> Result<PendingProductListingRawStreamPage, ProductListingRawNormalizationPortError>;
}
