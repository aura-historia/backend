use crate::review::model::{PAGE_ROLE_TRIGGERING_GENERATION_PAGE, SchemaReviewPageInput};
use crate::scraper::css_selector::product_schema::{
    ListingSourceProductSchema, ProductCssSelectorSchema,
};
use crate::scraper::plausibility::{PageTitleSlots, PlausibilityFindings};
use crate::scraper::scraper_service::domain::errors::{
    RemovalEvidence, RemovalEvidenceKind, ScraperError,
};
use crate::scraper::scraper_service::extraction::schema_review_gate::{
    GeneratedSchemaReviewOutcome, GenerationPages,
};
use crate::scraper::scraper_service::image_validation::filter_valid_image_urls;
use crate::scraper::scraper_service::pipeline::cached_schema_selection::SelectedSchemaCandidate;
use crate::scraper::scraper_service::pipeline::empty_document::{EmptyDocument, empty_document};
use crate::scraper::scraper_service::pipeline::placeholder_page::is_placeholder_page;
use crate::scraper::scraper_service::pipeline::scrape_product::FetchedPage;
use crate::scraper::scraper_service::service::ScraperServiceImpl;
use crate::spider::classification::product_url_pattern::ProductUrlPattern;
use crate::spider::utils::url::CrawledUrl;
use listing_source_core::ListingSourceId;
use serde_json::json;
use std::collections::HashMap;
use tracing::debug;
use url::Url;

pub(crate) struct FreshSchemaGenerationContext<'a> {
    pub(crate) listing_source_id: &'a ListingSourceId,
    pub(crate) domain: &'a str,
    /// The crawler URL the scrape requested, which differs from `url` after a redirect that
    /// moved the page.
    pub(crate) requested_url: &'a Url,
    pub(crate) url: &'a Url,
    pub(crate) html: &'a str,
    pub(crate) existing_schemas: &'a [ProductCssSelectorSchema],
    pub(crate) expected_last_captured_raw_input_sha256: Option<&'a [u8]>,
    /// The identity the requested URL's listing was captured under, `None` before its first
    /// capture and for a listing captured under its URL hash, which keeps it whatever a rule
    /// reads: a generated schema that derives another one from the page is not auto-approved.
    pub(crate) compared_identity: Option<&'a str>,
}

impl ScraperServiceImpl {
    /// Makes a page that failed every cached schema wait instead of authoring a schema: a page
    /// whose manual review was rejected while it was scraped is classified as other, and
    /// otherwise the page joins a pending product-schema review. Returns `Ok` when the page may
    /// author a fresh schema.
    pub(crate) async fn wait_instead_of_authoring(
        &self,
        ctx: &FreshSchemaGenerationContext<'_>,
    ) -> Result<(), ScraperError> {
        self.skip_rejected_page(
            ctx.listing_source_id,
            ctx.requested_url,
            ctx.url,
            ctx.expected_last_captured_raw_input_sha256,
        )
        .await?;
        match self
            .join_pending_product_schema_review(ctx.listing_source_id, ctx.url, ctx.html)
            .await?
        {
            Some(review_id) => Err(ScraperError::PendingSchemaReview {
                url: ctx.url.clone(),
                review_id,
            }),
            None => Ok(()),
        }
    }

    /// Keeps a page that is no product page out of schema authoring, so it opens, joins and waits
    /// on no product-schema review and costs no LLM call.
    ///
    /// - A URL whose listing was never captured and that the live product URL pattern no longer
    ///   takes is classified as other and fails as no product page: its stored class predates the
    ///   pattern, such as one a crawl that began under an earlier pattern stored after a narrowing
    ///   was approved.
    /// - So is one the pattern of the ListingSource's pending narrowing review would no longer
    ///   take, so the non-product pages the narrowing is about open no further review while it is
    ///   decided. Should the narrowing be rejected, the next crawl stores the URL as a product
    ///   URL again.
    /// - An [empty document](empty_document) of a URL whose listing was never captured is
    ///   classified the same way, and the verdict keeps it other through crawls for a while
    ///   ([`ScraperCandidateService::rule_no_product_page`](crate::scraper::candidate_service::ScraperCandidateService::rule_no_product_page)).
    /// - A captured listing whose page only navigates to the homepage is removed, as a redirect to
    ///   the homepage removes it (`RedirectToHomepage`). One whose page is blank is never withdrawn
    ///   on it, since a shop's passing fault answers one too, and fails as
    ///   [`ScraperError::EmptyDocument`], so the listing stays and the page is scraped again at
    ///   its interval.
    ///
    /// A captured listing the live pattern no longer takes goes on to authoring: its class is
    /// left to the crawl and to approvals, which never drop a captured listing on their own.
    /// `Ok` for any other page.
    pub(crate) async fn keep_non_product_page_out_of_authoring(
        &self,
        page: FetchedPage<'_>,
    ) -> Result<(), ScraperError> {
        let captured = page.captured_identity.is_some()
            || page.expected_last_captured_raw_input_sha256.is_some();
        if !captured {
            let takes = |pattern: &ProductUrlPattern| {
                CrawledUrl::new(page.requested_url.clone()).matches_pattern(pattern)
            };
            if page
                .product_url_pattern
                .is_some_and(|pattern| !takes(pattern))
            {
                return Err(self
                    .not_product_page(
                        page,
                        "the live URL pattern no longer takes the URL, stored as a product URL under an earlier one",
                    )
                    .await);
            }
            if self
                .pending_narrowed_url_pattern(page.listing_source_id)
                .await?
                .is_some_and(|narrowed| !takes(&narrowed))
            {
                return Err(self
                    .not_product_page(
                        page,
                        "the pending narrowing of the URL pattern no longer takes the URL",
                    )
                    .await);
            }
        }
        let Some(empty) = empty_document(page.html) else {
            return Ok(());
        };
        if !captured {
            self.rule_no_product_page_best_effort(page.listing_source_id, page.requested_url)
                .await;
            return Err(ScraperError::NotProductPage {
                url: page.requested_url.clone(),
                details: "the page is an empty document: no title, text or other content"
                    .to_owned(),
            });
        }
        Err(match empty {
            EmptyDocument::Blank => ScraperError::EmptyDocument {
                url: page.requested_url.clone(),
            },
            EmptyDocument::NavigatesToHomepage => homepage_navigation_removal(page),
        })
    }

    /// Keeps a [placeholder page](is_placeholder_page) of the template the cached `schemas`
    /// describe out of schema authoring, as an empty document is kept out: a never-captured URL is
    /// classified other with an expiring verdict and the scrape fails as no product page; a
    /// captured listing, whose page the shop blanked once the item was gone, is withdrawn as
    /// removed ([`placeholder_page_removal`]). `Ok` for any other page.
    pub(crate) async fn keep_placeholder_page_out_of_authoring(
        &self,
        page: FetchedPage<'_>,
        schemas: &[ProductCssSelectorSchema],
    ) -> Result<(), ScraperError> {
        let captured = page.captured_identity.is_some()
            || page.expected_last_captured_raw_input_sha256.is_some();
        if !is_placeholder_page(page.html, page.url, schemas) {
            return Ok(());
        }
        if captured {
            return Err(placeholder_page_removal(page));
        }
        self.rule_no_product_page_best_effort(page.listing_source_id, page.requested_url)
            .await;
        Err(ScraperError::NotProductPage {
            url: page.requested_url.clone(),
            details: "the page is a placeholder of the product template: the title the cached \
                      schemas read is empty and no price, availability or product markup shows"
                .to_owned(),
        })
    }

    /// Classifies the URL `page` requested as other and answers its scrape's failure as no product
    /// page for `details`. The requested row, not a redirect target's, as for a rejected page, so
    /// the requested URL is not fetched again every pass.
    async fn not_product_page(&self, page: FetchedPage<'_>, details: &str) -> ScraperError {
        self.mark_url_other_best_effort(
            page.listing_source_id,
            page.requested_url,
            page.expected_last_captured_raw_input_sha256,
        )
        .await;
        ScraperError::NotProductPage {
            url: page.requested_url.clone(),
            details: details.to_owned(),
        }
    }

    /// The ListingSource's live product schemas when they differ from `read`. Only an approved
    /// review changes them while a page is scraped, so without a review gate they never differ.
    pub(crate) async fn product_schemas_changed_since(
        &self,
        listing_source_id: &ListingSourceId,
        read: &[ProductCssSelectorSchema],
    ) -> Result<Option<ListingSourceProductSchema>, ScraperError> {
        if self.review_repository.is_none() {
            return Ok(None);
        }
        let live = self
            .schema_service
            .find_product_schema(listing_source_id)
            .await?;
        Ok(live.filter(|live| live.product_schemas != read))
    }

    /// Authors a fresh schema for a page that failed every cached schema: opens a manual review in
    /// manual mode, otherwise generates one with the LLM. The caller has already let the page
    /// [wait](Self::wait_instead_of_authoring) where it must.
    #[tracing::instrument(
        skip(self, ctx),
        fields(
            listing_source_id = %ctx.listing_source_id,
            domain = ctx.domain,
            url = %ctx.url,
            schema_count = ctx.existing_schemas.len()
        )
    )]
    pub(crate) async fn generate_fresh_schema_for_page(
        &self,
        ctx: FreshSchemaGenerationContext<'_>,
    ) -> Result<SelectedSchemaCandidate, ScraperError> {
        if let Some(review_repository) = self.manual_schema_review_repository() {
            return Err(self
                .open_manual_schema_review(
                    review_repository,
                    ctx.listing_source_id,
                    ctx.url,
                    ctx.existing_schemas,
                    vec![triggering_page(&ctx)],
                )
                .await);
        }

        let (generated_schema, reapplied, evaluation) =
            self.generate_single_schema_for_page(&ctx).await?;

        let titles = PageTitleSlots::of(&scraper::Html::parse_document(ctx.html));
        let findings = PlausibilityFindings::of(&reapplied, &titles);
        if findings.rejects_candidate() {
            return Err(ScraperError::FreshSchemaImplausible {
                url: ctx.url.clone(),
                findings,
            });
        }
        let validated_image_urls =
            filter_valid_image_urls(reapplied.images.clone(), ctx.url, &*self.image_validator)
                .await;

        let mut persisted_schemas = ctx.existing_schemas.to_vec();
        persisted_schemas.push(generated_schema.clone());
        let pages = vec![triggering_page(&ctx)];
        // A redirected page is judged by its own identity, as its capture is.
        let captured_identities: HashMap<String, String> = ctx
            .compared_identity
            .filter(|_| ctx.url == ctx.requested_url)
            .map(|identity| (ctx.url.to_string(), identity.to_owned()))
            .into_iter()
            .collect();
        match self
            .handle_generated_schema_review(
                ctx.listing_source_id,
                "fresh_schema_generation",
                persisted_schemas,
                evaluation,
                GenerationPages {
                    pages,
                    captured_identities,
                },
                json!({ "schema_applied": true, "fresh_generation": true }),
            )
            .await?
        {
            GeneratedSchemaReviewOutcome::Persisted(_) => {
                debug!(
                    domain = ctx.domain,
                    url = %ctx.url,
                    plausibility_findings = %findings,
                    "Freshly generated schema produced a plausible product"
                );
                Ok(SelectedSchemaCandidate {
                    raw: reapplied,
                    validated_image_urls,
                    schema: generated_schema,
                    fresh_schema: true,
                    cached_schema_index: None,
                    score: None,
                })
            }
            GeneratedSchemaReviewOutcome::PendingReview(review_id) => {
                Err(ScraperError::PendingSchemaReview {
                    url: ctx.url.clone(),
                    review_id,
                })
            }
        }
    }
}

/// The removal of a captured listing whose page only navigates to the shop's homepage: the
/// evidence of a redirect to the homepage, which the page's script performs instead of the shop's
/// server (`docs/crawler/networking.md#redirect-removal-evidence`).
fn homepage_navigation_removal(page: FetchedPage<'_>) -> ScraperError {
    let homepage = page.url.join("/").unwrap_or_else(|_| page.url.clone());
    ScraperError::product_listing_removed(
        page.requested_url.clone(),
        format!(
            "the page's only script navigates to the homepage, as a redirect to it answers a removed product: original={}, homepage={homepage}",
            page.requested_url
        ),
        RemovalEvidence::page(
            RemovalEvidenceKind::RedirectToHomepage,
            homepage,
            Some(page.status),
        ),
        Vec::new(),
    )
}

/// The removal of a captured listing whose page became a placeholder of the product template: a
/// shop that keeps the template at the product's URL with its title, price and availability
/// blanked shows the item is gone, as tresor-am-roemer.com does for sold items (#3168). The
/// scrape batch's mass-removal guard holds the removals back when most of its pages turn into
/// placeholders at once.
fn placeholder_page_removal(page: FetchedPage<'_>) -> ScraperError {
    ScraperError::product_listing_removed(
        page.requested_url.clone(),
        format!(
            "the page became a placeholder of the product template: the title the cached schemas \
             read is empty and no price, availability or product markup shows: original={}",
            page.requested_url
        ),
        RemovalEvidence::page(
            RemovalEvidenceKind::PlaceholderPage,
            page.url.clone(),
            Some(page.status),
        ),
        Vec::new(),
    )
}

/// The page whose cached schemas were exhausted, as review evidence.
fn triggering_page(ctx: &FreshSchemaGenerationContext<'_>) -> SchemaReviewPageInput {
    SchemaReviewPageInput {
        url: ctx.url.to_string(),
        role: PAGE_ROLE_TRIGGERING_GENERATION_PAGE.to_string(),
        raw_html: ctx.html.to_string(),
    }
}
