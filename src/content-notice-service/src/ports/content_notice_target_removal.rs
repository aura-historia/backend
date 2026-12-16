use application::error::BoxError;
use content_notice_core::{
    content_notice_decision::ContentNoticeRemovalEffect, content_notice_id::ContentNoticeId,
    content_notice_target::ContentNoticeTarget,
};
use time::OffsetDateTime;
use user_core::user_id::UserId;

/// The removal an approved notice applies to its target: a listing source is withdrawn, a listing
/// taken down, each with reason `CONTENT_NOTICE` and the notice's ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentNoticeRemoval {
    pub content_notice_id: ContentNoticeId,
    pub target: ContentNoticeTarget,
    pub decided_at: OffsetDateTime,
    pub decided_by: UserId,
}

#[derive(Debug, thiserror::Error)]
pub enum ContentNoticeTargetRemovalError {
    /// The target changed while the decision removed it; deciding again may succeed.
    #[error("content notice target changed concurrently")]
    ConcurrencyConflict,
    #[error("temporary content notice target removal failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted content notice target state")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("internal content notice target removal failure")]
    Internal {
        #[source]
        source: BoxError,
    },
}

/// Removes a notice's target in the decision's transaction, so the removal commits or rolls back
/// with the decision. On any error the caller must roll the transaction back.
#[async_trait::async_trait]
pub trait ContentNoticeTargetRemoval: Send {
    async fn remove(
        &mut self,
        removal: ContentNoticeRemoval,
    ) -> Result<ContentNoticeRemovalEffect, ContentNoticeTargetRemovalError>;
}

pub trait ContentNoticeTargetRemovalFactory<Tx>: Send + Sync {
    fn in_transaction<'tx>(&'tx self, tx: &'tx mut Tx) -> impl ContentNoticeTargetRemoval + 'tx;
}
