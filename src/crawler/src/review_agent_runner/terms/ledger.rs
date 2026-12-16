//! The terms ledger: `terms-processes.jsonl` in the runner's state directory records every terms
//! process, every robots.txt refusal that labelled a source before its terms were read and every
//! recheck of a standing decision, which the digest reads (`docs/crawler/operations.md`, review
//! agent runner).

use crate::review_agent_runner::envelope::TokenUsage;
use crate::review_agent_runner::ledger::ProcessEnd;
use listing_source_core::ListingSourceId;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write as _};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use tracing::warn;

/// The file in the runner's state directory that records the terms pass.
pub const TERMS_LEDGER_FILE: &str = "terms-processes.jsonl";

/// The most characters of a report's summary the ledger keeps.
const MAX_REPORT_TEXT_CHARS: usize = 600;

/// The terms process's report, as its report schema has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermsReport {
    pub listing_source_id: String,
    pub verdict: String,
    pub summary: String,
}

impl TermsReport {
    /// The report in `output` for `listing_source_id`, its summary bounded; `None` for a report
    /// that does not decode or names another source.
    pub fn of(output: serde_json::Value, listing_source_id: ListingSourceId) -> Option<Self> {
        let report: Self = serde_json::from_value(output).ok()?;
        (report.listing_source_id.trim() == listing_source_id.to_string()).then(|| Self {
            summary: report.summary.chars().take(MAX_REPORT_TEXT_CHARS).collect(),
            ..report
        })
    }
}

/// The terms decision the console stores for a source after its terms process, which the digest
/// reads instead of the agent's own report.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StoredTerms {
    /// The verdict the process decided; `None` when it decided none.
    pub verdict: Option<String>,
    /// The refusing clause of a `DISALLOWED` decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clause: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terms_urls: Vec<String>,
}

/// One finished terms process, or a source whose robots.txt check failed before one could start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TermsRecord {
    #[serde(with = "time::serde::rfc3339")]
    pub finished: OffsetDateTime,
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    pub backfill: bool,
    pub end: ProcessEnd,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<TermsReport>,
    /// What the console stored after the process; `None` when the runner could not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored: Option<StoredTerms>,
    /// When the runner decided `UNDECIDED` for the source after this check, the last of a run
    /// without a decision ([`MAX_TERMS_FAILURES`](super::MAX_TERMS_FAILURES)); `None` when it did
    /// not.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub handed_over_at: Option<OffsetDateTime>,
    /// Whether the process was the agents' final round on the source.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub final_round: bool,
    #[serde(default)]
    pub num_turns: u64,
    #[serde(default)]
    pub usage: TokenUsage,
    #[serde(default)]
    pub total_cost_usd: f64,
}

impl TermsRecord {
    /// Whether the runner handed the source over after this check.
    pub fn handed_over(&self) -> bool {
        self.handed_over_at.is_some()
    }

    /// A record of `source` that has not run yet: no process, no report, no cost.
    pub fn of(source: &super::QueuedSource) -> Self {
        Self {
            finished: OffsetDateTime::now_utc(),
            listing_source_id: source.listing_source_id,
            listing_source_name: source.listing_source_name.clone(),
            backfill: source.backfill,
            end: ProcessEnd::Failed,
            failure: None,
            report: None,
            stored: None,
            handed_over_at: None,
            final_round: source.final_round,
            num_turns: 0,
            usage: TokenUsage::default(),
            total_cost_usd: 0.0,
        }
    }

    /// Why the process ended without a decision, in the runner's words, or how it ended.
    pub fn failure_text(&self) -> String {
        self.failure
            .clone()
            .unwrap_or_else(|| format!("{:?}", self.end))
    }

    /// The verdict the process decided as the console stored it, else as the agent reported it.
    pub fn decided(&self) -> Option<&str> {
        match &self.stored {
            Some(stored) => stored.verdict.as_deref(),
            None => self
                .report
                .as_ref()
                .map(|report| report.verdict.as_str())
                .filter(|verdict| *verdict != "NOT_DECIDED"),
        }
    }
}

/// A source whose robots.txt refused the crawler its crawl root, so its terms were not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RobotsRecord {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    /// Whether the console labelled the source `ROBOTS_DISALLOWED`; a human's label stands.
    pub labelled: bool,
}

/// A recheck of a standing `ALLOWED` decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecheckRecord {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    /// `UNCHANGED`, `CHANGED` or `UNREADABLE`.
    pub outcome: String,
}

/// One line of the terms ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TermsEntry {
    Process(Box<TermsRecord>),
    Robots(RobotsRecord),
    Recheck(RecheckRecord),
}

impl TermsEntry {
    /// When the entry was recorded.
    pub fn at(&self) -> OffsetDateTime {
        match self {
            Self::Process(record) => record.finished,
            Self::Robots(record) => record.at,
            Self::Recheck(record) => record.at,
        }
    }

    /// What the entry's process cost; robots checks and rechecks run no agent.
    pub fn cost_usd(&self) -> f64 {
        match self {
            Self::Process(record) => record.total_cost_usd,
            Self::Robots(_) | Self::Recheck(_) => 0.0,
        }
    }
}

/// When the terms processes the ledger records since `since` ended with a decision the console
/// counts against the agents' cap: their own, or the runner's `UNDECIDED` after them.
pub fn decided_since(state_dir: &Path, since: OffsetDateTime) -> Vec<OffsetDateTime> {
    entries_since(state_dir, since)
        .into_iter()
        .filter_map(|entry| match entry {
            TermsEntry::Process(record) => Some(
                record
                    .decided()
                    .map(|_| record.finished)
                    .into_iter()
                    .chain(record.handed_over_at)
                    .collect::<Vec<_>>(),
            ),
            TermsEntry::Robots(_) | TermsEntry::Recheck(_) => None,
        })
        .flatten()
        .collect()
}

#[derive(Debug, thiserror::Error)]
#[error("cannot write the terms ledger {}", path.display())]
pub struct TermsLedgerError {
    path: PathBuf,
    #[source]
    source: io::Error,
}

/// Appends `entry` to the terms ledger in `state_dir`.
pub fn append(state_dir: &Path, entry: &TermsEntry) -> Result<(), TermsLedgerError> {
    let path = state_dir.join(TERMS_LEDGER_FILE);
    let failed = |source| TermsLedgerError {
        path: path.clone(),
        source,
    };
    let line = serde_json::to_string(entry).map_err(|error| failed(io::Error::other(error)))?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(failed)?;
    writeln!(file, "{line}").map_err(failed)
}

/// The ledger's entries recorded at or after `since`; a line that is no entry is skipped with a
/// warning, so one bad line costs the digest that line only.
pub fn entries_since(state_dir: &Path, since: OffsetDateTime) -> Vec<TermsEntry> {
    let path = state_dir.join(TERMS_LEDGER_FILE);
    let Ok(file) = std::fs::File::open(&path) else {
        return Vec::new();
    };
    io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| match serde_json::from_str::<TermsEntry>(&line) {
            Ok(entry) => Some(entry),
            Err(error) => {
                warn!(path = %path.display(), error = %error, "Skipping an unreadable terms record");
                None
            }
        })
        .filter(|entry| entry.at() >= since)
        .collect()
}

/// The cost of the terms processes of `entries` that finished within `window` before `now`, which
/// the runner's rolling sums add to the review agents'.
pub fn cost_within(entries: &[TermsEntry], window: time::Duration, now: OffsetDateTime) -> f64 {
    entries
        .iter()
        .filter(|entry| entry.at() > now - window)
        .map(TermsEntry::cost_usd)
        .sum()
}

/// Drops the entries recorded before `before` from the terms ledger in `state_dir`, as the process
/// ledger keeps only its retention.
pub fn prune(state_dir: &Path, before: OffsetDateTime) -> Result<(), TermsLedgerError> {
    let path = state_dir.join(TERMS_LEDGER_FILE);
    let failed = |source| TermsLedgerError {
        path: path.clone(),
        source,
    };
    if !path.exists() {
        return Ok(());
    }
    let kept: Vec<String> = entries_since(state_dir, before)
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<_, _>>()
        .map_err(|error| failed(io::Error::other(error)))?;
    let temporary = path.with_extension("jsonl.tmp");
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    std::fs::write(&temporary, text).map_err(failed)?;
    std::fs::rename(&temporary, &path).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    const NOW: OffsetDateTime = time::macros::datetime!(2026-12-16 12:00 UTC);

    fn recheck(at: OffsetDateTime) -> TermsEntry {
        TermsEntry::Recheck(RecheckRecord {
            at,
            listing_source_id: ListingSourceId::new(),
            listing_source_name: "Uhren Antik".to_owned(),
            outcome: "UNCHANGED".to_owned(),
        })
    }

    fn process(finished: OffsetDateTime, cost: f64) -> TermsEntry {
        TermsEntry::Process(Box::new(TermsRecord {
            finished,
            total_cost_usd: cost,
            ..TermsRecord::of(&super::super::tests::queued_source(0))
        }))
    }

    #[test]
    fn should_time_each_decision_the_console_counts_against_the_agents_cap() {
        let directory = crate::review_agent_runner::ledger::tests::StateDirectory::new();
        let decided = |finished, verdict: Option<&str>, handed_over_at| {
            let TermsEntry::Process(record) = process(finished, 0.0) else {
                unreachable!()
            };
            TermsEntry::Process(Box::new(TermsRecord {
                stored: Some(StoredTerms {
                    verdict: verdict.map(str::to_owned),
                    ..StoredTerms::default()
                }),
                handed_over_at,
                ..*record
            }))
        };
        for entry in [
            decided(NOW - Duration::hours(2), Some("ALLOWED"), None),
            decided(NOW - Duration::minutes(30), Some("NO_TERMS"), None),
            decided(
                NOW - Duration::minutes(20),
                None,
                Some(NOW - Duration::minutes(19)),
            ),
            decided(NOW - Duration::minutes(10), None, None),
            recheck(NOW - Duration::minutes(5)),
        ] {
            append(directory.path(), &entry).unwrap_or_else(|error| panic!("{error}"));
        }

        assert_eq!(
            decided_since(directory.path(), NOW - Duration::hours(1)),
            [NOW - Duration::minutes(30), NOW - Duration::minutes(19)],
            "a hand-over counts when the console took it"
        );
    }

    #[test]
    fn should_read_back_what_it_appends_and_skip_a_bad_line() {
        let directory = crate::review_agent_runner::ledger::tests::StateDirectory::new();
        let entries = [process(NOW, 0.5), recheck(NOW)];
        for entry in &entries {
            append(directory.path(), entry).unwrap_or_else(|error| panic!("{error}"));
        }
        std::fs::OpenOptions::new()
            .append(true)
            .open(directory.path().join(TERMS_LEDGER_FILE))
            .and_then(|mut file| writeln!(file, "not json"))
            .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(entries_since(directory.path(), NOW).as_slice(), &entries);
    }

    #[test]
    fn should_sum_the_cost_within_the_window_and_prune_older_entries() {
        let directory = crate::review_agent_runner::ledger::tests::StateDirectory::new();
        for entry in [
            process(NOW - Duration::days(10), 1.0),
            process(NOW - Duration::hours(2), 0.25),
            recheck(NOW - Duration::hours(1)),
        ] {
            append(directory.path(), &entry).unwrap_or_else(|error| panic!("{error}"));
        }
        let entries = entries_since(directory.path(), NOW - Duration::days(30));

        assert!((cost_within(&entries, Duration::days(1), NOW) - 0.25).abs() < f64::EPSILON);
        prune(directory.path(), NOW - Duration::days(1)).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            entries_since(directory.path(), NOW - Duration::days(30)).len(),
            2
        );
    }
}
