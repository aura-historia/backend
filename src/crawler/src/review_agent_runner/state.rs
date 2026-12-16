//! What the runner keeps between runs in its state directory, besides its process ledger: the
//! pause a usage limit set, each review's cooldown after a pass that ended without a decision,
//! and when the last daily digest was written (`review-agent-runner-state.json`); and the lock
//! that lets one runner work at a time (`review-agent-runner.lock`). A state file that cannot be
//! read fails the run instead of forgetting a pause or a cooldown.

use super::envelope::UsageLimitKind;
use crate::CrawlerReviewId;
use listing_source_core::ListingSourceId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

pub const STATE_FILE: &str = "review-agent-runner-state.json";
pub const LOCK_FILE: &str = "review-agent-runner.lock";

/// The runner's pause after a usage limit of the CLI's login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
    pub limit: UsageLimitKind,
    /// Whether `until` is the reset time the CLI reported, not a guess.
    pub reported_reset: bool,
    /// Whether the runner paused before the limit, at the agents' share of the window, rather
    /// than after the CLI ran into it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paced: bool,
}

/// The runner's pause of its reviewer processes after the console's cap on the agents' decisions;
/// authors keep running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewerPause {
    /// When the console takes the agents' next decision, at the earliest.
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerState {
    #[serde(default)]
    pub paused: Option<Pause>,
    #[serde(default)]
    pub reviewer_paused: Option<ReviewerPause>,
    /// Until when each review waits before its next pass.
    #[serde(default)]
    pub cooldowns: BTreeMap<CrawlerReviewId, Cooldown>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub last_digest: Option<OffsetDateTime>,
    /// The failures of the qualifier the runner no longer starts, which a state written before its
    /// removal holds: read, so that such a state still loads, and never written again.
    #[serde(default, rename = "qualification_failures", skip_serializing)]
    retired_qualification_failures: BTreeMap<ListingSourceId, FailureStreak>,
    /// Each ListingSource whose terms processes ended without a decision: how many did since its
    /// last decision,
    /// and until when the source waits before its next one. Left out while empty, so a runner of
    /// an older build still reads the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms_failures: BTreeMap<ListingSourceId, FailureStreak>,
    /// Each ListingSource whose shop did not answer its robots.txt check: how many checks did since
    /// its last decision, and until when the source waits before its next one. Left out while empty, so a
    /// runner of an older build still reads the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub terms_unreachable: BTreeMap<ListingSourceId, FailureStreak>,
    /// Each review whose page classifier processes ended without a verdict: how many did in a
    /// row, and until when the review waits before its next one. Left out while empty, so a
    /// runner of an older build still reads the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classification_failures: BTreeMap<CrawlerReviewId, FailureStreak>,
    /// Each review whose final round waits for its shop, which did not answer when the round would
    /// have parked it: how many runs did in a row, and until when it waits. Left out while empty,
    /// so a runner of an older build still reads the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unreachable_shops: BTreeMap<CrawlerReviewId, FailureStreak>,
    /// Each review whose final round the runner left to a human: no agent process works it until
    /// a human acts on it or the hold ends. Left out while empty, so a runner of an older build
    /// still reads the state.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left_for_human: BTreeMap<CrawlerReviewId, LeftForHuman>,
}

/// A review the runner left to a human after its final round ended in a disagreement only a
/// human can settle: since when, and until when the agents leave it alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftForHuman {
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
}

/// A run of agent processes on one source or review that ended without a decision: how many in a
/// row, and until when the next one waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureStreak {
    pub in_a_row: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cooldown {
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
}

impl RunnerState {
    /// The pause in force at `now`, if any.
    pub fn pause_at(&self, now: OffsetDateTime) -> Option<Pause> {
        self.paused.filter(|pause| pause.until > now)
    }

    /// Each review's cooldown end, for selecting the reviews of a pass.
    pub fn cooldown_ends(&self) -> BTreeMap<CrawlerReviewId, OffsetDateTime> {
        self.cooldowns
            .iter()
            .map(|(review_id, cooldown)| (*review_id, cooldown.until))
            .collect()
    }

    /// Whether the agents leave `review_id` to a human at `now`: the runner left it to one after
    /// its final round, the hold has not ended, and no human acted on the review since, as
    /// `handed_back`, when a human last changed or judged it, says. A hold that ended or that a
    /// human answered is dropped, so the agents work the review again.
    pub fn holds_for_human(
        &mut self,
        review_id: CrawlerReviewId,
        handed_back: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> bool {
        let Some(hold) = self.left_for_human.get(&review_id) else {
            return false;
        };
        let holds = hold.until > now && handed_back.is_none_or(|handed| handed <= hold.since);
        if !holds {
            self.left_for_human.remove(&review_id);
        }
        holds
    }

    /// The reviewer pause in force at `now`, if any.
    pub fn reviewer_pause_at(&self, now: OffsetDateTime) -> Option<ReviewerPause> {
        self.reviewer_paused.filter(|pause| pause.until > now)
    }

    /// Forgets pauses and cooldowns that ended before `now`, and answers the reviewer pause that
    /// ended, so the caller can log its end once.
    pub fn expire(&mut self, now: OffsetDateTime) -> Option<ReviewerPause> {
        self.paused = self.pause_at(now);
        self.cooldowns.retain(|_, cooldown| cooldown.until > now);
        self.left_for_human.retain(|_, hold| hold.until > now);
        let ended = self.reviewer_paused.filter(|pause| pause.until <= now);
        self.reviewer_paused = self.reviewer_pause_at(now);
        ended
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("cannot read or write the runner's state {}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the runner's state {} is not the runner's state; fix or remove it", path.display())]
    Malformed {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

/// Reads the state in `state_dir`; a missing file is a fresh state.
pub fn load_state(state_dir: &Path) -> Result<RunnerState, StateError> {
    let path = state_dir.join(STATE_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|source| StateError::Malformed { path, source })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(RunnerState::default()),
        Err(source) => Err(StateError::Io { path, source }),
    }
}

/// Writes `state` to `state_dir` under a temporary name and renames it into place, so a reader
/// never sees a partial state.
pub fn save_state(state_dir: &Path, state: &RunnerState) -> Result<(), StateError> {
    let path = state_dir.join(STATE_FILE);
    let io_error = |source| StateError::Io {
        path: path.clone(),
        source,
    };
    let bytes = serde_json::to_vec_pretty(state).map_err(|source| StateError::Malformed {
        path: path.clone(),
        source,
    })?;
    let temporary = path.with_extension("json.tmp");
    let mut file = File::create(&temporary).map_err(io_error)?;
    file.write_all(&bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)?;
    std::fs::rename(&temporary, &path).map_err(io_error)
}

/// The lock one runner holds for its whole run; dropping it releases the lock.
#[derive(Debug)]
pub struct RunnerLock {
    _file: File,
}

impl RunnerLock {
    /// Takes the lock in `state_dir`, or `None` when another runner holds it.
    pub fn acquire(state_dir: &Path) -> Result<Option<Self>, StateError> {
        let path = state_dir.join(LOCK_FILE);
        let io_error = |source| StateError::Io {
            path: path.clone(),
            source,
        };
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(io_error)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(source)) => Err(io_error(source)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_agent_runner::ledger::tests::StateDirectory;
    use time::Duration;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-10-28 12:00 UTC);

    #[test]
    fn should_keep_pauses_cooldowns_and_the_last_digest_across_runs() {
        let directory = StateDirectory::new();
        let review_id = CrawlerReviewId::new();
        let state = RunnerState {
            paused: Some(Pause {
                until: NOW + Duration::hours(2),
                limit: UsageLimitKind::Weekly,
                reported_reset: true,
                paced: false,
            }),
            reviewer_paused: Some(ReviewerPause {
                until: NOW + Duration::minutes(45),
            }),
            cooldowns: BTreeMap::from([(
                review_id,
                Cooldown {
                    until: NOW + Duration::minutes(30),
                },
            )]),
            last_digest: Some(NOW - Duration::hours(3)),
            retired_qualification_failures: BTreeMap::new(),
            terms_failures: BTreeMap::from([(
                ListingSourceId::new(),
                FailureStreak {
                    in_a_row: 2,
                    until: NOW + Duration::hours(3),
                },
            )]),
            terms_unreachable: BTreeMap::from([(
                ListingSourceId::new(),
                FailureStreak {
                    in_a_row: 1,
                    until: NOW + Duration::hours(3),
                },
            )]),
            classification_failures: BTreeMap::new(),
            unreachable_shops: BTreeMap::from([(
                review_id,
                FailureStreak {
                    in_a_row: 1,
                    until: NOW + Duration::minutes(30),
                },
            )]),
            left_for_human: BTreeMap::from([(
                review_id,
                LeftForHuman {
                    since: NOW - Duration::days(1),
                    until: NOW + Duration::days(29),
                },
            )]),
        };

        save_state(directory.path(), &state).unwrap_or_else(|e| panic!("{e}"));
        let mut read = load_state(directory.path()).unwrap_or_else(|e| panic!("{e}"));

        assert_eq!(read, state);
        assert_eq!(
            read.pause_at(NOW).map(|pause| pause.limit),
            Some(UsageLimitKind::Weekly)
        );
        assert_eq!(read.reviewer_pause_at(NOW), state.reviewer_paused);
        assert_eq!(read.reviewer_pause_at(NOW + Duration::hours(1)), None);
        let ended = read.expire(NOW + Duration::hours(3));
        assert_eq!(ended, state.reviewer_paused);
        assert_eq!(read.reviewer_paused, None);
        assert_eq!(read.paused, None);
        assert!(read.cooldowns.is_empty());
        assert_eq!(read.last_digest, state.last_digest);
    }

    /// A review left to a human waits until the hold ends or a human acts on it after the runner
    /// left it; either drops the hold, so the agents work it again.
    #[test]
    fn should_hold_a_review_for_a_human_until_the_hold_ends_or_a_human_acts() {
        let review_id = CrawlerReviewId::new();
        let held = || RunnerState {
            left_for_human: BTreeMap::from([(
                review_id,
                LeftForHuman {
                    since: NOW,
                    until: NOW + Duration::days(30),
                },
            )]),
            ..RunnerState::default()
        };
        let later = NOW + Duration::days(8);

        let mut state = held();
        assert!(!state.holds_for_human(CrawlerReviewId::new(), None, later));
        assert!(state.holds_for_human(review_id, None, later));
        assert!(state.holds_for_human(review_id, Some(NOW - Duration::days(2)), later));

        for (handed_back, now) in [
            (Some(NOW + Duration::days(1)), later),
            (None, NOW + Duration::days(30)),
        ] {
            let mut state = held();
            assert!(!state.holds_for_human(review_id, handed_back, now));
            assert!(state.left_for_human.is_empty());
        }
        let empty = serde_json::to_value(RunnerState::default()).unwrap_or_default();
        assert!(empty.get("left_for_human").is_none(), "{empty}");
    }

    /// A state without classification failures writes no key for them, so a runner of a build
    /// before the page classifier, which refuses unknown keys, still reads it; one with failures
    /// reads back as written.
    #[test]
    fn should_write_classification_failures_only_when_there_are_some() {
        let empty = serde_json::to_value(RunnerState::default()).unwrap_or_default();
        assert!(empty.get("classification_failures").is_none(), "{empty}");

        let mut state = RunnerState::default();
        state.classification_failures.insert(
            CrawlerReviewId::new(),
            FailureStreak {
                in_a_row: 2,
                until: NOW,
            },
        );
        let directory = StateDirectory::new();
        save_state(directory.path(), &state).unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(load_state(directory.path()).ok(), Some(state));
    }

    /// A state written while the runner still qualified sources holds their failures: it still
    /// loads, and the next save drops them.
    #[test]
    fn should_read_a_state_with_qualification_failures_and_write_it_without_them() {
        let directory = StateDirectory::new();
        std::fs::write(
            directory.path().join(STATE_FILE),
            serde_json::json!({
                "qualification_failures": BTreeMap::from([(
                    ListingSourceId::new(),
                    FailureStreak { in_a_row: 2, until: NOW },
                )])
            })
            .to_string(),
        )
        .unwrap_or_else(|error| panic!("{error}"));

        let state = load_state(directory.path()).unwrap_or_else(|error| panic!("{error}"));
        save_state(directory.path(), &state).unwrap_or_else(|error| panic!("{error}"));

        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(directory.path().join(STATE_FILE))
                .unwrap_or_else(|error| panic!("{error}")),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert!(written.get("qualification_failures").is_none(), "{written}");
    }

    #[test]
    fn should_start_fresh_without_a_state_and_refuse_a_state_it_cannot_read() {
        let directory = StateDirectory::new();
        assert_eq!(
            load_state(directory.path()).ok(),
            Some(RunnerState::default())
        );

        std::fs::write(directory.path().join(STATE_FILE), "{\"paused\": 1}").unwrap_or_default();

        assert!(matches!(
            load_state(directory.path()),
            Err(StateError::Malformed { .. })
        ));
    }

    #[test]
    fn should_let_one_runner_hold_the_lock_at_a_time() {
        let directory = StateDirectory::new();

        let first = RunnerLock::acquire(directory.path()).unwrap_or_else(|e| panic!("{e}"));
        let second = RunnerLock::acquire(directory.path()).unwrap_or_else(|e| panic!("{e}"));
        drop(first);
        // A child another test thread forks while `first` is open holds a copy of its descriptor,
        // and with it the lock, until it execs, so the release can take a moment to show.
        let third = (0..250).find_map(|_| {
            let lock = RunnerLock::acquire(directory.path()).unwrap_or_else(|e| panic!("{e}"));
            if lock.is_none() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            lock
        });

        assert!(second.is_none());
        assert!(third.is_some());
    }
}
