//! Transactional email to an address that does not belong to a user account.
//!
//! A producer in any bounded context enqueues an external email in its own business
//! transaction and the notification delivery pipeline sends it; `docs/events/flow.md`
//! (External email delivery) owns the contract.

use content_notice_core::{
    content_notice::ContentNotice,
    content_notice_decision::ContentNoticeDecisionOutcome,
    content_notice_id::ContentNoticeId,
    content_notice_target::{ContentNoticeTarget, ProductListingTitleSnapshot},
    reason_category::ReasonCategory,
    rejection_reason::RejectionReason,
};
use domain_primitives::email_address::{AsciiAddressError, ascii_address, is_bare_address};
use listing_source_core::ListingSourceName;
use serde_email::Email;
use strum::IntoEnumIterator;
use time::OffsetDateTime;
use user_core::newsletter_confirmation_id::NewsletterConfirmationId;
use uuid::Uuid;

/// The address an external email is sent to: a bare ASCII address without display text, as
/// the email provider requires; a producer converts an international domain to punycode.
/// It is personal data, so `Debug` and errors never repeat it.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalEmailRecipient(Email);

/// Why a recipient address was rejected. It never repeats the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidExternalEmailRecipient {
    #[error("email address is invalid")]
    Invalid,
    #[error("email address must be a bare address without display text, spaces or controls")]
    NotBareAddress,
    #[error("email address must be ASCII, with an international domain in punycode")]
    NotAscii,
    #[error("email address must not exceed {max_bytes} bytes")]
    TooLong { max_bytes: usize },
}

impl ExternalEmailRecipient {
    pub const MAX_BYTES: usize = 320;

    pub fn as_email(&self) -> &Email {
        &self.0
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Accepts what [`TryFrom`] accepts and also an international domain, which it converts to
    /// its punycode form with [`ascii_address`], as producers must before they enqueue. A
    /// non-ASCII local part stays rejected. The conversion maps lookalike spellings to one
    /// domain, so use the converted address, not the input, wherever the recipient's identity
    /// matters.
    pub fn from_international_address(value: &str) -> Result<Self, InvalidExternalEmailRecipient> {
        let value = value.trim();
        if !is_bare_address(value) {
            return Err(InvalidExternalEmailRecipient::NotBareAddress);
        }
        match ascii_address(value) {
            Ok(ascii) => Self::try_from(ascii.as_ref()),
            Err(AsciiAddressError::NonAsciiLocalPart) => {
                Err(InvalidExternalEmailRecipient::NotAscii)
            }
            Err(AsciiAddressError::Invalid) => Err(InvalidExternalEmailRecipient::Invalid),
        }
    }
}

impl TryFrom<&str> for ExternalEmailRecipient {
    type Error = InvalidExternalEmailRecipient;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let value = value.trim();
        if value.len() > Self::MAX_BYTES {
            return Err(InvalidExternalEmailRecipient::TooLong {
                max_bytes: Self::MAX_BYTES,
            });
        }
        if !is_bare_address(value) {
            return Err(InvalidExternalEmailRecipient::NotBareAddress);
        }
        if !value.is_ascii() {
            return Err(InvalidExternalEmailRecipient::NotAscii);
        }
        // The email error repeats the address, so it is not kept as the cause.
        Email::new(value)
            .map(Self)
            .map_err(|_| InvalidExternalEmailRecipient::Invalid)
    }
}

impl TryFrom<String> for ExternalEmailRecipient {
    type Error = InvalidExternalEmailRecipient;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::try_from(value.as_str())
    }
}

impl std::fmt::Debug for ExternalEmailRecipient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("ExternalEmailRecipient")
            .field(&"<redacted>")
            .finish()
    }
}

/// The typed template variables of an external email. Each variant is one template kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalEmailContent {
    /// Confirms to a notifier that their content notice was received (DSA Art. 16(4)).
    ContentNoticeReceipt(ContentNoticeReceipt),
    /// Tells a notifier that their content notice was approved and its target removed
    /// (DSA Art. 16(5)).
    ContentNoticeApproved(ContentNoticeDecisionEmail),
    /// Tells a notifier that their content notice was rejected, and why (DSA Art. 16(5)).
    ContentNoticeRejected(ContentNoticeRejectionEmail),
    /// Asks the owner of an address to confirm a newsletter subscription (double opt-in).
    NewsletterConfirmation(NewsletterConfirmation),
}

impl ExternalEmailContent {
    pub const fn template(&self) -> ExternalEmailTemplate {
        match self {
            Self::ContentNoticeReceipt(_) => ExternalEmailTemplate::ContentNoticeReceipt,
            Self::ContentNoticeApproved(_) => ExternalEmailTemplate::ContentNoticeApproved,
            Self::ContentNoticeRejected(_) => ExternalEmailTemplate::ContentNoticeRejected,
            Self::NewsletterConfirmation(_) => ExternalEmailTemplate::NewsletterConfirmation,
        }
    }

    /// The email that tells the notifier the decision on `notice`, or `None` while it is
    /// undecided.
    pub fn content_notice_decision(notice: &ContentNotice) -> Option<Self> {
        let decision = notice.decision()?;
        let email = ContentNoticeDecisionEmail {
            content_notice_id: notice.id(),
            decided_at: decision.decided_at,
            provider_name: notice.target_snapshot().listing_source.name.clone(),
            target: ContentNoticeEmailTarget::for_notice(notice),
        };
        Some(match &decision.outcome {
            ContentNoticeDecisionOutcome::Approved { .. } => Self::ContentNoticeApproved(email),
            ContentNoticeDecisionOutcome::Rejected { reason } => {
                Self::ContentNoticeRejected(ContentNoticeRejectionEmail {
                    decision: email,
                    rejection_reason: reason.clone(),
                })
            }
        })
    }
}

/// The template kind of an external email, one per [`ExternalEmailContent`] variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum_macros::EnumIter)]
pub enum ExternalEmailTemplate {
    ContentNoticeReceipt,
    NewsletterConfirmation,
    ContentNoticeApproved,
    ContentNoticeRejected,
}

impl ExternalEmailTemplate {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContentNoticeReceipt => "CONTENT_NOTICE_RECEIPT",
            Self::NewsletterConfirmation => "NEWSLETTER_CONFIRMATION",
            Self::ContentNoticeApproved => "CONTENT_NOTICE_APPROVED",
            Self::ContentNoticeRejected => "CONTENT_NOTICE_REJECTED",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::iter().find(|template| template.as_str() == code)
    }
}

/// The business record that caused an external email. One origin enqueues each template
/// kind at most once, and erasing an origin erases its messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExternalEmailOrigin {
    ContentNotice(ContentNoticeId),
    NewsletterConfirmation(NewsletterConfirmationId),
}

impl ExternalEmailOrigin {
    pub const fn origin_type(self) -> &'static str {
        match self {
            Self::ContentNotice(_) => "CONTENT_NOTICE",
            Self::NewsletterConfirmation(_) => "NEWSLETTER_CONFIRMATION",
        }
    }

    pub const fn origin_id(self) -> Uuid {
        match self {
            Self::ContentNotice(id) => id.into_uuid(),
            Self::NewsletterConfirmation(id) => id.into_uuid(),
        }
    }
}

/// Variables of a newsletter confirmation: only the confirmation's ID. The sender derives the
/// confirmation link's token from it with the key it holds, so the message stores no token,
/// and the requester's name is never echoed to an address they need not own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewsletterConfirmation {
    pub confirmation_id: NewsletterConfirmationId,
}

/// Variables of a content notice receipt. They are data from Aura Historia's side only:
/// nothing the notifier typed is echoed back, so the submission endpoint cannot send
/// arbitrary content to the address it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentNoticeReceipt {
    pub content_notice_id: ContentNoticeId,
    /// When the notice was stored.
    pub received_at: OffsetDateTime,
    /// The listing source's name from the notice's target snapshot.
    pub provider_name: ListingSourceName,
    pub target: ContentNoticeEmailTarget,
    pub reason_category: ReasonCategory,
}

/// Variables of a decision email. Like the receipt they are data from Aura Historia's side only:
/// nothing the notifier typed is echoed back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentNoticeDecisionEmail {
    pub content_notice_id: ContentNoticeId,
    pub decided_at: OffsetDateTime,
    /// The listing source's name from the notice's target snapshot.
    pub provider_name: ListingSourceName,
    pub target: ContentNoticeEmailTarget,
}

/// Variables of a rejection email: the decision and the deciding administrator's reason, the
/// only text in it that a person typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentNoticeRejectionEmail {
    pub decision: ContentNoticeDecisionEmail,
    pub rejection_reason: RejectionReason,
}

/// What a notice is about, as the emails to its notifier name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentNoticeEmailTarget {
    /// The whole provider, with all of its listings.
    ListingSource,
    /// One listing, with its title from the snapshot when it had one.
    ProductListing {
        title: Option<ProductListingTitleSnapshot>,
    },
}

impl ContentNoticeEmailTarget {
    /// The notice's target kind, with the listing title from its target snapshot.
    pub fn for_notice(notice: &ContentNotice) -> Self {
        match notice.target() {
            ContentNoticeTarget::ListingSource { .. } => Self::ListingSource,
            ContentNoticeTarget::ProductListing { .. } => Self::ProductListing {
                title: notice
                    .target_snapshot()
                    .product_listing
                    .as_ref()
                    .and_then(|listing| listing.title.clone()),
            },
        }
    }
}

impl ContentNoticeReceipt {
    /// The receipt of a stored notice: its ID, the target snapshot's names and the category.
    /// The submitter's name, email, explanation and URLs are never taken.
    pub fn for_notice(notice: &ContentNotice, received_at: OffsetDateTime) -> Self {
        Self {
            content_notice_id: notice.id(),
            received_at,
            provider_name: notice.target_snapshot().listing_source.name.clone(),
            target: ContentNoticeEmailTarget::for_notice(notice),
            reason_category: notice.reason_category(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn should_accept_a_trimmed_bare_recipient_address() -> Result<(), InvalidExternalEmailRecipient>
    {
        let recipient = ExternalEmailRecipient::try_from(" notifier@example.test ")?;

        assert_eq!("notifier@example.test", recipient.as_str());
        assert_eq!(
            "ExternalEmailRecipient(\"<redacted>\")",
            format!("{recipient:?}")
        );
        Ok(())
    }

    #[test]
    fn should_convert_an_international_domain_to_punycode()
    -> Result<(), InvalidExternalEmailRecipient> {
        for (value, expected) in [
            (
                " Jane@Müller-Antik.example ",
                "Jane@xn--mller-antik-thb.example",
            ),
            ("jane@ｅｘａｍｐｌｅ.test", "jane@example.test"),
            ("jane@example.test", "jane@example.test"),
        ] {
            assert_eq!(
                expected,
                ExternalEmailRecipient::from_international_address(value)?.as_str()
            );
        }
        Ok(())
    }

    #[test]
    fn should_reject_an_international_address_the_provider_cannot_address() {
        for (value, expected) in [
            (
                "dörte@example.test",
                InvalidExternalEmailRecipient::NotAscii,
            ),
            (
                "Jane <jane@müller.example.test>",
                InvalidExternalEmailRecipient::NotBareAddress,
            ),
            (
                "jane@mü ller.example.test",
                InvalidExternalEmailRecipient::NotBareAddress,
            ),
            (
                "jane@müller%2Eexample.test",
                InvalidExternalEmailRecipient::Invalid,
            ),
            (
                "jane@müller..example",
                InvalidExternalEmailRecipient::Invalid,
            ),
        ] {
            let error = ExternalEmailRecipient::from_international_address(value)
                .map(|recipient| recipient.as_str().to_owned())
                .expect_err("recipient should be rejected");
            assert!(!error.to_string().contains("example"));
            assert_eq!(expected, error, "{value}");
        }
    }

    #[test]
    fn should_reject_recipients_that_are_not_bare_addresses_without_repeating_them() {
        let too_long = format!("{}@example.test", "a".repeat(320));
        for (value, expected) in [
            (
                "Jane <jane@example.test>",
                InvalidExternalEmailRecipient::NotBareAddress,
            ),
            (
                "\"jane doe\"@example.test",
                InvalidExternalEmailRecipient::NotBareAddress,
            ),
            ("not-an-address", InvalidExternalEmailRecipient::Invalid),
            (
                "jane@müller.example.test",
                InvalidExternalEmailRecipient::NotAscii,
            ),
            (
                "dörte@example.test",
                InvalidExternalEmailRecipient::NotAscii,
            ),
            (
                too_long.as_str(),
                InvalidExternalEmailRecipient::TooLong { max_bytes: 320 },
            ),
        ] {
            let error =
                ExternalEmailRecipient::try_from(value).expect_err("recipient should be rejected");
            assert_eq!(expected, error);
            assert!(!error.to_string().contains("example.test"));
        }
    }

    #[test]
    fn should_round_trip_every_template_code() {
        let templates = ExternalEmailTemplate::iter().collect::<Vec<_>>();
        let codes = templates
            .iter()
            .map(|template| template.as_str())
            .collect::<HashSet<_>>();

        assert_eq!(templates.len(), codes.len());
        for template in templates {
            assert_eq!(
                Some(template),
                ExternalEmailTemplate::from_code(template.as_str())
            );
        }
        assert_eq!(
            None,
            ExternalEmailTemplate::from_code("content_notice_receipt")
        );
    }

    #[test]
    fn should_identify_a_content_notice_origin_by_the_notice_id() {
        let id = ContentNoticeId::new();
        let origin = ExternalEmailOrigin::ContentNotice(id);

        assert_eq!("CONTENT_NOTICE", origin.origin_type());
        assert_eq!(id.into_uuid(), origin.origin_id());
    }

    #[test]
    fn should_identify_a_newsletter_confirmation_origin_by_the_confirmation_id() {
        let id = NewsletterConfirmationId::new();
        let origin = ExternalEmailOrigin::NewsletterConfirmation(id);

        assert_eq!("NEWSLETTER_CONFIRMATION", origin.origin_type());
        assert_eq!(id.into_uuid(), origin.origin_id());
        assert_eq!(
            ExternalEmailTemplate::NewsletterConfirmation,
            ExternalEmailContent::NewsletterConfirmation(NewsletterConfirmation {
                confirmation_id: id
            })
            .template()
        );
    }

    #[test]
    fn should_have_no_decision_email_for_an_undecided_notice()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            None,
            ExternalEmailContent::content_notice_decision(&notice(None)?)
        );
        Ok(())
    }

    #[test]
    fn should_take_only_our_own_data_into_the_approval_email_of_a_listing_notice()
    -> Result<(), Box<dyn std::error::Error>> {
        use content_notice_core::content_notice_decision::{
            ContentNoticeDecision, ContentNoticeRemovalEffect,
        };

        let mut notice = notice(Some(Some("Jugendstil-Vase")))?;
        let decided_at = OffsetDateTime::UNIX_EPOCH;
        notice.decide(ContentNoticeDecision {
            outcome: ContentNoticeDecisionOutcome::Approved {
                effect: ContentNoticeRemovalEffect::Removed,
            },
            decided_at,
            decided_by: user_core::user_id::UserId::new(),
        })?;

        let content = ExternalEmailContent::content_notice_decision(&notice);

        assert_eq!(
            Some(ExternalEmailContent::ContentNoticeApproved(
                ContentNoticeDecisionEmail {
                    content_notice_id: notice.id(),
                    decided_at,
                    provider_name: ListingSourceName::try_from("Antik Shop")?,
                    target: ContentNoticeEmailTarget::ProductListing {
                        title: Some(ProductListingTitleSnapshot::try_from("Jugendstil-Vase")?),
                    },
                }
            )),
            content
        );
        assert_eq!(
            Some("CONTENT_NOTICE_APPROVED"),
            content.map(|content| content.template().as_str())
        );
        Ok(())
    }

    #[test]
    fn should_add_the_admin_reason_to_the_rejection_email_of_a_provider_notice()
    -> Result<(), Box<dyn std::error::Error>> {
        use content_notice_core::content_notice_decision::ContentNoticeDecision;

        let mut notice = notice(None)?;
        let decided_at = OffsetDateTime::UNIX_EPOCH;
        let reason = RejectionReason::try_from("The listing is lawful.\nIt stays.")?;
        notice.decide(ContentNoticeDecision {
            outcome: ContentNoticeDecisionOutcome::Rejected {
                reason: reason.clone(),
            },
            decided_at,
            decided_by: user_core::user_id::UserId::new(),
        })?;

        let content = ExternalEmailContent::content_notice_decision(&notice);

        assert_eq!(
            Some(ExternalEmailContent::ContentNoticeRejected(
                ContentNoticeRejectionEmail {
                    decision: ContentNoticeDecisionEmail {
                        content_notice_id: notice.id(),
                        decided_at,
                        provider_name: ListingSourceName::try_from("Antik Shop")?,
                        target: ContentNoticeEmailTarget::ListingSource,
                    },
                    rejection_reason: reason,
                }
            )),
            content
        );
        assert_eq!(
            Some("CONTENT_NOTICE_REJECTED"),
            content.map(|content| content.template().as_str())
        );
        Ok(())
    }

    /// A notice about a listing with `listing`'s title, or about the whole provider when
    /// `listing` is `None`.
    fn notice(listing: Option<Option<&str>>) -> Result<ContentNotice, Box<dyn std::error::Error>> {
        use content_notice_core::{
            additional_url::{AdditionalUrl, AdditionalUrls},
            content_notice::NewContentNotice,
            content_notice_target::{
                ContentNoticeTarget, ListingSourceSnapshot, ProductListingSnapshot, TargetSnapshot,
            },
            good_faith_statement_version::GoodFaithStatementVersion,
            notice_explanation::NoticeExplanation,
            submitter::{Submitter, SubmitterEmail, SubmitterName},
            submitter_role::SubmitterRole,
        };
        use listing_source_core::ListingSourceId;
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
                    url: url::Url::parse("https://shop.example/vase")?,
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
                    name: ListingSourceName::try_from("Antik Shop")?,
                    url: None,
                    partner: false,
                },
                product_listing,
            },
            submitter_role: SubmitterRole::RightsHolder,
            reason_category: ReasonCategory::RightsInfringement,
            explanation: Some(NoticeExplanation::try_from("submitter explanation")?),
            additional_urls: AdditionalUrls::try_from(vec![AdditionalUrl::try_from(
                "https://submitter.example/",
            )?])?,
            submitter: Submitter {
                name: Some(SubmitterName::try_from("Submitter Name")?),
                email: Some(SubmitterEmail::try_from("submitter@example.test")?),
                language: localization::Language::De,
            },
            good_faith_statement_version: GoodFaithStatementVersion::GoodFaithV1,
        })?)
    }

    #[test]
    fn should_take_only_our_own_data_from_a_listing_notice_into_its_receipt()
    -> Result<(), Box<dyn std::error::Error>> {
        let notice = notice(Some(Some("Jugendstil-Vase")))?;
        let received_at = OffsetDateTime::UNIX_EPOCH;

        let receipt = ContentNoticeReceipt::for_notice(&notice, received_at);

        assert_eq!(
            ContentNoticeReceipt {
                content_notice_id: notice.id(),
                received_at,
                provider_name: ListingSourceName::try_from("Antik Shop")?,
                target: ContentNoticeEmailTarget::ProductListing {
                    title: Some(ProductListingTitleSnapshot::try_from("Jugendstil-Vase")?),
                },
                reason_category: ReasonCategory::RightsInfringement,
            },
            receipt
        );
        let content = ExternalEmailContent::ContentNoticeReceipt(receipt);
        assert_eq!(
            ExternalEmailTemplate::ContentNoticeReceipt,
            content.template()
        );
        assert_eq!("CONTENT_NOTICE_RECEIPT", content.template().as_str());
        Ok(())
    }

    #[test]
    fn should_name_the_whole_provider_in_the_receipt_of_a_listing_source_notice()
    -> Result<(), Box<dyn std::error::Error>> {
        let receipt = ContentNoticeReceipt::for_notice(&notice(None)?, OffsetDateTime::UNIX_EPOCH);

        assert_eq!(ContentNoticeEmailTarget::ListingSource, receipt.target);
        Ok(())
    }

    #[test]
    fn should_keep_a_listing_without_a_title_a_listing_in_its_receipt()
    -> Result<(), Box<dyn std::error::Error>> {
        let receipt =
            ContentNoticeReceipt::for_notice(&notice(Some(None))?, OffsetDateTime::UNIX_EPOCH);

        assert_eq!(
            ContentNoticeEmailTarget::ProductListing { title: None },
            receipt.target
        );
        Ok(())
    }
}
