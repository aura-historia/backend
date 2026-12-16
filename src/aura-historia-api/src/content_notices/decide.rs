use super::{
    MAX_CONTENT_NOTICE_BODY_BYTES,
    admin_types::DecidedContentNoticeData,
    types::{DecideContentNoticeData, decide_command},
};
use crate::{
    auth::protected_context,
    error::ApiError,
    state::ContentNoticesState,
    transport::{cache::no_store, json_body::parse_capped_json},
    wire::parse_path_object_id,
};
use application::operation_context::OperationContext;
use axum::{
    Json,
    body::Body,
    extract::{Path, Request, State},
    response::{IntoResponse, Response},
};
use content_notice_service::use_cases::commands::decide_content_notice::DecideContentNoticeError;

/// `POST /v1/admin/content-notices/{contentNoticeId}/decision`. An administrator approves or
/// rejects a submitted notice once; every response is `no-store`.
pub(super) async fn decide(
    State(state): State<ContentNoticesState>,
    Path(raw_content_notice_id): Path<String>,
    request: Request<Body>,
) -> Response {
    let (context, _) =
        match protected_context(state.authenticator.as_ref(), request.headers()).await {
            Ok(value) => value,
            Err(response) => return no_store(*response),
        };
    no_store(
        match decide_notice(
            &state,
            &context,
            &raw_content_notice_id,
            request.into_body(),
        )
        .await
        {
            Ok(decided) => Json(decided).into_response(),
            Err(error) => error.into_response(),
        },
    )
}

async fn decide_notice(
    state: &ContentNoticesState,
    context: &OperationContext,
    raw_content_notice_id: &str,
    body: Body,
) -> Result<DecidedContentNoticeData, ApiError> {
    let content_notice_id =
        parse_path_object_id(raw_content_notice_id, "contentNoticeId", "ContentNotice")?;
    let data: DecideContentNoticeData =
        parse_capped_json(body, MAX_CONTENT_NOTICE_BODY_BYTES).await?;
    let command = decide_command(content_notice_id, data)?;
    state
        .decide
        .execute(context, command)
        .await
        .map(DecidedContentNoticeData::from)
        .map_err(|error| {
            if let Some(failure) = terminal_failure(&error) {
                tracing::warn!(
                    event = "content_notice.decide_failed",
                    content_notice_id = %content_notice_id,
                    failure,
                    "Content notice decision failed"
                );
            }
            ApiError::from(error)
        })
}

/// The bounded category of a failure that is not the caller's fault, for the terminal log.
fn terminal_failure(error: &DecideContentNoticeError) -> Option<&'static str> {
    match error {
        DecideContentNoticeError::AuthenticatedActorRequired
        | DecideContentNoticeError::Forbidden
        | DecideContentNoticeError::NotFound
        | DecideContentNoticeError::AlreadyDecided
        | DecideContentNoticeError::ConcurrencyConflict
        | DecideContentNoticeError::TargetChanged => None,
        DecideContentNoticeError::TemporarilyUnavailable { .. } => Some("temporarily_unavailable"),
        DecideContentNoticeError::InvalidPersistedState { .. } => Some("invalid_persisted_state"),
        DecideContentNoticeError::Internal { .. } => Some("internal"),
        DecideContentNoticeError::BeginTransactionFailed(_) => Some("begin_transaction"),
        DecideContentNoticeError::CommitTransactionFailed(_) => Some("commit_transaction"),
    }
}

#[cfg(test)]
mod tests {
    use crate::auth::{
        AuthError, AuthMethod, RequestMetadata, TokenAuthenticator, TransportPrincipal,
    };
    use crate::content_notices::{router, test_support::Unused};
    use crate::state::ContentNoticesState;
    use application::{error::static_error, operation_context::OperationContext};
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use content_notice_core::{
        content_notice_decision::{
            ContentNoticeDecision, ContentNoticeDecisionOutcome, ContentNoticeRemovalEffect,
        },
        content_notice_id::ContentNoticeId,
        content_notice_state::ContentNoticeState,
    };
    use content_notice_service::{
        ports::ContentNoticeStorageVersion,
        use_cases::commands::decide_content_notice::{
            ContentNoticeVerdict, DecideContentNoticeCommand, DecideContentNoticeError,
            DecideContentNoticeResult, DecideContentNoticeUseCase,
        },
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
    };
    use time::macros::datetime;
    use tower::ServiceExt;
    use user_core::user_id::UserId;

    type Outcome = fn() -> Result<(), DecideContentNoticeError>;

    struct RecordingDecide {
        outcome: Outcome,
        commands: Mutex<Vec<DecideContentNoticeCommand>>,
    }

    #[async_trait::async_trait]
    impl DecideContentNoticeUseCase for RecordingDecide {
        async fn execute(
            &self,
            _: &OperationContext,
            command: DecideContentNoticeCommand,
        ) -> Result<DecideContentNoticeResult, DecideContentNoticeError> {
            self.commands.lock().unwrap().push(command.clone());
            (self.outcome)()?;
            let outcome = match command.verdict {
                ContentNoticeVerdict::Approve => ContentNoticeDecisionOutcome::Approved {
                    effect: ContentNoticeRemovalEffect::Removed,
                },
                ContentNoticeVerdict::Reject { reason } => {
                    ContentNoticeDecisionOutcome::Rejected { reason }
                }
            };
            Ok(DecideContentNoticeResult {
                content_notice_id: command.content_notice_id,
                state: match outcome {
                    ContentNoticeDecisionOutcome::Approved { .. } => ContentNoticeState::Approved,
                    ContentNoticeDecisionOutcome::Rejected { .. } => ContentNoticeState::Rejected,
                },
                version: command.expected_version.next(),
                decision: ContentNoticeDecision {
                    outcome,
                    decided_at: datetime!(2026-12-16 09:15 UTC),
                    decided_by: UserId::new(),
                },
            })
        }
    }

    struct FakeAuthenticator(bool);

    #[async_trait::async_trait]
    impl TokenAuthenticator for FakeAuthenticator {
        async fn authenticate(
            &self,
            _: &str,
            _: &RequestMetadata,
        ) -> Result<TransportPrincipal, AuthError> {
            if !self.0 {
                return Err(AuthError::InvalidCredentials);
            }
            Ok(TransportPrincipal::User {
                user_id: UserId::new(),
                auth_method: AuthMethod::CognitoJwt,
                capabilities: BTreeSet::new(),
            })
        }
    }

    struct Response {
        status: StatusCode,
        cache_control: Option<String>,
        body: Value,
        commands: Vec<DecideContentNoticeCommand>,
    }

    async fn post(outcome: Outcome, authenticated: bool, raw_id: &str, body: &str) -> Response {
        let use_case = Arc::new(RecordingDecide {
            outcome,
            commands: Mutex::default(),
        });
        let router = router(ContentNoticesState::new(
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::new(Unused),
            Arc::clone(&use_case) as Arc<dyn DecideContentNoticeUseCase>,
            Arc::new(FakeAuthenticator(authenticated)),
        ));
        let request = Request::builder()
            .method("POST")
            .uri(format!("/v1/admin/content-notices/{raw_id}/decision"))
            .header("Authorization", "Bearer test")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();

        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let cache_control = response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let commands = use_case.commands.lock().unwrap().clone();
        Response {
            status,
            cache_control,
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
            commands,
        }
    }

    fn decided() -> Result<(), DecideContentNoticeError> {
        Ok(())
    }

    #[tokio::test]
    async fn should_reject_with_the_trimmed_reason_and_answer_with_the_decision() {
        let id = ContentNoticeId::new();

        let response = post(
            decided,
            true,
            &id.to_string(),
            r#"{"outcome":"REJECTED","rejectionReason":"  Gemeinfrei.\nBleibt.  ","expectedVersion":3}"#,
        )
        .await;

        assert_eq!(StatusCode::OK, response.status);
        assert_eq!(Some("no-store".to_owned()), response.cache_control);
        let [command] = response.commands.as_slice() else {
            panic!("one decision expected: {}", response.commands.len());
        };
        assert_eq!(id, command.content_notice_id);
        assert_eq!(
            ContentNoticeStorageVersion::try_from(3_u64).unwrap(),
            command.expected_version
        );
        assert!(matches!(
            &command.verdict,
            ContentNoticeVerdict::Reject { reason } if reason.as_str() == "Gemeinfrei.\nBleibt."
        ));
        assert_eq!(json!(id.to_string()), response.body["contentNoticeId"]);
        assert_eq!(json!("REJECTED"), response.body["state"]);
        assert_eq!(json!(4), response.body["version"]);
        assert_eq!(
            json!("Gemeinfrei.\nBleibt."),
            response.body["decision"]["rejectionReason"]
        );
    }

    #[rstest::rstest]
    #[case::omitted(r#"{"outcome":"APPROVED","expectedVersion":1}"#)]
    #[case::null(r#"{"outcome":"APPROVED","rejectionReason":null,"expectedVersion":1}"#)]
    #[tokio::test]
    async fn should_approve_without_a_reason(#[case] body: &str) {
        let response = post(decided, true, &ContentNoticeId::new().to_string(), body).await;

        assert_eq!(StatusCode::OK, response.status);
        assert_eq!(
            vec![ContentNoticeVerdict::Approve],
            response
                .commands
                .into_iter()
                .map(|command| command.verdict)
                .collect::<Vec<_>>()
        );
        assert_eq!(json!("REMOVED"), response.body["decision"]["removalEffect"]);
    }

    #[tokio::test]
    async fn should_refuse_invalid_requests_before_deciding() {
        let id = ContentNoticeId::new().to_string();
        let too_long = format!(
            r#"{{"outcome":"REJECTED","rejectionReason":"{}","expectedVersion":1}}"#,
            "x".repeat(5001)
        );
        for (raw_id, body, expected_error, expected_field) in [
            (
                "pl_not-a-notice",
                r#"{"outcome":"APPROVED","expectedVersion":1}"#,
                "INVALID_OBJECT_ID",
                Some(("PATH", "contentNoticeId")),
            ),
            (id.as_str(), "{", "BAD_BODY_VALUE", None),
            (
                id.as_str(),
                r#"{"outcome":"APPROVED","expectedVersion":1,"note":"x"}"#,
                "BAD_BODY_VALUE",
                None,
            ),
            (
                id.as_str(),
                r#"{"outcome":"WITHDRAWN","expectedVersion":1}"#,
                "BAD_BODY_VALUE",
                None,
            ),
            (
                id.as_str(),
                r#"{"outcome":"APPROVED"}"#,
                "BAD_BODY_VALUE",
                None,
            ),
            (
                id.as_str(),
                r#"{"outcome":"APPROVED","expectedVersion":0}"#,
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/expectedVersion")),
            ),
            (
                id.as_str(),
                r#"{"outcome":"APPROVED","expectedVersion":9223372036854775808}"#,
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/expectedVersion")),
            ),
            (
                id.as_str(),
                r#"{"outcome":"APPROVED","rejectionReason":"Nein.","expectedVersion":1}"#,
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/rejectionReason")),
            ),
            (
                id.as_str(),
                r#"{"outcome":"REJECTED","expectedVersion":1}"#,
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/rejectionReason")),
            ),
            (
                id.as_str(),
                r#"{"outcome":"REJECTED","rejectionReason":" \n ","expectedVersion":1}"#,
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/rejectionReason")),
            ),
            (
                id.as_str(),
                r#"{"outcome":"REJECTED","rejectionReason":"a\u0007b","expectedVersion":1}"#,
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/rejectionReason")),
            ),
            (
                id.as_str(),
                too_long.as_str(),
                "CONTENT_NOTICE_INVALID_FIELD",
                Some(("BODY", "/rejectionReason")),
            ),
        ] {
            let response = post(decided, true, raw_id, body).await;

            assert_eq!(StatusCode::BAD_REQUEST, response.status, "{body}");
            assert_eq!(Some("no-store".to_owned()), response.cache_control);
            assert_eq!(json!(expected_error), response.body["error"], "{body}");
            assert_eq!(
                expected_field.map(|(kind, field)| json!({"field": field, "type": kind})),
                response.body.get("source").cloned(),
                "{body}"
            );
            assert!(response.commands.is_empty(), "{body}");
        }
    }

    #[tokio::test]
    async fn should_map_errors_and_never_store_them() {
        let cases: [(Outcome, bool, StatusCode, &str); 8] = [
            (
                decided,
                false,
                StatusCode::UNAUTHORIZED,
                "INVALID_CREDENTIALS",
            ),
            (
                || Err(DecideContentNoticeError::AuthenticatedActorRequired),
                true,
                StatusCode::UNAUTHORIZED,
                "INVALID_CREDENTIALS",
            ),
            (
                || Err(DecideContentNoticeError::Forbidden),
                true,
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
            ),
            (
                || Err(DecideContentNoticeError::NotFound),
                true,
                StatusCode::NOT_FOUND,
                "CONTENT_NOTICE_NOT_FOUND",
            ),
            (
                || Err(DecideContentNoticeError::AlreadyDecided),
                true,
                StatusCode::CONFLICT,
                "CONTENT_NOTICE_ALREADY_DECIDED",
            ),
            (
                || Err(DecideContentNoticeError::ConcurrencyConflict),
                true,
                StatusCode::CONFLICT,
                "CONTENT_NOTICE_CONCURRENCY_CONFLICT",
            ),
            (
                || {
                    Err(DecideContentNoticeError::CommitTransactionFailed(
                        static_error("commit failed"),
                    ))
                },
                true,
                StatusCode::SERVICE_UNAVAILABLE,
                "CONTENT_NOTICE_TEMPORARILY_UNAVAILABLE",
            ),
            (
                || {
                    Err(DecideContentNoticeError::InvalidPersistedState {
                        source: static_error("invalid row"),
                    })
                },
                true,
                StatusCode::INTERNAL_SERVER_ERROR,
                "CONTENT_NOTICE_INTERNAL_ERROR",
            ),
        ];
        for (outcome, authenticated, expected_status, expected_error) in cases {
            let response = post(
                outcome,
                authenticated,
                &ContentNoticeId::new().to_string(),
                r#"{"outcome":"APPROVED","expectedVersion":1}"#,
            )
            .await;

            assert_eq!(expected_status, response.status, "{expected_error}");
            assert_eq!(
                Some("no-store".to_owned()),
                response.cache_control,
                "{expected_error}"
            );
            assert_eq!(json!(expected_error), response.body["error"]);
        }
    }

    #[tokio::test]
    async fn should_point_only_a_stale_notice_version_at_expected_version() {
        let cases: [(Outcome, Option<Value>); 2] = [
            (
                || Err(DecideContentNoticeError::ConcurrencyConflict),
                Some(json!({"field": "/expectedVersion", "type": "BODY"})),
            ),
            (|| Err(DecideContentNoticeError::TargetChanged), None),
        ];
        for (outcome, expected_source) in cases {
            let response = post(
                outcome,
                true,
                &ContentNoticeId::new().to_string(),
                r#"{"outcome":"APPROVED","expectedVersion":1}"#,
            )
            .await;

            assert_eq!(StatusCode::CONFLICT, response.status);
            assert_eq!(
                json!("CONTENT_NOTICE_CONCURRENCY_CONFLICT"),
                response.body["error"]
            );
            assert_eq!(expected_source, response.body.get("source").cloned());
        }
    }
}
