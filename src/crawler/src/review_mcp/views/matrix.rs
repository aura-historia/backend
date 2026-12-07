//! A product-schema matrix as the review tools answer it: each schema's result on each page, mapped
//! from the console's matrix.

use super::{note, timestamp, value};
use crate::review::captured_identity_sample::CapturedPageLoss;
use crate::review::model::{
    LinkIdentity, LiveMatrixEvaluation, PriceTextOnState, RemovedPageTemplateMatch,
    RemovedPageTemplateOutcome, SchemaPageEvaluation, SchemaPageReference, SelectorFieldEvaluation,
};
use crate::review::page_content_checks::StateReading;
use crate::review::schema_evaluation::PriceTextAcceptance;
use crate::review_mcp::wire;
use crate::scraper::css_selector::product_schema::RawExtractedProduct;
use product_listing_core::listing_availability::ListingAvailability;
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeMap;

/// A product-schema matrix: every schema evaluated on every page.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MatrixView {
    /// What a live matrix evaluated: the candidate version and when the pages were fetched. Absent
    /// for a proposed candidate's evaluation and for a matrix schema generation stored.
    pub live_evaluation: Option<LiveEvaluationView>,
    /// Review pages this matrix did not evaluate, such as pages that joined later; they count as
    /// not covered until the next refresh.
    pub not_evaluated_pages: Vec<String>,
    pub schemas: Vec<SchemaResultView>,
    /// Pages the candidate's removed-page templates match, and what the scraper makes of them.
    pub removed_page_matches: Vec<RemovedPageMatchView>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct LiveEvaluationView {
    pub candidate_version: i64,
    pub fetched_at: String,
    /// Sampled captured product pages of the shop from which the candidate would capture another
    /// title than the live schemas: approving it retitles their listings. A title may rightly improve,
    /// so this blocks nothing; check that the candidate's titles name only the product.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub title_changes: Vec<TitleChangeView>,
    /// Sampled captured product pages of the shop the live schemas extract on which the candidate
    /// extracts nothing, or leaves fields empty the live schemas fill. A lost page or title fails
    /// the approval guard (`CAPTURED_PAGES_BROKEN`); a lost price, state or images blocks nothing,
    /// since a repair may drop a rule that read the wrong element: say why, or keep the rule.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub captured_page_losses: Vec<CapturedPageLossView>,
    /// Review pages and sampled captured product pages whose listing was captured under the hash of
    /// its URL, because the page showed no identity then, and from which the candidate reads one
    /// identity now. This is no `CAPTURED_IDENTITY_DIFFERS` and no `DIFFERS_FROM_CAPTURED_IDENTITY`:
    /// no rule can derive the hash, and the listing keeps its captured identity for good; only
    /// listings captured from now on take the identity their page shows. Name these listings in
    /// your summary.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub url_hash_listings: Vec<UrlHashListingView>,
}

/// A captured product page whose listing keeps the URL hash it was captured under, and the
/// identity the candidate reads from it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UrlHashListingView {
    pub url: String,
    pub captured_identity: String,
    pub read_identity: String,
}

/// What the candidate would lose on one captured product page the live schemas extract.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CapturedPageLossView {
    pub url: String,
    /// `page` when no candidate schema extracts it, otherwise the fields left empty: `title`,
    /// `price`, `state`, `images`.
    pub lost: Vec<&'static str>,
}

/// The titles the live schemas and the candidate would capture from one captured product page.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TitleChangeView {
    pub url: String,
    pub live_title: String,
    /// Absent when the candidate would capture no title from the page.
    pub candidate_title: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SchemaResultView {
    /// The schema's position in the candidate's `schemas`.
    pub schema_index: usize,
    pub pages: Vec<SchemaPageView>,
}

/// A page a matrix evaluated.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PageRefView {
    /// The review page, for a page of the review.
    pub review_page_id: Option<String>,
    /// The position among the `urls` of `evaluate_candidate`, or among the pages schema generation
    /// was given, for a page that is no review page.
    pub input_index: Option<usize>,
    pub url: String,
    pub role: String,
}

/// One schema on one page.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SchemaPageView {
    pub page: PageRefView,
    /// Whether the schema extracts a product from the page that passes every check.
    pub applies: bool,
    pub error: Option<String>,
    pub extracted: Option<ExtractedView>,
    /// How the schema's rules matched the page.
    pub fields: Vec<FieldMatchView>,
    pub findings: Vec<FindingView>,
}

/// What a schema extracted from a page; long values are shortened. `state_availability` is the
/// availability the ProductListing normalization resolves the whole `state` to, as its catalogue
/// code such as `SOLD_OUT`, `null` when `state` is no whole availability label (a sentence, a
/// cart button): at runtime only this becomes the listing's availability. `state_mentions` is the
/// sold, out of stock or unavailable code that a window of one to four words of an unresolved
/// `state` names, such as a sentence announcing the sale. The approval guard's sold-page check
/// accepts either.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtractedView {
    pub source_listing_id: String,
    pub title: Option<String>,
    pub state: Option<String>,
    pub state_availability: Option<String>,
    pub state_mentions: Option<String>,
    pub price: Option<String>,
    pub price_estimate_min: Option<String>,
    pub price_estimate_max: Option<String>,
    /// The start of the description's parts, joined.
    pub description_excerpt: String,
    pub description_parts: usize,
    pub images: usize,
    pub first_image: Option<String>,
    /// Each raw attribute's values, joined.
    pub raw_attributes: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FieldMatchView {
    /// The schema field, such as `title`, or a raw attribute's key, such as `rawMaterial`.
    pub field: String,
    /// Elements the primary selector matched (with visible text, for a text rule); absent when
    /// the selector does not parse.
    pub matches: Option<usize>,
    /// The same count for each additional selector.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub additional_matches: Vec<usize>,
    /// Matched elements of a text rule without visible text.
    #[serde(skip_serializing_if = "is_zero")]
    #[schemars(default)]
    pub empty_elements: usize,
    /// Matched `images` elements without an image URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_elements: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FindingKind {
    /// A check of the page's own extraction.
    Page,
    /// A check against the schema's extractions of the other review pages and the ListingSource,
    /// such as a value another product's page repeats or a title that ends with the shop's name.
    CrossPage,
    /// The extracted identity contradicts another schema's or the captured one.
    Identity,
}

/// A plausibility check an extraction failed.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FindingView {
    pub kind: FindingKind,
    /// The field the check ran on, named as in `fields`.
    pub field: String,
    /// The check's code, such as `BLANK` or `REPEATED_ACROSS_PAGES`.
    pub check: String,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub values: Vec<String>,
    /// Price text in a `state` that an agent's approval accepts, because the same rule resolves
    /// to sold or unavailable on another review page (a status slot that shows the amount while
    /// the item is for sale) and shows the amount on no more than half of the pages it applies to
    /// whose `state` does not show the item sold.
    /// The finding stays true; it just does not block.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub exempt_as_status_slot: bool,
    /// An identity that is a page URL of the shop, which an agent's approval accepts because the
    /// ListingSource's listings were captured under such identities and the candidate keeps
    /// deriving them. The finding stays true; it just does not block.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub exempt_as_captured_url_identity: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RemovedPageMatchView {
    pub page: PageRefView,
    /// `REMOVED`: captured as removed; `PRODUCT_STILL_EXTRACTS`: a schema still extracts a
    /// product, so the template is too broad for this page.
    pub outcome: String,
    /// Positions of the matching templates in `removed_page_schemas`.
    pub template_indexes: Vec<usize>,
    pub notices: Vec<String>,
    /// Titles a candidate schema extracts from the page without a rejecting finding that a
    /// matching template takes for its notice: the template is too broad and withdraws a product
    /// page, unless this page is a removal notice that keeps the product template.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub product_titles_taken_for_notices: Vec<String>,
}

/// A matrix evaluated live, with what the answer leaves out.
#[derive(Debug, Serialize, JsonSchema)]
pub struct MatrixAnswer {
    pub matrix: MatrixView,
    pub truncations: Vec<String>,
}

impl MatrixView {
    pub(in crate::review_mcp) fn of(review_matrix: wire::ReviewMatrix) -> Self {
        let wire::ReviewMatrix {
            matrix,
            not_evaluated_pages,
        } = review_matrix;
        let link_identity = matrix
            .live_evaluation
            .as_ref()
            .map_or(LinkIdentity::Blocks, LiveMatrixEvaluation::link_identity);
        let url_hash_review_pages: Vec<UrlHashListingView> = matrix
            .url_hash_review_page_reads()
            .into_iter()
            .map(|(page, identity)| UrlHashListingView {
                url: page.url.clone(),
                captured_identity: page.captured_identity.clone(),
                read_identity: identity,
            })
            .collect();
        Self {
            live_evaluation: matrix
                .live_evaluation
                .map(|evaluation| LiveEvaluationView::of(evaluation, url_hash_review_pages)),
            not_evaluated_pages: not_evaluated_pages
                .into_iter()
                .map(|page_id| page_id.to_string())
                .collect(),
            schemas: matrix
                .candidates
                .into_iter()
                .map(|candidate| {
                    let status_slot = PriceTextAcceptance::OnStatusSlot
                        .for_candidate(&candidate.pages)
                        == PriceTextOnState::Accepted;
                    SchemaResultView {
                        schema_index: candidate.schema_index,
                        pages: candidate
                            .pages
                            .into_iter()
                            .map(|page| SchemaPageView::of(page, status_slot, link_identity))
                            .collect(),
                    }
                })
                .collect(),
            removed_page_matches: matrix
                .removed_page_matches
                .into_iter()
                .map(RemovedPageMatchView::of)
                .collect(),
        }
    }
}

impl LiveEvaluationView {
    /// The view of `evaluation`, listing the `url_hash_review_pages` the candidate reads an
    /// identity from before the sampled URL-hash listings.
    fn of(
        evaluation: LiveMatrixEvaluation,
        url_hash_review_pages: Vec<UrlHashListingView>,
    ) -> Self {
        Self {
            candidate_version: evaluation.candidate_version,
            fetched_at: timestamp(evaluation.fetched_at),
            title_changes: evaluation
                .captured_identity_sample
                .iter()
                .flat_map(|sample| sample.title_changes())
                .filter_map(|page| {
                    Some(TitleChangeView {
                        url: page.url.clone(),
                        live_title: value(page.live_title.as_deref()?),
                        candidate_title: page.candidate_title.as_deref().map(value),
                    })
                })
                .collect(),
            captured_page_losses: evaluation
                .captured_identity_sample
                .iter()
                .flat_map(|sample| sample.losses())
                .map(|(page, loss)| CapturedPageLossView {
                    url: page.url.clone(),
                    lost: match loss {
                        CapturedPageLoss::Page => vec!["page"],
                        CapturedPageLoss::Fields(fields) => fields,
                    },
                })
                .collect(),
            url_hash_listings: url_hash_review_pages
                .into_iter()
                .chain(
                    evaluation
                        .captured_identity_sample
                        .iter()
                        .flat_map(|sample| sample.url_hash_listings())
                        .map(|(page, identity)| UrlHashListingView {
                            url: page.url.clone(),
                            captured_identity: page.captured_identity.clone(),
                            read_identity: identity.to_owned(),
                        }),
                )
                .collect(),
        }
    }
}

impl PageRefView {
    fn of(reference: SchemaPageReference, url: String, role: String) -> Self {
        let (review_page_id, input_index) = match reference {
            SchemaPageReference::Persisted { review_page_id } => {
                (Some(review_page_id.to_string()), None)
            }
            SchemaPageReference::Input { page_index } => (None, Some(page_index)),
        };
        Self {
            review_page_id,
            input_index,
            url,
            role,
        }
    }
}

impl SchemaPageView {
    fn of(page: SchemaPageEvaluation, status_slot: bool, link_identity: LinkIdentity) -> Self {
        let findings = page_findings(&page, status_slot, link_identity);
        Self {
            page: PageRefView::of(page.page_reference, page.url, page.role),
            applies: page.apply_ok,
            error: page.error.as_deref().map(note),
            extracted: page.extracted.map(ExtractedView::of),
            fields: page.fields.into_iter().map(FieldMatchView::of).collect(),
            findings,
        }
    }
}

fn page_findings(
    page: &SchemaPageEvaluation,
    status_slot: bool,
    link_identity: LinkIdentity,
) -> Vec<FindingView> {
    let accepts_link_identity = page.accepts_link_identity(link_identity);
    let per_page = page
        .plausibility_findings
        .as_slice()
        .iter()
        .map(|finding| FindingView {
            kind: FindingKind::Page,
            field: finding.field.as_str().to_owned(),
            check: code_of(&finding.check),
            message: finding.to_string(),
            values: Vec::new(),
            exempt_as_status_slot: status_slot && finding.is_price_text_on_state(),
            exempt_as_captured_url_identity: accepts_link_identity
                && finding.is_link_or_path_identity(),
        });
    let cross_page = page
        .cross_page_findings
        .as_slice()
        .iter()
        .map(|finding| FindingView {
            kind: FindingKind::CrossPage,
            field: finding.field.as_str().to_owned(),
            check: code_of(&finding.check),
            message: finding.to_string(),
            values: finding.values.iter().map(|text| value(text)).collect(),
            exempt_as_status_slot: false,
            exempt_as_captured_url_identity: false,
        });
    let identity = page
        .identity_agreement_findings
        .as_slice()
        .iter()
        .map(|finding| FindingView {
            kind: FindingKind::Identity,
            field: finding.field.as_str().to_owned(),
            check: code_of(&finding.check),
            message: finding.to_string(),
            values: finding.values.iter().map(|text| value(text)).collect(),
            exempt_as_status_slot: false,
            exempt_as_captured_url_identity: false,
        });
    per_page.chain(cross_page).chain(identity).collect()
}

/// A check's code as the console persists and answers it.
fn code_of(check: &impl Serialize) -> String {
    serde_json::to_value(check)
        .ok()
        .and_then(|code| code.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl ExtractedView {
    fn of(extracted: RawExtractedProduct) -> Self {
        let reading = StateReading::of(extracted.state.as_deref().unwrap_or_default());
        let code = |availability: ListingAvailability| availability.as_str().to_owned();
        Self {
            source_listing_id: value(&extracted.source_listing_id),
            title: extracted.title.as_deref().map(value),
            state: extracted.state.as_deref().map(value),
            state_availability: reading.resolved.map(code),
            state_mentions: reading.mentioned.map(code),
            price: extracted.price.as_deref().map(value),
            price_estimate_min: extracted.price_estimate_min.as_deref().map(value),
            price_estimate_max: extracted.price_estimate_max.as_deref().map(value),
            description_excerpt: value(&extracted.description.join(" ")),
            description_parts: extracted.description.len(),
            images: extracted.images.len(),
            first_image: extracted.images.first().map(|image| value(image)),
            raw_attributes: extracted
                .raw_attributes
                .into_iter()
                .map(|(key, values)| (key, value(&values.join(" | "))))
                .collect(),
        }
    }
}

impl FieldMatchView {
    fn of(field: SelectorFieldEvaluation) -> Self {
        Self {
            field: field.field,
            matches: field.selector_match_count,
            additional_matches: field.additional_selector_match_counts,
            empty_elements: field.empty_element_count,
            skipped_elements: field.skipped_element_count,
            error: field.error.as_deref().map(note),
        }
    }
}

impl RemovedPageMatchView {
    fn of(matched: RemovedPageTemplateMatch) -> Self {
        Self {
            page: PageRefView::of(matched.page_reference, matched.url, matched.role),
            outcome: match matched.outcome {
                RemovedPageTemplateOutcome::Removed => "REMOVED",
                RemovedPageTemplateOutcome::ProductStillExtracts => "PRODUCT_STILL_EXTRACTS",
            }
            .to_owned(),
            template_indexes: matched
                .templates
                .iter()
                .map(|template| template.template_index)
                .collect(),
            notices: matched
                .templates
                .iter()
                .flat_map(|template| template.notices.iter().map(|notice| value(notice)))
                .collect(),
            product_titles_taken_for_notices: matched
                .templates
                .iter()
                .filter_map(|template| template.product_title.as_deref().map(value))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CrawlerReviewPageId;
    use serde_json::{Value, json};

    fn decoded<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn should_map_each_schema_page_with_its_extraction_field_matches_and_findings() {
        let page_id = CrawlerReviewPageId::new();
        let matrix: wire::ReviewMatrix = decoded(json!({
            "review_id": null,
            "candidates": [{
                "schema_index": 0,
                "pages": [{
                    "page_reference": { "kind": "persisted", "review_page_id": page_id.to_string() },
                    "url": "https://antiques.example/item/1",
                    "role": "PRIMARY",
                    "apply_ok": false,
                    "extracted": {
                        "source_listing_id": "A1",
                        "title": "",
                        "description": ["Oak", "chair"],
                        "price": "£120",
                        "price_estimate_min": null,
                        "price_estimate_max": null,
                        "state": "In stock",
                        "images": ["a.jpg", "b.jpg"],
                        "raw_attributes": { "rawMaterial": ["oak", "brass"] },
                    },
                    "error": "`title` is blank",
                    "plausibility_findings": [{ "field": "title", "check": "BLANK" }],
                    "cross_page_findings": [{ "field": "price", "check": "REPEATED_ACROSS_PAGES", "values": ["£120"] }],
                    "identity_agreement_findings": [],
                    "fields": [
                        { "field": "title", "selector": "h1", "selector_match_count": 1, "additional_selector_match_counts": [], "error": null, "empty_element_count": 1 },
                        { "field": "price", "selector": ".p", "selector_match_count": 0, "additional_selector_match_counts": [2], "error": null },
                    ],
                }],
            }],
            "removed_page_matches": [{
                "page_reference": { "kind": "input", "page_index": 1 },
                "url": "https://antiques.example/item/sold",
                "role": "EVALUATED_URL",
                "outcome": "PRODUCT_STILL_EXTRACTS",
                "templates": [{ "template_index": 0, "notices": ["Sold"] }],
            }, {
                "page_reference": { "kind": "input", "page_index": 0 },
                "url": "https://antiques.example/item/1",
                "role": "PRIMARY",
                "outcome": "REMOVED",
                "templates": [{ "template_index": 1, "notices": ["oak chair"], "product_title": "Oak chair" }],
            }],
            "live_evaluation": { "candidate_version": 3, "configuration_sha256": "x", "fetched_at": "2026-10-27T12:00:00Z" },
            "not_evaluated_pages": [CrawlerReviewPageId::new().to_string()],
        }));

        let view = json!(MatrixView::of(matrix));

        assert_eq!(
            view["live_evaluation"],
            json!({ "candidate_version": 3, "fetched_at": "2026-10-27T12:00:00Z" })
        );
        assert_eq!(
            view["not_evaluated_pages"].as_array().map(Vec::len),
            Some(1)
        );
        let page = &view["schemas"][0]["pages"][0];
        assert_eq!(
            page["page"],
            json!({ "review_page_id": page_id.to_string(), "input_index": null, "url": "https://antiques.example/item/1", "role": "PRIMARY" })
        );
        assert_eq!(page["applies"], false);
        assert_eq!(page["extracted"]["description_excerpt"], "Oak chair");
        assert_eq!(page["extracted"]["images"], 2);
        assert_eq!(page["extracted"]["state_availability"], "IN_STOCK");
        assert_eq!(
            page["extracted"]["raw_attributes"],
            json!({ "rawMaterial": "oak | brass" })
        );
        assert_eq!(
            page["fields"],
            json!([
                { "field": "title", "matches": 1, "empty_elements": 1 },
                { "field": "price", "matches": 0, "additional_matches": [2] },
            ])
        );
        assert_eq!(
            page["findings"],
            json!([
                { "kind": "PAGE", "field": "title", "check": "BLANK", "message": "`title` is blank" },
                { "kind": "CROSS_PAGE", "field": "price", "check": "REPEATED_ACROSS_PAGES", "message": "`price` repeats a value of another product page", "values": ["£120"] },
            ])
        );
        assert_eq!(
            view["removed_page_matches"][0],
            json!({
                "page": { "review_page_id": null, "input_index": 1, "url": "https://antiques.example/item/sold", "role": "EVALUATED_URL" },
                "outcome": "PRODUCT_STILL_EXTRACTS",
                "template_indexes": [0],
                "notices": ["Sold"],
            })
        );
        assert_eq!(
            view["removed_page_matches"][1]["product_titles_taken_for_notices"],
            json!(["Oak chair"])
        );
    }

    #[test]
    fn should_show_what_each_extracted_state_resolves_to() {
        let extracted = |state: &str| -> RawExtractedProduct {
            decoded(json!({
                "source_listing_id": "A1", "title": "Chair", "description": [], "price": null,
                "price_estimate_min": null, "price_estimate_max": null, "state": state,
                "images": [], "raw_attributes": {},
            }))
        };

        let resolved = json!(ExtractedView::of(extracted("Sold")));
        let sentence = json!(ExtractedView::of(extracted(
            "This item has been sold, though you can still email the seller"
        )));

        assert_eq!(resolved["state_availability"], "SOLD_OUT");
        assert_eq!(resolved["state_mentions"], Value::Null);
        assert_eq!(sentence["state_availability"], Value::Null);
        assert_eq!(sentence["state_mentions"], "SOLD_OUT");
    }

    #[test]
    fn should_mark_price_text_in_a_status_slot_as_exempt() {
        let page = |url: &str, state: &str| {
            json!({
                "page_reference": { "kind": "persisted", "review_page_id": CrawlerReviewPageId::new().to_string() },
                "url": url, "role": "PRIMARY", "apply_ok": true,
                "extracted": {
                    "source_listing_id": "A1", "title": "Chair", "description": [], "price": null,
                    "price_estimate_min": null, "price_estimate_max": null, "state": state,
                    "images": [], "raw_attributes": {},
                },
                "error": null,
                "plausibility_findings": if state.starts_with('£') {
                    json!([{ "field": "state", "check": "PRICE_TEXT" }])
                } else {
                    json!([])
                },
                "cross_page_findings": [], "identity_agreement_findings": [], "fields": [],
            })
        };
        let matrix = |states: &[&str]| -> wire::ReviewMatrix {
            let pages: Vec<_> = states
                .iter()
                .enumerate()
                .map(|(index, state)| page(&format!("https://shop.example/{index}"), state))
                .collect();
            decoded(json!({
                "review_id": null,
                "candidates": [{ "schema_index": 0, "pages": pages }],
                "removed_page_matches": [],
                "not_evaluated_pages": [],
            }))
        };

        let slot = json!(MatrixView::of(matrix(&[
            "£ 3,800 plus VAT",
            "In stock",
            "Sold"
        ])));
        let none = json!(MatrixView::of(matrix(&["£ 3,800 plus VAT", "POA"])));
        let most = json!(MatrixView::of(matrix(&[
            "£ 3,800 plus VAT",
            "£ 450",
            "Sold"
        ])));

        assert_eq!(
            slot["schemas"][0]["pages"][0]["findings"][0]["check"],
            "PRICE_TEXT"
        );
        assert_eq!(
            slot["schemas"][0]["pages"][0]["findings"][0]["exempt_as_status_slot"],
            true
        );
        assert_eq!(
            none["schemas"][0]["pages"][0]["findings"][0].get("exempt_as_status_slot"),
            None
        );
        assert_eq!(
            most["schemas"][0]["pages"][0]["findings"][0].get("exempt_as_status_slot"),
            None,
            "price text on most pages is never exempt"
        );
    }

    /// The guard accepts a page-URL identity only where the sampled listings were captured under
    /// page URLs and the candidate keeps deriving them; the view marks exactly that finding.
    #[test]
    fn should_mark_a_url_identity_the_listings_were_captured_under_as_exempt() {
        let matrix = |captured_identity: &str, outcome: Value| -> wire::ReviewMatrix {
            let mut sampled = json!({
                "url": "https://shop.example/products/vase",
                "captured_identity": captured_identity,
            });
            for (key, value) in outcome.as_object().unwrap() {
                sampled[key] = value.clone();
            }
            decoded(json!({
                "review_id": null,
                "candidates": [{ "schema_index": 0, "pages": [{
                    "page_reference": { "kind": "persisted", "review_page_id": CrawlerReviewPageId::new().to_string() },
                    "url": "https://shop.example/products/chair", "role": "PRIMARY", "apply_ok": true,
                    "extracted": {
                        "source_listing_id": "https://shop.example/products/chair", "title": "Chair",
                        "description": [], "price": null, "price_estimate_min": null,
                        "price_estimate_max": null, "state": "Sold", "images": [], "raw_attributes": {},
                    },
                    "error": null,
                    "plausibility_findings": [{ "field": "source_listing_id", "check": "LINK_OR_PATH" }],
                    "cross_page_findings": [], "identity_agreement_findings": [], "fields": [],
                }]}],
                "removed_page_matches": [],
                "live_evaluation": {
                    "candidate_version": 3, "configuration_sha256": "x",
                    "fetched_at": "2026-11-17T12:00:00Z",
                    "captured_identity_sample": { "pages": [sampled] },
                },
                "not_evaluated_pages": [],
            }))
        };
        let finding = |matrix: wire::ReviewMatrix| {
            json!(MatrixView::of(matrix))["schemas"][0]["pages"][0]["findings"][0].clone()
        };

        let captured = finding(matrix(
            "https://shop.example/products/vase",
            json!({ "outcome": "AGREES" }),
        ));
        let coded = finding(matrix(
            "SKU-1",
            json!({ "outcome": "DIFFERS", "identities": ["https://shop.example/products/vase"] }),
        ));

        assert_eq!(captured["check"], "LINK_OR_PATH");
        assert_eq!(captured["exempt_as_captured_url_identity"], true);
        assert_eq!(coded.get("exempt_as_captured_url_identity"), None);
    }

    /// Only a sampled page whose live title the candidate changes is listed, so an unchanged
    /// sample adds nothing to the answer.
    #[test]
    fn should_list_the_sampled_pages_whose_title_the_candidate_changes() {
        let sampled = |url: &str, live: Option<&str>, candidate: Option<&str>| {
            json!({
                "url": url, "captured_identity": "1", "outcome": "AGREES",
                "live_title": live, "candidate_title": candidate,
            })
        };
        let matrix = decoded(json!({
            "review_id": null,
            "candidates": [],
            "live_evaluation": {
                "candidate_version": 3, "configuration_sha256": "x",
                "fetched_at": "2026-11-23T12:00:00Z",
                "captured_identity_sample": { "pages": [
                    sampled("https://shop.example/a", Some("Holztisch"), Some("Holztisch | VIADUKT*3")),
                    sampled("https://shop.example/b", Some("Stuhl"), Some("Stuhl")),
                    sampled("https://shop.example/c", None, Some("Lampe | VIADUKT*3")),
                ]},
            },
            "not_evaluated_pages": [],
        }));

        let view = json!(MatrixView::of(matrix));

        assert_eq!(
            view["live_evaluation"]["title_changes"],
            json!([{
                "url": "https://shop.example/a",
                "live_title": "Holztisch",
                "candidate_title": "Holztisch | VIADUKT*3",
            }])
        );
        assert!(
            view["live_evaluation"]["captured_page_losses"].is_null(),
            "a sample stored before the fields lists no loss"
        );
    }

    /// A listing captured under its URL hash whose page the candidate reads an identity from is
    /// listed apart; one captured under an identity its page showed is not.
    #[test]
    fn should_list_the_sampled_url_hash_listings_the_candidate_reads_an_identity_from() {
        let sampled = |url: &str, captured: &str, hashed: bool| {
            json!({
                "url": url, "captured_identity": captured, "captured_under_url_hash": hashed,
                "outcome": "DIFFERS", "identities": ["11067"],
            })
        };
        let matrix = decoded(json!({
            "review_id": null,
            "candidates": [],
            "live_evaluation": {
                "candidate_version": 3, "configuration_sha256": "x",
                "fetched_at": "2026-12-02T12:00:00Z",
                "captured_identity_sample": { "pages": [
                    sampled("https://shop.example/a", "9f2c", true),
                    sampled("https://shop.example/b", "SKU-1", false),
                ]},
            },
            "not_evaluated_pages": [],
        }));

        let view = json!(MatrixView::of(matrix));

        assert_eq!(
            view["live_evaluation"]["url_hash_listings"],
            json!([{
                "url": "https://shop.example/a",
                "captured_identity": "9f2c",
                "read_identity": "11067",
            }])
        );
    }

    /// kreutzer-modern.de: a review page whose listing was captured under its URL hash is listed
    /// with the identity the candidate reads from it; one the candidate reads nothing from is not.
    #[test]
    fn should_list_the_review_pages_captured_under_their_url_hash_the_candidate_reads_an_identity_from()
     {
        let page = |url: &str, identity: &str| {
            json!({
                "page_reference": { "kind": "persisted", "review_page_id": CrawlerReviewPageId::new().to_string() },
                "url": url, "role": "PRIMARY", "apply_ok": true,
                "extracted": {
                    "source_listing_id": identity, "title": "Sessel", "description": [],
                    "price": null, "price_estimate_min": null, "price_estimate_max": null,
                    "state": null, "images": [], "raw_attributes": {},
                },
                "error": null, "plausibility_findings": [], "cross_page_findings": [],
                "identity_agreement_findings": [], "fields": [],
            })
        };
        let matrix = decoded(json!({
            "review_id": null,
            "candidates": [{ "schema_index": 0, "pages": [
                page("https://shop.example/sessel", "11067"),
                page("https://shop.example/lampe", ""),
            ]}],
            "live_evaluation": {
                "candidate_version": 3, "configuration_sha256": "x",
                "fetched_at": "2026-12-03T12:00:00Z",
                "url_hash_review_pages": [
                    { "url": "https://shop.example/sessel", "captured_identity": "9f2c", "read_identity": "11067" },
                    { "url": "https://shop.example/lampe", "captured_identity": "4b1a" },
                ],
            },
            "not_evaluated_pages": [],
        }));

        let view = json!(MatrixView::of(matrix));

        assert_eq!(
            view["live_evaluation"]["url_hash_listings"],
            json!([{
                "url": "https://shop.example/sessel",
                "captured_identity": "9f2c",
                "read_identity": "11067",
            }])
        );
    }

    #[test]
    fn should_list_what_the_candidate_loses_on_sampled_captured_pages() {
        let all = json!({ "title": true, "price": true, "state": true, "images": true });
        let sampled = |url: &str, candidate: serde_json::Value| {
            json!({
                "url": url, "captured_identity": "1", "outcome": "AGREES",
                "live_fields": all, "candidate_fields": candidate,
            })
        };
        let matrix = decoded(json!({
            "review_id": null,
            "candidates": [],
            "live_evaluation": {
                "candidate_version": 3, "configuration_sha256": "x",
                "fetched_at": "2026-11-23T12:00:00Z",
                "captured_identity_sample": { "pages": [
                    sampled("https://shop.example/a", serde_json::Value::Null),
                    sampled("https://shop.example/b", json!({ "title": true, "price": true, "state": false, "images": true })),
                    sampled("https://shop.example/c", all.clone()),
                ]},
            },
            "not_evaluated_pages": [],
        }));

        let view = json!(MatrixView::of(matrix));

        assert_eq!(
            view["live_evaluation"]["captured_page_losses"],
            json!([
                { "url": "https://shop.example/a", "lost": ["page"] },
                { "url": "https://shop.example/b", "lost": ["state"] },
            ])
        );
    }
}
