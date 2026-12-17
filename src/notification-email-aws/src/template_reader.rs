use crate::template_mapping::{EmailLanguage, EmailTemplateType, template_path};
use application::error::box_error;
use handlebars::Handlebars;
use notification_service::ports::notification_channel_sender::NotificationChannelSendError;
use serde_json::Value;
use std::path::Path;

/// A compiled template that cannot be loaded. It names the template, never its content.
#[derive(Debug, thiserror::Error)]
pub enum EmailTemplateLoadError {
    #[error("email template {template} cannot be read")]
    Unreadable {
        template: String,
        #[source]
        source: std::io::Error,
    },
    #[error("email template {template} is not valid Handlebars")]
    Invalid {
        template: String,
        #[source]
        source: Box<handlebars::TemplateError>,
    },
}

/// Every compiled email template, read from the template directory and compiled once at
/// startup, so a missing or broken template stops the process instead of failing deliveries.
pub(crate) struct TemplateReader {
    handlebars: Handlebars<'static>,
}

impl TemplateReader {
    pub(crate) fn load(directory: &Path) -> Result<Self, EmailTemplateLoadError> {
        let mut handlebars = Handlebars::new();
        for template_type in EmailTemplateType::ALL {
            for language in EmailLanguage::ALL {
                let template = template_path(template_type, language);
                let source =
                    std::fs::read_to_string(directory.join(&template)).map_err(|source| {
                        EmailTemplateLoadError::Unreadable {
                            template: template.clone(),
                            source,
                        }
                    })?;
                handlebars
                    .register_template_string(&template, source)
                    .map_err(|source| EmailTemplateLoadError::Invalid {
                        template,
                        source: Box::new(source),
                    })?;
            }
        }
        Ok(Self { handlebars })
    }

    pub(crate) fn render(
        &self,
        template_type: EmailTemplateType,
        language: EmailLanguage,
        data: &Value,
    ) -> Result<String, NotificationChannelSendError> {
        self.handlebars
            .render(&template_path(template_type, language), data)
            .map_err(|source| NotificationChannelSendError::Permanent {
                code: "TEMPLATE_RENDER_FAILED",
                source: box_error(source),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{rendered_hrefs, template_root};
    use serde_json::json;

    /// The test helpers render template text in Handlebars strict mode, which delivery does not use.
    fn render_template(
        handlebars: &Handlebars<'static>,
        template: &str,
        data: &Value,
    ) -> Result<String, NotificationChannelSendError> {
        handlebars
            .render_template(template, data)
            .map_err(|source| NotificationChannelSendError::Permanent {
                code: "TEMPLATE_RENDER_FAILED",
                source: box_error(source),
            })
    }

    #[test]
    fn should_render_the_template_of_the_type_and_language_from_the_template_root()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = template_root(
            "<p>{{title}}</p>",
            &[(
                "watchlist/product-update/price/de.html",
                Some("<p>Preis: {{title}}</p>"),
            )],
        )?;
        let templates = TemplateReader::load(&root)?;

        let rendered = templates.render(
            EmailTemplateType::WatchlistUpdatePrice,
            EmailLanguage::De,
            &json!({ "title": "Bronze Vase" }),
        )?;

        assert_eq!("<p>Preis: Bronze Vase</p>", rendered);
        Ok(())
    }

    #[test]
    fn should_refuse_to_load_when_a_template_is_missing() -> std::io::Result<()> {
        let root = template_root("<p></p>", &[("content-notice/receipt/it.html", None)])?;

        let error = TemplateReader::load(&root).err().expect("missing template");

        assert!(matches!(error, EmailTemplateLoadError::Unreadable { .. }));
        assert_eq!(
            "email template content-notice/receipt/it.html cannot be read",
            error.to_string()
        );
        Ok(())
    }

    #[test]
    fn should_refuse_to_load_a_template_that_is_not_valid_handlebars() -> std::io::Result<()> {
        let root = template_root(
            "<p></p>",
            &[("search-filter/digest/fr.html", Some("{{#if"))],
        )?;

        assert!(matches!(
            TemplateReader::load(&root),
            Err(EmailTemplateLoadError::Invalid { template, .. })
                if template == "search-filter/digest/fr.html"
        ));
        Ok(())
    }

    #[test]
    fn should_return_a_permanent_safe_code_when_a_template_cannot_render()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = template_root("{{lookup}}", &[])?;
        let templates = TemplateReader::load(&root)?;

        assert!(matches!(
            templates.render(
                EmailTemplateType::WatchlistUpdatePrice,
                EmailLanguage::En,
                &json!({})
            ),
            Err(NotificationChannelSendError::Permanent {
                code: "TEMPLATE_RENDER_FAILED",
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn should_render_every_localized_product_listing_template_with_delivery_contract_data()
    -> Result<(), NotificationChannelSendError> {
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let data = json!({
            "first_name": "Ada",
            "listing_source_name": "Aster Antiques",
            "listing_source_partner": true,
            "title": "Bronze Vase",
            "image_url": "https://images.example.test/bronze-vase.jpg",
            "product_listing_url": "https://aura-historia.com/en/products/bronze-vase-a1b2c3",
            "home_url": "https://aura-historia.com/en",
            "watchlist_url": "https://aura-historia.com/en/me/watchlist",
            "old_availability": "Available",
            "new_availability": "In stock",
            "old_price": "100,00 €",
            "new_price": "90,00 €",
        });

        for contract in product_listing_template_contracts() {
            let rendered = render_template(&handlebars, contract.template, &data)?;

            assert!(
                !rendered.contains("{{"),
                "{} left an unresolved Handlebars expression",
                contract.path
            );
            for marker in contract.required_markers {
                assert!(
                    rendered.contains(marker),
                    "{} did not render required delivery value {marker:?}",
                    contract.path
                );
            }
            for link in rendered.split("<a href=\"").skip(1) {
                assert!(
                    link.starts_with("https://aura-historia.com/") || link.starts_with("mailto:"),
                    "{} links outside Aura Historia: {}",
                    contract.path,
                    link.split('"').next().unwrap_or_default()
                );
            }
            let partner_tag = partner_tag(contract.path);
            assert!(
                rendered.contains(partner_tag),
                "{} did not tag a partner with {partner_tag:?}",
                contract.path
            );
            let mut non_partner = data.clone();
            non_partner["listing_source_partner"] = json!(false);
            assert!(
                !render_template(&handlebars, contract.template, &non_partner)?.contains('✓'),
                "{} tagged a non-partner",
                contract.path
            );
        }

        Ok(())
    }

    /// The webapp badge's label in each e-mail language; never "verified".
    fn partner_tag(path: &str) -> &'static str {
        match path.rsplit('/').next() {
            Some("fr.mjml") => "✓ PARTENAIRE",
            Some("es.mjml") => "✓ SOCIO",
            Some("de.mjml" | "en.mjml" | "it.mjml") => "✓ PARTNER",
            _ => panic!("{path} is not a localized e-mail template"),
        }
    }

    #[rstest::rstest]
    #[case("de")]
    #[case("en")]
    #[case("es")]
    #[case("fr")]
    #[case("it")]
    fn should_tag_only_partner_cards_in_the_digest(
        #[case] language: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (path, template) = digest_template(language)?;
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let rendered = render_template(
            &handlebars,
            &template,
            &digest_data(vec![
                digest_card("Aster Antiques", true, None),
                digest_card("Brocante du Midi", false, None),
            ]),
        )?;

        assert_eq!(1, rendered.matches(partner_tag(&path)).count());
        assert_eq!(1, rendered.matches('✓').count());
        let tagged = rendered
            .split("Aster Antiques")
            .nth(1)
            .ok_or("partner card rendered")?;
        assert!(
            tagged
                .split("Brocante du Midi")
                .next()
                .is_some_and(|card| card.contains('✓'))
        );
        Ok(())
    }

    fn digest_template(language: &str) -> std::io::Result<(String, String)> {
        let path = format!("mjml/search-filter/digest/{language}.mjml");
        let template = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(&path),
        )?;
        Ok((path, template))
    }

    fn digest_card(name: &str, partner: bool, image_url: Option<&str>) -> Value {
        json!({
            "listing_source_name": name,
            "listing_source_partner": partner,
            "product_listing_url": "https://aura-historia.com/en/products/bronze-vase-a1b2c3",
            "title": "Bronze Vase",
            "image_url": image_url,
            "price": null,
            "availability": null,
            "searches": [{ "id": "f1", "name": "Art Nouveau", "url": "https://aura-historia.com/en/me/search-filter/f1" }],
        })
    }

    fn digest_data(listings: Vec<Value>) -> Value {
        json!({
            "first_name": null,
            "home_url": "https://aura-historia.com/en",
            "match_count": listings.len(),
            "listing_count": listings.len(),
            "preview_count": listings.len(),
            "preview_limit": 20,
            "has_more": false,
            "groups": [{ "id": "f1", "name": "Art Nouveau", "url": "https://aura-historia.com/en/me/search-filter/f1", "match_count": listings.len() }],
            "listings": listings,
            "results_url": "https://aura-historia.com/en/me/search-filters",
            "settings_url": "https://aura-historia.com/en/me/search-filters",
        })
    }

    /// `html` without its Outlook-only conditional blocks (`<!--[if mso]>…<![endif]-->`).
    fn outside_outlook(html: &str) -> String {
        let mut rest = html;
        let mut kept = String::with_capacity(html.len());
        while let Some(start) = rest.find("<!--[if mso]>") {
            kept.push_str(&rest[..start]);
            rest = rest[start..]
                .split_once("<![endif]-->")
                .map_or("", |(_, after)| after);
        }
        kept.push_str(rest);
        kept
    }

    /// A listing photo that fails to load must leave the image ground, not a broken-image
    /// icon, so outside Outlook (which draws no CSS backgrounds) it is a CSS background on
    /// the ground colour and never an `<img>` (issue #3343).
    #[test]
    fn should_draw_every_listing_photo_as_a_background_on_the_image_ground_outside_outlook()
    -> Result<(), Box<dyn std::error::Error>> {
        const IMAGE: &str = "https://images.example.test/bronze-vase.jpg?v=1&w=800";
        // IMAGE as Handlebars writes it into an attribute.
        const RENDERED: &str =
            "https://images.example.test/bronze-vase.jpg?v&#x3D;1&amp;w&#x3D;800";
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let mut rendered = Vec::new();
        for contract in product_listing_template_contracts() {
            rendered.push((
                contract.path.to_owned(),
                render_template(&handlebars, contract.template, &product_data(Some(IMAGE)))?,
            ));
        }
        for language in ["de", "en", "es", "fr", "it"] {
            let (path, template) = digest_template(language)?;
            let data = digest_data(vec![digest_card("Aster Antiques", false, Some(IMAGE))]);
            rendered.push((path, render_template(&handlebars, &template, &data)?));
        }

        for (path, html) in rendered {
            let other_clients = outside_outlook(&html);
            assert!(
                other_clients.contains(&format!(
                    "background:#E6DDCD url('{RENDERED}') center / cover no-repeat;\
                     background-color:#E6DDCD;background-image:url('{RENDERED}');"
                )),
                "{path} does not draw the photo on the image ground"
            );
            assert!(
                !other_clients.contains(&format!("src=\"{RENDERED}\"")),
                "{path} shows the photo as an <img> outside Outlook"
            );
            let frame = if path.contains("/digest/") {
                "ah-grid-photo"
            } else {
                "ah-photo"
            };
            assert!(
                html.split_once(&format!("<!--[if mso]><img src=\"{RENDERED}\""))
                    .and_then(|(_, outlook)| outlook.split_once("<![endif]-->"))
                    .is_some_and(|(_, after)| after
                        .starts_with(&format!("<!--[if !mso]><!--><div class=\"{frame}\""))),
                "{path} does not split the photo between Outlook and the other clients"
            );
        }
        Ok(())
    }

    /// A listing without a photo keeps the design's empty state (no photo row on a single card,
    /// the NO IMAGE placeholder in the digest) and draws no background or Outlook image.
    #[test]
    fn should_draw_no_photo_when_the_listing_has_no_image() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let mut rendered = Vec::new();
        for contract in product_listing_template_contracts() {
            rendered.push((
                contract.path.to_owned(),
                render_template(&handlebars, contract.template, &product_data(None))?,
            ));
        }
        for language in ["de", "en", "es", "fr", "it"] {
            let (path, template) = digest_template(language)?;
            let data = digest_data(vec![digest_card("Aster Antiques", false, None)]);
            let html = render_template(&handlebars, &template, &data)?;
            assert!(
                html.contains("<div class=\"ah-grid-photo\" style=\"height:188px;"),
                "{path} does not draw the NO IMAGE placeholder"
            );
            rendered.push((path, html));
        }

        for (path, html) in rendered {
            assert!(
                !html.contains("background-image")
                    && !html.contains("url('")
                    && !html.contains("<!--[if mso]><img"),
                "{path} draws a photo for a listing without one"
            );
        }
        Ok(())
    }

    /// A digest card names the listing's price and availability between its title and its
    /// provider, and draws neither the row nor a stray separator for what the listing lacks.
    #[test]
    fn should_show_the_price_and_availability_of_a_digest_card_only_when_it_has_them()
    -> Result<(), Box<dyn std::error::Error>> {
        const PRICE: &str = "<strong style=\"font-weight:600;\">4.800,00 €</strong>";
        const SEPARATOR: &str = "&middot; </span>";
        const FACTS_ROW: &str = "font-size:15px;line-height:1.4;color:#170D0E;padding-bottom:8px;";
        const AVAILABILITY: &str =
            "<span style=\"font-size:13px;color:#6B5E58;\">Reserviert</span>";
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        for language in ["de", "en", "es", "fr", "it"] {
            let (path, template) = digest_template(language)?;
            let render = |price: Option<&str>, availability: Option<&str>| {
                let mut card = digest_card("Aster Antiques", false, None);
                card["price"] = json!(price);
                card["availability"] = json!(availability);
                render_template(&handlebars, &template, &digest_data(vec![card]))
            };

            let both = render(Some("4.800,00 €"), Some("Reserviert"))?;
            let title = both.find("Bronze Vase</div></a>").ok_or("title")?;
            let price = both.find(PRICE).ok_or("price")?;
            let separator = both.find(SEPARATOR).ok_or("separator")?;
            let availability = both.find(AVAILABILITY).ok_or("availability")?;
            let provider = both.find("Aster Antiques").ok_or("provider")?;
            assert!(
                title < price
                    && price < separator
                    && separator < availability
                    && availability < provider,
                "{path} does not order title, price, availability and provider"
            );

            let price_only = render(Some("4.800,00 €"), None)?;
            assert!(both.contains(FACTS_ROW), "{path} lacks the facts row");
            assert!(price_only.contains(PRICE), "{path} lacks the price");
            assert!(
                !price_only.contains(SEPARATOR),
                "{path} draws a separator without availability"
            );

            let availability_only = render(None, Some("Reserviert"))?;
            assert!(
                availability_only.contains(AVAILABILITY),
                "{path} lacks the availability"
            );
            assert!(
                !availability_only.contains(SEPARATOR)
                    && !availability_only.contains("font-weight:600"),
                "{path} draws a separator or price without a price"
            );

            let neither = render(None, None)?;
            assert!(
                !neither.contains(FACTS_ROW),
                "{path} draws an empty facts row"
            );
        }
        Ok(())
    }

    /// Delivery data for the single listing templates, with the listing's photo URL.
    fn product_data(image_url: Option<&str>) -> Value {
        json!({
            "first_name": "Ada",
            "listing_source_name": "Aster Antiques",
            "listing_source_partner": false,
            "title": "Bronze Vase",
            "image_url": image_url,
            "product_listing_url": "https://aura-historia.com/en/products/bronze-vase-a1b2c3",
            "home_url": "https://aura-historia.com/en",
            "watchlist_url": "https://aura-historia.com/en/me/watchlist",
            "old_availability": "Available",
            "new_availability": "In stock",
            "old_price": "100,00 €",
            "new_price": "90,00 €",
        })
    }

    struct ProductListingTemplateContract {
        path: &'static str,
        template: &'static str,
        required_markers: &'static [&'static str],
    }

    fn product_listing_template_contracts() -> [ProductListingTemplateContract; 10] {
        const AVAILABILITY_MARKERS: &[&str] = &[
            "Ada",
            "Aster Antiques",
            "Bronze Vase",
            "https://images.example.test/bronze-vase.jpg",
            "https://aura-historia.com/en/products/bronze-vase-a1b2c3",
            "https://aura-historia.com/en\"",
            "https://aura-historia.com/en/me/watchlist",
            "Available",
            "In stock",
        ];
        const PRICE_MARKERS: &[&str] = &[
            "Ada",
            "Aster Antiques",
            "Bronze Vase",
            "https://images.example.test/bronze-vase.jpg",
            "https://aura-historia.com/en/products/bronze-vase-a1b2c3",
            "https://aura-historia.com/en\"",
            "https://aura-historia.com/en/me/watchlist",
            "100,00 €",
            "90,00 €",
        ];

        [
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/availability/de.mjml",
                template: include_str!(
                    "../../../mjml/watchlist/product-update/availability/de.mjml"
                ),
                required_markers: AVAILABILITY_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/availability/en.mjml",
                template: include_str!(
                    "../../../mjml/watchlist/product-update/availability/en.mjml"
                ),
                required_markers: AVAILABILITY_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/availability/es.mjml",
                template: include_str!(
                    "../../../mjml/watchlist/product-update/availability/es.mjml"
                ),
                required_markers: AVAILABILITY_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/availability/fr.mjml",
                template: include_str!(
                    "../../../mjml/watchlist/product-update/availability/fr.mjml"
                ),
                required_markers: AVAILABILITY_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/availability/it.mjml",
                template: include_str!(
                    "../../../mjml/watchlist/product-update/availability/it.mjml"
                ),
                required_markers: AVAILABILITY_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/price/de.mjml",
                template: include_str!("../../../mjml/watchlist/product-update/price/de.mjml"),
                required_markers: PRICE_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/price/en.mjml",
                template: include_str!("../../../mjml/watchlist/product-update/price/en.mjml"),
                required_markers: PRICE_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/price/es.mjml",
                template: include_str!("../../../mjml/watchlist/product-update/price/es.mjml"),
                required_markers: PRICE_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/price/fr.mjml",
                template: include_str!("../../../mjml/watchlist/product-update/price/fr.mjml"),
                required_markers: PRICE_MARKERS,
            },
            ProductListingTemplateContract {
                path: "mjml/watchlist/product-update/price/it.mjml",
                template: include_str!("../../../mjml/watchlist/product-update/price/it.mjml"),
                required_markers: PRICE_MARKERS,
            },
        ]
    }

    const PARTNERSHIP_TEMPLATES: [(&str, &str); 10] = [
        (
            "approval/de",
            include_str!("../../../mjml/partnership-application/approval/de.mjml"),
        ),
        (
            "approval/en",
            include_str!("../../../mjml/partnership-application/approval/en.mjml"),
        ),
        (
            "approval/es",
            include_str!("../../../mjml/partnership-application/approval/es.mjml"),
        ),
        (
            "approval/fr",
            include_str!("../../../mjml/partnership-application/approval/fr.mjml"),
        ),
        (
            "approval/it",
            include_str!("../../../mjml/partnership-application/approval/it.mjml"),
        ),
        (
            "rejection/de",
            include_str!("../../../mjml/partnership-application/rejection/de.mjml"),
        ),
        (
            "rejection/en",
            include_str!("../../../mjml/partnership-application/rejection/en.mjml"),
        ),
        (
            "rejection/es",
            include_str!("../../../mjml/partnership-application/rejection/es.mjml"),
        ),
        (
            "rejection/fr",
            include_str!("../../../mjml/partnership-application/rejection/fr.mjml"),
        ),
        (
            "rejection/it",
            include_str!("../../../mjml/partnership-application/rejection/it.mjml"),
        ),
    ];

    #[test]
    fn should_render_every_partnership_template_with_delivery_contract_data()
    -> Result<(), NotificationChannelSendError> {
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let data = json!({
            "first_name": "Ada",
            "party_name": "Aster Antiques GmbH",
            "listing_source_name": "aster-antiques.example",
            "image_url": null,
            "home_url": "https://aura-historia.com/en",
            "partner_dashboard_url": "https://aura-historia.com/en/partners/applications",
            "notification_type": "partnership_application_approval",
        });

        for (path, template) in PARTNERSHIP_TEMPLATES {
            let rendered = render_template(&handlebars, template, &data)?;
            assert!(
                !rendered.contains("{{"),
                "{path} left an unresolved expression"
            );
            for marker in ["Ada", "Aster Antiques GmbH", "aster-antiques.example"] {
                assert!(
                    rendered.contains(marker),
                    "{path} did not render {marker:?}"
                );
            }
            assert_eq!(
                path.starts_with("approval"),
                rendered.contains("https://aura-historia.com/en/partners/applications"),
                "{path} links the partner dashboard only on approval"
            );
        }
        Ok(())
    }

    /// The content notice receipt templates in the order de, en, es, fr, it.
    const CONTENT_NOTICE_RECEIPT_TEMPLATES: [&str; 5] = [
        include_str!("../../../mjml/content-notice/receipt/de.mjml"),
        include_str!("../../../mjml/content-notice/receipt/en.mjml"),
        include_str!("../../../mjml/content-notice/receipt/es.mjml"),
        include_str!("../../../mjml/content-notice/receipt/fr.mjml"),
        include_str!("../../../mjml/content-notice/receipt/it.mjml"),
    ];

    /// The content notice approval templates in the order de, en, es, fr, it.
    const CONTENT_NOTICE_APPROVED_TEMPLATES: [&str; 5] = [
        include_str!("../../../mjml/content-notice/approved/de.mjml"),
        include_str!("../../../mjml/content-notice/approved/en.mjml"),
        include_str!("../../../mjml/content-notice/approved/es.mjml"),
        include_str!("../../../mjml/content-notice/approved/fr.mjml"),
        include_str!("../../../mjml/content-notice/approved/it.mjml"),
    ];

    /// The content notice rejection templates in the order de, en, es, fr, it.
    const CONTENT_NOTICE_REJECTED_TEMPLATES: [&str; 5] = [
        include_str!("../../../mjml/content-notice/rejected/de.mjml"),
        include_str!("../../../mjml/content-notice/rejected/en.mjml"),
        include_str!("../../../mjml/content-notice/rejected/es.mjml"),
        include_str!("../../../mjml/content-notice/rejected/fr.mjml"),
        include_str!("../../../mjml/content-notice/rejected/it.mjml"),
    ];

    const NEWSLETTER_CONFIRMATION_TEMPLATES: [&str; 5] = [
        include_str!("../../../mjml/newsletter/confirmation/de.mjml"),
        include_str!("../../../mjml/newsletter/confirmation/en.mjml"),
        include_str!("../../../mjml/newsletter/confirmation/es.mjml"),
        include_str!("../../../mjml/newsletter/confirmation/fr.mjml"),
        include_str!("../../../mjml/newsletter/confirmation/it.mjml"),
    ];

    /// Text a notifier typed into a notice. None of it may reach a receipt.
    const SUBMITTER_MARKERS: [&str; 4] = [
        "MarkerName",
        "marker-email@submitter.example",
        "MarkerExplanation",
        "marker-url.example",
    ];

    /// A stored notice whose submitter-typed fields carry [`SUBMITTER_MARKERS`].
    /// `listing` is the listed title of a notice about one listing; `None` makes it a notice
    /// about the whole provider.
    fn content_notice(
        listing: Option<Option<&str>>,
    ) -> Result<content_notice_core::content_notice::ContentNotice, Box<dyn std::error::Error>>
    {
        use content_notice_core::{
            additional_url::{AdditionalUrl, AdditionalUrls},
            content_notice::{ContentNotice, NewContentNotice},
            content_notice_id::ContentNoticeId,
            content_notice_target::{
                ContentNoticeTarget, ListingSourceSnapshot, ProductListingSnapshot,
                ProductListingTitleSnapshot, TargetSnapshot,
            },
            good_faith_statement_version::GoodFaithStatementVersion,
            notice_explanation::NoticeExplanation,
            reason_category::ReasonCategory,
            submitter::{Submitter, SubmitterEmail, SubmitterName},
            submitter_role::SubmitterRole,
        };
        use listing_source_core::{ListingSourceId, ListingSourceName};
        use product_listing_core::product_listing_id::ProductListingId;

        let listing_source_id = ListingSourceId::new();
        let (target, product_listing) = match listing {
            Some(title) => (
                ContentNoticeTarget::ProductListing {
                    product_listing_id: ProductListingId::new(),
                    listing_source_id,
                },
                Some(ProductListingSnapshot {
                    title: title
                        .map(ProductListingTitleSnapshot::try_from)
                        .transpose()?,
                    url: url::Url::parse("https://antik.example/vase")?,
                }),
            ),
            None => (
                ContentNoticeTarget::ListingSource { listing_source_id },
                None,
            ),
        };
        Ok(ContentNotice::submit(NewContentNotice {
            id: ContentNoticeId::new(),
            target,
            target_snapshot: TargetSnapshot {
                listing_source: ListingSourceSnapshot {
                    name: ListingSourceName::try_from("Antik <Shop>")?,
                    url: Some(url::Url::parse("https://antik.example/")?),
                    partner: true,
                },
                product_listing,
            },
            submitter_role: SubmitterRole::RightsHolder,
            reason_category: ReasonCategory::RightsInfringement,
            explanation: Some(NoticeExplanation::try_from(
                "MarkerExplanation: see https://marker-url.example/",
            )?),
            additional_urls: AdditionalUrls::try_from(vec![AdditionalUrl::try_from(
                "https://marker-url.example/photo",
            )?])?,
            submitter: Submitter {
                name: Some(SubmitterName::try_from("MarkerName")?),
                email: Some(SubmitterEmail::try_from("marker-email@submitter.example")?),
                language: localization::Language::De,
            },
            good_faith_statement_version: GoodFaithStatementVersion::GoodFaithV1,
        })?)
    }

    /// `notice` decided at 2026-12-16 09:15 UTC: approved, or rejected with `reason`.
    fn decided_notice(
        mut notice: content_notice_core::content_notice::ContentNotice,
        reason: Option<&str>,
    ) -> Result<content_notice_core::content_notice::ContentNotice, Box<dyn std::error::Error>>
    {
        use content_notice_core::{
            content_notice_decision::{
                ContentNoticeDecision, ContentNoticeDecisionOutcome, ContentNoticeRemovalEffect,
            },
            rejection_reason::RejectionReason,
        };

        notice.decide(ContentNoticeDecision {
            outcome: match reason {
                None => ContentNoticeDecisionOutcome::Approved {
                    effect: ContentNoticeRemovalEffect::Removed,
                },
                Some(reason) => ContentNoticeDecisionOutcome::Rejected {
                    reason: RejectionReason::try_from(reason)?,
                },
            },
            decided_at: time::macros::datetime!(2026-12-16 09:15:30 UTC),
            decided_by: user_core::user_id::UserId::new(),
        })?;
        Ok(notice)
    }

    /// An external kind's templates (de, en, es, fr, it), sample content and the text its
    /// rendered email must contain.
    struct ExternalTemplateFixture {
        templates: [&'static str; 5],
        content: notification_core::external_email::ExternalEmailContent,
        expected: Vec<String>,
    }

    /// Every external kind must have a fixture; a new kind does not compile until it does.
    fn external_template_fixture(
        template: notification_core::external_email::ExternalEmailTemplate,
    ) -> Result<ExternalTemplateFixture, Box<dyn std::error::Error>> {
        use notification_core::external_email::{
            ContentNoticeReceipt, ExternalEmailContent, ExternalEmailTemplate,
            NewsletterConfirmation,
        };
        Ok(match template {
            ExternalEmailTemplate::ContentNoticeReceipt => {
                let notice = content_notice(Some(Some("Jugendstil-Vase")))?;
                ExternalTemplateFixture {
                    templates: CONTENT_NOTICE_RECEIPT_TEMPLATES,
                    content: ExternalEmailContent::ContentNoticeReceipt(
                        ContentNoticeReceipt::for_notice(&notice, time::OffsetDateTime::UNIX_EPOCH),
                    ),
                    expected: vec![
                        notice.id().to_string(),
                        "Antik &lt;Shop&gt;".to_owned(),
                        "Jugendstil-Vase".to_owned(),
                        "1970".to_owned(),
                    ],
                }
            }
            ExternalEmailTemplate::ContentNoticeApproved => {
                let notice = decided_notice(content_notice(Some(Some("Jugendstil-Vase")))?, None)?;
                ExternalTemplateFixture {
                    templates: CONTENT_NOTICE_APPROVED_TEMPLATES,
                    content: ExternalEmailContent::content_notice_decision(&notice)
                        .ok_or("a decided notice has a decision email")?,
                    expected: vec![
                        notice.id().to_string(),
                        "Antik &lt;Shop&gt;".to_owned(),
                        "Jugendstil-Vase".to_owned(),
                        "09:15 UTC".to_owned(),
                    ],
                }
            }
            ExternalEmailTemplate::ContentNoticeRejected => {
                let notice = decided_notice(content_notice(None)?, Some("Kein <b>Verstoß</b>."))?;
                ExternalTemplateFixture {
                    templates: CONTENT_NOTICE_REJECTED_TEMPLATES,
                    content: ExternalEmailContent::content_notice_decision(&notice)
                        .ok_or("a decided notice has a decision email")?,
                    expected: vec![
                        notice.id().to_string(),
                        "Antik &lt;Shop&gt;".to_owned(),
                        "Kein &lt;b&gt;Verstoß&lt;".to_owned(),
                        "09:15 UTC".to_owned(),
                    ],
                }
            }
            ExternalEmailTemplate::NewsletterConfirmation => ExternalTemplateFixture {
                templates: NEWSLETTER_CONFIRMATION_TEMPLATES,
                content: ExternalEmailContent::NewsletterConfirmation(NewsletterConfirmation {
                    confirmation_id:
                        user_core::newsletter_confirmation_id::NewsletterConfirmationId::new(),
                }),
                expected: vec!["/newsletter/confirm#token&#x3D;".to_owned()],
            },
        })
    }

    #[test]
    fn should_render_every_external_template_in_strict_mode_without_account_links()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::external_template::{external_template_data, external_template_type};
        use localization::Language;
        use notification_core::{
            external_email::{ExternalEmailRecipient, ExternalEmailTemplate},
            external_email_message_id::ExternalEmailMessageId,
            notification_delivery_id::NotificationDeliveryId,
        };
        use notification_service::ports::notification_delivery_repository::ExternalEmailDeliverySource;
        use strum::IntoEnumIterator;

        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let languages = [
            EmailLanguage::De,
            EmailLanguage::En,
            EmailLanguage::Es,
            EmailLanguage::Fr,
            EmailLanguage::It,
        ];
        for template in ExternalEmailTemplate::iter() {
            let ExternalTemplateFixture {
                templates,
                content,
                expected,
            } = external_template_fixture(template)?;
            let template_type = external_template_type(&content);
            // Ja has no email language and falls back to the English template.
            for language in [
                Language::De,
                Language::En,
                Language::Es,
                Language::Fr,
                Language::It,
                Language::Ja,
            ] {
                let email_language = EmailLanguage::resolve(language);
                let template = languages
                    .iter()
                    .position(|candidate| *candidate == email_language)
                    .map(|index| templates[index])
                    .ok_or("every email language has a template")?;
                let source = ExternalEmailDeliverySource {
                    notification_delivery_id: NotificationDeliveryId::new(),
                    external_email_message_id: ExternalEmailMessageId::new(),
                    recipient: ExternalEmailRecipient::try_from("notifier@example.test")?,
                    language,
                    content: content.clone(),
                };
                let data = external_template_data(
                    &source,
                    "https://aura-historia.com",
                    &crate::test_support::token_key(),
                );

                let rendered = render_template(&handlebars, template, &data)?;

                assert!(
                    !rendered.contains("{{"),
                    "{template_type:?} left an expression"
                );
                for text in &expected {
                    assert!(
                        rendered.contains(text.as_str()),
                        "{template_type:?} in {email_language:?} lost {text:?}"
                    );
                }
                for link in rendered.split("<a href=\"").skip(1) {
                    let link = link.split('"').next().unwrap_or_default();
                    assert!(
                        link.starts_with("https://aura-historia.com/")
                            || link.starts_with("mailto:"),
                        "{template_type:?} links outside Aura Historia: {link}"
                    );
                    assert!(
                        !link.contains("/me/") && !link.ends_with("/me"),
                        "{template_type:?} links to an account page: {link}"
                    );
                }
                // The tagged home link, and the untagged double opt-in link of a newsletter
                // confirmation.
                let allowed_links = ["home_url", "confirmation_url"]
                    .into_iter()
                    .filter_map(|variable| data[variable].as_str())
                    .collect::<Vec<_>>();
                let web_app_links = rendered_hrefs(&rendered)
                    .into_iter()
                    .filter(|href| href.starts_with("https://aura-historia.com"))
                    .collect::<Vec<_>>();
                assert!(
                    !web_app_links.is_empty(),
                    "{template_type:?} has no web app link"
                );
                for link in web_app_links {
                    assert!(
                        allowed_links.contains(&link.as_str()),
                        "{template_type:?} links to the web app other than by its home or confirmation link: {link}"
                    );
                }
            }
        }
        Ok(())
    }

    /// A link written into a template is untagged, so a template reaches the web app only
    /// through a variable that `FrontendLinks` builds.
    #[test]
    fn should_link_only_through_template_variables_mailto_or_fonts()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mjml");
        for template_type in EmailTemplateType::ALL {
            for language in EmailLanguage::ALL {
                let path = std::path::Path::new(&template_path(template_type, language))
                    .with_extension("mjml");
                let source = std::fs::read_to_string(root.join(&path))?;
                for href in source
                    .split("href=\"")
                    .skip(1)
                    .filter_map(|rest| rest.split('"').next())
                {
                    assert!(
                        href.starts_with("mailto:")
                            || href.starts_with("https://fonts.googleapis.com/")
                            || (href.starts_with("{{") && href.ends_with("}}")),
                        "{} hard-codes the link {href}",
                        path.display()
                    );
                }
            }
        }
        Ok(())
    }

    /// Renders a receipt as delivery would, in strict mode.
    fn render_receipt(
        notice: &content_notice_core::content_notice::ContentNotice,
        language: localization::Language,
    ) -> Result<String, Box<dyn std::error::Error>> {
        use crate::external_template::external_template_data;
        use notification_core::{
            external_email::{ContentNoticeReceipt, ExternalEmailContent, ExternalEmailRecipient},
            external_email_message_id::ExternalEmailMessageId,
            notification_delivery_id::NotificationDeliveryId,
        };
        use notification_service::ports::notification_delivery_repository::ExternalEmailDeliverySource;

        let email_language = EmailLanguage::resolve(language);
        let template = match email_language {
            EmailLanguage::De => CONTENT_NOTICE_RECEIPT_TEMPLATES[0],
            EmailLanguage::En => CONTENT_NOTICE_RECEIPT_TEMPLATES[1],
            EmailLanguage::Es => CONTENT_NOTICE_RECEIPT_TEMPLATES[2],
            EmailLanguage::Fr => CONTENT_NOTICE_RECEIPT_TEMPLATES[3],
            EmailLanguage::It => CONTENT_NOTICE_RECEIPT_TEMPLATES[4],
        };
        let source = ExternalEmailDeliverySource {
            notification_delivery_id: NotificationDeliveryId::new(),
            external_email_message_id: ExternalEmailMessageId::new(),
            recipient: ExternalEmailRecipient::try_from(
                notice
                    .submitter()
                    .email
                    .as_ref()
                    .expect("fixture email")
                    .as_str(),
            )?,
            language,
            content: ExternalEmailContent::ContentNoticeReceipt(ContentNoticeReceipt::for_notice(
                notice,
                time::macros::datetime!(2026-11-14 12:00 UTC),
            )),
        };
        let data = external_template_data(
            &source,
            "https://aura-historia.com",
            &crate::test_support::token_key(),
        );
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        Ok(render_template(&handlebars, template, &data)?)
    }

    /// The localized texts a receipt must show: the ignore line, the whole-provider scope and
    /// the stand-in for a listing without a title.
    struct ReceiptTexts {
        ignore_line: &'static str,
        whole_provider: &'static str,
        untitled_listing: &'static str,
    }

    const DE: ReceiptTexts = ReceiptTexts {
        ignore_line: "Falls Sie diese Meldung nicht abgegeben haben",
        whole_provider: "Der gesamte Anbieter mit allen seinen Angeboten",
        untitled_listing: "Angebot ohne Titel",
    };
    const EN: ReceiptTexts = ReceiptTexts {
        ignore_line: "If you did not submit this notice",
        whole_provider: "The entire provider, including all of its listings",
        untitled_listing: "Untitled listing",
    };
    const ES: ReceiptTexts = ReceiptTexts {
        ignore_line: "Si usted no ha enviado esta notificación",
        whole_provider: "Todo el proveedor, incluidos todos sus anuncios",
        untitled_listing: "Anuncio sin título",
    };
    const FR: ReceiptTexts = ReceiptTexts {
        ignore_line: "Si vous n’avez pas soumis cette notification",
        whole_provider: "L’ensemble du fournisseur, y compris toutes ses annonces",
        untitled_listing: "Annonce sans titre",
    };
    const IT: ReceiptTexts = ReceiptTexts {
        ignore_line: "Se non ha inviato questa segnalazione",
        whole_provider: "L’intero fornitore, inclusi tutti i suoi annunci",
        untitled_listing: "Annuncio senza titolo",
    };

    #[rstest::rstest]
    #[case(localization::Language::De, DE)]
    #[case(localization::Language::En, EN)]
    #[case(localization::Language::Es, ES)]
    #[case(localization::Language::Fr, FR)]
    #[case(localization::Language::It, IT)]
    #[case(localization::Language::Ja, EN)]
    fn should_render_content_notice_receipts_without_submitter_text_for_every_target_kind(
        #[case] language: localization::Language,
        #[case] texts: ReceiptTexts,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listing_notice = content_notice(Some(Some("Jugendstil-Vase")))?;
        let untitled_notice = content_notice(Some(None))?;
        let source_notice = content_notice(None)?;

        let listing = render_receipt(&listing_notice, language)?;
        let untitled = render_receipt(&untitled_notice, language)?;
        let source = render_receipt(&source_notice, language)?;

        for (notice, rendered) in [
            (&listing_notice, &listing),
            (&untitled_notice, &untitled),
            (&source_notice, &source),
        ] {
            assert!(rendered.contains(&notice.id().to_string()));
            assert!(rendered.contains("Antik &lt;Shop&gt;"));
            assert!(rendered.contains("2026"));
            assert!(rendered.contains("12:00 UTC"));
            assert!(rendered.contains(texts.ignore_line), "{rendered}");
            for marker in SUBMITTER_MARKERS {
                assert!(!rendered.contains(marker), "{marker} reached the receipt");
            }
            assert!(!rendered.to_lowercase().contains("partner"));
        }
        assert!(listing.contains("Jugendstil-Vase"));
        assert!(untitled.contains(texts.untitled_listing));
        assert!(source.contains(texts.whole_provider));
        for rendered in [&listing, &untitled] {
            assert!(!rendered.contains(texts.whole_provider));
        }
        assert!(!source.contains("Jugendstil-Vase") && !source.contains(texts.untitled_listing));
        Ok(())
    }

    /// Renders the decision email of a decided notice as delivery would, in strict mode.
    fn render_decision(
        notice: &content_notice_core::content_notice::ContentNotice,
        language: localization::Language,
    ) -> Result<String, Box<dyn std::error::Error>> {
        use crate::external_template::external_template_data;
        use notification_core::{
            external_email::{ExternalEmailContent, ExternalEmailRecipient},
            external_email_message_id::ExternalEmailMessageId,
            notification_delivery_id::NotificationDeliveryId,
        };
        use notification_service::ports::notification_delivery_repository::ExternalEmailDeliverySource;

        let content = ExternalEmailContent::content_notice_decision(notice)
            .ok_or("a decided notice has a decision email")?;
        let templates = match content {
            ExternalEmailContent::ContentNoticeApproved(_) => CONTENT_NOTICE_APPROVED_TEMPLATES,
            ExternalEmailContent::ContentNoticeRejected(_) => CONTENT_NOTICE_REJECTED_TEMPLATES,
            _ => return Err("not a decision email".into()),
        };
        let template = match EmailLanguage::resolve(language) {
            EmailLanguage::De => templates[0],
            EmailLanguage::En => templates[1],
            EmailLanguage::Es => templates[2],
            EmailLanguage::Fr => templates[3],
            EmailLanguage::It => templates[4],
        };
        let source = ExternalEmailDeliverySource {
            notification_delivery_id: NotificationDeliveryId::new(),
            external_email_message_id: ExternalEmailMessageId::new(),
            recipient: ExternalEmailRecipient::try_from("notifier@example.test")?,
            language,
            content,
        };
        let data = external_template_data(
            &source,
            "https://aura-historia.com",
            &crate::test_support::token_key(),
        );
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        Ok(render_template(&handlebars, template, &data)?)
    }

    /// The localized texts every decision email must show (Art. 16(6) and 17 DSA): that a
    /// person decided, how to challenge the decision by replying, and the courts; and the label
    /// over a rejection's reason.
    struct DecisionTexts {
        reviewed: &'static str,
        reply: &'static str,
        courts: &'static str,
        reason_label: &'static str,
        /// A promise that the target stays removed, which an approval cannot give: an
        /// administrator can reinstate the source or lift the takedown later.
        permanence: &'static str,
    }

    const DE_DECISION: DecisionTexts = DecisionTexts {
        reviewed: "automatisierte Mittel wurden nicht eingesetzt",
        reply: "antworten Sie auf diese E-Mail",
        courts: "Ihr Recht, den Rechtsweg zu beschreiten, bleibt unberührt.",
        reason_label: "BEGRÜNDUNG UNSERER ENTSCHEIDUNG",
        permanence: "nicht erneut aufgeführt",
    };
    const EN_DECISION: DecisionTexts = DecisionTexts {
        reviewed: "no automated means were used",
        reply: "reply to this email",
        courts: "This does not affect your right to take the matter to court.",
        reason_label: "REASON FOR OUR DECISION",
        permanence: "not be listed again",
    };
    const ES_DECISION: DecisionTexts = DecisionTexts {
        reviewed: "no se han utilizado medios automatizados",
        reply: "responda a este correo electrónico",
        courts: "Esto no afecta a su derecho a acudir a los tribunales.",
        reason_label: "MOTIVOS DE NUESTRA DECISIÓN",
        permanence: "a publicarse",
    };
    const FR_DECISION: DecisionTexts = DecisionTexts {
        reviewed: "aucun moyen automatisé n’a été utilisé",
        reply: "répondez à cet e-mail",
        courts: "Cela n’affecte pas votre droit de saisir la justice.",
        reason_label: "MOTIFS DE NOTRE DÉCISION",
        permanence: "plus référencé",
    };
    const IT_DECISION: DecisionTexts = DecisionTexts {
        reviewed: "non sono stati utilizzati mezzi automatizzati",
        reply: "risponda a questa e-mail",
        courts: "Resta salvo il suo diritto di rivolgersi all’autorità giudiziaria.",
        reason_label: "MOTIVI DELLA NOSTRA DECISIONE",
        permanence: "più pubblicat",
    };

    #[rstest::rstest]
    #[case(localization::Language::De, DE_DECISION, DE)]
    #[case(localization::Language::En, EN_DECISION, EN)]
    #[case(localization::Language::Es, ES_DECISION, ES)]
    #[case(localization::Language::Fr, FR_DECISION, FR)]
    #[case(localization::Language::It, IT_DECISION, IT)]
    #[case(localization::Language::Ja, EN_DECISION, EN)]
    fn should_render_content_notice_decisions_with_review_and_redress_but_no_submitter_text(
        #[case] language: localization::Language,
        #[case] texts: DecisionTexts,
        #[case] receipt: ReceiptTexts,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let reason = "Kein <b>Verstoß</b>.\nDas Angebot bleibt.";
        let notices = [
            decided_notice(content_notice(Some(Some("Jugendstil-Vase")))?, None)?,
            decided_notice(content_notice(Some(None))?, None)?,
            decided_notice(content_notice(None)?, None)?,
            decided_notice(content_notice(Some(Some("Jugendstil-Vase")))?, Some(reason))?,
            decided_notice(content_notice(None)?, Some(reason))?,
        ];
        let rendered = notices
            .iter()
            .map(|notice| render_decision(notice, language))
            .collect::<Result<Vec<_>, _>>()?;

        for (notice, rendered) in notices.iter().zip(&rendered) {
            assert!(rendered.contains(&notice.id().to_string()));
            assert!(rendered.contains("Antik &lt;Shop&gt;"));
            assert!(rendered.contains("2026") && rendered.contains("09:15 UTC"));
            for text in [
                texts.reviewed,
                texts.reply,
                texts.courts,
                receipt.ignore_line,
            ] {
                assert!(rendered.contains(text), "{text} missing: {rendered}");
            }
            for marker in SUBMITTER_MARKERS {
                assert!(!rendered.contains(marker), "{marker} reached the decision");
            }
            assert!(!rendered.to_lowercase().contains("partner"));
        }
        let [listing, untitled, source, rejected_listing, rejected_source] = &rendered[..] else {
            unreachable!("five notices render five emails");
        };
        for approved in [listing, untitled, source] {
            assert!(!approved.contains(texts.reason_label));
            assert!(!approved.contains("Verstoß"));
            assert!(
                !approved.contains(texts.permanence),
                "an approval promises no permanent removal: {approved}"
            );
        }
        for rejected in [rejected_listing, rejected_source] {
            assert!(rejected.contains(texts.reason_label));
            assert!(
                rejected.contains("Kein &lt;b&gt;Verstoß&lt;"),
                "the reason is escaped: {rejected}"
            );
            assert!(!rejected.contains("<b>"));
            assert!(
                rejected.contains(".\nDas Angebot bleibt."),
                "line breaks stay"
            );
        }
        assert!(
            listing.contains("Jugendstil-Vase") && rejected_listing.contains("Jugendstil-Vase")
        );
        assert!(untitled.contains(receipt.untitled_listing));
        for whole_provider in [source, rejected_source] {
            assert!(whole_provider.contains(receipt.whole_provider));
            assert!(!whole_provider.contains("Jugendstil-Vase"));
        }
        Ok(())
    }

    #[rstest::rstest]
    #[case("en", 1, 1, "1 new match", "in 1 listing")]
    #[case("en", 3, 1, "3 new matches", "in 1 listing")]
    #[case("en", 3, 2, "3 new matches", "across 2 listings")]
    #[case("de", 1, 1, "1 neuer Treffer", "in 1 Angebot")]
    #[case("de", 3, 2, "3 neue Treffer", "in 2 Angeboten")]
    #[case("fr", 1, 1, "1 nouveau résultat", "dans 1 annonce")]
    #[case("fr", 3, 2, "3 nouveaux résultats", "parmi 2 annonces")]
    #[case("es", 1, 1, "1 nuevo resultado", "en 1 anuncio")]
    #[case("es", 3, 2, "3 nuevos resultados", "en 2 anuncios")]
    #[case("it", 1, 1, "1 nuovo risultato", "in 1 annuncio")]
    #[case("it", 3, 2, "3 nuovi risultati", "in 2 annunci")]
    fn should_pluralize_digest_counts(
        #[case] language: &str,
        #[case] match_count: u64,
        #[case] listing_count: u64,
        #[case] matches: &str,
        #[case] listings: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let template = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../mjml/search-filter/digest/{language}.mjml")),
        )?;
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(true);
        let rendered = render_template(
            &handlebars,
            &template,
            &json!({
                "first_name": null,
                "home_url": "https://aura-historia.com/en",
                "match_count": match_count,
                "listing_count": listing_count,
                "preview_count": listing_count,
                "preview_limit": 20,
                "has_more": false,
                "groups": [{ "id": "f1", "name": "Art Nouveau", "url": "https://aura-historia.com/en/me/search-filter/f1", "match_count": match_count }],
                "listings": [],
                "results_url": "https://aura-historia.com/en/me/search-filters",
                "settings_url": "https://aura-historia.com/en/me/search-filters",
            }),
        )?;
        assert!(rendered.contains(&format!(">{matches} {listings}</mj-text>")));
        assert!(!rendered.contains("{{"));
        Ok(())
    }
}
