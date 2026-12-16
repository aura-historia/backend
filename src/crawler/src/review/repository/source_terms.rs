//! The terms decision of a ListingSource: whether its own terms allow the crawler, decided before
//! it is crawled (`docs/crawler/README.md#terms-check`). In `agent` mode the author agent decides
//! each source of the terms queue; a human decides or clears any source's. A `DISALLOWED`
//! decision sets `TERMS_DISALLOWED` with the quoted clause; a human's decision that admits
//! crawling clears it. Every decision, clear and changed recheck appends one entry to the source's
//! terms history in its transaction.

use super::review_log::{ReviewLogEntry, log_committed_source};
use super::source_label::{clear_label, persisted_label, store_label};
use super::verdicts::check_agent_decision_rate;
use super::{CrawlerReviewRepository, ReviewRepositoryError, listing_source_id_from_uuid};
#[cfg(doc)]
use crate::review::model::AGENT_UNDECIDED_BEFORE_FINAL_ROUND;
use crate::review::model::{
    AppliedSourceLabel, AppliedTerms, ParkSchedule, ReviewActor, SourceLabel, SourceLabelNote,
    SourceLabelRequest, TERMS_RECHECK_INTERVAL_DAYS, TermsDecision, TermsDueForRecheck,
    TermsEventKind, TermsLabelEffect, TermsOutcome, TermsRecheckOutcome, TermsVerdict,
};
use listing_source_core::ListingSourceId;
use sqlx::{PgConnection, Postgres, Row, Transaction};
use time::{Duration, OffsetDateTime};
use url::Url;

/// Whether the agents decide the terms of the ListingSource `s` again while a decision stands: its
/// retry time has come. Binds nothing.
pub(crate) const TERMS_RETRY_DUE: &str = "COALESCE(s.terms_retry_at <= NOW(), FALSE)";

/// How many `UNDECIDED` decisions the review agents made for the ListingSource `s` in a row: since
/// its terms history last recorded anything else, such as a human's decision, a verdict that
/// decided, a clear or changed terms. Binds nothing.
const AGENT_UNDECIDED_IN_A_ROW: &str = "(SELECT COUNT(*) \
     FROM listing_source_terms_events e \
     WHERE e.listing_source_id = s.listing_source_id \
       AND e.terms_verdict = 'UNDECIDED' AND e.actor IN ('AGENT_AUTHOR', 'AGENT_REVIEWER') \
       AND e.occurred_at > COALESCE( \
           (SELECT MAX(h.occurred_at) FROM listing_source_terms_events h \
            WHERE h.listing_source_id = s.listing_source_id \
              AND (h.terms_verdict IS DISTINCT FROM 'UNDECIDED' \
                   OR h.actor NOT IN ('AGENT_AUTHOR', 'AGENT_REVIEWER'))), \
           '-infinity'::timestamptz))";

/// Whether the agents' next try of the ListingSource `s` is their final round: they decided
/// `UNDECIDED` at least `$2` times in a row ([`AGENT_UNDECIDED_BEFORE_FINAL_ROUND`]). Binds `$2`.
pub(crate) fn agent_final_round_due() -> String {
    format!("({AGENT_UNDECIDED_IN_A_ROW} >= $2)")
}

/// What a decision reads of its source under the source's row lock.
struct SourceUnderTerms {
    in_crawl_scope: bool,
    verdict: Option<TermsVerdict>,
    /// Whether the agents decide the standing decision again now.
    retry_due: bool,
    label: Option<(SourceLabel, ReviewActor)>,
}

impl CrawlerReviewRepository {
    /// Decides the ListingSource's terms as `actor`. `fingerprint` is the fingerprint of the
    /// decision's terms pages as the console read them, for a verdict that
    /// [reads them](TermsVerdict::reads_terms), and `None` for any other. A review agent decides
    /// only as the author, only a source the scope admits whose terms are undecided or due again,
    /// never one a human labelled, and never a verdict only a human records. A `DISALLOWED`
    /// decision labels the source `TERMS_DISALLOWED`; a human's decision that admits crawling
    /// clears that label. A decision that admits no crawl stops the source's crawling at once.
    pub async fn decide_terms(
        &self,
        listing_source_id: &ListingSourceId,
        actor: ReviewActor,
        decision: &TermsDecision,
        fingerprint: Option<&str>,
    ) -> Result<TermsOutcome, ReviewRepositoryError> {
        if !actor.may_change_candidates() {
            return Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
        }
        if actor.is_agent() && decision.verdict().is_human_only() {
            return Err(ReviewRepositoryError::TermsVerdictHumanOnly(
                decision.verdict().as_str(),
            ));
        }
        let mut transaction = self.pool.begin().await?;
        // The agents' decision lock comes before the source's row, in the order an approval
        // takes them, so a terms decision and an approval of the same source never deadlock.
        if actor.is_agent() {
            check_agent_decision_rate(
                &mut transaction,
                self.agent_decisions.limits().max_decisions_per_hour,
            )
            .await?;
        }
        let source = lock_source(&mut transaction, listing_source_id).await?;
        if actor.is_agent() {
            check_agent_may_decide(listing_source_id, &source)?;
        }
        let park = self.agent_decisions.park_schedule();
        let (label_effect, label) = match (decision.refusing_clause(), source.label) {
            (Some(refusing), _) => {
                let request = SourceLabelRequest::new(
                    SourceLabel::TermsDisallowed,
                    Some(refusing.label_note().clone()),
                )?;
                store_label(&mut transaction, listing_source_id, actor, &request, park).await?;
                (
                    TermsLabelEffect::Labelled,
                    Some(SourceLabel::TermsDisallowed),
                )
            }
            (None, Some((SourceLabel::TermsDisallowed, _)))
                if decision.verdict().admits_crawl() && !actor.is_agent() =>
            {
                clear_label(&mut transaction, listing_source_id, actor).await?;
                (TermsLabelEffect::ClearedLabel, None)
            }
            (None, label) => (TermsLabelEffect::None, label.map(|(label, _)| label)),
        };
        let applied = store_terms(
            &mut transaction,
            listing_source_id,
            actor,
            decision,
            fingerprint,
            park,
        )
        .await?;
        if !decision.verdict().admits_crawl() {
            self.withhold_crawl(&mut transaction, listing_source_id)
                .await?;
        }
        transaction.commit().await?;
        log_committed_source(
            &self.pool,
            listing_source_id,
            ReviewLogEntry::terms_decided(actor, decision.verdict())
                .with_retry_at(applied.retry_at),
        )
        .await;
        match label_effect {
            TermsLabelEffect::Labelled => {
                log_committed_source(
                    &self.pool,
                    listing_source_id,
                    ReviewLogEntry::source_labelled(actor, SourceLabel::TermsDisallowed, true),
                )
                .await;
            }
            TermsLabelEffect::ClearedLabel => {
                log_committed_source(
                    &self.pool,
                    listing_source_id,
                    ReviewLogEntry::source_label_cleared(actor),
                )
                .await;
            }
            TermsLabelEffect::None => {}
        }
        Ok(TermsOutcome {
            applied,
            label_effect,
            label,
        })
    }

    /// Clears the ListingSource's terms decision, so the terms queue offers it again and, where
    /// the terms gate holds, its crawling stops until it is decided; its label stays. Clearing a
    /// source without a decision changes nothing and succeeds.
    pub async fn clear_terms(
        &self,
        listing_source_id: &ListingSourceId,
        actor: ReviewActor,
    ) -> Result<(), ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let source = lock_source(&mut transaction, listing_source_id).await?;
        if source.verdict.is_none() {
            return Ok(());
        }
        clear_stored_terms(
            &mut transaction,
            listing_source_id,
            actor,
            TermsEventKind::Cleared,
        )
        .await?;
        self.withhold_crawl(&mut transaction, listing_source_id)
            .await?;
        transaction.commit().await?;
        log_committed_source(
            &self.pool,
            listing_source_id,
            ReviewLogEntry::terms_cleared(actor, TermsEventKind::Cleared),
        )
        .await;
        Ok(())
    }

    /// Labels the ListingSource `ROBOTS_DISALLOWED` as `actor` before its terms are read, because
    /// its robots.txt refuses the crawler its crawl root: the terms check fetches nothing more.
    /// A label a human set stands; the answer is `None` then.
    pub async fn label_robots_disallowed(
        &self,
        listing_source_id: &ListingSourceId,
        actor: ReviewActor,
        note: SourceLabelNote,
    ) -> Result<Option<AppliedSourceLabel>, ReviewRepositoryError> {
        if !actor.may_change_candidates() {
            return Err(ReviewRepositoryError::ReviewerMayNotChangeCandidates);
        }
        let request = SourceLabelRequest::new(SourceLabel::RobotsDisallowed, Some(note))?;
        let mut transaction = self.pool.begin().await?;
        let source = lock_source(&mut transaction, listing_source_id).await?;
        if source
            .label
            .is_some_and(|(_, labelled_by)| labelled_by == ReviewActor::Human)
        {
            return Ok(None);
        }
        if actor.is_agent() {
            check_agent_may_decide(listing_source_id, &source)?;
        }
        let stored = store_label(
            &mut transaction,
            listing_source_id,
            actor,
            &request,
            self.agent_decisions.park_schedule(),
        )
        .await?;
        transaction.commit().await?;
        log_committed_source(
            &self.pool,
            listing_source_id,
            ReviewLogEntry::source_labelled(actor, SourceLabel::RobotsDisallowed, true),
        )
        .await;
        Ok(Some(AppliedSourceLabel {
            label: SourceLabel::RobotsDisallowed,
            note: request.note().map(|note| note.as_str().to_owned()),
            labelled_at: stored.labelled_at,
            labelled_by: actor,
            retry_at: None,
        }))
    }

    /// The `ALLOWED` decisions whose recheck interval passed, of sources the scope admits that no
    /// label holds for good, the longest unchecked first, at most `limit`.
    pub async fn terms_due_for_recheck(
        &self,
        limit: i64,
    ) -> Result<Vec<TermsDueForRecheck>, ReviewRepositoryError> {
        let rows = sqlx::query(
            "SELECT listing_source_id, listing_source_name, terms_urls, terms_fingerprint \
             FROM listing_sources \
             WHERE in_crawl_scope AND terms_verdict = 'ALLOWED' AND terms_retry_at IS NULL \
               AND terms_checked_at <= NOW() - make_interval(days => $1) \
               AND (source_label IS NULL OR source_label_retry_at IS NOT NULL) \
             ORDER BY terms_checked_at, listing_source_id \
             LIMIT $2",
        )
        .bind(i32::try_from(TERMS_RECHECK_INTERVAL_DAYS).unwrap_or(i32::MAX))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let terms_urls = row
                    .try_get::<Vec<String>, _>("terms_urls")?
                    .iter()
                    .map(|raw| {
                        Url::parse(raw).map_err(|_| {
                            sqlx::Error::Decode(
                                format!("invalid persisted terms URL `{raw}`").into(),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(TermsDueForRecheck {
                    listing_source_id: listing_source_id_from_uuid(
                        row.try_get("listing_source_id")?,
                    )?,
                    listing_source_name: row.try_get("listing_source_name")?,
                    terms_urls,
                    fingerprint: row.try_get("terms_fingerprint")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(ReviewRepositoryError::from)
    }

    /// Records what a recheck found for the `ALLOWED` decision `due`: unchanged terms stand for
    /// another interval; changed terms clear the decision, as the crawler's, and stop crawling
    /// until the agents decide again; terms it could not read leave the decision standing and due
    /// for the agents now. A decision that changed since `due` was read is left alone and answers
    /// `false`.
    pub async fn record_terms_recheck(
        &self,
        due: &TermsDueForRecheck,
        outcome: TermsRecheckOutcome,
    ) -> Result<bool, ReviewRepositoryError> {
        let mut transaction = self.pool.begin().await?;
        let still_due = sqlx::query_scalar::<_, bool>(
            "SELECT terms_verdict IS NOT DISTINCT FROM 'ALLOWED' \
                    AND terms_fingerprint IS NOT DISTINCT FROM $2 AND terms_retry_at IS NULL \
             FROM listing_sources WHERE listing_source_id = $1 FOR UPDATE",
        )
        .bind(uuid::Uuid::from(due.listing_source_id))
        .bind(&due.fingerprint)
        .fetch_optional(&mut *transaction)
        .await?
        .unwrap_or(false);
        if !still_due {
            return Ok(false);
        }
        match outcome {
            TermsRecheckOutcome::Unchanged => {
                sqlx::query(
                    "UPDATE listing_sources SET terms_checked_at = NOW(), updated = NOW() \
                     WHERE listing_source_id = $1",
                )
                .bind(uuid::Uuid::from(due.listing_source_id))
                .execute(&mut *transaction)
                .await?;
            }
            TermsRecheckOutcome::Unreadable => {
                sqlx::query(
                    "UPDATE listing_sources SET terms_retry_at = NOW(), updated = NOW() \
                     WHERE listing_source_id = $1",
                )
                .bind(uuid::Uuid::from(due.listing_source_id))
                .execute(&mut *transaction)
                .await?;
            }
            TermsRecheckOutcome::Changed => {
                clear_stored_terms(
                    &mut transaction,
                    &due.listing_source_id,
                    ReviewActor::System,
                    TermsEventKind::TermsChanged,
                )
                .await?;
                self.withhold_crawl(&mut transaction, &due.listing_source_id)
                    .await?;
            }
        }
        transaction.commit().await?;
        log_committed_source(
            &self.pool,
            &due.listing_source_id,
            ReviewLogEntry::terms_rechecked(outcome),
        )
        .await;
        Ok(true)
    }

    /// Stops crawling the ListingSource in the transaction that leaves it without terms that admit
    /// it, where the terms gate holds, instead of at the next scope refresh: until then a source
    /// whose terms forbid it, or were not read, would still be crawled and its reviews worked.
    /// Only the scope refresh enables a source again.
    pub(super) async fn withhold_crawl(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        listing_source_id: &ListingSourceId,
    ) -> Result<(), ReviewRepositoryError> {
        if !self.agent_decisions.terms_gate().is_required() {
            return Ok(());
        }
        sqlx::query(
            "UPDATE listing_sources SET crawl_enabled = FALSE, updated = NOW() \
             WHERE listing_source_id = $1 AND crawl_enabled",
        )
        .bind(uuid::Uuid::from(*listing_source_id))
        .execute(&mut **transaction)
        .await?;
        Ok(())
    }
}

/// Refuses a review agent's decision on a source that is not its to decide.
fn check_agent_may_decide(
    listing_source_id: &ListingSourceId,
    source: &SourceUnderTerms,
) -> Result<(), ReviewRepositoryError> {
    if source.verdict.is_some() && !source.retry_due {
        return Err(ReviewRepositoryError::TermsAlreadyDecided(
            *listing_source_id,
        ));
    }
    if !source.in_crawl_scope {
        return Err(ReviewRepositoryError::SourceNotInCrawlScope(
            *listing_source_id,
        ));
    }
    match source.label {
        Some((_, ReviewActor::Human)) => {
            Err(ReviewRepositoryError::HumanLabelStands(*listing_source_id))
        }
        Some((SourceLabel::TermsDisallowed, _)) => {
            Err(ReviewRepositoryError::TermsLabelStands(*listing_source_id))
        }
        _ => Ok(()),
    }
}

/// Locks the ListingSource's row and reads what a decision depends on; a stored verdict, label or
/// actor none has fails closed.
async fn lock_source(
    transaction: &mut Transaction<'_, Postgres>,
    listing_source_id: &ListingSourceId,
) -> Result<SourceUnderTerms, ReviewRepositoryError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT s.in_crawl_scope, s.terms_verdict, s.source_label, s.source_labelled_by, \
                {TERMS_RETRY_DUE} AS retry_due \
         FROM listing_sources s WHERE s.listing_source_id = $1 FOR UPDATE"
    )))
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(ReviewRepositoryError::ListingSourceNotFound(
        *listing_source_id,
    ))?;
    let label = match (
        row.try_get::<Option<String>, _>("source_label")?,
        row.try_get::<Option<String>, _>("source_labelled_by")?,
    ) {
        (Some(label), Some(actor)) => Some((persisted_label(&label)?, persisted_actor(&actor)?)),
        _ => None,
    };
    Ok(SourceUnderTerms {
        in_crawl_scope: row.try_get("in_crawl_scope")?,
        verdict: row
            .try_get::<Option<String>, _>("terms_verdict")?
            .map(|verdict| persisted_verdict(&verdict))
            .transpose()?,
        retry_due: row.try_get("retry_due")?,
        label,
    })
}

pub(super) fn persisted_verdict(name: &str) -> Result<TermsVerdict, sqlx::Error> {
    TermsVerdict::from_persisted(name).ok_or_else(|| {
        sqlx::Error::Decode(format!("invalid persisted terms_verdict `{name}`").into())
    })
}

fn persisted_actor(name: &str) -> Result<ReviewActor, sqlx::Error> {
    ReviewActor::from_persisted(name)
        .ok_or_else(|| sqlx::Error::Decode(format!("invalid persisted actor `{name}`").into()))
}

/// When the agents decide a decision of `actor` again while it stands: a review agent's
/// `UNDECIDED` on the [terms retry schedule](ParkSchedule::terms_retry_after), a `NO_TERMS` after
/// the recheck interval, since a fingerprint cannot find terms a shop added; never for any other.
async fn retry_after(
    connection: &mut PgConnection,
    listing_source_id: &ListingSourceId,
    actor: ReviewActor,
    verdict: TermsVerdict,
    park: ParkSchedule,
) -> Result<Option<Duration>, sqlx::Error> {
    Ok(match verdict {
        TermsVerdict::Undecided if actor.is_agent() => {
            let undecided = agent_undecided_in_a_row(connection, listing_source_id).await?;
            Some(park.terms_retry_after(undecided.saturating_add(1)))
        }
        TermsVerdict::NoTerms => Some(Duration::days(TERMS_RECHECK_INTERVAL_DAYS)),
        _ => None,
    })
}

/// Stores `actor`'s terms `decision` on the ListingSource and appends it to the source's terms
/// history, answering it as applied. The first decision ends the source's part in the one-off
/// backfill: should its decision be cleared, it waits uncrawled like a new source.
async fn store_terms(
    transaction: &mut Transaction<'_, Postgres>,
    listing_source_id: &ListingSourceId,
    actor: ReviewActor,
    decision: &TermsDecision,
    fingerprint: Option<&str>,
    park: ParkSchedule,
) -> Result<AppliedTerms, ReviewRepositoryError> {
    let verdict = decision.verdict();
    let retry_after = retry_after(transaction, listing_source_id, actor, verdict, park)
        .await?
        .map(|wait| wait.as_seconds_f64());
    let terms_urls: Vec<String> = decision.terms_urls().iter().map(Url::to_string).collect();
    let clause = decision
        .refusing_clause()
        .map(|refusing| refusing.clause().as_str());
    let (decided_at, checked_at, retry_at) = sqlx::query_as::<
        _,
        (
            OffsetDateTime,
            Option<OffsetDateTime>,
            Option<OffsetDateTime>,
        ),
    >(
        "UPDATE listing_sources \
         SET terms_verdict = $2, terms_note = $3, terms_clause = $4, terms_urls = $5, \
             terms_fingerprint = $6, terms_decided_at = NOW(), terms_decided_by = $7, \
             terms_checked_at = CASE WHEN $6::text IS NULL THEN NULL ELSE NOW() END, \
             terms_retry_at = NOW() + make_interval(secs => $8::float8), \
             terms_backfill = FALSE, terms_crawl_host = crawl_host, updated = NOW() \
         WHERE listing_source_id = $1 \
         RETURNING terms_decided_at, terms_checked_at, terms_retry_at",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(verdict.as_str())
    .bind(decision.note().as_str())
    .bind(clause)
    .bind(&terms_urls)
    .bind(fingerprint)
    .bind(actor.as_str())
    .bind(retry_after)
    .fetch_one(&mut **transaction)
    .await?;
    sqlx::query(
        "INSERT INTO listing_source_terms_events \
             (listing_source_id, event_kind, terms_verdict, note, clause, terms_urls, \
              terms_fingerprint, actor) \
         VALUES ($1, 'DECIDED', $2, $3, $4, $5, $6, $7)",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(verdict.as_str())
    .bind(decision.note().as_str())
    .bind(clause)
    .bind(&terms_urls)
    .bind(fingerprint)
    .bind(actor.as_str())
    .execute(&mut **transaction)
    .await?;
    Ok(AppliedTerms {
        verdict,
        note: decision.note().as_str().to_owned(),
        clause: clause.map(str::to_owned),
        terms_urls,
        decided_at,
        decided_by: actor,
        checked_at,
        retry_at,
    })
}

/// How many `UNDECIDED` decisions the review agents made for the ListingSource in a row, before
/// the one being stored.
async fn agent_undecided_in_a_row(
    connection: &mut PgConnection,
    listing_source_id: &ListingSourceId,
) -> Result<u32, sqlx::Error> {
    let count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT {AGENT_UNDECIDED_IN_A_ROW} FROM listing_sources s \
         WHERE s.listing_source_id = $1"
    )))
    .bind(uuid::Uuid::from(*listing_source_id))
    .fetch_one(connection)
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Clears the ListingSource's terms decision and appends `kind`, a clear or a changed recheck, to
/// its terms history, so the terms queue offers the source again.
pub(super) async fn clear_stored_terms(
    transaction: &mut Transaction<'_, Postgres>,
    listing_source_id: &ListingSourceId,
    actor: ReviewActor,
    kind: TermsEventKind,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE listing_sources \
         SET terms_verdict = NULL, terms_note = NULL, terms_clause = NULL, terms_urls = '{}', \
             terms_fingerprint = NULL, terms_decided_at = NULL, terms_decided_by = NULL, \
             terms_checked_at = NULL, terms_retry_at = NULL, terms_backfill = FALSE, \
             terms_crawl_host = NULL, \
             updated = NOW() \
         WHERE listing_source_id = $1",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .execute(&mut **transaction)
    .await?;
    sqlx::query(
        "INSERT INTO listing_source_terms_events (listing_source_id, event_kind, actor) \
         VALUES ($1, $2, $3)",
    )
    .bind(uuid::Uuid::from(*listing_source_id))
    .bind(kind.as_str())
    .bind(actor.as_str())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An agent decides, or labels from robots.txt, only an undecided source in scope that no
    /// human labelled and whose terms label does not stand: only a human acts over that label.
    #[test]
    fn should_leave_a_source_the_agents_may_not_decide_to_a_human() {
        let id = ListingSourceId::new();
        let undecided = SourceUnderTerms {
            in_crawl_scope: true,
            verdict: None,
            retry_due: false,
            label: None,
        };
        assert!(check_agent_may_decide(&id, &undecided).is_ok());
        for (source, refused) in [
            (
                SourceUnderTerms {
                    verdict: Some(TermsVerdict::Allowed),
                    ..undecided
                },
                "ALREADY_DECIDED",
            ),
            (
                SourceUnderTerms {
                    in_crawl_scope: false,
                    ..undecided
                },
                "NOT_IN_CRAWL_SCOPE",
            ),
            (
                SourceUnderTerms {
                    label: Some((SourceLabel::ShopClosed, ReviewActor::Human)),
                    ..undecided
                },
                "HUMAN_LABEL",
            ),
            (
                SourceUnderTerms {
                    label: Some((SourceLabel::TermsDisallowed, ReviewActor::AgentAuthor)),
                    ..undecided
                },
                "TERMS_LABEL",
            ),
        ] {
            let error = check_agent_may_decide(&id, &source).expect_err(refused);
            let matches = match refused {
                "ALREADY_DECIDED" => matches!(error, ReviewRepositoryError::TermsAlreadyDecided(_)),
                "NOT_IN_CRAWL_SCOPE" => {
                    matches!(error, ReviewRepositoryError::SourceNotInCrawlScope(_))
                }
                "HUMAN_LABEL" => matches!(error, ReviewRepositoryError::HumanLabelStands(_)),
                _ => matches!(error, ReviewRepositoryError::TermsLabelStands(_)),
            };
            assert!(matches, "{refused}: {error}");
        }
    }
}
