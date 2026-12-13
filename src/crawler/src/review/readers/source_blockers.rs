//! Each overview row's [phase](SourcePhase) and [blockers](SourceBlocker), computed in SQL from the
//! mapping table of [`source_phase`](crate::review::model::source_phase), so the list, its
//! filters and the first page's funnel count the same thing. The contract is in
//! `docs/crawler/README.md#source-phases`.

use crate::network::policy::DomainFailureKind;
use crate::review::model::{
    STALE_AFTER_DAYS, SourceBlocker, SourceLabel, SourcePhase, crawl_error_kind_blockers,
    label_blocker, scrape_failure_blocker,
};
use crate::spider::candidate_service::RATE_LIMITED_CRAWL_OUTCOME;

/// The columns the blocker conditions read beside the overview's own, for a select over the
/// overview rows with `needs_operator`, `crawl_failed` and the counts of the URL pass:
/// `scraped_recently`, whether a product page was scraped within [`STALE_AFTER_DAYS`],
/// `failed_crawl_kind`, the error kind of a crawl-enabled source's failed or parked crawl, read
/// only then because an outcome after it leaves the kind behind, `scrape_streak_kind`, the kind of
/// a crawl-enabled source's scrape failure streak, and `pattern_found`, whether its live URL
/// pattern found product pages.
pub(super) fn evidence_columns() -> String {
    format!(
        "COALESCE(last_successful_scrape > NOW() - INTERVAL '{STALE_AFTER_DAYS} days', FALSE)
             AS scraped_recently,
         CASE WHEN crawl_enabled AND (crawl_failed OR needs_operator)
              THEN last_crawl_error_kind END AS failed_crawl_kind,
         CASE WHEN crawl_enabled AND scrape_failure_streak > 0
              THEN last_scrape_error_kind END AS scrape_streak_kind,
         (url_pattern_state = 'MATCHED' AND product_urls > 0) AS pattern_found"
    )
}

/// `blockers`, every blocker that holds for the row in priority order, `blocker`, the first that
/// blocks it, null for a live source, and `parked_blocker`, the blocker of the failure kind a parked
/// crawl waits for an operator on, which holds whether or not it blocks; for a select over rows
/// with [`evidence_columns`].
pub(super) fn blocker_columns() -> String {
    let conditions = SourceBlocker::ALL.map(|blocker| (blocker, blocker_condition(blocker)));
    let holding = conditions
        .iter()
        .map(|(blocker, condition)| {
            format!(
                "CASE WHEN {} THEN '{}' END",
                condition.holds,
                blocker.as_str()
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let blocking = conditions
        .iter()
        .map(|(blocker, condition)| {
            format!("WHEN {} THEN '{}'", condition.blocks, blocker.as_str())
        })
        .collect::<Vec<_>>()
        .join("\n");
    let parking = crawl_error_kind_blockers()
        .map(|(kind, blocker)| format!("WHEN '{kind}' THEN '{}'", blocker.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "array_remove(ARRAY[{holding}]::text[], NULL) AS blockers,
         CASE {blocking} END AS blocker,
         CASE WHEN needs_operator THEN CASE failed_crawl_kind {parking} END END AS parked_blocker"
    )
}

/// `phase`, the phase of the row's `blocker`, null for a live source.
pub(super) fn phase_column() -> String {
    let cases = SourcePhase::ALL
        .map(|phase| {
            let blockers = SourceBlocker::ALL
                .into_iter()
                .filter(|blocker| blocker.phase() == phase)
                .map(SourceBlocker::as_str);
            format!(
                "WHEN blocker IN ({}) THEN '{}'",
                quoted(blockers),
                phase.as_str()
            )
        })
        .join("\n");
    format!("CASE {cases} END AS phase")
}

/// When a blocker holds for a row, and when it blocks it; `blocks` implies `holds`.
#[derive(Debug, PartialEq, Eq)]
struct BlockerCondition {
    holds: String,
    blocks: String,
}

/// The blocker's labels, which always block; its crawl and scrape failure kinds, which block only
/// while no product page was scraped recently, since that page shows the shop answers; and its
/// own state.
fn blocker_condition(blocker: SourceBlocker) -> BlockerCondition {
    let mut holds = Vec::new();
    let mut blocks = Vec::new();
    let labels = SourceLabel::ALL
        .into_iter()
        .filter(|label| label_blocker(*label) == blocker)
        .map(SourceLabel::as_str)
        .collect::<Vec<_>>();
    if !labels.is_empty() {
        let labelled = format!("source_label IN ({})", quoted(labels));
        holds.push(labelled.clone());
        blocks.push(labelled);
    }
    let crawl_kinds = crawl_error_kind_blockers()
        .filter(|(_, each)| *each == blocker)
        .map(|(kind, _)| kind)
        .collect::<Vec<_>>();
    let scrape_kinds = DomainFailureKind::ALL
        .into_iter()
        .filter(|kind| scrape_failure_blocker(*kind) == blocker)
        .map(DomainFailureKind::as_str)
        .collect::<Vec<_>>();
    for (column, kinds) in [
        ("failed_crawl_kind", crawl_kinds),
        ("scrape_streak_kind", scrape_kinds),
    ] {
        if !kinds.is_empty() {
            let failing = format!("{column} IN ({})", quoted(kinds));
            blocks.push(format!("({failing} AND NOT scraped_recently)"));
            holds.push(failing);
        }
    }
    if let Some((state_holds, state_blocks)) = state_condition(blocker) {
        holds.push(state_holds);
        blocks.push(state_blocks);
    }
    BlockerCondition {
        holds: any(holds),
        blocks: any(blocks),
    }
}

/// The condition of `blocker` that no label or failure kind records, as `(holds, blocks)`. A
/// condition of some product URLs blocks only once it covers at least half of them; on fewer it
/// is a secondary blocker of a source whose other pages still come in.
fn state_condition(blocker: SourceBlocker) -> Option<(String, String)> {
    let both = |condition: &str| Some((condition.to_owned(), condition.to_owned()));
    let unless_scraped = |condition: &str| {
        Some((
            condition.to_owned(),
            format!("{condition} AND NOT scraped_recently"),
        ))
    };
    let of_most_urls = |urls: &str, of: &str| {
        Some((
            format!("crawl_enabled AND {urls} > 0"),
            format!("crawl_enabled AND {urls} > 0 AND {urls} * 2 >= {of}"),
        ))
    };
    match blocker {
        SourceBlocker::Disqualified => both("qualification = 'DISQUALIFIED'"),
        SourceBlocker::QualificationUndecided => both("qualification = 'NEEDS_HUMAN'"),
        SourceBlocker::AwaitingQualification => {
            both("qualification IS NULL AND NOT crawl_enabled AND in_crawl_scope")
        }
        SourceBlocker::OutOfScope => {
            both("qualification IS NULL AND NOT crawl_enabled AND NOT in_crawl_scope")
        }
        SourceBlocker::NoCrawlRoot => both("crawl_enabled AND NOT in_crawl_scope"),
        SourceBlocker::CrawlingOff => both(
            "qualification = 'QUALIFIED' AND source_label IS NULL AND NOT crawl_enabled
             AND NOT in_crawl_scope",
        ),
        SourceBlocker::StartsNextRefresh => both(
            "qualification = 'QUALIFIED' AND source_label IS NULL AND NOT crawl_enabled
             AND in_crawl_scope",
        ),
        SourceBlocker::UrlPatternInReview => {
            both("crawl_enabled AND NOT pattern_found AND pending_url_pattern_reviews > 0")
        }
        SourceBlocker::NoUrlPattern => {
            both("crawl_enabled AND NOT pattern_found AND pending_url_pattern_reviews = 0")
        }
        SourceBlocker::NoProductSchema => both("crawl_enabled AND NOT has_product_schemas"),
        SourceBlocker::DomainMove => both("crawl_enabled AND domain_move_to_host IS NOT NULL"),
        SourceBlocker::RateLimited => unless_scraped(&format!(
            "crawl_enabled AND (crawl_rate_limited_until > NOW()
                                OR last_crawl_outcome = '{RATE_LIMITED_CRAWL_OUTCOME}')"
        )),
        SourceBlocker::IdentityConflicts => of_most_urls("identity_conflict_urls", "product_urls"),
        SourceBlocker::BlockedByReview => of_most_urls("blocked_urls", "product_urls"),
        SourceBlocker::HeldRemovals => of_most_urls("held_removal_urls", "product_urls"),
        SourceBlocker::PagesFailing => of_most_urls("failing_page_urls", "tried_page_urls"),
        SourceBlocker::NothingScraped => both("crawl_enabled AND NOT scraped_recently"),
        SourceBlocker::NotAnEshop
        | SourceBlocker::NotAnAntiqueShop
        | SourceBlocker::ShopClosed
        | SourceBlocker::BotProtection
        | SourceBlocker::RefusesCrawler
        | SourceBlocker::LoginRequired
        | SourceBlocker::RobotsDisallowed
        | SourceBlocker::NotConnecting
        | SourceBlocker::TlsError
        | SourceBlocker::RedirectsAway
        | SourceBlocker::CrawlServerError
        | SourceBlocker::NoPages
        | SourceBlocker::UrlPatternNotApplicable
        | SourceBlocker::JavascriptRendered
        | SourceBlocker::ProductSchemaNotApplicable
        | SourceBlocker::ApproachNotApplicable
        | SourceBlocker::AgentsUnresolved
        | SourceBlocker::Other
        | SourceBlocker::NoProductUrls
        | SourceBlocker::ScrapesTimeOut
        | SourceBlocker::ServerErrors => None,
    }
}

/// `names` as a list of SQL string literals; they are static identifiers without quotes.
fn quoted<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names
        .into_iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn any(conditions: Vec<String>) -> String {
    format!("({})", conditions.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::discovery::website_spider::CrawlFailureKind;

    #[test]
    fn should_give_every_blocker_a_condition() {
        for blocker in SourceBlocker::ALL {
            let condition = blocker_condition(blocker);
            assert_ne!(condition.holds, "()", "{blocker:?}");
            assert_ne!(condition.blocks, "()", "{blocker:?}");
        }
    }

    #[test]
    fn should_block_on_a_label_always_and_on_a_failure_only_without_a_recent_scrape() {
        assert_eq!(
            blocker_condition(SourceBlocker::BotProtection),
            BlockerCondition {
                holds: "(source_label IN ('BOT_PROTECTION') OR failed_crawl_kind IN \
                        ('CloudflareChallenge', 'BotProtection'))"
                    .to_owned(),
                blocks: "(source_label IN ('BOT_PROTECTION') OR (failed_crawl_kind IN \
                         ('CloudflareChallenge', 'BotProtection') AND NOT scraped_recently))"
                    .to_owned(),
            }
        );
    }

    #[test]
    fn should_name_every_label_crawl_kind_and_circuit_kind_in_one_blocker() {
        let columns = blocker_columns();
        for label in SourceLabel::ALL {
            assert!(
                columns.contains(&format!("'{}'", label.as_str())),
                "{label:?}"
            );
        }
        for kind in CrawlFailureKind::ALL {
            assert!(columns.contains(&format!("'{kind}'")), "{kind}");
        }
        for kind in DomainFailureKind::ALL {
            assert!(
                columns.contains(&format!("'{}'", kind.as_str())),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn should_stop_counting_a_source_live_after_the_stale_days_without_a_scrape() {
        assert!(
            evidence_columns().contains(&format!(
                "last_successful_scrape > NOW() - INTERVAL '{STALE_AFTER_DAYS} days'"
            )),
            "scraped_recently names STALE_AFTER_DAYS as a literal"
        );
    }

    #[test]
    fn should_name_every_phase_of_a_blocker() {
        let column = phase_column();
        for blocker in SourceBlocker::ALL {
            assert!(
                column.contains(&format!("'{}'", blocker.as_str())),
                "{blocker:?}"
            );
        }
        for phase in SourcePhase::ALL {
            assert!(
                column.contains(&format!("'{}'", phase.as_str())),
                "{phase:?}"
            );
        }
    }
}
