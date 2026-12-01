//! Pushes a user's lifecycle properties right after their grant was applied, so a new contact
//! has them before its first lifecycle email. The scheduled sync retries any push this misses.

use crate::{
    ports::{
        MarketingLifecyclePropertyError, MarketingLifecyclePropertyWriter,
        MarketingLifecyclePushLedger, MarketingLifecycleSnapshotReader,
        MarketingLifecycleStoreError,
    },
    use_cases::commands::marketing_lifecycle_push::{
        MarketingLifecyclePushOutcome, MarketingLifecycleStepError, push_snapshot,
    },
};
use user_core::marketing_consent_sync_intent_id::MarketingConsentSyncIntentId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketingLifecyclePushAfterGrant {
    Pushed(MarketingLifecyclePushOutcome),
    /// The intent is not the latest consent intent of a consenting user, or not an applied
    /// grant: nothing to push.
    NotEligible,
}

#[derive(Debug, thiserror::Error)]
pub enum PushMarketingLifecyclePropertiesAfterGrantError {
    #[error("lifecycle property store failed")]
    Store(#[source] MarketingLifecycleStoreError),
    #[error("lifecycle property provider failed")]
    Provider(#[source] MarketingLifecyclePropertyError),
}

#[async_trait::async_trait]
pub trait PushMarketingLifecyclePropertiesAfterGrantUseCase: Send + Sync {
    async fn execute(
        &self,
        intent_id: MarketingConsentSyncIntentId,
    ) -> Result<MarketingLifecyclePushAfterGrant, PushMarketingLifecyclePropertiesAfterGrantError>;
}

pub struct PushMarketingLifecyclePropertiesAfterGrantHandler<R, L, W> {
    reader: R,
    ledger: L,
    writer: W,
}

impl<R, L, W> PushMarketingLifecyclePropertiesAfterGrantHandler<R, L, W> {
    pub fn new(reader: R, ledger: L, writer: W) -> Self {
        Self {
            reader,
            ledger,
            writer,
        }
    }
}

#[async_trait::async_trait]
impl<R, L, W> PushMarketingLifecyclePropertiesAfterGrantUseCase
    for PushMarketingLifecyclePropertiesAfterGrantHandler<R, L, W>
where
    R: MarketingLifecycleSnapshotReader,
    L: MarketingLifecyclePushLedger,
    W: MarketingLifecyclePropertyWriter,
{
    async fn execute(
        &self,
        intent_id: MarketingConsentSyncIntentId,
    ) -> Result<MarketingLifecyclePushAfterGrant, PushMarketingLifecyclePropertiesAfterGrantError>
    {
        let Some(snapshot) = self
            .reader
            .eligible_by_grant(intent_id)
            .await
            .map_err(PushMarketingLifecyclePropertiesAfterGrantError::Store)?
        else {
            return Ok(MarketingLifecyclePushAfterGrant::NotEligible);
        };
        push_snapshot(&self.writer, &self.ledger, &snapshot)
            .await
            .map(MarketingLifecyclePushAfterGrant::Pushed)
            .map_err(|error| match error {
                MarketingLifecycleStepError::Store(source) => {
                    PushMarketingLifecyclePropertiesAfterGrantError::Store(source)
                }
                MarketingLifecycleStepError::Provider(source) => {
                    PushMarketingLifecyclePropertiesAfterGrantError::Provider(source)
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{MarketingLifecycleSnapshot, MarketingLifecycleWithdrawal};
    use crate::use_cases::commands::marketing_lifecycle_push::test_support::*;
    use std::num::NonZeroU16;
    use user_core::user_id::UserId;

    struct FakeReader(Option<MarketingLifecycleSnapshot>);

    #[async_trait::async_trait]
    impl MarketingLifecycleSnapshotReader for FakeReader {
        async fn eligible_after(
            &self,
            _: Option<UserId>,
            _: NonZeroU16,
        ) -> Result<Vec<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError> {
            unreachable!("the push reads one grant")
        }

        async fn eligible_by_grant(
            &self,
            _: MarketingConsentSyncIntentId,
        ) -> Result<Option<MarketingLifecycleSnapshot>, MarketingLifecycleStoreError> {
            Ok(self.0.clone())
        }

        async fn withdrawn_after(
            &self,
            _: Option<UserId>,
            _: NonZeroU16,
        ) -> Result<Vec<MarketingLifecycleWithdrawal>, MarketingLifecycleStoreError> {
            unreachable!("the push reads one grant")
        }
    }

    fn handler(
        snapshot: Option<MarketingLifecycleSnapshot>,
        writer: FakeWriter,
    ) -> PushMarketingLifecyclePropertiesAfterGrantHandler<FakeReader, FakeLedger, FakeWriter> {
        PushMarketingLifecyclePropertiesAfterGrantHandler::new(
            FakeReader(snapshot),
            FakeLedger::default(),
            writer,
        )
    }

    #[tokio::test]
    async fn should_push_the_user_of_an_applied_grant() {
        let user_id = UserId::new();
        let handler = handler(Some(snapshot(user_id)), FakeWriter::default());

        let outcome = handler
            .execute(MarketingConsentSyncIntentId::new())
            .await
            .unwrap();

        assert_eq!(
            MarketingLifecyclePushAfterGrant::Pushed(MarketingLifecyclePushOutcome::Pushed),
            outcome
        );
        assert_eq!(
            vec![LedgerCall::Record(
                contact(user_id),
                snapshot(user_id).properties()
            )],
            handler.ledger.calls()
        );
    }

    #[tokio::test]
    async fn should_write_nothing_when_the_grant_is_not_eligible() {
        let handler = handler(None, FakeWriter::default());

        let outcome = handler
            .execute(MarketingConsentSyncIntentId::new())
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushAfterGrant::NotEligible, outcome);
        assert!(handler.writer.calls().is_empty());
    }

    #[tokio::test]
    async fn should_report_a_provider_failure() {
        let handler = handler(
            Some(snapshot(UserId::new())),
            FakeWriter::answering([Err(MarketingLifecyclePropertyError::Unavailable)]),
        );

        let error = handler
            .execute(MarketingConsentSyncIntentId::new())
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            PushMarketingLifecyclePropertiesAfterGrantError::Provider(
                MarketingLifecyclePropertyError::Unavailable
            )
        ));
        assert!(handler.ledger.calls().is_empty());
    }
}
