//! The terms pass (`docs/crawler/README.md#terms-check`): before it works the reviews, each run
//! rechecks the standing `ALLOWED` decisions that are due, then works the ListingSources whose
//! terms wait for a decision, at most `max_reviews_per_run` of them and `max_processes` at once.
//! New sources come first, since they are not crawled until their terms admit it; the sources that
//! existed before the terms check did follow, which is the one-off backfill. For each source the
//! console first checks robots.txt, which labels a refusing shop `ROBOTS_DISALLOWED` without
//! reading its terms; otherwise one terms process reads them and calls `decide_source_terms`, and
//! its report only tells the runner what happened. Everything is recorded in the terms ledger,
//! which the digest reads (`docs/crawler/operations.md`, review agent runner).

mod digest;
mod ledger;

pub use digest::digest_section;
pub use ledger::{TermsEntry, cost_within, decided_since, entries_since, prune};

use super::envelope::{EnvelopeOutcome, ResultEnvelope};
use super::invocation::terms_command;
use super::ledger::ProcessEnd;
use super::process::{ChildStop, run_agent};
use super::settings::{AgentRound, RunnerSettings};
use super::state::{FailureStreak, Pause, RunnerState};
use super::stop::RunnerStop;
use super::usage_pacing::UsageWindows;
use crate::review_mcp::{ConsoleClient, ConsoleError};
use futures::StreamExt;
use futures::stream::FuturesUnordered;
use ledger::{
    RecheckRecord, RobotsRecord, StoredTerms, TermsLedgerError, TermsRecord, TermsReport,
};
use listing_source_core::ListingSourceId;
use serde::Deserialize;
use time::OffsetDateTime;
use tracing::{info, warn};

/// The console's queue of the sources whose terms wait for a decision.
const TERMS_QUEUE_ROUTE: &str = "/api/source-terms";
/// The console's route that rechecks the next due `ALLOWED` decision.
const RECHECK_ROUTE: &str = "/api/source-terms/recheck";

/// The most rechecks one run asks for, so a backlog after the first interval spreads over runs.
const MAX_RECHECKS_PER_RUN: usize = 20;

/// How many terms processes of a source may end without a decision in a row before the runner
/// decides `UNDECIDED` for it, which retries it on the agents' schedule.
pub const MAX_TERMS_FAILURES: u32 = 3;

/// How many robots.txt checks of a source its shop may leave unanswered in a row before the runner
/// decides `UNDECIDED` for it: about a day at the default cooldown, so a shop that is down for a
/// while is waited for, and one that is gone still reaches a decision.
pub const MAX_TERMS_UNREACHABLE_WAITS: u32 = 8;

/// A source of the console's terms queue, as the runner reads it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QueuedSource {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: String,
    pub crawl_root_url: String,
    pub backfill: bool,
    /// The verdict of the decision the agents decide again, if any.
    #[serde(default)]
    pub earlier_verdict: Option<String>,
    #[serde(default)]
    pub earlier_note: Option<String>,
    #[serde(default)]
    pub earlier_terms_urls: Vec<String>,
    /// Whether this try is the agents' final round on the source.
    #[serde(default)]
    pub final_round: bool,
}

impl QueuedSource {
    /// The round the source's terms process works.
    pub fn round(&self) -> AgentRound {
        if self.final_round {
            AgentRound::Final
        } else {
            AgentRound::Regular
        }
    }
}

#[derive(Debug, Deserialize)]
struct TermsQueue {
    total: usize,
    sources: Vec<QueuedSource>,
    /// How many more decisions the agents' hourly cap admits now; every process the pass starts
    /// may take one.
    agent_decisions_left: usize,
}

/// `POST /api/source-terms/{id}/robots` as the runner reads it.
#[derive(Debug, Deserialize)]
struct RobotsAnswer {
    robots: String,
    #[serde(default)]
    label: Option<serde_json::Value>,
}

/// `POST /api/source-terms/recheck` as the runner reads it.
#[derive(Debug, Deserialize)]
struct RecheckAnswer {
    rechecked: Option<Rechecked>,
    due: bool,
}

#[derive(Debug, Deserialize)]
struct Rechecked {
    listing_source_id: ListingSourceId,
    listing_source_name: String,
    outcome: String,
}

/// `GET /api/listing-sources/{id}` as far as the runner reads it.
#[derive(Debug, Deserialize)]
struct SourceDetail {
    terms: Option<SourceTermsAnswer>,
}

#[derive(Debug, Deserialize)]
struct SourceTermsAnswer {
    verdict: String,
    clause: Option<String>,
    #[serde(default)]
    terms_urls: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    decided_at: OffsetDateTime,
}

/// How a finished check counts for its source's run of failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attempt {
    /// The console stored a decision, or robots.txt refused the crawler.
    Decided,
    /// It ended without a decision for a reason of the source, such as a shop that did not
    /// answer, a timeout, the turn limit or an unusable report.
    Failed,
    /// The shop did not answer the robots.txt check, which says nothing about its terms: the
    /// source waits for the shop without counting a failure.
    ShopUnreachable,
    /// It ended for a reason of the runner, such as a usage limit, the runner's stop or a console
    /// it could not reach, which says nothing about the source.
    NotCounted,
}

impl Attempt {
    /// Whether the attempt ends the source's final round: a shop that did not answer is waited
    /// for, as is a check the runner ended, unless the runner handed the source over.
    const fn ends_round(self, handed_over: bool) -> bool {
        match self {
            Self::Decided | Self::Failed => true,
            Self::ShopUnreachable => handed_over,
            Self::NotCounted => false,
        }
    }
}

/// What one terms pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermsSummary {
    /// Standing decisions rechecked.
    pub rechecked: usize,
    /// Sources waiting when the pass read the queue.
    pub waiting: usize,
    /// Sources whose robots.txt refused the crawler.
    pub robots_disallowed: usize,
    /// Terms processes started.
    pub processes: usize,
    /// Processes whose decision the console stored.
    pub decided: usize,
    /// Whether the pass stopped early for a usage limit or the runner's stop.
    pub stopped: bool,
    /// Whether the agents' hourly decision cap held sources back.
    pub decision_capped: bool,
    /// Final rounds the pass started.
    pub final_rounds: usize,
    /// Sources due for their final round that the day's cap on final rounds held back.
    pub final_rounds_held_back: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum TermsPassError {
    #[error("cannot read the terms queue")]
    Console(#[source] ConsoleError),
    #[error(transparent)]
    Ledger(#[from] TermsLedgerError),
}

/// Rechecks the due decisions, then works the terms queue until its budget is spent, `state` holds
/// a usage pause or `stop` is requested; a usage limit a process runs into pauses `state` as the
/// review pass does. A ledger it cannot write starts no further source, since the ledger holds the
/// agents' costs and decisions, lets the running ones finish and fails the pass.
pub async fn check_waiting_sources(
    settings: &RunnerSettings,
    console: &ConsoleClient,
    stop: &RunnerStop,
    state: &mut RunnerState,
    final_rounds_left: &mut usize,
) -> Result<TermsSummary, TermsPassError> {
    let mut summary = TermsSummary {
        rechecked: recheck_due_decisions(settings, console, stop).await,
        ..TermsSummary::default()
    };
    if state.pause_at(OffsetDateTime::now_utc()).is_some() || stop.is_requested() {
        summary.stopped = true;
        return Ok(summary);
    }
    let queue: TermsQueue = console
        .get(TERMS_QUEUE_ROUTE)
        .await
        .and_then(|answer| answer.decode())
        .map_err(TermsPassError::Console)?;
    summary.waiting = queue.total;
    let per_run = usize::try_from(settings.max_reviews_per_run.get()).unwrap_or(usize::MAX);
    let concurrency = usize::try_from(settings.max_processes.get()).unwrap_or(1);
    let now = OffsetDateTime::now_utc();
    let workable: Vec<QueuedSource> = queue
        .sources
        .into_iter()
        .filter(|source| {
            [&state.terms_failures, &state.terms_unreachable]
                .iter()
                .all(|streaks| {
                    streaks
                        .get(&source.listing_source_id)
                        .is_none_or(|streak| streak.until <= now)
                })
        })
        .collect();
    let (to_check, decision_capped) =
        sources_to_check(workable, per_run, queue.agent_decisions_left);
    summary.decision_capped = decision_capped;
    let (to_check, held_back) = within_final_round_cap(to_check, final_rounds_left);
    summary.final_rounds_held_back = held_back;
    summary.final_rounds = to_check.iter().filter(|source| source.final_round).count();
    let mut waiting = to_check.into_iter();
    // A rolling pool: a slot that frees starts the next source at once, so one slow process
    // never holds back the others.
    let mut running = FuturesUnordered::new();
    let mut ledger_error = None;
    loop {
        while running.len() < concurrency.max(1) && ledger_error.is_none() {
            if stop.is_requested() || state.pause_at(OffsetDateTime::now_utc()).is_some() {
                summary.stopped = true;
                break;
            }
            let Some(source) = waiting.next() else {
                break;
            };
            running.push(check_source(settings, console, stop, source));
        }
        let Some(checked) = running.next().await else {
            break;
        };
        match checked {
            Checked::RobotsRefused(record) => {
                summary.robots_disallowed += 1;
                state.terms_failures.remove(&record.listing_source_id);
                state.terms_unreachable.remove(&record.listing_source_id);
                if let Err(error) = ledger::append(&settings.state_dir, &TermsEntry::Robots(record))
                {
                    ledger_error.get_or_insert(error);
                }
            }
            Checked::Process {
                mut record,
                pause,
                attempt,
                ran_agent,
            } => {
                count_attempt(settings, console, state, &mut record, attempt).await;
                if record.final_round && attempt.ends_round(record.handed_over()) {
                    record_final_round(settings, &record);
                }
                summary.processes += usize::from(ran_agent);
                summary.decided += usize::from(attempt == Attempt::Decided);
                if let Some(pause) = pause
                    && state
                        .paused
                        .is_none_or(|current| current.until < pause.until)
                {
                    state.paused = Some(pause);
                }
                log_record(&record);
                if let Err(error) =
                    ledger::append(&settings.state_dir, &TermsEntry::Process(record))
                {
                    ledger_error.get_or_insert(error);
                }
            }
        }
    }
    match ledger_error {
        Some(error) => Err(TermsPassError::Ledger(error)),
        None => Ok(summary),
    }
}

/// Asks the console to recheck the due `ALLOWED` decisions one at a time, at most
/// [`MAX_RECHECKS_PER_RUN`], and records each; answers how many it rechecked. A console that
/// cannot recheck now leaves the rest for the next run; a recheck the ledger cannot record is
/// logged, since it costs nothing and the console holds its outcome.
async fn recheck_due_decisions(
    settings: &RunnerSettings,
    console: &ConsoleClient,
    stop: &RunnerStop,
) -> usize {
    let mut rechecked = 0;
    while rechecked < MAX_RECHECKS_PER_RUN && !stop.is_requested() {
        let answer: RecheckAnswer = match console
            .post(RECHECK_ROUTE, &serde_json::json!({}))
            .await
            .and_then(|answer| answer.decode())
        {
            Ok(answer) => answer,
            Err(error) => {
                warn!(
                    error = %error,
                    "Cannot recheck the due terms decisions; the next run tries again"
                );
                break;
            }
        };
        if let Some(done) = answer.rechecked {
            info!(
                event = "crawler.review_agent.terms_rechecked",
                listing_source_id = %done.listing_source_id,
                listing_source_name = %done.listing_source_name,
                outcome = %done.outcome,
                "Terms rechecked"
            );
            if let Err(error) = ledger::append(
                &settings.state_dir,
                &TermsEntry::Recheck(RecheckRecord {
                    at: OffsetDateTime::now_utc(),
                    listing_source_id: done.listing_source_id,
                    listing_source_name: done.listing_source_name,
                    outcome: done.outcome,
                }),
            ) {
                warn!(
                    error = %error,
                    cause = ?std::error::Error::source(&error),
                    "Cannot record a terms recheck in the terms ledger; the digest misses it"
                );
            }
            rechecked += 1;
        }
        if !answer.due {
            break;
        }
    }
    rechecked
}

/// The sources a pass checks, in queue order: at most `per_run`, and no more than the agents'
/// hourly cap has `decisions_left`, since every process may take a decision and one the cap
/// refuses would end without a decision after reading the shop. Answers whether the cap held
/// sources back, which then wait for the next run.
fn sources_to_check(
    workable: Vec<QueuedSource>,
    per_run: usize,
    decisions_left: usize,
) -> (Vec<QueuedSource>, bool) {
    let capped = decisions_left < per_run && workable.len() > decisions_left;
    let to_check = workable
        .into_iter()
        .take(per_run.min(decisions_left))
        .collect();
    (to_check, capped)
}

/// The `sources` whose check may start, in their order: every one in a regular round, and as many
/// final rounds as `left` admits, which it counts down; answers how many final rounds the cap held
/// back.
fn within_final_round_cap(
    sources: Vec<QueuedSource>,
    left: &mut usize,
) -> (Vec<QueuedSource>, usize) {
    let mut held_back = 0;
    let admitted = sources
        .into_iter()
        .filter(|source| {
            if !source.final_round {
                return true;
            }
            if *left == 0 {
                held_back += 1;
                return false;
            }
            *left -= 1;
            true
        })
        .collect();
    (admitted, held_back)
}

/// What checking one source came to.
enum Checked {
    /// robots.txt refused the crawler its crawl root: its terms were not read.
    RobotsRefused(RobotsRecord),
    /// A terms process ran, or the robots.txt check failed before one could.
    Process {
        record: Box<TermsRecord>,
        pause: Option<Pause>,
        attempt: Attempt,
        /// Whether an agent ran, rather than the robots.txt check failing first.
        ran_agent: bool,
    },
}

/// Checks robots.txt for `source`, then runs its terms process when robots.txt admits the crawler.
async fn check_source(
    settings: &RunnerSettings,
    console: &ConsoleClient,
    stop: &RunnerStop,
    source: QueuedSource,
) -> Checked {
    let mut record = TermsRecord::of(&source);
    let robots: RobotsAnswer = match console
        .post(
            &format!("/api/source-terms/{}/robots", source.listing_source_id),
            &serde_json::json!({}),
        )
        .await
        .and_then(|answer| answer.decode())
    {
        Ok(robots) => robots,
        Err(error) => {
            // The shop answering the crawl root with a failure is the source's; anything else,
            // such as a busy or unreachable console, is the runner's.
            let attempt = robots_failure_attempt(&error);
            record.finished = OffsetDateTime::now_utc();
            record.failure = Some(format!(
                "robots.txt check: {}",
                refusal_reason(&error).unwrap_or_else(|| error.to_string())
            ));
            return Checked::Process {
                record: Box::new(record),
                pause: None,
                attempt,
                ran_agent: false,
            };
        }
    };
    if robots.robots == "DISALLOWED" {
        info!(
            event = "crawler.review_agent.terms_robots_disallowed",
            listing_source_id = %source.listing_source_id,
            listing_source_name = %source.listing_source_name,
            labelled = robots.label.as_ref().is_some_and(|label| !label.is_null()),
            "robots.txt refuses the crawler; the terms are not read"
        );
        return Checked::RobotsRefused(RobotsRecord {
            at: OffsetDateTime::now_utc(),
            listing_source_id: source.listing_source_id,
            listing_source_name: source.listing_source_name,
            labelled: robots.label.is_some_and(|label| !label.is_null()),
        });
    }
    let started = OffsetDateTime::now_utc();
    let (mut record, pause, ended_for_runner) = run_terms_process(settings, stop, &source).await;
    record.stored = stored_terms(console, source.listing_source_id, started).await;
    let attempt = match (&record.stored, ended_for_runner) {
        (Some(stored), _) if stored.verdict.is_some() => Attempt::Decided,
        (None, _) if record.decided().is_some() => Attempt::Decided,
        (_, true) => Attempt::NotCounted,
        _ => Attempt::Failed,
    };
    Checked::Process {
        record: Box::new(record),
        pause,
        attempt,
        ran_agent: true,
    }
}

/// How a robots.txt check that failed with `error` counts for its source: a shop that did not
/// answer is waited for; another failure of the shop's (the live fetch's `502`) counts; anything
/// else, such as a busy or unreachable console or a source no longer the agents' to check, is the
/// runner's and counts nothing.
fn robots_failure_attempt(error: &ConsoleError) -> Attempt {
    match error {
        ConsoleError::Refused(refusal)
            if refusal.status == 502 && refusal.body["reason"] == "HOST_UNREACHABLE" =>
        {
            Attempt::ShopUnreachable
        }
        ConsoleError::Refused(refusal) if refusal.status == 502 => Attempt::Failed,
        _ => Attempt::NotCounted,
    }
}

/// The `reason` of a refusal the console answered, if it named one.
fn refusal_reason(error: &ConsoleError) -> Option<String> {
    match error {
        ConsoleError::Refused(refusal) => refusal
            .body
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .map(|reason| format!("{} {reason}", refusal.status)),
        _ => None,
    }
}

/// The terms decision the console stores for the source after a process that started at
/// `started`: its verdict only when that process decided it. `None` when the console cannot be
/// read.
async fn stored_terms(
    console: &ConsoleClient,
    listing_source_id: ListingSourceId,
    started: OffsetDateTime,
) -> Option<StoredTerms> {
    let detail: SourceDetail = match console
        .get(&format!("/api/listing-sources/{listing_source_id}"))
        .await
        .and_then(|answer| answer.decode())
    {
        Ok(detail) => detail,
        Err(error) => {
            warn!(
                listing_source_id = %listing_source_id,
                error = %error,
                "Cannot read the console's terms decision of the source; the digest uses the agent's report"
            );
            return None;
        }
    };
    Some(
        detail
            .terms
            .filter(|terms| terms.decided_at >= started)
            .map(|terms| StoredTerms {
                verdict: Some(terms.verdict),
                clause: terms.clause,
                terms_urls: terms.terms_urls,
            })
            .unwrap_or_default(),
    )
}

/// Counts `record`'s process for its source and hands the source over when its run ended, as
/// [`count`] says.
async fn count_attempt(
    settings: &RunnerSettings,
    console: &ConsoleClient,
    state: &mut RunnerState,
    record: &mut TermsRecord,
    attempt: Attempt,
) {
    let now = OffsetDateTime::now_utc();
    if let Some(in_a_row) = count(
        state,
        record.listing_source_id,
        attempt,
        settings.cooldown,
        now,
    ) && hand_over(console, record, in_a_row).await
    {
        record.handed_over_at = Some(OffsetDateTime::now_utc());
    }
}

/// Counts an attempt on `listing_source_id` in `state`: a decision ends the source's runs, a
/// failure lets the source cool down, and the [`MAX_TERMS_FAILURES`]th failure since its last
/// decision answers its count, for the runner to decide `UNDECIDED`, which retries the source on
/// the agents' schedule. A shop that did not answer lets the source cool down without a failure,
/// up to [`MAX_TERMS_UNREACHABLE_WAITS`] checks since its last decision, the last of which is
/// answered the same way.
fn count(
    state: &mut RunnerState,
    listing_source_id: ListingSourceId,
    attempt: Attempt,
    cooldown: std::time::Duration,
    now: OffsetDateTime,
) -> Option<u32> {
    let (streaks, limit) = match attempt {
        Attempt::NotCounted => return None,
        Attempt::Decided => {
            state.terms_failures.remove(&listing_source_id);
            state.terms_unreachable.remove(&listing_source_id);
            return None;
        }
        // Only a decision ends either run: a failure does not end the waits for a shop, nor a
        // wait the failures, so a shop whose checks alternate between the two still reaches a
        // hand-over.
        Attempt::ShopUnreachable => (&mut state.terms_unreachable, MAX_TERMS_UNREACHABLE_WAITS),
        Attempt::Failed => (&mut state.terms_failures, MAX_TERMS_FAILURES),
    };
    let in_a_row = streaks
        .get(&listing_source_id)
        .map_or(0, |streak| streak.in_a_row)
        + 1;
    if in_a_row >= limit {
        // The hand-over is a decision: both runs end with it.
        state.terms_failures.remove(&listing_source_id);
        state.terms_unreachable.remove(&listing_source_id);
        return Some(in_a_row);
    }
    streaks.insert(
        listing_source_id,
        FailureStreak {
            in_a_row,
            until: now + cooldown,
        },
    );
    None
}

/// Decides `UNDECIDED` for the source of `record`, whose last `in_a_row` checks ended without a
/// decision, and answers whether the console took it; a refusal is logged, and the source waits
/// in the queue as before.
async fn hand_over(console: &ConsoleClient, record: &TermsRecord, in_a_row: u32) -> bool {
    let last = record.failure_text();
    let note: String = format!(
        "{in_a_row} terms checks since the last decision ended without one; the last: {last}"
    )
    .chars()
    .take(500)
    .collect();
    let path = format!("/api/source-terms/{}", record.listing_source_id);
    let body = serde_json::json!({ "verdict": "UNDECIDED", "note": note });
    match console.post(&path, &body).await {
        Ok(_) => {
            info!(
                event = "crawler.review_agent.terms_undecided",
                listing_source_id = %record.listing_source_id,
                listing_source_name = %record.listing_source_name,
                failures = in_a_row,
                "Terms checks kept ending without a decision; the source waits for the agents' next try"
            );
            true
        }
        Err(error) => {
            warn!(
                listing_source_id = %record.listing_source_id,
                error = %error,
                "Cannot decide UNDECIDED after the source's terms checks failed"
            );
            false
        }
    }
}

/// Records the final round `record` worked on its source in the parking ledger, with what the
/// console stored.
fn record_final_round(settings: &RunnerSettings, record: &TermsRecord) {
    info!(
        event = "crawler.review_agent.final_terms_finished",
        listing_source_id = %record.listing_source_id,
        listing_source_name = %record.listing_source_name,
        decided = record.decided(),
        "Final round of a terms check finished"
    );
    super::parking::record(
        &settings.state_dir,
        &super::parking::ParkingRecord {
            at: record.finished,
            listing_source_id: record.listing_source_id,
            listing_source_name: record.listing_source_name.clone(),
            event: super::parking::ParkingEvent::FinalTerms {
                decided: record.decided().map(str::to_owned),
            },
        },
    );
}

/// Runs one terms process on `source`: its record, the pause its stream asks for, and whether it
/// ended for a reason of the runner rather than of the source.
async fn run_terms_process(
    settings: &RunnerSettings,
    stop: &RunnerStop,
    source: &QueuedSource,
) -> (TermsRecord, Option<Pause>, bool) {
    let mut record = TermsRecord::of(source);
    let command = match terms_command(settings, source) {
        Ok(command) => command,
        Err(error) => {
            record.failure = Some(error.to_string());
            return (record, None, true);
        }
    };
    let output = run_agent(&command, settings.process_timeout, stop.agent_drain_ended()).await;
    record.finished = OffsetDateTime::now_utc();
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            record.failure = Some(error.to_string());
            return (record, None, true);
        }
    };
    let now = OffsetDateTime::now_utc();
    let mut pause = settings
        .pacing
        .pause(&UsageWindows::parse(&output.stdout), now)
        .map(|limit| Pause {
            until: limit.paused_until(now),
            limit: limit.kind,
            reported_reset: limit.resets_at.is_some(),
            paced: true,
        });
    let Some(envelope) = ResultEnvelope::parse(&output.stdout) else {
        record.failure = Some(format!(
            "no result envelope, exit code {:?}",
            output.exit_code
        ));
        return (record, pause, false);
    };
    record.num_turns = envelope.num_turns;
    record.usage = envelope.usage;
    record.total_cost_usd = envelope.total_cost_usd;
    if let Some(stopped) = output.stopped {
        record.failure = Some("stopped before it reported".to_owned());
        return (record, pause, stopped == ChildStop::RunnerStop);
    }
    match envelope.outcome(now) {
        EnvelopeOutcome::Reported(report) => {
            match TermsReport::of(report, source.listing_source_id) {
                Some(report) => {
                    record.end = ProcessEnd::Reported;
                    record.report = Some(report);
                }
                None => record.failure = Some("unusable report".to_owned()),
            }
        }
        EnvelopeOutcome::LimitReached(_) => record.end = ProcessEnd::LimitReached,
        EnvelopeOutcome::UsageLimit(limit) => {
            record.end = ProcessEnd::UsageLimit;
            pause = Some(Pause {
                until: limit.paused_until(now),
                limit: limit.kind,
                reported_reset: limit.resets_at.is_some(),
                paced: false,
            });
            return (record, pause, true);
        }
        EnvelopeOutcome::Failed => record.failure = Some("ended without a report".to_owned()),
    }
    (record, pause, false)
}

/// Logs a finished process with its decision, never its summary, the clause or the source's pages.
fn log_record(record: &TermsRecord) {
    info!(
        event = "crawler.review_agent.terms_check_finished",
        listing_source_id = %record.listing_source_id,
        listing_source_name = %record.listing_source_name,
        backfill = record.backfill,
        end = ?record.end,
        verdict = record.decided(),
        failure = record.failure.as_deref(),
        handed_over = record.handed_over(),
        num_turns = record.num_turns,
        total_cost_usd = record.total_cost_usd,
        "Terms check finished"
    );
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn queued_source(index: usize) -> QueuedSource {
        QueuedSource {
            listing_source_id: ListingSourceId::new(),
            listing_source_name: format!("Shop {index}"),
            crawl_root_url: format!("https://shop{index}.example/"),
            backfill: true,
            earlier_verdict: None,
            earlier_note: None,
            earlier_terms_urls: Vec::new(),
            final_round: false,
        }
    }

    /// A shop that does not answer the robots.txt check is waited for without a failure, and
    /// handed over only after [`MAX_TERMS_UNREACHABLE_WAITS`] checks; a failure counts towards
    /// [`MAX_TERMS_FAILURES`], neither run ends the other, and only a decision, the runner's
    /// hand-over included, ends both.
    #[test]
    fn should_wait_for_a_shop_that_does_not_answer_before_handing_its_source_over() {
        let now = OffsetDateTime::now_utc();
        let cooldown = std::time::Duration::from_secs(3 * 3600);
        let source = ListingSourceId::new();
        let mut state = RunnerState::default();

        for wait in 1..MAX_TERMS_UNREACHABLE_WAITS {
            assert_eq!(
                count(&mut state, source, Attempt::ShopUnreachable, cooldown, now),
                None
            );
            assert_eq!(state.terms_unreachable[&source].in_a_row, wait);
            assert_eq!(state.terms_unreachable[&source].until, now + cooldown);
            assert!(state.terms_failures.is_empty(), "{state:?}");
        }
        assert_eq!(
            count(&mut state, source, Attempt::ShopUnreachable, cooldown, now),
            Some(MAX_TERMS_UNREACHABLE_WAITS)
        );
        assert!(state.terms_unreachable.is_empty(), "{state:?}");

        count(&mut state, source, Attempt::ShopUnreachable, cooldown, now);
        assert_eq!(
            count(&mut state, source, Attempt::Failed, cooldown, now),
            None
        );
        assert_eq!(
            state.terms_unreachable[&source].in_a_row, 1,
            "a failure ends no wait"
        );
        assert_eq!(state.terms_failures[&source].in_a_row, 1);
        count(&mut state, source, Attempt::NotCounted, cooldown, now);
        assert_eq!(
            count(&mut state, source, Attempt::Failed, cooldown, now),
            None
        );
        assert_eq!(
            count(&mut state, source, Attempt::Failed, cooldown, now),
            Some(MAX_TERMS_FAILURES)
        );
        assert_eq!(
            state,
            RunnerState::default(),
            "the hand-over is a decision: it ends the waits too"
        );

        count(&mut state, source, Attempt::Failed, cooldown, now);
        count(&mut state, source, Attempt::ShopUnreachable, cooldown, now);
        assert_eq!(
            state.terms_failures[&source].in_a_row, 1,
            "a wait ends no failure run"
        );
        assert_eq!(
            count(&mut state, source, Attempt::Decided, cooldown, now),
            None
        );
        assert_eq!(state, RunnerState::default());
    }

    /// A robots.txt check counts by what failed: a shop that did not answer is waited for, a
    /// shop's other failure counts, and the console's own refusal counts nothing.
    #[test]
    fn should_count_a_failed_robots_check_by_whose_failure_it_was() {
        let refused = |status, reason: &str| {
            ConsoleError::Refused(crate::review_mcp::ConsoleRefusal {
                status,
                body: serde_json::json!({ "reason": reason }),
            })
        };
        assert_eq!(
            robots_failure_attempt(&refused(502, "HOST_UNREACHABLE")),
            Attempt::ShopUnreachable
        );
        assert_eq!(
            robots_failure_attempt(&refused(502, "BOT_CHALLENGE")),
            Attempt::Failed
        );
        for runner_s in [
            refused(409, "NOT_IN_CRAWL_SCOPE"),
            refused(429, "LIVE_JOBS_BUSY"),
            ConsoleError::Unauthorized,
        ] {
            assert_eq!(robots_failure_attempt(&runner_s), Attempt::NotCounted);
        }
    }

    /// A final round waits for a shop that did not answer, as it waits for a check the runner
    /// ended, until the source is handed over.
    #[test]
    fn should_end_a_final_round_only_on_an_attempt_that_says_something_about_the_source() {
        assert!(Attempt::Decided.ends_round(false));
        assert!(Attempt::Failed.ends_round(false));
        assert!(!Attempt::ShopUnreachable.ends_round(false));
        assert!(Attempt::ShopUnreachable.ends_round(true));
        assert!(!Attempt::NotCounted.ends_round(false));
    }

    #[test]
    fn should_read_the_queue_with_the_decisions_left() {
        let queue: TermsQueue = serde_json::from_value(serde_json::json!({
            "total": 1,
            "agent_decisions_left": 4,
            "sources": [{
                "listing_source_id": ListingSourceId::new().to_string(),
                "listing_source_name": "Uhren Antik",
                "crawl_root_url": "https://uhren.example/",
                "crawl_host": "uhren.example",
                "backfill": false,
                "earlier_verdict": "UNDECIDED",
                "earlier_note": "/agb timed out",
                "earlier_terms_urls": [],
                "final_round": true
            }]
        }))
        .unwrap_or_else(|error| panic!("{error}"));

        assert_eq!(queue.agent_decisions_left, 4);
        assert_eq!(queue.sources[0].round(), AgentRound::Final);
        assert_eq!(
            queue.sources[0].earlier_verdict.as_deref(),
            Some("UNDECIDED")
        );
    }

    #[test]
    fn should_check_no_more_sources_than_the_cap_has_decisions_left() {
        let sources: Vec<QueuedSource> = (0..5).map(queued_source).collect();

        let (to_check, capped) = sources_to_check(sources.clone(), 4, 2);
        assert_eq!(to_check, sources[..2]);
        assert!(capped);
        let (to_check, capped) = sources_to_check(sources[..2].to_vec(), 4, 2);
        assert_eq!(to_check.len(), 2);
        assert!(!capped);
    }

    #[test]
    fn should_hold_back_final_rounds_beyond_the_day_s_cap() {
        let final_round = |index| QueuedSource {
            final_round: true,
            ..queued_source(index)
        };
        let mut left = 1;

        let (admitted, held_back) = within_final_round_cap(
            vec![final_round(0), queued_source(1), final_round(2)],
            &mut left,
        );

        assert_eq!(admitted.len(), 2);
        assert_eq!(held_back, 1);
        assert_eq!(left, 0);
    }

    #[test]
    fn should_read_only_a_report_for_the_source_it_was_given() {
        let source = queued_source(0);
        let report = |id: String| {
            serde_json::json!({
                "listing_source_id": id,
                "verdict": "ALLOWED",
                "summary": "x".repeat(2_000),
            })
        };

        let read = TermsReport::of(
            report(source.listing_source_id.to_string()),
            source.listing_source_id,
        )
        .unwrap_or_else(|| panic!("the report of its source"));
        assert_eq!(read.summary.chars().count(), 600);
        assert!(
            TermsReport::of(
                report(ListingSourceId::new().to_string()),
                source.listing_source_id
            )
            .is_none()
        );
    }
}
