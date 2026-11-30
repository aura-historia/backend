use application::error::BoxError;
use time::{Date, OffsetDateTime};
use user_core::user_id::UserId;

#[derive(Debug, thiserror::Error)]
pub enum UserActivityWriteError {
    #[error("temporary user activity write failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
}

/// Writes the last day a user was active. Activity is no account change: the write leaves the
/// account's version and update time alone, so it never conflicts with an account update.
#[async_trait::async_trait]
pub trait UserActivityWriter: Send + Sync {
    /// Records `day` unless the same or a later day is recorded, so a late write never moves
    /// the day back. A missing user records nothing.
    async fn record_active_day(
        &self,
        user_id: UserId,
        day: Date,
    ) -> Result<(), UserActivityWriteError>;
}

pub trait UserActivityClock: Send + Sync {
    fn today_utc(&self) -> Date;
}

#[derive(Clone, Copy, Default)]
pub struct SystemUserActivityClock;

impl UserActivityClock for SystemUserActivityClock {
    fn today_utc(&self) -> Date {
        OffsetDateTime::now_utc().date()
    }
}
