//! How the URL-pattern decision an agent stages or checks reads the pages its pattern takes: the
//! fields it leaves out are as the ListingSource's live pattern has them, as update_candidate and
//! check_url_pattern both stage them. The contract is in `docs/crawler/extraction-and-review.md`.

use crate::review_mcp::wire::LiveUrlPattern;
use crate::spider::classification::listing_rows::ListingRows;
use serde_json::{Value, json};

/// The page-reading fields of an agent's URL-pattern decision, each `None` when left out.
pub(super) struct PageReadingArguments<'a> {
    pub(super) requires_product_markup: Option<bool>,
    pub(super) listing_rows: Option<&'a ListingRows>,
    /// A blank selector drops the live one.
    pub(super) product_page_selector: Option<&'a str>,
}

impl PageReadingArguments<'_> {
    /// Whether a field is left out, so the decision needs the live pattern.
    pub(super) fn leaves_any_out(&self) -> bool {
        self.requires_product_markup.is_none()
            || self.listing_rows.is_none()
            || self.product_page_selector.is_none()
    }

    /// Sets the decision's `requires_product_markup`, `listing_rows` and `product_page_selector`
    /// from the arguments, and each one left out from `live`, the ListingSource's live pattern:
    /// a pattern reads its pages one way, so the live markup flag does not carry over to a
    /// decision that gives a selector or a listing-row rule, and the live selector does not carry
    /// over to one that requires product markup or gives a rule. The live rule always carries
    /// over: the items captured under it are named by its keys, and the guard leaves a change of
    /// it to a human, so a selector given on a source with a live rule is refused by the console.
    pub(super) fn insert_into(&self, decision: &mut Value, live: Option<&LiveUrlPattern>) {
        let selector = self.product_page_selector.map(str::trim);
        let gives_selector = selector.is_some_and(|selector| !selector.is_empty());
        let gives_rows = self.listing_rows.is_some();
        let requires_product_markup = self.requires_product_markup.unwrap_or(
            !gives_selector && !gives_rows && live.is_some_and(|live| live.requires_product_markup),
        );
        decision["requires_product_markup"] = json!(requires_product_markup);
        if let Some(listing_rows) = self
            .listing_rows
            .or(live.and_then(|live| live.listing_rows.as_ref()))
        {
            decision["listing_rows"] = json!(listing_rows);
        }
        let selector = match selector {
            Some("") => None,
            Some(selector) => Some(selector.to_owned()),
            None if requires_product_markup || gives_rows => None,
            None => live
                .and_then(|live| live.product_page_selector.as_ref())
                .map(|selector| selector.as_str().to_owned()),
        };
        if let Some(selector) = selector {
            decision["product_page_selector"] = json!(selector);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::classification::listing_rows::RowKey;
    use crate::spider::classification::product_page_selector::ProductPageSelector;

    fn rows(row: &str) -> ListingRows {
        ListingRows {
            row: row.to_owned(),
            key: RowKey::Attribute {
                name: "id".to_owned(),
            },
        }
    }

    fn live(markup: bool, rows: Option<ListingRows>, selector: Option<&str>) -> LiveUrlPattern {
        LiveUrlPattern {
            requires_product_markup: markup,
            listing_rows: rows,
            product_page_selector: selector
                .map(|selector| ProductPageSelector::new(selector).expect("valid selector")),
        }
    }

    fn left_out() -> PageReadingArguments<'static> {
        PageReadingArguments {
            requires_product_markup: None,
            listing_rows: None,
            product_page_selector: None,
        }
    }

    fn decided(arguments: &PageReadingArguments<'_>, live: Option<&LiveUrlPattern>) -> Value {
        let mut decision = json!({ "type": "PATTERN" });
        arguments.insert_into(&mut decision, live);
        decision
    }

    #[test]
    fn should_keep_what_the_live_pattern_reads_when_every_field_is_left_out() {
        let markup = live(true, None, None);
        let rows_live = live(false, Some(rows("div.live")), None);
        let selector_live = live(false, None, Some("body.single-post"));

        assert_eq!(
            decided(&left_out(), Some(&markup)),
            json!({ "type": "PATTERN", "requires_product_markup": true })
        );
        assert_eq!(
            decided(&left_out(), Some(&rows_live)),
            json!({ "type": "PATTERN", "requires_product_markup": false, "listing_rows": rows("div.live") })
        );
        assert_eq!(
            decided(&left_out(), Some(&selector_live)),
            json!({ "type": "PATTERN", "requires_product_markup": false, "product_page_selector": "body.single-post" })
        );
        assert_eq!(
            decided(&left_out(), None),
            json!({ "type": "PATTERN", "requires_product_markup": false })
        );
    }

    #[test]
    fn should_not_carry_a_live_reading_over_to_a_decision_that_gives_another() {
        let selector = PageReadingArguments {
            product_page_selector: Some(" body.single-post "),
            ..left_out()
        };
        let markup = PageReadingArguments {
            requires_product_markup: Some(true),
            ..left_out()
        };

        assert_eq!(
            decided(&selector, Some(&live(true, None, None))),
            json!({ "type": "PATTERN", "requires_product_markup": false, "product_page_selector": "body.single-post" })
        );
        assert_eq!(
            decided(&markup, Some(&live(false, None, Some("body.single-post")))),
            json!({ "type": "PATTERN", "requires_product_markup": true })
        );
    }

    #[test]
    fn should_drop_the_live_selector_for_a_blank_one_and_keep_the_live_rule() {
        let blank = PageReadingArguments {
            product_page_selector: Some(" "),
            ..left_out()
        };
        let selector = PageReadingArguments {
            product_page_selector: Some("body.single-post"),
            ..left_out()
        };

        assert_eq!(
            decided(&blank, Some(&live(false, None, Some("body.single-post")))),
            json!({ "type": "PATTERN", "requires_product_markup": false })
        );
        assert_eq!(
            decided(&selector, Some(&live(false, Some(rows("div.live")), None)))["listing_rows"],
            json!(rows("div.live")),
            "the console refuses the pair, which a human decides"
        );
    }
}
