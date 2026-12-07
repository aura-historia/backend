//! The captured-identity sample of a live schema matrix: a bounded sample of the ListingSource's
//! product URLs whose listings were captured, outside the review pages, fetched live with the
//! review pages and evaluated with the schemas approval would make live. A candidate that derives
//! another identity from such a page than the one its listing was captured under would leave the
//! URL in `SourceListingIdConflict` once approved, which the review's own pages, usually never
//! captured, cannot show. The [approval guard](crate::review::approval_guard) refuses it; the
//! contract is in `docs/crawler/extraction-and-review.md` (approval guard). The sample also shows
//! the title the ListingSource's live schemas and the candidate would capture from each page, so a
//! candidate that adds or drops text on titles already captured shows before approval; that
//! blocks nothing, since a title may rightly improve. A listing captured under the URL-hash
//! fallback, while its page showed no identity, contradicts no identity rule, since no rule can
//! derive the hash: the sample names such a listing the candidate reads one identity from now, and
//! the guard lets it pass. The listing keeps its captured identity at runtime.

use crate::scraper::css_selector::product_schema::{
    ProductCssSelectorSchema, RawExtractedProduct, SchemaExtraction,
};
use crate::scraper::css_selector::removed_page_schema::{
    RemovedPageSchema, RemovedPageVerdict, match_removed_page, removed_page_verdict,
};
use crate::scraper::plausibility::{
    PageTitleSlots, PlausibilityFindings, capturable_identity, is_link_or_path_identity,
};
use crate::scraper::raw_input::is_captured_under_url_hash;
use crate::scraper::scraper_service::rank_applicable_schemas;
use scraper::Html;
use serde::{Deserialize, Serialize};
use url::Url;

/// How many captured product URLs a live matrix samples. Each is fetched at the shop's pacing
/// next to the review pages, so the sample stays small; a refresh draws a new one.
pub(crate) const CAPTURED_IDENTITY_SAMPLE_SIZE: i64 = 5;

/// A product URL of the review's ListingSource and the identity its listing was captured under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedProductUrl {
    pub url: Url,
    pub captured_identity: String,
    /// The listing was captured under the hash of its URL, the fallback of a page that showed no
    /// identity, rather than under an identity its page showed.
    pub captured_under_url_hash: bool,
}

impl CapturedProductUrl {
    /// A stored product URL whose listing was captured under `captured_identity`, recognising the
    /// URL-hash fallback of `source_record_key`, the URL's raw-stream key the capture hashed, or
    /// of the URL itself.
    pub(crate) fn stored(url: Url, captured_identity: String, source_record_key: &str) -> Self {
        let captured_under_url_hash =
            is_captured_under_url_hash(&captured_identity, source_record_key, url.as_str());
        Self {
            url,
            captured_identity,
            captured_under_url_hash,
        }
    }

    /// The identity a schema's identity rule is compared with on this page: the captured one,
    /// `None` for a listing captured under its URL hash, which no rule can derive and which the
    /// listing keeps whatever a rule reads from its page now.
    pub(crate) fn comparable_identity(&self) -> Option<&str> {
        (!self.captured_under_url_hash).then_some(self.captured_identity.as_str())
    }
}

/// A sampled captured product URL as the shop served it: its HTML, or `None` when the fetch
/// failed.
#[derive(Debug, Clone)]
pub struct SampledCapturedPage {
    pub page: CapturedProductUrl,
    pub html: Option<String>,
}

/// What the schemas approval would make live, and the live ones, derive from each sampled
/// captured product URL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedIdentitySample {
    pub pages: Vec<CapturedIdentityPage>,
}

/// One sampled captured product URL and what the schemas derive from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedIdentityPage {
    pub url: String,
    pub captured_identity: String,
    /// The listing was captured under the URL-hash fallback ([`CapturedProductUrl`]); `false` in
    /// a sample stored before, which therefore keeps refusing an identity read from such a page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub captured_under_url_hash: bool,
    #[serde(flatten)]
    pub outcome: CapturedIdentityOutcome,
    /// The title the ListingSource's live schemas would capture from the page: that of the
    /// extraction runtime selection ranks first, as far as it ranks offline
    /// ([`rank_applicable_schemas`]). `None` when the page was not fetched, no live schema applies
    /// or the selected one extracts no title, and in a sample stored before the titles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_title: Option<String>,
    /// The same of the schemas approval would make live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_title: Option<String>,
    /// The fields the extraction the live schemas would capture from the page fills; `None` when
    /// the page was not fetched or no live schema applies, and in a sample stored before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_fields: Option<CapturedFields>,
    /// The same of the schemas approval would make live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_fields: Option<CapturedFields>,
    /// Whether the removed-page templates approval would make live capture the page as removed,
    /// as the scraper's removal guard weighs them against the candidate's extractions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub candidate_removes: bool,
}

/// Which product fields an extraction fills.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedFields {
    pub title: bool,
    pub price: bool,
    pub state: bool,
    pub images: bool,
}

impl CapturedFields {
    fn of(raw: &RawExtractedProduct) -> Self {
        let filled =
            |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
        Self {
            title: raw.title().is_some_and(|title| !title.trim().is_empty()),
            price: filled(&raw.price),
            state: filled(&raw.state),
            images: !raw.images.is_empty(),
        }
    }

    /// The fields `self` fills that `other` leaves empty, by name.
    fn missing_in(self, other: Self) -> Vec<&'static str> {
        [
            ("title", self.title, other.title),
            ("price", self.price, other.price),
            ("state", self.state, other.state),
            ("images", self.images, other.images),
        ]
        .into_iter()
        .filter(|(_, here, there)| *here && !*there)
        .map(|(name, _, _)| name)
        .collect()
    }
}

/// What approving the candidate would lose on a captured page the live schemas extract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CapturedPageLoss {
    /// No schema approval would make live extracts the page: its listing would stop updating and
    /// the page would open the next review.
    Page,
    /// The candidate extracts the page but leaves these fields empty, which the live schemas fill.
    Fields(Vec<&'static str>),
}

impl CapturedIdentityPage {
    /// The identity the schemas approval would make live read from a page whose listing was
    /// captured under the URL-hash fallback, all of them the same one. No rule can derive the
    /// hash, so this contradicts no identity rule; the listing keeps its captured identity at
    /// runtime, as every captured URL does, and only listings captured from then on take the
    /// identity their page shows. `None` for any other outcome, and when the schemas read several
    /// identities, which contradict each other.
    pub(crate) fn identity_read_from_url_hash_listing(&self) -> Option<&str> {
        match &self.outcome {
            CapturedIdentityOutcome::Differs { identities }
                if self.captured_under_url_hash && identities.len() == 1 =>
            {
                identities.first().map(String::as_str)
            }
            _ => None,
        }
    }

    /// Whether the candidate would capture another title from the page than the live schemas,
    /// which capture one: approving it adds or drops text on a captured title, or loses it.
    pub(crate) fn title_changes(&self) -> bool {
        self.live_title.is_some() && self.live_title != self.candidate_title
    }

    /// What approving the candidate would lose on this page, `None` when it keeps everything the
    /// live schemas extract, when the live schemas extract nothing from it, or when the candidate's
    /// removed-page templates capture it as removed, as for a sold page a repair now recognizes.
    pub(crate) fn loss(&self) -> Option<CapturedPageLoss> {
        if self.candidate_removes {
            return None;
        }
        let live = self.live_fields?;
        let Some(candidate) = self.candidate_fields else {
            return Some(CapturedPageLoss::Page);
        };
        let lost = live.missing_in(candidate);
        (!lost.is_empty()).then_some(CapturedPageLoss::Fields(lost))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CapturedIdentityOutcome {
    /// Every schema runtime selection would use for the page derives the captured identity.
    Agrees,
    /// Schemas runtime selection would use for the page derive these other identities, distinct
    /// and in schema order.
    Differs { identities: Vec<String> },
    /// No schema derives an identity from the page, such as a product page the shop removed
    /// since; it shows nothing about the identity rule.
    NoIdentity,
    /// The page could not be fetched.
    NotFetched,
}

impl CapturedIdentitySample {
    /// Evaluates `schemas` and `removed_page_schemas`, the ones approval would make live, and the
    /// ListingSource's `live_schemas` on each sampled page. An extraction a rejecting
    /// plausibility finding withdraws is left out, as runtime selection never captures it.
    pub(crate) fn evaluate(
        schemas: &[ProductCssSelectorSchema],
        removed_page_schemas: &[RemovedPageSchema],
        live_schemas: &[ProductCssSelectorSchema],
        pages: &[SampledCapturedPage],
    ) -> Self {
        Self {
            pages: pages
                .iter()
                .map(|sampled| evaluate_page(schemas, removed_page_schemas, live_schemas, sampled))
                .collect(),
        }
    }

    /// The sampled pages from which a schema derives another identity than the captured one,
    /// other than [URL-hash listings](CapturedIdentityPage::identity_read_from_url_hash_listing).
    pub(crate) fn differing_pages(&self) -> Vec<CapturedIdentityPage> {
        self.pages
            .iter()
            .filter(|page| {
                matches!(page.outcome, CapturedIdentityOutcome::Differs { .. })
                    && page.identity_read_from_url_hash_listing().is_none()
            })
            .cloned()
            .collect()
    }

    /// The sampled pages whose listing was captured under its URL hash and from which the
    /// candidate reads one identity, each with that identity
    /// ([`CapturedIdentityPage::identity_read_from_url_hash_listing`]).
    pub(crate) fn url_hash_listings(&self) -> impl Iterator<Item = (&CapturedIdentityPage, &str)> {
        self.pages.iter().filter_map(|page| {
            page.identity_read_from_url_hash_listing()
                .map(|identity| (page, identity))
        })
    }

    /// The sampled pages from which the candidate would capture another title than the live schemas
    /// ([`CapturedIdentityPage::title_changes`]).
    pub(crate) fn title_changes(&self) -> impl Iterator<Item = &CapturedIdentityPage> {
        self.pages.iter().filter(|page| page.title_changes())
    }

    /// The sampled pages and what approving the candidate would lose on each
    /// ([`CapturedIdentityPage::loss`]).
    pub(crate) fn losses(&self) -> impl Iterator<Item = (&CapturedIdentityPage, CapturedPageLoss)> {
        self.pages
            .iter()
            .filter_map(|page| page.loss().map(|loss| (page, loss)))
    }

    /// Whether the sample holds pages but none of them could be fetched, so it shows nothing.
    pub(crate) fn fetched_none(&self) -> bool {
        !self.pages.is_empty()
            && self
                .pages
                .iter()
                .all(|page| page.outcome == CapturedIdentityOutcome::NotFetched)
    }

    /// Whether the candidate keeps URL identities the ListingSource's listings were captured
    /// under: every sampled listing was captured under a URL or path, and the schemas derive the
    /// same from at least one of them. Only then may an approval keep an identity that is a URL:
    /// such listings cannot move to another identity, while a source without them must not start
    /// using one. A sampled listing captured under a code shows a source whose identity an
    /// approval switched to the page URL after capture, whose code listings stay in conflict
    /// under a URL rule, so it keeps the URL identity out of approval.
    pub(crate) fn keeps_captured_link_identities(&self) -> bool {
        self.pages
            .iter()
            .all(|page| is_link_or_path_identity(&page.captured_identity))
            && self
                .pages
                .iter()
                .any(|page| page.outcome == CapturedIdentityOutcome::Agrees)
    }
}

fn evaluate_page(
    schemas: &[ProductCssSelectorSchema],
    removed_page_schemas: &[RemovedPageSchema],
    live_schemas: &[ProductCssSelectorSchema],
    sampled: &SampledCapturedPage,
) -> CapturedIdentityPage {
    let (outcome, live, candidate, candidate_removes) = match sampled.html.as_deref() {
        None => (CapturedIdentityOutcome::NotFetched, None, None, false),
        Some(raw_html) => {
            let html = Html::parse_document(raw_html);
            (
                identity_outcome(
                    &plausible_extractions(schemas, &html),
                    &sampled.page.captured_identity,
                ),
                selected_extraction(live_schemas, raw_html, &html),
                selected_extraction(schemas, raw_html, &html),
                removes(schemas, removed_page_schemas, sampled, &html),
            )
        }
    };
    let title = |raw: &Option<RawExtractedProduct>| {
        raw.as_ref()
            .and_then(RawExtractedProduct::title)
            .map(|title| title.trim().to_owned())
    };
    CapturedIdentityPage {
        url: sampled.page.url.to_string(),
        captured_identity: sampled.page.captured_identity.clone(),
        captured_under_url_hash: sampled.page.captured_under_url_hash,
        outcome,
        live_title: title(&live),
        candidate_title: title(&candidate),
        live_fields: live.as_ref().map(CapturedFields::of),
        candidate_fields: candidate.as_ref().map(CapturedFields::of),
        candidate_removes,
    }
}

/// Whether `removed_page_schemas` capture the sampled page as removed, weighed against what
/// `schemas` extract from it as the scraper's removal guard weighs them.
fn removes(
    schemas: &[ProductCssSelectorSchema],
    removed_page_schemas: &[RemovedPageSchema],
    sampled: &SampledCapturedPage,
    html: &Html,
) -> bool {
    let matches = match_removed_page(removed_page_schemas.iter().cloned(), html);
    if matches.is_empty() {
        return false;
    }
    let extractions: Vec<RawExtractedProduct> = schemas
        .iter()
        .filter_map(|schema| schema.extract(html).ok().map(|extraction| extraction.raw))
        .collect();
    matches!(
        removed_page_verdict(
            matches,
            &extractions,
            sampled.page.url.as_str(),
            Some(&sampled.page.captured_identity),
        ),
        RemovedPageVerdict::Removed { .. }
    )
}

/// The extraction runtime selection would capture from the page with `schemas`, ranked offline
/// ([`rank_applicable_schemas`]); `None` when no schema applies.
pub(crate) fn selected_extraction(
    schemas: &[ProductCssSelectorSchema],
    raw_html: &str,
    html: &Html,
) -> Option<RawExtractedProduct> {
    let selected = rank_applicable_schemas(schemas, raw_html)
        .into_iter()
        .next()?;
    let SchemaExtraction { raw, .. } = schemas.get(selected.schema_index)?.extract(html).ok()?;
    Some(raw)
}

/// What each of `schemas` that runtime selection could use extracts from `html`, in schema order:
/// an extraction a rejecting plausibility finding withdraws is left out.
fn plausible_extractions(
    schemas: &[ProductCssSelectorSchema],
    html: &Html,
) -> Vec<RawExtractedProduct> {
    let titles = PageTitleSlots::of(html);
    schemas
        .iter()
        .filter_map(|schema| match schema.extract(html) {
            Ok(SchemaExtraction { raw, .. })
                if PlausibilityFindings::of(&raw, &titles)
                    .rejection_reason()
                    .is_none() =>
            {
                Some(raw)
            }
            _ => None,
        })
        .collect()
}

fn identity_outcome(
    extractions: &[RawExtractedProduct],
    captured_identity: &str,
) -> CapturedIdentityOutcome {
    let identities: Vec<String> = extractions
        .iter()
        .filter_map(|raw| capturable_identity(&raw.source_listing_id))
        .collect();
    let mut differing: Vec<String> = Vec::new();
    for identity in &identities {
        if identity != captured_identity && !differing.contains(identity) {
            differing.push(identity.clone());
        }
    }
    match (identities.is_empty(), differing.is_empty()) {
        (true, _) => CapturedIdentityOutcome::NoIdentity,
        (false, true) => CapturedIdentityOutcome::Agrees,
        (false, false) => CapturedIdentityOutcome::Differs {
            identities: differing,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::css_selector::rule::{
        CssSelector, ExtractionCardinality, ExtractionKind, ExtractionRule,
    };
    use std::collections::BTreeMap;

    fn rule(selector: &str) -> ExtractionRule {
        rule_extracting(selector, ExtractionKind::Text)
    }

    fn rule_extracting(selector: &str, extract: ExtractionKind) -> ExtractionRule {
        ExtractionRule {
            selector: CssSelector::from(selector.to_owned()),
            additional_selectors: Vec::new(),
            extract,
            cardinality: ExtractionCardinality::First,
        }
    }

    fn schema_with_identity(identity_selector: &str) -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: Some(rule(identity_selector)),
            title: Some(rule("h1")),
            description: None,
            price: None,
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(rule(".state")),
            images: Some(rule_extracting(
                "img",
                ExtractionKind::Attribute { name: "src".into() },
            )),
            raw_attributes: BTreeMap::new(),
            sanitize: Default::default(),
        }
    }

    /// A product page whose SKU is `sku` and whose facts list ends with `code`.
    fn page(slug: &str, captured: &str, sku: &str, code: &str) -> SampledCapturedPage {
        SampledCapturedPage {
            page: CapturedProductUrl::stored(
                Url::parse(&format!("https://shop.example/products/{slug}")).unwrap(),
                captured.to_owned(),
                &format!("https://shop.example/products/{slug}"),
            ),
            html: Some(format!(
                "<html><body><h1>Botanical print {slug}</h1>\
                 <span class=\"sku\">{sku}</span><dl class=\"facts\"><dd>{code}</dd></dl>\
                 <span class=\"state\">Available</span><img src=\"{slug}.jpg\"></body></html>"
            )),
        }
    }

    #[test]
    fn should_report_the_identity_a_schema_derives_instead_of_the_captured_one() {
        let sample = CapturedIdentitySample::evaluate(
            &[schema_with_identity("dl.facts dd:last-child")],
            &[],
            &[],
            &[page("rose", "f_42759492", "f_42759492", "BG-13692-3-54")],
        );

        assert_eq!(
            sample.differing_pages(),
            vec![CapturedIdentityPage {
                url: "https://shop.example/products/rose".to_owned(),
                captured_identity: "f_42759492".to_owned(),
                captured_under_url_hash: false,
                outcome: CapturedIdentityOutcome::Differs {
                    identities: vec!["BG-13692-3-54".to_owned()],
                },
                live_title: None,
                candidate_title: Some("Botanical print rose".to_owned()),
                live_fields: None,
                candidate_fields: Some(CapturedFields {
                    title: true,
                    price: false,
                    state: true,
                    images: true,
                }),
                candidate_removes: false,
            }]
        );
    }

    fn fields(title: bool, price: bool, state: bool, images: bool) -> CapturedFields {
        CapturedFields {
            title,
            price,
            state,
            images,
        }
    }

    fn with_fields(
        live: Option<CapturedFields>,
        candidate: Option<CapturedFields>,
    ) -> CapturedIdentityPage {
        CapturedIdentityPage {
            url: "https://shop.example/products/rose".to_owned(),
            captured_identity: "rose".to_owned(),
            captured_under_url_hash: false,
            outcome: CapturedIdentityOutcome::Agrees,
            live_title: None,
            candidate_title: None,
            live_fields: live,
            candidate_fields: candidate,
            candidate_removes: false,
        }
    }

    #[test]
    fn should_tell_what_the_candidate_loses_on_a_page_the_live_schemas_extract() {
        let all = fields(true, true, true, true);

        assert_eq!(
            with_fields(Some(all), None).loss(),
            Some(CapturedPageLoss::Page)
        );
        assert_eq!(
            with_fields(Some(all), Some(fields(true, false, true, false))).loss(),
            Some(CapturedPageLoss::Fields(vec!["price", "images"]))
        );
        assert_eq!(with_fields(Some(all), Some(all)).loss(), None);
        assert_eq!(
            with_fields(Some(fields(true, false, false, false)), Some(all)).loss(),
            None,
            "a field the candidate adds is no loss"
        );
        assert_eq!(
            with_fields(None, None).loss(),
            None,
            "nothing is lost where the live schemas extract nothing, or in a sample stored before"
        );
    }

    fn url_hash_of(slug: &str) -> String {
        crate::scraper::raw_input::capture_source_listing_id(
            "",
            &format!("https://shop.example/products/{slug}"),
        )
        .unwrap()
        .to_string()
    }

    #[test]
    fn should_recognise_a_listing_captured_under_the_hash_of_its_url_or_its_record_key() {
        let url = Url::parse("https://shop.example/products/rose").unwrap();
        let record_key = "https://shop.example/products/rose?ref=sitemap";
        let record_key_hash = crate::scraper::raw_input::capture_source_listing_id("", record_key)
            .unwrap()
            .to_string();

        assert!(
            CapturedProductUrl::stored(url.clone(), url_hash_of("rose"), record_key)
                .captured_under_url_hash
        );
        assert!(
            CapturedProductUrl::stored(url.clone(), record_key_hash, record_key)
                .captured_under_url_hash
        );
        assert!(
            !CapturedProductUrl::stored(url, "f_42759492".to_owned(), record_key)
                .captured_under_url_hash
        );
    }

    #[test]
    fn should_list_an_identity_read_from_a_page_captured_under_its_url_hash_apart() {
        let url_hash = url_hash_of("rose");
        let sample = CapturedIdentitySample::evaluate(
            &[schema_with_identity(".sku")],
            &[],
            &[],
            &[page("rose", &url_hash, "11067", "BG-1")],
        );

        assert!(sample.differing_pages().is_empty());
        assert_eq!(
            sample
                .url_hash_listings()
                .map(|(page, identity)| (page.captured_identity.as_str(), identity))
                .collect::<Vec<_>>(),
            vec![(url_hash.as_str(), "11067")]
        );
    }

    #[test]
    fn should_refuse_contradicting_identities_read_from_a_page_captured_under_its_url_hash() {
        let sample = CapturedIdentitySample::evaluate(
            &[
                schema_with_identity(".sku"),
                schema_with_identity("dl.facts dd"),
            ],
            &[],
            &[],
            &[page("rose", &url_hash_of("rose"), "11067", "BG-1")],
        );

        assert_eq!(sample.url_hash_listings().count(), 0);
        assert_eq!(sample.differing_pages().len(), 1);
    }

    #[test]
    fn should_keep_refusing_an_identity_that_differs_from_one_the_page_showed() {
        let sample = CapturedIdentitySample::evaluate(
            &[schema_with_identity(".sku")],
            &[],
            &[],
            &[page("rose", "BG-1", "11067", "BG-1")],
        );

        assert_eq!(sample.url_hash_listings().count(), 0);
        assert_eq!(sample.differing_pages().len(), 1);
    }

    #[test]
    fn should_agree_when_every_schema_derives_the_captured_identity() {
        let sample = CapturedIdentitySample::evaluate(
            &[schema_with_identity(".sku"), schema_with_identity(".sku")],
            &[],
            &[],
            &[page("rose", "f_1", "f_1", "BG-1")],
        );

        assert_eq!(sample.pages[0].outcome, CapturedIdentityOutcome::Agrees);
        assert!(sample.differing_pages().is_empty());
    }

    #[test]
    fn should_report_a_second_schema_that_derives_another_identity_from_the_page() {
        let sample = CapturedIdentitySample::evaluate(
            &[
                schema_with_identity(".sku"),
                schema_with_identity("dl.facts dd"),
            ],
            &[],
            &[],
            &[page("rose", "f_1", "f_1", "BG-1")],
        );

        assert_eq!(
            sample.pages[0].outcome,
            CapturedIdentityOutcome::Differs {
                identities: vec!["BG-1".to_owned()],
            }
        );
    }

    #[test]
    fn should_show_nothing_for_a_page_no_schema_derives_an_identity_from() {
        let sample = CapturedIdentitySample::evaluate(
            &[schema_with_identity(".missing")],
            &[],
            &[],
            &[page("rose", "f_1", "f_1", "BG-1")],
        );

        assert_eq!(sample.pages[0].outcome, CapturedIdentityOutcome::NoIdentity);
        assert!(sample.differing_pages().is_empty());
        assert!(!sample.fetched_none());
    }

    #[test]
    fn should_tell_a_sample_whose_pages_were_all_unfetched() {
        let mut unfetched = page("rose", "f_1", "f_1", "BG-1");
        unfetched.html = None;
        let sample = CapturedIdentitySample::evaluate(
            &[schema_with_identity(".sku")],
            &[],
            &[],
            &[unfetched],
        );

        assert_eq!(sample.pages[0].outcome, CapturedIdentityOutcome::NotFetched);
        assert!(sample.fetched_none());
        assert!(!CapturedIdentitySample::default().fetched_none());
    }

    #[test]
    fn should_store_each_outcome_under_its_code() {
        let json = serde_json::to_value(CapturedIdentityPage {
            url: "https://shop.example/products/rose".to_owned(),
            captured_identity: "J054".to_owned(),
            captured_under_url_hash: false,
            outcome: CapturedIdentityOutcome::Differs {
                identities: vec!["https://shop.example/products/rose".to_owned()],
            },
            live_title: None,
            candidate_title: None,
            live_fields: None,
            candidate_fields: None,
            candidate_removes: false,
        })
        .unwrap();

        assert_eq!(json["outcome"], "DIFFERS");
        assert_eq!(json["captured_identity"], "J054");
        assert_eq!(
            serde_json::from_value::<CapturedIdentityPage>(json)
                .unwrap()
                .outcome,
            CapturedIdentityOutcome::Differs {
                identities: vec!["https://shop.example/products/rose".to_owned()],
            }
        );
    }

    /// A captured page that a repair recognizes as sold through a removed-page template is no
    /// loss: approval withdraws its listing as removed rather than leaving it unextracted.
    #[test]
    fn should_not_count_a_captured_page_the_candidate_templates_capture_as_removed() {
        let mut sold = page("rose", "f_1", "f_1", "BG-1");
        sold.html = Some(
            "<html><body><h1>Botanical print rose</h1><span class=\"sku\">f_1</span>\
             <span class=\"state\">Sold</span><img src=\"rose.jpg\">\
             <p class=\"notice\">This item has been sold</p></body></html>"
                .to_owned(),
        );
        let live = [schema_with_identity(".sku")];
        let repaired = [ProductCssSelectorSchema {
            title: Some(rule("h1.product-title")),
            ..schema_with_identity(".sku")
        }];
        let sold_template = RemovedPageSchema {
            selector: CssSelector::from("p.notice".to_owned()),
            text: Some("This item has been sold".to_owned()),
            regex: None,
        };

        let without_template =
            CapturedIdentitySample::evaluate(&repaired, &[], &live, std::slice::from_ref(&sold));
        let with_template =
            CapturedIdentitySample::evaluate(&repaired, &[sold_template], &live, &[sold]);

        assert_eq!(
            without_template
                .losses()
                .map(|(_, loss)| loss)
                .collect::<Vec<_>>(),
            vec![CapturedPageLoss::Page]
        );
        assert!(with_template.pages[0].candidate_removes);
        assert_eq!(with_template.losses().count(), 0);
    }

    mod captured_titles {
        use super::*;

        fn schema_with_title(title_selector: &str) -> ProductCssSelectorSchema {
            ProductCssSelectorSchema {
                title: Some(rule(title_selector)),
                ..schema_with_identity(".sku")
            }
        }

        /// A captured product page whose heading names the product and whose `.page-title`
        /// adds the shop's name, as a document `<title>` does.
        fn page_with_titles() -> SampledCapturedPage {
            let mut sampled = page("rose", "f_1", "f_1", "BG-1");
            sampled.html = Some(
                "<html><body><span class=\"page-title\">Botanical print rose | Shop</span>\
                 <h1>Botanical print rose</h1><span class=\"sku\">f_1</span>\
                 <span class=\"state\">Available</span><img src=\"rose.jpg\"></body></html>"
                    .to_owned(),
            );
            sampled
        }

        /// Antike Fundgrube's rule moved from the heading to the document `<title>`, which adds
        /// the shop's name to every title it had captured.
        #[test]
        fn should_show_the_titles_the_live_schemas_and_the_candidate_extract() {
            let sample = CapturedIdentitySample::evaluate(
                &[schema_with_title(".page-title")],
                &[],
                &[schema_with_title("h1")],
                &[page_with_titles()],
            );

            let changed: Vec<_> = sample.title_changes().collect();
            assert_eq!(changed.len(), 1);
            assert_eq!(
                changed[0].live_title.as_deref(),
                Some("Botanical print rose")
            );
            assert_eq!(
                changed[0].candidate_title.as_deref(),
                Some("Botanical print rose | Shop")
            );
        }

        #[test]
        fn should_show_no_change_when_the_candidate_captures_the_live_title() {
            let sample = CapturedIdentitySample::evaluate(
                &[schema_with_title("h1"), schema_with_title("h1")],
                &[],
                &[schema_with_title("h1")],
                &[page_with_titles()],
            );

            assert_eq!(
                sample.pages[0].candidate_title.as_deref(),
                Some("Botanical print rose")
            );
            assert_eq!(sample.title_changes().count(), 0);
        }

        /// Only the schema runtime selection would use counts: a live schema it never selects
        /// for the page captured no title there, so dropping it changes none.
        #[test]
        fn should_show_no_change_when_a_schema_selection_passes_over_changes() {
            let sample = CapturedIdentitySample::evaluate(
                &[schema_with_title("h1")],
                &[],
                &[schema_with_title("h1"), schema_with_title(".page-title")],
                &[page_with_titles()],
            );

            assert_eq!(
                sample.pages[0].live_title.as_deref(),
                Some("Botanical print rose")
            );
            assert_eq!(sample.title_changes().count(), 0);
        }

        /// A source without live schemas, or whose live schemas no longer apply to the page,
        /// captured no title to compare with.
        #[test]
        fn should_show_no_change_where_no_live_schema_extracts_a_title() {
            let sample = CapturedIdentitySample::evaluate(
                &[schema_with_title(".page-title")],
                &[],
                &[schema_with_title(".missing")],
                &[page_with_titles()],
            );

            assert_eq!(sample.pages[0].live_title, None);
            assert_eq!(sample.title_changes().count(), 0);
        }

        #[test]
        fn should_load_a_sampled_page_stored_before_the_titles() {
            let page: CapturedIdentityPage = serde_json::from_value(serde_json::json!({
                "url": "https://shop.example/products/rose",
                "captured_identity": "f_1",
                "outcome": "AGREES"
            }))
            .unwrap();

            assert!(page.live_title.is_none() && page.candidate_title.is_none());
            assert!(!page.title_changes());
        }
    }

    mod captured_link_identities {
        use super::*;

        const ROSE_URL: &str = "https://shop.example/products/rose";

        fn sampled(
            captured_identity: &str,
            outcome: CapturedIdentityOutcome,
        ) -> CapturedIdentityPage {
            CapturedIdentityPage {
                url: ROSE_URL.to_owned(),
                captured_identity: captured_identity.to_owned(),
                captured_under_url_hash: false,
                outcome,
                live_title: None,
                candidate_title: None,
                live_fields: None,
                candidate_fields: None,
                candidate_removes: false,
            }
        }

        fn sample(pages: Vec<CapturedIdentityPage>) -> CapturedIdentitySample {
            CapturedIdentitySample { pages }
        }

        #[test]
        fn should_keep_them_when_every_sampled_listing_has_one_and_the_schemas_derive_it() {
            let sample = sample(vec![
                sampled(ROSE_URL, CapturedIdentityOutcome::Agrees),
                sampled("/products/tulip", CapturedIdentityOutcome::NotFetched),
            ]);

            assert!(sample.keeps_captured_link_identities());
        }

        /// HaresFur after its second approval: listings captured under SKUs beside listings
        /// captured under the og:url the new rule derives.
        #[test]
        fn should_not_keep_them_when_a_sampled_listing_was_captured_under_a_code() {
            let sample = sample(vec![
                sampled(ROSE_URL, CapturedIdentityOutcome::Agrees),
                sampled(
                    "J054",
                    CapturedIdentityOutcome::Differs {
                        identities: vec!["https://shop.example/products/tea-bowl".to_owned()],
                    },
                ),
            ]);

            assert!(!sample.keeps_captured_link_identities());
        }

        #[rstest::rstest]
        #[case::differs(CapturedIdentityOutcome::Differs { identities: vec!["R-17".to_owned()] })]
        #[case::no_identity(CapturedIdentityOutcome::NoIdentity)]
        #[case::not_fetched(CapturedIdentityOutcome::NotFetched)]
        fn should_not_keep_them_when_the_schemas_derive_none_of_them(
            #[case] outcome: CapturedIdentityOutcome,
        ) {
            assert!(!sample(vec![sampled(ROSE_URL, outcome)]).keeps_captured_link_identities());
        }

        #[test]
        fn should_not_keep_them_for_a_source_without_captured_listings() {
            assert!(!CapturedIdentitySample::default().keeps_captured_link_identities());
        }
    }
}
