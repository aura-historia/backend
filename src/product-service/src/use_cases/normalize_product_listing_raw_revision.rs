use crate::normalization_diagnostics::{
    BUILD_GIT_SHA, NormalizationUnsolvedEventContext, log_normalization_unsolved,
};
use crate::ports::{
    NormalizationDiagnosticCase, NormalizationDiagnosticCaseId,
    NormalizationDiagnosticCasePortError, NormalizationDiagnosticCaseWriter,
    NormalizationDiagnosticCaseWriterFactory, NormalizationDiagnosticEntryPoint,
    NormalizationDiagnosticOutcome, NormalizationDiagnosticProvenance,
    PendingProductListingRawStreamCursor, PendingProductListingRawStreamPageRequest,
    PendingProductListingRawStreamReader, ProductListingRawNormalizationCompletion,
    ProductListingRawNormalizationHead, ProductListingRawNormalizationOutcome,
    ProductListingRawNormalizationPortError, ProductListingRawNormalizationWriter,
    ProductListingRawNormalizationWriterFactory, ProductListingRawRevisionReader,
};
use application::patch_field::PatchField;
use application::transaction::{Transaction, TransactionError, UnitOfWork};
use domain_primitives::change_outcome::ChangeOutcome;
use indexmap::IndexSet;
use product_listing_core::{
    product_listing_id::ProductListingKey, source_listing_id::SourceListingId,
};
use product_listing_normalization::error::NormalizationFailureScope;
use product_listing_normalization::shipping::ShippingQuickCheck;
use product_listing_normalization::{
    ListingAvailabilityQuickCheck, NORMALIZATION_DIAGNOSTICS_VERSION, NormalizationField,
    NormalizationIssue, NormalizationIssueDetails, NormalizationIssueHandling,
    NormalizationIssueReason, PRODUCT_LISTING_RAW_VALUES_SCHEMA_VERSION,
    ProductListingNormalizationInput, ProductListingRawValuesNormalizationError,
    ProductListingRawValuesNormalizationOutcome, ProductListingRawValuesNormalizer,
    ProductListingRawValuesPatch, ProductListingRawValuesResolved,
};
use product_listing_service::canonical_product_listing_write::{
    CanonicalProductListingNonAuctionUpsert, CanonicalProductListingWriteError,
    CanonicalProductListingWriter,
};
use product_listing_service::crawler_shipping::{
    ApplyCrawlerShippingUseCase, CrawlerShippingObservation,
};
use product_listing_service::ports::{
    ProductListingEventAppenderFactory, ProductListingRawRevisionId, ProductListingRawStreamId,
    ProductListingRepositoryFactory,
};
use std::time::Instant;
use time::OffsetDateTime;

mod reapply;

pub use reapply::{
    CompletedRawRevisionReapplication, ProductListingChanges, RawRevisionReapplication,
    RawRevisionReapplicationMode, RawRevisionReapplicationSkip, ReappliedProductListingRawStream,
    ReapplyProductListingRawRevisionsCommand, ReapplyProductListingRawRevisionsPage,
    ReapplyProductListingRawRevisionsUseCase,
};

pub const NORMALIZER_VERSION: u16 =
    product_listing_normalization::PRODUCT_LISTING_RAW_VALUES_NORMALIZER_VERSION;

const SOURCE_LISTING_ID_MISMATCH: &str = "SOURCE_LISTING_ID_MISMATCH";
const CANONICAL_PRODUCT_LISTING_INVALID: &str = "CANONICAL_PRODUCT_LISTING_INVALID";
const PRODUCT_LISTING_TAKEN_DOWN: &str = "PRODUCT_LISTING_TAKEN_DOWN";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormalizeProductListingRawRevisionMode {
    /// CDC wake-up metadata. The handler drains from the stream head and never trusts delivery order.
    RawRevision {
        product_listing_raw_stream_id: ProductListingRawStreamId,
        product_listing_raw_revision_id: ProductListingRawRevisionId,
        revision: u64,
    },
    /// Starts a bounded reconciliation traversal from its oldest pending stream.
    Reconcile,
    /// Continues a bounded reconciliation traversal from a result cursor. A result without a
    /// cursor has reached the end and the next run should use `Reconcile` to wrap safely.
    ReconcileFromCursor {
        pending_stream_cursor: PendingProductListingRawStreamCursor,
    },
    /// Drains one worker-local recovery continuation without reading or moving the page cursor.
    ReconcileContinuation {
        product_listing_raw_stream_id: ProductListingRawStreamId,
    },
}

/// A wake-up is scoped to one stream; reconciliation uses the same handler and drains streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizeProductListingRawRevisionCommand {
    pub mode: NormalizeProductListingRawRevisionMode,
    pub max_revisions_per_stream: u32,
    pub pending_stream_limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedRawRevisionResult {
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
    pub revision: u64,
    pub outcome: ProductListingRawNormalizationOutcome,
}

/// A reconciliation stream that remains pending after a retryable failure. The error keeps its
/// cause for the boundary that records the failure.
#[derive(Debug)]
pub struct ProductListingRawNormalizationStreamFailure {
    pub product_listing_raw_stream_id: ProductListingRawStreamId,
    pub error: NormalizeProductListingRawRevisionError,
}

#[derive(Debug, Default)]
pub struct NormalizeProductListingRawRevisionResult {
    pub revisions: Vec<NormalizedRawRevisionResult>,
    /// Per-stream reconciliation failures.
    pub stream_failures: Vec<ProductListingRawNormalizationStreamFailure>,
    /// Present for bounded reconciliation only; it is the scanned page, not an unbounded count.
    pub pending_stream_page_count: Option<usize>,
    /// Age of the oldest stream in the bounded reconciliation page.
    pub oldest_pending_age_seconds: Option<u64>,
    /// Non-durable cursor for the next reconciliation page. `None` safely resets the traversal.
    pub next_pending_stream_cursor: Option<PendingProductListingRawStreamCursor>,
    /// Streams needing another bounded drain after a clean capped turn. The queue consumer
    /// retains the wake-up until progress is fully drained.
    pub continuation_stream_ids: Vec<ProductListingRawStreamId>,
}

#[derive(Debug, thiserror::Error)]
pub enum NormalizeProductListingRawRevisionError {
    #[error("normalization work limit must be greater than zero")]
    InvalidLimit,
    #[error("failed to read pending raw product listing streams")]
    PendingStreamReadFailed {
        #[source]
        source: ProductListingRawNormalizationPortError,
    },
    #[error("failed to begin raw product listing normalization transaction")]
    BeginTransactionFailed {
        #[source]
        source: TransactionError,
    },
    #[error("raw product listing normalization storage failed")]
    PersistenceFailed {
        #[source]
        source: ProductListingRawNormalizationPortError,
    },
    #[error("raw product listing normalization stored state is invalid")]
    InvalidPersistedState {
        #[source]
        source: ProductListingRawNormalizationPortError,
    },
    #[error("raw product listing schema version is unsupported")]
    UnsupportedStoredSchemaVersion,
    #[error("raw product listing normalizer configuration is invalid")]
    NormalizationConfigurationFailed {
        #[source]
        source: ProductListingRawValuesNormalizationError,
    },
    #[error("raw product listing normalization failed")]
    CanonicalWriteFailed {
        #[source]
        source: CanonicalProductListingWriteError,
    },
    #[error("failed to commit raw product listing normalization transaction")]
    CommitTransactionFailed {
        #[source]
        source: TransactionError,
    },
    #[error("failed to record raw product listing normalization diagnostic case")]
    DiagnosticCaseRecordFailed {
        #[source]
        source: NormalizationDiagnosticCasePortError,
    },
    #[error("failed to read the canonical product listing")]
    ListingReadFailed {
        #[source]
        source: product_listing_service::ports::ProductListingRepositoryError,
    },
}

#[derive(Debug)]
struct StreamDrainResult {
    revisions: Vec<NormalizedRawRevisionResult>,
    error: Option<NormalizeProductListingRawRevisionError>,
}

impl StreamDrainResult {
    fn completed(revisions: Vec<NormalizedRawRevisionResult>) -> Self {
        Self {
            revisions,
            error: None,
        }
    }

    fn failed(
        revisions: Vec<NormalizedRawRevisionResult>,
        error: NormalizeProductListingRawRevisionError,
    ) -> Self {
        Self {
            revisions,
            error: Some(error),
        }
    }

    fn requires_continuation(&self, max_revisions: u32) -> bool {
        self.error.is_none() && u32::try_from(self.revisions.len()) == Ok(max_revisions)
    }
}

#[async_trait::async_trait]
pub trait NormalizeProductListingRawRevisionUseCase: Send + Sync {
    async fn execute(
        &self,
        command: NormalizeProductListingRawRevisionCommand,
    ) -> Result<NormalizeProductListingRawRevisionResult, NormalizeProductListingRawRevisionError>;
}

/// Raw-values evaluation input and diagnostics for one revision.
struct EvaluatedRevision {
    normalized: ProductListingRawValuesNormalizationOutcome,
    issues: Vec<NormalizationIssue>,
}

/// An evaluation that cannot complete its revision. `issues` is present for a system failure of
/// the evaluator, which is recorded as a diagnostic case on its own.
struct EvaluationFailure {
    error: NormalizeProductListingRawRevisionError,
    issues: Option<Vec<NormalizationIssue>>,
}

/// A completion applied inside the head's transaction, with what follows its commit.
struct CompletedRevision {
    completion: ProductListingRawNormalizationCompletion,
    after_commit: AfterCommit,
}

/// The effects of a completion that only a committed transaction may produce.
struct AfterCommit {
    issues: Vec<NormalizationIssue>,
    diagnostic: Option<RevisionDiagnostic>,
    shipping_observation: Option<CrawlerShippingObservation>,
}

impl AfterCommit {
    /// Crawler shipping imports a revision once, keyed by its raw revision: a second import of
    /// the same revision conflicts or is out of order, so a reapplied revision imports nothing.
    fn without_crawler_shipping(self) -> Self {
        Self {
            shipping_observation: None,
            ..self
        }
    }
}

/// Composition without durable diagnostic cases. Events are still emitted; production
/// composition supplies a case writer so every unsolved input enters the replay corpus.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoNormalizationDiagnosticCases;

struct NoNormalizationDiagnosticCaseWriter;

#[async_trait::async_trait]
impl NormalizationDiagnosticCaseWriter for NoNormalizationDiagnosticCaseWriter {
    async fn record(
        &mut self,
        case: NormalizationDiagnosticCase,
    ) -> Result<NormalizationDiagnosticCaseId, NormalizationDiagnosticCasePortError> {
        Ok(case.case_id())
    }
}

impl<Tx> NormalizationDiagnosticCaseWriterFactory<Tx> for NoNormalizationDiagnosticCases {
    fn in_transaction<'tx>(
        &'tx self,
        _tx: &'tx mut Tx,
    ) -> impl NormalizationDiagnosticCaseWriter + 'tx {
        NoNormalizationDiagnosticCaseWriter
    }
}

pub struct NormalizeProductListingRawRevisionHandler<
    U,
    W,
    R,
    E,
    P,
    D = NoNormalizationDiagnosticCases,
> {
    crawler_shipping: Option<std::sync::Arc<dyn ApplyCrawlerShippingUseCase>>,
    unit_of_work: U,
    raw_normalizations: W,
    products: R,
    events: E,
    pending_streams: P,
    diagnostic_cases: Option<D>,
    normalizer: ProductListingRawValuesNormalizer,
}

impl<U, W, R, E, P> NormalizeProductListingRawRevisionHandler<U, W, R, E, P> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        unit_of_work: U,
        raw_normalizations: W,
        products: R,
        events: E,
        pending_streams: P,
    ) -> Self {
        Self {
            crawler_shipping: None,
            unit_of_work,
            raw_normalizations,
            products,
            events,
            pending_streams,
            diagnostic_cases: None,
            normalizer: ProductListingRawValuesNormalizer::new(),
        }
    }
}

impl<U, W, R, E, P, D> NormalizeProductListingRawRevisionHandler<U, W, R, E, P, D> {
    /// Records unsolved inputs in the replay corpus inside the completion transaction.
    pub fn with_diagnostic_cases<D2>(
        self,
        diagnostic_cases: D2,
    ) -> NormalizeProductListingRawRevisionHandler<U, W, R, E, P, D2> {
        NormalizeProductListingRawRevisionHandler {
            crawler_shipping: self.crawler_shipping,
            unit_of_work: self.unit_of_work,
            raw_normalizations: self.raw_normalizations,
            products: self.products,
            events: self.events,
            pending_streams: self.pending_streams,
            diagnostic_cases: Some(diagnostic_cases),
            normalizer: self.normalizer,
        }
    }

    pub fn with_crawler_shipping(
        mut self,
        shipping: std::sync::Arc<dyn ApplyCrawlerShippingUseCase>,
    ) -> Self {
        self.crawler_shipping = Some(shipping);
        self
    }
}

impl<U, W, R, E, P, D> NormalizeProductListingRawRevisionHandler<U, W, R, E, P, D>
where
    U: UnitOfWork,
    W: ProductListingRawNormalizationWriterFactory<U::Tx>,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    D: NormalizationDiagnosticCaseWriterFactory<U::Tx>,
{
    async fn drain_stream(
        &self,
        product_listing_raw_stream_id: ProductListingRawStreamId,
        max_revisions: u32,
    ) -> StreamDrainResult
    where
        P: ProductListingRawRevisionReader,
    {
        let mut results = Vec::new();
        for _ in 0..max_revisions {
            let candidate = match self
                .pending_streams
                .find_next_revision(product_listing_raw_stream_id)
                .await
            {
                Ok(candidate) => candidate,
                Err(error) => return StreamDrainResult::failed(results, map_port_error(error)),
            };
            let Some(candidate) = candidate else {
                return StreamDrainResult::completed(results);
            };
            let evaluated = match self.evaluate(&candidate) {
                Ok(evaluated) => evaluated,
                Err(failure) => {
                    return StreamDrainResult::failed(
                        results,
                        self.record_evaluation_failure(&candidate, failure).await,
                    );
                }
            };
            let mut tx = match self.unit_of_work.begin().await {
                Ok(tx) => tx,
                Err(source) => {
                    return StreamDrainResult::failed(
                        results,
                        NormalizeProductListingRawRevisionError::BeginTransactionFailed { source },
                    );
                }
            };
            let work = match self
                .raw_normalizations
                .in_transaction(&mut tx)
                .lock_next(product_listing_raw_stream_id)
                .await
            {
                Ok(work) => work,
                Err(error) => return StreamDrainResult::failed(results, map_port_error(error)),
            };
            let Some(revision) = work.next_revision else {
                return StreamDrainResult::completed(results);
            };
            if revision.product_listing_raw_revision_id != candidate.product_listing_raw_revision_id
                || revision.revision != candidate.revision
            {
                continue;
            }
            let completed = match self
                .complete_revision(&mut tx, work.head, &candidate, evaluated)
                .await
            {
                Ok(completed) => completed,
                Err(error) => return StreamDrainResult::failed(results, error),
            };
            let CompletedRevision {
                completion,
                after_commit,
            } = completed;
            let result = NormalizedRawRevisionResult {
                product_listing_raw_stream_id,
                revision: completion.revision,
                outcome: completion.outcome,
            };
            if let Err(error) = self
                .raw_normalizations
                .in_transaction(&mut tx)
                .complete(completion)
                .await
            {
                return StreamDrainResult::failed(results, map_port_error(error));
            }
            if let Err(source) = tx.commit().await {
                return StreamDrainResult::failed(
                    results,
                    NormalizeProductListingRawRevisionError::CommitTransactionFailed { source },
                );
            }
            self.finish_committed(after_commit).await;
            results.push(result);
        }
        StreamDrainResult::completed(results)
    }

    /// Evaluates a stored revision. A system failure of the evaluator keeps its issues so they
    /// can be recorded outside any transaction that holds the stream head.
    fn evaluate(
        &self,
        candidate: &crate::ports::ProductListingRawRevision,
    ) -> Result<EvaluatedRevision, EvaluationFailure> {
        validate_stored_schema(&candidate.input).map_err(|error| EvaluationFailure {
            error,
            issues: None,
        })?;
        let evaluation = self.normalizer.evaluate(&candidate.input);
        let issues = evaluation.report.into_issues();
        match require_terminal_normalization_outcome(evaluation.outcome) {
            Ok(normalized) => Ok(EvaluatedRevision { normalized, issues }),
            Err(error) => Err(EvaluationFailure {
                error,
                issues: Some(issues),
            }),
        }
    }

    /// No completion owns a system failure: record it on its own so the diagnosis survives, then
    /// fail the stream for operational retry. Call it while no transaction holds the head.
    async fn record_evaluation_failure(
        &self,
        candidate: &crate::ports::ProductListingRawRevision,
        failure: EvaluationFailure,
    ) -> NormalizeProductListingRawRevisionError {
        let Some(issues) = failure.issues else {
            return failure.error;
        };
        match self.record_system_failure(candidate, &issues).await {
            Ok(()) => failure.error,
            Err(record_error) => record_error,
        }
    }

    /// Applies an evaluated revision to the canonical listing and records its diagnostic case
    /// inside the transaction that holds the stream head, which must stand at `revision`. The
    /// caller persists the completion.
    async fn complete_revision(
        &self,
        tx: &mut U::Tx,
        head: ProductListingRawNormalizationHead,
        revision: &crate::ports::ProductListingRawRevision,
        evaluated: EvaluatedRevision,
    ) -> Result<CompletedRevision, NormalizeProductListingRawRevisionError> {
        let head_listing_source_id = head.listing_source_id;
        let mut shipping_observation = None;
        let completion = self
            .complete_work_in_transaction(
                tx,
                head,
                revision,
                &evaluated.normalized,
                &mut shipping_observation,
            )
            .await?;
        let result = NormalizedRawRevisionResult {
            product_listing_raw_stream_id: completion.product_listing_raw_stream_id,
            revision: completion.revision,
            outcome: completion.outcome,
        };
        let issues = with_completion_issues(evaluated.issues, completion.error_code);
        let diagnostic = self
            .record_terminal_case(tx, revision, &head_listing_source_id, &result, &issues)
            .await?;
        Ok(CompletedRevision {
            completion,
            after_commit: AfterCommit {
                issues,
                diagnostic,
                shipping_observation,
            },
        })
    }

    /// What follows a committed completion: its diagnostic events, then crawler shipping.
    async fn finish_committed(&self, after_commit: AfterCommit) {
        // Events describe committed handling; an uncommitted attempt is retried and logged
        // by the evaluation that commits.
        if let Some(diagnostic) = after_commit.diagnostic {
            diagnostic.log(&after_commit.issues);
        }
        // Shipping is optional and commits independently after the catalog and raw progress.
        // Its command keeps the version from that transaction, even after a lost response.
        if let (Some(shipping), Some(observation)) =
            (&self.crawler_shipping, after_commit.shipping_observation)
        {
            let raw_revision_id = observation.raw_revision_id;
            // Application failures after commit are operational, not heuristic misses.
            match shipping.execute(observation).await {
                Ok(outcome) => {
                    tracing::info!(%raw_revision_id, outcome, "crawler shipping normalization finished");
                }
                Err(error) => {
                    tracing::error!(
                        %raw_revision_id,
                        error_code = error.diagnostic_code(),
                        "crawler shipping application failed after normalization commit"
                    );
                }
            }
        }
    }

    async fn complete_work_in_transaction(
        &self,
        tx: &mut U::Tx,
        head: ProductListingRawNormalizationHead,
        revision: &crate::ports::ProductListingRawRevision,
        normalized: &ProductListingRawValuesNormalizationOutcome,
        shipping_observation: &mut Option<CrawlerShippingObservation>,
    ) -> Result<ProductListingRawNormalizationCompletion, NormalizeProductListingRawRevisionError>
    {
        let observed_source_listing_id = match normalized {
            ProductListingRawValuesNormalizationOutcome::Resolved(resolved) => {
                Some(&resolved.source_listing_id)
            }
            ProductListingRawValuesNormalizationOutcome::Delete { source_listing_id } => {
                source_listing_id.as_ref()
            }
            ProductListingRawValuesNormalizationOutcome::Invalid(_) => None,
        };
        if head.listing_source_withdrawn {
            return Ok(completion(
                &head,
                revision,
                ProductListingRawNormalizationOutcome::Ignored,
                None,
                None,
                None,
            ));
        }
        if let (Some(bound), Some(observed)) = (&head.source_listing_id, observed_source_listing_id)
            && bound != observed
        {
            return Ok(completion(
                &head,
                revision,
                ProductListingRawNormalizationOutcome::Rejected,
                None,
                None,
                Some(SOURCE_LISTING_ID_MISMATCH),
            ));
        }
        match normalized {
            ProductListingRawValuesNormalizationOutcome::Invalid(error) => Ok(completion(
                &head,
                revision,
                ProductListingRawNormalizationOutcome::Rejected,
                None,
                None,
                Some(normalization_error_code(error)),
            )),
            ProductListingRawValuesNormalizationOutcome::Delete { source_listing_id } => {
                self.complete_delete(tx, &head, revision, source_listing_id.as_ref())
                    .await
            }
            ProductListingRawValuesNormalizationOutcome::Resolved(resolved) => {
                self.complete_upsert(tx, &head, revision, resolved, shipping_observation)
                    .await
            }
        }
    }

    async fn complete_upsert(
        &self,
        tx: &mut U::Tx,
        head: &ProductListingRawNormalizationHead,
        revision: &crate::ports::ProductListingRawRevision,
        resolved: &ProductListingRawValuesResolved,
        shipping_observation: &mut Option<CrawlerShippingObservation>,
    ) -> Result<ProductListingRawNormalizationCompletion, NormalizeProductListingRawRevisionError>
    {
        let command = canonical_upsert(head.listing_source_id, resolved);
        let write = match CanonicalProductListingWriter::upsert_non_auction_in_transaction(
            tx,
            &self.products,
            &self.events,
            head.product_listing_id,
            command,
        )
        .await
        {
            Ok(write) => write,
            Err(CanonicalProductListingWriteError::InvalidInput { .. }) => {
                return Ok(completion(
                    head,
                    revision,
                    ProductListingRawNormalizationOutcome::Rejected,
                    None,
                    None,
                    Some(CANONICAL_PRODUCT_LISTING_INVALID),
                ));
            }
            // A taken-down listing stays withdrawn whatever its provider keeps publishing; the
            // revision is no input error, so it records no diagnostic and is never retried.
            Err(CanonicalProductListingWriteError::ListingTakenDown) => {
                return Ok(completion(
                    head,
                    revision,
                    ProductListingRawNormalizationOutcome::Ignored,
                    None,
                    None,
                    Some(PRODUCT_LISTING_TAKEN_DOWN),
                ));
            }
            Err(source) => {
                return Err(
                    NormalizeProductListingRawRevisionError::CanonicalWriteFailed { source },
                );
            }
        };
        let mut completion = completion(
            head,
            revision,
            if write.outcome == ChangeOutcome::Changed {
                ProductListingRawNormalizationOutcome::Applied
            } else {
                ProductListingRawNormalizationOutcome::NoChange
            },
            Some(write.product_listing_id),
            write.product_listing_event_id,
            None,
        );
        completion.next_product_listing_id = Some(write.product_listing_id);
        completion.next_source_listing_id = Some(resolved.source_listing_id.clone());
        if let ShippingQuickCheck::Resolved(assertions) = &resolved.shipping {
            *shipping_observation = Some(CrawlerShippingObservation {
                raw_revision_id: revision.product_listing_raw_revision_id,
                product_key: ProductListingKey::new(
                    head.listing_source_id,
                    resolved.source_listing_id.clone(),
                ),
                expected_version: write.version,
                acquired_at: revision.acquired_at,
                assertions: assertions.clone(),
            });
        }
        Ok(completion)
    }

    async fn complete_delete(
        &self,
        tx: &mut U::Tx,
        head: &ProductListingRawNormalizationHead,
        revision: &crate::ports::ProductListingRawRevision,
        source_listing_id: Option<&SourceListingId>,
    ) -> Result<ProductListingRawNormalizationCompletion, NormalizeProductListingRawRevisionError>
    {
        let ignored = || {
            completion(
                head,
                revision,
                ProductListingRawNormalizationOutcome::Ignored,
                None,
                None,
                None,
            )
        };
        let Some(source_listing_id) = source_listing_id.or(head.source_listing_id.as_ref()) else {
            return Ok(ignored());
        };
        let key = ProductListingKey::new(head.listing_source_id, source_listing_id.clone());
        let write = match CanonicalProductListingWriter::withdraw_in_transaction(
            tx,
            &self.products,
            &self.events,
            head.product_listing_id,
            &key,
        )
        .await
        {
            Ok(write) => write,
            Err(CanonicalProductListingWriteError::InvalidInput { .. }) => {
                return Ok(completion(
                    head,
                    revision,
                    ProductListingRawNormalizationOutcome::Rejected,
                    None,
                    None,
                    Some(CANONICAL_PRODUCT_LISTING_INVALID),
                ));
            }
            Err(source) => {
                return Err(
                    NormalizeProductListingRawRevisionError::CanonicalWriteFailed { source },
                );
            }
        };
        let Some(write) = write else {
            return Ok(ignored());
        };
        let mut completion = completion(
            head,
            revision,
            if write.outcome == ChangeOutcome::Changed {
                ProductListingRawNormalizationOutcome::Applied
            } else {
                ProductListingRawNormalizationOutcome::NoChange
            },
            Some(write.product_listing_id),
            write.product_listing_event_id,
            None,
        );
        completion.next_product_listing_id = Some(write.product_listing_id);
        completion.next_source_listing_id = Some(source_listing_id.clone());
        Ok(completion)
    }
}

impl<U, W, R, E, P, D> NormalizeProductListingRawRevisionHandler<U, W, R, E, P, D>
where
    U: UnitOfWork,
    W: ProductListingRawNormalizationWriterFactory<U::Tx>,
    D: NormalizationDiagnosticCaseWriterFactory<U::Tx>,
{
    async fn record_terminal_case(
        &self,
        tx: &mut U::Tx,
        candidate: &crate::ports::ProductListingRawRevision,
        listing_source_id: &listing_source_core::ListingSourceId,
        result: &NormalizedRawRevisionResult,
        issues: &[NormalizationIssue],
    ) -> Result<Option<RevisionDiagnostic>, NormalizeProductListingRawRevisionError> {
        if issues.is_empty() {
            return Ok(None);
        }
        let outcome = match result.outcome {
            ProductListingRawNormalizationOutcome::Applied => {
                NormalizationDiagnosticOutcome::Applied
            }
            ProductListingRawNormalizationOutcome::NoChange => {
                NormalizationDiagnosticOutcome::NoChange
            }
            ProductListingRawNormalizationOutcome::Ignored
            | ProductListingRawNormalizationOutcome::Rejected => {
                NormalizationDiagnosticOutcome::Rejected
            }
        };
        let case = raw_revision_case(candidate, *listing_source_id, outcome, issues)?;
        self.record(tx, case, candidate).await.map(Some)
    }

    async fn record_system_failure(
        &self,
        candidate: &crate::ports::ProductListingRawRevision,
        issues: &[NormalizationIssue],
    ) -> Result<(), NormalizeProductListingRawRevisionError> {
        let mut tx = self.unit_of_work.begin().await.map_err(|source| {
            NormalizeProductListingRawRevisionError::BeginTransactionFailed { source }
        })?;
        // The stream head names the owning ListingSource; it is locked only for this record.
        let listing_source_id = self
            .raw_normalizations
            .in_transaction(&mut tx)
            .lock_next(candidate.product_listing_raw_stream_id)
            .await
            .map_err(map_port_error)?
            .head
            .listing_source_id;
        let case = raw_revision_case(
            candidate,
            listing_source_id,
            NormalizationDiagnosticOutcome::SystemFailure,
            issues,
        )?;
        let diagnostic = self.record(&mut tx, case, candidate).await?;
        tx.commit().await.map_err(|source| {
            NormalizeProductListingRawRevisionError::CommitTransactionFailed { source }
        })?;
        diagnostic.log(issues);
        Ok(())
    }

    async fn record(
        &self,
        tx: &mut U::Tx,
        case: NormalizationDiagnosticCase,
        candidate: &crate::ports::ProductListingRawRevision,
    ) -> Result<RevisionDiagnostic, NormalizeProductListingRawRevisionError> {
        let input_sha256 = case.input_sha256;
        let outcome = case.outcome;
        let listing_source_id = case.listing_source_id;
        let (case_id, evidence_recorded) = match &self.diagnostic_cases {
            Some(cases) => (
                cases
                    .in_transaction(tx)
                    .record(case)
                    .await
                    .map_err(|source| {
                        NormalizeProductListingRawRevisionError::DiagnosticCaseRecordFailed {
                            source,
                        }
                    })?,
                true,
            ),
            None => (case.case_id(), false),
        };
        Ok(RevisionDiagnostic {
            case_id,
            input_sha256,
            outcome,
            listing_source_id,
            product_listing_raw_stream_id: candidate.product_listing_raw_stream_id,
            product_listing_raw_revision_id: candidate.product_listing_raw_revision_id,
            revision: candidate.revision,
            evidence_recorded,
        })
    }
}

/// Committed diagnostic references for one revision's events.
struct RevisionDiagnostic {
    case_id: NormalizationDiagnosticCaseId,
    input_sha256: [u8; 32],
    outcome: NormalizationDiagnosticOutcome,
    listing_source_id: listing_source_core::ListingSourceId,
    product_listing_raw_stream_id: ProductListingRawStreamId,
    product_listing_raw_revision_id: ProductListingRawRevisionId,
    revision: u64,
    evidence_recorded: bool,
}

impl RevisionDiagnostic {
    fn log(&self, issues: &[NormalizationIssue]) {
        log_normalization_unsolved(
            &NormalizationUnsolvedEventContext {
                case_id: self.case_id,
                input_sha256: &self.input_sha256,
                entry_point: NormalizationDiagnosticEntryPoint::RawValuesNormalizationV1,
                outcome: self.outcome,
                evaluator_version: NORMALIZER_VERSION,
                listing_source_id: self.listing_source_id.to_string(),
                product_listing_raw_stream_id: self.product_listing_raw_stream_id.to_string(),
                product_listing_raw_revision_id: self.product_listing_raw_revision_id.to_string(),
                revision: self.revision,
                evidence_recorded: self.evidence_recorded,
            },
            issues,
        );
    }
}

fn raw_revision_case(
    candidate: &crate::ports::ProductListingRawRevision,
    listing_source_id: listing_source_core::ListingSourceId,
    outcome: NormalizationDiagnosticOutcome,
    issues: &[NormalizationIssue],
) -> Result<NormalizationDiagnosticCase, NormalizeProductListingRawRevisionError> {
    Ok(NormalizationDiagnosticCase {
        entry_point: NormalizationDiagnosticEntryPoint::RawValuesNormalizationV1,
        input_sha256: input_sha256(&candidate.input)?,
        listing_source_id,
        product_listing_raw_revision_id: candidate.product_listing_raw_revision_id,
        outcome,
        issues: issues.to_vec(),
        provenance: NormalizationDiagnosticProvenance {
            diagnostics_version: NORMALIZATION_DIAGNOSTICS_VERSION,
            evaluator_version: NORMALIZER_VERSION,
            build: BUILD_GIT_SHA.to_owned(),
        },
    })
}

fn input_sha256(
    input: &ProductListingNormalizationInput,
) -> Result<[u8; 32], NormalizeProductListingRawRevisionError> {
    input.hash().map(|hash| *hash.as_bytes()).map_err(|error| {
        NormalizeProductListingRawRevisionError::DiagnosticCaseRecordFailed {
            source: NormalizationDiagnosticCasePortError::InvalidPersistedState {
                source: application::error::box_error(error),
            },
        }
    })
}

/// Completion rejections outside the pure evaluator are deterministic validation failures at this
/// entry point and use the same diagnostics.
fn with_completion_issues(
    mut issues: Vec<NormalizationIssue>,
    error_code: Option<&'static str>,
) -> Vec<NormalizationIssue> {
    let issue = |field, reason| {
        NormalizationIssue::field(
            field,
            reason,
            NormalizationIssueHandling::RejectedInput,
            NormalizationIssueDetails::None,
        )
    };
    match error_code {
        Some(SOURCE_LISTING_ID_MISMATCH) => issues.push(issue(
            NormalizationField::SourceListingId,
            NormalizationIssueReason::SourceListingIdBindingMismatch,
        )),
        Some(CANONICAL_PRODUCT_LISTING_INVALID) => issues.push(issue(
            NormalizationField::RawValues,
            NormalizationIssueReason::CanonicalListingInvalid,
        )),
        _ => {}
    }
    issues
}

impl<U, W, R, E, P, D> NormalizeProductListingRawRevisionHandler<U, W, R, E, P, D>
where
    U: UnitOfWork,
    W: ProductListingRawNormalizationWriterFactory<U::Tx>,
    R: ProductListingRepositoryFactory<U::Tx>,
    E: ProductListingEventAppenderFactory<U::Tx>,
    P: PendingProductListingRawStreamReader + ProductListingRawRevisionReader,
    D: NormalizationDiagnosticCaseWriterFactory<U::Tx>,
{
    async fn execute_inner(
        &self,
        command: NormalizeProductListingRawRevisionCommand,
    ) -> Result<NormalizeProductListingRawRevisionResult, NormalizeProductListingRawRevisionError>
    {
        if command.max_revisions_per_stream == 0 || command.pending_stream_limit == 0 {
            return Err(NormalizeProductListingRawRevisionError::InvalidLimit);
        }
        let max_revisions_per_stream = command.max_revisions_per_stream;
        let pending_stream_limit = command.pending_stream_limit;
        let cursor = match command.mode {
            NormalizeProductListingRawRevisionMode::RawRevision {
                product_listing_raw_stream_id,
                product_listing_raw_revision_id: _,
                revision: _,
            } => {
                let drain = self
                    .drain_stream(product_listing_raw_stream_id, max_revisions_per_stream)
                    .await;
                let requires_continuation = drain.requires_continuation(max_revisions_per_stream);
                let StreamDrainResult { revisions, error } = drain;
                if let Some(error) = error {
                    return Err(error);
                }
                return Ok(NormalizeProductListingRawRevisionResult {
                    revisions,
                    stream_failures: Vec::new(),
                    pending_stream_page_count: None,
                    oldest_pending_age_seconds: None,
                    next_pending_stream_cursor: None,
                    continuation_stream_ids: if requires_continuation {
                        vec![product_listing_raw_stream_id]
                    } else {
                        Vec::new()
                    },
                });
            }
            NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                product_listing_raw_stream_id,
            } => {
                let drain = self
                    .drain_stream(product_listing_raw_stream_id, max_revisions_per_stream)
                    .await;
                let requires_continuation = drain.requires_continuation(max_revisions_per_stream);
                let StreamDrainResult { revisions, error } = drain;
                let stream_failures = error
                    .into_iter()
                    .map(|error| ProductListingRawNormalizationStreamFailure {
                        product_listing_raw_stream_id,
                        error,
                    })
                    .collect();
                return Ok(NormalizeProductListingRawRevisionResult {
                    revisions,
                    stream_failures,
                    pending_stream_page_count: None,
                    oldest_pending_age_seconds: None,
                    next_pending_stream_cursor: None,
                    continuation_stream_ids: if requires_continuation {
                        vec![product_listing_raw_stream_id]
                    } else {
                        Vec::new()
                    },
                });
            }
            NormalizeProductListingRawRevisionMode::Reconcile => None,
            NormalizeProductListingRawRevisionMode::ReconcileFromCursor {
                pending_stream_cursor,
            } => Some(pending_stream_cursor),
        };
        let pending_page =
            self.pending_streams
                .list_pending_stream_page(PendingProductListingRawStreamPageRequest {
                    limit: pending_stream_limit,
                    cursor,
                })
                .await
                .map_err(|source| {
                    NormalizeProductListingRawRevisionError::PendingStreamReadFailed { source }
                })?;
        let oldest_pending_age_seconds = pending_page
            .streams
            .iter()
            .map(|stream| stream.oldest_pending_at)
            .min()
            .and_then(pending_age_seconds);
        let mut result = NormalizeProductListingRawRevisionResult {
            revisions: Vec::new(),
            stream_failures: Vec::new(),
            pending_stream_page_count: Some(pending_page.streams.len()),
            oldest_pending_age_seconds,
            next_pending_stream_cursor: pending_page.next_cursor,
            continuation_stream_ids: Vec::new(),
        };
        for stream in pending_page.streams {
            let drain = self
                .drain_stream(
                    stream.product_listing_raw_stream_id,
                    max_revisions_per_stream,
                )
                .await;
            let requires_continuation = drain.requires_continuation(max_revisions_per_stream);
            let StreamDrainResult { revisions, error } = drain;
            result.revisions.extend(revisions);
            if requires_continuation {
                result
                    .continuation_stream_ids
                    .push(stream.product_listing_raw_stream_id);
            }
            if let Some(error) = error {
                result
                    .stream_failures
                    .push(ProductListingRawNormalizationStreamFailure {
                        product_listing_raw_stream_id: stream.product_listing_raw_stream_id,
                        error,
                    });
            }
        }
        Ok(result)
    }
}

#[async_trait::async_trait]
impl<U, W, R, E, P, D> NormalizeProductListingRawRevisionUseCase
    for NormalizeProductListingRawRevisionHandler<U, W, R, E, P, D>
where
    U: UnitOfWork + Send + Sync,
    W: ProductListingRawNormalizationWriterFactory<U::Tx> + Send + Sync,
    R: ProductListingRepositoryFactory<U::Tx> + Send + Sync,
    E: ProductListingEventAppenderFactory<U::Tx> + Send + Sync,
    P: PendingProductListingRawStreamReader + ProductListingRawRevisionReader + Send + Sync,
    D: NormalizationDiagnosticCaseWriterFactory<U::Tx> + Send + Sync,
{
    #[tracing::instrument(name = "normalize_product_listing_raw_revision", skip_all)]
    async fn execute(
        &self,
        command: NormalizeProductListingRawRevisionCommand,
    ) -> Result<NormalizeProductListingRawRevisionResult, NormalizeProductListingRawRevisionError>
    {
        let started = Instant::now();
        let result = self.execute_inner(command).await;

        // The worker boundary records failures, with the safe cause facts only it can classify.
        if let Ok(result) = &result {
            for revision in &result.revisions {
                tracing::info!(
                    metric = "product_listing_raw_normalization",
                    normalization_revisions = 1_u64,
                    normalization_failures = 0_u64,
                    normalization_batch_latency_ms = started.elapsed().as_millis() as u64,
                    product_listing_raw_stream_id = %revision.product_listing_raw_stream_id,
                    revision = revision.revision,
                    outcome = revision.outcome.as_str(),
                    "raw product listing normalization metric"
                );
            }
            if let Some(pending_stream_page_count) = result.pending_stream_page_count {
                tracing::info!(
                    metric = "product_listing_raw_normalization_backlog",
                    pending_stream_page_count,
                    oldest_pending_age_seconds = result.oldest_pending_age_seconds,
                    reconciliation_continuation_stream_count = result.continuation_stream_ids.len(),
                    reconciliation_runs = 1_u64,
                    "raw product listing normalization backlog metric"
                );
            }
        }

        result
    }
}

fn pending_age_seconds(oldest_pending_at: OffsetDateTime) -> Option<u64> {
    let age = OffsetDateTime::now_utc() - oldest_pending_at;
    u64::try_from(age.whole_seconds()).ok()
}

impl NormalizeProductListingRawRevisionError {
    /// Bounded, payload-free code of the failed step.
    pub fn diagnostic_code(&self) -> &'static str {
        match self {
            Self::InvalidLimit => "INVALID_LIMIT",
            Self::PendingStreamReadFailed { .. } => "PENDING_STREAM_READ_FAILED",
            Self::BeginTransactionFailed { .. } => "BEGIN_TRANSACTION_FAILED",
            Self::PersistenceFailed { .. } => "PERSISTENCE_FAILED",
            Self::InvalidPersistedState { .. } => "INVALID_PERSISTED_STATE",
            Self::UnsupportedStoredSchemaVersion => "UNSUPPORTED_STORED_SCHEMA_VERSION",
            Self::NormalizationConfigurationFailed { .. } => "NORMALIZATION_CONFIGURATION_FAILED",
            Self::CanonicalWriteFailed { .. } => "CANONICAL_WRITE_FAILED",
            Self::CommitTransactionFailed { .. } => "COMMIT_TRANSACTION_FAILED",
            Self::DiagnosticCaseRecordFailed { .. } => "DIAGNOSTIC_CASE_RECORD_FAILED",
            Self::ListingReadFailed { .. } => "LISTING_READ_FAILED",
        }
    }
}

fn canonical_upsert(
    listing_source_id: listing_source_core::ListingSourceId,
    resolved: &ProductListingRawValuesResolved,
) -> CanonicalProductListingNonAuctionUpsert {
    CanonicalProductListingNonAuctionUpsert {
        listing_source_id,
        source_listing_id: resolved.source_listing_id.clone(),
        title: to_patch(&resolved.title),
        description: to_patch(&resolved.description),
        price: to_patch(&resolved.price),
        price_estimate_min: to_patch(&resolved.price_estimate_min),
        price_estimate_max: to_patch(&resolved.price_estimate_max),
        availability: availability_patch(&resolved.availability),
        url: to_patch(&resolved.url),
        images: match &resolved.images {
            ProductListingRawValuesPatch::Set(images) => {
                PatchField::Set(images.iter().cloned().collect::<IndexSet<_>>())
            }
            ProductListingRawValuesPatch::Clear => PatchField::Clear,
            ProductListingRawValuesPatch::Unchanged => PatchField::Unchanged,
        },
    }
}

fn to_patch<T: Clone>(patch: &ProductListingRawValuesPatch<T>) -> PatchField<T> {
    match patch {
        ProductListingRawValuesPatch::Set(value) => PatchField::Set(value.clone()),
        ProductListingRawValuesPatch::Clear => PatchField::Clear,
        ProductListingRawValuesPatch::Unchanged => PatchField::Unchanged,
    }
}

fn availability_patch(
    patch: &ProductListingRawValuesPatch<ListingAvailabilityQuickCheck>,
) -> PatchField<product_listing_core::listing_availability::ListingAvailability> {
    match patch {
        ProductListingRawValuesPatch::Set(ListingAvailabilityQuickCheck::Resolved(value)) => {
            PatchField::Set(*value)
        }
        ProductListingRawValuesPatch::Set(ListingAvailabilityQuickCheck::NoAssertion)
        | ProductListingRawValuesPatch::Clear => PatchField::Clear,
        ProductListingRawValuesPatch::Set(ListingAvailabilityQuickCheck::Unsupported(_))
        | ProductListingRawValuesPatch::Unchanged => PatchField::Unchanged,
    }
}

// The generic canonical writer needs the caller transaction. Keep that orchestration beside the
// handler rather than exposing a second inbound normalization use case.
fn validate_stored_schema(
    input: &product_listing_normalization::ProductListingNormalizationInput,
) -> Result<(), NormalizeProductListingRawRevisionError> {
    if input.payload_schema_version() != 1
        || input.raw_values_schema_version() != PRODUCT_LISTING_RAW_VALUES_SCHEMA_VERSION
    {
        return Err(NormalizeProductListingRawRevisionError::UnsupportedStoredSchemaVersion);
    }
    Ok(())
}

fn completion(
    head: &ProductListingRawNormalizationHead,
    revision: &crate::ports::ProductListingRawRevision,
    outcome: ProductListingRawNormalizationOutcome,
    product_listing_id: Option<product_listing_core::product_listing_id::ProductListingId>,
    product_listing_event_id: Option<domain_primitives::event_id::EventId>,
    error_code: Option<&'static str>,
) -> ProductListingRawNormalizationCompletion {
    ProductListingRawNormalizationCompletion {
        product_listing_raw_revision_id: revision.product_listing_raw_revision_id,
        product_listing_raw_stream_id: revision.product_listing_raw_stream_id,
        revision: revision.revision,
        normalizer_version: NORMALIZER_VERSION,
        outcome,
        product_listing_id,
        product_listing_event_id,
        error_code,
        next_product_listing_id: head.product_listing_id,
        next_source_listing_id: head.source_listing_id.clone(),
    }
}

fn require_terminal_normalization_outcome(
    outcome: ProductListingRawValuesNormalizationOutcome,
) -> Result<ProductListingRawValuesNormalizationOutcome, NormalizeProductListingRawRevisionError> {
    match outcome {
        ProductListingRawValuesNormalizationOutcome::Invalid(error)
            if error.failure_scope() == NormalizationFailureScope::System =>
        {
            Err(
                NormalizeProductListingRawRevisionError::NormalizationConfigurationFailed {
                    source: error,
                },
            )
        }
        outcome => Ok(outcome),
    }
}

fn normalization_error_code(error: &ProductListingRawValuesNormalizationError) -> &'static str {
    match error {
        ProductListingRawValuesNormalizationError::InvalidRawValues(_) => "RAW_VALUES_INVALID",
        ProductListingRawValuesNormalizationError::InvalidNormalizationContextV1(_) => {
            "NORMALIZATION_CONTEXT_INVALID"
        }
        ProductListingRawValuesNormalizationError::InvalidBaseUrl(_) => {
            "NORMALIZATION_BASE_URL_INVALID"
        }
        ProductListingRawValuesNormalizationError::InvalidUrl(_) => "LISTING_URL_INVALID",
        ProductListingRawValuesNormalizationError::MachineDecimalFallbackCurrencyRequired => {
            "MACHINE_DECIMAL_FALLBACK_CURRENCY_REQUIRED"
        }
        ProductListingRawValuesNormalizationError::UnsupportedFallbackCurrency => {
            "FALLBACK_CURRENCY_UNSUPPORTED"
        }
        ProductListingRawValuesNormalizationError::UnsupportedFallbackLanguage => {
            "FALLBACK_LANGUAGE_UNSUPPORTED"
        }
        ProductListingRawValuesNormalizationError::Text(_) => "TEXT_NORMALIZATION_INVALID",
        ProductListingRawValuesNormalizationError::Price(_) => "PRICE_NORMALIZATION_INVALID",
        ProductListingRawValuesNormalizationError::ImageUrl(_) => "IMAGE_URL_NORMALIZATION_INVALID",
        ProductListingRawValuesNormalizationError::Availability(_) => {
            "AVAILABILITY_NORMALIZATION_INVALID"
        }
        ProductListingRawValuesNormalizationError::UnsupportedRawValuesSchemaVersion { .. } => {
            "RAW_VALUES_SCHEMA_UNSUPPORTED"
        }
    }
}

fn map_port_error(
    error: ProductListingRawNormalizationPortError,
) -> NormalizeProductListingRawRevisionError {
    match error {
        error @ ProductListingRawNormalizationPortError::Persistence { .. } => {
            NormalizeProductListingRawRevisionError::PersistenceFailed { source: error }
        }
        error @ ProductListingRawNormalizationPortError::InvalidPersistedState { .. } => {
            NormalizeProductListingRawRevisionError::InvalidPersistedState { source: error }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{
        PendingProductListingRawStream, PendingProductListingRawStreamPage,
        ProductListingRawNormalizationWork, ProductListingRawReapplicationWork,
        ReapplicableProductListingRawStreamPage, ReapplicableProductListingRawStreamPageRequest,
        ReapplicableProductListingRawStreamReader,
    };
    use application::transaction::{Transaction, TransactionError, UnitOfWork};
    use domain_primitives::versioned::Versioned;
    use indexmap::IndexSet;
    use listing_source_core::ListingSourceId;
    use product_listing_core::{
        listing_lifecycle::ListingLifecycle,
        product_listing::{
            ProductListing, ProductListingAuction, ProductListingPricing,
            RehydratedProductListingState,
        },
        product_listing_auction::{CataloguePosition, LotNumber},
        product_listing_id::{ProductListingId, ProductListingKey},
        product_listing_price::ProductListingPrice,
        source_listing_id::SourceListingId,
    };
    use product_listing_normalization::{
        NormalizationContext, NormalizationInputError, ProductListingNormalizationInput,
        ProductListingRawValuesNormalizationOutcome, ProductListingRawValuesNormalizer,
        RawProductListingOperation, RawProductListingPayloadFormat, RawProductListingValues,
        SourcePayload,
    };
    use product_listing_service::ports::{
        ProductListingEventAppendError, ProductListingEventAppender, ProductListingRawRevisionId,
        ProductListingRawStreamId, ProductListingRepository, ProductListingRepositoryError,
        ProductListingStorageVersion, ProductListingWriteEffects, VersionedProductListing,
    };
    use std::collections::{HashSet, VecDeque};
    use std::sync::{Arc, Mutex, MutexGuard};
    use time::{Duration, OffsetDateTime};
    use url::Url;

    pub(super) type SharedState = Arc<Mutex<TestState>>;
    pub(super) type TestHandler = NormalizeProductListingRawRevisionHandler<
        TestUnitOfWork,
        RawPortsFake,
        ProductsFake,
        EventsFake,
        RawPortsFake,
    >;

    struct TestStream {
        head: ProductListingRawNormalizationHead,
        revisions: VecDeque<crate::ports::ProductListingRawRevision>,
    }

    #[derive(Default)]
    pub(super) struct TestState {
        streams: Vec<TestStream>,
        revision_failures: HashSet<ProductListingRawStreamId>,
        pending_page: PendingProductListingRawStreamPage,
        pending_requests: Vec<PendingProductListingRawStreamPageRequest>,
        pub(super) completions: Vec<ProductListingRawNormalizationCompletion>,
        completion_results: VecDeque<Result<(), ProductListingRawNormalizationPortError>>,
        pub(super) begins: usize,
        pub(super) commits: usize,
        pub(super) rollbacks: usize,
        pub(super) existing_product: Option<VersionedProductListing>,
        key_lookups: Vec<ProductListingKey>,
        id_lookups: Vec<ProductListingId>,
        key_lookup_error: Option<ProductListingRepositoryError>,
        pub(super) updated_products: Vec<ProductListing>,
        pub(super) kept_withdrawn: usize,
        update_results: VecDeque<Result<(), ProductListingRepositoryError>>,
        pub(super) diagnostic_cases: Vec<NormalizationDiagnosticCase>,
        /// Streams whose latest revision a reapplication may lock.
        pub(super) reapplications: Vec<ProductListingRawReapplicationWork>,
        pub(super) reapplicable_page: ReapplicableProductListingRawStreamPage,
        pub(super) reapplicable_requests: Vec<ReapplicableProductListingRawStreamPageRequest>,
        /// Completions recorded without moving a head.
        pub(super) reapplied: Vec<ProductListingRawNormalizationCompletion>,
        /// Streams another stream bound to the same listing supersedes.
        pub(super) superseded_streams: HashSet<ProductListingRawStreamId>,
    }

    #[derive(Clone)]
    pub(super) struct DiagnosticCasesFake(pub(super) SharedState);

    struct DiagnosticCaseWriterFake(SharedState);

    impl NormalizationDiagnosticCaseWriterFactory<TestTransaction> for DiagnosticCasesFake {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut TestTransaction,
        ) -> impl NormalizationDiagnosticCaseWriter + 'tx {
            DiagnosticCaseWriterFake(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl NormalizationDiagnosticCaseWriter for DiagnosticCaseWriterFake {
        async fn record(
            &mut self,
            case: NormalizationDiagnosticCase,
        ) -> Result<NormalizationDiagnosticCaseId, NormalizationDiagnosticCasePortError> {
            let case_id = case.case_id();
            lock(&self.0).diagnostic_cases.push(case);
            Ok(case_id)
        }
    }

    #[derive(Clone)]
    pub(super) struct TestUnitOfWork(SharedState);

    pub(super) struct TestTransaction {
        state: SharedState,
        committed: bool,
    }

    #[derive(Clone)]
    pub(super) struct RawPortsFake(SharedState);

    struct RawWriterFake(SharedState);

    #[derive(Clone)]
    pub(super) struct ProductsFake(SharedState);

    struct ProductRepositoryFake(SharedState);

    #[derive(Clone, Copy)]
    pub(super) struct EventsFake;

    struct EventAppenderFake;

    pub(super) fn lock(state: &SharedState) -> MutexGuard<'_, TestState> {
        match state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn port_error(message: &'static str) -> ProductListingRawNormalizationPortError {
        ProductListingRawNormalizationPortError::InvalidPersistedState {
            source: application::error::box_error(std::io::Error::other(message)),
        }
    }

    fn persistence_error(message: &'static str) -> ProductListingRawNormalizationPortError {
        ProductListingRawNormalizationPortError::Persistence {
            source: application::error::box_error(std::io::Error::other(message)),
        }
    }

    pub(super) fn raw_head(
        stream_id: ProductListingRawStreamId,
        listing_source_id: ListingSourceId,
        product_listing_id: Option<ProductListingId>,
        source_listing_id: Option<SourceListingId>,
    ) -> ProductListingRawNormalizationHead {
        ProductListingRawNormalizationHead {
            product_listing_raw_stream_id: stream_id,
            listing_source_id,
            last_processed_revision: 0,
            product_listing_id,
            source_listing_id,
            listing_source_withdrawn: false,
        }
    }

    pub(super) fn revision(
        stream_id: ProductListingRawStreamId,
        revision: u64,
        input: ProductListingNormalizationInput,
    ) -> crate::ports::ProductListingRawRevision {
        crate::ports::ProductListingRawRevision {
            acquired_at: None,
            product_listing_raw_revision_id: ProductListingRawRevisionId::new(),
            product_listing_raw_stream_id: stream_id,
            revision,
            input,
        }
    }

    fn delete_input(
        source_listing_id: Option<&str>,
    ) -> Result<ProductListingNormalizationInput, NormalizationInputError> {
        let raw_values = source_listing_id.map_or_else(
            || serde_json::json!({}),
            |id| serde_json::json!({"sourceListingId": id}),
        );
        ProductListingNormalizationInput::new(
            RawProductListingOperation::Delete,
            RawProductListingPayloadFormat::CrawlerExtractedProduct,
            1,
            PRODUCT_LISTING_RAW_VALUES_SCHEMA_VERSION,
            SourcePayload::new(serde_json::json!({}))?,
            RawProductListingValues::new(raw_values)?,
            NormalizationContext::new(serde_json::json!({}))?,
        )
    }

    pub(super) fn upsert_input(
        price: &str,
    ) -> Result<ProductListingNormalizationInput, NormalizationInputError> {
        ProductListingNormalizationInput::new(
            RawProductListingOperation::Upsert,
            RawProductListingPayloadFormat::CrawlerExtractedProduct,
            1,
            PRODUCT_LISTING_RAW_VALUES_SCHEMA_VERSION,
            SourcePayload::new(serde_json::json!({}))?,
            RawProductListingValues::new(serde_json::json!({
                "sourceListingId": "source-123",
                "title": {"action": "SET", "value": "Fresh ceramic vase"},
                "description": {
                    "action": "SET",
                    "value": ["A fresh description from the source."]
                },
                "priceFormat": "DISPLAY_TEXT",
                "price": {"action": "SET", "value": price},
                "priceEstimateMin": {"action": "UNCHANGED"},
                "priceEstimateMax": {"action": "UNCHANGED"},
                "availability": {"action": "UNCHANGED"},
                "url": {"action": "UNCHANGED"},
                "images": {"action": "UNCHANGED"}
            }))?,
            NormalizationContext::new(serde_json::json!({
                "baseUrl": "https://example.test/catalogue/",
                "fallbackCurrency": "EUR",
                "fallbackLanguage": "en"
            }))?,
        )
    }

    pub(super) fn existing_listing(
        product_listing_id: ProductListingId,
        listing_source_id: ListingSourceId,
        source_listing_id: SourceListingId,
    ) -> Result<(ProductListing, ProductListingAuction), Box<dyn std::error::Error>> {
        let lot_number = LotNumber::try_from("lot-77")?;
        let catalogue_position = CataloguePosition::new(7)?;
        let bidding_opens = OffsetDateTime::UNIX_EPOCH;
        let auction = ProductListingAuction::new(
            None,
            Some(lot_number),
            Some(catalogue_position),
            Some(bidding_opens),
            Some(bidding_opens + Duration::hours(1)),
            None,
        )?
        .ok_or_else(|| std::io::Error::other("auction facts should be present"))?;
        let listing = ProductListing::rehydrate(RehydratedProductListingState {
            delivery: None,
            id: product_listing_id,
            title_slug_id:
                product_listing_core::product_listing_slug_id::ProductListingSlugId::raw(
                    "listing-abcdef",
                )?,
            listing_source_id,
            source_listing_id,
            title: None,
            description: None,
            pricing: ProductListingPricing::default(),
            sale_observation: None,
            availability: None,
            lifecycle: ListingLifecycle::Active,
            url: Url::parse("https://example.test/listings/source-123")?,
            images: IndexSet::new(),
            takedown: None,
            auction: Some(auction.clone()),
        })?;
        Ok((listing, auction))
    }

    pub(super) fn handler(state: &SharedState) -> TestHandler {
        NormalizeProductListingRawRevisionHandler::new(
            TestUnitOfWork(Arc::clone(state)),
            RawPortsFake(Arc::clone(state)),
            ProductsFake(Arc::clone(state)),
            EventsFake,
            RawPortsFake(Arc::clone(state)),
        )
    }

    impl Drop for TestTransaction {
        fn drop(&mut self) {
            if !self.committed {
                lock(&self.state).rollbacks += 1;
            }
        }
    }

    #[async_trait::async_trait]
    impl UnitOfWork for TestUnitOfWork {
        type Tx = TestTransaction;

        async fn begin(&self) -> Result<Self::Tx, TransactionError> {
            lock(&self.0).begins += 1;
            Ok(TestTransaction {
                state: Arc::clone(&self.0),
                committed: false,
            })
        }
    }

    #[async_trait::async_trait]
    impl Transaction for TestTransaction {
        async fn commit(mut self) -> Result<(), TransactionError> {
            self.committed = true;
            lock(&self.state).commits += 1;
            Ok(())
        }
    }

    impl ProductListingRawNormalizationWriterFactory<TestTransaction> for RawPortsFake {
        fn in_transaction<'tx>(
            &'tx self,
            _: &'tx mut TestTransaction,
        ) -> impl ProductListingRawNormalizationWriter + 'tx {
            RawWriterFake(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl ProductListingRawNormalizationWriter for RawWriterFake {
        async fn lock_next(
            &mut self,
            product_listing_raw_stream_id: ProductListingRawStreamId,
        ) -> Result<ProductListingRawNormalizationWork, ProductListingRawNormalizationPortError>
        {
            let state = lock(&self.0);
            let Some(stream) = state.streams.iter().find(|stream| {
                stream.head.product_listing_raw_stream_id == product_listing_raw_stream_id
            }) else {
                return Err(port_error("unknown raw stream"));
            };
            Ok(ProductListingRawNormalizationWork {
                head: stream.head.clone(),
                next_revision: stream.revisions.front().cloned(),
            })
        }

        async fn complete(
            &mut self,
            completion: ProductListingRawNormalizationCompletion,
        ) -> Result<(), ProductListingRawNormalizationPortError> {
            let mut state = lock(&self.0);
            if let Some(result) = state.completion_results.pop_front() {
                result?;
            }
            {
                let Some(stream) = state.streams.iter_mut().find(|stream| {
                    stream.head.product_listing_raw_stream_id
                        == completion.product_listing_raw_stream_id
                }) else {
                    return Err(port_error("unknown raw stream completion"));
                };
                let Some(next) = stream.revisions.front() else {
                    return Err(port_error("raw stream completion has no revision"));
                };
                if next.product_listing_raw_revision_id
                    != completion.product_listing_raw_revision_id
                    || next.revision != completion.revision
                {
                    return Err(port_error("raw stream completion is out of order"));
                }
                stream.revisions.pop_front();
            }
            state.completions.push(completion);
            Ok(())
        }

        async fn lock_reapplication(
            &mut self,
            product_listing_raw_stream_id: ProductListingRawStreamId,
            normalizer_version: u16,
        ) -> Result<
            Option<ProductListingRawReapplicationWork>,
            ProductListingRawNormalizationPortError,
        > {
            assert_eq!(NORMALIZER_VERSION, normalizer_version);
            Ok(lock(&self.0)
                .reapplications
                .iter()
                .find(|work| {
                    work.head.product_listing_raw_stream_id == product_listing_raw_stream_id
                })
                .cloned())
        }

        async fn complete_reapplication(
            &mut self,
            completion: ProductListingRawNormalizationCompletion,
        ) -> Result<(), ProductListingRawNormalizationPortError> {
            lock(&self.0).reapplied.push(completion);
            Ok(())
        }

        async fn is_superseded(
            &mut self,
            product_listing_raw_stream_id: ProductListingRawStreamId,
            _: ProductListingId,
        ) -> Result<bool, ProductListingRawNormalizationPortError> {
            Ok(lock(&self.0)
                .superseded_streams
                .contains(&product_listing_raw_stream_id))
        }
    }

    #[async_trait::async_trait]
    impl ReapplicableProductListingRawStreamReader for RawPortsFake {
        async fn list_reapplicable_streams(
            &self,
            request: ReapplicableProductListingRawStreamPageRequest,
        ) -> Result<ReapplicableProductListingRawStreamPage, ProductListingRawNormalizationPortError>
        {
            let mut state = lock(&self.0);
            state.reapplicable_requests.push(request);
            Ok(state.reapplicable_page.clone())
        }
    }

    #[async_trait::async_trait]
    impl ProductListingRawRevisionReader for RawPortsFake {
        async fn find_next_revision(
            &self,
            product_listing_raw_stream_id: ProductListingRawStreamId,
        ) -> Result<
            Option<crate::ports::ProductListingRawRevision>,
            ProductListingRawNormalizationPortError,
        > {
            let state = lock(&self.0);
            if state
                .revision_failures
                .contains(&product_listing_raw_stream_id)
            {
                return Err(persistence_error("raw revision read failed"));
            }
            Ok(state
                .streams
                .iter()
                .find(|stream| {
                    stream.head.product_listing_raw_stream_id == product_listing_raw_stream_id
                })
                .and_then(|stream| stream.revisions.front().cloned()))
        }
    }

    #[async_trait::async_trait]
    impl PendingProductListingRawStreamReader for RawPortsFake {
        async fn list_pending_stream_page(
            &self,
            request: PendingProductListingRawStreamPageRequest,
        ) -> Result<PendingProductListingRawStreamPage, ProductListingRawNormalizationPortError>
        {
            let mut state = lock(&self.0);
            state.pending_requests.push(request);
            Ok(state.pending_page.clone())
        }
    }

    impl ProductListingRepositoryFactory<TestTransaction> for ProductsFake {
        fn in_transaction<'tx>(
            &'tx self,
            _: &'tx mut TestTransaction,
        ) -> impl ProductListingRepository + 'tx {
            ProductRepositoryFake(Arc::clone(&self.0))
        }
    }

    #[async_trait::async_trait]
    impl ProductListingRepository for ProductRepositoryFake {
        async fn find_by_id(
            &mut self,
            product_listing_id: ProductListingId,
        ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
            let mut state = lock(&self.0);
            state.id_lookups.push(product_listing_id);
            if let Some(updated) = state
                .updated_products
                .iter()
                .rev()
                .find(|product| product.id() == product_listing_id)
            {
                return Ok(Some(Versioned::new(
                    updated.clone(),
                    ProductListingStorageVersion::INITIAL.next(),
                )));
            }
            Ok(state
                .existing_product
                .as_ref()
                .filter(|product| product.value.id() == product_listing_id)
                .cloned())
        }

        async fn find_by_id_in_source(
            &mut self,
            _: listing_source_core::ListingSourceId,
            _: ProductListingId,
        ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
            panic!("normalization does not use source-scoped management lookups")
        }

        async fn find_by_key(
            &mut self,
            key: &ProductListingKey,
        ) -> Result<Option<VersionedProductListing>, ProductListingRepositoryError> {
            let mut state = lock(&self.0);
            state.key_lookups.push(key.clone());
            if let Some(error) = state.key_lookup_error.take() {
                return Err(error);
            }
            Ok(state
                .existing_product
                .as_ref()
                .filter(|product| {
                    product.value.listing_source_id() == key.listing_source_id
                        && product.value.source_listing_id() == &key.source_listing_id
                })
                .cloned())
        }

        async fn insert(
            &mut self,
            product: &ProductListing,
            _: domain_primitives::event_id::EventId,
        ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
            Ok(Versioned::new(
                product.clone(),
                ProductListingStorageVersion::INITIAL,
            ))
        }

        async fn update(
            &mut self,
            product: &ProductListing,
            expected_version: ProductListingStorageVersion,
            _: domain_primitives::event_id::EventId,
            _: ProductListingWriteEffects,
        ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
            let mut state = lock(&self.0);
            state.updated_products.push(product.clone());
            match state.update_results.pop_front() {
                Some(Err(error)) => Err(error),
                Some(Ok(())) | None => Ok(Versioned::new(product.clone(), expected_version.next())),
            }
        }

        async fn keep_withdrawn(
            &mut self,
            _: &ProductListing,
            _: ProductListingStorageVersion,
        ) -> Result<(), ProductListingRepositoryError> {
            lock(&self.0).kept_withdrawn += 1;
            Ok(())
        }

        async fn record_takedown(
            &mut self,
            _: &ProductListing,
            _: ProductListingStorageVersion,
        ) -> Result<VersionedProductListing, ProductListingRepositoryError> {
            panic!("normalization never takes a listing down")
        }
    }

    impl ProductListingEventAppenderFactory<TestTransaction> for EventsFake {
        fn in_transaction<'tx>(
            &'tx self,
            _: &'tx mut TestTransaction,
        ) -> impl ProductListingEventAppender + 'tx {
            EventAppenderFake
        }
    }

    #[async_trait::async_trait]
    impl ProductListingEventAppender for EventAppenderFake {
        async fn append(
            &mut self,
            _: &product_listing_service::ports::product_listing_event_appender::ProductListingEvent,
        ) -> Result<(), ProductListingEventAppendError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn should_record_unsolved_revisions_with_their_completion()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let listing_source_id = ListingSourceId::new();
        let rejected = revision(stream_id, 1, upsert_input("-100 EUR")?);
        let rejected_id = rejected.product_listing_raw_revision_id;
        let rejected_hash = *rejected.input.hash()?.as_bytes();
        let state = Arc::new(Mutex::new(TestState::default()));
        lock(&state).streams.push(TestStream {
            head: raw_head(stream_id, listing_source_id, None, None),
            revisions: VecDeque::from([rejected, revision(stream_id, 2, delete_input(None)?)]),
        });

        let result = handler(&state)
            .with_diagnostic_cases(DiagnosticCasesFake(Arc::clone(&state)))
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::RawRevision {
                    product_listing_raw_stream_id: stream_id,
                    product_listing_raw_revision_id: rejected_id,
                    revision: 1,
                },
                max_revisions_per_stream: 5,
                pending_stream_limit: 1,
            })
            .await?;

        assert_eq!(2, result.revisions.len());
        let state = lock(&state);
        let [case] = state.diagnostic_cases.as_slice() else {
            panic!("only the unsolved revision is recorded");
        };
        assert_eq!(
            NormalizationDiagnosticEntryPoint::RawValuesNormalizationV1,
            case.entry_point
        );
        assert_eq!(rejected_hash, case.input_sha256);
        assert_eq!(listing_source_id, case.listing_source_id);
        assert_eq!(rejected_id, case.product_listing_raw_revision_id);
        assert_eq!(NormalizationDiagnosticOutcome::Rejected, case.outcome);
        assert_eq!(
            vec![NormalizationIssueReason::PriceNegative],
            case.issues
                .iter()
                .map(|issue| issue.reason)
                .collect::<Vec<_>>()
        );
        assert_eq!(2, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_drain_raw_revisions_in_revision_order_not_delivery_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let mut revisions = VecDeque::new();
        for revision_number in 1..=3 {
            revisions.push_back(revision(stream_id, revision_number, delete_input(None)?));
        }
        let state = Arc::new(Mutex::new(TestState::default()));
        lock(&state).streams.push(TestStream {
            head: raw_head(stream_id, ListingSourceId::new(), None, None),
            revisions,
        });

        let result = handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::RawRevision {
                    product_listing_raw_stream_id: stream_id,
                    product_listing_raw_revision_id: ProductListingRawRevisionId::new(),
                    revision: 3,
                },
                max_revisions_per_stream: 3,
                pending_stream_limit: 1,
            })
            .await?;

        assert_eq!(
            vec![1, 2, 3],
            result
                .revisions
                .iter()
                .map(|revision| revision.revision)
                .collect::<Vec<_>>()
        );
        assert!(
            result
                .revisions
                .iter()
                .all(|revision| revision.outcome == ProductListingRawNormalizationOutcome::Ignored)
        );
        let state = lock(&state);
        assert_eq!(
            vec![1, 2, 3],
            state
                .completions
                .iter()
                .map(|completion| completion.revision)
                .collect::<Vec<_>>()
        );
        assert_eq!(vec![stream_id], result.continuation_stream_ids);
        assert!(state.streams[0].revisions.is_empty());
        assert_eq!(3, state.begins);
        assert_eq!(3, state.commits);
        assert_eq!(0, state.rollbacks);
        Ok(())
    }

    #[tokio::test]
    async fn should_bound_reconciliation_and_continue_capped_streams()
    -> Result<(), Box<dyn std::error::Error>> {
        let blocked_stream_id = ProductListingRawStreamId::new();
        let healthy_stream_id = ProductListingRawStreamId::new();
        let blocked_oldest_at = OffsetDateTime::UNIX_EPOCH;
        let healthy_oldest_at = blocked_oldest_at + Duration::seconds(1);
        let mut healthy_revisions = VecDeque::new();
        for revision_number in 1..=3 {
            healthy_revisions.push_back(revision(
                healthy_stream_id,
                revision_number,
                delete_input(None)?,
            ));
        }
        let state = Arc::new(Mutex::new(TestState::default()));
        {
            let mut state = lock(&state);
            state.revision_failures.insert(blocked_stream_id);
            state.streams.push(TestStream {
                head: raw_head(blocked_stream_id, ListingSourceId::new(), None, None),
                revisions: VecDeque::new(),
            });
            state.streams.push(TestStream {
                head: raw_head(healthy_stream_id, ListingSourceId::new(), None, None),
                revisions: healthy_revisions,
            });
            state.pending_page = PendingProductListingRawStreamPage {
                streams: vec![
                    PendingProductListingRawStream {
                        product_listing_raw_stream_id: blocked_stream_id,
                        oldest_pending_at: blocked_oldest_at,
                    },
                    PendingProductListingRawStream {
                        product_listing_raw_stream_id: healthy_stream_id,
                        oldest_pending_at: healthy_oldest_at,
                    },
                ],
                next_cursor: Some(PendingProductListingRawStreamCursor {
                    oldest_pending_at: healthy_oldest_at,
                    product_listing_raw_stream_id: healthy_stream_id,
                }),
            };
        }

        let normalizer = handler(&state);
        let first = normalizer
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::Reconcile,
                max_revisions_per_stream: 2,
                pending_stream_limit: 2,
            })
            .await?;

        assert_eq!(
            vec![1, 2],
            first
                .revisions
                .iter()
                .map(|revision| revision.revision)
                .collect::<Vec<_>>()
        );
        assert_eq!(vec![healthy_stream_id], first.continuation_stream_ids);
        assert_eq!(Some(2), first.pending_stream_page_count);
        assert!(first.oldest_pending_age_seconds.is_some());
        assert_eq!(
            Some(PendingProductListingRawStreamCursor {
                oldest_pending_at: healthy_oldest_at,
                product_listing_raw_stream_id: healthy_stream_id,
            }),
            first.next_pending_stream_cursor
        );
        assert!(matches!(
            first.stream_failures.as_slice(),
            [failure]
                if failure.product_listing_raw_stream_id == blocked_stream_id
                    && failure.error.diagnostic_code() == "PERSISTENCE_FAILED"
        ));

        let continuation = normalizer
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                    product_listing_raw_stream_id: healthy_stream_id,
                },
                max_revisions_per_stream: 2,
                pending_stream_limit: 2,
            })
            .await?;

        assert_eq!(
            vec![3],
            continuation
                .revisions
                .iter()
                .map(|revision| revision.revision)
                .collect::<Vec<_>>()
        );
        assert!(continuation.stream_failures.is_empty());
        assert!(continuation.continuation_stream_ids.is_empty());
        assert_eq!(None, continuation.pending_stream_page_count);
        assert_eq!(None, continuation.next_pending_stream_cursor);

        let state = lock(&state);
        assert_eq!(1, state.pending_requests.len());
        assert_eq!(2, state.pending_requests[0].limit);
        assert_eq!(None, state.pending_requests[0].cursor);
        assert_eq!(3, state.completions.len());
        assert_eq!(3, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_withdraw_by_source_identity_without_a_stream_binding()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let source_id = ListingSourceId::new();
        let listing_id = ProductListingId::new();
        let source_listing_id = SourceListingId::try_from("source-123")?;
        let (listing, _) = existing_listing(listing_id, source_id, source_listing_id.clone())?;
        let state = Arc::new(Mutex::new(TestState {
            existing_product: Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            )),
            streams: vec![TestStream {
                head: raw_head(stream_id, source_id, None, None),
                revisions: VecDeque::from([revision(
                    stream_id,
                    1,
                    delete_input(Some("source-123"))?,
                )]),
            }],
            ..Default::default()
        }));

        handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                    product_listing_raw_stream_id: stream_id,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        let state = lock(&state);
        assert_eq!(
            vec![ProductListingKey::new(source_id, source_listing_id.clone())],
            state.key_lookups
        );
        assert!(state.id_lookups.is_empty());
        assert_eq!(
            ListingLifecycle::Withdrawn,
            state.updated_products[0].lifecycle()
        );
        let completed = &state.completions[0];
        assert_eq!(
            ProductListingRawNormalizationOutcome::Applied,
            completed.outcome
        );
        assert_eq!(Some(listing_id), completed.next_product_listing_id);
        assert_eq!(Some(source_listing_id), completed.next_source_listing_id);
        assert_eq!(1, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_keep_a_withdrawn_listing_withdrawn_when_its_removal_repeats()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let source_id = ListingSourceId::new();
        let listing_id = ProductListingId::new();
        let source_listing_id = SourceListingId::try_from("source-123")?;
        let (mut listing, _) = existing_listing(listing_id, source_id, source_listing_id)?;
        listing.withdraw()?;
        listing.take_pending_event_payload();
        let state = Arc::new(Mutex::new(TestState {
            existing_product: Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            )),
            streams: vec![TestStream {
                head: raw_head(stream_id, source_id, None, None),
                revisions: VecDeque::from([revision(
                    stream_id,
                    1,
                    delete_input(Some("source-123"))?,
                )]),
            }],
            ..Default::default()
        }));

        handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                    product_listing_raw_stream_id: stream_id,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        let state = lock(&state);
        assert!(state.updated_products.is_empty());
        assert_eq!(1, state.kept_withdrawn);
        assert_eq!(1, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_ignore_a_revision_without_touching_its_listing_when_the_source_is_withdrawn()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let source_id = ListingSourceId::new();
        let listing_id = ProductListingId::new();
        let source_listing_id = SourceListingId::try_from("source-123")?;
        let (listing, _) = existing_listing(listing_id, source_id, source_listing_id.clone())?;
        let mut head = raw_head(stream_id, source_id, None, None);
        head.listing_source_withdrawn = true;
        let state = Arc::new(Mutex::new(TestState {
            existing_product: Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            )),
            streams: vec![TestStream {
                head,
                revisions: VecDeque::from([revision(
                    stream_id,
                    1,
                    delete_input(Some("source-123"))?,
                )]),
            }],
            ..Default::default()
        }));

        handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                    product_listing_raw_stream_id: stream_id,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        let state = lock(&state);
        assert!(state.key_lookups.is_empty());
        assert!(state.updated_products.is_empty());
        assert_eq!(
            ProductListingRawNormalizationOutcome::Ignored,
            state.completions[0].outcome
        );
        assert_eq!(1, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_ignore_a_revision_without_restoring_its_listing_when_it_is_taken_down()
    -> Result<(), Box<dyn std::error::Error>> {
        use product_listing_core::listing_takedown::{ListingTakedown, ListingTakedownReason};
        let stream_id = ProductListingRawStreamId::new();
        let revision_id = ProductListingRawRevisionId::new();
        let listing_source_id = ListingSourceId::new();
        let product_listing_id = ProductListingId::new();
        let source_listing_id = SourceListingId::try_from("source-123")?;
        let (mut listing, _) = existing_listing(
            product_listing_id,
            listing_source_id,
            source_listing_id.clone(),
        )?;
        listing.take_down(ListingTakedown {
            reason: ListingTakedownReason::Admin,
            taken_down_at: OffsetDateTime::UNIX_EPOCH,
            // Any UUIDv7 is a valid deciding admin's UserId.
            taken_down_by: TryFrom::try_from(ProductListingId::new().into_uuid())?,
        })?;
        listing.take_pending_event_payload();
        let state = Arc::new(Mutex::new(TestState {
            existing_product: Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            )),
            streams: vec![TestStream {
                head: raw_head(
                    stream_id,
                    listing_source_id,
                    Some(product_listing_id),
                    Some(source_listing_id),
                ),
                revisions: VecDeque::from([crate::ports::ProductListingRawRevision {
                    acquired_at: None,
                    product_listing_raw_revision_id: revision_id,
                    product_listing_raw_stream_id: stream_id,
                    revision: 1,
                    input: upsert_input("EUR 250")?,
                }]),
            }],
            ..Default::default()
        }));

        handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::RawRevision {
                    product_listing_raw_stream_id: stream_id,
                    product_listing_raw_revision_id: revision_id,
                    revision: 1,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        let state = lock(&state);
        assert!(state.updated_products.is_empty());
        assert_eq!(
            ProductListingRawNormalizationOutcome::Ignored,
            state.completions[0].outcome
        );
        assert_eq!(
            Some(PRODUCT_LISTING_TAKEN_DOWN),
            state.completions[0].error_code
        );
        assert_eq!(1, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_ignore_identified_delete_when_listing_belongs_to_another_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let (listing, _) = existing_listing(
            ProductListingId::new(),
            ListingSourceId::new(),
            "source-123".try_into()?,
        )?;
        let state = Arc::new(Mutex::new(TestState {
            existing_product: Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            )),
            streams: vec![TestStream {
                head: raw_head(stream_id, ListingSourceId::new(), None, None),
                revisions: VecDeque::from([revision(
                    stream_id,
                    1,
                    delete_input(Some("source-123"))?,
                )]),
            }],
            ..Default::default()
        }));

        handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                    product_listing_raw_stream_id: stream_id,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        let state = lock(&state);
        assert!(state.updated_products.is_empty());
        assert_eq!(
            ProductListingRawNormalizationOutcome::Ignored,
            state.completions[0].outcome
        );
        assert_eq!(None, state.completions[0].next_product_listing_id);
        assert_eq!(None, state.completions[0].next_source_listing_id);
        assert!(state.streams[0].revisions.is_empty());
        assert_eq!(1, state.commits);
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_delete_identity_that_differs_from_the_stream_binding()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let source_listing_id = SourceListingId::try_from("bound-identity")?;
        let listing_id = ProductListingId::new();
        let state = Arc::new(Mutex::new(TestState {
            streams: vec![TestStream {
                head: raw_head(
                    stream_id,
                    ListingSourceId::new(),
                    Some(listing_id),
                    Some(source_listing_id.clone()),
                ),
                revisions: VecDeque::from([revision(
                    stream_id,
                    1,
                    delete_input(Some("different-identity"))?,
                )]),
            }],
            ..Default::default()
        }));

        handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::ReconcileContinuation {
                    product_listing_raw_stream_id: stream_id,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        let state = lock(&state);
        assert!(state.key_lookups.is_empty());
        assert!(state.id_lookups.is_empty());
        assert_eq!(
            ProductListingRawNormalizationOutcome::Rejected,
            state.completions[0].outcome
        );
        assert_eq!(
            Some(SOURCE_LISTING_ID_MISMATCH),
            state.completions[0].error_code
        );
        assert_eq!(
            Some(listing_id),
            state.completions[0].next_product_listing_id
        );
        assert_eq!(
            Some(source_listing_id),
            state.completions[0].next_source_listing_id
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_leave_delete_pending_when_identity_lookup_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let pending = revision(stream_id, 1, delete_input(Some("source-123"))?);
        let revision_id = pending.product_listing_raw_revision_id;
        let state = Arc::new(Mutex::new(TestState {
            key_lookup_error: Some(
                ProductListingRepositoryError::ProductListingLookupByKeyFailed {
                    source: application::error::box_error(std::io::Error::other(
                        "identity lookup failed",
                    )),
                },
            ),
            streams: vec![TestStream {
                head: raw_head(stream_id, ListingSourceId::new(), None, None),
                revisions: VecDeque::from([pending]),
            }],
            ..Default::default()
        }));

        let result = handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::RawRevision {
                    product_listing_raw_stream_id: stream_id,
                    product_listing_raw_revision_id: revision_id,
                    revision: 1,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await;

        let Err(NormalizeProductListingRawRevisionError::CanonicalWriteFailed {
            source: CanonicalProductListingWriteError::Persistence { source },
        }) = result
        else {
            panic!("lookup failure must preserve its cause");
        };
        let ProductListingRepositoryError::ProductListingLookupByKeyFailed { source: cause } =
            source
                .downcast_ref::<ProductListingRepositoryError>()
                .unwrap()
        else {
            panic!("repository failure must preserve its cause");
        };
        assert_eq!("identity lookup failed", cause.to_string());
        let state = lock(&state);
        assert!(state.completions.is_empty());
        assert!(state.updated_products.is_empty());
        assert_eq!(1, state.streams[0].revisions.len());
        assert_eq!(0, state.commits);
        assert_eq!(1, state.rollbacks);
        Ok(())
    }

    #[tokio::test]
    async fn should_leave_raw_head_pending_when_canonical_persistence_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let revision_id = ProductListingRawRevisionId::new();
        let listing_source_id = ListingSourceId::new();
        let product_listing_id = ProductListingId::new();
        let source_listing_id = SourceListingId::try_from("source-123")?;
        let (listing, _) = existing_listing(
            product_listing_id,
            listing_source_id,
            source_listing_id.clone(),
        )?;
        let state = Arc::new(Mutex::new(TestState::default()));
        {
            let mut state = lock(&state);
            state.existing_product = Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            ));
            state.update_results.push_back(Err(
                ProductListingRepositoryError::ProductListingUpdateFailed,
            ));
            state.streams.push(TestStream {
                head: raw_head(
                    stream_id,
                    listing_source_id,
                    Some(product_listing_id),
                    Some(source_listing_id),
                ),
                revisions: VecDeque::from([crate::ports::ProductListingRawRevision {
                    acquired_at: None,
                    product_listing_raw_revision_id: revision_id,
                    product_listing_raw_stream_id: stream_id,
                    revision: 1,
                    input: upsert_input("EUR 250")?,
                }]),
            });
        }

        let result = handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::RawRevision {
                    product_listing_raw_stream_id: stream_id,
                    product_listing_raw_revision_id: revision_id,
                    revision: 1,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await;

        assert!(matches!(
            result,
            Err(
                NormalizeProductListingRawRevisionError::CanonicalWriteFailed {
                    source: CanonicalProductListingWriteError::Persistence { .. }
                }
            )
        ));
        let state = lock(&state);
        assert_eq!(1, state.updated_products.len());
        assert_eq!(1, state.streams[0].revisions.len());
        assert!(state.completions.is_empty());
        assert_eq!(1, state.begins);
        assert_eq!(0, state.commits);
        assert_eq!(1, state.rollbacks);
        Ok(())
    }

    #[tokio::test]
    async fn should_map_generic_content_and_price_without_overwriting_auction_lot_facts()
    -> Result<(), Box<dyn std::error::Error>> {
        let stream_id = ProductListingRawStreamId::new();
        let revision_id = ProductListingRawRevisionId::new();
        let listing_source_id = ListingSourceId::new();
        let product_listing_id = ProductListingId::new();
        let source_listing_id = SourceListingId::try_from("source-123")?;
        let input = upsert_input("EUR 250")?;
        let ProductListingRawValuesNormalizationOutcome::Resolved(resolved) =
            ProductListingRawValuesNormalizer::new().normalize(&input)
        else {
            return Err(std::io::Error::other("generic raw input should resolve").into());
        };
        let canonical = canonical_upsert(listing_source_id, resolved.as_ref());
        assert!(matches!(
            &canonical.title,
            PatchField::Set(value) if value.payload.as_ref() == "Fresh ceramic vase"
        ));
        assert!(matches!(
            &canonical.description,
            PatchField::Set(value) if value.payload.as_ref() == "A fresh description from the source."
        ));
        assert!(matches!(
            &canonical.price,
            PatchField::Set(ProductListingPrice::Monetary(price))
                if u64::from(price.monetary_amount) == 25_000
                    && price.currency.currency_symbol() == "€"
        ));

        let (listing, auction) = existing_listing(
            product_listing_id,
            listing_source_id,
            source_listing_id.clone(),
        )?;
        let state = Arc::new(Mutex::new(TestState::default()));
        {
            let mut state = lock(&state);
            state.existing_product = Some(Versioned::new(
                listing,
                ProductListingStorageVersion::INITIAL,
            ));
            state.streams.push(TestStream {
                head: raw_head(
                    stream_id,
                    listing_source_id,
                    Some(product_listing_id),
                    Some(source_listing_id),
                ),
                revisions: VecDeque::from([crate::ports::ProductListingRawRevision {
                    acquired_at: None,
                    product_listing_raw_revision_id: revision_id,
                    product_listing_raw_stream_id: stream_id,
                    revision: 1,
                    input,
                }]),
            });
        }

        let result = handler(&state)
            .execute(NormalizeProductListingRawRevisionCommand {
                mode: NormalizeProductListingRawRevisionMode::RawRevision {
                    product_listing_raw_stream_id: stream_id,
                    product_listing_raw_revision_id: revision_id,
                    revision: 1,
                },
                max_revisions_per_stream: 1,
                pending_stream_limit: 1,
            })
            .await?;

        assert!(matches!(
            result.revisions.as_slice(),
            [revision]
                if revision.revision == 1
                    && revision.outcome == ProductListingRawNormalizationOutcome::Applied
        ));
        let state = lock(&state);
        let updated = state
            .updated_products
            .first()
            .ok_or_else(|| std::io::Error::other("canonical update was not recorded"))?;
        assert_eq!(Some(&auction), updated.auction());
        let Some(ProductListingPrice::Monetary(price)) = updated.pricing().price else {
            return Err(std::io::Error::other("normalized price was not persisted").into());
        };
        assert_eq!(25_000, u64::from(price.monetary_amount));
        assert_eq!("€", price.currency.currency_symbol());
        assert_eq!(1, state.completions.len());
        assert_eq!(1, state.commits);
        Ok(())
    }
}
