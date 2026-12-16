use application::error::BoxError;
use content_notice_core::{content_notice::ContentNotice, content_notice_id::ContentNoticeId};
use domain_primitives::versioned::Versioned;
use time::OffsetDateTime;

domain_primitives::version_newtype!(ContentNoticeStorageVersion, no_serde);
pub type VersionedContentNotice = Versioned<ContentNotice, ContentNoticeStorageVersion>;

/// SHA-256 digest that identifies a submission for the submission rules. The submission use
/// case defines what it covers; storage only keeps it beside the notice.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentNoticeSubmissionFingerprint([u8; 32]);

impl ContentNoticeSubmissionFingerprint {
    pub const fn from_sha256(digest: [u8; 32]) -> Self {
        Self(digest)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for ContentNoticeSubmissionFingerprint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("ContentNoticeSubmissionFingerprint")
            .field(&"<redacted>")
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ContentNoticeRepositoryError {
    /// The stored notice no longer has the version a write expected.
    #[error("concurrent content notice update")]
    ConcurrencyConflict,
    #[error("temporary content notice persistence failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted content notice state")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal content notice persistence failure")]
    Internal {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait ContentNoticeRepository: Send {
    /// Stores a new notice, created and last updated at `created`, the submission time the
    /// submission limits decided with.
    async fn insert(
        &mut self,
        notice: &ContentNotice,
        fingerprint: ContentNoticeSubmissionFingerprint,
        created: OffsetDateTime,
    ) -> Result<VersionedContentNotice, ContentNoticeRepositoryError>;

    async fn find_by_id(
        &mut self,
        id: ContentNoticeId,
    ) -> Result<Option<VersionedContentNotice>, ContentNoticeRepositoryError>;

    /// Reads the notice and locks it until the caller's transaction ends, so concurrent decisions
    /// on one notice are serialized.
    async fn find_by_id_for_update(
        &mut self,
        id: ContentNoticeId,
    ) -> Result<Option<VersionedContentNotice>, ContentNoticeRepositoryError>;

    /// Stores the decision of `notice`, last updated at its decision time, if the stored notice
    /// still has version `expected`; otherwise
    /// [`ContentNoticeRepositoryError::ConcurrencyConflict`].
    async fn record_decision(
        &mut self,
        notice: &ContentNotice,
        expected: ContentNoticeStorageVersion,
    ) -> Result<VersionedContentNotice, ContentNoticeRepositoryError>;
}

pub trait ContentNoticeRepositoryFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ContentNoticeRepository + 'tx;
}
