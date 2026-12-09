//! Placeholder pages: a page of the ListingSource's product template with nothing filled in, such as
//! the WooCommerce post a shop creates before it describes the product, whose title element is
//! empty and which shows no price. Judged against the ListingSource's own cached schemas, so a page
//! of another template, where a schema's title element is missing, is never a placeholder, and a
//! page that names its product, priced or on request, never is either. Such a page fails every
//! cached schema, so [scraping keeps a never-captured one out of schema
//! authoring](crate::scraper::scraper_service::service::ScraperServiceImpl::keep_placeholder_page_out_of_authoring)
//! (`docs/crawler/extraction-and-review.md#placeholder-pages`).

use crate::review::product_markup::marks_up_one_product;
use crate::scraper::css_selector::product_schema::ProductCssSelectorSchema;
use crate::scraper::css_selector::rule::{ExtractionError, ExtractionKind, ExtractionRule};
use scraper::Html;

/// Whether `html` is a placeholder of the product template the cached `schemas` describe: at least
/// one schema is cached, the page marks up no product in its structured data, and on the page
/// every schema's title rule, a text rule, finds its element only empty while its price, estimate
/// and state rules read nothing. Fails closed: a schema without a title rule or with an attribute or
/// structured-data title rule, a title element the page lacks, and any price or availability make it
/// no placeholder: an empty title is no reason to skip schema work while the schema reads another
/// value of the item.
pub(crate) fn is_placeholder_page(html: &str, schemas: &[ProductCssSelectorSchema]) -> bool {
    if schemas.is_empty() || marks_up_one_product(html) {
        return false;
    }
    let document = Html::parse_document(html);
    schemas
        .iter()
        .all(|schema| shows_template_unfilled(schema, &document))
}

/// Whether `document` shows `schema`'s template with its title element empty and no price or
/// availability.
fn shows_template_unfilled(schema: &ProductCssSelectorSchema, document: &Html) -> bool {
    let Some(title) = &schema.title else {
        return false;
    };
    let title_found_empty = matches!(
        title.extract,
        ExtractionKind::Text | ExtractionKind::AttributeOrText { .. }
    ) && matches!(
        title.apply(document),
        Err(ExtractionError::EmptyValue { .. })
    );
    let reads_nothing = |rule: &Option<ExtractionRule>| {
        rule.as_ref()
            .is_none_or(|rule| rule.apply(document).is_err())
    };
    title_found_empty
        && reads_nothing(&schema.price)
        && reads_nothing(&schema.price_estimate_min)
        && reads_nothing(&schema.price_estimate_max)
        && reads_nothing(&schema.state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::css_selector::rule::ExtractionCardinality;

    fn rule(selector: &str) -> ExtractionRule {
        ExtractionRule {
            selector: selector.into(),
            additional_selectors: vec![],
            extract: ExtractionKind::Text,
            cardinality: ExtractionCardinality::First,
        }
    }

    /// The live schema of a WooCommerce shop such as tresor-am-roemer.com, which reads a sold
    /// notice as the state.
    fn woocommerce_schema() -> ProductCssSelectorSchema {
        ProductCssSelectorSchema {
            source_listing_id: None,
            title: Some(rule("h1.product_title")),
            description: None,
            price: Some(rule(".summary .price")),
            price_estimate_min: None,
            price_estimate_max: None,
            state: Some(rule(".stock")),
            images: None,
            raw_attributes: Default::default(),
            sanitize: Default::default(),
        }
    }

    fn page(summary: &str) -> String {
        format!(
            "<html><head><title>Tresor am Römer</title>\
             <script type=\"application/ld+json\">{{\"@context\":\"https://schema.org\",\"@type\":\"WebPage\"}}</script>\
             </head><body><div class=\"product\">\
             <div class=\"woocommerce-product-gallery__image--placeholder\">\
             <img src=\"/wp-content/uploads/2023/06/Platzhalter.png\" alt=\"Produktbild wird erwartet\"></div>\
             <div class=\"summary entry-summary\">{summary}\
             <div class=\"product_meta\"><span class=\"sku_wrapper\">Artikelnummer: <span class=\"sku\">63b01ca792f2</span></span>\
             <span class=\"posted_in\">Kategorie: <a href=\"/produkt-kategorie/12878ab2/\">12878AB2</a></span></div>\
             </div></div></body></html>"
        )
    }

    /// tresor's `/produkt/158157/`: the template's title and price elements are empty.
    const PLACEHOLDER: &str =
        "<h1 class=\"product_title entry-title\"><br /></h1><p class=\"price\"></p>";

    #[test]
    fn should_read_the_unfilled_product_template_as_a_placeholder() {
        assert!(is_placeholder_page(
            &page(PLACEHOLDER),
            &[woocommerce_schema()]
        ));
    }

    #[rstest::rstest]
    #[case::a_priced_product(
        "<h1 class=\"product_title entry-title\">ADLER. Der Adler mit weißen Augenkreisen.</h1>\
         <p class=\"price\"><span class=\"woocommerce-Price-amount amount\">250,00&nbsp;€</span></p>"
    )]
    #[case::a_product_on_request(
        "<h1 class=\"product_title entry-title\">Biedermeier-Sekretär, Kirschbaum</h1>\
         <p class=\"price\"></p><p class=\"enquiry\">Preis auf Anfrage</p>"
    )]
    #[case::a_price_without_a_title(
        "<h1 class=\"product_title entry-title\"></h1>\
         <p class=\"price\"><span class=\"amount\">80,00&nbsp;€</span></p>"
    )]
    #[case::an_availability_without_a_title(
        "<h1 class=\"product_title entry-title\"></h1><p class=\"price\"></p>\
         <p class=\"stock\">Verkauft</p>"
    )]
    #[case::another_template_without_the_title_element(
        "<h2 class=\"listing-heading\">Neuzugänge</h2><p class=\"price\"></p>"
    )]
    fn should_not_read_a_page_that_names_or_prices_a_product_or_has_another_template_as_a_placeholder(
        #[case] summary: &str,
    ) {
        assert!(!is_placeholder_page(
            &page(summary),
            &[woocommerce_schema()]
        ));
    }

    #[test]
    fn should_not_read_a_page_describing_a_product_by_its_structured_data_as_a_placeholder() {
        let html = page(PLACEHOLDER).replace(
            "\"@type\":\"WebPage\"",
            "\"@type\":\"Product\",\"name\":\"Kupferstich Frankfurt\"",
        );

        assert!(!is_placeholder_page(&html, &[woocommerce_schema()]));
    }

    /// A page that marks up one product is no placeholder, even when the product's markup would
    /// not pass for the page's own: a removal needs no doubt about the markup.
    #[test]
    fn should_not_read_a_page_marking_up_a_product_of_another_url_as_a_placeholder() {
        let html = page(PLACEHOLDER).replace(
            "\"@type\":\"WebPage\"",
            "\"@type\":\"Product\",\"url\":\"https://tresor.example/produkt/158158/\"",
        );

        assert!(!is_placeholder_page(&html, &[woocommerce_schema()]));
    }

    /// Without a cached schema, or with one it cannot judge by, nothing says what the template
    /// would show, so no page is a placeholder.
    #[test]
    fn should_fail_closed_without_a_schema_whose_title_text_it_can_judge() {
        let without_title = ProductCssSelectorSchema {
            title: None,
            ..woocommerce_schema()
        };
        let attribute_title = ProductCssSelectorSchema {
            title: Some(ExtractionRule {
                extract: ExtractionKind::Attribute {
                    name: "content".into(),
                },
                ..rule("meta[property='og:title']")
            }),
            ..woocommerce_schema()
        };

        for schemas in [vec![], vec![without_title], vec![attribute_title]] {
            assert!(!is_placeholder_page(&page(PLACEHOLDER), &schemas));
        }
    }

    /// Every cached schema must see its template unfilled: one that fits the page another way
    /// leaves the page to authoring.
    #[test]
    fn should_need_every_cached_schema_to_see_its_template_unfilled() {
        let gallery = ProductCssSelectorSchema {
            title: Some(rule(".product_meta .sku")),
            ..woocommerce_schema()
        };

        assert!(!is_placeholder_page(
            &page(PLACEHOLDER),
            &[woocommerce_schema(), gallery]
        ));
    }
}
