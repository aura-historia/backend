//! The four phases a ListingSource passes on its way to live listings, and what blocks it in each.
//! The contract is in `docs/crawler/README.md#source-phases`.
//!
//! A blocker belongs to the phase whose question it answers, however it was recorded: a label, a
//! crawl failure kind and a scrape circuit kind of the same cause are one blocker. This file is the
//! one table of that mapping and of the blockers' priority.

use super::{QueryValue, SourceLabel};
use crate::network::policy::DomainFailureKind;
use crate::spider::candidate_service::{
    NO_PRODUCT_URL_ERROR_KINDS, UNPRODUCTIVE_TRUNCATION_ERROR_KIND,
};
use crate::spider::discovery::website_spider::CrawlFailureKind;
use serde::Serialize;

/// One question a ListingSource must answer yes to before its listings come in, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePhase {
    /// Do we want this shop?
    AntiqueShop,
    /// Do we get its pages?
    Reachable,
    /// Do we find and read its product pages?
    Extractable,
    /// Are fresh listings coming in?
    Live,
}

impl SourcePhase {
    pub const ALL: [Self; 4] = [
        Self::AntiqueShop,
        Self::Reachable,
        Self::Extractable,
        Self::Live,
    ];

    /// The serialized name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AntiqueShop => "antique_shop",
            Self::Reachable => "reachable",
            Self::Extractable => "extractable",
            Self::Live => "live",
        }
    }
}

/// Which sources the source list keeps by their phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourcePhaseFilter {
    /// The sources whose primary blocker is in this phase.
    BlockedIn(SourcePhase),
    /// The sources without a blocker: live, their listings come in.
    Passed,
}

impl QueryValue for SourcePhaseFilter {
    const VALUES: &'static [(&'static str, Self)] = &[
        ("antique_shop", Self::BlockedIn(SourcePhase::AntiqueShop)),
        ("reachable", Self::BlockedIn(SourcePhase::Reachable)),
        ("extractable", Self::BlockedIn(SourcePhase::Extractable)),
        ("live", Self::BlockedIn(SourcePhase::Live)),
        ("passed", Self::Passed),
    ];
}

/// What keeps a ListingSource in a phase. A source is counted at the first phase it fails, under
/// the first of its blockers in [`SourceBlocker::ALL`]; every other blocker that holds for it stays
/// visible as a secondary one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceBlocker {
    // Antique shop.
    /// Disqualified as not an art and antiques e-shop the crawler may reach.
    Disqualified,
    /// Labelled `NOT_AN_ESHOP`; behind `Disqualified`, so it is primary only on a source that is
    /// not disqualified, a contradiction to decide.
    NotAnEshop,
    /// Labelled `NOT_AN_ANTIQUE_SHOP`; as `NotAnEshop`.
    NotAnAntiqueShop,
    ShopClosed,
    /// Its qualification is `NEEDS_HUMAN`: the agents or a human could not decide it.
    QualificationUndecided,
    /// In the crawl scope without a qualification, and not crawled before one.
    AwaitingQualification,
    /// Without a qualification and outside the crawl scope, so none is due.
    OutOfScope,
    // Reachable.
    BotProtection,
    /// The shop refuses the crawler: an access denial, a burst of rejecting statuses or connections
    /// closed without an answer.
    RefusesCrawler,
    LoginRequired,
    RobotsDisallowed,
    /// The shop does not connect, or its host does not resolve.
    NotConnecting,
    TlsError,
    /// The start page or the product pages redirect off the shop's host.
    RedirectsAway,
    /// The shop's server fails its crawls.
    CrawlServerError,
    /// A crawl gets no or too few pages.
    NoPages,
    /// The scope admits it without a crawl root, or its crawl root cannot be crawled.
    NoCrawlRoot,
    /// Qualified, unlabelled and not admitted by the scope.
    CrawlingOff,
    /// Qualified, unlabelled and admitted by the scope: the next scope refresh switches its
    /// crawling on.
    StartsNextRefresh,
    // Extractable.
    UrlPatternNotApplicable,
    JavascriptRendered,
    ProductSchemaNotApplicable,
    /// The retired label `APPROACH_NOT_APPLICABLE`.
    ApproachNotApplicable,
    AgentsUnresolved,
    /// Labelled `OTHER`, until its recurring reasons have labels of their own.
    Other,
    /// Its crawls deliver pages but find no product URL.
    NoProductUrls,
    /// No live URL pattern found product pages yet, and a URL-pattern review is pending.
    UrlPatternInReview,
    /// No live URL pattern found product pages: undecided, `NO_PATTERN`, or a pattern that matched
    /// none.
    NoUrlPattern,
    NoProductSchema,
    // Live.
    DomainMove,
    /// The shop answers its scrapes too slowly.
    ScrapesTimeOut,
    /// The shop's server answers its scrapes with errors (5xx).
    ServerErrors,
    RateLimited,
    IdentityConflicts,
    BlockedByReview,
    HeldRemovals,
    /// Single product pages fail to scrape.
    PagesFailing,
    /// No product page was scraped within
    /// [`STALE_AFTER_DAYS`](super::STALE_AFTER_DAYS).
    NothingScraped,
}

impl SourceBlocker {
    /// Every blocker by priority: by phase, and within a phase from "nothing works" to "partly
    /// works".
    pub const ALL: [Self; 38] = [
        Self::Disqualified,
        Self::NotAnEshop,
        Self::NotAnAntiqueShop,
        Self::ShopClosed,
        Self::QualificationUndecided,
        Self::AwaitingQualification,
        Self::OutOfScope,
        Self::BotProtection,
        Self::RefusesCrawler,
        Self::LoginRequired,
        Self::RobotsDisallowed,
        Self::NotConnecting,
        Self::TlsError,
        Self::RedirectsAway,
        Self::CrawlServerError,
        Self::NoPages,
        Self::NoCrawlRoot,
        Self::CrawlingOff,
        Self::StartsNextRefresh,
        Self::UrlPatternNotApplicable,
        Self::JavascriptRendered,
        Self::ProductSchemaNotApplicable,
        Self::ApproachNotApplicable,
        Self::AgentsUnresolved,
        Self::Other,
        Self::NoProductUrls,
        Self::UrlPatternInReview,
        Self::NoUrlPattern,
        Self::NoProductSchema,
        Self::DomainMove,
        Self::ScrapesTimeOut,
        Self::ServerErrors,
        Self::RateLimited,
        Self::IdentityConflicts,
        Self::BlockedByReview,
        Self::HeldRemovals,
        Self::PagesFailing,
        Self::NothingScraped,
    ];

    pub const fn phase(self) -> SourcePhase {
        match self {
            Self::Disqualified
            | Self::NotAnEshop
            | Self::NotAnAntiqueShop
            | Self::ShopClosed
            | Self::QualificationUndecided
            | Self::AwaitingQualification
            | Self::OutOfScope => SourcePhase::AntiqueShop,
            Self::BotProtection
            | Self::RefusesCrawler
            | Self::LoginRequired
            | Self::RobotsDisallowed
            | Self::NotConnecting
            | Self::TlsError
            | Self::RedirectsAway
            | Self::CrawlServerError
            | Self::NoPages
            | Self::NoCrawlRoot
            | Self::CrawlingOff
            | Self::StartsNextRefresh => SourcePhase::Reachable,
            Self::UrlPatternNotApplicable
            | Self::JavascriptRendered
            | Self::ProductSchemaNotApplicable
            | Self::ApproachNotApplicable
            | Self::AgentsUnresolved
            | Self::Other
            | Self::NoProductUrls
            | Self::UrlPatternInReview
            | Self::NoUrlPattern
            | Self::NoProductSchema => SourcePhase::Extractable,
            Self::DomainMove
            | Self::ScrapesTimeOut
            | Self::ServerErrors
            | Self::RateLimited
            | Self::IdentityConflicts
            | Self::BlockedByReview
            | Self::HeldRemovals
            | Self::PagesFailing
            | Self::NothingScraped => SourcePhase::Live,
        }
    }

    /// The serialized name, which the source list's filters accept.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disqualified => "disqualified",
            Self::NotAnEshop => "not_an_eshop",
            Self::NotAnAntiqueShop => "not_an_antique_shop",
            Self::ShopClosed => "shop_closed",
            Self::QualificationUndecided => "qualification_undecided",
            Self::AwaitingQualification => "awaiting_qualification",
            Self::OutOfScope => "out_of_scope",
            Self::BotProtection => "bot_protection",
            Self::RefusesCrawler => "refuses_crawler",
            Self::LoginRequired => "login_required",
            Self::RobotsDisallowed => "robots_disallowed",
            Self::NotConnecting => "not_connecting",
            Self::TlsError => "tls_error",
            Self::RedirectsAway => "redirects_away",
            Self::CrawlServerError => "crawl_server_error",
            Self::NoPages => "no_pages",
            Self::NoCrawlRoot => "no_crawl_root",
            Self::CrawlingOff => "crawling_off",
            Self::StartsNextRefresh => "starts_next_refresh",
            Self::UrlPatternNotApplicable => "url_pattern_not_applicable",
            Self::JavascriptRendered => "javascript_rendered",
            Self::ProductSchemaNotApplicable => "product_schema_not_applicable",
            Self::ApproachNotApplicable => "approach_not_applicable",
            Self::AgentsUnresolved => "agents_unresolved",
            Self::Other => "other",
            Self::NoProductUrls => "no_product_urls",
            Self::UrlPatternInReview => "url_pattern_in_review",
            Self::NoUrlPattern => "no_url_pattern",
            Self::NoProductSchema => "no_product_schema",
            Self::DomainMove => "domain_move",
            Self::ScrapesTimeOut => "scrapes_time_out",
            Self::ServerErrors => "server_errors",
            Self::RateLimited => "rate_limited",
            Self::IdentityConflicts => "identity_conflicts",
            Self::BlockedByReview => "blocked_by_review",
            Self::HeldRemovals => "held_removals",
            Self::PagesFailing => "pages_failing",
            Self::NothingScraped => "nothing_scraped",
        }
    }

    /// The blocker a serialized name stands for, or `None` for a name no blocker has.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|blocker| blocker.as_str() == name)
    }
}

impl QueryValue for SourceBlocker {
    const VALUES: &'static [(&'static str, Self)] = &{
        let mut values = [("", Self::Disqualified); Self::ALL.len()];
        let mut index = 0;
        while index < Self::ALL.len() {
            values[index] = (Self::ALL[index].as_str(), Self::ALL[index]);
            index += 1;
        }
        values
    };
}

/// The blocker a label stands for: every label blocks its source, in the phase whose question it
/// answers.
pub const fn label_blocker(label: SourceLabel) -> SourceBlocker {
    match label {
        SourceLabel::NotAnEshop => SourceBlocker::NotAnEshop,
        SourceLabel::NotAnAntiqueShop => SourceBlocker::NotAnAntiqueShop,
        SourceLabel::ShopClosed => SourceBlocker::ShopClosed,
        SourceLabel::BotProtection => SourceBlocker::BotProtection,
        SourceLabel::LoginRequired => SourceBlocker::LoginRequired,
        SourceLabel::RobotsDisallowed => SourceBlocker::RobotsDisallowed,
        SourceLabel::UrlPatternApproachNotApplicable => SourceBlocker::UrlPatternNotApplicable,
        SourceLabel::JavascriptRendered => SourceBlocker::JavascriptRendered,
        SourceLabel::ProductSchemaApproachNotApplicable => {
            SourceBlocker::ProductSchemaNotApplicable
        }
        SourceLabel::ApproachNotApplicable => SourceBlocker::ApproachNotApplicable,
        SourceLabel::AgentsUnresolved => SourceBlocker::AgentsUnresolved,
        SourceLabel::Other => SourceBlocker::Other,
    }
}

/// The blocker a failed or parked crawl of `kind` stands for. A rate limit is an answer, not a
/// refusal, so it blocks in Live.
pub const fn crawl_failure_blocker(kind: CrawlFailureKind) -> SourceBlocker {
    match kind {
        CrawlFailureKind::BotProtection | CrawlFailureKind::CloudflareChallenge => {
            SourceBlocker::BotProtection
        }
        CrawlFailureKind::AccessDenied => SourceBlocker::RefusesCrawler,
        CrawlFailureKind::RobotsBlocked => SourceBlocker::RobotsDisallowed,
        CrawlFailureKind::ConnectError => SourceBlocker::NotConnecting,
        CrawlFailureKind::TlsError => SourceBlocker::TlsError,
        CrawlFailureKind::RedirectProblem => SourceBlocker::RedirectsAway,
        CrawlFailureKind::ServerError => SourceBlocker::CrawlServerError,
        CrawlFailureKind::EmptyCrawl
        | CrawlFailureKind::TinyCrawl
        | CrawlFailureKind::NoAcceptedPages => SourceBlocker::NoPages,
        CrawlFailureKind::InvalidUrl => SourceBlocker::NoCrawlRoot,
        CrawlFailureKind::JavascriptRequired => SourceBlocker::JavascriptRendered,
        CrawlFailureKind::RateLimited => SourceBlocker::RateLimited,
    }
}

/// Every persisted `last_crawl_error_kind` that blocks, with its blocker: each
/// [`CrawlFailureKind`], the kinds of a crawl that delivered pages but found no product URL
/// ([`NO_PRODUCT_URL_ERROR_KINDS`]), and the parked crawl whose truncations stored no new product
/// URL ([`UNPRODUCTIVE_TRUNCATION_ERROR_KIND`]). Any other kind, such as the crawler's own
/// `spider_run_error`, is the crawler's fault and blocks no source.
pub fn crawl_error_kind_blockers() -> impl Iterator<Item = (&'static str, SourceBlocker)> {
    CrawlFailureKind::ALL
        .into_iter()
        .map(|kind| (kind.as_str(), crawl_failure_blocker(kind)))
        .chain(
            NO_PRODUCT_URL_ERROR_KINDS
                .into_iter()
                .chain([UNPRODUCTIVE_TRUNCATION_ERROR_KIND])
                .map(|kind| (kind, SourceBlocker::NoProductUrls)),
        )
}

/// The blocker a scrape circuit's failure streak of `kind` stands for.
pub const fn scrape_failure_blocker(kind: DomainFailureKind) -> SourceBlocker {
    match kind {
        DomainFailureKind::Timeout | DomainFailureKind::Http408 | DomainFailureKind::Http504 => {
            SourceBlocker::ScrapesTimeOut
        }
        DomainFailureKind::Connect
        | DomainFailureKind::DnsTimeout
        | DomainFailureKind::DnsResolution => SourceBlocker::NotConnecting,
        DomainFailureKind::Http429 => SourceBlocker::RateLimited,
        DomainFailureKind::Http503 | DomainFailureKind::Http5xxBurst => SourceBlocker::ServerErrors,
        DomainFailureKind::HttpStatusBurst | DomainFailureKind::ConnectionDropped => {
            SourceBlocker::RefusesCrawler
        }
        DomainFailureKind::RedirectOffHostBurst => SourceBlocker::RedirectsAway,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_list_every_blocker_once_grouped_by_phase_in_phase_order() {
        let phases = SourceBlocker::ALL.map(SourceBlocker::phase);
        assert!(
            phases.windows(2).all(|pair| {
                let rank = |phase| SourcePhase::ALL.iter().position(|each| *each == phase);
                rank(pair[0]) <= rank(pair[1])
            }),
            "{phases:?}"
        );
        for blocker in SourceBlocker::ALL {
            assert_eq!(SourceBlocker::from_name(blocker.as_str()), Some(blocker));
            assert_eq!(
                SourceBlocker::ALL
                    .iter()
                    .filter(|each| **each == blocker)
                    .count(),
                1,
                "{blocker:?}"
            );
        }
    }

    #[test]
    fn should_put_each_label_kind_and_circuit_in_the_phase_of_the_question_it_answers() {
        use SourcePhase::{AntiqueShop, Extractable, Live, Reachable};
        for (label, phase) in SourceLabel::ALL.map(|label| {
            let phase = match label {
                SourceLabel::NotAnEshop
                | SourceLabel::NotAnAntiqueShop
                | SourceLabel::ShopClosed => AntiqueShop,
                SourceLabel::BotProtection
                | SourceLabel::LoginRequired
                | SourceLabel::RobotsDisallowed => Reachable,
                _ => Extractable,
            };
            (label, phase)
        }) {
            assert_eq!(label_blocker(label).phase(), phase, "{label:?}");
        }
        for kind in CrawlFailureKind::ALL {
            let phase = match kind {
                CrawlFailureKind::RateLimited => Live,
                CrawlFailureKind::JavascriptRequired => Extractable,
                _ => Reachable,
            };
            assert_eq!(crawl_failure_blocker(kind).phase(), phase, "{kind}");
        }
        for kind in DomainFailureKind::ALL {
            let phase = match kind {
                DomainFailureKind::Connect
                | DomainFailureKind::DnsTimeout
                | DomainFailureKind::DnsResolution
                | DomainFailureKind::HttpStatusBurst
                | DomainFailureKind::ConnectionDropped
                | DomainFailureKind::RedirectOffHostBurst => Reachable,
                _ => Live,
            };
            assert_eq!(
                scrape_failure_blocker(kind).phase(),
                phase,
                "{}",
                kind.as_str()
            );
        }
        for kind in NO_PRODUCT_URL_ERROR_KINDS
            .into_iter()
            .chain([UNPRODUCTIVE_TRUNCATION_ERROR_KIND])
        {
            assert!(
                crawl_error_kind_blockers()
                    .any(|(each, blocker)| each == kind && blocker.phase() == Extractable),
                "{kind}"
            );
        }
    }

    #[test]
    fn should_accept_every_blocker_and_phase_by_its_serialized_name() {
        for blocker in SourceBlocker::ALL {
            assert_eq!(
                serde_json::to_value(blocker).ok(),
                Some(serde_json::json!(blocker.as_str()))
            );
            assert_eq!(
                <SourceBlocker as QueryValue>::parse(blocker.as_str()),
                Some(blocker)
            );
        }
        for phase in SourcePhase::ALL {
            assert_eq!(
                serde_json::to_value(phase).ok(),
                Some(serde_json::json!(phase.as_str()))
            );
            assert_eq!(
                SourcePhaseFilter::parse(phase.as_str()),
                Some(SourcePhaseFilter::BlockedIn(phase))
            );
        }
    }
}
