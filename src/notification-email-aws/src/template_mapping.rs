use localization::Language;
use money::NumberFormat;

use notification_core::{
    notification::{
        LocalizedNotificationContent, LocalizedNotificationWatchlistChange, NotificationContent,
        NotificationWatchlistChange, PartnershipApplicationDecision,
    },
    presentation::present_image,
};
use notification_service::ports::notification_delivery_repository::UserNotificationDeliverySource;
use product_listing_core::{
    content_policy::ContentPolicyDecision, listing_availability::ListingAvailability,
    product_listing_price::ProductListingPrice, product_listing_slug_id::ProductListingSlugId,
};
use serde_json::{Value, json};
use url::Url;
use user_core::newsletter_confirmation::RawNewsletterConfirmationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EmailLanguage {
    De,
    En,
    Fr,
    Es,
    It,
}

impl EmailLanguage {
    pub(crate) const ALL: [Self; 5] = [Self::De, Self::En, Self::Fr, Self::Es, Self::It];

    pub(crate) const fn resolve(language: Language) -> Self {
        match language {
            Language::De => Self::De,
            Language::Fr => Self::Fr,
            Language::Es => Self::Es,
            Language::It => Self::It,
            Language::En
            | Language::Zh
            | Language::Pt
            | Language::Pl
            | Language::Tr
            | Language::Nl
            | Language::Cs
            | Language::Ja
            | Language::Ru
            | Language::Ar
            | Language::Ko
            | Language::El
            | Language::He
            | Language::Th
            | Language::Hi => Self::En,
        }
    }

    pub(crate) const fn as_language(self) -> Language {
        match self {
            Self::De => Language::De,
            Self::En => Language::En,
            Self::Fr => Language::Fr,
            Self::Es => Language::Es,
            Self::It => Language::It,
        }
    }

    /// How this language writes the digits of an amount. The French group separator is a
    /// no-break space so that an amount never wraps inside its digits.
    const fn number_format(self) -> NumberFormat {
        let (group_separator, decimal_separator, minimum_grouping_digits) = match self {
            Self::De | Self::It => (".", ",", 1),
            Self::En => (",", ".", 1),
            Self::Fr => ("\u{a0}", ",", 1),
            // Spanish leaves four-digit numbers whole: 1234,50 but 12.345,50.
            Self::Es => (".", ",", 2),
        };
        NumberFormat {
            group_separator,
            decimal_separator,
            minimum_grouping_digits,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::De => "de",
            Self::En => "en",
            Self::Fr => "fr",
            Self::Es => "es",
            Self::It => "it",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EmailTemplateType {
    WatchlistUpdatePrice,
    WatchlistUpdateAvailability,
    SavedSearchDigest,
    PartnershipApplicationApproval,
    PartnershipApplicationRejection,
    ContentNoticeReceipt,
    ContentNoticeApproved,
    ContentNoticeRejected,
    NewsletterConfirmation,
}

impl EmailTemplateType {
    pub(crate) const ALL: [Self; 9] = [
        Self::WatchlistUpdatePrice,
        Self::WatchlistUpdateAvailability,
        Self::SavedSearchDigest,
        Self::PartnershipApplicationApproval,
        Self::PartnershipApplicationRejection,
        Self::ContentNoticeReceipt,
        Self::ContentNoticeApproved,
        Self::ContentNoticeRejected,
        Self::NewsletterConfirmation,
    ];
}

pub(crate) const fn template_type(content: &NotificationContent) -> Option<EmailTemplateType> {
    match content {
        NotificationContent::Watchlist {
            change: NotificationWatchlistChange::PriceChange { .. },
            ..
        } => Some(EmailTemplateType::WatchlistUpdatePrice),
        NotificationContent::Watchlist { .. } => {
            Some(EmailTemplateType::WatchlistUpdateAvailability)
        }
        // A match of a matching run is emailed only inside a digest, which a database fence
        // enforces, so no template renders a search-filter match on its own.
        NotificationContent::SearchFilter { .. } => None,
        NotificationContent::PartnershipApplication {
            decision: PartnershipApplicationDecision::Approved,
            ..
        } => Some(EmailTemplateType::PartnershipApplicationApproval),
        NotificationContent::PartnershipApplication { .. } => {
            Some(EmailTemplateType::PartnershipApplicationRejection)
        }
    }
}

/// The template a delivery to a user account renders: the digest template for a saved-search
/// digest, otherwise the one its notification content selects, if it has one.
pub(crate) fn user_template_type(
    source: &UserNotificationDeliverySource,
) -> Option<EmailTemplateType> {
    if source.saved_search_digest.is_some() {
        Some(EmailTemplateType::SavedSearchDigest)
    } else {
        template_type(&source.content)
    }
}

/// The template's directory below the template root, as under `mjml/`.
pub(crate) const fn template_directory(template_type: EmailTemplateType) -> &'static str {
    match template_type {
        EmailTemplateType::WatchlistUpdatePrice => "watchlist/product-update/price",
        EmailTemplateType::WatchlistUpdateAvailability => "watchlist/product-update/availability",
        EmailTemplateType::SavedSearchDigest => "search-filter/digest",
        EmailTemplateType::PartnershipApplicationApproval => "partnership-application/approval",
        EmailTemplateType::PartnershipApplicationRejection => "partnership-application/rejection",
        EmailTemplateType::ContentNoticeReceipt => "content-notice/receipt",
        EmailTemplateType::ContentNoticeApproved => "content-notice/approved",
        EmailTemplateType::ContentNoticeRejected => "content-notice/rejected",
        EmailTemplateType::NewsletterConfirmation => "newsletter/confirmation",
    }
}

/// The compiled template's path relative to the template root: `<directory>/<language>.html`.
pub(crate) fn template_path(template_type: EmailTemplateType, language: EmailLanguage) -> String {
    format!(
        "{}/{}.html",
        template_directory(template_type),
        language.as_str()
    )
}

pub(crate) const fn ses_template_tag_value(template_type: EmailTemplateType) -> &'static str {
    match template_type {
        EmailTemplateType::WatchlistUpdatePrice => "WATCHLIST_UPDATE_PRICE",
        EmailTemplateType::WatchlistUpdateAvailability => "WATCHLIST_UPDATE_AVAILABILITY",
        EmailTemplateType::SavedSearchDigest => "SAVED_SEARCH_DIGEST",
        EmailTemplateType::PartnershipApplicationApproval => "PARTNERSHIP_APPLICATION_APPROVAL",
        EmailTemplateType::PartnershipApplicationRejection => "PARTNERSHIP_APPLICATION_REJECTION",
        EmailTemplateType::ContentNoticeReceipt => "CONTENT_NOTICE_RECEIPT",
        EmailTemplateType::ContentNoticeApproved => "CONTENT_NOTICE_APPROVED",
        EmailTemplateType::ContentNoticeRejected => "CONTENT_NOTICE_REJECTED",
        EmailTemplateType::NewsletterConfirmation => "NEWSLETTER_CONFIRMATION",
    }
}

/// `From` display name, `<reason> | Aura Historia`. It is identical in every email
/// language so a recipient's inbox rules and sender recognition survive a language
/// switch, and it stays ASCII so it needs no RFC 2047 encoding.
pub(crate) const fn sender_name(template_type: EmailTemplateType) -> &'static str {
    match template_type {
        EmailTemplateType::WatchlistUpdatePrice
        | EmailTemplateType::WatchlistUpdateAvailability => {
            "Watchlist Notification | Aura Historia"
        }
        EmailTemplateType::SavedSearchDigest => "Saved Search Digest | Aura Historia",
        EmailTemplateType::PartnershipApplicationApproval
        | EmailTemplateType::PartnershipApplicationRejection => {
            "Partnership Application | Aura Historia"
        }
        EmailTemplateType::ContentNoticeReceipt
        | EmailTemplateType::ContentNoticeApproved
        | EmailTemplateType::ContentNoticeRejected => "Content Notice | Aura Historia",
        EmailTemplateType::NewsletterConfirmation => "Newsletter | Aura Historia",
    }
}

pub(crate) const fn subject(
    template_type: EmailTemplateType,
    language: EmailLanguage,
) -> &'static str {
    match language {
        EmailLanguage::De => match template_type {
            EmailTemplateType::SavedSearchDigest => "Neue Treffer für deine gespeicherten Suchen",
            EmailTemplateType::WatchlistUpdatePrice => {
                "Der Preis auf deiner Merkliste hat sich geändert"
            }
            EmailTemplateType::WatchlistUpdateAvailability => {
                "Die Verfügbarkeit eines Artikels auf deiner Merkliste hat sich geändert"
            }
            EmailTemplateType::PartnershipApplicationApproval => "Partnerschaftsantrag genehmigt",
            EmailTemplateType::PartnershipApplicationRejection => {
                "Update zu deinem Partnerschaftsantrag"
            }
            EmailTemplateType::ContentNoticeReceipt => "Ihre Meldung ist eingegangen",
            EmailTemplateType::ContentNoticeApproved | EmailTemplateType::ContentNoticeRejected => {
                "Entscheidung zu Ihrer Meldung"
            }
            EmailTemplateType::NewsletterConfirmation => {
                "Aura Historia: Newsletter-Anmeldung bestätigen"
            }
        },
        EmailLanguage::Fr => match template_type {
            EmailTemplateType::SavedSearchDigest => {
                "Nouveaux résultats pour vos recherches enregistrées"
            }
            EmailTemplateType::WatchlistUpdatePrice => {
                "Le prix de votre liste de souhaits a changé"
            }
            EmailTemplateType::WatchlistUpdateAvailability => {
                "La disponibilité d’un article de votre liste de souhaits a changé"
            }
            EmailTemplateType::PartnershipApplicationApproval => "Demande de partenariat approuvée",
            EmailTemplateType::PartnershipApplicationRejection => {
                "Mise à jour de votre demande de partenariat"
            }
            EmailTemplateType::ContentNoticeReceipt => "Nous avons bien reçu votre notification",
            EmailTemplateType::ContentNoticeApproved | EmailTemplateType::ContentNoticeRejected => {
                "Décision concernant votre notification"
            }
            EmailTemplateType::NewsletterConfirmation => {
                "Aura Historia : Confirmez votre inscription à la newsletter"
            }
        },
        EmailLanguage::Es => match template_type {
            EmailTemplateType::SavedSearchDigest => {
                "Nuevos resultados para tus búsquedas guardadas"
            }
            EmailTemplateType::WatchlistUpdatePrice => {
                "El precio de tu lista de deseos ha cambiado"
            }
            EmailTemplateType::WatchlistUpdateAvailability => {
                "La disponibilidad de un artículo de tu lista de deseos ha cambiado"
            }
            EmailTemplateType::PartnershipApplicationApproval => "Solicitud de asociación aprobada",
            EmailTemplateType::PartnershipApplicationRejection => {
                "Actualización de tu solicitud de asociación"
            }
            EmailTemplateType::ContentNoticeReceipt => "Hemos recibido su notificación",
            EmailTemplateType::ContentNoticeApproved | EmailTemplateType::ContentNoticeRejected => {
                "Decisión sobre su notificación"
            }
            EmailTemplateType::NewsletterConfirmation => {
                "Aura Historia: Confirma tu suscripción al boletín"
            }
        },
        EmailLanguage::It => match template_type {
            EmailTemplateType::SavedSearchDigest => "Nuovi risultati per le tue ricerche salvate",
            EmailTemplateType::WatchlistUpdatePrice => {
                "Il prezzo della tua lista dei desideri è cambiato"
            }
            EmailTemplateType::WatchlistUpdateAvailability => {
                "La disponibilità di un articolo nella tua lista dei desideri è cambiata"
            }
            EmailTemplateType::PartnershipApplicationApproval => {
                "Richiesta di partnership approvata"
            }
            EmailTemplateType::PartnershipApplicationRejection => {
                "Aggiornamento della tua richiesta di partnership"
            }
            EmailTemplateType::ContentNoticeReceipt => "Abbiamo ricevuto la sua segnalazione",
            EmailTemplateType::ContentNoticeApproved | EmailTemplateType::ContentNoticeRejected => {
                "Decisione sulla sua segnalazione"
            }
            EmailTemplateType::NewsletterConfirmation => {
                "Aura Historia: Conferma l'iscrizione alla newsletter"
            }
        },
        EmailLanguage::En => match template_type {
            EmailTemplateType::SavedSearchDigest => "New matches for your saved searches",
            EmailTemplateType::WatchlistUpdatePrice => "Your watchlist price changed",
            EmailTemplateType::WatchlistUpdateAvailability => {
                "Your watchlist item's availability changed"
            }
            EmailTemplateType::PartnershipApplicationApproval => "Partnership application approved",
            EmailTemplateType::PartnershipApplicationRejection => "Partnership application update",
            EmailTemplateType::ContentNoticeReceipt => "We have received your notice",
            EmailTemplateType::ContentNoticeApproved | EmailTemplateType::ContentNoticeRejected => {
                "Decision on your notice"
            }
            EmailTemplateType::NewsletterConfirmation => {
                "Aura Historia: Confirm your newsletter subscription"
            }
        },
    }
}

/// `utm_source` and `utm_medium` of every web app link in an email sent by the backend, so
/// the web app's analytics can tell these visits from the lifecycle emails Loops sends
/// (`utm_source=loops`, see `loops/README.md`). UTM values are fixed strings, never an
/// identifier or an address.
const UTM_SOURCE: &str = "transactional";
const UTM_MEDIUM: &str = "email";

/// `utm_campaign` of an email kind: one stable, lowercase, URL-safe value per kind. Changing a
/// value splits that kind's history in analytics.
const fn utm_campaign(template_type: EmailTemplateType) -> &'static str {
    match template_type {
        EmailTemplateType::WatchlistUpdatePrice => "watchlist-update-price",
        EmailTemplateType::WatchlistUpdateAvailability => "watchlist-update-availability",
        EmailTemplateType::SavedSearchDigest => "saved-search-digest",
        EmailTemplateType::PartnershipApplicationApproval => "partnership-application-approval",
        EmailTemplateType::PartnershipApplicationRejection => "partnership-application-rejection",
        EmailTemplateType::ContentNoticeReceipt => "content-notice-receipt",
        EmailTemplateType::ContentNoticeApproved => "content-notice-approved",
        EmailTemplateType::ContentNoticeRejected => "content-notice-rejected",
        EmailTemplateType::NewsletterConfirmation => "newsletter-confirmation",
    }
}

/// Links into the web app, localized with the email language and tagged with the UTM
/// parameters of the email kind. Paths mirror the web app's routes (`/$lng/...`), which are
/// the source of truth.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrontendLinks<'a> {
    origin: &'a str,
    language: EmailLanguage,
    template_type: EmailTemplateType,
}

impl<'a> FrontendLinks<'a> {
    /// `origin` is a validated bare origin without a trailing slash.
    pub(crate) const fn new(
        origin: &'a str,
        language: EmailLanguage,
        template_type: EmailTemplateType,
    ) -> Self {
        Self {
            origin,
            language,
            template_type,
        }
    }

    /// `path` carries no query and no fragment, so the UTM query is the page's only one.
    fn page(self, path: &str) -> String {
        format!(
            "{}/{}{path}?utm_source={UTM_SOURCE}&utm_medium={UTM_MEDIUM}&utm_campaign={}",
            self.origin,
            self.language.as_str(),
            utm_campaign(self.template_type),
        )
    }

    pub(crate) fn home(self) -> String {
        self.page("")
    }

    /// The double opt-in link. It carries no UTM query: the token stays in the fragment, which
    /// the browser never sends, and the page is a confirmation step, not a visit to attribute.
    /// The token is URL-safe base64 and needs no escaping.
    pub(crate) fn newsletter_confirmation(self, token: &RawNewsletterConfirmationToken) -> String {
        format!(
            "{}/{}/newsletter/confirm#token={}",
            self.origin,
            self.language.as_str(),
            token.as_str()
        )
    }

    fn product_listing(self, slug_id: &ProductListingSlugId) -> String {
        self.page(&format!("/products/{slug_id}"))
    }

    fn watchlist(self) -> String {
        self.page("/me/watchlist")
    }

    fn search_filters(self) -> String {
        self.page("/me/search-filters")
    }

    fn search_filter(self, search_filter_id: &str) -> String {
        self.page(&format!("/me/search-filter/{search_filter_id}"))
    }

    fn partner_applications(self) -> String {
        self.page("/partners/applications")
    }
}

/// The template variables of a delivery to a user account, `None` when no template renders its
/// content ([`user_template_type`]). Its web app links carry the UTM parameters of the same
/// email kind that [`user_template_type`] selects for rendering.
pub(crate) fn template_data(
    source: &UserNotificationDeliverySource,
    email_language: EmailLanguage,
    first_name: Option<&str>,
    frontend_origin: &str,
) -> Option<Value> {
    let links = FrontendLinks::new(frontend_origin, email_language, user_template_type(source)?);
    if let Some(digest) = &source.saved_search_digest {
        return Some(digest_template_data(
            source,
            digest,
            email_language,
            first_name,
            links,
        ));
    }
    let localized = source
        .content
        .clone()
        .localized(&[email_language.as_language()]);
    let is_partner = |listing_source_id| {
        source
            .partner_listing_source_ids
            .contains(&listing_source_id)
    };
    Some(match localized {
        LocalizedNotificationContent::Watchlist {
            snapshot, change, ..
        } => {
            let mut data = product_template_data(
                links,
                snapshot.listing_source_name.to_string(),
                is_partner(snapshot.listing_source_id),
                &snapshot.product_listing_title_slug_id,
                snapshot.title.map(|title| title.payload.to_string()),
                presented_image_url(source, snapshot.image, snapshot.content_policy),
            );
            match change {
                LocalizedNotificationWatchlistChange::PriceChange {
                    old_price,
                    new_price,
                } => {
                    data["old_price"] = json!(price_text(old_price, email_language));
                    data["new_price"] = json!(price_text(new_price, email_language));
                    data["notification_type"] = json!("price_change");
                }
                LocalizedNotificationWatchlistChange::AvailabilityChange {
                    old_availability,
                    new_availability,
                } => {
                    data["old_availability"] = json!(old_availability.map(|availability| {
                        availability_text(availability, email_language.as_language())
                    }));
                    data["new_availability"] = json!(new_availability.map(|availability| {
                        availability_text(availability, email_language.as_language())
                    }));
                    data["notification_type"] = json!("availability_change");
                }
            }
            data["watchlist_url"] = json!(links.watchlist());
            add_recipient_data(data, first_name, links)
        }
        LocalizedNotificationContent::SearchFilter { .. } => return None,
        LocalizedNotificationContent::PartnershipApplication {
            snapshot, decision, ..
        } => add_recipient_data(
            json!({
                "party_name": snapshot.party_name.to_string(),
                "listing_source_name": snapshot.listing_source_name.to_string(),
                "image_url": snapshot.image.map(|image| image.to_string()),
                "partner_dashboard_url": links.partner_applications(),
                "notification_type": match decision {
                    PartnershipApplicationDecision::Approved => "partnership_application_approval",
                    PartnershipApplicationDecision::Rejected => "partnership_application_rejection",
                },
            }),
            first_name,
            links,
        ),
    })
}

/// The listing image an email may show: none when the listing's content policy hides its images
/// from this recipient.
fn presented_image_url(
    source: &UserNotificationDeliverySource,
    image: Option<Url>,
    content_policy: Option<ContentPolicyDecision>,
) -> Option<String> {
    present_image(
        image,
        content_policy,
        source
            .presentation_preferences
            .show_unassessed_or_sensitive_content,
    )
    .and_then(|image| image.url)
    .map(|url| css_url_safe(&url))
}

/// The templates draw a listing photo as a CSS `background-image:url('…')`, so a photo that
/// fails to load leaves the image ground instead of a broken-image icon. A serialized URL can
/// still hold `'` (path, fragment) and `\` (query, fragment), which would end or escape that
/// string, so those and the `url()` parentheses are percent-encoded. Image hosts resolve the
/// encoded form like the raw one in practice, though RFC 3986 does not promise it.
fn css_url_safe(url: &Url) -> String {
    let serialized = url.as_str();
    let mut encoded = String::with_capacity(serialized.len());
    for character in serialized.chars() {
        match character {
            '\'' => encoded.push_str("%27"),
            '(' => encoded.push_str("%28"),
            ')' => encoded.push_str("%29"),
            '\\' => encoded.push_str("%5C"),
            other => encoded.push(other),
        }
    }
    encoded
}

fn add_recipient_data(
    mut data: Value,
    first_name: Option<&str>,
    links: FrontendLinks<'_>,
) -> Value {
    data["first_name"] = json!(first_name);
    data["home_url"] = json!(links.home());
    data
}

const DIGEST_PREVIEW_LIMIT: usize = 20;

fn digest_template_data(
    source: &UserNotificationDeliverySource,
    digest: &notification_service::saved_search_digest::SavedSearchEmailDigest,
    language: EmailLanguage,
    first_name: Option<&str>,
    links: FrontendLinks<'_>,
) -> Value {
    use std::collections::BTreeMap;
    let mut listings: BTreeMap<String, Value> = BTreeMap::new();
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    for content in &digest.members {
        if let LocalizedNotificationContent::SearchFilter {
            product_listing_id,
            snapshot,
            user_search_filter_id,
            user_search_filter_name,
        } = content.clone().localized(&[language.as_language()])
        {
            let filter_id = user_search_filter_id.to_string();
            let label = json!({ "id": filter_id, "name": user_search_filter_name.to_string(), "url": links.search_filter(&filter_id) });
            let group = groups.entry(filter_id).or_insert_with(|| {
                let mut group = label.clone();
                group["match_count"] = json!(0);
                group
            });
            group["match_count"] = json!(group["match_count"].as_u64().unwrap_or(0) + 1);
            let card = listings
                .entry(product_listing_id.to_string())
                .or_insert_with(|| {
                    let mut card = product_template_data(
                        links,
                        snapshot.listing_source_name.to_string(),
                        source
                            .partner_listing_source_ids
                            .contains(&snapshot.listing_source_id),
                        &snapshot.product_listing_title_slug_id,
                        snapshot.title.map(|title| title.payload.to_string()),
                        presented_image_url(source, snapshot.image, snapshot.content_policy),
                    );
                    card["price"] = json!(price_text(snapshot.price, language));
                    card["availability"] = json!(snapshot.availability.and_then(|availability| {
                        noteworthy_availability_text(availability, language.as_language())
                    }));
                    card["searches"] = json!([]);
                    card
                });
            if let Some(searches) = card["searches"].as_array_mut() {
                searches.push(label);
            }
        }
    }
    for card in listings.values_mut() {
        if let Some(labels) = card["searches"].as_array_mut() {
            labels.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            labels.dedup_by(|a, b| a["id"] == b["id"]);
        }
    }
    let listing_count = listings.len();
    let cards = listings
        .into_values()
        .take(DIGEST_PREVIEW_LIMIT)
        .collect::<Vec<_>>();
    tracing::info!(digest_id = %digest.digest_id, run_end = %digest.window_end, eligible_matches = digest.members.len(), deduplicated_listings = listing_count, rendered_preview_items = cards.len(), "saved_search.digest.rendered");
    add_recipient_data(
        json!({
            "match_count": digest.members.len(), "listing_count": listing_count,
            "preview_count": cards.len(), "preview_limit": DIGEST_PREVIEW_LIMIT,
            "has_more": listing_count > DIGEST_PREVIEW_LIMIT, "groups": groups.into_values().collect::<Vec<_>>(),
            "listings": cards, "results_url": links.search_filters(),
            "settings_url": links.search_filters(), "notification_type": "saved_search_digest",
        }),
        first_name,
        links,
    )
}
fn product_template_data(
    links: FrontendLinks<'_>,
    listing_source_name: String,
    listing_source_partner: bool,
    product_listing_title_slug_id: &ProductListingSlugId,
    title: Option<String>,
    image_url: Option<String>,
) -> Value {
    json!({
        "listing_source_name": listing_source_name,
        "listing_source_partner": listing_source_partner,
        "product_listing_url": links.product_listing(product_listing_title_slug_id),
        "title": title,
        "image_url": image_url,
    })
}

fn price_text(price: Option<ProductListingPrice>, language: EmailLanguage) -> Option<String> {
    price.map(|price| match price {
        ProductListingPrice::Monetary(price) => price.format(language.number_format()),
        ProductListingPrice::Range(range) => format!(
            "{} – {}",
            range.min().format(language.number_format()),
            range.max().format(language.number_format())
        ),
        ProductListingPrice::OnRequest => match language {
            EmailLanguage::De => "Preis auf Anfrage",
            EmailLanguage::En => "Price on request",
            EmailLanguage::Fr => "Prix sur demande",
            EmailLanguage::Es => "Precio a consultar",
            EmailLanguage::It => "Prezzo su richiesta",
        }
        .to_owned(),
    })
}

/// The availability a saved-search alert names. A listing that is plainly available is what a
/// reader expects and needs no line, and one that cannot be bought is not discovered at all, so
/// only the states that change how the reader can get the piece are worth the space.
fn noteworthy_availability_text(
    availability: ListingAvailability,
    language: Language,
) -> Option<&'static str> {
    match availability {
        ListingAvailability::LimitedAvailability
        | ListingAvailability::Reserved
        | ListingAvailability::BackOrder
        | ListingAvailability::MadeToOrder
        | ListingAvailability::PreOrder
        | ListingAvailability::PreSale => Some(availability_text(availability, language)),
        ListingAvailability::Available
        | ListingAvailability::InStock
        | ListingAvailability::Unavailable
        | ListingAvailability::OutOfStock
        | ListingAvailability::SoldOut => None,
    }
}

fn availability_text(availability: ListingAvailability, language: Language) -> &'static str {
    match availability {
        ListingAvailability::Available => match language {
            Language::De => "Verfügbar",
            Language::Fr => "Disponible",
            Language::Es => "Disponible",
            Language::It => "Disponibile",
            _ => "Available",
        },
        ListingAvailability::InStock => match language {
            Language::De => "Auf Lager",
            Language::Fr => "En stock",
            Language::Es => "En stock",
            Language::It => "Disponibile",
            _ => "In stock",
        },
        ListingAvailability::LimitedAvailability => match language {
            Language::De => "Begrenzt verfügbar",
            Language::Fr => "Disponibilité limitée",
            Language::Es => "Disponibilidad limitada",
            Language::It => "Disponibilità limitata",
            _ => "Limited availability",
        },
        ListingAvailability::BackOrder => match language {
            Language::De => "Nachbestellung",
            Language::Fr => "Sur commande",
            Language::Es => "Bajo pedido",
            Language::It => "Su ordinazione",
            _ => "Backorder",
        },
        ListingAvailability::MadeToOrder => match language {
            Language::De => "Auf Bestellung gefertigt",
            Language::Fr => "Fabriqué sur commande",
            Language::Es => "Fabricado por encargo",
            Language::It => "Realizzato su ordinazione",
            _ => "Made to order",
        },
        ListingAvailability::PreOrder => match language {
            Language::De => "Vorbestellung",
            Language::Fr => "Précommande",
            Language::Es => "Preventa",
            Language::It => "Preordine",
            _ => "Pre-order",
        },
        ListingAvailability::PreSale => match language {
            Language::De => "Vorverkauf",
            Language::Fr => "Vente anticipée",
            Language::Es => "Venta anticipada",
            Language::It => "Vendita anticipata",
            _ => "Presale",
        },
        ListingAvailability::Unavailable => match language {
            Language::De => "Nicht verfügbar",
            Language::Fr => "Indisponible",
            Language::Es => "No disponible",
            Language::It => "Non disponibile",
            _ => "Unavailable",
        },
        ListingAvailability::Reserved => match language {
            Language::De => "Reserviert",
            Language::Fr => "Réservé",
            Language::Es => "Reservado",
            Language::It => "Riservato",
            _ => "Reserved",
        },
        ListingAvailability::OutOfStock => match language {
            Language::De => "Nicht auf Lager",
            Language::Fr => "Rupture de stock",
            Language::Es => "Agotado",
            Language::It => "Esaurito",
            _ => "Out of stock",
        },
        ListingAvailability::SoldOut => match language {
            Language::De => "Ausverkauft",
            Language::Fr => "Épuisé",
            Language::Es => "Agotado",
            Language::It => "Esaurito",
            _ => "Sold out",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::rendered_hrefs;
    use domain_primitives::event_id::EventId;
    use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
    use localization::Language;
    use money::{Currency, MonetaryAmount, Price};
    use notification_core::notification_id::NotificationId;
    use notification_core::{
        notification::{
            NotificationContent, NotificationWatchlistChange, ProductListingNotificationSnapshot,
        },
        notification_delivery::{NotificationDeliveryChannel, NotificationDeliveryTargetKey},
        notification_delivery_id::NotificationDeliveryId,
    };
    use notification_service::{
        ports::notification_delivery_repository::UserNotificationDeliverySource,
        presentation::NotificationPresentationPreferences,
    };
    use product_listing_core::{
        content_policy::{ContentPolicyDecision, SensitiveContentCategory},
        listing_availability::ListingAvailability,
        product_listing_id::ProductListingId,
        product_listing_slug_id::ProductListingSlugId,
        source_listing_id::SourceListingId,
    };
    use rstest::rstest;
    use std::{
        collections::{HashMap, HashSet},
        fs,
    };
    use url::Url;
    use user_core::user_id::UserId;

    const STAGE_ORIGIN: &str = "https://stage.aura-historia.com";

    fn rendered_data(
        source: &UserNotificationDeliverySource,
        email_language: EmailLanguage,
        first_name: Option<&str>,
        frontend_origin: &str,
    ) -> Value {
        template_data(source, email_language, first_name, frontend_origin)
            .expect("a template renders this content")
    }

    /// `url` with the UTM query the contract gives `campaign`, written out in full.
    fn tagged(url: &str, campaign: &str) -> String {
        format!("{url}?utm_source=transactional&utm_medium=email&utm_campaign={campaign}")
    }

    #[test]
    fn digest_deduplicates_labels_bounds_preview_and_keeps_full_accounting()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, Some(ContentPolicyDecision::Allowed))?;
        let NotificationContent::Watchlist { mut snapshot, .. } = source.content.clone() else {
            panic!("fixture")
        };
        snapshot.title = Some(HashMap::from([
            (
                Language::En,
                serde_json::from_value(json!("<script>English & title</script>"))?,
            ),
            (
                Language::De,
                serde_json::from_value(json!("Deutscher Titel"))?,
            ),
        ]));
        let first_filter = search_filter_core::user_search_filter_id::UserSearchFilterId::new();
        let second_filter = search_filter_core::user_search_filter_id::UserSearchFilterId::new();
        let mut members = (0..25)
            .map(|_| NotificationContent::SearchFilter {
                origin_event_id: EventId::new(),
                product_listing_id: ProductListingId::new(),
                user_search_filter_id: first_filter,
                snapshot: snapshot.clone(),
                user_search_filter_name: "<b>Saved & search</b>".into(),
            })
            .collect::<Vec<_>>();
        let mut shared = members[0].clone();
        if let NotificationContent::SearchFilter {
            user_search_filter_id,
            user_search_filter_name,
            ..
        } = &mut shared
        {
            *user_search_filter_id = second_filter;
            *user_search_filter_name = "Other search".into();
        }
        members.push(shared);
        source.saved_search_digest = Some(
            notification_service::saved_search_digest::SavedSearchEmailDigest {
                digest_id: notification_core::saved_search_digest_id::SavedSearchDigestId::new(),
                window_end: time::OffsetDateTime::UNIX_EPOCH,
                members,
            },
        );
        let data = rendered_data(
            &source,
            EmailLanguage::En,
            Some("<img src=x>"),
            STAGE_ORIGIN,
        );
        assert_eq!(26, data["match_count"]);
        assert_eq!(25, data["listing_count"]);
        assert_eq!(20, data["preview_count"]);
        assert_eq!(true, data["has_more"]);
        assert_eq!(2, data["groups"].as_array().unwrap().len());
        let lists = data["listings"].as_array().unwrap();
        assert_eq!(20, lists.len());
        assert_eq!(2, lists[0]["searches"].as_array().unwrap().len());
        source
            .saved_search_digest
            .as_mut()
            .unwrap()
            .members
            .reverse();
        assert_eq!(
            data,
            rendered_data(
                &source,
                EmailLanguage::En,
                Some("<img src=x>"),
                STAGE_ORIGIN
            )
        );
        let german = rendered_data(&source, EmailLanguage::De, None, STAGE_ORIGIN);
        assert_eq!("Deutscher Titel", german["listings"][0]["title"]);
        let sensitive = source.saved_search_digest.as_mut().unwrap();
        for member in &mut sensitive.members {
            if let NotificationContent::SearchFilter { snapshot, .. } = member {
                snapshot.content_policy = Some(ContentPolicyDecision::RequiresConsent(
                    SensitiveContentCategory::NaziGermany,
                ));
            }
        }
        assert!(
            rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN)["listings"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["image_url"].is_null())
        );
        let templates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../mjml/search-filter/digest");
        for language in [
            EmailLanguage::En,
            EmailLanguage::De,
            EmailLanguage::Fr,
            EmailLanguage::Es,
            EmailLanguage::It,
        ] {
            let template =
                fs::read_to_string(templates.join(format!("{}.mjml", language.as_str())))?;
            let rendered = handlebars::Handlebars::new().render_template(&template, &data)?;
            assert!(!rendered.contains("<script>"));
            assert!(!rendered.contains("<img src=x>"));
            assert!(!rendered.contains("<b>Saved & search</b>"));
            assert!(rendered.contains("&lt;script&gt;English &amp; title&lt;/script&gt;"));
            let utm_query = tagged("", "saved-search-digest");
            let web_app_links = rendered_hrefs(&rendered)
                .into_iter()
                .filter(|href| href.starts_with(STAGE_ORIGIN))
                .collect::<Vec<_>>();
            for href in &web_app_links {
                assert!(
                    href.ends_with(&utm_query),
                    "{language:?} has an untagged web app link: {href}"
                );
            }
            for path in [
                "/en?",
                "/en/me/search-filter/",
                "/en/me/search-filters?",
                "/en/products/",
            ] {
                assert!(
                    web_app_links.iter().any(|href| href.contains(path)),
                    "{language:?} lost its {path} link"
                );
            }
            assert!(!subject(EmailTemplateType::SavedSearchDigest, language).is_empty());
        }
        Ok(())
    }

    #[rstest]
    #[case(Language::De, EmailLanguage::De)]
    #[case(Language::En, EmailLanguage::En)]
    #[case(Language::Fr, EmailLanguage::Fr)]
    #[case(Language::Es, EmailLanguage::Es)]
    #[case(Language::It, EmailLanguage::It)]
    #[case(Language::Zh, EmailLanguage::En)]
    #[case(Language::Pt, EmailLanguage::En)]
    #[case(Language::Pl, EmailLanguage::En)]
    #[case(Language::Tr, EmailLanguage::En)]
    #[case(Language::Nl, EmailLanguage::En)]
    #[case(Language::Cs, EmailLanguage::En)]
    #[case(Language::Ja, EmailLanguage::En)]
    #[case(Language::Ru, EmailLanguage::En)]
    #[case(Language::Ar, EmailLanguage::En)]
    #[case(Language::Ko, EmailLanguage::En)]
    #[case(Language::El, EmailLanguage::En)]
    #[case(Language::He, EmailLanguage::En)]
    #[case(Language::Th, EmailLanguage::En)]
    #[case(Language::Hi, EmailLanguage::En)]
    fn should_resolve_profile_language_to_deployed_email_language(
        #[case] profile_language: Language,
        #[case] expected_email_language: EmailLanguage,
    ) {
        assert_eq!(
            expected_email_language,
            EmailLanguage::resolve(profile_language)
        );
    }

    #[test]
    fn should_use_english_template_path_for_ingestion_only_language() {
        let path = template_path(
            EmailTemplateType::WatchlistUpdateAvailability,
            EmailLanguage::resolve(Language::Zh),
        );

        assert_eq!("watchlist/product-update/availability/en.html", path);
    }

    #[test]
    fn should_name_an_mjml_source_for_every_template_and_language() {
        let mjml = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mjml");
        for template_type in EmailTemplateType::ALL {
            for language in EmailLanguage::ALL {
                let source =
                    mjml.join(template_path(template_type, language).replace(".html", ".mjml"));
                assert!(source.is_file(), "{} has no MJML source", source.display());
            }
        }
    }

    #[rstest]
    #[case(
        EmailTemplateType::WatchlistUpdatePrice,
        "Der Preis auf deiner Merkliste hat sich geändert",
        "Your watchlist price changed",
        "Le prix de votre liste de souhaits a changé",
        "El precio de tu lista de deseos ha cambiado",
        "Il prezzo della tua lista dei desideri è cambiato"
    )]
    #[case(
        EmailTemplateType::WatchlistUpdateAvailability,
        "Die Verfügbarkeit eines Artikels auf deiner Merkliste hat sich geändert",
        "Your watchlist item's availability changed",
        "La disponibilité d’un article de votre liste de souhaits a changé",
        "La disponibilidad de un artículo de tu lista de deseos ha cambiado",
        "La disponibilità di un articolo nella tua lista dei desideri è cambiata"
    )]
    #[case(
        EmailTemplateType::PartnershipApplicationApproval,
        "Partnerschaftsantrag genehmigt",
        "Partnership application approved",
        "Demande de partenariat approuvée",
        "Solicitud de asociación aprobada",
        "Richiesta di partnership approvata"
    )]
    #[case(
        EmailTemplateType::PartnershipApplicationRejection,
        "Update zu deinem Partnerschaftsantrag",
        "Partnership application update",
        "Mise à jour de votre demande de partenariat",
        "Actualización de tu solicitud de asociación",
        "Aggiornamento della tua richiesta di partnership"
    )]
    #[case(
        EmailTemplateType::ContentNoticeReceipt,
        "Ihre Meldung ist eingegangen",
        "We have received your notice",
        "Nous avons bien reçu votre notification",
        "Hemos recibido su notificación",
        "Abbiamo ricevuto la sua segnalazione"
    )]
    #[case(
        EmailTemplateType::ContentNoticeApproved,
        "Entscheidung zu Ihrer Meldung",
        "Decision on your notice",
        "Décision concernant votre notification",
        "Decisión sobre su notificación",
        "Decisione sulla sua segnalazione"
    )]
    #[case(
        EmailTemplateType::ContentNoticeRejected,
        "Entscheidung zu Ihrer Meldung",
        "Decision on your notice",
        "Décision concernant votre notification",
        "Decisión sobre su notificación",
        "Decisione sulla sua segnalazione"
    )]
    #[case(
        EmailTemplateType::NewsletterConfirmation,
        "Aura Historia: Newsletter-Anmeldung bestätigen",
        "Aura Historia: Confirm your newsletter subscription",
        "Aura Historia : Confirmez votre inscription à la newsletter",
        "Aura Historia: Confirma tu suscripción al boletín",
        "Aura Historia: Conferma l'iscrizione alla newsletter"
    )]
    fn should_localize_subject_for_every_email_template_and_email_language(
        #[case] template: EmailTemplateType,
        #[case] expected_de: &str,
        #[case] expected_en: &str,
        #[case] expected_fr: &str,
        #[case] expected_es: &str,
        #[case] expected_it: &str,
    ) {
        assert_eq!(expected_de, subject(template, EmailLanguage::De));
        assert_eq!(expected_en, subject(template, EmailLanguage::En));
        assert_eq!(expected_fr, subject(template, EmailLanguage::Fr));
        assert_eq!(expected_es, subject(template, EmailLanguage::Es));
        assert_eq!(expected_it, subject(template, EmailLanguage::It));
    }

    #[rstest]
    #[case(
        EmailTemplateType::WatchlistUpdatePrice,
        "Watchlist Notification | Aura Historia"
    )]
    #[case(
        EmailTemplateType::WatchlistUpdateAvailability,
        "Watchlist Notification | Aura Historia"
    )]
    #[case(
        EmailTemplateType::SavedSearchDigest,
        "Saved Search Digest | Aura Historia"
    )]
    #[case(
        EmailTemplateType::PartnershipApplicationApproval,
        "Partnership Application | Aura Historia"
    )]
    #[case(
        EmailTemplateType::PartnershipApplicationRejection,
        "Partnership Application | Aura Historia"
    )]
    #[case(
        EmailTemplateType::ContentNoticeReceipt,
        "Content Notice | Aura Historia"
    )]
    #[case(
        EmailTemplateType::ContentNoticeApproved,
        "Content Notice | Aura Historia"
    )]
    #[case(
        EmailTemplateType::ContentNoticeRejected,
        "Content Notice | Aura Historia"
    )]
    #[case(
        EmailTemplateType::NewsletterConfirmation,
        "Newsletter | Aura Historia"
    )]
    fn should_name_sender_after_the_email_reason(
        #[case] template: EmailTemplateType,
        #[case] expected: &str,
    ) {
        assert_eq!(expected, sender_name(template));
    }

    #[test]
    fn should_keep_every_sender_name_safe_to_quote_without_encoding() {
        for template in EmailTemplateType::ALL {
            let name = sender_name(template);
            assert!(name.ends_with(" | Aura Historia"), "{name}");
            assert!(
                name.bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' '),
                "{name}"
            );
            assert!(!name.contains(['"', '\\', '<', '>']), "{name}");
        }
    }

    #[rstest]
    #[case(Language::De, "Verfügbar", "Auf Lager")]
    fn should_localize_watchlist_availability_change_for_recipient_language(
        #[case] language: Language,
        #[case] expected_old_availability: &str,
        #[case] expected_new_availability: &str,
    ) {
        assert_eq!(
            expected_old_availability,
            availability_text(ListingAvailability::Available, language)
        );
        assert_eq!(
            expected_new_availability,
            availability_text(ListingAvailability::InStock, language)
        );
    }

    #[rstest]
    #[case(
        Some(ContentPolicyDecision::Allowed),
        false,
        Some("https://shop.example/image.jpg")
    )]
    #[case(
        Some(ContentPolicyDecision::RequiresConsent(SensitiveContentCategory::NaziGermany)),
        false,
        None
    )]
    #[case(
        Some(ContentPolicyDecision::RequiresConsent(SensitiveContentCategory::NaziGermany)),
        true,
        Some("https://shop.example/image.jpg")
    )]
    #[case(None, false, None)]
    fn should_filter_image_url_in_email_template_data(
        #[case] content_policy: Option<ContentPolicyDecision>,
        #[case] consent: bool,
        #[case] expected_image_url: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let source = source(consent, content_policy)?;
        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        assert_eq!(expected_image_url, data["image_url"].as_str());
        Ok(())
    }

    #[rstest]
    #[case("https://shop.example/image.jpg", "https://shop.example/image.jpg")]
    #[case(
        "https://shop.example/it's (1).jpg?q=a\\c#f'g\\h",
        "https://shop.example/it%27s%20%281%29.jpg?q=a%5Cc#f%27g%5Ch"
    )]
    fn should_keep_the_image_url_inside_the_quoted_css_url_of_the_templates(
        #[case] image: &str,
        #[case] expected_image_url: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, Some(ContentPolicyDecision::Allowed))?;
        let NotificationContent::Watchlist { snapshot, .. } = &mut source.content else {
            return Err("watchlist content".into());
        };
        snapshot.image = Some(Url::parse(image)?);

        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        assert_eq!(Some(expected_image_url), data["image_url"].as_str());
        Ok(())
    }

    #[test]
    fn should_link_only_to_aura_historia_and_include_first_name_in_template_data()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = source(false, None)?;
        let data = rendered_data(&source, EmailLanguage::En, Some("Ada"), STAGE_ORIGIN);

        assert_eq!(
            Some(
                tagged(
                    "https://stage.aura-historia.com/en/products/antique-vase-a1b2c3",
                    "watchlist-update-availability"
                )
                .as_str()
            ),
            data["product_listing_url"].as_str()
        );
        assert_eq!(
            Some(
                tagged(
                    "https://stage.aura-historia.com/en/me/watchlist",
                    "watchlist-update-availability"
                )
                .as_str()
            ),
            data["watchlist_url"].as_str()
        );
        assert_eq!(
            Some(
                tagged(
                    "https://stage.aura-historia.com/en",
                    "watchlist-update-availability"
                )
                .as_str()
            ),
            data["home_url"].as_str()
        );
        assert_eq!(Some("Ada"), data["first_name"].as_str());
        assert!(data.get("listing_source_slug_id").is_none());
        assert!(data.get("product_listing_title_slug_id").is_none());
        assert!(data.get("view_url").is_none());
        Ok(())
    }

    #[test]
    fn should_localize_template_data_with_resolved_email_language()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        source.presentation_preferences.language = Language::Zh;
        let email_language = EmailLanguage::resolve(source.presentation_preferences.language);
        let data = rendered_data(&source, email_language, None, STAGE_ORIGIN);

        assert_eq!(Some("Available"), data["old_availability"].as_str());
        assert_eq!(Some("In stock"), data["new_availability"].as_str());
        Ok(())
    }

    #[test]
    fn should_render_null_for_absent_watchlist_availability()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { change, .. } = &mut source.content else {
            return Err(
                std::io::Error::other("test source is not a watchlist notification").into(),
            );
        };
        *change = NotificationWatchlistChange::AvailabilityChange {
            old_availability: None,
            new_availability: Some(ListingAvailability::InStock),
        };

        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        assert!(data["old_availability"].is_null());
        assert_eq!(Some("In stock"), data["new_availability"].as_str());
        assert_eq!(
            Some("availability_change"),
            data["notification_type"].as_str()
        );
        Ok(())
    }

    #[test]
    fn should_localize_notification_title_with_resolved_email_language()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        source.presentation_preferences.language = Language::Zh;
        let NotificationContent::Watchlist { snapshot, .. } = &mut source.content else {
            return Err(
                std::io::Error::other("test source is not a watchlist notification").into(),
            );
        };
        snapshot.title = Some(HashMap::from([
            (
                Language::En,
                serde_json::from_value(json!("English title"))?,
            ),
            (
                Language::Zh,
                serde_json::from_value(json!("Chinese title"))?,
            ),
        ]));

        let email_language = EmailLanguage::resolve(source.presentation_preferences.language);
        let data = rendered_data(&source, email_language, None, STAGE_ORIGIN);

        assert_eq!(Some("English title"), data["title"].as_str());
        Ok(())
    }

    #[rstest]
    #[case(Currency::Eur, "10.00 €", "9.00 €")]
    #[case(Currency::Usd, "$10.00", "$9.00")]
    fn should_format_watchlist_prices_in_their_source_currency(
        #[case] currency: Currency,
        #[case] expected_old_price: &str,
        #[case] expected_new_price: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { change, .. } = &mut source.content else {
            return Err(
                std::io::Error::other("test source is not a watchlist notification").into(),
            );
        };
        *change = NotificationWatchlistChange::PriceChange {
            old_price: Some(Price::new(MonetaryAmount::from(1000_u64), currency).into()),
            new_price: Some(Price::new(MonetaryAmount::from(900_u64), currency).into()),
        };

        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        assert_eq!(Some(expected_old_price), data["old_price"].as_str());
        assert_eq!(Some(expected_new_price), data["new_price"].as_str());
        Ok(())
    }

    #[rstest]
    #[case(EmailLanguage::De, Currency::Eur, 123_456_789, "1.234.567,89 €")]
    #[case(EmailLanguage::En, Currency::Eur, 123_456_789, "1,234,567.89 €")]
    #[case(
        EmailLanguage::Fr,
        Currency::Eur,
        123_456_789,
        "1\u{a0}234\u{a0}567,89 €"
    )]
    #[case(EmailLanguage::Es, Currency::Eur, 123_456_789, "1.234.567,89 €")]
    #[case(EmailLanguage::It, Currency::Eur, 123_456_789, "1.234.567,89 €")]
    #[case(EmailLanguage::En, Currency::Usd, 480_000, "$4,800.00")]
    #[case(EmailLanguage::De, Currency::Usd, 480_000, "$4.800,00")]
    #[case(EmailLanguage::De, Currency::Eur, 99_999, "999,99 €")]
    #[case(EmailLanguage::Es, Currency::Eur, 123_450, "1234,50 €")]
    #[case(EmailLanguage::Es, Currency::Eur, 1_234_500, "12.345,00 €")]
    #[case(EmailLanguage::It, Currency::Eur, 123_450, "1.234,50 €")]
    #[case(EmailLanguage::En, Currency::Jpy, 1_500_000, "¥1,500,000")]
    fn should_write_prices_with_the_digit_conventions_of_the_email_language(
        #[case] language: EmailLanguage,
        #[case] currency: Currency,
        #[case] amount: u64,
        #[case] expected: &str,
    ) {
        let price = Price::new(MonetaryAmount::from(amount), currency);

        assert_eq!(
            Some(expected.to_owned()),
            price_text(Some(price.into()), language)
        );
    }

    #[rstest]
    #[case(EmailLanguage::De, "Preis auf Anfrage")]
    #[case(EmailLanguage::En, "Price on request")]
    #[case(EmailLanguage::Fr, "Prix sur demande")]
    #[case(EmailLanguage::Es, "Precio a consultar")]
    #[case(EmailLanguage::It, "Prezzo su richiesta")]
    fn should_localize_on_request_watchlist_prices(
        #[case] language: EmailLanguage,
        #[case] expected: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { change, .. } = &mut source.content else {
            return Err(
                std::io::Error::other("test source is not a watchlist notification").into(),
            );
        };
        *change = NotificationWatchlistChange::PriceChange {
            old_price: None,
            new_price: Some(ProductListingPrice::OnRequest),
        };

        let data = rendered_data(&source, language, None, STAGE_ORIGIN);

        assert!(data["old_price"].is_null());
        assert_eq!(Some(expected), data["new_price"].as_str());
        Ok(())
    }

    #[test]
    fn should_render_both_bounds_of_a_watchlist_price_range()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { change, .. } = &mut source.content else {
            return Err(
                std::io::Error::other("test source is not a watchlist notification").into(),
            );
        };
        *change = NotificationWatchlistChange::PriceChange {
            old_price: Some(Price::new(MonetaryAmount::from(120_000_u64), Currency::Eur).into()),
            new_price: Some(
                product_listing_core::product_listing_price::PriceRange::from_amounts(
                    Currency::Eur,
                    100_000_u64,
                    150_000_u64,
                )?
                .into(),
            ),
        };

        let data = rendered_data(&source, EmailLanguage::De, None, STAGE_ORIGIN);

        assert_eq!(Some("1.200,00 €"), data["old_price"].as_str());
        assert_eq!(Some("1.000,00 € – 1.500,00 €"), data["new_price"].as_str());
        Ok(())
    }

    #[test]
    fn should_distinguish_zero_and_absent_watchlist_prices()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { change, .. } = &mut source.content else {
            return Err(
                std::io::Error::other("test source is not a watchlist notification").into(),
            );
        };
        *change = NotificationWatchlistChange::PriceChange {
            old_price: None,
            new_price: Some(Price::new(MonetaryAmount::from(0_u64), Currency::Eur).into()),
        };

        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        assert!(data["old_price"].is_null());
        assert_eq!(Some("0.00 €"), data["new_price"].as_str());
        Ok(())
    }

    #[rstest]
    #[case(true)]
    #[case(false)]
    fn should_flag_listing_source_partner_from_send_time_partner_status(
        #[case] partner: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let listing_source_id = source
            .content
            .listing_source_id()
            .ok_or("fixture names a listing source")?;
        if partner {
            source.partner_listing_source_ids = HashSet::from([listing_source_id]);
        }

        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        assert_eq!(Some(partner), data["listing_source_partner"].as_bool());
        Ok(())
    }

    #[test]
    fn should_flag_digest_cards_by_their_own_listing_source_partner_status()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { snapshot, .. } = source.content.clone() else {
            return Err("fixture is not a watchlist notification".into());
        };
        let member = |listing_source_id| NotificationContent::SearchFilter {
            origin_event_id: EventId::new(),
            product_listing_id: ProductListingId::new(),
            user_search_filter_id:
                search_filter_core::user_search_filter_id::UserSearchFilterId::new(),
            snapshot: ProductListingNotificationSnapshot {
                listing_source_id,
                ..snapshot.clone()
            },
            user_search_filter_name: "Art Nouveau".into(),
        };
        let partner = ListingSourceId::new();
        let other = ListingSourceId::new();
        source.partner_listing_source_ids = HashSet::from([partner]);
        source.saved_search_digest = Some(
            notification_service::saved_search_digest::SavedSearchEmailDigest {
                digest_id: notification_core::saved_search_digest_id::SavedSearchDigestId::new(),
                window_end: time::OffsetDateTime::UNIX_EPOCH,
                members: vec![member(partner), member(other)],
            },
        );

        let data = rendered_data(&source, EmailLanguage::En, None, STAGE_ORIGIN);

        let mut flags = data["listings"]
            .as_array()
            .ok_or("digest listings")?
            .iter()
            .map(|card| card["listing_source_partner"].as_bool())
            .collect::<Vec<_>>();
        flags.sort();
        assert_eq!(vec![Some(false), Some(true)], flags);
        Ok(())
    }

    #[test]
    fn should_show_the_price_and_noteworthy_availability_of_each_digest_card()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { snapshot, .. } = source.content.clone() else {
            return Err("fixture is not a watchlist notification".into());
        };
        let member = |name: &str,
                      price: Option<ProductListingPrice>,
                      availability: Option<ListingAvailability>|
         -> Result<NotificationContent, Box<dyn std::error::Error>> {
            Ok(NotificationContent::SearchFilter {
                origin_event_id: EventId::new(),
                product_listing_id: ProductListingId::new(),
                user_search_filter_id:
                    search_filter_core::user_search_filter_id::UserSearchFilterId::new(),
                snapshot: ProductListingNotificationSnapshot {
                    listing_source_name: ListingSourceName::try_from(name)?,
                    price,
                    availability,
                    ..snapshot.clone()
                },
                user_search_filter_name: "Art Nouveau".into(),
            })
        };
        source.saved_search_digest = Some(
            notification_service::saved_search_digest::SavedSearchEmailDigest {
                digest_id: notification_core::saved_search_digest_id::SavedSearchDigestId::new(),
                window_end: time::OffsetDateTime::UNIX_EPOCH,
                members: vec![
                    member(
                        "Reserved",
                        Some(Price::new(MonetaryAmount::from(480_000_u64), Currency::Eur).into()),
                        Some(ListingAvailability::Reserved),
                    )?,
                    member(
                        "Plainly available",
                        Some(ProductListingPrice::OnRequest),
                        Some(ListingAvailability::Available),
                    )?,
                    member("Nothing stated", None, None)?,
                    member(
                        "Without price",
                        None,
                        Some(ListingAvailability::LimitedAvailability),
                    )?,
                ],
            },
        );

        let data = rendered_data(&source, EmailLanguage::De, None, STAGE_ORIGIN);

        let facts = data["listings"]
            .as_array()
            .ok_or("digest listings")?
            .iter()
            .map(|card| {
                (
                    card["listing_source_name"].as_str().unwrap_or_default(),
                    (card["price"].as_str(), card["availability"].as_str()),
                )
            })
            .collect::<HashMap<_, _>>();
        assert_eq!(
            HashMap::from([
                ("Reserved", (Some("4.800,00 €"), Some("Reserviert"))),
                ("Plainly available", (Some("Preis auf Anfrage"), None)),
                ("Nothing stated", (None, None)),
                ("Without price", (None, Some("Begrenzt verfügbar"))),
            ]),
            facts
        );
        Ok(())
    }

    #[rstest]
    #[case(ListingAvailability::LimitedAvailability, Some("Limited availability"))]
    #[case(ListingAvailability::Reserved, Some("Reserved"))]
    #[case(ListingAvailability::BackOrder, Some("Backorder"))]
    #[case(ListingAvailability::MadeToOrder, Some("Made to order"))]
    #[case(ListingAvailability::PreOrder, Some("Pre-order"))]
    #[case(ListingAvailability::PreSale, Some("Presale"))]
    #[case(ListingAvailability::Available, None)]
    #[case(ListingAvailability::InStock, None)]
    #[case(ListingAvailability::Unavailable, None)]
    #[case(ListingAvailability::OutOfStock, None)]
    #[case(ListingAvailability::SoldOut, None)]
    fn should_name_only_the_availability_that_changes_how_a_piece_can_be_had(
        #[case] availability: ListingAvailability,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(
            expected,
            noteworthy_availability_text(availability, Language::En)
        );
    }

    #[test]
    fn should_tag_every_web_app_link_with_exactly_the_utm_parameters_of_its_email_kind()
    -> Result<(), Box<dyn std::error::Error>> {
        let slug_id = ProductListingSlugId::raw("antique-vase-a1b2c3")?;
        for template_type in EmailTemplateType::ALL {
            for language in EmailLanguage::ALL {
                let links =
                    FrontendLinks::new("https://stage.aura-historia.com", language, template_type);
                let pages = [
                    ("", links.home()),
                    (
                        "/products/antique-vase-a1b2c3",
                        links.product_listing(&slug_id),
                    ),
                    ("/me/watchlist", links.watchlist()),
                    ("/me/search-filters", links.search_filters()),
                    ("/me/search-filter/sf_1", links.search_filter("sf_1")),
                    ("/partners/applications", links.partner_applications()),
                ];
                for (path, link) in pages {
                    let url = Url::parse(&link)?;

                    assert_eq!(format!("/{}{path}", language.as_str()), url.path());
                    assert_eq!(None, url.fragment(), "{link}");
                    assert_eq!(
                        [
                            ("utm_source".to_owned(), "transactional".to_owned()),
                            ("utm_medium".to_owned(), "email".to_owned()),
                            (
                                "utm_campaign".to_owned(),
                                utm_campaign(template_type).to_owned()
                            ),
                        ],
                        url.query_pairs()
                            .map(|(key, value)| (key.into_owned(), value.into_owned()))
                            .collect::<Vec<_>>()
                            .as_slice(),
                        "{link}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn should_keep_the_newsletter_confirmation_token_in_the_fragment_of_an_untagged_link()
    -> Result<(), Box<dyn std::error::Error>> {
        let token = RawNewsletterConfirmationToken::from_entropy([0x5a; 32]);
        let links = FrontendLinks::new(
            "https://stage.aura-historia.com",
            EmailLanguage::Fr,
            EmailTemplateType::NewsletterConfirmation,
        );

        let url = Url::parse(&links.newsletter_confirmation(&token))?;

        assert_eq!("/fr/newsletter/confirm", url.path());
        assert_eq!(None, url.query());
        assert_eq!(
            Some(format!("token={}", token.as_str()).as_str()),
            url.fragment()
        );
        Ok(())
    }

    #[rstest]
    #[case(EmailTemplateType::WatchlistUpdatePrice, "watchlist-update-price")]
    #[case(
        EmailTemplateType::WatchlistUpdateAvailability,
        "watchlist-update-availability"
    )]
    #[case(EmailTemplateType::SavedSearchDigest, "saved-search-digest")]
    #[case(
        EmailTemplateType::PartnershipApplicationApproval,
        "partnership-application-approval"
    )]
    #[case(
        EmailTemplateType::PartnershipApplicationRejection,
        "partnership-application-rejection"
    )]
    #[case(EmailTemplateType::ContentNoticeReceipt, "content-notice-receipt")]
    #[case(EmailTemplateType::ContentNoticeApproved, "content-notice-approved")]
    #[case(EmailTemplateType::ContentNoticeRejected, "content-notice-rejected")]
    #[case(EmailTemplateType::NewsletterConfirmation, "newsletter-confirmation")]
    fn should_keep_the_utm_campaign_of_every_email_kind_stable(
        #[case] template_type: EmailTemplateType,
        #[case] expected: &str,
    ) {
        assert_eq!(expected, utm_campaign(template_type));
    }

    #[test]
    fn should_give_every_email_kind_its_own_url_safe_utm_campaign() {
        let campaigns = EmailTemplateType::ALL.map(utm_campaign);

        assert_eq!(
            EmailTemplateType::ALL.len(),
            campaigns.iter().collect::<HashSet<_>>().len()
        );
        for campaign in campaigns {
            assert!(
                !campaign.is_empty()
                    && campaign
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'-'),
                "{campaign:?} is not a lowercase, URL-safe campaign"
            );
        }
    }

    #[rstest]
    #[case(
        EmailLanguage::De,
        "https://stage.aura-historia.com/de/partners/applications"
    )]
    #[case(
        EmailLanguage::En,
        "https://stage.aura-historia.com/en/partners/applications"
    )]
    #[case(
        EmailLanguage::Fr,
        "https://stage.aura-historia.com/fr/partners/applications"
    )]
    #[case(
        EmailLanguage::Es,
        "https://stage.aura-historia.com/es/partners/applications"
    )]
    #[case(
        EmailLanguage::It,
        "https://stage.aura-historia.com/it/partners/applications"
    )]
    fn should_link_partnership_decisions_to_localized_partner_applications(
        #[case] language: EmailLanguage,
        #[case] expected: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        source.content = NotificationContent::PartnershipApplication {
            partnership_application_id:
                partnership_core::partnership_application_id::PartnershipApplicationId::new(),
            snapshot: notification_core::notification::PartnershipApplicationNotificationSnapshot {
                party_name: party_core::party_name::PartyName::try_from("Antik und Stil")?,
                listing_source_name: ListingSourceName::try_from("antik-und-stil.de")?,
                image: None,
            },
            decision: PartnershipApplicationDecision::Approved,
        };

        let data = rendered_data(&source, language, None, STAGE_ORIGIN);

        assert_eq!(
            Some(tagged(expected, "partnership-application-approval").as_str()),
            data["partner_dashboard_url"].as_str()
        );
        Ok(())
    }

    #[test]
    fn should_render_no_template_for_a_search_filter_match_outside_a_digest()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut source = source(false, None)?;
        let NotificationContent::Watchlist { snapshot, .. } = source.content.clone() else {
            panic!("fixture")
        };
        source.content = NotificationContent::SearchFilter {
            origin_event_id: EventId::new(),
            product_listing_id: ProductListingId::new(),
            user_search_filter_id:
                search_filter_core::user_search_filter_id::UserSearchFilterId::new(),
            snapshot,
            user_search_filter_name: "Art Nouveau".into(),
        };

        assert_eq!(None, user_template_type(&source));
        assert_eq!(
            None,
            template_data(&source, EmailLanguage::De, None, STAGE_ORIGIN)
        );
        Ok(())
    }

    fn source(
        show_unassessed_or_sensitive_content: bool,
        content_policy: Option<ContentPolicyDecision>,
    ) -> Result<UserNotificationDeliverySource, Box<dyn std::error::Error>> {
        Ok(UserNotificationDeliverySource {
            saved_search_digest: None,
            notification_delivery_id: NotificationDeliveryId::new(),
            source_id: notification_service::ports::notification_delivery_repository::NotificationDeliverySourceId::Notification(NotificationId::new()),
            user_id: UserId::new(),
            channel: NotificationDeliveryChannel::Email,
            target_key: NotificationDeliveryTargetKey::primary(),
            content: NotificationContent::Watchlist {
                origin_event_id: EventId::new(),
                product_listing_id: ProductListingId::new(),
                snapshot: ProductListingNotificationSnapshot {
                    listing_source_id: ListingSourceId::new(),
                    source_listing_id: SourceListingId::try_from("source-product")
                        .unwrap_or_else(|error| panic!("valid source listing ID: {error}")),
                    listing_source_slug_id: ListingSourceSlugId::raw("test-source")
                        .unwrap_or_else(|error| panic!("valid test listing source slug: {error}")),
                    product_listing_title_slug_id: ProductListingSlugId::raw("antique-vase-a1b2c3")
                        .unwrap_or_else(|error| {
                            panic!("valid product listing title slug: {error}")
                        }),
                    listing_source_name: ListingSourceName::try_from("Test Listing Source")
                        .unwrap_or_else(|error| {
                            panic!("invalid test listing source name: {error}")
                        }),
                    title: None,
                    image: Some(Url::parse("https://shop.example/image.jpg")?),
                    content_policy,
                    price: None,
                    availability: None,
                    url: Url::parse("https://shop.example/product")?,
                    view_link: listing_source_core::ViewLink::non_affiliate(Url::parse("https://aura-historia.example/product")?),
                },
                change: NotificationWatchlistChange::AvailabilityChange {
                    old_availability: Some(ListingAvailability::Available),
                    new_availability: Some(ListingAvailability::InStock),
                },
            },
            presentation_preferences: NotificationPresentationPreferences {
                language: Language::En,
                show_unassessed_or_sensitive_content,
            },
            partner_listing_source_ids: HashSet::new(),
        })
    }
}
