use super::{AppliedQualification, AppliedSourceLabel, ReviewActor, SourceBlocker, SourcePhase};
use crate::CrawlerReviewId;
use listing_source_core::ListingSourceId;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ListingSourceOverview {
    pub listing_source_id: ListingSourceId,
    pub listing_source_name: Option<String>,
    pub crawl_enabled: bool,
    /// The label a human gave the source because the crawler should not crawl it; `None` while
    /// it has none. A labelled source has crawling disabled and the scope sync keeps it so.
    pub source_label: Option<AppliedSourceLabel>,
    /// Whether the latest scope refresh admits the source to crawling with a crawl root, which a
    /// label or a missing qualification may still keep from being crawled.
    pub in_crawl_scope: bool,
    /// Whether the source is a real art and antiques e-shop, as decided; `None` while it waits for
    /// its qualification (`docs/crawler/README.md#listingsource-qualification`).
    pub qualification: Option<AppliedQualification>,
    /// Where the source's crawl starts, derived from its presentation URL; `None` while the scope
    /// gives it no crawl root (`docs/crawler/README.md#listingsource-scope`).
    pub crawl_root_url: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_successful_crawl: Option<time::OffsetDateTime>,
    /// When a full crawl last covered the source completely: it ran out of links to follow,
    /// neither cut short by its time budget nor bounded by its page budget, which
    /// `last_successful_crawl` also records. `None` before the first.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_complete_crawl: Option<time::OffsetDateTime>,
    /// When a product page of the ListingSource was last scraped, the latest `last_scraped` of its
    /// product URLs: a page the scraper evaluated, also one that left a required value empty,
    /// which a failed fetch, a wait on a pending review or a removal the mass-removal guard held
    /// does not move. `None` before its first scraped page.
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_successful_scrape: Option<time::OffsetDateTime>,
    /// When the crawler last worked the ListingSource: the later of `last_successful_scrape` and
    /// the end of its last spider run of any outcome. `None` before either.
    #[serde(with = "time::serde::rfc3339::option")]
    pub idle_since: Option<time::OffsetDateTime>,
    pub pending_reviews: i64,
    pub product_urls: i64,
    /// Product URLs waiting on a product-schema review that is still pending, and so not
    /// scraped until it is decided: those whose scrape recorded the wait, and every product URL
    /// of a ListingSource whose first product-schema review is pending.
    pub blocked_urls: i64,
    /// Since when the ListingSource has been blocked: the creation of the oldest pending review
    /// a blocked URL waits on. `None` while `blocked_urls` is 0.
    #[serde(with = "time::serde::rfc3339::option")]
    pub blocked_since: Option<time::OffsetDateTime>,
    /// The pending product-schema review the blocked URLs wait on: the oldest one, the review
    /// whose creation is `blocked_since`. `None` while `blocked_urls` is 0.
    pub blocking_review_id: Option<CrawlerReviewId>,
    /// Product URLs whose removal the mass-removal guard held back, which keep their listing.
    pub held_removal_urls: i64,
    /// The earliest time a currently held URL was last held: the guard records a held URL as
    /// scraped without a capture, so this is the earliest `last_scraped` among them. A scrape that
    /// holds a URL again moves it, so a hold that repeats is dated by its latest pass, not by its
    /// start. `None` while `held_removal_urls` is 0.
    #[serde(with = "time::serde::rfc3339::option")]
    pub held_since: Option<time::OffsetDateTime>,
    /// Product URLs in an identity conflict (`SourceListingIdConflict`): they redirect to a page
    /// that derives another identity than the one their listings were captured under, show the
    /// identity another product URL carries without evidence of one product, or show another
    /// product than at their last capture under unchanged schemas, so the page is not captured.
    pub identity_conflict_urls: i64,
    /// The earliest start of a current URL's run of identity conflicts; `None` while
    /// `identity_conflict_urls` is 0.
    #[serde(with = "time::serde::rfc3339::option")]
    pub identity_conflict_since: Option<time::OffsetDateTime>,
    /// Product URLs whose page showed another identity than at its previous capture under
    /// unchanged schemas in the last 7 days: the shop likely put another product at the URL,
    /// which is still captured under the URL's captured identity, so an operator checks the page.
    pub page_identity_changed_urls: i64,
    /// The end of the operator's live confirmation of the source's mass removal, until which the
    /// mass-removal guard captures its removals; `None` without a live confirmation.
    #[serde(with = "time::serde::rfc3339::option")]
    pub mass_removal_confirmed_until: Option<time::OffsetDateTime>,
    /// Who confirmed it; `None` with `mass_removal_confirmed_until`.
    pub mass_removal_confirmed_by: Option<ReviewActor>,
    /// The host the source's product pages redirect to, the same pages there, when that made a
    /// candidate domain move from its crawl host: an operator who finds the same shop there points
    /// the presentation URL at it (`docs/crawler/README.md#domain-moves`). `None` without one.
    pub domain_move_to_host: Option<String>,
    /// When the candidate domain move was detected; `None` with `domain_move_to_host`.
    #[serde(with = "time::serde::rfc3339::option")]
    pub domain_move_detected_at: Option<time::OffsetDateTime>,
    /// The last error kind of the product URLs that carry one, with the number of URLs per kind,
    /// the most frequent first.
    /// Only on the ListingSource's own page; the list leaves it out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub url_error_kinds: Vec<UrlErrorKindCount>,
    /// The phase the source stopped in, the phase of its `blocker`; `None` while it is live
    /// (`docs/crawler/README.md#source-phases`).
    pub phase: Option<SourcePhase>,
    /// What keeps the source from being live, the first of `blockers`'s blocking ones; `None`
    /// while it is live.
    pub blocker: Option<SourceBlocker>,
    /// Every blocker that holds for the source in priority order, the primary one included: a
    /// cause that does not block it on its own, such as a scrape failure streak while other pages
    /// still scrape, shows here as a secondary one.
    pub blockers: Vec<SourceBlocker>,
    /// The blocker of the failure kind the source's crawl waits for an operator on, one of
    /// `blockers`; `None` while its crawl is not parked.
    pub parked_blocker: Option<SourceBlocker>,
    /// Since when the spider has been crawling the source in this process; `None` while it is not.
    #[serde(with = "time::serde::rfc3339::option")]
    pub crawling_since: Option<time::OffsetDateTime>,
    /// Since when the scraper has been scraping the source in this process; `None` while it is not.
    #[serde(with = "time::serde::rfc3339::option")]
    pub scraping_since: Option<time::OffsetDateTime>,
    /// How the spider and the scraper last left the source, so an operator sees whether it waits
    /// for a review or for an operator, or keeps failing to scrape, without reading the logs.
    #[serde(flatten)]
    pub crawl_state: CrawlStateOverview,
}

/// A product URL whose removal the mass-removal guard held back, with what its listing was last
/// captured as, so an operator sees which listings a confirmation would remove.
#[derive(Debug, Serialize)]
pub struct HeldRemovalUrl {
    pub url: String,
    /// When the guard last held it: it records a held URL as scraped without a capture.
    #[serde(with = "time::serde::rfc3339::option")]
    pub held_since: Option<time::OffsetDateTime>,
    /// The title of the URL's last product capture; `None` without one.
    pub title: Option<String>,
    pub source_listing_id: Option<String>,
    /// The HTTP status the held scrape answered, such as the 404 of a page that is gone.
    pub status_code: Option<i32>,
    /// The guard's message, cut to 200 characters.
    pub message: Option<String>,
}

/// How many product URLs of a ListingSource last ended with one error kind.
#[derive(Debug, Serialize)]
pub struct UrlErrorKindCount {
    pub kind: String,
    pub count: i64,
}

/// How the spider and the scraper last left one ListingSource.
#[derive(Debug, Default, Serialize)]
pub struct CrawlStateOverview {
    pub last_crawl_outcome: Option<String>,
    pub last_crawl_error_kind: Option<String>,
    pub crawl_failure_count: i32,
    /// Consecutive truncated full crawls that ran out of time with URLs left; 0 once a full crawl
    /// completes.
    pub crawl_truncation_count: i32,
    /// Of those, the consecutive latest that met fewer than one product page per 100 pages
    /// fetched from their frontier, which stops the crawl for an operator once it reaches its escalation count
    /// (`docs/crawler/scheduling-and-retries.md#unproductive-truncation`).
    pub crawl_unproductive_truncation_count: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_crawl_at: Option<time::OffsetDateTime>,
    /// The source's consecutive scrape failures of one kind, as its scraper circuit records them;
    /// 0 once a fetch of it succeeds again.
    pub scrape_failure_streak: i32,
    /// The status code the scrape circuit last recorded with its failure kind, such as the 403 an
    /// HTTP-status burst answered; `None` for a failure without a status.
    pub last_scrape_status_code: Option<i32>,
    /// The kind of those failures, such as `TIMEOUT` or `HTTP_503`; `None` without a streak.
    pub last_scrape_error_kind: Option<String>,
    /// When the current same-kind scrape failure streak began; `None` while
    /// `scrape_failure_streak` is 0.
    #[serde(with = "time::serde::rfc3339::option")]
    pub scrape_failing_since: Option<time::OffsetDateTime>,
    /// The end of the scraper circuit's cooldown, after which one probe URL is fetched: the
    /// stored `next_scrape_at`. `None` while the circuit is closed or the streak is recorded
    /// evidence without a cooldown.
    #[serde(with = "time::serde::rfc3339::option")]
    pub scrape_paused_until: Option<time::OffsetDateTime>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn overview(last_successful: Option<time::OffsetDateTime>) -> ListingSourceOverview {
        ListingSourceOverview {
            listing_source_id: ListingSourceId::try_from(uuid::Uuid::now_v7())
                .expect("v7 uuid is a valid listing source id"),
            listing_source_name: None,
            crawl_enabled: true,
            source_label: None,
            in_crawl_scope: true,
            qualification: None,
            crawl_root_url: Some("https://example.com/".to_owned()),
            last_successful_crawl: last_successful,
            last_complete_crawl: last_successful,
            last_successful_scrape: last_successful,
            idle_since: last_successful,
            pending_reviews: 0,
            product_urls: 0,
            blocked_urls: 0,
            blocked_since: None,
            blocking_review_id: None,
            held_removal_urls: 0,
            held_since: None,
            identity_conflict_urls: 0,
            identity_conflict_since: None,
            page_identity_changed_urls: 0,
            mass_removal_confirmed_until: None,
            mass_removal_confirmed_by: None,
            domain_move_to_host: None,
            domain_move_detected_at: None,
            url_error_kinds: Vec::new(),
            phase: Some(SourcePhase::Live),
            blocker: Some(SourceBlocker::ServerErrors),
            blockers: vec![SourceBlocker::ServerErrors, SourceBlocker::NothingScraped],
            parked_blocker: None,
            crawling_since: None,
            scraping_since: None,
            crawl_state: CrawlStateOverview {
                last_crawl_outcome: Some("NEEDS_OPERATOR".to_owned()),
                last_crawl_error_kind: Some("NoUrlPattern".to_owned()),
                crawl_failure_count: 5,
                crawl_truncation_count: 30,
                crawl_unproductive_truncation_count: 28,
                next_crawl_at: None,
                scrape_failure_streak: 3,
                last_scrape_status_code: Some(503),
                last_scrape_error_kind: Some("HTTP_503".to_owned()),
                scrape_failing_since: None,
                scrape_paused_until: None,
            },
        }
    }

    #[test]
    fn last_successful_crawl_and_scrape_serialize_as_rfc3339_strings() {
        let json =
            serde_json::to_value(overview(Some(datetime!(2026-10-15 13:29:45 UTC)))).unwrap();

        assert_eq!(json["last_successful_crawl"], "2026-10-15T13:29:45Z");
        assert_eq!(json["last_successful_scrape"], "2026-10-15T13:29:45Z");
    }

    #[test]
    fn missing_last_successful_crawl_and_scrape_serialize_as_null() {
        let json = serde_json::to_value(overview(None)).unwrap();

        assert!(json["last_successful_crawl"].is_null());
        assert!(json["last_successful_scrape"].is_null());
    }

    #[test]
    fn blocked_held_and_error_kind_fields_serialize() {
        let mut source = overview(None);
        source.blocked_urls = 4;
        source.blocked_since = Some(datetime!(2026-10-15 13:29:45 UTC));
        source.held_removal_urls = 2;
        source.url_error_kinds = vec![UrlErrorKindCount {
            kind: "MassRemovalHeld".to_owned(),
            count: 2,
        }];

        let json = serde_json::to_value(source).unwrap();

        assert_eq!(json["blocked_since"], "2026-10-15T13:29:45Z");
        assert_eq!(json["held_removal_urls"], 2);
        assert_eq!(json["url_error_kinds"][0]["kind"], "MassRemovalHeld");
        assert_eq!(json["url_error_kinds"][0]["count"], 2);
    }

    #[test]
    fn should_serialize_the_phase_and_the_blockers_by_their_names() {
        let json = serde_json::to_value(overview(None)).unwrap();

        assert_eq!(json["phase"], "live");
        assert_eq!(json["blocker"], "server_errors");
        assert_eq!(
            json["blockers"],
            serde_json::json!(["server_errors", "nothing_scraped"])
        );
    }

    #[test]
    fn crawl_state_serializes_root_outcome_and_failure_kind_on_the_source() {
        let json = serde_json::to_value(overview(None)).unwrap();

        assert_eq!(json["crawl_root_url"], "https://example.com/");
        assert_eq!(json["last_crawl_outcome"], "NEEDS_OPERATOR");
        assert_eq!(json["last_crawl_error_kind"], "NoUrlPattern");
        assert_eq!(json["crawl_failure_count"], 5);
        assert_eq!(json["crawl_truncation_count"], 30);
        assert_eq!(json["crawl_unproductive_truncation_count"], 28);
        assert!(json["next_crawl_at"].is_null());
    }

    #[test]
    fn scrape_state_serializes_failure_streak_and_kind_on_the_source() {
        let json = serde_json::to_value(overview(None)).unwrap();

        assert_eq!(json["scrape_failure_streak"], 3);
        assert_eq!(json["last_scrape_error_kind"], "HTTP_503");
        assert_eq!(json["last_scrape_status_code"], 503);
    }

    #[test]
    fn blocking_review_held_since_and_scrape_times_serialize() {
        let mut source = overview(None);
        let review_id = CrawlerReviewId::new();
        source.blocking_review_id = Some(review_id);
        source.held_since = Some(datetime!(2026-10-31 08:00:00 UTC));
        source.crawl_state.scrape_failing_since = Some(datetime!(2026-11-01 10:00:00 UTC));
        source.crawl_state.scrape_paused_until = Some(datetime!(2026-11-01 12:00:00 UTC));

        let json = serde_json::to_value(source).unwrap();

        assert_eq!(json["blocking_review_id"], review_id.to_string());
        assert_eq!(json["held_since"], "2026-10-31T08:00:00Z");
        assert_eq!(json["scrape_failing_since"], "2026-11-01T10:00:00Z");
        assert_eq!(json["scrape_paused_until"], "2026-11-01T12:00:00Z");
    }

    #[test]
    fn absent_blocking_review_held_since_and_scrape_times_serialize_as_null() {
        let json = serde_json::to_value(overview(None)).unwrap();

        assert!(json["blocking_review_id"].is_null());
        assert!(json["held_since"].is_null());
        assert!(json["scrape_failing_since"].is_null());
        assert!(json["scrape_paused_until"].is_null());
    }
}
