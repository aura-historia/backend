//! Writes lifecycle contact properties to existing Loops contacts
//! ([contract](../../../docs/marketing-consent.md#lifecycle-properties)).
//!
//! `PUT /contacts/update` creates a contact when none has the email, so every write first finds
//! the contact by exact email and requires the recorded contact ID or, without one, a contact
//! subscribed to the newsletter list as a grant requires. A write carries only the email it
//! found the contact by and properties: never `subscribed`, `mailingLists` or `userId`.
//! Requests are paced to stay within Loops' team-wide rate limit.

use std::{collections::HashMap, time::Duration};

use async_trait::async_trait;
use reqwest::{StatusCode, header::AUTHORIZATION};
use serde::Deserialize;
use serde_email::Email;
use serde_json::{Map, Value, json};
use tokio::{sync::Mutex, time::Instant};
use user_service::ports::{
    MarketingLifecycleContact, MarketingLifecycleContactWrite as ContactWrite,
    MarketingLifecycleProperties, MarketingLifecyclePropertyError as Error,
    MarketingLifecyclePropertyWriter, MarketingLifecyclePushTarget,
};

use crate::{
    bounded_response::{BoundedReadError, read_bounded},
    config::LoopsNewsletterConfig,
};

const AURA_USER_ID: &str = "auraUserId";
/// The ledger stores contact IDs up to this size, as the other Loops contact ID columns do.
const MAX_CONTACT_ID_BYTES: usize = 256;
/// Every property a grant or a push writes; a withdrawal clears them all. The grant's `source`
/// stays: it is Loops' record of where the contact came from, not data about the person.
const WRITTEN_PROPERTIES: [&str; 11] = [
    "firstName",
    "lastName",
    "currency",
    AURA_USER_ID,
    "language",
    "accountCreatedAt",
    "tier",
    "searchAlertCount",
    "ratedMatchCount",
    "watchlistCount",
    "engagement",
];

#[derive(Deserialize)]
struct FoundContact {
    id: String,
    email: String,
    #[serde(rename = "auraUserId", default)]
    aura_user_id: Option<String>,
    #[serde(default)]
    subscribed: bool,
    #[serde(rename = "mailingLists", default)]
    mailing_lists: HashMap<String, bool>,
    #[serde(rename = "optInStatus", default)]
    opt_in_status: Option<String>,
}

impl FoundContact {
    /// Whether the contact carries another user's `auraUserId`.
    fn owned_by_other(&self, user_id: &str) -> bool {
        self.aura_user_id
            .as_deref()
            .is_some_and(|owner| !owner.is_empty() && owner != user_id)
    }

    /// The observation a grant requires: subscribed, on the list and not awaiting the
    /// provider's own opt-in.
    fn subscribed_to(&self, list_id: &str) -> bool {
        self.subscribed
            && self
                .opt_in_status
                .as_deref()
                .is_none_or(|status| status == "accepted")
            && self.mailing_lists.get(list_id).copied().unwrap_or(false)
    }
}

#[derive(Deserialize)]
struct UpdateResponse {
    success: bool,
    id: String,
}

pub struct LoopsMarketingLifecyclePropertyWriter {
    config: LoopsNewsletterConfig,
    client: reqwest::Client,
    request_interval: Duration,
    next_request: Mutex<Instant>,
}

impl LoopsMarketingLifecyclePropertyWriter {
    /// Sends at most one request per `request_interval` from this writer. Loops allows ten
    /// requests per second for the whole team, which the API and worker share.
    pub fn new(config: LoopsNewsletterConfig, request_interval: Duration) -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Protocol { status: None })?;
        Ok(Self {
            config,
            client,
            request_interval,
            next_request: Mutex::new(Instant::now()),
        })
    }

    async fn pace(&self) {
        let mut next = self.next_request.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + self.request_interval;
    }

    /// The contact with exactly this email, if any.
    async fn find(&self, email: &Email) -> Result<Option<FoundContact>, Error> {
        let mut url = self.config.find_url.clone();
        url.query_pairs_mut().append_pair("email", email.as_ref());
        self.pace().await;
        let response = self
            .client
            .get(url)
            .header(AUTHORIZATION, self.config.authorization.clone())
            .send()
            .await
            .map_err(transport_error)?;
        let body = successful_body(response).await?;
        let contacts: Vec<FoundContact> =
            serde_json::from_slice(&body).map_err(|_| Error::Protocol { status: Some(200) })?;
        match <[FoundContact; 1]>::try_from(contacts) {
            Ok([contact])
                if contact.email == email.as_ref()
                    && !contact.id.trim().is_empty()
                    && contact.id.len() <= MAX_CONTACT_ID_BYTES =>
            {
                Ok(Some(contact))
            }
            Err(contacts) if contacts.is_empty() => Ok(None),
            _ => Err(Error::UnusableContact),
        }
    }

    /// Updates the contact found by `email`, which must still be the one with `contact_id`.
    async fn update(&self, contact_id: &str, payload: Value) -> Result<(), Error> {
        self.pace().await;
        let response = self
            .client
            .put(self.config.update_url.clone())
            .header(AUTHORIZATION, self.config.authorization.clone())
            .json(&payload)
            .send()
            .await
            .map_err(transport_error)?;
        let body = successful_body(response).await?;
        let accepted: UpdateResponse =
            serde_json::from_slice(&body).map_err(|_| Error::Protocol { status: Some(200) })?;
        // Another ID means the contact was replaced since it was found: report it rather than
        // record a push to a contact the grant never recorded.
        if !accepted.success || accepted.id != contact_id {
            return Err(Error::UnusableContact);
        }
        Ok(())
    }

    /// Finds the contact by exact email and checks it is the one with `contact_id`.
    async fn expected_contact(
        &self,
        email: &Email,
        contact_id: &str,
    ) -> Result<Result<FoundContact, ContactWrite>, Error> {
        Ok(match self.find(email).await? {
            None => Err(ContactWrite::ContactMissing),
            Some(found) if found.id != contact_id => Err(ContactWrite::ContactMismatch),
            Some(found) => Ok(found),
        })
    }

    /// Without a recorded ID, finds the contact by exact email and checks it is subscribed to
    /// the newsletter list and no other user's.
    async fn confirmed_contact(
        &self,
        target: &MarketingLifecyclePushTarget,
    ) -> Result<Result<FoundContact, ContactWrite>, Error> {
        Ok(match self.find(&target.email).await? {
            None => Err(ContactWrite::ContactMissing),
            Some(found) if found.owned_by_other(&target.user_id.to_string()) => {
                Err(ContactWrite::OtherAccount)
            }
            Some(found) if !found.subscribed_to(self.config.newsletter_list_id()) => {
                Err(ContactWrite::Unconfirmed)
            }
            Some(found) => Ok(found),
        })
    }
}

#[async_trait]
impl MarketingLifecyclePropertyWriter for LoopsMarketingLifecyclePropertyWriter {
    async fn write(
        &self,
        target: &MarketingLifecyclePushTarget,
        properties: &MarketingLifecycleProperties,
    ) -> Result<ContactWrite, Error> {
        // A recorded ID needs no `auraUserId` check: the user's own grant recorded the contact.
        let found = match &target.contact_id {
            Some(contact_id) => self.expected_contact(&target.email, contact_id).await?,
            None => self.confirmed_contact(target).await?,
        };
        let found = match found {
            Ok(found) => found,
            Err(skipped) => return Ok(skipped),
        };
        self.update(&found.id, push_payload(target, properties))
            .await?;
        Ok(ContactWrite::Written {
            contact_id: found.id,
        })
    }

    async fn clear(&self, contact: &MarketingLifecycleContact) -> Result<ContactWrite, Error> {
        let found = match self
            .expected_contact(&contact.email, &contact.contact_id)
            .await?
        {
            Ok(found) => found,
            Err(skipped) => return Ok(skipped),
        };
        if found.owned_by_other(&contact.user_id.to_string()) {
            return Ok(ContactWrite::OtherAccount);
        }
        self.update(&found.id, clear_payload(&contact.email))
            .await?;
        Ok(ContactWrite::Written {
            contact_id: found.id,
        })
    }
}

fn push_payload(
    target: &MarketingLifecyclePushTarget,
    properties: &MarketingLifecycleProperties,
) -> Value {
    // Loops reads a number as a Unix timestamp in milliseconds.
    let account_created_at =
        i64::try_from(properties.account_created_at.unix_timestamp_nanos() / 1_000_000)
            .unwrap_or(i64::MAX);
    json!({
        "email": target.email.to_string(),
        AURA_USER_ID: target.user_id.to_string(),
        "language": properties.language.as_str(),
        "accountCreatedAt": account_created_at,
        "tier": properties.tier.as_str(),
        "searchAlertCount": properties.search_alert_count,
        "ratedMatchCount": properties.rated_match_count,
        "watchlistCount": properties.watchlist_count,
        "engagement": properties.engagement.as_str(),
    })
}

/// Loops resets a property sent as `null`.
fn clear_payload(email: &Email) -> Value {
    let mut fields = Map::new();
    fields.insert("email".into(), Value::String(email.to_string()));
    for property in WRITTEN_PROPERTIES {
        fields.insert(property.into(), Value::Null);
    }
    Value::Object(fields)
}

fn transport_error(error: reqwest::Error) -> Error {
    if error.is_builder() {
        Error::Protocol { status: None }
    } else {
        Error::Unavailable
    }
}

async fn successful_body(response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let status = response.status();
    let code = Some(status.as_u16());
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(Error::Throttled { status: code });
    }
    if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
        return Err(Error::Unavailable);
    }
    if status == StatusCode::BAD_REQUEST {
        return Err(Error::Rejected { status: code });
    }
    if status != StatusCode::OK {
        return Err(Error::Protocol { status: code });
    }
    read_bounded(response).await.map_err(|error| match error {
        BoundedReadError::TooLarge => Error::Protocol { status: code },
        BoundedReadError::Interrupted => Error::Unavailable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;
    use user_core::{tier::UserTier, user_id::UserId};
    use user_service::ports::{LifecycleEngagement, LifecycleLanguage};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param},
    };

    const EMAIL: &str = "ada+one@example.com";
    const CONTACT_ID: &str = "contact-123";

    fn writer(server: &MockServer) -> LoopsMarketingLifecyclePropertyWriter {
        let config = LoopsNewsletterConfig::new(
            "test-key".into(),
            "newsletter-list".into(),
            format!("{}/api", server.uri()),
        )
        .unwrap();
        LoopsMarketingLifecyclePropertyWriter::new(config, Duration::ZERO).unwrap()
    }

    fn target(user_id: UserId) -> MarketingLifecyclePushTarget {
        MarketingLifecyclePushTarget {
            user_id,
            email: EMAIL.try_into().unwrap(),
            contact_id: Some(CONTACT_ID.to_owned()),
        }
    }

    fn unrecorded(user_id: UserId) -> MarketingLifecyclePushTarget {
        MarketingLifecyclePushTarget {
            contact_id: None,
            ..target(user_id)
        }
    }

    fn written(contact_id: &str) -> ContactWrite {
        ContactWrite::Written {
            contact_id: contact_id.to_owned(),
        }
    }

    fn contact(user_id: UserId) -> MarketingLifecycleContact {
        MarketingLifecycleContact {
            user_id,
            email: EMAIL.try_into().unwrap(),
            contact_id: CONTACT_ID.to_owned(),
        }
    }

    fn properties() -> MarketingLifecycleProperties {
        MarketingLifecycleProperties {
            language: LifecycleLanguage::En,
            account_created_at: datetime!(2026-11-02 10:00:00.123 UTC),
            tier: UserTier::Free,
            search_alert_count: 1,
            rated_match_count: 0,
            watchlist_count: 3,
            engagement: LifecycleEngagement::Dormant,
        }
    }

    async fn found(server: &MockServer, contacts: Value) {
        Mock::given(method("GET"))
            .and(path("/api/v1/contacts/find"))
            .and(query_param("email", EMAIL))
            .and(header("authorization", "Bearer test-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(contacts))
            .mount(server)
            .await;
    }

    async fn updates(server: &MockServer) -> Vec<Value> {
        server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|request| request.method.as_str() == "PUT")
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect()
    }

    async fn accept_update(server: &MockServer, expected: Value, id: &str) {
        Mock::given(method("PUT"))
            .and(path("/api/v1/contacts/update"))
            .and(header("authorization", "Bearer test-key"))
            .and(body_json(expected))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "success": true, "id": id })),
            )
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn should_write_no_contact_when_none_has_the_email() {
        let server = MockServer::start().await;
        found(&server, json!([])).await;

        let written = writer(&server)
            .write(&target(UserId::new()), &properties())
            .await
            .unwrap();

        assert_eq!(ContactWrite::ContactMissing, written);
        assert!(updates(&server).await.is_empty());
    }

    #[tokio::test]
    async fn should_write_nothing_to_a_contact_with_another_id() {
        let server = MockServer::start().await;
        found(&server, json!([{ "id": "contact-other", "email": EMAIL }])).await;
        let writer = writer(&server);

        let written = writer
            .write(&target(UserId::new()), &properties())
            .await
            .unwrap();
        let cleared = writer.clear(&contact(UserId::new())).await.unwrap();

        assert_eq!(ContactWrite::ContactMismatch, written);
        assert_eq!(ContactWrite::ContactMismatch, cleared);
        assert!(updates(&server).await.is_empty());
    }

    #[tokio::test]
    async fn should_give_a_subscribed_contact_without_aura_user_id_one_and_no_subscription_fields()
    {
        let server = MockServer::start().await;
        let user_id = UserId::new();
        found(
            &server,
            json!([{
                "id": CONTACT_ID,
                "email": EMAIL,
                "subscribed": true,
                "mailingLists": { "newsletter-list": true },
                "firstName": "Ada"
            }]),
        )
        .await;
        accept_update(
            &server,
            json!({
                "email": EMAIL,
                "auraUserId": user_id.to_string(),
                "language": "en",
                "accountCreatedAt": 1_793_613_600_123_i64,
                "tier": "FREE",
                "searchAlertCount": 1,
                "ratedMatchCount": 0,
                "watchlistCount": 3,
                "engagement": "DORMANT"
            }),
            CONTACT_ID,
        )
        .await;

        let written_contact = writer(&server)
            .write(&target(user_id), &properties())
            .await
            .unwrap();

        assert_eq!(written(CONTACT_ID), written_contact);
    }

    #[tokio::test]
    async fn should_clear_every_property_the_backend_writes_without_subscription_fields() {
        let server = MockServer::start().await;
        let user_id = UserId::new();
        found(
            &server,
            json!([{ "id": CONTACT_ID, "email": EMAIL, "auraUserId": user_id.to_string() }]),
        )
        .await;
        accept_update(
            &server,
            json!({
                "email": EMAIL,
                "firstName": null,
                "lastName": null,
                "currency": null,
                "auraUserId": null,
                "language": null,
                "accountCreatedAt": null,
                "tier": null,
                "searchAlertCount": null,
                "ratedMatchCount": null,
                "watchlistCount": null,
                "engagement": null
            }),
            CONTACT_ID,
        )
        .await;

        let cleared = writer(&server).clear(&contact(user_id)).await.unwrap();

        assert_eq!(written(CONTACT_ID), cleared);
    }

    #[tokio::test]
    async fn should_clear_a_contact_that_lost_its_aura_user_id() {
        let server = MockServer::start().await;
        found(
            &server,
            json!([{ "id": CONTACT_ID, "email": EMAIL, "auraUserId": null }]),
        )
        .await;
        Mock::given(method("PUT"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "success": true, "id": CONTACT_ID })),
            )
            .mount(&server)
            .await;

        let cleared = writer(&server)
            .clear(&contact(UserId::new()))
            .await
            .unwrap();

        assert_eq!(written(CONTACT_ID), cleared);
    }

    #[tokio::test]
    async fn should_not_clear_a_contact_another_account_owns_now() {
        let server = MockServer::start().await;
        found(
            &server,
            json!([{ "id": CONTACT_ID, "email": EMAIL, "auraUserId": UserId::new().to_string() }]),
        )
        .await;

        let cleared = writer(&server)
            .clear(&contact(UserId::new()))
            .await
            .unwrap();

        assert_eq!(ContactWrite::OtherAccount, cleared);
        assert!(updates(&server).await.is_empty());
    }

    #[tokio::test]
    async fn should_report_a_contact_replaced_between_find_and_update() {
        let server = MockServer::start().await;
        found(&server, json!([{ "id": CONTACT_ID, "email": EMAIL }])).await;
        Mock::given(method("PUT"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "success": true, "id": "contact-new" })),
            )
            .mount(&server)
            .await;

        let error = writer(&server)
            .write(&target(UserId::new()), &properties())
            .await
            .unwrap_err();

        assert_eq!(Error::UnusableContact, error);
    }

    #[tokio::test]
    async fn should_reject_a_find_answer_for_another_email_or_several_contacts() {
        for contacts in [
            json!([{ "id": CONTACT_ID, "email": "ada@example.com" }]),
            json!([{ "id": "c".repeat(MAX_CONTACT_ID_BYTES + 1), "email": EMAIL }]),
            json!([
                { "id": CONTACT_ID, "email": EMAIL },
                { "id": "contact-2", "email": EMAIL }
            ]),
        ] {
            let server = MockServer::start().await;
            found(&server, contacts).await;

            let error = writer(&server)
                .write(&target(UserId::new()), &properties())
                .await
                .unwrap_err();

            assert_eq!(Error::UnusableContact, error);
            assert!(updates(&server).await.is_empty());
        }
    }

    #[tokio::test]
    async fn should_classify_provider_failures() {
        for (status, expected) in [
            (429, Error::Throttled { status: Some(429) }),
            (503, Error::Unavailable),
            (400, Error::Rejected { status: Some(400) }),
            (401, Error::Protocol { status: Some(401) }),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;

            let error = writer(&server)
                .write(&target(UserId::new()), &properties())
                .await
                .unwrap_err();

            assert_eq!(expected, error, "{status}");
        }
    }

    #[tokio::test]
    async fn should_write_to_a_subscribed_contact_when_no_contact_id_was_recorded() {
        let server = MockServer::start().await;
        found(
            &server,
            json!([{
                "id": "contact-found",
                "email": EMAIL,
                "subscribed": true,
                "optInStatus": "accepted",
                "mailingLists": { "newsletter-list": true }
            }]),
        )
        .await;
        Mock::given(method("PUT"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "success": true, "id": "contact-found" })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let written_contact = writer(&server)
            .write(&unrecorded(UserId::new()), &properties())
            .await
            .unwrap();

        assert_eq!(written("contact-found"), written_contact);
    }

    #[tokio::test]
    async fn should_write_nothing_without_a_contact_id_unless_the_contact_is_subscribed() {
        let user_id = UserId::new();
        for (contact, expected) in [
            (
                json!({ "subscribed": false, "mailingLists": { "newsletter-list": true } }),
                ContactWrite::Unconfirmed,
            ),
            (
                json!({ "subscribed": true, "mailingLists": { "other-list": true } }),
                ContactWrite::Unconfirmed,
            ),
            (
                json!({
                    "subscribed": true,
                    "optInStatus": "pending",
                    "mailingLists": { "newsletter-list": true }
                }),
                ContactWrite::Unconfirmed,
            ),
            (
                json!({
                    "subscribed": true,
                    "mailingLists": { "newsletter-list": true },
                    "auraUserId": UserId::new().to_string()
                }),
                ContactWrite::OtherAccount,
            ),
        ] {
            let server = MockServer::start().await;
            let mut contact = contact;
            contact["id"] = json!(CONTACT_ID);
            contact["email"] = json!(EMAIL);
            found(&server, json!([contact])).await;

            let outcome = writer(&server)
                .write(&unrecorded(user_id), &properties())
                .await
                .unwrap();

            assert_eq!(expected, outcome);
            assert!(updates(&server).await.is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_space_requests_by_the_request_interval() {
        let server = MockServer::start().await;
        let config = LoopsNewsletterConfig::new(
            "test-key".into(),
            "newsletter-list".into(),
            format!("{}/api", server.uri()),
        )
        .unwrap();
        let writer =
            LoopsMarketingLifecyclePropertyWriter::new(config, Duration::from_secs(1)).unwrap();
        let start = Instant::now();

        writer.pace().await;
        writer.pace().await;
        writer.pace().await;

        assert_eq!(Duration::from_secs(2), start.elapsed());
    }

    #[test]
    fn should_clear_every_property_the_loops_manifest_declares() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../../loops/manifest.json")).unwrap();
        for property in manifest["properties"].as_array().unwrap() {
            let key = property["key"].as_str().unwrap();
            assert!(WRITTEN_PROPERTIES.contains(&key), "{key} is never cleared");
        }
    }
}
