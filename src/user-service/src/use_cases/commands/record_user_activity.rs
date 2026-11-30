//! Records the last UTC day a user was active, for the admin user overview and the marketing
//! engagement stage; `docs/account-lifecycle.md` owns what counts and how long it is kept.

use crate::ports::{UserActivityClock, UserActivityWriter};
use application::operation_context::OperationContext;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};
use time::Date;
use user_core::user_id::UserId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordUserActivityCommand {
    /// The user an authentication just resolved for a request the person made.
    pub user_id: UserId,
}

/// Best effort: a failed write is logged and never fails the request that caused it.
#[async_trait::async_trait]
pub trait RecordUserActivityUseCase: Send + Sync {
    async fn execute(&self, context: &OperationContext, command: RecordUserActivityCommand);
}

/// Writes each user at most once per UTC day and process. The handler lives as long as the
/// process, so it remembers the users it recorded today and skips their later requests.
pub struct RecordUserActivityHandler<W, C> {
    writer: W,
    clock: C,
    recorded: Mutex<RecordedDay>,
}

/// The users recorded on one day; a new day starts empty, which keeps the set to that day's
/// active users.
#[derive(Default)]
struct RecordedDay {
    day: Option<Date>,
    users: HashSet<UserId>,
}

impl<W, C> RecordUserActivityHandler<W, C> {
    pub fn new(writer: W, clock: C) -> Self {
        Self {
            writer,
            clock,
            recorded: Mutex::new(RecordedDay::default()),
        }
    }

    /// Marks the user as recorded on `day`; false when they already are. Marking before the
    /// write keeps concurrent requests of one user to a single write.
    fn mark(&self, user_id: UserId, day: Date) -> bool {
        let mut recorded = self.recorded();
        if recorded.day != Some(day) {
            *recorded = RecordedDay {
                day: Some(day),
                users: HashSet::new(),
            };
        }
        recorded.users.insert(user_id)
    }

    /// Lets the user's next request on `day` try again after a failed write.
    fn unmark(&self, user_id: UserId, day: Date) {
        let mut recorded = self.recorded();
        if recorded.day == Some(day) {
            recorded.users.remove(&user_id);
        }
    }

    fn recorded(&self) -> MutexGuard<'_, RecordedDay> {
        self.recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait::async_trait]
impl<W, C> RecordUserActivityUseCase for RecordUserActivityHandler<W, C>
where
    W: UserActivityWriter,
    C: UserActivityClock,
{
    async fn execute(&self, context: &OperationContext, command: RecordUserActivityCommand) {
        let day = self.clock.today_utc();
        if !self.mark(command.user_id, day) {
            return;
        }
        if let Err(error) = self.writer.record_active_day(command.user_id, day).await {
            self.unmark(command.user_id, day);
            // No user data: the day of a user is personal, and the error carries none.
            tracing::warn!(
                event = "user.activity_recorded",
                action = "record_user_activity",
                request_id = %context.request_id,
                correlation_id = %context.correlation_id,
                error_category = %error,
                outcome = "failure",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::UserActivityWriteError;
    use application::error::static_error;
    use application::operation_context::{CorrelationId, Principal, RequestId};
    use std::sync::Arc;
    use time::macros::date;

    #[derive(Default)]
    struct State {
        today: Option<Date>,
        writes: Vec<(UserId, Date)>,
        failing: bool,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<State>>);

    impl Fake {
        fn state(&self) -> MutexGuard<'_, State> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    }

    #[async_trait::async_trait]
    impl UserActivityWriter for Fake {
        async fn record_active_day(
            &self,
            user_id: UserId,
            day: Date,
        ) -> Result<(), UserActivityWriteError> {
            let mut state = self.state();
            state.writes.push((user_id, day));
            if state.failing {
                return Err(UserActivityWriteError::TemporarilyUnavailable {
                    source: static_error("database unavailable"),
                });
            }
            Ok(())
        }
    }

    impl UserActivityClock for Fake {
        fn today_utc(&self) -> Date {
            self.state().today.unwrap_or(date!(2026 - 11 - 30))
        }
    }

    fn handler(fake: &Fake) -> RecordUserActivityHandler<Fake, Fake> {
        RecordUserActivityHandler::new(fake.clone(), fake.clone())
    }

    async fn record(handler: &RecordUserActivityHandler<Fake, Fake>, user_id: UserId) {
        let context = OperationContext {
            principal: Principal::User(user_id),
            request_id: RequestId::from("req-1"),
            correlation_id: CorrelationId::from("corr-1"),
        };
        handler
            .execute(&context, RecordUserActivityCommand { user_id })
            .await;
    }

    #[tokio::test]
    async fn should_write_once_when_a_user_makes_repeated_requests_on_one_day() {
        let fake = Fake::default();
        let handler = handler(&fake);
        let (user, other) = (UserId::new(), UserId::new());

        record(&handler, user).await;
        record(&handler, user).await;
        record(&handler, other).await;
        record(&handler, user).await;

        assert_eq!(
            vec![
                (user, date!(2026 - 11 - 30)),
                (other, date!(2026 - 11 - 30))
            ],
            fake.state().writes
        );
    }

    #[tokio::test]
    async fn should_write_again_when_a_new_utc_day_starts() {
        let fake = Fake::default();
        let handler = handler(&fake);
        let user = UserId::new();

        record(&handler, user).await;
        fake.state().today = Some(date!(2026 - 12 - 01));
        record(&handler, user).await;
        record(&handler, user).await;

        assert_eq!(
            vec![(user, date!(2026 - 11 - 30)), (user, date!(2026 - 12 - 01))],
            fake.state().writes
        );
    }

    #[tokio::test]
    async fn should_retry_on_the_next_request_when_a_write_fails() {
        let fake = Fake::default();
        let handler = handler(&fake);
        let user = UserId::new();
        fake.state().failing = true;

        record(&handler, user).await;
        fake.state().failing = false;
        record(&handler, user).await;
        record(&handler, user).await;

        assert_eq!(2, fake.state().writes.len());
    }
}
