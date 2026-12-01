//! The per-user steps both lifecycle property use cases share: push a changed snapshot and
//! record it, or clear a withdrawn contact and forget its record. Provider I/O happens outside
//! any transaction; the ledger is written only after the provider accepted the write.

use crate::ports::{
    MarketingLifecycleContact, MarketingLifecycleContactWrite, MarketingLifecyclePropertyError,
    MarketingLifecyclePropertyWriter, MarketingLifecyclePushLedger, MarketingLifecycleSnapshot,
    MarketingLifecycleStoreError, MarketingLifecycleWithdrawal,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketingLifecyclePushOutcome {
    Pushed,
    /// The last push wrote the same properties to the same contact after the latest grant; no
    /// provider call was made.
    Unchanged,
    /// No contact has the user's email; nothing was written or recorded.
    SkippedMissingContact,
    /// The contact has another ID than recorded, belongs to another account or, without a
    /// recorded ID, is not subscribed; nothing was written or recorded.
    SkippedOtherContact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketingLifecycleClearOutcome {
    Cleared,
    /// The contact is gone, has another ID or belongs to another account now: nothing was
    /// written, and the record was dropped.
    ForgottenWithoutWrite,
}

#[derive(Debug, thiserror::Error)]
pub enum MarketingLifecycleStepError {
    #[error("lifecycle property store failed")]
    Store(#[source] MarketingLifecycleStoreError),
    #[error("lifecycle property provider failed")]
    Provider(#[source] MarketingLifecyclePropertyError),
}

pub(crate) async fn push_snapshot<W, L>(
    writer: &W,
    ledger: &L,
    snapshot: &MarketingLifecycleSnapshot,
) -> Result<MarketingLifecyclePushOutcome, MarketingLifecycleStepError>
where
    W: MarketingLifecyclePropertyWriter + ?Sized,
    L: MarketingLifecyclePushLedger + ?Sized,
{
    if snapshot.is_pushed() {
        return Ok(MarketingLifecyclePushOutcome::Unchanged);
    }
    let properties = snapshot.properties();
    let target = &snapshot.target;
    let written = writer
        .write(target, &properties)
        .await
        .map_err(MarketingLifecycleStepError::Provider)?;
    Ok(match written {
        MarketingLifecycleContactWrite::Written { contact_id } => {
            let contact = MarketingLifecycleContact {
                user_id: target.user_id,
                email: target.email.clone(),
                contact_id,
            };
            ledger
                .record(&contact, &properties)
                .await
                .map_err(MarketingLifecycleStepError::Store)?;
            MarketingLifecyclePushOutcome::Pushed
        }
        MarketingLifecycleContactWrite::ContactMissing => {
            MarketingLifecyclePushOutcome::SkippedMissingContact
        }
        MarketingLifecycleContactWrite::ContactMismatch
        | MarketingLifecycleContactWrite::OtherAccount
        | MarketingLifecycleContactWrite::Unconfirmed => {
            MarketingLifecyclePushOutcome::SkippedOtherContact
        }
    })
}

pub(crate) async fn clear_withdrawal<W, L>(
    writer: &W,
    ledger: &L,
    withdrawal: &MarketingLifecycleWithdrawal,
) -> Result<MarketingLifecycleClearOutcome, MarketingLifecycleStepError>
where
    W: MarketingLifecyclePropertyWriter + ?Sized,
    L: MarketingLifecyclePushLedger + ?Sized,
{
    let cleared = writer
        .clear(&withdrawal.contact)
        .await
        .map_err(MarketingLifecycleStepError::Provider)?;
    let forgotten = ledger
        .forget(withdrawal)
        .await
        .map_err(MarketingLifecycleStepError::Store)?;
    if !forgotten {
        // The user granted again and was pushed while this clear ran, which may have reset that
        // push: keep the newer record for a later clear, but push the user again.
        ledger
            .mark_stale(withdrawal.contact.user_id)
            .await
            .map_err(MarketingLifecycleStepError::Store)?;
    }
    Ok(match cleared {
        MarketingLifecycleContactWrite::Written { .. } => MarketingLifecycleClearOutcome::Cleared,
        MarketingLifecycleContactWrite::ContactMissing
        | MarketingLifecycleContactWrite::ContactMismatch
        | MarketingLifecycleContactWrite::OtherAccount
        | MarketingLifecycleContactWrite::Unconfirmed => {
            MarketingLifecycleClearOutcome::ForgottenWithoutWrite
        }
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use crate::ports::{
        MarketingLifecycleContact, MarketingLifecycleContactWrite, MarketingLifecycleProperties,
        MarketingLifecyclePropertyError, MarketingLifecyclePropertyWriter, MarketingLifecyclePush,
        MarketingLifecyclePushLedger, MarketingLifecyclePushTarget, MarketingLifecycleSnapshot,
        MarketingLifecycleStoreError, MarketingLifecycleWithdrawal,
    };
    use std::{collections::VecDeque, sync::Mutex};
    use time::macros::{date, datetime};
    use user_core::{tier::UserTier, user_id::UserId};

    pub(crate) const CONTACT_ID: &str = "contact-1";

    pub(crate) fn contact(user_id: UserId) -> MarketingLifecycleContact {
        MarketingLifecycleContact {
            user_id,
            email: "ada@example.com".try_into().unwrap(),
            contact_id: CONTACT_ID.to_owned(),
        }
    }

    pub(crate) fn snapshot(user_id: UserId) -> MarketingLifecycleSnapshot {
        MarketingLifecycleSnapshot {
            target: MarketingLifecyclePushTarget {
                user_id,
                email: "ada@example.com".try_into().unwrap(),
                contact_id: Some(CONTACT_ID.to_owned()),
            },
            grant_applied_at: Some(datetime!(2026-11-02 10:05 UTC)),
            language: None,
            account_created_at: datetime!(2026-11-02 10:00 UTC),
            tier: UserTier::Free,
            search_alert_count: 1,
            rated_match_count: 0,
            watchlist_count: 2,
            last_active_on: Some(date!(2026 - 11 - 02)),
            activity_recorded_since: date!(2026 - 11 - 01),
            observed_on: date!(2026 - 11 - 03),
            last_push: None,
        }
    }

    /// The snapshot as a push after its grant left it.
    pub(crate) fn pushed(mut snapshot: MarketingLifecycleSnapshot) -> MarketingLifecycleSnapshot {
        snapshot.last_push = Some(MarketingLifecyclePush {
            contact_id: CONTACT_ID.to_owned(),
            properties: snapshot.properties(),
            pushed_at: datetime!(2026-11-02 10:06 UTC),
        });
        snapshot
    }

    pub(crate) fn withdrawal(user_id: UserId) -> MarketingLifecycleWithdrawal {
        MarketingLifecycleWithdrawal {
            contact: contact(user_id),
            pushed_at: datetime!(2026-11-03 10:00 UTC),
        }
    }

    pub(crate) fn written() -> MarketingLifecycleContactWrite {
        MarketingLifecycleContactWrite::Written {
            contact_id: CONTACT_ID.to_owned(),
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum ProviderCall {
        Write(UserId, MarketingLifecycleProperties),
        Clear(UserId),
    }

    type ProviderResult = Result<MarketingLifecycleContactWrite, MarketingLifecyclePropertyError>;

    /// Answers each call with the next scripted result, or a write once the script is empty.
    #[derive(Default)]
    pub(crate) struct FakeWriter {
        pub(crate) results: Mutex<VecDeque<ProviderResult>>,
        pub(crate) calls: Mutex<Vec<ProviderCall>>,
    }

    impl FakeWriter {
        pub(crate) fn answering(results: impl IntoIterator<Item = ProviderResult>) -> Self {
            Self {
                results: Mutex::new(results.into_iter().collect()),
                calls: Mutex::default(),
            }
        }

        pub(crate) fn calls(&self) -> Vec<ProviderCall> {
            self.calls.lock().unwrap().clone()
        }

        fn next(&self) -> ProviderResult {
            self.results
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Ok(written()))
        }
    }

    #[async_trait::async_trait]
    impl MarketingLifecyclePropertyWriter for FakeWriter {
        async fn write(
            &self,
            target: &MarketingLifecyclePushTarget,
            properties: &MarketingLifecycleProperties,
        ) -> ProviderResult {
            self.calls
                .lock()
                .unwrap()
                .push(ProviderCall::Write(target.user_id, properties.clone()));
            self.next()
        }

        async fn clear(&self, contact: &MarketingLifecycleContact) -> ProviderResult {
            self.calls
                .lock()
                .unwrap()
                .push(ProviderCall::Clear(contact.user_id));
            self.next()
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum LedgerCall {
        Record(MarketingLifecycleContact, MarketingLifecycleProperties),
        Forget(UserId),
        MarkStale(UserId),
        Defer(UserId),
        DeferClear(UserId),
    }

    pub(crate) struct FakeLedger {
        pub(crate) calls: Mutex<Vec<LedgerCall>>,
        pub(crate) fail: bool,
        /// What `forget` answers: whether the record was still the one read.
        pub(crate) forgets: bool,
    }

    impl Default for FakeLedger {
        fn default() -> Self {
            Self {
                calls: Mutex::default(),
                fail: false,
                forgets: true,
            }
        }
    }

    impl FakeLedger {
        pub(crate) fn calls(&self) -> Vec<LedgerCall> {
            self.calls.lock().unwrap().clone()
        }

        fn result(&self, call: LedgerCall) -> Result<(), MarketingLifecycleStoreError> {
            self.calls.lock().unwrap().push(call);
            if self.fail {
                Err(MarketingLifecycleStoreError::TemporarilyUnavailable {
                    source: application::error::static_error("ledger down"),
                })
            } else {
                Ok(())
            }
        }
    }

    #[async_trait::async_trait]
    impl MarketingLifecyclePushLedger for FakeLedger {
        async fn record(
            &self,
            contact: &MarketingLifecycleContact,
            properties: &MarketingLifecycleProperties,
        ) -> Result<(), MarketingLifecycleStoreError> {
            self.result(LedgerCall::Record(contact.clone(), properties.clone()))
        }

        async fn forget(
            &self,
            withdrawal: &MarketingLifecycleWithdrawal,
        ) -> Result<bool, MarketingLifecycleStoreError> {
            self.result(LedgerCall::Forget(withdrawal.contact.user_id))
                .map(|()| self.forgets)
        }

        async fn mark_stale(&self, user_id: UserId) -> Result<(), MarketingLifecycleStoreError> {
            self.result(LedgerCall::MarkStale(user_id))
        }

        async fn defer(
            &self,
            user_id: UserId,
            _: time::Duration,
        ) -> Result<(), MarketingLifecycleStoreError> {
            self.result(LedgerCall::Defer(user_id))
        }

        async fn defer_clear(
            &self,
            withdrawal: &MarketingLifecycleWithdrawal,
            _: time::Duration,
        ) -> Result<(), MarketingLifecycleStoreError> {
            self.result(LedgerCall::DeferClear(withdrawal.contact.user_id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::ports::{LifecycleEngagement, LifecycleLanguage};
    use time::macros::{date, datetime};
    use user_core::user_id::UserId;

    #[tokio::test]
    async fn should_make_no_provider_call_when_the_snapshot_is_unchanged() {
        let writer = FakeWriter::default();
        let ledger = FakeLedger::default();

        let outcome = push_snapshot(&writer, &ledger, &pushed(snapshot(UserId::new())))
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Unchanged, outcome);
        assert!(writer.calls().is_empty());
        assert!(ledger.calls().is_empty());
    }

    #[tokio::test]
    async fn should_push_and_record_when_a_count_changed() {
        let user_id = UserId::new();
        let mut changed = pushed(snapshot(user_id));
        changed.rated_match_count = 1;
        let writer = FakeWriter::default();
        let ledger = FakeLedger::default();

        let outcome = push_snapshot(&writer, &ledger, &changed).await.unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Pushed, outcome);
        assert_eq!(
            vec![ProviderCall::Write(user_id, changed.properties())],
            writer.calls()
        );
        assert_eq!(
            vec![LedgerCall::Record(contact(user_id), changed.properties())],
            ledger.calls()
        );
    }

    #[tokio::test]
    async fn should_push_when_the_engagement_stage_changed() {
        let user_id = UserId::new();
        let mut dormant = pushed(snapshot(user_id));
        dormant.observed_on = date!(2026 - 12 - 02);
        let writer = FakeWriter::default();

        let outcome = push_snapshot(&writer, &FakeLedger::default(), &dormant)
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Pushed, outcome);
        let calls = writer.calls();
        let [ProviderCall::Write(_, properties)] = calls.as_slice() else {
            panic!("expected one write");
        };
        assert_eq!(LifecycleEngagement::Dormant, properties.engagement);
    }

    #[tokio::test]
    async fn should_make_no_provider_call_when_a_visit_keeps_the_engagement_stage() {
        let mut visited = pushed(snapshot(UserId::new()));
        visited.last_active_on = Some(visited.observed_on);
        let writer = FakeWriter::default();

        let outcome = push_snapshot(&writer, &FakeLedger::default(), &visited)
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Unchanged, outcome);
        assert!(writer.calls().is_empty());
    }

    #[tokio::test]
    async fn should_push_again_when_the_grant_recorded_another_contact() {
        let mut moved = pushed(snapshot(UserId::new()));
        moved.target.contact_id = Some("contact-2".to_owned());
        let writer = FakeWriter::default();

        let outcome = push_snapshot(&writer, &FakeLedger::default(), &moved)
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Pushed, outcome);
        assert_eq!(1, writer.calls().len());
    }

    #[tokio::test]
    async fn should_push_again_after_a_newer_grant_that_may_have_overwritten_the_profile() {
        let mut regranted = pushed(snapshot(UserId::new()));
        regranted.grant_applied_at = Some(datetime!(2026-11-04 08:00 UTC));
        let writer = FakeWriter::default();

        let outcome = push_snapshot(&writer, &FakeLedger::default(), &regranted)
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Pushed, outcome);
        assert_eq!(1, writer.calls().len());
    }

    #[tokio::test]
    async fn should_keep_a_push_current_once_housekeeping_removed_the_grant() {
        let mut housekept = pushed(snapshot(UserId::new()));
        housekept.grant_applied_at = None;
        let writer = FakeWriter::default();

        let outcome = push_snapshot(&writer, &FakeLedger::default(), &housekept)
            .await
            .unwrap();

        assert_eq!(MarketingLifecyclePushOutcome::Unchanged, outcome);
        assert!(writer.calls().is_empty());
    }

    #[tokio::test]
    async fn should_push_a_contact_that_was_never_pushed_in_the_english_lane_without_language() {
        let user_id = UserId::new();
        let writer = FakeWriter::default();

        push_snapshot(&writer, &FakeLedger::default(), &snapshot(user_id))
            .await
            .unwrap();

        let calls = writer.calls();
        let [ProviderCall::Write(written_for, properties)] = calls.as_slice() else {
            panic!("expected one write");
        };
        assert_eq!(user_id, *written_for);
        assert_eq!(LifecycleLanguage::En, properties.language);
    }

    #[tokio::test]
    async fn should_record_the_contact_the_provider_confirmed_when_none_was_recorded() {
        let mut unrecorded = snapshot(UserId::new());
        unrecorded.target.contact_id = None;
        unrecorded.grant_applied_at = None;
        let writer = FakeWriter::answering([Ok(MarketingLifecycleContactWrite::Written {
            contact_id: "contact-found".to_owned(),
        })]);
        let ledger = FakeLedger::default();

        push_snapshot(&writer, &ledger, &unrecorded).await.unwrap();

        let calls = ledger.calls();
        let [LedgerCall::Record(recorded, _)] = calls.as_slice() else {
            panic!("expected one record");
        };
        assert_eq!("contact-found", recorded.contact_id);
    }

    #[tokio::test]
    async fn should_record_nothing_when_the_contact_is_missing_or_another() {
        for (found, expected) in [
            (
                MarketingLifecycleContactWrite::ContactMissing,
                MarketingLifecyclePushOutcome::SkippedMissingContact,
            ),
            (
                MarketingLifecycleContactWrite::ContactMismatch,
                MarketingLifecyclePushOutcome::SkippedOtherContact,
            ),
            (
                MarketingLifecycleContactWrite::Unconfirmed,
                MarketingLifecyclePushOutcome::SkippedOtherContact,
            ),
        ] {
            let ledger = FakeLedger::default();

            let outcome = push_snapshot(
                &FakeWriter::answering([Ok(found)]),
                &ledger,
                &snapshot(UserId::new()),
            )
            .await
            .unwrap();

            assert_eq!(expected, outcome);
            assert!(ledger.calls().is_empty());
        }
    }

    #[tokio::test]
    async fn should_record_nothing_when_the_provider_fails() {
        let ledger = FakeLedger::default();

        let error = push_snapshot(
            &FakeWriter::answering([Err(MarketingLifecyclePropertyError::Unavailable)]),
            &ledger,
            &snapshot(UserId::new()),
        )
        .await
        .unwrap_err();

        assert!(matches!(
            error,
            MarketingLifecycleStepError::Provider(MarketingLifecyclePropertyError::Unavailable)
        ));
        assert!(ledger.calls().is_empty());
    }

    #[tokio::test]
    async fn should_clear_a_withdrawn_contact_and_forget_its_record() {
        let user_id = UserId::new();
        let writer = FakeWriter::default();
        let ledger = FakeLedger::default();

        let outcome = clear_withdrawal(&writer, &ledger, &withdrawal(user_id))
            .await
            .unwrap();

        assert_eq!(MarketingLifecycleClearOutcome::Cleared, outcome);
        assert_eq!(vec![ProviderCall::Clear(user_id)], writer.calls());
        assert_eq!(vec![LedgerCall::Forget(user_id)], ledger.calls());
    }

    #[tokio::test]
    async fn should_mark_a_newer_push_stale_when_the_clear_raced_it() {
        let user_id = UserId::new();
        let ledger = FakeLedger {
            forgets: false,
            ..FakeLedger::default()
        };

        clear_withdrawal(&FakeWriter::default(), &ledger, &withdrawal(user_id))
            .await
            .unwrap();

        assert_eq!(
            vec![LedgerCall::Forget(user_id), LedgerCall::MarkStale(user_id)],
            ledger.calls()
        );
    }

    #[tokio::test]
    async fn should_forget_without_writing_when_the_contact_is_not_the_users_any_more() {
        for found in [
            MarketingLifecycleContactWrite::ContactMissing,
            MarketingLifecycleContactWrite::ContactMismatch,
            MarketingLifecycleContactWrite::OtherAccount,
        ] {
            let user_id = UserId::new();
            let ledger = FakeLedger::default();

            let outcome = clear_withdrawal(
                &FakeWriter::answering([Ok(found)]),
                &ledger,
                &withdrawal(user_id),
            )
            .await
            .unwrap();

            assert_eq!(
                MarketingLifecycleClearOutcome::ForgottenWithoutWrite,
                outcome
            );
            assert_eq!(vec![LedgerCall::Forget(user_id)], ledger.calls());
        }
    }

    #[tokio::test]
    async fn should_keep_the_record_when_clearing_fails() {
        let ledger = FakeLedger::default();

        let error = clear_withdrawal(
            &FakeWriter::answering([Err(MarketingLifecyclePropertyError::Protocol {
                status: Some(500),
            })]),
            &ledger,
            &withdrawal(UserId::new()),
        )
        .await
        .unwrap_err();

        assert!(matches!(error, MarketingLifecycleStepError::Provider(_)));
        assert!(ledger.calls().is_empty());
    }
}
