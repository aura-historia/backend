//! Test-only helpers shared by the adapter's unit tests.
use crate::template_mapping::{EmailLanguage, EmailTemplateType, template_path};
use domain_primitives::event_id::EventId;
use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
use localization::Language;
use notification_core::{
    notification::{
        NotificationContent, NotificationWatchlistChange, ProductListingNotificationSnapshot,
    },
    notification_delivery::{NotificationDeliveryChannel, NotificationDeliveryTargetKey},
    notification_delivery_id::NotificationDeliveryId,
    notification_id::NotificationId,
};
use notification_service::{
    ports::notification_delivery_repository::UserNotificationDeliverySource,
    presentation::NotificationPresentationPreferences,
};
use product_listing_core::{
    content_policy::ContentPolicyDecision, listing_availability::ListingAvailability,
    product_listing_id::ProductListingId, product_listing_slug_id::ProductListingSlugId,
    source_listing_id::SourceListingId,
};
use std::collections::HashSet;
use url::Url;
use user_core::user_id::UserId;

static NEXT_ROOT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A fresh template root holding `content` for every template, with `overrides` replacing
/// or (`None`) removing single templates.
pub(crate) fn template_root(
    content: &str,
    overrides: &[(&str, Option<&str>)],
) -> std::io::Result<std::path::PathBuf> {
    let root = std::env::temp_dir().join(format!(
        "notification-email-templates-{}-{}",
        std::process::id(),
        NEXT_ROOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    for template_type in EmailTemplateType::ALL {
        for language in EmailLanguage::ALL {
            let path = root.join(template_path(template_type, language));
            std::fs::create_dir_all(path.parent().unwrap_or(&root))?;
            std::fs::write(path, content)?;
        }
    }
    for (template, replacement) in overrides {
        match replacement {
            Some(replacement) => std::fs::write(root.join(template), replacement)?,
            None => std::fs::remove_file(root.join(template))?,
        }
    }
    Ok(root)
}

/// The `href` values of a rendered email as a mail client reads them: the `&` and `=` that
/// Handlebars writes as entities inside a link are decoded.
pub(crate) fn rendered_hrefs(html: &str) -> Vec<String> {
    html.split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(|href| href.replace("&#x3D;", "=").replace("&amp;", "&"))
        .collect()
}

/// A fixed newsletter confirmation token key.
pub(crate) fn token_key() -> user_core::newsletter_confirmation::NewsletterConfirmationTokenKey {
    user_core::newsletter_confirmation::NewsletterConfirmationTokenKey::new(
        "0123456789abcdef0123456789abcdef",
    )
    .unwrap_or_else(|error| panic!("invalid test key: {error}"))
}

/// A watchlist availability notification to a user, the base fixture of the adapter's tests.
pub(crate) fn source(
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
