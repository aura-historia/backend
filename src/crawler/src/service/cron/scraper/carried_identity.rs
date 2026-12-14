//! What a scrape does when its page shows an identity another product URL of its ListingSource
//! carries (`docs/crawler/scheduling-and-retries.md#captured-identity`): it retires the URL as
//! that URL's duplicate only when [`same_product_evidence`] shows one product, and otherwise
//! parks it in an identity conflict, so it neither captures another product's content under its
//! own listing nor retires a different product that shares a reused identity.

use super::declared_copy::{
    retire_declared_copy, retire_declared_first_scrape, retire_declared_returning_page,
    withdraw_declared_copy,
};
use super::identity_claims::{ClaimRefusal, IdentityClaim};
use super::{
    ScrapeBatchContext, ScrapeCandidateOutcome, errored_outcome, persist_identity_conflict,
    retire_duplicate_of_known_identity, verified_removal_input,
};
use crate::scraper::candidate_service::ScraperCandidate;
use crate::scraper::same_product::{
    PageDeclarations, ProductUrlIdentity, SameProductEvidence, page_spelling_key,
    same_product_evidence,
};
use crate::scraper::scraper_service::ScrapedProduct;
use crate::spider::classification::listing_rows::row_key;
use tracing::{debug, warn};

/// The event of a scrape whose page shows an identity another product URL carries.
pub(super) const SHOWS_CARRIED_IDENTITY_EVENT: &str = "crawler.product_url_shows_carried_identity";

/// What the scrape does with the identity its page shows.
pub(super) enum CarriedIdentity {
    /// The scrape captures, holding the batch's claim of the identity on a first scrape.
    Capture(Option<IdentityClaim>),
    /// The scrape ended: the URL was retired as a duplicate, parked in a conflict, or the
    /// lookup failed.
    Settled(Box<ScrapeCandidateOutcome>),
}

/// Decides whether the scrape of `candidate` captures, and settles it otherwise:
/// - a first scrape (no captured identity) whose identity another URL carries, or claimed
///   earlier in the batch, is retired as that URL's duplicate with evidence of one product and
///   parked in a conflict without; one whose head names a URL that carries, or claimed, a
///   listing of another identity is retired as that URL's [declared copy](super::declared_copy);
///   otherwise it captures and claims the identity;
/// - an unredirected scrape of a captured URL captures under its captured identity, unless its
///   page shows another identity that another URL carries: then it is retired with evidence of
///   one product and parked in a conflict without; one that another URL only claimed earlier in
///   the batch parks it in a conflict, since that claimant's capture may still fail; one whose
///   head names a URL stored before it that carries a listing of another identity is withdrawn
///   and retired as its declared copy;
/// - a redirected scrape keeps its own identity, which the redirect's conflict check judged.
///
/// It looks the carrier of the page identity up at most once.
pub(super) async fn settle_carried_identity(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    scraped: &ScrapedProduct,
) -> CarriedIdentity {
    match candidate.last_source_listing_id.as_deref() {
        None => settle_first_scrape(candidate, ctx, scraped).await,
        Some(captured) if candidate.url == scraped.effective_url => {
            settle_captured_url(candidate, ctx, captured, scraped).await
        }
        Some(_) => CarriedIdentity::Capture(None),
    }
}

async fn settle_first_scrape(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    scraped: &ScrapedProduct,
) -> CarriedIdentity {
    if scraped.extracted_source_listing_id.is_none() && row_key(&candidate.url).is_some() {
        return settle_unidentified_row(candidate, ctx, scraped).await;
    }
    let identity = scraped.source_listing_id.as_str();
    let page = ProductUrlIdentity {
        url: &candidate.url,
        captured_identity: None,
        title: scraped.title.as_deref(),
    };
    let carrier = match ctx
        .scraper_candidates
        .identity_carrier(&candidate.listing_source_id, identity, &candidate.url)
        .await
    {
        Ok(Some(carrier)) => carrier,
        Ok(None) => {
            if let Some(outcome) =
                retire_declared_first_scrape(candidate, ctx, &scraped.page_declarations).await
            {
                return CarriedIdentity::Settled(Box::new(outcome));
            }
            return match ctx.claimed_identities.claim(
                identity,
                &candidate.url,
                scraped.title.as_deref(),
                &scraped.page_declarations,
            ) {
                Ok(claim) => CarriedIdentity::Capture(Some(claim)),
                Err(ClaimRefusal::DeclaredCopy {
                    claimant_url,
                    declaration,
                }) => CarriedIdentity::Settled(Box::new(
                    retire_declared_copy(candidate, ctx, &claimant_url, None, declaration).await,
                )),
                Err(ClaimRefusal::Claimed(claimant)) => CarriedIdentity::Settled(Box::new(
                    settle_shown_identity(
                        candidate,
                        ctx,
                        ShownPage {
                            page,
                            identity,
                            declarations: &scraped.page_declarations,
                        },
                        &claimant.url,
                        claimant.title.as_deref(),
                    )
                    .await,
                )),
            };
        }
        Err(error) => return lookup_failed(candidate, &error),
    };
    CarriedIdentity::Settled(Box::new(
        settle_shown_identity(
            candidate,
            ctx,
            ShownPage {
                page,
                identity,
                declarations: &scraped.page_declarations,
            },
            &carrier.url,
            carrier.title.as_deref(),
        )
        .await,
    ))
}

/// Settles the first scrape of a listing row whose page shows no identity. It is captured under
/// the hash of its own item URL, which no other URL carries, so the same row taken from another
/// spelling of its listing page, such as a language version, is found by its spelling instead: it
/// is retired as the duplicate of the stored row that names it ([`row_spelling_carrier`]), or of
/// the row an earlier scrape of the batch claimed under that spelling, and otherwise captures and
/// claims the spelling, as a first scrape claims its identity.
///
/// [`row_spelling_carrier`]: crate::scraper::candidate_service::row_spelling_carrier
async fn settle_unidentified_row(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    scraped: &ScrapedProduct,
) -> CarriedIdentity {
    let identity = scraped.source_listing_id.as_str();
    match ctx
        .scraper_candidates
        .row_spelling_carrier(&candidate.listing_source_id, &candidate.url)
        .await
    {
        Ok(Some(carrier)) => {
            return CarriedIdentity::Settled(Box::new(
                retire_row_spelling(candidate, ctx, identity, &carrier.url).await,
            ));
        }
        Ok(None) => {}
        Err(error) => return lookup_failed(candidate, &error),
    }
    if let Some(outcome) =
        retire_declared_first_scrape(candidate, ctx, &scraped.page_declarations).await
    {
        return CarriedIdentity::Settled(Box::new(outcome));
    }
    match ctx.claimed_identities.claim(
        &row_spelling_claim(&candidate.url),
        &candidate.url,
        scraped.title.as_deref(),
        &scraped.page_declarations,
    ) {
        Ok(claim) => CarriedIdentity::Capture(Some(claim)),
        Err(ClaimRefusal::DeclaredCopy {
            claimant_url,
            declaration,
        }) => CarriedIdentity::Settled(Box::new(
            retire_declared_copy(candidate, ctx, &claimant_url, None, declaration).await,
        )),
        Err(ClaimRefusal::Claimed(claimant)) => CarriedIdentity::Settled(Box::new(
            retire_row_spelling(candidate, ctx, identity, &claimant.url).await,
        )),
    }
}

/// The batch claim of the row `url` names, shared by every spelling of its listing page. The NUL
/// keeps it apart from every source listing id, which `SourceListingId` refuses to hold one.
fn row_spelling_claim(url: &url::Url) -> String {
    format!("row spelling\0{}", page_spelling_key(url))
}

/// Retires the row `candidate`, whose page shows no identity, as the duplicate of `carrier`, the
/// same row under another spelling of its listing page.
async fn retire_row_spelling(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    identity: &str,
    carrier: &url::Url,
) -> ScrapeCandidateOutcome {
    log_shown_identity(
        candidate,
        None,
        identity,
        carrier,
        Some(SameProductEvidence::Spelling),
    );
    retire_duplicate_of_known_identity(
        candidate,
        ctx,
        identity,
        carrier,
        SameProductEvidence::Spelling,
    )
    .await
}

async fn settle_captured_url(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    captured: &str,
    scraped: &ScrapedProduct,
) -> CarriedIdentity {
    let Some(page_identity) = scraped
        .extracted_source_listing_id
        .as_deref()
        .filter(|identity| *identity != captured)
    else {
        return capture_unless_declared_copy(candidate, ctx, captured, scraped).await;
    };
    match ctx
        .scraper_candidates
        .identity_carrier(&candidate.listing_source_id, page_identity, &candidate.url)
        .await
    {
        Ok(Some(carrier)) => CarriedIdentity::Settled(Box::new(
            settle_shown_identity(
                candidate,
                ctx,
                ShownPage {
                    page: ProductUrlIdentity {
                        url: &candidate.url,
                        captured_identity: Some(captured),
                        title: candidate.last_captured_title.as_deref(),
                    },
                    identity: page_identity,
                    declarations: &scraped.page_declarations,
                },
                &carrier.url,
                carrier.title.as_deref(),
            )
            .await,
        )),
        Ok(None) => match ctx
            .claimed_identities
            .claimant(page_identity, &candidate.url)
        {
            Some(claimant) => CarriedIdentity::Settled(Box::new(
                park_behind_claim(candidate, ctx, captured, page_identity, &claimant.url).await,
            )),
            None => capture_unless_declared_copy(candidate, ctx, captured, scraped).await,
        },
        Err(error) => lookup_failed(candidate, &error),
    }
}

/// Captures the scrape of a URL captured under `captured`, unless its page is the
/// [declared copy](super::declared_copy) of another URL's listing. A page with a live listing
/// gives way only to a URL stored before it: its listing is withdrawn and the URL retired. A page
/// that returns after a removal has no listing to keep: it starts one again, as a first scrape
/// does, so it is judged as one. It is retired as the copy of any URL of another identity its head
/// names that carries the product now, such as a language version put back while it was gone, and otherwise claims
/// `captured` in the batch, so of the language versions of one product that return together
/// only the first one the batch scrapes captures.
async fn capture_unless_declared_copy(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    captured: &str,
    scraped: &ScrapedProduct,
) -> CarriedIdentity {
    if !returns_after_removal(candidate) {
        return match withdraw_declared_copy(candidate, ctx, captured, &scraped.page_declarations)
            .await
        {
            Some(outcome) => CarriedIdentity::Settled(Box::new(outcome)),
            None => CarriedIdentity::Capture(None),
        };
    }
    if let Some(outcome) =
        retire_declared_returning_page(candidate, ctx, captured, &scraped.page_declarations).await
    {
        return CarriedIdentity::Settled(Box::new(outcome));
    }
    match ctx.claimed_identities.claim(
        captured,
        &candidate.url,
        scraped.title.as_deref(),
        &scraped.page_declarations,
    ) {
        Ok(claim) => CarriedIdentity::Capture(Some(claim)),
        Err(ClaimRefusal::DeclaredCopy {
            claimant_url,
            declaration,
        }) => CarriedIdentity::Settled(Box::new(
            retire_declared_copy(candidate, ctx, &claimant_url, None, declaration).await,
        )),
        // Another URL that carries the same identity captures it too, as it did before.
        Err(ClaimRefusal::Claimed(_)) => CarriedIdentity::Capture(None),
    }
}

/// Whether the URL's last capture was its verified removal: its listing is withdrawn, so a
/// capture now starts it again.
fn returns_after_removal(candidate: &ScraperCandidate) -> bool {
    candidate.last_captured_raw_input_sha256.is_some()
        && verified_removal_input(candidate).is_some_and(|(_, removal_sha256)| {
            candidate.last_captured_raw_input_sha256.as_deref() == Some(removal_sha256.as_slice())
        })
}

/// Parks a captured URL whose page shows an identity a first scrape claimed earlier in the batch
/// in an identity conflict, whatever the evidence: the claimant's capture is not stored yet and
/// may still fail, and retiring the URL against it would strand the URL's own listing. Its retry
/// judges it against the stored carrier.
async fn park_behind_claim(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    captured: &str,
    page_identity: &str,
    claimant_url: &url::Url,
) -> ScrapeCandidateOutcome {
    log_shown_identity(candidate, Some(captured), page_identity, claimant_url, None);
    persist_identity_conflict(
        candidate,
        ctx,
        Some(page_identity),
        &known_product_conflict_message(Some(captured), page_identity, claimant_url),
    )
    .await
}

/// A scraped page that shows an identity another product URL carries: the URL as the
/// same-product rule compares it, the identity its page derives and what its head declares.
struct ShownPage<'a> {
    page: ProductUrlIdentity<'a>,
    identity: &'a str,
    declarations: &'a PageDeclarations,
}

/// Retires `candidate` as the duplicate of `carrier_url` with evidence of one product, and parks
/// it in an identity conflict without, recording the identity it showed so the conflict is
/// released once no other URL carries it.
async fn settle_shown_identity(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    shown: ShownPage<'_>,
    carrier_url: &url::Url,
    carrier_title: Option<&str>,
) -> ScrapeCandidateOutcome {
    let ShownPage {
        page,
        identity,
        declarations,
    } = shown;
    let evidence = same_product_evidence(
        page,
        identity,
        declarations,
        ProductUrlIdentity {
            url: carrier_url,
            captured_identity: Some(identity),
            title: carrier_title,
        },
    );
    log_shown_identity(
        candidate,
        page.captured_identity,
        identity,
        carrier_url,
        evidence,
    );
    match evidence {
        Some(evidence) => {
            retire_duplicate_of_known_identity(candidate, ctx, identity, carrier_url, evidence)
                .await
        }
        None => {
            persist_identity_conflict(
                candidate,
                ctx,
                Some(identity),
                &known_product_conflict_message(page.captured_identity, identity, carrier_url),
            )
            .await
        }
    }
}

/// The conflict message of a page that shows another known product.
fn known_product_conflict_message(
    captured: Option<&str>,
    page_identity: &str,
    carrier_url: &url::Url,
) -> String {
    let captured = captured.map_or_else(String::new, |captured| {
        format!(", not the product captured here as `{captured}`")
    });
    format!(
        "the page shows another known product: source listing id `{page_identity}`, which \
         {carrier_url} carries{captured}"
    )
}

/// Logs the decision on a page that shows an identity another URL carries, at DEBUG: shops whose
/// language copies or spellings share identities repeat it on every scrape, and the outcomes stay
/// visible in `crawler.identity_conflicts` and the console.
fn log_shown_identity(
    candidate: &ScraperCandidate,
    captured: Option<&str>,
    page_identity: &str,
    carrier_url: &url::Url,
    evidence: Option<SameProductEvidence>,
) {
    let evidence_name = evidence.map_or("none", SameProductEvidence::as_str);
    let outcome = if evidence.is_some() {
        "retired_duplicate"
    } else {
        "identity_conflict"
    };
    debug!(
        event = SHOWS_CARRIED_IDENTITY_EVENT,
        listing_source_id = %candidate.listing_source_id,
        url = %candidate.url,
        captured_identity = captured.unwrap_or_default(),
        page_identity,
        carrier_url = %carrier_url,
        evidence = evidence_name,
        outcome,
        "A product page shows an identity another product URL of its ListingSource carries"
    );
}

fn lookup_failed(candidate: &ScraperCandidate, error: &sqlx::Error) -> CarriedIdentity {
    warn!(
        error = %error,
        listing_source_id = %candidate.listing_source_id,
        url = %candidate.url,
        "Failed to look up the product URL carrying a scraped source listing id"
    );
    CarriedIdentity::Settled(Box::new(errored_outcome("SourceListingIdLookup")))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{scrape_candidate, scrape_candidate_context, scrape_outcome};
    use super::super::{RawCaptureSuccessAction, SOURCE_LISTING_ID_CONFLICT_ERROR_KIND};
    use super::*;
    use crate::scraper::candidate_service::ScraperCandidate;
    use crate::scraper::candidate_service::{IdentityCarrier, MockScraperCandidateService};
    use crate::scraper::duplicate_retirement::{DuplicateEvidence, DuplicateRetirement};
    use crate::scraper::raw_input::crawler_verified_removal_input;
    use crate::scraper::scraper_service::{MockScraperService, ScrapedProduct};
    use crate::service::cron::test_support::scraper_candidate;
    use crate::spider::classification::url_metadata::CrawlerUrlWriteOutcome;

    const IDENTITY: &str = "source-listing";
    const GILLMARK_PAGE: &str =
        "https://www.gillmark.com/book/hertfordshire-countryside-238/page-14/";
    const GILLMARK_CARRIER: &str =
        "https://www.gillmark.com/book/hertfordshire-countryside-238/june-1971-5169/";

    fn url(raw: &str) -> url::Url {
        url::Url::parse(raw).unwrap()
    }

    fn scraped_product(
        effective_url: url::Url,
        source_listing_id: &str,
        extracted: Option<&str>,
        title: Option<&str>,
    ) -> ScrapedProduct {
        ScrapedProduct {
            page_declarations: Default::default(),
            acquired_at: time::OffsetDateTime::now_utc(),
            raw_input: crawler_verified_removal_input(&effective_url)
                .unwrap_or_else(|error| panic!("test raw input: {error}")),
            hash: "hash".to_owned(),
            schema_fingerprint: "schema".to_owned(),
            raw_input_sha256: vec![7; 32],
            effective_url,
            source_listing_id: source_listing_id.to_owned(),
            extracted_source_listing_id: extracted.map(str::to_owned),
            title: title.map(str::to_owned),
        }
    }

    /// A scraper whose every scrape answers `scraped` at the requested URL.
    fn scraping(
        source_listing_id: &str,
        extracted: Option<&str>,
        title: Option<&str>,
    ) -> MockScraperService {
        let (source_listing_id, extracted, title) = (
            source_listing_id.to_owned(),
            extracted.map(str::to_owned),
            title.map(str::to_owned),
        );
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().returning(move |request| {
            let scraped = scraped_product(
                request.url.clone(),
                &source_listing_id,
                extracted.as_deref(),
                title.as_deref(),
            );
            Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
        });
        scraper_service
    }

    fn carrying(
        scraper_candidates: &mut MockScraperCandidateService,
        identity: &'static str,
        carrier: Option<(&str, Option<&str>)>,
    ) {
        let carrier = carrier.map(|(carrier_url, title)| IdentityCarrier {
            url: url(carrier_url),
            title: title.map(str::to_owned),
        });
        scraper_candidates
            .expect_identity_carrier()
            .once()
            .withf(move |_, looked_up, _| looked_up == identity)
            .returning(move |_, _, _| {
                let carrier = carrier.clone();
                Box::pin(async move { Ok(carrier) })
            });
    }

    /// Expects `retired` to be retired as the duplicate of `carrier`, recording `evidence`.
    fn expect_retired(
        scraper_candidates: &mut MockScraperCandidateService,
        retired: &url::Url,
        carrier: &url::Url,
        evidence: SameProductEvidence,
    ) {
        let retired = retired.clone();
        let expected = DuplicateRetirement {
            duplicate_of: carrier.clone(),
            evidence: DuplicateEvidence::SameProduct(evidence),
        };
        scraper_candidates
            .expect_retire_as_duplicate()
            .once()
            .withf(move |_, url, retirement, _| *url == retired && *retirement == expected)
            .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    }

    /// Expects `conflicted` to be parked in an identity conflict that records `carried_identity`,
    /// the identity its page showed, so the conflict is released once no URL carries it.
    fn expect_conflict(
        scraper_candidates: &mut MockScraperCandidateService,
        conflicted: &url::Url,
        carried_identity: &'static str,
    ) {
        let conflicted = conflicted.clone();
        scraper_candidates
            .expect_mark_identity_conflict()
            .once()
            .withf(move |request| {
                let failure = &request.url_failure;
                failure.url == conflicted
                    && failure.error_kind == SOURCE_LISTING_ID_CONFLICT_ERROR_KIND
                    && failure.error_message.contains("another known product")
                    && request.carried_identity.as_deref() == Some(carried_identity)
            })
            .returning(|_| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    }

    /// A captured URL: listing captured as `captured` under the title `title`.
    fn captured_candidate(page: &str, captured: &str, title: Option<&str>) -> ScraperCandidate {
        let mut candidate = scraper_candidate("ListingSource", url(page));
        candidate.last_source_listing_id = Some(captured.to_owned());
        candidate.last_extracted_source_listing_id = Some(captured.to_owned());
        candidate.last_captured_title = title.map(str::to_owned);
        candidate
    }

    fn captured_identity(outcome: &super::ScrapeCandidateOutcome) -> &str {
        match &outcome
            .capture
            .as_ref()
            .expect("the page is captured")
            .on_success
        {
            RawCaptureSuccessAction::MarkScraped(meta) => meta.source_listing_id.as_str(),
            _ => panic!("a product page is marked scraped after capture"),
        }
    }

    mod first_scrape {
        use super::*;

        #[tokio::test]
        async fn should_retire_a_spelling_of_the_product_another_url_carries() {
            let page = url("https://example.com/view.php?p_idx=7&page=2");
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(
                &mut scraper_candidates,
                IDENTITY,
                Some((
                    "https://example.com/view.php?p_idx=7",
                    Some("Another title"),
                )),
            );
            expect_retired(
                &mut scraper_candidates,
                &page,
                &url("https://example.com/view.php?p_idx=7"),
                SameProductEvidence::Spelling,
            );
            scraper_candidates.expect_mark_as_scraped().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(IDENTITY, Some(IDENTITY), Some("Chair")),
            );

            let outcome = scrape_candidate(scraper_candidate("ListingSource", page), &ctx).await;

            assert!(outcome.capture.is_none());
            assert!(outcome.skipped && !outcome.errored);
        }

        /// A new URL whose page shows a reused stock code another product's URL carries is no
        /// spelling of that product: it is parked, neither captured nor retired.
        #[tokio::test]
        async fn should_park_a_page_of_another_product_under_a_carried_identity_in_a_conflict() {
            let page = url("https://haresfur.example/products/stig-lindberg-faience-dish");
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(
                &mut scraper_candidates,
                "C327",
                Some((
                    "https://haresfur.example/products/rolf-palm-stoneware-vase",
                    Some("Rolf Palm stoneware vase"),
                )),
            );
            scraper_candidates.expect_retire_as_duplicate().never();
            expect_conflict(&mut scraper_candidates, &page, "C327");
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("C327", Some("C327"), Some("Stig Lindberg Faience dish")),
            );

            let outcome = scrape_candidate(scraper_candidate("ListingSource", page), &ctx).await;

            assert!(outcome.capture.is_none());
            assert_eq!(
                outcome.failure_kind.as_deref(),
                Some(SOURCE_LISTING_ID_CONFLICT_ERROR_KIND)
            );
        }

        /// A language copy already parked in a long conflict run, as tesorosdelayer.com's French
        /// pages were, is judged again on its retry against the stored carrier: its head names the
        /// carrier as an `hreflang` alternate, so it is retired and never fetched again (#3238).
        #[tokio::test]
        async fn should_retire_a_parked_language_copy_whose_page_names_the_carrier() {
            let page = url("https://www.tesoros.example/fra/lote.php?id=83133");
            let carrier = url("https://www.tesoros.example/esp/lote.php?id=83133");
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(
                &mut scraper_candidates,
                "83133",
                Some((carrier.as_str(), Some("Antigua foto postal de Córdoba"))),
            );
            expect_retired(
                &mut scraper_candidates,
                &page,
                &carrier,
                SameProductEvidence::LanguageAlternate,
            );
            scraper_candidates.expect_mark_identity_conflict().never();
            scraper_candidates.expect_mark_as_scraped().never();
            let declared_page = page.clone();
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .once()
                .returning(move |request| {
                    let html = r#"<html><head>
                    <link rel="alternate" hreflang="es" href="/esp/lote.php?id=83133">
                    <link rel="alternate" hreflang="fr" href="/fra/lote.php?id=83133">
                    </head><body></body></html>"#;
                    let mut scraped = scraped_product(
                        request.url.clone(),
                        "83133",
                        Some("83133"),
                        Some("Carte postale ancienne de Cordoue"),
                    );
                    scraped.page_declarations = PageDeclarations::of_page(&declared_page, html);
                    Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
                });
            let ctx = scrape_candidate_context(scraper_candidates, scraper_service);
            let mut candidate = scraper_candidate("ListingSource", page);
            candidate.identity_conflict_streak = 9;

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert!(outcome.capture.is_none());
            assert!(outcome.skipped && !outcome.errored);
        }

        #[tokio::test]
        async fn should_capture_and_claim_an_identity_no_other_url_carries() {
            let page = url("https://example.com/view.php?p_idx=7");
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(&mut scraper_candidates, IDENTITY, None);
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(IDENTITY, Some(IDENTITY), Some("Chair")),
            );

            let outcome = scrape_candidate(scraper_candidate("ListingSource", page), &ctx).await;

            assert_eq!(captured_identity(&outcome), IDENTITY);
        }

        #[tokio::test]
        async fn should_report_an_error_without_a_capture_when_the_identity_lookup_fails() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_identity_carrier()
                .returning(|_, _, _| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(IDENTITY, Some(IDENTITY), Some("Chair")),
            );

            let outcome = scrape_candidate(
                scraper_candidate("ListingSource", url("https://example.com/view.php?p_idx=7")),
                &ctx,
            )
            .await;

            assert!(outcome.errored);
            assert!(outcome.capture.is_none());
        }
    }

    /// A listing row whose page shows no identity, as most rows do, is captured under the hash
    /// of its own item URL, which no other URL carries: the same row taken from another language
    /// version of its listing page, as mathieuneouze.fr's `/drawings` and `/en/drawings` show it,
    /// is found by its spelling instead and retired as its duplicate.
    mod unidentified_row {
        use super::*;

        const ROW_HASH: &str = "url-hash-of-the-row";

        fn rows() -> (url::Url, url::Url) {
            (
                url("https://www.mathieuneouze.fr/drawings?aura-row=Chat+endormi"),
                url("https://www.mathieuneouze.fr/en/drawings?aura-row=Chat+endormi"),
            )
        }

        fn without_spelling_carrier(times: usize) -> MockScraperCandidateService {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_identity_carrier().never();
            scraper_candidates
                .expect_row_spelling_carrier()
                .times(times)
                .returning(|_, _| Box::pin(async { Ok(None) }));
            scraper_candidates
        }

        #[tokio::test]
        async fn should_retire_the_row_another_spelling_of_its_listing_page_captured() {
            let (captured, page) = rows();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_identity_carrier().never();
            let looked_up = page.clone();
            let carrier = captured.clone();
            scraper_candidates
                .expect_row_spelling_carrier()
                .once()
                .withf(move |_, row| *row == looked_up)
                .returning(move |_, _| {
                    let carrier = IdentityCarrier {
                        url: carrier.clone(),
                        title: Some("Chat endormi".to_owned()),
                    };
                    Box::pin(async move { Ok(Some(carrier)) })
                });
            expect_retired(
                &mut scraper_candidates,
                &page,
                &captured,
                SameProductEvidence::Spelling,
            );
            scraper_candidates.expect_mark_as_scraped().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(ROW_HASH, None, Some("Chat endormi")),
            );

            let outcome = scrape_candidate(scraper_candidate("ListingSource", page), &ctx).await;

            assert!(outcome.capture.is_none());
            assert!(outcome.skipped && !outcome.errored);
        }

        /// Both language versions of the listing page are scraped in one batch, before either
        /// capture is stored: the batch's claim of the row's spelling retires the second.
        #[tokio::test]
        async fn should_retire_the_second_spelling_of_a_row_the_batch_captured() {
            let (first, second) = rows();
            let mut scraper_candidates = without_spelling_carrier(2);
            expect_retired(
                &mut scraper_candidates,
                &second,
                &first,
                SameProductEvidence::Spelling,
            );
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(ROW_HASH, None, Some("Chat endormi")),
            );

            let first_outcome =
                scrape_candidate(scraper_candidate("ListingSource", first), &ctx).await;
            let second_outcome =
                scrape_candidate(scraper_candidate("ListingSource", second), &ctx).await;

            assert_eq!(captured_identity(&first_outcome), ROW_HASH);
            assert!(second_outcome.capture.is_none());
            assert!(second_outcome.skipped && !second_outcome.errored);
        }

        /// Rows of one key on two listing pages that are no spellings of one page are two items.
        #[tokio::test]
        async fn should_capture_a_row_of_the_same_key_on_another_listing_page() {
            let mut scraper_candidates = without_spelling_carrier(2);
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(ROW_HASH, None, Some("Chat endormi")),
            );

            let drawings =
                scrape_candidate(scraper_candidate("ListingSource", rows().0), &ctx).await;
            let paintings = scrape_candidate(
                scraper_candidate(
                    "ListingSource",
                    url("https://www.mathieuneouze.fr/paintings?aura-row=Chat+endormi"),
                ),
                &ctx,
            )
            .await;

            assert_eq!(captured_identity(&drawings), ROW_HASH);
            assert_eq!(captured_identity(&paintings), ROW_HASH);
        }

        /// A row whose page shows an identity is settled by that identity, as every product page
        /// is, so its spelling is never looked up.
        #[tokio::test]
        async fn should_settle_a_row_showing_an_identity_by_its_identity() {
            let (captured, page) = rows();
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_row_spelling_carrier().never();
            carrying(
                &mut scraper_candidates,
                "INV-7",
                Some((captured.as_str(), Some("Chat endormi"))),
            );
            expect_retired(
                &mut scraper_candidates,
                &page,
                &captured,
                SameProductEvidence::Spelling,
            );
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("INV-7", Some("INV-7"), Some("Chat endormi")),
            );

            let outcome = scrape_candidate(scraper_candidate("ListingSource", page), &ctx).await;

            assert!(outcome.capture.is_none());
            assert!(outcome.skipped && !outcome.errored);
        }

        #[tokio::test]
        async fn should_report_an_error_without_a_capture_when_the_spelling_lookup_fails() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_row_spelling_carrier()
                .returning(|_, _| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(ROW_HASH, None, Some("Chat endormi")),
            );

            let outcome =
                scrape_candidate(scraper_candidate("ListingSource", rows().1), &ctx).await;

            assert!(outcome.errored);
            assert!(outcome.capture.is_none());
        }
    }

    /// Two spellings of one product scraped in one batch, as Loveday's `/product/223/…-table/`
    /// and `…-table-1/` were: the collector has not pushed the first capture yet, so the database
    /// knows neither identity, and only the batch's claim retires the second, while the first's
    /// capture may still become durable.
    mod batch_claim {
        use super::*;

        fn spellings() -> (url::Url, url::Url) {
            (
                url("https://example.com/product/223/table/"),
                url("https://example.com/product/223/table-1/"),
            )
        }

        fn without_carrier(times: usize) -> MockScraperCandidateService {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_identity_carrier()
                .times(times)
                .returning(|_, _, _| Box::pin(async { Ok(None) }));
            scraper_candidates
        }

        #[tokio::test]
        async fn should_retire_the_second_spelling_while_the_first_capture_may_become_durable() {
            let (first, second) = spellings();
            let mut scraper_candidates = without_carrier(2);
            expect_retired(
                &mut scraper_candidates,
                &second,
                &first,
                SameProductEvidence::Title,
            );
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("#2798", Some("#2798"), Some("Table")),
            );

            let first_outcome =
                scrape_candidate(scraper_candidate("ListingSource", first), &ctx).await;
            let second_outcome =
                scrape_candidate(scraper_candidate("ListingSource", second), &ctx).await;

            assert!(first_outcome.capture.is_some());
            assert!(second_outcome.capture.is_none());
            assert!(second_outcome.skipped && !second_outcome.errored);
        }

        /// The collector applied the first capture: the claim stays for the rest of the batch.
        #[tokio::test]
        async fn should_retire_the_second_spelling_after_the_first_capture_became_durable() {
            let (first, second) = spellings();
            let mut scraper_candidates = without_carrier(2);
            expect_retired(
                &mut scraper_candidates,
                &second,
                &first,
                SameProductEvidence::Title,
            );
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("#2798", Some("#2798"), Some("Table")),
            );

            let first_outcome =
                scrape_candidate(scraper_candidate("ListingSource", first), &ctx).await;
            match first_outcome.capture.unwrap().on_success {
                RawCaptureSuccessAction::MarkScraped(mut meta) => {
                    meta.identity_claim.take().unwrap().keep();
                }
                _ => panic!("a product page is marked scraped after capture"),
            }
            let second_outcome =
                scrape_candidate(scraper_candidate("ListingSource", second), &ctx).await;

            assert!(second_outcome.capture.is_none());
            assert!(second_outcome.skipped);
        }

        /// The first capture failed, so nothing is captured under the identity: the second
        /// spelling claims and captures it instead of being retired as the first's duplicate.
        #[tokio::test]
        async fn should_capture_the_second_spelling_when_the_first_capture_failed() {
            let (first, second) = spellings();
            let mut scraper_candidates = without_carrier(2);
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("#2798", Some("#2798"), Some("Table")),
            );

            let first_outcome =
                scrape_candidate(scraper_candidate("ListingSource", first), &ctx).await;
            drop(
                first_outcome
                    .capture
                    .expect("the first spelling is captured"),
            );
            let second_outcome =
                scrape_candidate(scraper_candidate("ListingSource", second), &ctx).await;

            assert_eq!(captured_identity(&second_outcome), "#2798");
        }

        /// Another product scraped in the same batch under a reused code is no spelling of the
        /// first: it is parked in a conflict.
        #[tokio::test]
        async fn should_park_another_product_under_an_identity_the_batch_claimed() {
            let (first, second) = spellings();
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .times(2)
                .returning(|request| {
                    let title = if request.url.path().ends_with("table/") {
                        "Oak table"
                    } else {
                        "Pine dresser"
                    };
                    let scraped =
                        scraped_product(request.url.clone(), "#2798", Some("#2798"), Some(title));
                    Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
                });
            let mut scraper_candidates = without_carrier(2);
            scraper_candidates.expect_retire_as_duplicate().never();
            expect_conflict(&mut scraper_candidates, &second, "#2798");
            let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

            let first_outcome =
                scrape_candidate(scraper_candidate("ListingSource", first), &ctx).await;
            let second_outcome =
                scrape_candidate(scraper_candidate("ListingSource", second), &ctx).await;

            assert!(first_outcome.capture.is_some());
            assert!(second_outcome.capture.is_none());
            assert_eq!(
                second_outcome.failure_kind.as_deref(),
                Some(SOURCE_LISTING_ID_CONFLICT_ERROR_KIND)
            );
        }
    }

    mod captured_url {
        use super::*;

        /// The shop changed its identity rule, the page shows no identity (a sold page), or it
        /// still shows the captured one: the page is captured under its captured identity.
        #[rstest::rstest]
        #[case::no_identity_on_the_page(None)]
        #[case::captured_identity(Some("J156"))]
        #[tokio::test]
        async fn should_capture_under_the_captured_identity_without_a_lookup(
            #[case] extracted: Option<&str>,
        ) {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_identity_carrier().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("J156", extracted, Some("Tea bowl")),
            );

            let outcome = scrape_candidate(
                captured_candidate(
                    "https://haresfur.example/products/j156",
                    "J156",
                    Some("Tea bowl"),
                ),
                &ctx,
            )
            .await;

            assert_eq!(captured_identity(&outcome), "J156");
        }

        /// A listing captured under its URL hash while its page showed no identity, whose page an
        /// approved schema reads an identity from now that no other URL carries, is captured under
        /// its hash again: neither re-keyed nor parked in a conflict (#3222).
        #[tokio::test]
        async fn should_keep_capturing_a_url_hash_listing_whose_page_shows_an_identity_now() {
            let page = "https://kreutzer.example/produkt/ein-paar-postmoderne-sessel-1980/";
            let url_hash = crate::scraper::raw_input::capture_source_listing_id("", page).unwrap();
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(&mut scraper_candidates, "11067", None);
            scraper_candidates.expect_retire_as_duplicate().never();
            scraper_candidates.expect_mark_fetch_failure().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(url_hash.as_ref(), Some("11067"), Some("Sessel")),
            );
            let mut candidate = captured_candidate(page, url_hash.as_ref(), Some("Sessel"));
            candidate.last_extracted_source_listing_id = None;

            let outcome = scrape_candidate(candidate, &ctx).await;

            assert_eq!(captured_identity(&outcome), url_hash.as_ref());
        }

        /// HaresFur's new rule derives the page URL, which no other URL carries.
        #[tokio::test]
        async fn should_capture_under_the_captured_identity_when_no_other_url_carries_the_page_identity()
         {
            let page = "https://haresfur.example/products/j156";
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(
                &mut scraper_candidates,
                "https://haresfur.example/products/j156",
                None,
            );
            scraper_candidates.expect_retire_as_duplicate().never();
            scraper_candidates.expect_mark_fetch_failure().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("J156", Some(page), Some("Tea bowl")),
            );

            let outcome =
                scrape_candidate(captured_candidate(page, "J156", Some("Tea bowl")), &ctx).await;

            assert_eq!(captured_identity(&outcome), "J156");
        }

        /// Hara Shobo captured its prints under the page path and derives the print number now,
        /// which another spelling of the print carries; the Gillmark-like case shows each signal.
        #[rstest::rstest]
        #[case::spelling(
            "https://hara.example/print/40475?Sprache=fr",
            "H-1",
            Some("Estampe"),
            "https://hara.example/print/40475",
            Some("Print"),
            SameProductEvidence::Spelling
        )]
        #[case::identity_token(
            "https://hara.example/ukiyoe/ukiyoe_detail.php?print_id=40475",
            "/ukiyoe/ukiyoe_detail.php?print_id=40475",
            Some("Hiroshige, Tokaido Hara"),
            "https://hara.example/print/40475",
            Some("Hiroshige: Tokaido, Hara station"),
            SameProductEvidence::IdentityToken
        )]
        #[case::language_directory(
            "https://hara.example/ukiyoe//ukiyoe_detail.php?print_id=40475",
            "9b0e5d3c1f7a",
            Some("広重　東海道五十三次　原"),
            "https://hara.example/english/ukiyoe_detail.php?print_id=40475",
            Some("Hiroshige: Tokaido, Hara station"),
            SameProductEvidence::LanguageDirectory
        )]
        #[case::title(
            "https://hara.example/ukiyoe/hiroshige-hara",
            "H-1",
            Some("Hiroshige: Tokaido, Hara station"),
            "https://hara.example/print/40475",
            Some("Hiroshige: Tokaido, Hara station"),
            SameProductEvidence::Title
        )]
        #[tokio::test]
        async fn should_retire_a_url_whose_page_shows_the_product_another_url_carries(
            #[case] page: &str,
            #[case] captured: &str,
            #[case] title: Option<&str>,
            #[case] carrier: &'static str,
            #[case] carrier_title: Option<&'static str>,
            #[case] evidence: SameProductEvidence,
        ) {
            let page_url = url(page);
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(
                &mut scraper_candidates,
                "40475",
                Some((carrier, carrier_title)),
            );
            expect_retired(&mut scraper_candidates, &page_url, &url(carrier), evidence);
            scraper_candidates.expect_mark_fetch_failure().never();
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping(captured, Some("40475"), title),
            );

            let outcome = scrape_candidate(captured_candidate(page, captured, title), &ctx).await;

            assert!(outcome.capture.is_none());
            assert!(outcome.skipped && !outcome.errored);
        }

        /// Gillmark's page 14, captured as May 1971 (`5168`), derives June 1971's `5169`, which
        /// June's own URL carries: nothing shows one product, so the page is neither captured
        /// under `5168` with June's content nor retired.
        #[tokio::test]
        async fn should_park_a_url_whose_page_shows_another_known_product_in_a_conflict() {
            let page = url(GILLMARK_PAGE);
            let mut scraper_candidates = MockScraperCandidateService::new();
            carrying(
                &mut scraper_candidates,
                "5169",
                Some((GILLMARK_CARRIER, Some("June 1971"))),
            );
            scraper_candidates.expect_retire_as_duplicate().never();
            expect_conflict(&mut scraper_candidates, &page, "5169");
            let ctx = scrape_candidate_context(
                scraper_candidates,
                scraping("5168", Some("5169"), Some("June 1971")),
            );

            let outcome = scrape_candidate(
                captured_candidate(GILLMARK_PAGE, "5168", Some("May 1971")),
                &ctx,
            )
            .await;

            assert!(outcome.capture.is_none());
            assert!(outcome.errored);
            assert_eq!(
                outcome.failure_kind.as_deref(),
                Some(SOURCE_LISTING_ID_CONFLICT_ERROR_KIND)
            );
        }

        /// A first scrape earlier in the batch claimed the identity, but its capture is not
        /// stored yet: a captured URL whose page shows that identity is neither captured with the
        /// claimant's product under its own listing nor retired against a capture that may still
        /// fail, even when the titles agree; it waits in a conflict.
        #[rstest::rstest]
        #[case::another_product("Pine dresser")]
        #[case::same_title_as_the_claimant("Oak table")]
        #[tokio::test]
        async fn should_park_a_url_whose_page_shows_an_identity_the_batch_claimed(
            #[case] captured_title: &str,
        ) {
            let claimant = url("https://example.com/product/223/table/");
            let captured = url("https://example.com/product/9/dresser/");
            let mut scraper_service = MockScraperService::new();
            scraper_service
                .expect_scrape()
                .times(2)
                .returning(|request| {
                    let scraped = if request.url.path().ends_with("table/") {
                        scraped_product(
                            request.url.clone(),
                            "#2798",
                            Some("#2798"),
                            Some("Oak table"),
                        )
                    } else {
                        scraped_product(request.url.clone(), "J9", Some("#2798"), Some("Oak table"))
                    };
                    Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
                });
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_identity_carrier()
                .times(2)
                .returning(|_, _, _| Box::pin(async { Ok(None) }));
            scraper_candidates.expect_retire_as_duplicate().never();
            expect_conflict(&mut scraper_candidates, &captured, "#2798");
            let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

            let first_outcome =
                scrape_candidate(scraper_candidate("ListingSource", claimant), &ctx).await;
            let captured_outcome = scrape_candidate(
                captured_candidate(captured.as_str(), "J9", Some(captured_title)),
                &ctx,
            )
            .await;

            assert!(first_outcome.capture.is_some());
            assert!(captured_outcome.capture.is_none());
            assert_eq!(
                captured_outcome.failure_kind.as_deref(),
                Some(SOURCE_LISTING_ID_CONFLICT_ERROR_KIND)
            );
        }

        /// A redirect can lead to another product, so a redirected page keeps its own identity and
        /// the redirect's conflict check; the carrier rule does not judge it.
        #[tokio::test]
        async fn should_leave_a_redirected_page_to_its_own_identity() {
            let destination = url("https://example.com/products/chair-2");
            let mut scraper_service = MockScraperService::new();
            scraper_service.expect_scrape().once().returning({
                let destination = destination.clone();
                move |_| {
                    let scraped =
                        scraped_product(destination.clone(), "J156", Some("SKU-9"), Some("Chair"));
                    Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
                }
            });
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates.expect_identity_carrier().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraper_service);

            let outcome = scrape_candidate(
                captured_candidate("https://example.com/products/chair", "J156", Some("Chair")),
                &ctx,
            )
            .await;

            assert_eq!(captured_identity(&outcome), "J156");
        }
    }

    #[test]
    fn should_say_the_page_shows_another_known_product() {
        let message = known_product_conflict_message(Some("5168"), "5169", &url(GILLMARK_CARRIER));

        assert_eq!(
            message,
            format!(
                "the page shows another known product: source listing id `5169`, which \
                 {GILLMARK_CARRIER} carries, not the product captured here as `5168`"
            )
        );
    }
}
