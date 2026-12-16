//! The digest's terms section: what the terms pass decided, from what the console stored after
//! each process (the agent's report only where the console could not be read).

use super::ledger::{RecheckRecord, RobotsRecord, TermsEntry, TermsRecord};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The digest's terms section for `entries`: the count of each outcome, robots.txt refusals
/// included; the sources whose terms forbid the crawler, with the clause; the undecided sources;
/// the rechecks; and the processes that decided nothing.
pub fn digest_section(entries: &[TermsEntry]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "## Terms checks\n");
    let processes: Vec<&TermsRecord> = entries
        .iter()
        .filter_map(|entry| match entry {
            TermsEntry::Process(record) => Some(&**record),
            _ => None,
        })
        .collect();
    let robots: Vec<&RobotsRecord> = entries
        .iter()
        .filter_map(|entry| match entry {
            TermsEntry::Robots(record) => Some(record),
            _ => None,
        })
        .collect();
    let rechecks: Vec<&RecheckRecord> = entries
        .iter()
        .filter_map(|entry| match entry {
            TermsEntry::Recheck(record) => Some(record),
            _ => None,
        })
        .collect();
    if entries.is_empty() {
        let _ = writeln!(out, "No terms check ran.\n");
        return out;
    }
    let decided: Vec<(&TermsRecord, &str)> = processes
        .iter()
        .filter_map(|record| record.decided().map(|verdict| (*record, verdict)))
        .collect();
    let cost: f64 = processes.iter().map(|record| record.total_cost_usd).sum();
    let backfill = processes.iter().filter(|record| record.backfill).count();
    let _ = writeln!(
        out,
        "{} checks ({} refused by robots.txt; {} of the backfill), {} decided, ${cost:.2}.\n",
        processes.len() + robots.len(),
        robots.len(),
        backfill,
        decided.len()
    );
    let mut by_outcome: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, verdict) in &decided {
        *by_outcome.entry(verdict).or_default() += 1;
    }
    if !robots.is_empty() {
        *by_outcome.entry("ROBOTS_DISALLOWED").or_default() += robots.len();
    }
    for (outcome, count) in &by_outcome {
        let _ = writeln!(out, "- {outcome}: {count}");
    }
    out.push('\n');
    let name = |record: &TermsRecord| {
        format!(
            "{} ({})",
            record.listing_source_name, record.listing_source_id
        )
    };
    list(
        &mut out,
        "Terms that forbid the crawler (TERMS_DISALLOWED)",
        decided
            .iter()
            .filter(|(_, verdict)| *verdict == "DISALLOWED")
            .map(|(record, _)| {
                let stored = record.stored.as_ref();
                let clause = stored
                    .and_then(|stored| stored.clause.as_deref())
                    .map_or_else(
                        || "clause not read back".to_owned(),
                        |clause| format!("“{clause}”"),
                    );
                let pages = stored
                    .map(|stored| stored.terms_urls.join(", "))
                    .unwrap_or_default();
                format!("{}: {clause} {pages}", name(record))
            })
            .collect(),
    );
    list(
        &mut out,
        "Undecided (retried, then parked)",
        processes
            .iter()
            .filter(|record| record.decided() == Some("UNDECIDED") || record.handed_over())
            .map(|record| {
                if record.handed_over() {
                    format!(
                        "{}: decided UNDECIDED by the runner after its terms checks kept ending without a decision; the last: {}",
                        name(record),
                        record.failure_text()
                    )
                } else {
                    let summary = record
                        .report
                        .as_ref()
                        .map_or("no report", |report| report.summary.as_str());
                    format!("{}: {summary}", name(record))
                }
            })
            .collect(),
    );
    list(
        &mut out,
        "robots.txt refuses the crawler (ROBOTS_DISALLOWED)",
        robots
            .iter()
            .map(|record| {
                format!(
                    "{} ({}){}",
                    record.listing_source_name,
                    record.listing_source_id,
                    if record.labelled {
                        ""
                    } else {
                        ": a human's label stands"
                    }
                )
            })
            .collect(),
    );
    let mut by_recheck: BTreeMap<&str, usize> = BTreeMap::new();
    for record in &rechecks {
        *by_recheck.entry(record.outcome.as_str()).or_default() += 1;
    }
    list(
        &mut out,
        "Rechecks of allowed terms",
        by_recheck
            .iter()
            .map(|(outcome, count)| format!("{outcome}: {count}"))
            .chain(
                rechecks
                    .iter()
                    .filter(|record| record.outcome == "CHANGED")
                    .map(|record| {
                        format!(
                            "changed, decided again before the next crawl: {} ({})",
                            record.listing_source_name, record.listing_source_id
                        )
                    }),
            )
            .collect(),
    );
    list(
        &mut out,
        "Processes without a decision",
        processes
            .iter()
            .filter(|record| record.decided().is_none())
            .map(|record| format!("{}: {}", name(record), record.failure_text()))
            .collect(),
    );
    out
}

fn list(out: &mut String, title: &str, rows: Vec<String>) {
    let _ = writeln!(out, "### {title}\n");
    if rows.is_empty() {
        let _ = writeln!(out, "None.\n");
        return;
    }
    for row in rows {
        let _ = writeln!(out, "- {row}");
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_agent_runner::ledger::ProcessEnd;
    use crate::review_agent_runner::terms::ledger::{StoredTerms, TermsReport};
    use crate::review_agent_runner::terms::tests::queued_source;
    use time::OffsetDateTime;

    fn process(index: usize, stored: Option<StoredTerms>) -> TermsRecord {
        TermsRecord {
            end: ProcessEnd::Reported,
            stored,
            report: Some(TermsReport {
                listing_source_id: String::new(),
                verdict: "NOT_DECIDED".to_owned(),
                summary: "read /agb".to_owned(),
            }),
            ..TermsRecord::of(&queued_source(index))
        }
    }

    fn stored(verdict: &str, clause: Option<&str>) -> Option<StoredTerms> {
        Some(StoredTerms {
            verdict: Some(verdict.to_owned()),
            clause: clause.map(str::to_owned),
            terms_urls: vec!["https://shop.example/agb".to_owned()],
        })
    }

    /// The digest counts each outcome, robots refusals included, and lists the refusing clauses,
    /// the undecided sources and the changed terms by name.
    #[test]
    fn should_count_each_outcome_and_list_the_refusals_and_the_undecided() {
        let refusing = process(
            1,
            stored("DISALLOWED", Some("Der Einsatz von Bots ist untersagt.")),
        );
        let undecided = process(2, stored("UNDECIDED", None));
        let handed_over = TermsRecord {
            handed_over_at: Some(OffsetDateTime::now_utc()),
            failure: Some("stopped after its timeout".to_owned()),
            stored: Some(StoredTerms::default()),
            ..process(3, None)
        };
        let entries = vec![
            TermsEntry::Process(Box::new(process(0, stored("ALLOWED", None)))),
            TermsEntry::Process(Box::new(refusing.clone())),
            TermsEntry::Process(Box::new(undecided.clone())),
            TermsEntry::Process(Box::new(handed_over.clone())),
            TermsEntry::Robots(RobotsRecord {
                at: OffsetDateTime::now_utc(),
                listing_source_id: queued_source(4).listing_source_id,
                listing_source_name: "Robots Shop".to_owned(),
                labelled: true,
            }),
            TermsEntry::Recheck(RecheckRecord {
                at: OffsetDateTime::now_utc(),
                listing_source_id: queued_source(5).listing_source_id,
                listing_source_name: "Changed Shop".to_owned(),
                outcome: "CHANGED".to_owned(),
            }),
        ];

        let section = digest_section(&entries);

        for expected in [
            "5 checks (1 refused by robots.txt; 4 of the backfill), 3 decided".to_owned(),
            "- ALLOWED: 1".to_owned(),
            "- DISALLOWED: 1".to_owned(),
            "- ROBOTS_DISALLOWED: 1".to_owned(),
            "- UNDECIDED: 1".to_owned(),
            format!(
                "- {} ({}): “Der Einsatz von Bots ist untersagt.” https://shop.example/agb",
                refusing.listing_source_name, refusing.listing_source_id
            ),
            format!(
                "- {} ({}): read /agb",
                undecided.listing_source_name, undecided.listing_source_id
            ),
            "decided UNDECIDED by the runner after its terms checks kept ending without a decision; the last: stopped after its timeout"
                .to_owned(),
            "- Robots Shop (".to_owned(),
            "- CHANGED: 1".to_owned(),
            "changed, decided again before the next crawl: Changed Shop".to_owned(),
        ] {
            assert!(section.contains(&expected), "{expected}\n{section}");
        }
    }

    #[test]
    fn should_say_when_no_terms_check_ran() {
        assert!(digest_section(&[]).contains("No terms check ran."));
    }
}
