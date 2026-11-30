use crate::{AccessClass, AdmissionGate, AdmissionRejection, AdmissionRequest};
use application::{error::box_error, operation_context::Principal};
use async_trait::async_trait;
use aura_historia_auth::{AccessTokenAuthenticationError, authenticate_access_token};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use oauth_core::{ordinary_user_scopes::ORDINARY_USER_SCOPES, resource::AuraResourcePolicy};
use std::sync::Arc;
use user_service::use_cases::{
    AuthenticateAccessTokenUseCase, RecordUserActivityCommand, RecordUserActivityUseCase,
};

/// The `scope` a Bearer challenge asks the client to approve.
///
/// A client requests what the challenge names, so naming only the called operation's scopes
/// costs one consent per tool family. A protected call therefore names the whole ordinary-user
/// vocabulary; `AdmissionGate::admit` still enforces each operation's own scopes.
#[derive(Clone, Copy)]
enum ChallengeScope {
    /// Discovery and public calls need no approval.
    Omitted,
    OrdinaryUser,
}

/// Validates every supplied Aura credential against the current authoritative token store and
/// records the user's activity day once it admits a request a connection's token made.
/// This object caches use-case handles, never credentials, principals or session authority.
pub struct AuraTokenGate {
    authentication: Arc<dyn AuthenticateAccessTokenUseCase>,
    activity: Arc<dyn RecordUserActivityUseCase>,
    resource: AuraResourcePolicy,
}

impl AuraTokenGate {
    pub fn new(
        authentication: Arc<dyn AuthenticateAccessTokenUseCase>,
        activity: Arc<dyn RecordUserActivityUseCase>,
        resource: AuraResourcePolicy,
    ) -> Self {
        Self {
            authentication,
            activity,
            resource,
        }
    }

    fn challenge(
        &self,
        status: StatusCode,
        error: Option<&str>,
        scope: ChallengeScope,
    ) -> AdmissionRejection {
        let mut value = format!(
            "Bearer resource_metadata=\"{}\"",
            resource_metadata_url(self.resource)
        );
        if let Some(error) = error {
            value.push_str(&format!(", error=\"{error}\""));
        }
        if let ChallengeScope::OrdinaryUser = scope {
            let scopes = ORDINARY_USER_SCOPES.map(|scope| scope.as_str()).join(" ");
            value.push_str(&format!(", scope=\"{scopes}\""));
        }
        let mut rejection = AdmissionRejection::new(status);
        match HeaderValue::from_str(&value) {
            Ok(value) => {
                rejection.headers.insert(header::WWW_AUTHENTICATE, value);
            }
            Err(source) => {
                return AdmissionRejection::new(StatusCode::INTERNAL_SERVER_ERROR)
                    .with_source(box_error(source));
            }
        }
        rejection
    }

    fn authentication_failure(
        &self,
        error: AccessTokenAuthenticationError,
        scope: ChallengeScope,
    ) -> AdmissionRejection {
        match error {
            AccessTokenAuthenticationError::MalformedCredentials { .. }
            | AccessTokenAuthenticationError::InvalidCredentials => {
                self.challenge(StatusCode::UNAUTHORIZED, Some("invalid_token"), scope)
            }
            AccessTokenAuthenticationError::TemporarilyUnavailable { .. } => {
                let mut rejection = AdmissionRejection::new(StatusCode::SERVICE_UNAVAILABLE)
                    .with_source(box_error(error));
                rejection
                    .headers
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
                rejection
            }
            AccessTokenAuthenticationError::Internal { .. } => {
                AdmissionRejection::new(StatusCode::INTERNAL_SERVER_ERROR)
                    .with_source(box_error(error))
            }
        }
    }
}

#[async_trait]
impl AdmissionGate for AuraTokenGate {
    async fn admit(&self, request: AdmissionRequest<'_>) -> Result<Principal, AdmissionRejection> {
        let policy = request
            .operation
            .map(|operation| operation.policy())
            .filter(|policy| policy.access == AccessClass::Protected);
        let scope = policy.map_or(ChallengeScope::Omitted, |_| ChallengeScope::OrdinaryUser);
        let token = bearer_token(request.headers)
            .map_err(|()| self.challenge(StatusCode::UNAUTHORIZED, Some("invalid_token"), scope))?;
        let Some(token) = token else {
            return match policy {
                Some(_) => Err(self.challenge(StatusCode::UNAUTHORIZED, None, scope)),
                None => Ok(Principal::Anonymous),
            };
        };
        let identity =
            authenticate_access_token(self.authentication.as_ref(), token, request.context)
                .await
                .map_err(|error| self.authentication_failure(error, scope))?;
        if policy.is_some_and(|policy| {
            policy
                .required_scopes
                .iter()
                .any(|scope| !identity.capabilities.contains(scope))
        }) {
            return Err(self.challenge(StatusCode::FORBIDDEN, Some("insufficient_scope"), scope));
        }
        if identity.counts_as_user_activity {
            self.activity
                .execute(
                    request.context,
                    RecordUserActivityCommand {
                        user_id: identity.user_id,
                    },
                )
                .await;
        }
        Ok(Principal::DelegatedUser {
            user_id: identity.user_id,
            capabilities: identity.capabilities,
        })
    }
}

fn bearer_token(headers: &HeaderMap) -> Result<Option<&str>, ()> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    let value = value.to_str().map_err(|_| ())?;
    let (scheme, token) = value.split_once(' ').ok_or(())?;
    if !scheme.eq_ignore_ascii_case("Bearer")
        || token.is_empty()
        || token
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte == b',')
    {
        return Err(());
    }
    Ok(Some(token))
}

pub(crate) fn resource_metadata_url(policy: AuraResourcePolicy) -> String {
    format!(
        "{}/.well-known/oauth-protected-resource/v1",
        policy.mcp_origin()
    )
}
