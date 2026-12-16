//! Template selection and variables of external emails: transactional email to an address
//! that does not belong to a user account (`docs/events/flow.md`, External email delivery).

use crate::template_mapping::{EmailLanguage, EmailTemplateType, FrontendLinks};
use content_notice_core::reason_category::ReasonCategory;
use notification_core::external_email::{
    ContentNoticeDecisionEmail, ContentNoticeEmailTarget, ContentNoticeReceipt,
    ContentNoticeRejectionEmail, ExternalEmailContent, NewsletterConfirmation,
};
use notification_service::ports::notification_delivery_repository::ExternalEmailDeliverySource;
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};
use user_core::newsletter_confirmation::{
    NewsletterConfirmationTokenKey, RawNewsletterConfirmationToken,
};

pub(crate) const fn external_template_type(content: &ExternalEmailContent) -> EmailTemplateType {
    match content {
        ExternalEmailContent::ContentNoticeReceipt(_) => EmailTemplateType::ContentNoticeReceipt,
        ExternalEmailContent::ContentNoticeApproved(_) => EmailTemplateType::ContentNoticeApproved,
        ExternalEmailContent::ContentNoticeRejected(_) => EmailTemplateType::ContentNoticeRejected,
        ExternalEmailContent::NewsletterConfirmation(_) => {
            EmailTemplateType::NewsletterConfirmation
        }
    }
}

/// Template variables of an external email. The recipient has no account, so the data
/// carries no name and no account or notification-settings links. Its web app links carry the
/// UTM parameters of the email kind that [`external_template_type`] selects for rendering.
pub(crate) fn external_template_data(
    source: &ExternalEmailDeliverySource,
    frontend_origin: &str,
    token_key: &NewsletterConfirmationTokenKey,
) -> Value {
    let language = EmailLanguage::resolve(source.language);
    let links = FrontendLinks::new(
        frontend_origin,
        language,
        external_template_type(&source.content),
    );
    let mut data = match &source.content {
        ExternalEmailContent::ContentNoticeReceipt(receipt) => {
            content_notice_receipt_data(receipt, language)
        }
        ExternalEmailContent::ContentNoticeApproved(email) => {
            content_notice_decision_data(email, language)
        }
        ExternalEmailContent::ContentNoticeRejected(email) => {
            content_notice_rejection_data(email, language)
        }
        ExternalEmailContent::NewsletterConfirmation(confirmation) => {
            newsletter_confirmation_data(confirmation, links, token_key)
        }
    };
    data["home_url"] = json!(links.home());
    data
}

/// The confirmation link with the token derived from the confirmation ID, so a retry or a
/// duplicate send renders the same link (`docs/marketing-consent.md`, Double opt-in).
fn newsletter_confirmation_data(
    confirmation: &NewsletterConfirmation,
    links: FrontendLinks<'_>,
    token_key: &NewsletterConfirmationTokenKey,
) -> Value {
    let token = RawNewsletterConfirmationToken::derive(token_key, confirmation.confirmation_id);
    json!({ "confirmation_url": links.newsletter_confirmation(&token) })
}

/// The receipt carries only data from Aura Historia's side (`docs/content-notices.md`,
/// Receipt email). `listing_target` tells a notice about one listing from one about the whole
/// provider; `listing_title` is empty when there is no listing title to name.
fn content_notice_receipt_data(receipt: &ContentNoticeReceipt, language: EmailLanguage) -> Value {
    let (listing_target, listing_title) = target_data(&receipt.target);
    json!({
        "reference": receipt.content_notice_id.to_string(),
        "received_at": utc_time_text(receipt.received_at, language),
        "provider_name": receipt.provider_name.as_ref(),
        "listing_target": listing_target,
        "listing_title": listing_title,
        "category_label": category_label(receipt.reason_category, language),
    })
}

/// A decision email carries the same data from Aura Historia's side as the receipt, with the
/// decision time in place of the receipt time (`docs/content-notices.md`, Decision email).
fn content_notice_decision_data(
    email: &ContentNoticeDecisionEmail,
    language: EmailLanguage,
) -> Value {
    let (listing_target, listing_title) = target_data(&email.target);
    json!({
        "reference": email.content_notice_id.to_string(),
        "decided_at": utc_time_text(email.decided_at, language),
        "provider_name": email.provider_name.as_ref(),
        "listing_target": listing_target,
        "listing_title": listing_title,
    })
}

/// The rejection adds the administrator's reason, which the template escapes like every other
/// value.
fn content_notice_rejection_data(
    email: &ContentNoticeRejectionEmail,
    language: EmailLanguage,
) -> Value {
    let mut data = content_notice_decision_data(&email.decision, language);
    data["rejection_reason"] = json!(email.rejection_reason.as_str());
    data
}

/// Whether the notice is about one listing rather than the whole provider, and that listing's
/// title, empty when there is none to name.
fn target_data(target: &ContentNoticeEmailTarget) -> (bool, &str) {
    match target {
        ContentNoticeEmailTarget::ListingSource => (false, ""),
        ContentNoticeEmailTarget::ProductListing { title } => {
            (true, title.as_ref().map_or("", |title| title.as_str()))
        }
    }
}

/// A time in UTC, written the way the email language writes dates and labelled `UTC`, because
/// the recipient's time zone is unknown.
fn utc_time_text(time: OffsetDateTime, language: EmailLanguage) -> String {
    let utc = time.to_offset(UtcOffset::UTC);
    let day = utc.day();
    let month = month_name(utc.month(), language);
    let year = utc.year();
    let time = format!("{:02}:{:02} UTC", utc.hour(), utc.minute());
    match language {
        EmailLanguage::De => format!("{day}. {month} {year} um {time}"),
        EmailLanguage::En => format!("{day} {month} {year} at {time}"),
        EmailLanguage::Fr if day == 1 => format!("1er {month} {year} à {time}"),
        EmailLanguage::Fr => format!("{day} {month} {year} à {time}"),
        EmailLanguage::Es => format!("{day} de {month} de {year} a las {time}"),
        EmailLanguage::It if day == 1 => format!("1º {month} {year} alle {time}"),
        EmailLanguage::It => format!("{day} {month} {year} alle {time}"),
    }
}

fn month_name(month: time::Month, language: EmailLanguage) -> &'static str {
    const DE: [&str; 12] = [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ];
    const EN: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const FR: [&str; 12] = [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ];
    const ES: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    const IT: [&str; 12] = [
        "gennaio",
        "febbraio",
        "marzo",
        "aprile",
        "maggio",
        "giugno",
        "luglio",
        "agosto",
        "settembre",
        "ottobre",
        "novembre",
        "dicembre",
    ];
    let names = match language {
        EmailLanguage::De => &DE,
        EmailLanguage::En => &EN,
        EmailLanguage::Fr => &FR,
        EmailLanguage::Es => &ES,
        EmailLanguage::It => &IT,
    };
    names[usize::from(u8::from(month)) - 1]
}

fn category_label(category: ReasonCategory, language: EmailLanguage) -> &'static str {
    match language {
        EmailLanguage::De => match category {
            ReasonCategory::ProviderOptOut => "Der Anbieter möchte nicht gelistet werden",
            ReasonCategory::RightsInfringement => "Rechtsverletzung",
            ReasonCategory::IllegalContent => "Rechtswidrige Inhalte",
            ReasonCategory::IncorrectInformation => "Fehlerhafte Angaben",
            ReasonCategory::Other => "Sonstiges",
        },
        EmailLanguage::En => match category {
            ReasonCategory::ProviderOptOut => "The provider does not want to be listed",
            ReasonCategory::RightsInfringement => "Rights infringement",
            ReasonCategory::IllegalContent => "Illegal content",
            ReasonCategory::IncorrectInformation => "Incorrect information",
            ReasonCategory::Other => "Other",
        },
        EmailLanguage::Fr => match category {
            ReasonCategory::ProviderOptOut => "Le fournisseur ne souhaite pas être référencé",
            ReasonCategory::RightsInfringement => "Atteinte à des droits",
            ReasonCategory::IllegalContent => "Contenu illicite",
            ReasonCategory::IncorrectInformation => "Informations inexactes",
            ReasonCategory::Other => "Autre",
        },
        EmailLanguage::Es => match category {
            ReasonCategory::ProviderOptOut => "El proveedor no desea aparecer en el listado",
            ReasonCategory::RightsInfringement => "Infracción de derechos",
            ReasonCategory::IllegalContent => "Contenido ilícito",
            ReasonCategory::IncorrectInformation => "Información incorrecta",
            ReasonCategory::Other => "Otro",
        },
        EmailLanguage::It => match category {
            ReasonCategory::ProviderOptOut => "Il fornitore non desidera essere elencato",
            ReasonCategory::RightsInfringement => "Violazione di diritti",
            ReasonCategory::IllegalContent => "Contenuto illegale",
            ReasonCategory::IncorrectInformation => "Informazioni errate",
            ReasonCategory::Other => "Altro",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template_mapping::template_path;
    use crate::test_support::token_key;
    use content_notice_core::{
        content_notice_id::ContentNoticeId, content_notice_target::ProductListingTitleSnapshot,
    };
    use listing_source_core::ListingSourceName;
    use localization::Language;
    use notification_core::{
        external_email::ExternalEmailRecipient, external_email_message_id::ExternalEmailMessageId,
        notification_delivery_id::NotificationDeliveryId,
    };
    use rstest::rstest;
    use strum::IntoEnumIterator;
    use time::macros::datetime;
    use user_core::newsletter_confirmation_id::NewsletterConfirmationId;

    fn source(language: Language, content: ExternalEmailContent) -> ExternalEmailDeliverySource {
        ExternalEmailDeliverySource {
            notification_delivery_id: NotificationDeliveryId::new(),
            external_email_message_id: ExternalEmailMessageId::new(),
            recipient: ExternalEmailRecipient::try_from("notifier@example.test")
                .unwrap_or_else(|error| panic!("invalid test recipient: {error}")),
            language,
            content,
        }
    }

    fn receipt(target: ContentNoticeEmailTarget) -> ContentNoticeReceipt {
        ContentNoticeReceipt {
            content_notice_id: ContentNoticeId::new(),
            received_at: datetime!(2026-11-14 13:05:59 +01:00),
            provider_name: ListingSourceName::try_from("Antik Shop")
                .unwrap_or_else(|error| panic!("invalid test name: {error}")),
            target,
            reason_category: ReasonCategory::RightsInfringement,
        }
    }

    fn listing(title: Option<&str>) -> ContentNoticeEmailTarget {
        ContentNoticeEmailTarget::ProductListing {
            title: title.map(|title| {
                ProductListingTitleSnapshot::try_from(title)
                    .unwrap_or_else(|error| panic!("invalid test title: {error}"))
            }),
        }
    }

    const STAGE_ORIGIN: &str = "https://stage.aura-historia.com";

    #[rstest]
    #[case(Language::De, "de")]
    #[case(Language::En, "en")]
    #[case(Language::Es, "es")]
    #[case(Language::Fr, "fr")]
    #[case(Language::It, "it")]
    #[case(Language::Ja, "en")]
    fn should_resolve_external_template_key_from_the_message_language(
        #[case] language: Language,
        #[case] expected_key_language: &str,
    ) {
        let source = source(
            language,
            ExternalEmailContent::ContentNoticeReceipt(receipt(
                ContentNoticeEmailTarget::ListingSource,
            )),
        );

        assert_eq!(
            format!("content-notice/receipt/{expected_key_language}.html"),
            template_path(
                external_template_type(&source.content),
                EmailLanguage::resolve(source.language),
            )
        );
    }

    #[test]
    fn should_give_a_listing_receipt_only_its_reference_target_category_and_home_link() {
        let receipt = receipt(listing(Some("Jugendstil-Vase")));
        let reference = receipt.content_notice_id.to_string();
        let source = source(
            Language::De,
            ExternalEmailContent::ContentNoticeReceipt(receipt),
        );

        assert_eq!(
            json!({
                "reference": reference,
                "received_at": "14. November 2026 um 12:05 UTC",
                "provider_name": "Antik Shop",
                "listing_target": true,
                "listing_title": "Jugendstil-Vase",
                "category_label": "Rechtsverletzung",
                "home_url": "https://stage.aura-historia.com/de?utm_source=transactional&utm_medium=email&utm_campaign=content-notice-receipt",
            }),
            external_template_data(&source, STAGE_ORIGIN, &token_key())
        );
        assert_eq!(
            "content-notice/receipt/de.html",
            template_path(external_template_type(&source.content), EmailLanguage::De,)
        );
    }

    fn decision(target: ContentNoticeEmailTarget) -> ContentNoticeDecisionEmail {
        ContentNoticeDecisionEmail {
            content_notice_id: ContentNoticeId::new(),
            decided_at: datetime!(2026-12-16 10:15:00 +01:00),
            provider_name: ListingSourceName::try_from("Antik Shop")
                .unwrap_or_else(|error| panic!("invalid test name: {error}")),
            target,
        }
    }

    #[test]
    fn should_give_an_approval_only_its_reference_decision_time_target_and_home_link() {
        let email = decision(listing(Some("Jugendstil-Vase")));
        let reference = email.content_notice_id.to_string();
        let source = source(
            Language::Fr,
            ExternalEmailContent::ContentNoticeApproved(email),
        );

        assert_eq!(
            json!({
                "reference": reference,
                "decided_at": "16 décembre 2026 à 09:15 UTC",
                "provider_name": "Antik Shop",
                "listing_target": true,
                "listing_title": "Jugendstil-Vase",
                "home_url": "https://stage.aura-historia.com/fr?utm_source=transactional&utm_medium=email&utm_campaign=content-notice-approved",
            }),
            external_template_data(&source, STAGE_ORIGIN, &token_key())
        );
        assert_eq!(
            "content-notice/approved/fr.html",
            template_path(external_template_type(&source.content), EmailLanguage::Fr)
        );
    }

    #[test]
    fn should_add_the_admin_reason_to_the_data_of_a_rejection() {
        let email = decision(ContentNoticeEmailTarget::ListingSource);
        let reference = email.content_notice_id.to_string();
        let source = source(
            Language::En,
            ExternalEmailContent::ContentNoticeRejected(ContentNoticeRejectionEmail {
                decision: email,
                rejection_reason: content_notice_core::rejection_reason::RejectionReason::try_from(
                    "The listing is lawful.\nIt stays.",
                )
                .unwrap_or_else(|error| panic!("invalid test reason: {error}")),
            }),
        );

        assert_eq!(
            json!({
                "reference": reference,
                "decided_at": "16 December 2026 at 09:15 UTC",
                "provider_name": "Antik Shop",
                "listing_target": false,
                "listing_title": "",
                "rejection_reason": "The listing is lawful.\nIt stays.",
                "home_url": "https://stage.aura-historia.com/en?utm_source=transactional&utm_medium=email&utm_campaign=content-notice-rejected",
            }),
            external_template_data(&source, STAGE_ORIGIN, &token_key())
        );
        assert_eq!(
            "content-notice/rejected/en.html",
            template_path(external_template_type(&source.content), EmailLanguage::En)
        );
    }

    #[test]
    fn should_give_a_newsletter_confirmation_only_its_derived_link_and_home_link() {
        let confirmation_id = NewsletterConfirmationId::new();
        let source = source(
            Language::It,
            ExternalEmailContent::NewsletterConfirmation(NewsletterConfirmation {
                confirmation_id,
            }),
        );
        let token = RawNewsletterConfirmationToken::derive(&token_key(), confirmation_id);

        assert_eq!(
            json!({
                "confirmation_url": format!(
                    "https://stage.aura-historia.com/it/newsletter/confirm#token={}",
                    token.as_str()
                ),
                "home_url": "https://stage.aura-historia.com/it?utm_source=transactional&utm_medium=email&utm_campaign=newsletter-confirmation",
            }),
            external_template_data(&source, STAGE_ORIGIN, &token_key())
        );
        assert_eq!(
            "newsletter/confirmation/it.html",
            template_path(external_template_type(&source.content), EmailLanguage::It)
        );
    }

    #[rstest]
    #[case(ContentNoticeEmailTarget::ListingSource, false)]
    #[case(listing(None), true)]
    fn should_tell_provider_receipts_from_untitled_listing_receipts(
        #[case] target: ContentNoticeEmailTarget,
        #[case] listing_target: bool,
    ) {
        let source = source(
            Language::En,
            ExternalEmailContent::ContentNoticeReceipt(receipt(target)),
        );

        let data = external_template_data(&source, STAGE_ORIGIN, &token_key());

        assert_eq!(json!(listing_target), data["listing_target"]);
        assert_eq!(json!(""), data["listing_title"]);
    }

    #[rstest]
    #[case(EmailLanguage::De, "1. Januar 2027 um 00:00 UTC")]
    #[case(EmailLanguage::En, "1 January 2027 at 00:00 UTC")]
    #[case(EmailLanguage::Fr, "1er janvier 2027 à 00:00 UTC")]
    #[case(EmailLanguage::Es, "1 de enero de 2027 a las 00:00 UTC")]
    #[case(EmailLanguage::It, "1º gennaio 2027 alle 00:00 UTC")]
    fn should_write_a_time_in_utc_for_the_email_language(
        #[case] language: EmailLanguage,
        #[case] expected: &str,
    ) {
        assert_eq!(
            expected,
            utc_time_text(datetime!(2026-12-31 19:00:30 -05:00), language)
        );
    }

    #[test]
    fn should_name_every_month_distinctly_in_every_email_language() {
        for language in [
            EmailLanguage::De,
            EmailLanguage::En,
            EmailLanguage::Fr,
            EmailLanguage::Es,
            EmailLanguage::It,
        ] {
            let names =
                std::iter::successors(Some(time::Month::January), |month| Some(month.next()))
                    .take(12)
                    .map(|month| month_name(month, language))
                    .collect::<std::collections::HashSet<_>>();
            assert_eq!(12, names.len(), "{language:?}");
        }
        assert_eq!(
            "Dezember",
            month_name(time::Month::December, EmailLanguage::De)
        );
    }

    #[test]
    fn should_label_every_reason_category_distinctly_in_every_email_language() {
        for language in [
            EmailLanguage::De,
            EmailLanguage::En,
            EmailLanguage::Fr,
            EmailLanguage::Es,
            EmailLanguage::It,
        ] {
            let labels = ReasonCategory::iter()
                .map(|category| category_label(category, language))
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(ReasonCategory::iter().count(), labels.len(), "{language:?}");
        }
    }
}
