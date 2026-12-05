//! What a scrape does with a page whose head names another product URL of its ListingSource,
//! by its canonical link or a language alternate, that carries a listing of its own captured
//! under another identity: a declared copy
//! (`docs/crawler/scheduling-and-retries.md#declared-copies`). A shop that numbers each language
//! version on its own, or a page that derives no identity and falls back to its URL hash, gives
//! every translation another identity, so no identity lookup finds the copy; only the shop's
//! declaration shows one product. A first scrape is retired as the carrier's duplicate instead of
//! captured; a captured page that names a carrier stored before it is withdrawn and retired.

use super::{
    ScrapeBatchContext, ScrapeCandidateOutcome, errored_outcome, handle_verified_removal,
    retire_as_duplicate, skipped_outcome,
};
use crate::scraper::candidate_service::{DeclaredCarrier, DeclaringPage, ScraperCandidate};
use crate::scraper::duplicate_retirement::{
    DuplicateEvidence, DuplicateRetirement, MAX_DECLARED_COPIES_PER_CARRIER,
};
use crate::scraper::same_product::{PageDeclaration, PageDeclarations};
use crate::scraper::scraper_service::domain::errors::ListingRemoval;
use crate::service::cron::scraper::url_outcome::SkipReason;
use crate::spider::classification::url_metadata::CrawlerUrlWriteOutcome;
use tracing::{debug, warn};

/// The event of a scrape whose page is a declared copy of another URL's captured listing.
const DECLARED_COPY_EVENT: &str = "crawler.product_url_declares_captured_product";

/// Retires the first scrape of `candidate` as the duplicate of the captured product URL its head
/// declares; `None` when it declares none, so the scrape goes on to capture.
pub(super) async fn retire_declared_first_scrape(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    declarations: &PageDeclarations,
) -> Option<ScrapeCandidateOutcome> {
    let page = DeclaringPage::FirstScrape {
        url: &candidate.url,
    };
    retire_declared_page(candidate, ctx, page, declarations).await
}

/// Retires `candidate`, captured under `captured_identity` and back after its removal, as the
/// duplicate of a captured product URL of another identity its head declares; `None` when it
/// declares none, so the scrape goes on to restore its listing.
pub(super) async fn retire_declared_returning_page(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    captured_identity: &str,
    declarations: &PageDeclarations,
) -> Option<ScrapeCandidateOutcome> {
    let page = DeclaringPage::Returning {
        url: &candidate.url,
        captured_identity,
    };
    retire_declared_page(candidate, ctx, page, declarations).await
}

async fn retire_declared_page(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    page: DeclaringPage<'_>,
    declarations: &PageDeclarations,
) -> Option<ScrapeCandidateOutcome> {
    let (carrier, declaration) = match declared_carrier(candidate, ctx, page, declarations).await {
        Ok(found) => found?,
        Err(error) => return Some(lookup_failed(candidate, &error)),
    };
    Some(
        retire_declared_copy(
            candidate,
            ctx,
            &carrier.url,
            Some(&carrier.source_listing_id),
            declaration,
        )
        .await,
    )
}

/// Withdraws the listing of `candidate`, captured under `captured_identity`, and retires the URL
/// when its head declares a captured product URL of another identity stored before it; `None`
/// when it declares none, so the scrape goes on to capture.
pub(super) async fn withdraw_declared_copy(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    captured_identity: &str,
    declarations: &PageDeclarations,
) -> Option<ScrapeCandidateOutcome> {
    let page = DeclaringPage::Captured {
        url: &candidate.url,
        captured_identity,
    };
    let (carrier, declaration) = match declared_carrier(candidate, ctx, page, declarations).await {
        Ok(found) => found?,
        Err(error) => return Some(lookup_failed(candidate, &error)),
    };
    log_declared_copy(
        candidate,
        Some(captured_identity),
        &carrier.url,
        Some(&carrier.source_listing_id),
        declaration,
        DeclaredCopyOutcome::Withdrawing,
    );
    ctx.claimed_identities.record_withdrawn_copy(&carrier.url);
    let removal = ListingRemoval::declared_copy(candidate.url.clone(), carrier.url, declaration);
    Some(handle_verified_removal(candidate, ctx, removal).await)
}

/// Retires the first scrape of `candidate` as the duplicate of `carrier_url`, which its head
/// names by `declaration` and which carries `carrier_identity` (`None` while that URL's capture
/// is only claimed in the batch).
pub(super) async fn retire_declared_copy(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    carrier_url: &url::Url,
    carrier_identity: Option<&str>,
    declaration: PageDeclaration,
) -> ScrapeCandidateOutcome {
    let retirement = DuplicateRetirement {
        duplicate_of: carrier_url.clone(),
        evidence: DuplicateEvidence::DeclaredCopy(declaration),
    };
    match retire_as_duplicate(candidate, ctx, &retirement).await {
        Ok(write_outcome) => {
            log_declared_copy(
                candidate,
                None,
                carrier_url,
                carrier_identity,
                declaration,
                DeclaredCopyOutcome::Retired(write_outcome),
            );
            skipped_outcome(SkipReason::DuplicateUrl)
        }
        Err(error) => {
            warn!(
                error = %error,
                listing_source_id = %candidate.listing_source_id,
                url = %candidate.url,
                "Failed to retire a product URL whose page declares another captured product URL"
            );
            errored_outcome("DuplicateRetirement")
        }
    }
}

/// The [declared carrier](DeclaredCarrier) of `page` and how its head names it, `None` when the
/// head declares no other page, none of them carries a listing, or the carrier has the most
/// declared copies it takes, counting the copies the batch is withdrawing.
async fn declared_carrier(
    candidate: &ScraperCandidate,
    ctx: &ScrapeBatchContext,
    page: DeclaringPage<'_>,
    declarations: &PageDeclarations,
) -> Result<Option<(DeclaredCarrier, PageDeclaration)>, sqlx::Error> {
    if declarations.is_empty() {
        return Ok(None);
    }
    let carrier = ctx
        .scraper_candidates
        .declared_carrier(
            &candidate.listing_source_id,
            page,
            &declarations.declared_pages(),
        )
        .await?
        .filter(|carrier| {
            let declared_copies =
                carrier.declared_copies + ctx.claimed_identities.withdrawn_copies(&carrier.url);
            let saturated = declared_copies >= MAX_DECLARED_COPIES_PER_CARRIER;
            if saturated {
                warn_declared_carrier_saturated(&candidate.url, &carrier.url, declared_copies);
            }
            !saturated
        });
    Ok(carrier.and_then(|carrier| {
        declarations
            .declaration_naming(&carrier.url)
            .map(|declaration| (carrier, declaration))
    }))
}

/// Warns that the page at `url` names `carrier`, which already has `declared_copies` declared
/// copies, the [most it takes](MAX_DECLARED_COPIES_PER_CARRIER): the page is captured instead.
pub(super) fn warn_declared_carrier_saturated(
    url: &url::Url,
    carrier: &url::Url,
    declared_copies: u64,
) {
    warn!(
        event = "crawler.product_url_declared_carrier_saturated",
        url = %url,
        carrier_url = %carrier,
        declared_copies,
        limit = MAX_DECLARED_COPIES_PER_CARRIER,
        "A product page names a product URL that already has the most declared copies one carrier takes; capturing the page"
    );
}

fn lookup_failed(candidate: &ScraperCandidate, error: &sqlx::Error) -> ScrapeCandidateOutcome {
    warn!(
        error = %error,
        listing_source_id = %candidate.listing_source_id,
        url = %candidate.url,
        "Failed to look up the captured product URL a page declares"
    );
    errored_outcome("DeclaredCarrierLookup")
}

/// What a scrape did with a declared copy.
#[derive(Debug, Clone, Copy)]
enum DeclaredCopyOutcome {
    /// The first scrape's URL was retired, or the write found the URL changed (`NoopStale`).
    Retired(CrawlerUrlWriteOutcome),
    /// The captured listing's removal was handed to the batch, whose mass-removal guard may
    /// still hold it; the URL's own outcome record says which.
    Withdrawing,
}

impl DeclaredCopyOutcome {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Retired(_) => "retired_duplicate",
            Self::Withdrawing => "withdrawing_duplicate",
        }
    }

    fn write_outcome(self) -> Option<CrawlerUrlWriteOutcome> {
        match self {
            Self::Retired(write_outcome) => Some(write_outcome),
            Self::Withdrawing => None,
        }
    }
}

/// Logs a page that is a declared copy, at DEBUG: a shop in N languages repeats it for every
/// product's N - 1 copies on their first scrape, and the retirement records keep each one.
fn log_declared_copy(
    candidate: &ScraperCandidate,
    captured_identity: Option<&str>,
    carrier_url: &url::Url,
    carrier_identity: Option<&str>,
    declaration: PageDeclaration,
    outcome: DeclaredCopyOutcome,
) {
    debug!(
        event = DECLARED_COPY_EVENT,
        listing_source_id = %candidate.listing_source_id,
        url = %candidate.url,
        captured_identity = captured_identity.unwrap_or_default(),
        carrier_url = %carrier_url,
        carrier_identity = carrier_identity.unwrap_or_default(),
        declaration = declaration.evidence().as_str(),
        outcome = outcome.as_str(),
        crawler_url_write_outcome = outcome.write_outcome().map(tracing::field::debug),
        "A product page declares another product URL of its ListingSource that carries a listing of its own"
    );
}

#[cfg(test)]
mod tests {
    use super::super::RawCaptureSuccessAction;
    use super::super::tests::{scrape_candidate, scrape_candidate_context, scrape_outcome};
    use super::*;
    use crate::scraper::candidate_service::{MockScraperCandidateService, RemovalCompletion};
    use crate::scraper::raw_input::crawler_verified_removal_input;
    use crate::scraper::scraper_service::{MockScraperService, ScrapedProduct};
    use crate::service::cron::test_support::scraper_candidate;

    /// Librairie Camille Sourget's Christmas catalogue: WPML stores each language version as its
    /// own post, so each derives its own identity, and every page names all of them (#3261).
    const GERMAN: &str = "https://www.camillesourget.com/de/ouvrages/weihnachtskatalog/";
    const ENGLISH: &str = "https://www.camillesourget.com/en/ouvrages/christmas-catalogue/";
    const FRENCH: &str = "https://www.camillesourget.com/ouvrages/catalogue-de-noel/";

    fn url(raw: &str) -> url::Url {
        url::Url::parse(raw).unwrap()
    }

    /// The head every language version of the catalogue serves, canonical to itself.
    fn catalogue_head(page: &url::Url) -> PageDeclarations {
        let html = format!(
            r#"<html><head>
            <link rel="canonical" href="{page}" />
            <link rel="alternate" href="{GERMAN}" hreflang="de" />
            <link rel="alternate" href="{ENGLISH}" hreflang="en" />
            <link rel="alternate" href="{FRENCH}" hreflang="fr" />
            </head><body></body></html>"#
        );
        PageDeclarations::of_page(page, &html)
    }

    /// A scraper whose every page derives the post id of its language version.
    fn scraping_catalogue() -> MockScraperService {
        let mut scraper_service = MockScraperService::new();
        scraper_service.expect_scrape().returning(|request| {
            let post_id = match request.url.as_str() {
                GERMAN => "33817",
                ENGLISH => "33818",
                _ => "33816",
            };
            let scraped = ScrapedProduct {
                page_declarations: catalogue_head(&request.url),
                acquired_at: time::OffsetDateTime::now_utc(),
                raw_input: crawler_verified_removal_input(&request.url)
                    .unwrap_or_else(|error| panic!("test raw input: {error}")),
                hash: "hash".to_owned(),
                schema_fingerprint: "schema".to_owned(),
                raw_input_sha256: vec![7; 32],
                effective_url: request.url.clone(),
                source_listing_id: post_id.to_owned(),
                extracted_source_listing_id: Some(post_id.to_owned()),
                title: Some("Catalogue de Noël".to_owned()),
            };
            Box::pin(async move { scrape_outcome(Ok(Some(scraped))) })
        });
        scraper_service
    }

    fn without_identity_carrier(scraper_candidates: &mut MockScraperCandidateService) {
        scraper_candidates
            .expect_identity_carrier()
            .returning(|_, _, _| Box::pin(async { Ok(None) }));
    }

    /// Answers `carrier` for every declared-carrier lookup of a page declaring `GERMAN`.
    fn declaring(scraper_candidates: &mut MockScraperCandidateService, carrier: Option<&str>) {
        declaring_with_copies(scraper_candidates, carrier, 0);
    }

    /// Answers `carrier`, with `declared_copies` copies retired so far, for every
    /// declared-carrier lookup of a page declaring `GERMAN`.
    fn declaring_with_copies(
        scraper_candidates: &mut MockScraperCandidateService,
        carrier: Option<&str>,
        declared_copies: u64,
    ) {
        let carrier = carrier.map(|carrier| DeclaredCarrier {
            url: url(carrier),
            source_listing_id: "33817".to_owned(),
            declared_copies,
        });
        scraper_candidates
            .expect_declared_carrier()
            .withf(|_, _, declared| declared.contains(&url(GERMAN)))
            .returning(move |_, _, _| {
                let carrier = carrier.clone();
                Box::pin(async move { Ok(carrier) })
            });
    }

    fn expect_retired_as_translation_of(
        scraper_candidates: &mut MockScraperCandidateService,
        retired: &'static str,
        carrier: &'static str,
    ) {
        let expected = DuplicateRetirement {
            duplicate_of: url(carrier),
            evidence: DuplicateEvidence::DeclaredCopy(PageDeclaration::LanguageAlternate),
        };
        scraper_candidates
            .expect_retire_as_duplicate()
            .once()
            .withf(move |_, url, retirement, expected_capture| {
                url.as_str() == retired && *retirement == expected && expected_capture.is_none()
            })
            .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
    }

    fn captured_identity(outcome: &ScrapeCandidateOutcome) -> &str {
        match &outcome.capture.as_ref().expect("a capture").on_success {
            RawCaptureSuccessAction::MarkScraped(meta) => meta.source_listing_id.as_str(),
            RawCaptureSuccessAction::MarkRemoved(_) => panic!("a product capture"),
        }
    }

    mod first_scrape {
        use super::*;

        #[tokio::test]
        async fn should_retire_a_translation_whose_page_names_a_captured_translation() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            without_identity_carrier(&mut scraper_candidates);
            declaring(&mut scraper_candidates, Some(GERMAN));
            expect_retired_as_translation_of(&mut scraper_candidates, ENGLISH, GERMAN);
            scraper_candidates.expect_mark_as_scraped().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome =
                scrape_candidate(scraper_candidate("ListingSource", url(ENGLISH)), &ctx).await;

            assert!(outcome.capture.is_none(), "the copy starts no listing");
            assert!(outcome.skipped && !outcome.errored);
        }

        #[tokio::test]
        async fn should_capture_a_page_whose_declared_pages_carry_no_listing() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            without_identity_carrier(&mut scraper_candidates);
            declaring(&mut scraper_candidates, None);
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome =
                scrape_candidate(scraper_candidate("ListingSource", url(GERMAN)), &ctx).await;

            assert_eq!(captured_identity(&outcome), "33817");
        }

        /// The sitemap lists every language version, so one batch scrapes them side by side
        /// before any capture is stored: the batch's claim retires every version after the first.
        #[tokio::test]
        async fn should_retire_a_translation_of_a_page_the_batch_captured_first() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            without_identity_carrier(&mut scraper_candidates);
            scraper_candidates
                .expect_declared_carrier()
                .times(2)
                .returning(|_, _, _| Box::pin(async { Ok(None) }));
            expect_retired_as_translation_of(&mut scraper_candidates, ENGLISH, GERMAN);
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let german =
                scrape_candidate(scraper_candidate("ListingSource", url(GERMAN)), &ctx).await;
            let english =
                scrape_candidate(scraper_candidate("ListingSource", url(ENGLISH)), &ctx).await;

            assert_eq!(captured_identity(&german), "33817");
            assert!(english.capture.is_none());
            assert!(english.skipped && !english.errored);
        }

        /// A head that names one product on every page, such as a theme's broken canonical
        /// link, must not retire every product the shop shows: past the limit the page is
        /// captured as before the rule.
        #[tokio::test]
        async fn should_capture_a_page_whose_declared_carrier_has_the_most_copies_it_takes() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            without_identity_carrier(&mut scraper_candidates);
            declaring_with_copies(
                &mut scraper_candidates,
                Some(GERMAN),
                MAX_DECLARED_COPIES_PER_CARRIER,
            );
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome =
                scrape_candidate(scraper_candidate("ListingSource", url(ENGLISH)), &ctx).await;

            assert_eq!(captured_identity(&outcome), "33818");
        }

        #[tokio::test]
        async fn should_capture_nothing_when_the_declared_carrier_lookup_fails() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            without_identity_carrier(&mut scraper_candidates);
            scraper_candidates
                .expect_declared_carrier()
                .returning(|_, _, _| Box::pin(async { Err(sqlx::Error::PoolTimedOut) }));
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome =
                scrape_candidate(scraper_candidate("ListingSource", url(ENGLISH)), &ctx).await;

            assert!(outcome.capture.is_none());
            assert!(outcome.errored);
        }
    }

    mod captured {
        use super::*;

        fn captured_english() -> ScraperCandidate {
            let mut candidate = scraper_candidate("ListingSource", url(ENGLISH));
            candidate.last_source_listing_id = Some("33818".to_owned());
            candidate.last_extracted_source_listing_id = Some("33818".to_owned());
            candidate.last_captured_title = Some("Catalogue de Noël".to_owned());
            candidate.last_captured_raw_input_sha256 = Some(vec![3; 32]);
            candidate
        }

        /// The English and German versions were both captured before #3261: the later one
        /// withdraws its listing and is retired in the write that records the removal.
        #[tokio::test]
        async fn should_withdraw_and_retire_a_captured_translation_of_an_earlier_page() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            scraper_candidates
                .expect_declared_carrier()
                .once()
                .withf(|_, page, _| {
                    *page
                        == DeclaringPage::Captured {
                            url: &url(ENGLISH),
                            captured_identity: "33818",
                        }
                })
                .returning(|_, _, _| {
                    Box::pin(async {
                        Ok(Some(DeclaredCarrier {
                            url: url(GERMAN),
                            source_listing_id: "33817".to_owned(),
                            declared_copies: 0,
                        }))
                    })
                });
            scraper_candidates
                .expect_forget_capture_before_removal()
                .once()
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates.expect_retire_as_duplicate().never();
            scraper_candidates.expect_mark_as_scraped().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome = scrape_candidate(captured_english(), &ctx).await;

            let request = outcome.capture.expect("the listing is withdrawn");
            let RawCaptureSuccessAction::MarkRemoved(RemovalCompletion {
                url: removed,
                retired_as_duplicate,
                ..
            }) = request.on_success
            else {
                panic!("a removal");
            };
            assert_eq!(removed, url(ENGLISH));
            assert_eq!(
                retired_as_duplicate,
                Some(DuplicateRetirement {
                    duplicate_of: url(GERMAN),
                    evidence: DuplicateEvidence::DeclaredCopy(PageDeclaration::LanguageAlternate),
                })
            );
        }

        /// A language version whose listing was withdrawn as a declared copy, put back after
        /// its carrier went: its last capture is its verified removal.
        fn withdrawn(page: &str, identity: &str) -> ScraperCandidate {
            let mut candidate = scraper_candidate("ListingSource", url(page));
            let removal = crawler_verified_removal_input(&candidate.url)
                .and_then(|input| input.hash())
                .unwrap_or_else(|error| panic!("test removal hash: {error}"));
            candidate.last_source_listing_id = Some(identity.to_owned());
            candidate.last_extracted_source_listing_id = Some(identity.to_owned());
            candidate.last_captured_raw_input_sha256 = Some(removal.as_bytes().to_vec());
            candidate
        }

        /// The shop deleted the German version, so the pass put back its English and French
        /// copies, whose listings were withdrawn: one batch scrapes them side by side, and only
        /// the first starts its listing again; the second is retired as its declared copy,
        /// fenced on its removal, instead of restoring a duplicate listing.
        #[tokio::test]
        async fn should_capture_only_the_first_of_the_translations_returning_after_their_withdrawal()
         {
            let mut scraper_candidates = MockScraperCandidateService::new();
            declaring(&mut scraper_candidates, None);
            let french = withdrawn(FRENCH, "33816");
            let french_removal = french.last_captured_raw_input_sha256.clone();
            let expected = DuplicateRetirement {
                duplicate_of: url(ENGLISH),
                evidence: DuplicateEvidence::DeclaredCopy(PageDeclaration::LanguageAlternate),
            };
            scraper_candidates
                .expect_retire_as_duplicate()
                .once()
                .withf(move |_, retired, retirement, expected_capture| {
                    retired.as_str() == FRENCH
                        && *retirement == expected
                        && *expected_capture == french_removal.as_deref()
                })
                .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let english = scrape_candidate(withdrawn(ENGLISH, "33818"), &ctx).await;
            let french = scrape_candidate(french, &ctx).await;

            assert_eq!(captured_identity(&english), "33818");
            assert!(french.capture.is_none(), "no duplicate listing returns");
            assert!(french.skipped && !french.errored);
        }

        /// The German version carried the product, went, and the English one was put back and
        /// carries it now. When the German page returns it has no listing left to keep: it is
        /// judged as a first scrape and retired as the copy of the English URL, so the product
        /// keeps one listing, though the English URL was stored after it.
        #[tokio::test]
        async fn should_retire_a_page_returning_after_its_removal_as_the_copy_of_its_successor() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            let german = withdrawn(GERMAN, "33817");
            let removal = german.last_captured_raw_input_sha256.clone();
            scraper_candidates
                .expect_declared_carrier()
                .once()
                .withf(|_, page, declared| {
                    *page
                        == DeclaringPage::Returning {
                            url: &url(GERMAN),
                            captured_identity: "33817",
                        }
                        && declared.contains(&url(ENGLISH))
                })
                .returning(|_, _, _| {
                    Box::pin(async {
                        Ok(Some(DeclaredCarrier {
                            url: url(ENGLISH),
                            source_listing_id: "33818".to_owned(),
                            declared_copies: 0,
                        }))
                    })
                });
            let expected = DuplicateRetirement {
                duplicate_of: url(ENGLISH),
                evidence: DuplicateEvidence::DeclaredCopy(PageDeclaration::LanguageAlternate),
            };
            scraper_candidates
                .expect_retire_as_duplicate()
                .once()
                .withf(move |_, retired, retirement, expected_capture| {
                    retired.as_str() == GERMAN
                        && *retirement == expected
                        && *expected_capture == removal.as_deref()
                })
                .returning(|_, _, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome = scrape_candidate(german, &ctx).await;

            assert!(outcome.capture.is_none(), "no second listing starts");
            assert!(outcome.skipped && !outcome.errored);
        }

        /// A captured page that shows a product keeps capturing beside a translation the batch
        /// captured first: retiring it would strand its live listing, which only the stored
        /// order of the two decides.
        #[tokio::test]
        async fn should_keep_capturing_a_live_translation_beside_one_the_batch_captured_first() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            declaring(&mut scraper_candidates, None);
            scraper_candidates.expect_retire_as_duplicate().never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let returning = scrape_candidate(withdrawn(FRENCH, "33816"), &ctx).await;
            let live = scrape_candidate(captured_english(), &ctx).await;

            assert_eq!(captured_identity(&returning), "33816");
            assert_eq!(captured_identity(&live), "33818");
        }

        /// Past the limit a captured page keeps its listing too, so a broken head that names
        /// one product everywhere withdraws no more than the limit's worth of listings.
        #[tokio::test]
        async fn should_keep_capturing_a_translation_whose_declared_carrier_is_saturated() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            declaring_with_copies(
                &mut scraper_candidates,
                Some(GERMAN),
                MAX_DECLARED_COPIES_PER_CARRIER,
            );
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome = scrape_candidate(captured_english(), &ctx).await;

            assert_eq!(captured_identity(&outcome), "33818");
        }

        /// A captured copy's retirement is stored only once the batch settles its removal, so
        /// the limit counts the copies the batch is withdrawing: a broken head on a whole batch
        /// of captured pages withdraws no more than the limit's worth of listings.
        #[tokio::test]
        async fn should_count_the_copies_the_batch_is_withdrawing_towards_the_limit() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            declaring(&mut scraper_candidates, Some(GERMAN));
            scraper_candidates
                .expect_forget_capture_before_removal()
                .times(MAX_DECLARED_COPIES_PER_CARRIER as usize)
                .returning(|_, _, _| Box::pin(async { Ok(CrawlerUrlWriteOutcome::Applied) }));
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());
            let page = |index: u64| {
                let mut candidate = captured_english();
                candidate.url = url(&format!("{FRENCH}?copy={index}"));
                candidate.last_source_listing_id = Some("33816".to_owned());
                candidate.last_extracted_source_listing_id = Some("33816".to_owned());
                candidate
            };

            for index in 0..MAX_DECLARED_COPIES_PER_CARRIER {
                let outcome = scrape_candidate(page(index), &ctx).await;
                assert!(
                    matches!(
                        outcome.capture.map(|request| request.on_success),
                        Some(RawCaptureSuccessAction::MarkRemoved(_))
                    ),
                    "copy {index} is withdrawn"
                );
            }
            let outcome = scrape_candidate(page(MAX_DECLARED_COPIES_PER_CARRIER), &ctx).await;

            assert_eq!(captured_identity(&outcome), "33816");
        }

        #[tokio::test]
        async fn should_keep_capturing_a_translation_no_earlier_page_carries() {
            let mut scraper_candidates = MockScraperCandidateService::new();
            declaring(&mut scraper_candidates, None);
            scraper_candidates
                .expect_forget_capture_before_removal()
                .never();
            let ctx = scrape_candidate_context(scraper_candidates, scraping_catalogue());

            let outcome = scrape_candidate(captured_english(), &ctx).await;

            assert_eq!(captured_identity(&outcome), "33818");
        }
    }
}
