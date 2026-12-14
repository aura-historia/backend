use application::operation_context::{CorrelationId, OperationContext, Principal, RequestId};
use application::transaction::{Transaction, UnitOfWork};
use aws_lambda_events::cognito::CognitoEventUserPoolsPostConfirmation;
use cognito_post_confirmation::{PostConfirmationError, register_confirmed_user};
use localization::Language;
use platform_postgres::{SqlxTransaction, SqlxUnitOfWork};
use serde_email::Email;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::OffsetDateTime;
use user_core::first_name::FirstName;
use user_core::last_name::LastName;
use user_core::role::UserRole;
use user_core::tier::UserTier;
use user_core::user::UserProfile;
use user_core::user_id::UserId;
use user_postgres::{
    SqlxCognitoUserIdentityReader, SqlxMarketingConsentIntentRepository,
    SqlxUserCognitoIdentityRegistryFactory, SqlxUserRepositoryFactory,
};
use user_service::ports::{
    CognitoIdentity, CognitoIssuer, CognitoSubject, UserRepository, UserRepositoryFactory,
};
use user_service::use_cases::commands::coordinate_marketing_consent::MarketingConsentCoordinator;
use user_service::use_cases::{
    RegisterCognitoUserHandler, RegisterCognitoUserUseCase, ResolveCognitoUserError,
    ResolveCognitoUserHandler, ResolveCognitoUserRequest, ResolveCognitoUserUseCase,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

/// A Cognito event as the host endpoint receives it.
struct ForwardedEvent {
    payload: CognitoEventUserPoolsPostConfirmation,
}

/// Registers like the host endpoint, configured for the event's own user pool.
async fn handler(
    event: ForwardedEvent,
    service: &impl RegisterCognitoUserUseCase,
) -> Result<CognitoEventUserPoolsPostConfirmation, PostConfirmationError> {
    let header = &event.payload.cognito_event_user_pools_header;
    let issuer = format!(
        "https://cognito-idp.{}.amazonaws.com/{}",
        header.region.as_deref().unwrap_or_default(),
        header.user_pool_id.as_deref().unwrap_or_default()
    );
    let context = OperationContext {
        principal: Principal::System,
        request_id: RequestId::new("host-request-id"),
        correlation_id: CorrelationId::new("host-request-id"),
    };
    register_confirmed_user(&event.payload, &issuer, &context, service).await?;
    Ok(event.payload)
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_register_opaque_cognito_subject_as_independent_default_user() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let subject = "provider|tenant:user/42";

    let response = handler(
        post_confirmation_event("eu-central-1", "pool-a", subject, "ada@example.com"),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("handler failed: {error}"));
    let user_id = resolve(identity("eu-central-1", "pool-a", subject))
        .await
        .unwrap_or_else(|error| panic!("registered identity did not resolve: {error}"));
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let mut tx = begin(&unit_of_work).await;
    let stored = SqlxUserRepositoryFactory::new()
        .in_transaction(&mut tx)
        .find_by_id(user_id)
        .await
        .unwrap_or_else(|error| panic!("failed to read created user: {error:?}"))
        .unwrap_or_else(|| panic!("created user missing from Postgres"));
    commit(tx).await;

    assert_eq!(subject, response.request.user_attributes["sub"]);
    assert_eq!(7, user_id.as_uuid().get_version_num());
    assert_ne!(subject, user_id.to_string());
    assert_eq!("ada@example.com", stored.value.email().to_string());
    assert_eq!(UserTier::Free, stored.value.account().tier);
    assert_eq!(UserRole::User, stored.value.account().role);
    assert!(stored.value.profile().first_name.is_none());
    assert!(stored.value.profile().last_name.is_none());
    assert!(stored.value.preferences().language.is_none());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_commit_native_signup_consent_once_and_keep_withdrawal_on_replay() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let consent_intents = SqlxMarketingConsentIntentRepository::new();
    let service = RegisterCognitoUserHandler::new(
        unit_of_work.clone(),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        consent_intents,
    );
    let subject = "native-consent-replay-subject";
    let email = "native-consent-replay@example.com";
    let event = || {
        post_confirmation_event_with_signup_attributes(SignupEventFixture {
            username: "provider-username",
            region: "eu-central-1",
            user_pool_id: "pool-a",
            subject,
            email,
            trigger_source: "PostConfirmation_ConfirmSignUp",
            email_verified: Some("true"),
            marketing_consent: Some("true"),
        })
    };

    handler(event(), &service)
        .await
        .unwrap_or_else(|error| panic!("native consent registration failed: {error}"));
    let user_id = resolve(identity("eu-central-1", "pool-a", subject))
        .await
        .unwrap_or_else(|error| panic!("registered identity did not resolve: {error}"));

    let grant: (bool, i64, i64, i64) = sqlx::query_as(
        "SELECT marketing_email_consent, marketing_email_consent_revision, version, (SELECT count(*) FROM marketing_email_consent_sync_intents WHERE user_id = users.user_id AND source = 'COGNITO_SIGNUP' AND desired) FROM users WHERE user_id = $1",
    )
    .bind(user_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to read signup consent: {error}"));
    assert_eq!((true, 1, 2, 1), grant);

    handler(event(), &service)
        .await
        .unwrap_or_else(|error| panic!("registration replay failed: {error}"));
    let mut tx = begin(&unit_of_work).await;
    MarketingConsentCoordinator::new(&mut tx, &SqlxMarketingConsentIntentRepository::new())
        .provider_withdrawal(
            Email::try_from(email).unwrap_or_else(|error| panic!("invalid test email: {error}")),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap_or_else(|error| panic!("provider withdrawal failed: {error}"));
    commit(tx).await;
    handler(event(), &service)
        .await
        .unwrap_or_else(|error| panic!("post-withdrawal replay failed: {error}"));

    let final_state: (bool, i64, i64, i64) = sqlx::query_as(
        "SELECT marketing_email_consent, marketing_email_consent_revision, version, (SELECT count(*) FROM marketing_email_consent_sync_intents WHERE user_id = users.user_id AND source = 'COGNITO_SIGNUP' AND desired) FROM users WHERE user_id = $1",
    )
    .bind(user_id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to read withdrawn consent: {error}"));
    assert_eq!((false, 2, 3, 1), final_state);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_preserve_registration_without_grant_for_nonqualifying_consent_proofs() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let cases = [
        (
            "missing",
            "PostConfirmation_ConfirmSignUp",
            Some("true"),
            None,
        ),
        (
            "false",
            "PostConfirmation_ConfirmSignUp",
            Some("true"),
            Some("false"),
        ),
        (
            "malformed",
            "PostConfirmation_ConfirmSignUp",
            Some("true"),
            Some("yes"),
        ),
        (
            "unverified",
            "PostConfirmation_ConfirmSignUp",
            Some("false"),
            Some("true"),
        ),
        (
            "verification-missing",
            "PostConfirmation_ConfirmSignUp",
            None,
            Some("true"),
        ),
        (
            "forgot-password",
            "PostConfirmation_ConfirmForgotPassword",
            Some("true"),
            Some("true"),
        ),
        // IdP creation has no native SignUp attribute mapping or explicit proof.
        (
            "federated",
            "PostConfirmation_ConfirmSignUp",
            Some("true"),
            None,
        ),
    ];

    for (case, trigger_source, verified, marketing_consent) in cases {
        let subject = format!("consent-gate-{case}");
        let email = format!("consent-{case}@example.com");
        handler(
            post_confirmation_event_with_signup_attributes(SignupEventFixture {
                username: "provider-username",
                region: "eu-central-1",
                user_pool_id: "pool-a",
                subject: &subject,
                email: &email,
                trigger_source,
                email_verified: verified,
                marketing_consent,
            }),
            &service,
        )
        .await
        .unwrap_or_else(|error| panic!("{case} registration failed: {error}"));

        let state: (bool, i64, i64, i64) = sqlx::query_as(
            "SELECT marketing_email_consent, marketing_email_consent_revision, version, (SELECT count(*) FROM marketing_email_consent_sync_intents WHERE user_id = users.user_id) FROM users WHERE email = $1",
        )
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read {case} registration: {error}"));
        assert_eq!((false, 0, 1, 0), state, "case={case}");
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_persist_federated_bootstrap_profile_and_language_on_first_creation() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let subject = "canonical-cognito-subject";

    handler(
        post_confirmation_event_with_profile(
            "eu-central-1",
            "pool-a",
            subject,
            "ada@example.com",
            Some("Ada"),
            Some("Lovelace"),
            Some("de-DE"),
        ),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("federated registration failed: {error}"));
    let user_id = resolve(identity("eu-central-1", "pool-a", subject))
        .await
        .unwrap_or_else(|error| panic!("registered identity did not resolve: {error}"));
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let mut tx = begin(&unit_of_work).await;
    let stored = SqlxUserRepositoryFactory::new()
        .in_transaction(&mut tx)
        .find_by_id(user_id)
        .await
        .unwrap_or_else(|error| panic!("failed to read created user: {error:?}"))
        .unwrap_or_else(|| panic!("created user missing from Postgres"));
    commit(tx).await;

    assert_eq!("ada@example.com", stored.value.email().to_string());
    assert_eq!(
        Some(FirstName::from("Ada")),
        stored.value.profile().first_name.clone()
    );
    assert_eq!(
        Some(LastName::from("Lovelace")),
        stored.value.profile().last_name.clone()
    );
    assert_eq!(Some(Language::De), stored.value.preferences().language);
    assert_eq!(None, stored.value.preferences().currency);
    assert_eq!(None, stored.value.preferences().measurement_unit);
    assert!(
        !stored
            .value
            .preferences()
            .show_unassessed_or_sensitive_content
    );
    assert_eq!(UserTier::Free, stored.value.account().tier);
    assert_eq!(UserRole::User, stored.value.account().role);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_register_once_when_same_confirmation_runs_concurrently() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let first = handler(
        post_confirmation_event(
            "eu-central-1",
            "pool-a",
            "provider|same-subject",
            "ada@example.com",
        ),
        &service,
    );
    let second = handler(
        post_confirmation_event(
            "eu-central-1",
            "pool-a",
            "provider|same-subject",
            "ada@example.com",
        ),
        &service,
    );

    let (first, second) = tokio::join!(first, second);

    assert!(first.is_ok());
    assert!(second.is_ok());
    let user_id = resolve(identity("eu-central-1", "pool-a", "provider|same-subject"))
        .await
        .unwrap_or_else(|error| panic!("registered identity did not resolve: {error}"));
    let (users, identities) = sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM user_cognito_identities)",
    )
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to count registration rows: {error}"));
    let version = sqlx::query_scalar::<_, i64>("SELECT version FROM users WHERE user_id = $1")
        .bind(user_id.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read user version: {error}"));

    assert_eq!((1, 1), (users, identities));
    assert_eq!(1, version);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_not_overwrite_application_profile_on_registration_replay() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let subject = "provider|bootstrap-replay-subject";

    handler(
        post_confirmation_event_with_profile(
            "eu-central-1",
            "pool-a",
            subject,
            "ada@example.com",
            Some("Julian"),
            Some("ProviderValue"),
            Some("de-DE"),
        ),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("initial registration failed: {error}"));
    let user_id = resolve(identity("eu-central-1", "pool-a", subject))
        .await
        .unwrap_or_else(|error| panic!("registered identity did not resolve: {error}"));

    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let user_repository_factory = SqlxUserRepositoryFactory::new();
    let mut tx = begin(&unit_of_work).await;
    let mut users = user_repository_factory.in_transaction(&mut tx);
    let stored = users
        .find_by_id(user_id)
        .await
        .unwrap_or_else(|error| panic!("failed to read created user: {error:?}"))
        .unwrap_or_else(|| panic!("created user missing from Postgres"));
    let version = stored.version;
    let mut edited_user = stored.value;
    edited_user.replace_profile(UserProfile {
        first_name: Some(FirstName::from("Jules")),
        last_name: Some(LastName::from("Bruder")),
    });
    let mut preferences = edited_user.preferences().clone();
    preferences.language = Some(Language::Fr);
    edited_user.replace_preferences(preferences);
    users
        .update(&edited_user, version)
        .await
        .unwrap_or_else(|error| panic!("failed to update application profile: {error:?}"));
    drop(users);
    commit(tx).await;

    handler(
        post_confirmation_event_with_profile(
            "eu-central-1",
            "pool-a",
            subject,
            "ada@example.com",
            Some("Julius"),
            Some("ChangedProviderValue"),
            Some("de-DE"),
        ),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("registration replay failed: {error}"));

    let mut tx = begin(&unit_of_work).await;
    let stored = SqlxUserRepositoryFactory::new()
        .in_transaction(&mut tx)
        .find_by_id(user_id)
        .await
        .unwrap_or_else(|error| panic!("failed to read replayed user: {error:?}"))
        .unwrap_or_else(|| panic!("replayed user missing from Postgres"));
    commit(tx).await;

    assert_eq!(
        Some(FirstName::from("Jules")),
        stored.value.profile().first_name
    );
    assert_eq!(
        Some(LastName::from("Bruder")),
        stored.value.profile().last_name
    );
    assert_eq!(Some(Language::Fr), stored.value.preferences().language);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_isolate_same_subject_by_cognito_issuer() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let subject = "provider|shared-subject";

    handler(
        post_confirmation_event("eu-central-1", "pool-a", subject, "ada@example.com"),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("first issuer registration failed: {error}"));
    handler(
        post_confirmation_event("eu-central-1", "pool-b", subject, "grace@example.com"),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("second issuer registration failed: {error}"));

    let first = resolve(identity("eu-central-1", "pool-a", subject))
        .await
        .unwrap_or_else(|error| panic!("first issuer did not resolve: {error}"));
    let second = resolve(identity("eu-central-1", "pool-b", subject))
        .await
        .unwrap_or_else(|error| panic!("second issuer did not resolve: {error}"));

    assert_ne!(first, second);
}

/// A password reset replays post-confirmation with the email Cognito holds now, which a provider's
/// attribute mapping or `UpdateUserAttributes` can have changed since sign-up.
#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_complete_a_password_reset_replay_after_cognito_changed_the_email() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );
    let subject = "provider|replayed-subject";
    let cognito_identity = identity("eu-central-1", "pool-a", subject);

    handler(
        post_confirmation_event("eu-central-1", "pool-a", subject, "ada@example.com"),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("initial registration failed: {error}"));
    let original_user_id = resolve(cognito_identity.clone())
        .await
        .unwrap_or_else(|error| panic!("initial identity did not resolve: {error}"));
    for changed_email in ["grace@example.com", "dörte@example.com"] {
        handler(
            post_confirmation_event_with_signup_attributes(SignupEventFixture {
                username: "provider-username",
                region: "eu-central-1",
                user_pool_id: "pool-a",
                subject,
                email: changed_email,
                trigger_source: "PostConfirmation_ConfirmForgotPassword",
                email_verified: Some("true"),
                marketing_consent: None,
            }),
            &service,
        )
        .await
        .unwrap_or_else(|error| {
            panic!("password reset replay failed for {changed_email}: {error}")
        });
    }

    assert_eq!(
        original_user_id,
        resolve(cognito_identity)
            .await
            .unwrap_or_else(|error| panic!("identity changed after replay: {error}"))
    );
    let emails = sqlx::query_scalar::<_, String>("SELECT email FROM users")
        .fetch_all(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read users after replay: {error}"));
    assert_eq!(vec!["ada@example.com"], emails);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_reject_new_identity_for_existing_email_without_orphan_binding() {
    let pool = get_postgres_client().await;
    let service = RegisterCognitoUserHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxUserRepositoryFactory::new(),
        SqlxUserCognitoIdentityRegistryFactory::new(),
        SqlxMarketingConsentIntentRepository::new(),
    );

    handler(
        post_confirmation_event(
            "eu-central-1",
            "pool-a",
            "provider|first-subject",
            "ada@example.com",
        ),
        &service,
    )
    .await
    .unwrap_or_else(|error| panic!("initial registration failed: {error}"));
    let conflicting_identity = identity("eu-central-1", "pool-a", "provider|second-subject");
    let conflict = handler(
        post_confirmation_event(
            "eu-central-1",
            "pool-a",
            "provider|second-subject",
            "ada@example.com",
        ),
        &service,
    )
    .await;

    assert!(conflict.is_err());
    assert!(matches!(
        resolve(conflicting_identity).await,
        Err(ResolveCognitoUserError::NotFound)
    ));
    let (users, identities) = sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM user_cognito_identities)",
    )
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to count rows after conflict: {error}"));
    assert_eq!((1, 1), (users, identities));
}

fn identity(region: &str, user_pool_id: &str, subject: &str) -> CognitoIdentity {
    CognitoIdentity {
        issuer: CognitoIssuer::try_from(format!(
            "https://cognito-idp.{region}.amazonaws.com/{user_pool_id}"
        ))
        .unwrap_or_else(|error| panic!("invalid test issuer: {error}")),
        subject: CognitoSubject::try_from(subject)
            .unwrap_or_else(|error| panic!("invalid test subject: {error}")),
    }
}

async fn resolve(identity: CognitoIdentity) -> Result<UserId, ResolveCognitoUserError> {
    ResolveCognitoUserHandler::new(SqlxCognitoUserIdentityReader::new(
        get_postgres_client().await,
    ))
    .execute(ResolveCognitoUserRequest { identity })
    .await
    .map(|result| result.user_id)
}

fn post_confirmation_event(
    region: &str,
    user_pool_id: &str,
    subject: &str,
    email: &str,
) -> ForwardedEvent {
    post_confirmation_event_with_username("provider-username", region, user_pool_id, subject, email)
}

#[derive(Default)]
struct ProfileAttributes<'a> {
    given_name: Option<&'a str>,
    family_name: Option<&'a str>,
    locale: Option<&'a str>,
}

struct SignupEventFixture<'a> {
    username: &'a str,
    region: &'a str,
    user_pool_id: &'a str,
    subject: &'a str,
    email: &'a str,
    trigger_source: &'a str,
    email_verified: Option<&'a str>,
    marketing_consent: Option<&'a str>,
}

fn post_confirmation_event_with_username(
    username: &str,
    region: &str,
    user_pool_id: &str,
    subject: &str,
    email: &str,
) -> ForwardedEvent {
    post_confirmation_event_with_username_and_profile(
        username,
        region,
        user_pool_id,
        subject,
        email,
        ProfileAttributes::default(),
    )
}

fn post_confirmation_event_with_profile(
    region: &str,
    user_pool_id: &str,
    subject: &str,
    email: &str,
    given_name: Option<&str>,
    family_name: Option<&str>,
    locale: Option<&str>,
) -> ForwardedEvent {
    post_confirmation_event_with_username_and_profile(
        "provider-username",
        region,
        user_pool_id,
        subject,
        email,
        ProfileAttributes {
            given_name,
            family_name,
            locale,
        },
    )
}

fn post_confirmation_event_with_username_and_profile(
    username: &str,
    region: &str,
    user_pool_id: &str,
    subject: &str,
    email: &str,
    profile: ProfileAttributes<'_>,
) -> ForwardedEvent {
    let mut user_attributes = serde_json::json!({ "sub": subject, "email": email });
    for (attribute, value) in [
        ("given_name", profile.given_name),
        ("family_name", profile.family_name),
        ("locale", profile.locale),
    ] {
        if let Some(value) = value {
            user_attributes[attribute] = serde_json::json!(value);
        }
    }
    let payload = serde_json::from_value(serde_json::json!({
        "version": "1",
        "triggerSource": "PostConfirmation_ConfirmSignUp",
        "region": region,
        "userPoolId": user_pool_id,
        "userName": username,
        "callerContext": {},
        "request": {
            "userAttributes": user_attributes,
            "clientMetadata": {}
        },
        "response": {}
    }))
    .unwrap_or_else(|error| panic!("invalid test Cognito event: {error}"));
    ForwardedEvent { payload }
}

fn post_confirmation_event_with_signup_attributes(
    fixture: SignupEventFixture<'_>,
) -> ForwardedEvent {
    let mut user_attributes = serde_json::json!({
        "sub": fixture.subject,
        "email": fixture.email
    });
    for (attribute, value) in [
        ("email_verified", fixture.email_verified),
        ("custom:marketing_consent", fixture.marketing_consent),
    ] {
        if let Some(value) = value {
            user_attributes[attribute] = serde_json::json!(value);
        }
    }
    let payload = serde_json::from_value(serde_json::json!({
        "version": "1",
        "triggerSource": fixture.trigger_source,
        "region": fixture.region,
        "userPoolId": fixture.user_pool_id,
        "userName": fixture.username,
        "callerContext": {},
        "request": {
            "userAttributes": user_attributes,
            "clientMetadata": {}
        },
        "response": {}
    }))
    .unwrap_or_else(|error| panic!("invalid test Cognito event: {error}"));
    ForwardedEvent { payload }
}

async fn begin(unit_of_work: &SqlxUnitOfWork) -> SqlxTransaction {
    unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin transaction: {error}"))
}

async fn commit(tx: SqlxTransaction) {
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit transaction: {error}"));
}
