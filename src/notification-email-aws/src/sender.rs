use crate::{
    external_template::{external_template_data, external_template_type},
    provider_failure::SesSendFailed,
    template_mapping::{
        EmailLanguage, EmailTemplateType, sender_name, ses_template_tag_value, subject,
        template_data, user_template_type,
    },
    template_reader::{EmailTemplateLoadError, TemplateReader},
};
use application::error::box_error;
use aws_sdk_sesv2::{
    Client as SesClient,
    config::retry::RetryConfig,
    operation::send_email::{SendEmailOutput, builders::SendEmailFluentBuilder},
    types::{Body, Content, Destination, EmailContent, Message, MessageTag},
};
use notification_core::notification_delivery::NotificationDeliveryChannel;
use notification_email::{EmailDeliveryTargetReadError, EmailDeliveryTargetReader};
use notification_service::ports::{
    notification_channel_sender::{
        NotificationChannelSendError, NotificationChannelSender, SentNotificationDelivery,
    },
    notification_delivery_repository::{
        ExternalEmailDeliverySource, NotificationDeliverySource, UserNotificationDeliverySource,
    },
};
use serde_email::Email;
use std::{path::PathBuf, sync::Arc};
use url::{Host, Url};
use user_core::newsletter_confirmation::NewsletterConfirmationTokenKey;

/// Safe to display: invalid configuration values are not retained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailDeliveryConfigError {
    InvalidConfigurationSetName,
    InvalidContentNoticeDecisionBcc,
    InvalidFrontendOrigin,
    InvalidSenderAddress,
    InvalidTemplateDirectory,
}

impl std::fmt::Display for EmailDeliveryConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidConfigurationSetName => {
                "invalid notification email SES configuration set name"
            }
            Self::InvalidContentNoticeDecisionBcc => {
                "invalid content notice decision email BCC address"
            }
            Self::InvalidFrontendOrigin => "invalid notification email frontend origin",
            Self::InvalidSenderAddress => "invalid notification email sender address",
            Self::InvalidTemplateDirectory => {
                "notification email template directory must be an absolute path"
            }
        })
    }
}

impl std::error::Error for EmailDeliveryConfigError {}

#[derive(Clone)]
pub struct EmailDeliveryConfig {
    template_directory: PathBuf,
    from_email_address: Email,
    reply_to_email_address: String,
    configuration_set_name: String,
    frontend_origin: String,
    newsletter_confirmation_token_key: NewsletterConfirmationTokenKey,
    content_notice_decision_bcc: Email,
}

impl EmailDeliveryConfig {
    /// `template_directory` is the absolute root of the compiled templates baked into the
    /// image, laid out like `mjml/` (`<area>/<kind>/<language>.html`).
    ///
    /// `from_email_address` is the verified sender address. The display name of
    /// each email is chosen per template, so a name in the setting is ignored.
    ///
    /// `frontend_origin` is a trusted deployment setting (the web app origin
    /// email links point to): HTTPS, or HTTP on a loopback host for local runs.
    ///
    /// `newsletter_confirmation_token_key` derives the token of each newsletter confirmation
    /// link; it must be the key the API derived the stored digest with.
    ///
    /// `content_notice_decision_bcc` gets a hidden copy of every content-notice decision email
    /// (`docs/content-notices.md`, Decision email); a display name in the setting is ignored.
    pub fn new(
        template_directory: impl Into<PathBuf>,
        from_email_address: impl Into<String>,
        reply_to_email_address: impl Into<String>,
        configuration_set_name: impl Into<String>,
        frontend_origin: &str,
        newsletter_confirmation_token_key: NewsletterConfirmationTokenKey,
        content_notice_decision_bcc: &str,
    ) -> Result<Self, EmailDeliveryConfigError> {
        let template_directory = template_directory.into();
        if !template_directory.is_absolute() {
            return Err(EmailDeliveryConfigError::InvalidTemplateDirectory);
        }
        let configuration_set_name = configuration_set_name.into();
        if configuration_set_name.is_empty()
            || configuration_set_name.len() > 64
            || !configuration_set_name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(EmailDeliveryConfigError::InvalidConfigurationSetName);
        }
        let frontend_origin = validated_frontend_origin(frontend_origin)
            .ok_or(EmailDeliveryConfigError::InvalidFrontendOrigin)?;
        let from_email_address = validated_mailbox_address(&from_email_address.into())
            .ok_or(EmailDeliveryConfigError::InvalidSenderAddress)?;
        let content_notice_decision_bcc = validated_mailbox_address(content_notice_decision_bcc)
            .ok_or(EmailDeliveryConfigError::InvalidContentNoticeDecisionBcc)?;
        Ok(Self {
            template_directory,
            from_email_address,
            reply_to_email_address: reply_to_email_address.into(),
            configuration_set_name,
            frontend_origin,
            newsletter_confirmation_token_key,
            content_notice_decision_bcc,
        })
    }
}

/// Returns the origin without a trailing slash, or `None` when it is not a bare trusted origin.
fn validated_frontend_origin(value: &str) -> Option<String> {
    let origin = Url::parse(value).ok()?;
    let loopback = match origin.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    let trusted_scheme = origin.scheme() == "https" || (origin.scheme() == "http" && loopback);
    let bare = origin.host().is_some()
        && origin.username().is_empty()
        && origin.password().is_none()
        && origin.path() == "/"
        && origin.query().is_none()
        && origin.fragment().is_none();
    (trusted_scheme && bare).then(|| origin.as_str().trim_end_matches('/').to_owned())
}

/// Keeps only the address of an address setting that is either `address` or a single
/// `Name <address>`. SES accepts only 7-bit ASCII addresses.
fn validated_mailbox_address(configured: &str) -> Option<Email> {
    let configured = configured.trim();
    let address = match configured.strip_suffix('>') {
        Some(mailbox) => {
            let (name, address) = mailbox.rsplit_once('<')?;
            if name.contains(['<', '>']) {
                return None;
            }
            address
        }
        None => configured,
    };
    let address = address.trim();
    if !address.is_ascii() {
        return None;
    }
    Email::new(address).ok()
}

/// A quoted display name stays valid whatever punctuation it carries, such as `|`.
fn from_header(display_name: &str, address: &Email) -> String {
    format!("\"{display_name}\" <{address}>")
}

pub struct SesNotificationChannelSender {
    ses: SesClient,
    from_email_address: Email,
    reply_to_email_address: String,
    configuration_set_name: String,
    templates: TemplateReader,
    targets: Arc<dyn EmailDeliveryTargetReader>,
    frontend_origin: String,
    newsletter_confirmation_token_key: NewsletterConfirmationTokenKey,
    content_notice_decision_bcc: Email,
}

impl SesNotificationChannelSender {
    /// Loads and compiles every template, so a missing or invalid one fails here.
    pub fn new(
        ses: SesClient,
        config: EmailDeliveryConfig,
        targets: Arc<dyn EmailDeliveryTargetReader>,
    ) -> Result<Self, EmailTemplateLoadError> {
        // SendEmail has no idempotency token. SDK retries can send again after an
        // accepted request loses its response, before service sees the ambiguity.
        let ses = SesClient::from_conf(
            ses.config()
                .to_builder()
                .retry_config(RetryConfig::disabled())
                .build(),
        );
        Ok(Self {
            ses,
            from_email_address: config.from_email_address,
            reply_to_email_address: config.reply_to_email_address,
            configuration_set_name: config.configuration_set_name,
            templates: TemplateReader::load(&config.template_directory)?,
            targets,
            frontend_origin: config.frontend_origin,
            newsletter_confirmation_token_key: config.newsletter_confirmation_token_key,
            content_notice_decision_bcc: config.content_notice_decision_bcc,
        })
    }

    /// The hidden copy a template's emails get: only content-notice decisions have one.
    fn bcc_address(&self, template_type: EmailTemplateType) -> Option<&Email> {
        matches!(
            template_type,
            EmailTemplateType::ContentNoticeApproved | EmailTemplateType::ContentNoticeRejected
        )
        .then_some(&self.content_notice_decision_bcc)
    }

    fn send_email_request(
        &self,
        template_type: EmailTemplateType,
        destination: String,
        message: Message,
        email_tag: MessageTag,
    ) -> SendEmailFluentBuilder {
        self.ses
            .send_email()
            .from_email_address(from_header(
                sender_name(template_type),
                &self.from_email_address,
            ))
            .reply_to_addresses(&self.reply_to_email_address)
            .configuration_set_name(&self.configuration_set_name)
            .destination(
                Destination::builder()
                    .to_addresses(destination)
                    .set_bcc_addresses(
                        self.bcc_address(template_type)
                            .map(|address| vec![address.to_string()]),
                    )
                    .build(),
            )
            .content(EmailContent::builder().simple(message).build())
            .email_tags(email_tag)
    }

    fn render(
        &self,
        template_type: EmailTemplateType,
        email_language: EmailLanguage,
        data: &serde_json::Value,
    ) -> Result<RenderedEmail, NotificationChannelSendError> {
        let html_body = self.templates.render(template_type, email_language, data)?;
        Ok(RenderedEmail {
            template_type,
            subject: subject(template_type, email_language).to_owned(),
            html_body,
        })
    }

    async fn render_for_user(
        &self,
        source: &UserNotificationDeliverySource,
        first_name: Option<&str>,
    ) -> Result<RenderedEmail, NotificationChannelSendError> {
        let email_language = EmailLanguage::resolve(source.presentation_preferences.language);
        let (Some(template_type), Some(data)) = (
            user_template_type(source),
            template_data(source, email_language, first_name, &self.frontend_origin),
        ) else {
            return Err(NotificationChannelSendError::Permanent {
                code: "EMAIL_CONTENT_UNSUPPORTED",
                source: box_error(std::io::Error::other(
                    "no email template renders this notification",
                )),
            });
        };
        self.render(template_type, email_language, &data)
    }

    /// The recipient and language come from the message; no user account is read.
    async fn send_external(
        &self,
        source: &ExternalEmailDeliverySource,
    ) -> Result<SentNotificationDelivery, NotificationChannelSendError> {
        let email_language = EmailLanguage::resolve(source.language);
        let data = external_template_data(
            source,
            &self.frontend_origin,
            &self.newsletter_confirmation_token_key,
        );
        let rendered = self.render(
            external_template_type(&source.content),
            email_language,
            &data,
        )?;
        self.send_rendered(rendered, source.recipient.as_email())
            .await
    }

    async fn send_to_user(
        &self,
        source: &UserNotificationDeliverySource,
    ) -> Result<SentNotificationDelivery, NotificationChannelSendError> {
        let target = self
            .targets
            .find_email_target(source.user_id, &source.target_key)
            .await
            .map_err(target_error)?
            .ok_or_else(|| NotificationChannelSendError::Permanent {
                code: "EMAIL_TARGET_MISSING",
                source: box_error(std::io::Error::other("email delivery target is missing")),
            })?;
        let rendered = self
            .render_for_user(source, target.first_name.as_deref())
            .await?;
        self.send_rendered(rendered, &target.address).await
    }

    async fn send_rendered(
        &self,
        rendered: RenderedEmail,
        destination: &Email,
    ) -> Result<SentNotificationDelivery, NotificationChannelSendError> {
        let message = Message::builder()
            .subject(
                Content::builder()
                    .data(rendered.subject)
                    .build()
                    .map_err(|source| NotificationChannelSendError::Permanent {
                        code: "EMAIL_CONTENT_INVALID",
                        source: box_error(source),
                    })?,
            )
            .body(
                Body::builder()
                    .html(
                        Content::builder()
                            .data(rendered.html_body)
                            .build()
                            .map_err(|source| NotificationChannelSendError::Permanent {
                                code: "EMAIL_CONTENT_INVALID",
                                source: box_error(source),
                            })?,
                    )
                    .build(),
            )
            .build();
        let email_tag = MessageTag::builder()
            .name("template_type")
            .value(ses_template_tag_value(rendered.template_type))
            .build()
            .map_err(|source| NotificationChannelSendError::Permanent {
                code: "EMAIL_TAG_INVALID",
                source: box_error(source),
            })?;
        let response = self
            .send_email_request(
                rendered.template_type,
                destination.to_string(),
                message,
                email_tag,
            )
            .send()
            .await
            .map_err(SesSendFailed)?;
        sent_delivery(response)
    }
}

struct RenderedEmail {
    template_type: EmailTemplateType,
    subject: String,
    html_body: String,
}

#[async_trait::async_trait]
impl NotificationChannelSender for SesNotificationChannelSender {
    fn channel(&self) -> NotificationDeliveryChannel {
        NotificationDeliveryChannel::Email
    }

    async fn send(
        &self,
        source: &NotificationDeliverySource,
    ) -> Result<SentNotificationDelivery, NotificationChannelSendError> {
        match source {
            NotificationDeliverySource::User(source) => self.send_to_user(source).await,
            NotificationDeliverySource::ExternalEmail(source) => self.send_external(source).await,
        }
    }
}

fn sent_delivery(
    response: SendEmailOutput,
) -> Result<SentNotificationDelivery, NotificationChannelSendError> {
    let provider_message_id = response
        .message_id()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| NotificationChannelSendError::Ambiguous {
            code: "SES_MESSAGE_ID_MISSING",
            source: box_error(std::io::Error::other(
                "SES response did not include a nonempty message ID",
            )),
        })?;
    Ok(SentNotificationDelivery {
        provider_message_id: provider_message_id.to_owned(),
    })
}

fn target_error(error: EmailDeliveryTargetReadError) -> NotificationChannelSendError {
    match error {
        EmailDeliveryTargetReadError::ReadFailed { source } => {
            NotificationChannelSendError::Retryable {
                code: "EMAIL_TARGET_READ_FAILED",
                source,
            }
        }
        EmailDeliveryTargetReadError::InvalidPersistedState { source } => {
            NotificationChannelSendError::Permanent {
                code: "EMAIL_TARGET_INVALID",
                source,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notification_core::notification_delivery::NotificationDeliveryTargetKey;
    use notification_email::EmailDeliveryTarget;
    use rstest::rstest;
    use user_core::user_id::UserId;

    const CONTENT_NOTICE_DECISION_BCC: &str = "notices@example.test";

    fn email_config(
        configuration_set_name: &str,
    ) -> Result<EmailDeliveryConfig, EmailDeliveryConfigError> {
        EmailDeliveryConfig::new(
            crate::test_support::template_root("<p>{{title}}</p>", &[]).expect("template root"),
            // A configured display name must never reach the `From` header.
            "Configured Name <from@example.test>",
            "reply@example.test",
            configuration_set_name,
            "https://stage.aura-historia.com",
            crate::test_support::token_key(),
            CONTENT_NOTICE_DECISION_BCC,
        )
    }

    #[test]
    fn should_require_an_absolute_template_directory() {
        assert_eq!(
            Some(EmailDeliveryConfigError::InvalidTemplateDirectory),
            EmailDeliveryConfig::new(
                "templates",
                "from@example.test",
                "reply@example.test",
                "aura-historia-test-email",
                "https://stage.aura-historia.com",
                crate::test_support::token_key(),
                CONTENT_NOTICE_DECISION_BCC,
            )
            .err()
        );
    }

    #[rstest]
    #[case("https://aura-historia.com", "https://aura-historia.com")]
    #[case("https://stage.aura-historia.com/", "https://stage.aura-historia.com")]
    #[case("http://localhost:3000", "http://localhost:3000")]
    #[case("http://127.0.0.1:3000/", "http://127.0.0.1:3000")]
    fn should_accept_bare_trusted_frontend_origins(#[case] value: &str, #[case] expected: &str) {
        assert_eq!(Some(expected.to_owned()), validated_frontend_origin(value));
    }

    #[rstest]
    #[case(
        "no-reply@notify.aura-historia.com",
        "no-reply@notify.aura-historia.com"
    )]
    #[case(
        "  no-reply@notify.aura-historia.com\n",
        "no-reply@notify.aura-historia.com"
    )]
    #[case(
        "Aura Historia <no-reply@notify.aura-historia.com>",
        "no-reply@notify.aura-historia.com"
    )]
    #[case(
        "\"Aura | Historia\" <no-reply@notify.aura-historia.com> ",
        "no-reply@notify.aura-historia.com"
    )]
    #[case(
        "<no-reply@notify.aura-historia.com>",
        "no-reply@notify.aura-historia.com"
    )]
    fn should_keep_only_the_address_of_the_sender_setting(
        #[case] configured: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(
            Some(expected),
            validated_mailbox_address(configured)
                .as_ref()
                .map(Email::as_str)
        );
    }

    #[rstest]
    #[case("")]
    #[case("   ")]
    #[case("not-an-address")]
    #[case("Aura Historia <>")]
    #[case("Aura Historia <not-an-address>")]
    #[case("Aura Historia no-reply@notify.aura-historia.com>")]
    #[case("Aura Historia <no-reply@notify.aura-historia.com")]
    #[case("jörg@notify.aura-historia.com")]
    #[case("no-reply@münchen.example")]
    #[case("Aura Historia <a@notify.aura-historia.com> <b@notify.aura-historia.com>")]
    #[case("Aura Historia <a@notify.aura-historia.com>, Other <b@notify.aura-historia.com>")]
    fn should_reject_sender_settings_without_a_valid_address(#[case] configured: &str) {
        assert_eq!(None, validated_mailbox_address(configured));
        let error = EmailDeliveryConfig::new(
            "/templates",
            configured,
            "reply@example.test",
            "aura-historia-test-email",
            "https://stage.aura-historia.com",
            crate::test_support::token_key(),
            CONTENT_NOTICE_DECISION_BCC,
        )
        .err()
        .expect("invalid sender address");
        assert_eq!(EmailDeliveryConfigError::InvalidSenderAddress, error);
        assert_eq!(
            "invalid notification email sender address",
            error.to_string()
        );
    }

    #[test]
    fn should_quote_the_display_name_in_the_from_header() {
        assert_eq!(
            "\"Watchlist Notification | Aura Historia\" <from@example.test>",
            from_header(
                "Watchlist Notification | Aura Historia",
                &Email::new("from@example.test").unwrap()
            )
        );
    }

    #[rstest]
    #[case("")]
    #[case("aura-historia.com")]
    #[case("http://aura-historia.com")]
    #[case("https://aura-historia.com/en")]
    #[case("https://aura-historia.com/?next=x")]
    #[case("https://aura-historia.com/#x")]
    #[case("https://user:secret@aura-historia.com")]
    #[case("mailto:contact@aura-historia.com")]
    fn should_reject_frontend_origins_that_are_not_bare_trusted_origins(#[case] value: &str) {
        assert!(matches!(
            EmailDeliveryConfig::new(
                "/templates",
                "from@example.test",
                "reply@example.test",
                "aura-historia-test-email",
                value,
                crate::test_support::token_key(),
                CONTENT_NOTICE_DECISION_BCC,
            ),
            Err(EmailDeliveryConfigError::InvalidFrontendOrigin)
        ));
    }

    #[rstest]
    #[case("")]
    #[case(" ")]
    #[case(" aura-historia-test-email")]
    #[case("aura-historia-test-email ")]
    #[case("email.name")]
    #[case("email/name")]
    #[case("email:name")]
    #[case("email\nname")]
    #[case("email\0name")]
    #[case("émail")]
    #[case("メール")]
    #[case(&"a".repeat(65))]
    fn should_reject_invalid_configuration_set_names_without_exposing_values(#[case] name: &str) {
        let error = email_config(name).err().expect("invalid configuration set");
        assert_eq!(EmailDeliveryConfigError::InvalidConfigurationSetName, error);
        assert_eq!(
            "invalid notification email SES configuration set name",
            error.to_string()
        );
        assert_eq!("InvalidConfigurationSetName", format!("{error:?}"));
    }

    #[rstest]
    #[case("a")]
    #[case("A0-_")]
    #[case("aura-historia-dev-email")]
    #[case("aura-historia-prod-email")]
    #[case(&"a".repeat(64))]
    fn should_preserve_valid_configuration_set_names(
        #[case] name: &str,
    ) -> Result<(), EmailDeliveryConfigError> {
        assert_eq!(name, email_config(name)?.configuration_set_name);
        Ok(())
    }

    #[derive(Debug)]
    struct CaptureSerializedRequest(Arc<std::sync::Mutex<Vec<serde_json::Value>>>);

    impl aws_sdk_sesv2::config::Intercept for CaptureSerializedRequest {
        fn name(&self) -> &'static str {
            "CaptureSerializedRequest"
        }

        fn read_after_serialization(
            &self,
            context: &aws_sdk_sesv2::config::interceptors::BeforeTransmitInterceptorContextRef<'_>,
            _: &aws_sdk_sesv2::config::RuntimeComponents,
            _: &mut aws_sdk_sesv2::config::ConfigBag,
        ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
            let request = serde_json::from_slice(
                context
                    .request()
                    .body()
                    .bytes()
                    .expect("serialized SES JSON"),
            )?;
            self.0.lock().unwrap().push(request);
            // Stop before any HTTP I/O: only SDK serialization is under test.
            Err(std::io::Error::other("synthetic serialization capture").into())
        }
    }

    /// A sender whose SES requests are captured once serialized and never sent.
    fn capturing_sender(
        configuration_set_name: &str,
    ) -> (
        SesNotificationChannelSender,
        Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    ) {
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ses = SesClient::from_conf(
            aws_sdk_sesv2::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_sesv2::config::Region::new("eu-west-1"))
                .credentials_provider(aws_sdk_sesv2::config::Credentials::new(
                    "test",
                    "test",
                    None,
                    None,
                    "synthetic-test",
                ))
                .identity_cache(aws_sdk_sesv2::config::IdentityCache::no_cache())
                .timeout_config(aws_sdk_sesv2::config::timeout::TimeoutConfig::disabled())
                .retry_config(RetryConfig::standard().with_max_attempts(3))
                .interceptor(CaptureSerializedRequest(Arc::clone(&requests)))
                .build(),
        );
        let sender = SesNotificationChannelSender::new(
            ses,
            email_config(configuration_set_name).expect("valid configuration"),
            Arc::new(NoEmailTarget),
        )
        .expect("templates load");
        (sender, requests)
    }

    /// Serializes one send of `template_type` to `recipient@example.test`.
    fn serialize_send(sender: &SesNotificationChannelSender, template_type: EmailTemplateType) {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };

        let message = Message::builder()
            .subject(
                Content::builder()
                    .data("Synthetic subject")
                    .build()
                    .unwrap(),
            )
            .body(
                Body::builder()
                    .html(Content::builder().data("Synthetic body").build().unwrap())
                    .build(),
            )
            .build();
        let tag = MessageTag::builder()
            .name("template_type")
            .value(ses_template_tag_value(template_type))
            .build()
            .unwrap();
        let mut send = Box::pin(
            sender
                .send_email_request(
                    template_type,
                    "recipient@example.test".to_owned(),
                    message,
                    tag,
                )
                .send(),
        );
        // Static credentials, disabled timeouts and the capture interceptor make
        // this future complete synchronously, without an executor or provider.
        assert!(matches!(
            send.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(Err(_))
        ));
    }

    #[rstest]
    #[case("aura-historia-dev-email")]
    #[case("aura-historia-prod-email")]
    #[case("Custom_Configuration-123")]
    fn should_explicitly_serialize_configuration_set_on_every_ses_request(#[case] name: &str) {
        let (sender, requests) = capturing_sender(name);
        for _ in 0..2 {
            serialize_send(&sender, EmailTemplateType::WatchlistUpdatePrice);
        }
        let requests = requests.lock().unwrap();
        assert_eq!(2, requests.len(), "each send must serialize exactly once");
        for request in requests.iter() {
            assert_eq!(name, request["ConfigurationSetName"]);
            assert_eq!(
                "\"Watchlist Notification | Aura Historia\" <from@example.test>",
                request["FromEmailAddress"]
            );
            assert_eq!(
                serde_json::json!(["reply@example.test"]),
                request["ReplyToAddresses"]
            );
            assert_eq!(
                serde_json::json!(["recipient@example.test"]),
                request["Destination"]["ToAddresses"]
            );
            assert_eq!(
                serde_json::json!([{"Name": "template_type", "Value": "WATCHLIST_UPDATE_PRICE"}]),
                request["EmailTags"]
            );
        }
    }

    #[rstest]
    #[case(EmailTemplateType::ContentNoticeApproved, true)]
    #[case(EmailTemplateType::ContentNoticeRejected, true)]
    #[case(EmailTemplateType::ContentNoticeReceipt, false)]
    #[case(EmailTemplateType::NewsletterConfirmation, false)]
    #[case(EmailTemplateType::WatchlistUpdatePrice, false)]
    fn should_send_a_hidden_copy_of_content_notice_decisions_only(
        #[case] template_type: EmailTemplateType,
        #[case] copied: bool,
    ) {
        let (sender, requests) = capturing_sender("aura-historia-test-email");

        serialize_send(&sender, template_type);

        let requests = requests.lock().unwrap();
        let destination = &requests[0]["Destination"];
        assert_eq!(
            serde_json::json!(["recipient@example.test"]),
            destination["ToAddresses"]
        );
        assert_eq!(
            copied.then(|| serde_json::json!([CONTENT_NOTICE_DECISION_BCC])),
            destination.get("BccAddresses").cloned()
        );
        assert_eq!(None, destination.get("CcAddresses"), "never a visible copy");
    }

    #[rstest]
    #[case("")]
    #[case("not-an-address")]
    #[case("jörg@notify.aura-historia.com")]
    #[case("a@notify.aura-historia.com, b@notify.aura-historia.com")]
    fn should_reject_an_invalid_content_notice_decision_copy_address_without_exposing_it(
        #[case] configured: &str,
    ) {
        let error = EmailDeliveryConfig::new(
            "/templates",
            "from@example.test",
            "reply@example.test",
            "aura-historia-test-email",
            "https://stage.aura-historia.com",
            crate::test_support::token_key(),
            configured,
        )
        .err()
        .expect("invalid copy address");
        assert_eq!(
            EmailDeliveryConfigError::InvalidContentNoticeDecisionBcc,
            error
        );
        assert_eq!(
            "invalid content notice decision email BCC address",
            error.to_string()
        );
    }

    struct NoEmailTarget;

    #[async_trait::async_trait]
    impl EmailDeliveryTargetReader for NoEmailTarget {
        async fn find_email_target(
            &self,
            _: UserId,
            _: &NotificationDeliveryTargetKey,
        ) -> Result<Option<EmailDeliveryTarget>, EmailDeliveryTargetReadError> {
            Ok(None)
        }
    }

    #[rstest]
    #[case(3)]
    #[case(7)]
    fn should_disable_ses_sdk_resends_even_when_injected_client_retries(#[case] attempts: u32) {
        let ses = SesClient::from_conf(
            aws_sdk_sesv2::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_sesv2::config::Region::new("eu-west-1"))
                .retry_config(RetryConfig::standard().with_max_attempts(attempts))
                .build(),
        );
        let sender = SesNotificationChannelSender::new(
            ses.clone(),
            email_config("aura-historia-test-email").expect("valid email configuration"),
            Arc::new(NoEmailTarget),
        )
        .expect("templates load");
        assert_eq!(
            Some(1),
            sender
                .ses
                .config()
                .retry_config()
                .map(RetryConfig::max_attempts)
        );
        assert_eq!(
            Some(attempts),
            ses.config().retry_config().map(RetryConfig::max_attempts)
        );
        assert_eq!(ses.config().region(), sender.ses.config().region());
    }

    #[rstest]
    #[case(None)]
    #[case(Some(""))]
    #[case(Some(" \t\n"))]
    fn should_report_ambiguous_acceptance_when_success_response_has_no_usable_receipt(
        #[case] receipt: Option<&str>,
    ) {
        let result = sent_delivery(
            SendEmailOutput::builder()
                .set_message_id(receipt.map(str::to_owned))
                .build(),
        );
        assert!(
            matches!(result, Err(NotificationChannelSendError::Ambiguous { code: "SES_MESSAGE_ID_MISSING", source }) if source.downcast_ref::<std::io::Error>().is_some())
        );
    }

    #[test]
    fn should_preserve_original_provider_receipt_on_success()
    -> Result<(), NotificationChannelSendError> {
        let receipt = "provider-receipt-123";
        assert_eq!(
            SentNotificationDelivery {
                provider_message_id: receipt.to_owned()
            },
            sent_delivery(SendEmailOutput::builder().message_id(receipt).build())?
        );
        Ok(())
    }

    /// A saved-search match outside a digest has no email, so its delivery must end instead of
    /// retrying or being sent as something else.
    #[test]
    fn should_fail_permanently_when_no_template_renders_the_notification() {
        use notification_core::notification::NotificationContent;
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };

        let (sender, _) = capturing_sender("aura-historia-dev-email");
        let mut source = crate::test_support::source(false, None).expect("fixture");
        let NotificationContent::Watchlist {
            origin_event_id,
            product_listing_id,
            snapshot,
            ..
        } = source.content.clone()
        else {
            panic!("fixture is not a watchlist notification");
        };
        source.content = NotificationContent::SearchFilter {
            origin_event_id,
            product_listing_id,
            user_search_filter_id:
                search_filter_core::user_search_filter_id::UserSearchFilterId::new(),
            snapshot,
            user_search_filter_name: "Art Nouveau".into(),
        };

        let mut render = Box::pin(sender.render_for_user(&source, None));
        // Rendering never suspends, so one poll completes it.
        let Poll::Ready(Err(error)) = render
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("rendering must fail without a template");
        };

        assert_eq!(
            "notification channel send failed permanently: EMAIL_CONTENT_UNSUPPORTED",
            error.to_string()
        );
        assert!(matches!(
            error,
            NotificationChannelSendError::Permanent { source, .. } if source.downcast_ref::<std::io::Error>().is_some()
        ));
    }

    #[test]
    fn should_keep_pre_send_target_lookup_failure_retryable_with_safe_source() {
        let error = target_error(EmailDeliveryTargetReadError::ReadFailed {
            source: box_error(std::io::Error::other("private lookup payload")),
        });
        assert_eq!(
            "notification channel send failed temporarily: EMAIL_TARGET_READ_FAILED",
            error.to_string()
        );
        assert!(
            matches!(error, NotificationChannelSendError::Retryable { source, .. } if source.downcast_ref::<std::io::Error>().is_some())
        );
    }
}
