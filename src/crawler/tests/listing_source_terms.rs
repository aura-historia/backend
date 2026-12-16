//! The terms check of a ListingSource against PostgreSQL: the gate the scope sync applies in
//! `agent` mode, the queue the author agent works, what a decision does to the source's label and
//! crawling, the agents' retries, the recheck of a standing decision and the append-only history
//! (`docs/crawler/README.md#terms-check`).

use async_trait::async_trait;
use crawler::authoring::CrawlerAuthoringMode;
use crawler::review::agent_decisions::{AgentDecisionPolicy, AgentLimits};
use crawler::review::model::{
    ReviewActor, SourceBlocker, SourceLabel, SourceLabelNote, SourceLabelRequest, TermsClause,
    TermsDecision, TermsLabelEffect, TermsRecheckOutcome, TermsVerdict,
};
use crawler::review::readers::{ListingSourceOverviewReader, TermsQueueReader};
use crawler::review::repository::{CrawlerReviewRepository, ReviewRepositoryError};
use crawler::service::listing_source_registration::{
    ListingSourceRegistrationRepositoryImpl, ListingSourceRegistrationService,
    ListingSourceRegistrationSource, ListingSourceSyncError, RegisteredListingSource, TermsGate,
};
use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
use sqlx::PgPool;
use test_api::*;
use url::Url;

const POSTGRES: Postgres = Postgres::new("src/crawler/migrations");
const FINGERPRINT: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const CHANGED: &str = "0000000000000000000000000000000000000000000000000000000000000000";

struct FixedScope(Vec<RegisteredListingSource>);

#[async_trait]
impl ListingSourceRegistrationSource for FixedScope {
    async fn fetch_registered_listing_sources(
        &self,
    ) -> Result<Vec<RegisteredListingSource>, ListingSourceSyncError> {
        Ok(self.0.clone())
    }
}

fn registered(listing_source_id: ListingSourceId, url: &str) -> RegisteredListingSource {
    RegisteredListingSource {
        listing_source_id,
        listing_source_name: ListingSourceName::try_from("Shop").unwrap(),
        listing_source_slug: ListingSourceSlugId::raw("shop").unwrap(),
        crawl_enabled: true,
        presentation_url: Some(url.to_owned()),
    }
}

async fn sync(pool: &PgPool, gate: TermsGate, scope: Vec<RegisteredListingSource>) {
    ListingSourceRegistrationService::new(
        Box::new(FixedScope(scope)),
        Box::new(ListingSourceRegistrationRepositoryImpl::new(
            pool.clone(),
            gate,
        )),
    )
    .sync()
    .await
    .unwrap_or_else(|error| panic!("sync the scope: {error}"));
}

fn agent_mode(pool: &PgPool) -> CrawlerReviewRepository {
    CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(AgentDecisionPolicy::new(
        CrawlerAuthoringMode::Agent,
        AgentLimits::default(),
    ))
}

async fn crawl_enabled(pool: &PgPool, listing_source_id: ListingSourceId) -> bool {
    sqlx::query_scalar("SELECT crawl_enabled FROM listing_sources WHERE listing_source_id = $1")
        .bind(listing_source_id.as_uuid())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn queued(pool: &PgPool) -> Vec<(ListingSourceId, bool)> {
    TermsQueueReader::new(pool.clone())
        .read()
        .await
        .unwrap()
        .sources
        .into_iter()
        .map(|source| (source.listing_source_id, source.backfill))
        .collect()
}

fn note(text: &str) -> SourceLabelNote {
    SourceLabelNote::try_from(text.to_owned()).unwrap()
}

fn page(url: &str) -> Url {
    Url::parse(url).unwrap()
}

fn allowed(url: &str) -> TermsDecision {
    TermsDecision::new(
        TermsVerdict::Allowed,
        vec![page(url)],
        None,
        note("ordinary sales terms, nothing on automated access"),
    )
    .unwrap()
}

fn disallowed(url: &str) -> TermsDecision {
    TermsDecision::new(
        TermsVerdict::Disallowed,
        vec![page(url)],
        Some((
            TermsClause::try_from("Der Einsatz von Crawlern ist untersagt.".to_owned()).unwrap(),
            page(url),
        )),
        note("§ 7 forbids crawlers"),
    )
    .unwrap()
}

fn without_pages(verdict: TermsVerdict, text: &str) -> TermsDecision {
    TermsDecision::new(verdict, Vec::new(), None, note(text)).unwrap()
}

/// Marks `listing_source_id` as a source that existed before the terms check did, as the migration
/// marks every source it finds in scope.
async fn make_backfill(pool: &PgPool, listing_source_id: ListingSourceId) {
    sqlx::query("UPDATE listing_sources SET terms_backfill = TRUE WHERE listing_source_id = $1")
        .bind(listing_source_id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
}

/// The terms history of the source, oldest first: kind, verdict and actor of each entry.
async fn history(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) -> Vec<(String, Option<String>, String)> {
    sqlx::query_as(
        "SELECT event_kind, terms_verdict, actor FROM listing_source_terms_events \
         WHERE listing_source_id = $1 ORDER BY occurred_at",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_all(pool)
    .await
    .unwrap()
}

fn entry(kind: &str, verdict: Option<&str>, actor: &str) -> (String, Option<String>, String) {
    (
        kind.to_owned(),
        verdict.map(str::to_owned),
        actor.to_owned(),
    )
}

/// The source's label, its note and whether the label expires.
async fn label_of(
    pool: &PgPool,
    listing_source_id: ListingSourceId,
) -> (Option<String>, Option<String>, bool) {
    sqlx::query_as(
        "SELECT source_label, source_label_note, source_label_retry_at IS NOT NULL \
         FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Moves the source's standing terms decision `hours` into the past, as if it had stood that long.
async fn age_terms(pool: &PgPool, listing_source_id: ListingSourceId, hours: i32) {
    sqlx::query(
        "UPDATE listing_sources \
         SET terms_decided_at = terms_decided_at - make_interval(hours => $2), \
             terms_checked_at = terms_checked_at - make_interval(hours => $2), \
             terms_retry_at = terms_retry_at - make_interval(hours => $2) \
         WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .bind(hours)
    .execute(pool)
    .await
    .unwrap();
}

/// How long after the source's decision the agents decide it again, in whole hours.
async fn retry_after_hours(pool: &PgPool, listing_source_id: ListingSourceId) -> Option<i64> {
    sqlx::query_scalar(
        "SELECT ROUND(EXTRACT(EPOCH FROM terms_retry_at - terms_decided_at) / 3600)::bigint \
         FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(listing_source_id.as_uuid())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Under the gate a new source waits in the queue uncrawled until the author agent decides terms
/// that admit it, and the next sync enables it; a source whose terms the agent cannot decide stays
/// uncrawled. Without the gate a new source is crawled at once and still waits in the queue.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_crawl_a_new_source_only_once_its_terms_admit_it_under_the_gate() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let open = ListingSourceId::new();
    let silent = ListingSourceId::new();
    let unclear = ListingSourceId::new();
    let scope = || {
        vec![
            registered(open, "https://open.example/"),
            registered(silent, "https://silent.example/"),
            registered(unclear, "https://unclear.example/"),
        ]
    };

    sync(&pool, TermsGate::Required, scope()).await;
    for source in [open, silent, unclear] {
        assert!(!crawl_enabled(&pool, source).await);
    }
    for (gate, blocker) in [
        (TermsGate::Required, SourceBlocker::TermsPending),
        (TermsGate::Off, SourceBlocker::StartsNextRefresh),
    ] {
        let overview = ListingSourceOverviewReader::new(pool.clone())
            .with_terms_gate(gate)
            .find_listing_source(open)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            overview.blockers,
            vec![blocker],
            "the console shows what holds it, and a source the terms hold does not start with \
             the next refresh"
        );
    }
    let mut waiting = queued(&pool).await;
    waiting.sort();
    let mut expected = vec![(open, false), (silent, false), (unclear, false)];
    expected.sort();
    assert_eq!(waiting, expected);

    let outcome = reviews
        .decide_terms(
            &open,
            ReviewActor::AgentAuthor,
            &allowed("https://open.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap();
    assert_eq!(outcome.label_effect, TermsLabelEffect::None);
    assert!(outcome.applied.checked_at.is_some());
    assert_eq!(outcome.applied.retry_at, None, "a recheck revisits it");
    let no_terms = reviews
        .decide_terms(
            &silent,
            ReviewActor::AgentAuthor,
            &without_pages(TermsVerdict::NoTerms, "no AGB, terms or imprint link on /"),
            None,
        )
        .await
        .unwrap();
    assert!(no_terms.applied.retry_at.is_some(), "the agents look again");
    reviews
        .decide_terms(
            &unclear,
            ReviewActor::AgentAuthor,
            &without_pages(TermsVerdict::Undecided, "/agb answered 503 twice"),
            None,
        )
        .await
        .unwrap();
    assert!(queued(&pool).await.is_empty());

    sync(&pool, TermsGate::Required, scope()).await;
    assert!(crawl_enabled(&pool, open).await);
    assert!(crawl_enabled(&pool, silent).await);
    assert!(!crawl_enabled(&pool, unclear).await, "fails closed");

    let ungated = ListingSourceId::new();
    sync(
        &pool,
        TermsGate::Off,
        vec![registered(ungated, "https://ungated.example/")],
    )
    .await;
    assert!(crawl_enabled(&pool, ungated).await);
    assert_eq!(queued(&pool).await, vec![(ungated, false)]);
}

/// A source that existed before the terms check keeps being crawled while it waits for its first
/// decision, and stops at once when its terms forbid the crawler: the decision labels it
/// `TERMS_DISALLOWED` for good with the clause and the page, and both histories record it. Only a
/// human clears the label, which clears the decision too, so the source waits uncrawled for a new
/// one.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_label_a_source_whose_terms_forbid_the_crawler_until_a_human_clears_it() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let refusing = ListingSourceId::new();
    let scope = || vec![registered(refusing, "https://refusing.example/")];
    sync(&pool, TermsGate::Off, scope()).await;
    make_backfill(&pool, refusing).await;

    sync(&pool, TermsGate::Required, scope()).await;
    assert!(crawl_enabled(&pool, refusing).await);
    assert_eq!(queued(&pool).await, vec![(refusing, true)]);

    let outcome = reviews
        .decide_terms(
            &refusing,
            ReviewActor::AgentAuthor,
            &disallowed("https://refusing.example/agb#p7"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap();
    assert_eq!(outcome.label_effect, TermsLabelEffect::Labelled);
    assert_eq!(outcome.label, Some(SourceLabel::TermsDisallowed));
    assert_eq!(
        outcome.applied.clause.as_deref(),
        Some("Der Einsatz von Crawlern ist untersagt.")
    );
    assert_eq!(
        outcome.applied.terms_urls,
        vec!["https://refusing.example/agb"]
    );
    assert!(!crawl_enabled(&pool, refusing).await, "stops at once");
    assert_eq!(
        label_of(&pool, refusing).await,
        (
            Some("TERMS_DISALLOWED".to_owned()),
            Some(
                "“Der Einsatz von Crawlern ist untersagt.” (https://refusing.example/agb)"
                    .to_owned()
            ),
            false
        ),
        "the label never expires"
    );
    sync(&pool, TermsGate::Required, scope()).await;
    assert!(!crawl_enabled(&pool, refusing).await);
    assert!(queued(&pool).await.is_empty());

    reviews
        .clear_source_label(&refusing, ReviewActor::Human)
        .await
        .unwrap();
    assert_eq!(label_of(&pool, refusing).await, (None, None, false));
    assert_eq!(
        queued(&pool).await,
        vec![(refusing, false)],
        "decided again, no longer as backfill"
    );
    sync(&pool, TermsGate::Required, scope()).await;
    assert!(!crawl_enabled(&pool, refusing).await);
    assert_eq!(
        history(&pool, refusing).await,
        vec![
            entry("DECIDED", Some("DISALLOWED"), "AGENT_AUTHOR"),
            entry("CLEARED", None, "HUMAN"),
        ]
    );
}

/// A review agent decides terms only as the author, only of a source not decided yet, never with a
/// verdict only a human records and never over a human's label. A human records the shop's
/// written consent, which admits crawling over the terms and clears their `TERMS_DISALLOWED`; a
/// `TERMS_DISALLOWED` a human sets and clears by hand leaves that consent as it is.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_leave_consent_and_labels_to_a_human_and_decide_a_source_once() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let partner = ListingSourceId::new();
    let labelled = ListingSourceId::new();
    sync(
        &pool,
        TermsGate::Required,
        vec![
            registered(partner, "https://partner.example/"),
            registered(labelled, "https://labelled.example/"),
        ],
    )
    .await;
    let consent = without_pages(
        TermsVerdict::PartnerConsent,
        "written consent of 2026-11-02",
    );

    let refusals = [
        reviews
            .decide_terms(
                &partner,
                ReviewActor::AgentReviewer,
                &allowed("https://partner.example/agb"),
                Some(FINGERPRINT),
            )
            .await
            .unwrap_err(),
        reviews
            .decide_terms(&partner, ReviewActor::AgentAuthor, &consent, None)
            .await
            .unwrap_err(),
    ];
    assert!(
        matches!(
            refusals,
            [
                ReviewRepositoryError::ReviewerMayNotChangeCandidates,
                ReviewRepositoryError::TermsVerdictHumanOnly("PARTNER_CONSENT"),
            ]
        ),
        "{refusals:?}"
    );

    reviews
        .decide_terms(
            &partner,
            ReviewActor::AgentAuthor,
            &disallowed("https://partner.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap();
    let again = reviews
        .decide_terms(
            &partner,
            ReviewActor::AgentAuthor,
            &allowed("https://partner.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(again, ReviewRepositoryError::TermsAlreadyDecided(_)),
        "{again}"
    );
    let outcome = reviews
        .decide_terms(&partner, ReviewActor::Human, &consent, None)
        .await
        .unwrap();
    assert_eq!(outcome.label_effect, TermsLabelEffect::ClearedLabel);
    assert_eq!(label_of(&pool, partner).await.0, None);
    sync(
        &pool,
        TermsGate::Required,
        vec![
            registered(partner, "https://partner.example/"),
            registered(labelled, "https://labelled.example/"),
        ],
    )
    .await;
    assert!(crawl_enabled(&pool, partner).await, "consent admits it");
    // A human's own TERMS_DISALLOWED, set and cleared by hand, leaves the consent behind it.
    reviews
        .label_source(
            &partner,
            ReviewActor::Human,
            &SourceLabelRequest::new(
                SourceLabel::TermsDisallowed,
                Some(note(
                    "\u{201c}Crawler sind auf dieser Seite verboten\u{201d} (https://partner.example/agb)",
                )),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    reviews
        .clear_source_label(&partner, ReviewActor::Human)
        .await
        .unwrap();
    let verdict: Option<String> = sqlx::query_scalar(
        "SELECT terms_verdict FROM listing_sources WHERE listing_source_id = $1",
    )
    .bind(partner.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(verdict.as_deref(), Some("PARTNER_CONSENT"));

    reviews
        .label_source(
            &labelled,
            ReviewActor::Human,
            &SourceLabelRequest::new(SourceLabel::Other, Some(note("ask the owner"))).unwrap(),
        )
        .await
        .unwrap();
    assert!(
        queued(&pool).await.is_empty(),
        "a human label waits for a human"
    );
    let over_label = reviews
        .decide_terms(
            &labelled,
            ReviewActor::AgentAuthor,
            &allowed("https://labelled.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(over_label, ReviewRepositoryError::HumanLabelStands(_)),
        "{over_label}"
    );
}

/// A review agent's `UNDECIDED` stands for a day, after which the agents try the source again with
/// the earlier note as evidence; after three daily tries the next one is their final round, and an
/// `UNDECIDED` after it parks the source on the park schedule, 30 days and then doubling. A human's
/// clear starts the count afresh.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_retry_an_agent_s_undecided_daily_then_in_a_final_round_then_on_the_park_schedule() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        TermsGate::Required,
        vec![registered(listing_source_id, "https://flaky.example/")],
    )
    .await;
    let unreadable = without_pages(TermsVerdict::Undecided, "/agb timed out twice");
    let queue = || async {
        TermsQueueReader::new(pool.clone())
            .read()
            .await
            .unwrap()
            .sources
    };
    assert!(
        !queue().await[0].final_round,
        "a new source is no final round"
    );

    for (try_number, waits_hours, final_round_next) in [
        (1, 24, false),
        (2, 24, false),
        (3, 24, true),
        (4, 30 * 24, true),
        (5, 60 * 24, true),
    ] {
        reviews
            .decide_terms(
                &listing_source_id,
                ReviewActor::AgentAuthor,
                &unreadable,
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("try {try_number}: {error}"));
        assert_eq!(
            retry_after_hours(&pool, listing_source_id).await,
            Some(waits_hours),
            "try {try_number}"
        );
        assert!(queue().await.is_empty(), "try {try_number}: waits");
        assert!(!crawl_enabled(&pool, listing_source_id).await);
        age_terms(
            &pool,
            listing_source_id,
            i32::try_from(waits_hours).unwrap() + 1,
        )
        .await;
        let due = queue().await;
        assert_eq!(due.len(), 1, "try {try_number}: tried again");
        assert_eq!(due[0].earlier_note.as_deref(), Some("/agb timed out twice"));
        assert_eq!(due[0].earlier_verdict, Some(TermsVerdict::Undecided));
        assert_eq!(due[0].final_round, final_round_next, "try {try_number}");
    }

    reviews
        .clear_terms(&listing_source_id, ReviewActor::Human)
        .await
        .unwrap();
    let fresh = queue().await;
    assert_eq!(fresh.len(), 1, "a human's clear starts the count afresh");
    assert_eq!(fresh[0].earlier_note, None);
    assert!(!fresh[0].final_round);

    for decision in [
        unreadable.clone(),
        unreadable.clone(),
        without_pages(TermsVerdict::NoTerms, "no AGB link on /"),
        unreadable.clone(),
    ] {
        reviews
            .decide_terms(
                &listing_source_id,
                ReviewActor::AgentAuthor,
                &decision,
                None,
            )
            .await
            .unwrap();
        age_terms(&pool, listing_source_id, 24 * 365).await;
    }
    let after_a_decision = queue().await;
    assert!(
        !after_a_decision[0].final_round,
        "a decision between the agents' UNDECIDEDs starts their count afresh"
    );
    assert_eq!(
        retry_after_hours(&pool, listing_source_id).await,
        Some(24),
        "the UNDECIDED after it waits a day, as the first of a run"
    );
}

/// The agents' terms decisions count against their hourly decision cap with their other decisions.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_count_the_agents_terms_decisions_against_their_hourly_cap() {
    let pool = get_postgres_client().await;
    let reviews =
        CrawlerReviewRepository::new(pool.clone()).with_agent_decisions(AgentDecisionPolicy::new(
            CrawlerAuthoringMode::Agent,
            AgentLimits {
                max_decisions_per_hour: std::num::NonZeroU32::new(2).unwrap(),
                ..AgentLimits::default()
            },
        ));
    let sources = [
        ListingSourceId::new(),
        ListingSourceId::new(),
        ListingSourceId::new(),
    ];
    sync(
        &pool,
        TermsGate::Required,
        sources
            .iter()
            .enumerate()
            .map(|(index, id)| registered(*id, &format!("https://shop{index}.example/")))
            .collect(),
    )
    .await;
    let silent = without_pages(TermsVerdict::NoTerms, "no terms linked from /");

    assert_eq!(reviews.agent_decisions_left().await.unwrap(), 2);
    for listing_source_id in &sources[..2] {
        reviews
            .decide_terms(listing_source_id, ReviewActor::AgentAuthor, &silent, None)
            .await
            .unwrap();
    }
    let refused = reviews
        .decide_terms(&sources[2], ReviewActor::AgentAuthor, &silent, None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            refused,
            ReviewRepositoryError::AgentDecisionLimitReached { limit: 2, .. }
        ),
        "{refused}"
    );
    assert_eq!(reviews.agent_decisions_left().await.unwrap(), 0);
    reviews
        .decide_terms(&sources[2], ReviewActor::Human, &silent, None)
        .await
        .expect("a human is not capped");
}

/// After the recheck interval an `ALLOWED` decision is due: unchanged terms stand for another
/// interval, terms the recheck could not read go back to the agents while the decision stands, and
/// changed terms clear the decision as the crawler's and stop crawling until it is decided again.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_recheck_allowed_terms_by_fingerprint_after_the_interval() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let same = ListingSourceId::new();
    let offline = ListingSourceId::new();
    let changed = ListingSourceId::new();
    let scope = || {
        vec![
            registered(same, "https://same.example/"),
            registered(offline, "https://offline.example/"),
            registered(changed, "https://changed.example/"),
        ]
    };
    sync(&pool, TermsGate::Required, scope()).await;
    for (source, host) in [
        (same, "same.example"),
        (offline, "offline.example"),
        (changed, "changed.example"),
    ] {
        reviews
            .decide_terms(
                &source,
                ReviewActor::AgentAuthor,
                &allowed(&format!("https://{host}/agb")),
                Some(FINGERPRINT),
            )
            .await
            .unwrap();
    }
    sync(&pool, TermsGate::Required, scope()).await;
    assert!(reviews.terms_due_for_recheck(10).await.unwrap().is_empty());

    for source in [same, offline, changed] {
        age_terms(&pool, source, 30 * 24 + 1).await;
    }
    let due = reviews.terms_due_for_recheck(10).await.unwrap();
    assert_eq!(due.len(), 3);
    assert!(due.iter().all(|due| due.fingerprint == FINGERPRINT));
    let due_of = |source: ListingSourceId| {
        due.iter()
            .find(|due| due.listing_source_id == source)
            .unwrap()
            .clone()
    };
    assert_eq!(
        due_of(same).terms_urls,
        vec![page("https://same.example/agb")]
    );

    assert!(
        reviews
            .record_terms_recheck(&due_of(same), TermsRecheckOutcome::Unchanged)
            .await
            .unwrap()
    );
    assert!(
        reviews
            .record_terms_recheck(&due_of(offline), TermsRecheckOutcome::Unreadable)
            .await
            .unwrap()
    );
    let mut stale = due_of(changed);
    stale.fingerprint = CHANGED.to_owned();
    assert!(
        !reviews
            .record_terms_recheck(&stale, TermsRecheckOutcome::Changed)
            .await
            .unwrap(),
        "a decision that changed since it was read is left alone"
    );
    assert!(
        reviews
            .record_terms_recheck(&due_of(changed), TermsRecheckOutcome::Changed)
            .await
            .unwrap()
    );

    assert!(reviews.terms_due_for_recheck(10).await.unwrap().is_empty());
    let mut waiting = queued(&pool).await;
    waiting.sort();
    let mut expected = vec![(offline, false), (changed, false)];
    expected.sort();
    assert_eq!(waiting, expected);
    assert!(crawl_enabled(&pool, same).await);
    assert!(crawl_enabled(&pool, offline).await, "the decision stands");
    assert!(!crawl_enabled(&pool, changed).await, "stops at once");
    sync(&pool, TermsGate::Required, scope()).await;
    assert!(!crawl_enabled(&pool, changed).await);
    assert_eq!(
        history(&pool, changed).await,
        vec![
            entry("DECIDED", Some("ALLOWED"), "AGENT_AUTHOR"),
            entry("TERMS_CHANGED", None, "SYSTEM"),
        ]
    );
    assert_eq!(
        history(&pool, same).await,
        vec![entry("DECIDED", Some("ALLOWED"), "AGENT_AUTHOR")],
        "an unchanged recheck appends nothing"
    );
}

/// A robots.txt that refuses the crawler labels the source `ROBOTS_DISALLOWED` before its terms
/// are read, which takes it out of the terms queue; a human's label stands.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_label_a_source_robots_refuses_before_its_terms_unless_a_human_labelled_it() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let refusing = ListingSourceId::new();
    let human = ListingSourceId::new();
    let decided = ListingSourceId::new();
    let outside = ListingSourceId::new();
    sync(
        &pool,
        TermsGate::Required,
        vec![
            registered(refusing, "https://robots.example/"),
            registered(human, "https://human.example/"),
            registered(decided, "https://decided.example/"),
            RegisteredListingSource {
                crawl_enabled: false,
                ..registered(outside, "https://outside.example/")
            },
        ],
    )
    .await;
    reviews
        .decide_terms(
            &decided,
            ReviewActor::AgentAuthor,
            &allowed("https://decided.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap();
    reviews
        .label_source(
            &human,
            ReviewActor::Human,
            &SourceLabelRequest::new(SourceLabel::ShopClosed, Some(note("domain for sale")))
                .unwrap(),
        )
        .await
        .unwrap();
    let robots_note = note("robots.txt: Disallow: / for *");

    let labelled = reviews
        .label_robots_disallowed(&refusing, ReviewActor::AgentAuthor, robots_note.clone())
        .await
        .unwrap()
        .expect("labelled");
    assert_eq!(labelled.label, SourceLabel::RobotsDisallowed);
    assert_eq!(labelled.retry_at, None);
    assert!(
        reviews
            .label_robots_disallowed(&human, ReviewActor::AgentAuthor, robots_note)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        label_of(&pool, human).await.0.as_deref(),
        Some("SHOP_CLOSED")
    );
    for (source, refused) in [(decided, "a standing decision"), (outside, "out of scope")] {
        let error = reviews
            .label_robots_disallowed(&source, ReviewActor::AgentAuthor, note("Disallow: /"))
            .await
            .expect_err(refused);
        assert!(
            matches!(
                error,
                ReviewRepositoryError::TermsAlreadyDecided(_)
                    | ReviewRepositoryError::SourceNotInCrawlScope(_)
            ),
            "{refused}: {error}"
        );
        assert_eq!(label_of(&pool, source).await.0, None, "{refused}");
    }
    assert!(queued(&pool).await.is_empty());
    assert!(history(&pool, refusing).await.is_empty(), "no terms read");
}

/// A crawl root that moves to another site clears the source's terms decision, so its new site's
/// terms are decided before it is crawled; the history records the clear as the crawler's. A root
/// that changes its path or `www.` spelling on the same host, or that is missing for a refresh,
/// keeps the decision. An undecided backfill source loses its pass on the move, a partner's
/// consent survives it, and a `DISALLOWED` decision stands with its label for a human.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_decide_the_terms_again_when_the_crawl_root_moves_to_another_site() {
    let pool = get_postgres_client().await;
    let reviews = agent_mode(&pool);
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        TermsGate::Required,
        vec![registered(listing_source_id, "https://old.example/")],
    )
    .await;
    reviews
        .decide_terms(
            &listing_source_id,
            ReviewActor::AgentAuthor,
            &allowed("https://old.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap();
    sync(
        &pool,
        TermsGate::Required,
        vec![registered(listing_source_id, "https://old.example/")],
    )
    .await;
    assert!(crawl_enabled(&pool, listing_source_id).await);
    for root in [
        Some("https://www.old.example/de/"),
        None,
        Some("https://old.example/"),
    ] {
        sync(
            &pool,
            TermsGate::Required,
            vec![RegisteredListingSource {
                presentation_url: root.map(str::to_owned),
                ..registered(listing_source_id, "https://old.example/")
            }],
        )
        .await;
    }
    assert!(crawl_enabled(&pool, listing_source_id).await);
    assert_eq!(history(&pool, listing_source_id).await.len(), 1, "kept");

    sync(
        &pool,
        TermsGate::Required,
        vec![registered(listing_source_id, "https://new.example/")],
    )
    .await;
    assert!(!crawl_enabled(&pool, listing_source_id).await);
    assert_eq!(queued(&pool).await, vec![(listing_source_id, false)]);
    assert_eq!(
        history(&pool, listing_source_id).await,
        vec![
            entry("DECIDED", Some("ALLOWED"), "AGENT_AUTHOR"),
            entry("CLEARED", None, "SYSTEM"),
        ]
    );

    let backfill = ListingSourceId::new();
    let rootless = ListingSourceId::new();
    let partner = ListingSourceId::new();
    let refusing = ListingSourceId::new();
    let unhosted = ListingSourceId::new();
    // The scope of each refresh: `rootless` and `unhosted` with the roots given, the other three
    // on their first sites or, once `moved`, on new ones.
    let scope = |rootless_root: Option<&str>, unhosted_root: Option<&str>, moved: bool| {
        let site = |name: &str| {
            if moved {
                format!("https://{name}-new.example/")
            } else {
                format!("https://{name}.example/")
            }
        };
        vec![
            registered(backfill, &site("backfill")),
            RegisteredListingSource {
                presentation_url: rootless_root.map(str::to_owned),
                ..registered(rootless, "https://rootless.example/")
            },
            registered(partner, &site("partner")),
            registered(refusing, &site("refusing")),
            RegisteredListingSource {
                presentation_url: unhosted_root.map(str::to_owned),
                ..registered(unhosted, "https://unhosted.example/")
            },
        ]
    };
    let rootless_first = Some("https://rootless.example/");
    sync(&pool, TermsGate::Off, scope(rootless_first, None, false)).await;
    make_backfill(&pool, backfill).await;
    make_backfill(&pool, rootless).await;
    reviews
        .decide_terms(
            &partner,
            ReviewActor::Human,
            &without_pages(TermsVerdict::PartnerConsent, "signed on 2026-12-01"),
            None,
        )
        .await
        .unwrap();
    reviews
        .decide_terms(
            &refusing,
            ReviewActor::AgentAuthor,
            &disallowed("https://refusing.example/agb"),
            Some(FINGERPRINT),
        )
        .await
        .unwrap();
    reviews
        .decide_terms(
            &unhosted,
            ReviewActor::Human,
            &without_pages(TermsVerdict::NoTerms, "the shop publishes no terms"),
            None,
        )
        .await
        .unwrap();
    sync(
        &pool,
        TermsGate::Required,
        scope(rootless_first, None, false),
    )
    .await;
    for source in [backfill, rootless] {
        assert!(crawl_enabled(&pool, source).await, "crawled while it waits");
    }
    assert!(crawl_enabled(&pool, partner).await);
    // A refresh that leaves `rootless` without a root, and gives `unhosted` its first host, which
    // its decision takes.
    sync(
        &pool,
        TermsGate::Required,
        scope(None, Some("https://unhosted.example/"), false),
    )
    .await;
    assert!(crawl_enabled(&pool, unhosted).await);

    sync(
        &pool,
        TermsGate::Required,
        scope(
            Some("https://rootless-new.example/"),
            Some("https://unhosted-new.example/"),
            true,
        ),
    )
    .await;
    for source in [backfill, rootless] {
        assert!(
            !crawl_enabled(&pool, source).await,
            "another site is not crawled before its terms are decided"
        );
    }
    assert!(
        crawl_enabled(&pool, partner).await,
        "the consent is the business's"
    );
    assert_eq!(history(&pool, partner).await.len(), 1, "consent kept");
    assert_eq!(history(&pool, refusing).await.len(), 1, "DISALLOWED kept");
    assert_eq!(
        label_of(&pool, refusing).await.0.as_deref(),
        Some("TERMS_DISALLOWED")
    );
    assert_eq!(
        history(&pool, unhosted).await,
        vec![
            entry("DECIDED", Some("NO_TERMS"), "HUMAN"),
            entry("CLEARED", None, "SYSTEM"),
        ],
        "a decision made without a host is cleared once its host changes"
    );
    let mut waiting = queued(&pool).await;
    waiting.sort();
    let mut expected = vec![(backfill, false), (rootless, false), (unhosted, false)];
    expected.sort();
    assert_eq!(waiting, expected, "the moved sources wait as new ones");
}

/// No entry of the terms history can be changed or deleted; the store refuses a decision whose
/// columns contradict its verdict, and every verdict the crawler knows fits it.
#[aura_integration_test(services = [POSTGRES], isolated = true)]
async fn should_keep_the_terms_history_append_only_and_the_decision_well_formed() {
    let pool = get_postgres_client().await;
    let listing_source_id = ListingSourceId::new();
    sync(
        &pool,
        TermsGate::Off,
        vec![registered(listing_source_id, "https://shop.example/")],
    )
    .await;
    CrawlerReviewRepository::new(pool.clone())
        .decide_terms(
            &listing_source_id,
            ReviewActor::Human,
            &without_pages(TermsVerdict::NoTerms, "no terms on the site"),
            None,
        )
        .await
        .unwrap();

    for statement in [
        "UPDATE listing_source_terms_events SET note = 'changed' WHERE listing_source_id = $1",
        "DELETE FROM listing_source_terms_events WHERE listing_source_id = $1",
        "UPDATE listing_sources SET terms_verdict = 'DISALLOWED' WHERE listing_source_id = $1",
        "UPDATE listing_sources SET terms_verdict = 'ALLOWED' WHERE listing_source_id = $1",
    ] {
        assert!(
            sqlx::query(statement)
                .bind(listing_source_id.as_uuid())
                .execute(&pool)
                .await
                .is_err(),
            "{statement}"
        );
    }
    for verdict in TermsVerdict::ALL {
        let stored = sqlx::query(
            "INSERT INTO listing_source_terms_events \
                 (listing_source_id, event_kind, terms_verdict, note, actor) \
             VALUES ($1, 'DECIDED', $2, 'parity', 'HUMAN')",
        )
        .bind(listing_source_id.as_uuid())
        .bind(verdict.as_str())
        .execute(&pool)
        .await;
        assert!(stored.is_ok(), "{verdict:?}");
    }
}
