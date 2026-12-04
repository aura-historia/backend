use super::SchemaPageReference;
use crate::scraper::plausibility::PageTitleSlots;
use serde::{Deserialize, Serialize};

/// What a review page shows that a candidate schema should capture, read from the page's markup
/// when the matrix evaluated it, so the [approval guard](crate::review::approval_guard) can tell
/// a missing `price` or `description` rule from a page that has neither, and so reading a stored
/// matrix can check a letterless `title` against the page. Heuristics: they decide nothing alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSignals {
    pub page_reference: SchemaPageReference,
    pub url: String,
    /// A price element of the page's own content holds an amount with its currency, or the offers
    /// of the page's own JSON-LD item state a price above zero.
    pub shows_price_text: bool,
    /// A description element of the page's own content holds a block of prose.
    pub shows_description_block: bool,
    /// An element of the page's own content shows an availability: a status label, a cart or
    /// enquiry action the ProductListing normalization resolves, or a text-less sold marker.
    /// `false` for a page stored before it was kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shows_availability: bool,
    /// The letterless names the page shows where a product's name goes, so reading a stored
    /// matrix decides a letterless `title` as evaluating the page did. Empty for a page stored
    /// before they were kept, which leaves every letterless title implausible.
    #[serde(default, skip_serializing_if = "is_default")]
    pub titles: PageTitleSlots,
    /// The page names an image file that not every other review page names, such as a product
    /// photo. When no review page does, the shop shows no product photo and the
    /// `NO_IMAGE_ON_ANY_PAGE` check does not apply. A page stored before it was kept shows one.
    #[serde(default = "shows_own_image_unless_known")]
    pub shows_own_image: bool,
}

const fn shows_own_image_unless_known() -> bool {
    true
}

fn is_default(titles: &PageTitleSlots) -> bool {
    *titles == PageTitleSlots::default()
}
