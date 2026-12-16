use ::application::transaction::{Transaction, UnitOfWork};
use ::platform_postgres::SqlxUnitOfWork;
use ::user_core::user_id::UserId;
use localization::Language;
use money::Currency;
use serde_email::Email;
use std::collections::HashSet;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{Duration, OffsetDateTime};
use user_core::access_token::{
    AccessToken, AccessTokenId, AccessTokenName, AccessTokenOrigin, NewAccessToken, OAuthClientId,
    OAuthConnectionId, RawAccessToken, Scope,
};
use user_core::first_name::FirstName;
use user_core::last_name::LastName;
use user_core::measurement_unit::MeasurementUnit;
use user_core::role::UserRole;
use user_core::tier::UserTier;
use user_core::user::{NewUser, User, UserAccount, UserPreferences, UserProfile};
use user_postgres::{
    SqlxAccessTokenAuthenticationReader, SqlxAccessTokenDetailsReader, SqlxAccessTokenListReader,
    SqlxAccessTokenRepositoryFactory, SqlxUserRepositoryFactory,
};
use user_service::ports::{
    AccessTokenAuthenticationReader, AccessTokenDetailsReader, AccessTokenListEntry,
    AccessTokenListReader, AccessTokenRepository, AccessTokenRepositoryError,
    AccessTokenRepositoryFactory, ListedOAuthConnection, OAuthTokenHolder,
    RegisteredOAuthClientDisplay, UserRepository, UserRepositoryFactory,
};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_insert_find_by_id_find_by_hash_and_update_access_token_in_postgres() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let user = sample_user("access-token-repository");
    let raw = RawAccessToken::new();
    let mut token = sample_access_token(
        user.id(),
        raw.clone(),
        "repository token",
        HashSet::from([
            Scope::UsersRead,
            Scope::AuctionsWrite,
            Scope::ListingSourcesRead,
            Scope::PartiesRead,
            Scope::PartiesWrite,
            Scope::PartnershipApplicationsRead,
            Scope::PartnershipApplicationsWrite,
            Scope::PartnershipsRead,
            Scope::PartnershipsWrite,
            Scope::AdminOverviewRead,
            Scope::ContentNoticesRead,
            Scope::ContentNoticesWrite,
            Scope::SearchFiltersRead,
            Scope::NotificationsRead,
            Scope::NotificationsWrite,
        ]),
        None,
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    let inserted = insert_token(&tokens, &mut tx, &token).await;
    let loaded_by_id = find_token_by_id(&tokens, &mut tx, user.id(), token.id()).await;
    let loaded_by_hash = find_token_by_hash(&tokens, &mut tx, token.hashed_token()).await;

    assert_access_token_state(&token, &inserted.value);
    assert_access_token_state(&token, &loaded_by_id.value);
    assert_access_token_state(&token, &loaded_by_hash.value);
    assert!(raw.check(loaded_by_hash.value.hashed_token()));

    assert!(token.change_name(AccessTokenName::from("renamed repository token")));
    assert!(token.replace_scopes(HashSet::from([Scope::UsersRead, Scope::AccessTokensWrite,])));
    assert!(token.change_expires(Some(OffsetDateTime::UNIX_EPOCH + Duration::days(20_000))));
    let updated = match tokens
        .in_transaction(&mut tx)
        .update(&token, loaded_by_id.version)
        .await
    {
        Ok(updated) => updated,
        Err(error) => panic!("failed to update access token: {error}"),
    };
    commit(tx).await;

    assert_access_token_state(&token, &updated.value);
    assert!(updated.version.into_inner() > loaded_by_id.version.into_inner());
}

fn assert_access_token_state(expected: &AccessToken, actual: &AccessToken) {
    assert_eq!(expected.id(), actual.id());
    assert_eq!(expected.user_id(), actual.user_id());
    assert_eq!(expected.name(), actual.name());
    assert_eq!(expected.scopes(), actual.scopes());
    assert_eq!(expected.origin(), actual.origin());
    assert_eq!(expected.expires(), actual.expires());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_reject_stale_access_token_update() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let user = sample_user("access-token-stale");
    let token = sample_access_token(
        user.id(),
        RawAccessToken::new(),
        "stale token",
        HashSet::from([Scope::UsersRead]),
        None,
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    insert_token(&tokens, &mut tx, &token).await;
    commit(tx).await;

    let mut tx = begin(&unit_of_work).await;
    let loaded = find_token_by_id(&tokens, &mut tx, user.id(), token.id()).await;
    commit(tx).await;

    let mut updated = loaded.value.clone();
    assert!(updated.change_name(AccessTokenName::from("fresh token name")));
    let mut tx = begin(&unit_of_work).await;
    let persisted = match tokens
        .in_transaction(&mut tx)
        .update(&updated, loaded.version)
        .await
    {
        Ok(updated) => updated,
        Err(error) => panic!("failed to apply first access token update: {error}"),
    };
    commit(tx).await;

    let mut stale_tx = begin(&unit_of_work).await;
    let stale = tokens
        .in_transaction(&mut stale_tx)
        .update(&updated, loaded.version)
        .await;
    drop(stale_tx);

    assert!(matches!(
        stale,
        Err(AccessTokenRepositoryError::ConcurrencyConflict)
    ));
    assert!(persisted.version.into_inner() > loaded.version.into_inner());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_delete_access_token_and_report_missing_token() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let user = sample_user("access-token-delete");
    let token = sample_access_token(
        user.id(),
        RawAccessToken::new(),
        "delete token",
        HashSet::from([Scope::AccessTokensWrite]),
        None,
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    insert_token(&tokens, &mut tx, &token).await;
    let deleted = match tokens
        .in_transaction(&mut tx)
        .delete_by_id(user.id(), token.id())
        .await
    {
        Ok(deleted) => deleted,
        Err(error) => panic!("failed to delete access token: {error}"),
    };
    let missing = tokens
        .in_transaction(&mut tx)
        .find_by_id(user.id(), token.id())
        .await;
    let missing_delete = tokens
        .in_transaction(&mut tx)
        .delete_by_id(user.id(), AccessTokenId::new())
        .await;
    commit(tx).await;

    assert!(deleted);
    assert!(matches!(missing, Ok(None)));
    assert!(matches!(missing_delete, Ok(false)));
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_delete_all_access_tokens_for_target_user_without_touching_other_users() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let target = sample_user("access-token-bulk-target");
    let unrelated = sample_user("access-token-bulk-unrelated");
    let first_target_token = sample_access_token(
        target.id(),
        RawAccessToken::new(),
        "first bulk token",
        HashSet::from([Scope::UsersRead]),
        None,
    );
    let second_target_token = sample_access_token(
        target.id(),
        RawAccessToken::new(),
        "second bulk token",
        HashSet::from([Scope::AccessTokensRead]),
        None,
    );
    let unrelated_token = sample_access_token(
        unrelated.id(),
        RawAccessToken::new(),
        "unrelated bulk token",
        HashSet::from([Scope::UsersRead]),
        None,
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &target).await;
    insert_user(&users, &mut tx, &unrelated).await;
    insert_token(&tokens, &mut tx, &first_target_token).await;
    insert_token(&tokens, &mut tx, &second_target_token).await;
    insert_token(&tokens, &mut tx, &unrelated_token).await;
    commit(tx).await;
    for user in [&target, &unrelated] {
        sqlx::query(
            "INSERT INTO oauth_connections \
                (connection_id, user_id, client_id, client_name, scopes, created, last_used) \
             VALUES ($1, $2, 'https://agent.example/client.json', 'Agent', '{}', now(), now())",
        )
        .bind(OAuthConnectionId::new().into_uuid())
        .bind(user.id().into_uuid())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO oauth_authorization_codes \
                (authorization_code, metadata_document_client_id, user_id, redirect_uri, \
                 code_challenge, code_challenge_method, expires_at) \
             VALUES ($1, 'https://agent.example/client.json', $2, \
                     'http://127.0.0.1/callback', 'challenge', 'S256', \
                     now() + interval '1 minute')",
        )
        .bind(format!("pending-code-{}", user.id()))
        .bind(user.id().into_uuid())
        .execute(&pool)
        .await
        .unwrap();
    }

    let mut tx = begin(&unit_of_work).await;
    let deleted = match tokens
        .in_transaction(&mut tx)
        .delete_by_user_id(target.id())
        .await
    {
        Ok(deleted) => deleted,
        Err(error) => panic!("failed to bulk delete access tokens: {error}"),
    };
    let first_target_remaining = tokens
        .in_transaction(&mut tx)
        .find_by_id(target.id(), first_target_token.id())
        .await;
    let second_target_remaining = tokens
        .in_transaction(&mut tx)
        .find_by_id(target.id(), second_target_token.id())
        .await;
    let unrelated_remaining = tokens
        .in_transaction(&mut tx)
        .find_by_id(unrelated.id(), unrelated_token.id())
        .await;
    commit(tx).await;

    assert_eq!(2, deleted);
    let connected_users: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT user_id FROM oauth_connections")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        vec![unrelated.id().into_uuid()],
        connected_users,
        "revoking all of a user's tokens also ends the user's connections"
    );
    let approving_users: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT user_id FROM oauth_authorization_codes")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        vec![unrelated.id().into_uuid()],
        approving_users,
        "revoking all of a user's tokens also withdraws approvals not yet exchanged"
    );
    assert!(matches!(first_target_remaining, Ok(None)));
    assert!(matches!(second_target_remaining, Ok(None)));
    assert!(matches!(unrelated_remaining, Ok(Some(_))));

    let mut retry_tx = begin(&unit_of_work).await;
    let retried = match tokens
        .in_transaction(&mut retry_tx)
        .delete_by_user_id(target.id())
        .await
    {
        Ok(deleted) => deleted,
        Err(error) => panic!("failed to retry bulk delete of access tokens: {error}"),
    };
    commit(retry_tx).await;

    assert_eq!(0, retried);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_rollback_access_token_insert_when_transaction_drops() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool);
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let user = sample_user("access-token-rollback");
    let token = sample_access_token(
        user.id(),
        RawAccessToken::new(),
        "rollback token",
        HashSet::from([Scope::UsersRead]),
        None,
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    commit(tx).await;

    let mut tx = begin(&unit_of_work).await;
    insert_token(&tokens, &mut tx, &token).await;
    drop(tx);

    let mut tx = begin(&unit_of_work).await;
    let missing = tokens
        .in_transaction(&mut tx)
        .find_by_id(user.id(), token.id())
        .await;
    commit(tx).await;

    assert!(matches!(missing, Ok(None)));
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_read_access_token_details_list_and_authentication_deterministically() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let details = SqlxAccessTokenDetailsReader::new(pool.clone());
    let list = SqlxAccessTokenListReader::new(pool.clone());
    let authentication = SqlxAccessTokenAuthenticationReader::new(pool);
    let user = sample_user("access-token-readers");
    let first_raw = RawAccessToken::new();
    let first = sample_access_token(
        user.id(),
        first_raw.clone(),
        "first reader token",
        HashSet::from([Scope::UsersRead]),
        None,
    );
    let second = sample_access_token(
        user.id(),
        RawAccessToken::new(),
        "second reader token",
        HashSet::from([Scope::AccessTokensRead]),
        Some(OffsetDateTime::now_utc() + Duration::hours(2)),
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    insert_token(&tokens, &mut tx, &first).await;
    insert_token(&tokens, &mut tx, &second).await;
    commit(tx).await;

    let detail = match details.find_by_id(user.id(), first.id()).await {
        Ok(Some(detail)) => detail,
        Ok(None) => panic!("missing access token details"),
        Err(error) => panic!("failed to read access token details: {error}"),
    };
    let missing_detail = details.find_by_id(UserId::new(), first.id()).await;
    let first_list = match list.list_for_user(user.id()).await {
        Ok(tokens) => tokens,
        Err(error) => panic!("failed to list access tokens: {error}"),
    };
    let second_list = match list.list_for_user(user.id()).await {
        Ok(tokens) => tokens,
        Err(error) => panic!("failed to list access tokens again: {error}"),
    };
    let authenticated = match authentication
        .find_authentication_by_hashed_token(first.hashed_token())
        .await
    {
        Ok(Some(authentication)) => authentication,
        Ok(None) => panic!("missing access token authentication"),
        Err(error) => panic!("failed to read access token authentication: {error}"),
    };
    let missing_authentication = authentication
        .find_authentication_by_hashed_token(&RawAccessToken::new().into())
        .await;

    assert_eq!(user.id(), detail.user_id);
    assert_eq!(first.id(), detail.access_token_id);
    assert_eq!(first.name(), &detail.name);
    assert_eq!(first.scopes(), &detail.scopes);
    assert_eq!(first.origin(), &detail.origin);
    assert_eq!(first.expires(), detail.expires);
    assert!(matches!(missing_detail, Ok(None)));
    let mut expected_ids = vec![first.id(), second.id()];
    expected_ids.sort();
    assert_eq!(
        expected_ids,
        first_list
            .iter()
            .map(|entry| match entry {
                AccessTokenListEntry::AccessToken(listed) => listed.token.access_token_id,
                AccessTokenListEntry::Connection(_) => panic!("unexpected connection entry"),
            })
            .collect::<Vec<_>>()
    );
    assert_eq!(first_list, second_list);
    assert_eq!(first.id(), authenticated.access_token_id);
    assert_eq!(user.id(), authenticated.user_id);
    assert_eq!(first.scopes(), &authenticated.scopes);
    assert_eq!(first.origin(), &authenticated.origin);
    assert_eq!(first.expires(), authenticated.expires);
    assert!(matches!(missing_authentication, Ok(None)));
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_round_trip_a_metadata_document_client_origin_and_list_it_as_its_connection() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let user = sample_user("metadata-document-origin");
    let client_id = "https://agent.example/oauth/client.json";
    let connection_id = OAuthConnectionId::new();
    let origin = AccessTokenOrigin::OAuthMetadataDocument {
        client_id: client_id.parse().unwrap(),
        connection_id,
    };
    let token = AccessToken::create(NewAccessToken {
        origin: origin.clone(),
        // PostgreSQL keeps microseconds.
        ..sample_new_access_token(
            user.id(),
            RawAccessToken::new(),
            Some(
                OffsetDateTime::from_unix_timestamp(
                    OffsetDateTime::now_utc().unix_timestamp() + 3_600,
                )
                .unwrap(),
            ),
        )
    });

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    commit(tx).await;
    let connected = OffsetDateTime::from_unix_timestamp(1_790_000_000).unwrap();
    sqlx::query(
        "INSERT INTO oauth_connections \
            (connection_id, user_id, client_id, client_name, scopes, created, last_used) \
         VALUES ($1, $2, $3, 'Agent', ARRAY['users:read', 'watchlist:read'], $4, $5)",
    )
    .bind(connection_id.into_uuid())
    .bind(user.id().into_uuid())
    .bind(client_id)
    .bind(connected)
    .bind(connected + Duration::hours(2))
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = begin(&unit_of_work).await;
    insert_token(&tokens, &mut tx, &token).await;
    commit(tx).await;

    let mut tx = begin(&unit_of_work).await;
    let found = find_token_by_id(&tokens, &mut tx, user.id(), token.id()).await;
    commit(tx).await;
    assert_access_token_state(&token, &found.value);
    let detail = SqlxAccessTokenDetailsReader::new(pool.clone())
        .find_by_id(user.id(), token.id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin, detail.origin);
    let authenticated = SqlxAccessTokenAuthenticationReader::new(pool.clone())
        .find_authentication_by_hashed_token(token.hashed_token())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin, authenticated.origin);
    // The listing shows the connection, not its rotating tokens.
    let listed = SqlxAccessTokenListReader::new(pool.clone())
        .list_for_user(user.id())
        .await
        .unwrap();
    assert_eq!(
        vec![AccessTokenListEntry::Connection(ListedOAuthConnection {
            connection_id,
            user_id: user.id(),
            client_id: client_id.parse().unwrap(),
            client_name: "Agent".to_owned(),
            scopes: HashSet::from([Scope::UsersRead, Scope::WatchlistRead]),
            created: connected,
            last_used: connected + Duration::hours(2),
        })],
        listed
    );

    for statement in [
        "UPDATE access_tokens SET oauth_metadata_document_client_id = NULL \
         WHERE access_token_id = $1",
        "UPDATE access_tokens SET oauth_connection_id = NULL WHERE access_token_id = $1",
        "UPDATE access_tokens SET oauth_metadata_document_client_id = \
         'https://other.example/client.json' WHERE access_token_id = $1",
    ] {
        let invalid = sqlx::query(statement)
            .bind(token.id().into_uuid())
            .execute(&pool)
            .await
            .expect_err("a metadata document origin must record its client and connection");
        assert!(
            matches!(
                invalid
                    .as_database_error()
                    .and_then(|error| error.code())
                    .as_deref(),
                Some("23514" | "23503")
            ),
            "{statement}: {invalid}"
        );
    }

    sqlx::query("DELETE FROM oauth_connections WHERE connection_id = $1")
        .bind(connection_id.into_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = begin(&unit_of_work).await;
    let revoked = tokens
        .in_transaction(&mut tx)
        .find_by_id(user.id(), token.id())
        .await
        .unwrap();
    commit(tx).await;
    assert!(revoked.is_none(), "ending a connection revokes its tokens");
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_list_registered_client_tokens_with_their_client_and_revoke_them_by_holder() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let user = sample_user("registered-client-holder");
    let client_id = OAuthClientId::new();
    sqlx::query(
        "INSERT INTO oauth_clients (client_id, client_secret_short_token, \
            client_secret_long_token_hash, name, redirect_uris, tos_uri, policy_uri, client_uri, \
            logo_uri, scopes) \
         VALUES ($1, 'short', 'hash', 'Shop Connector', ARRAY['https://shop.example/callback'], \
            'https://shop.example/tos', 'https://shop.example/privacy', \
            'https://shop.example/home', 'https://shop.example/logo.png', \
            ARRAY['users:read'])",
    )
    .bind(client_id.into_uuid())
    .execute(&pool)
    .await
    .unwrap();
    let oauth = |name: &str| {
        AccessToken::create(NewAccessToken {
            name: AccessTokenName::from(name),
            origin: AccessTokenOrigin::OAuth { client_id },
            ..sample_new_access_token(user.id(), RawAccessToken::new(), None)
        })
    };
    let first = oauth("first sign-in");
    let second = oauth("second sign-in");
    let personal = sample_access_token(
        user.id(),
        RawAccessToken::new(),
        "personal token",
        HashSet::from([Scope::UsersRead]),
        None,
    );
    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    for token in [&first, &second, &personal] {
        insert_token(&tokens, &mut tx, token).await;
    }
    commit(tx).await;

    let listed = SqlxAccessTokenListReader::new(pool.clone())
        .list_for_user(user.id())
        .await
        .unwrap();
    let clients = listed
        .into_iter()
        .map(|entry| match entry {
            AccessTokenListEntry::AccessToken(listed) => (listed.token.name, listed.client),
            AccessTokenListEntry::Connection(_) => panic!("unexpected connection entry"),
        })
        .collect::<Vec<_>>();
    let shop = Some(RegisteredOAuthClientDisplay {
        name: "Shop Connector".to_owned(),
        // Only the client URI's host is shown.
        host: "shop.example".to_owned(),
    });
    assert_eq!(3, clients.len());
    assert!(clients.contains(&(AccessTokenName::from("first sign-in"), shop.clone())));
    assert!(clients.contains(&(AccessTokenName::from("second sign-in"), shop)));
    assert!(clients.contains(&(AccessTokenName::from("personal token"), None)));

    let mut tx = begin(&unit_of_work).await;
    let revoked = tokens
        .in_transaction(&mut tx)
        .delete_by_oauth_holder(user.id(), OAuthTokenHolder::RegisteredClient(client_id))
        .await
        .unwrap();
    let kept = tokens
        .in_transaction(&mut tx)
        .find_by_id(user.id(), personal.id())
        .await
        .unwrap();
    commit(tx).await;
    assert_eq!(2, revoked);
    assert!(kept.is_some());
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_not_authenticate_access_token_for_suspended_user() {
    let pool = get_postgres_client().await;
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let users = SqlxUserRepositoryFactory::new();
    let tokens = SqlxAccessTokenRepositoryFactory::new();
    let authentication = SqlxAccessTokenAuthenticationReader::new(pool.clone());
    let user = sample_user("access-token-suspended-user");
    let token = sample_access_token(
        user.id(),
        RawAccessToken::new(),
        "suspended user token",
        HashSet::from([Scope::UsersRead]),
        None,
    );

    let mut tx = begin(&unit_of_work).await;
    insert_user(&users, &mut tx, &user).await;
    insert_token(&tokens, &mut tx, &token).await;
    commit(tx).await;

    let active = authentication
        .find_authentication_by_hashed_token(token.hashed_token())
        .await;
    if let Err(error) = sqlx::query("UPDATE users SET suspended = true WHERE user_id = $1")
        .bind(user.id().into_uuid())
        .execute(&pool)
        .await
    {
        panic!("failed to suspend token user: {error}");
    }
    let suspended = authentication
        .find_authentication_by_hashed_token(token.hashed_token())
        .await;

    assert!(matches!(active, Ok(Some(_))));
    assert!(matches!(suspended, Ok(None)));
}

fn sample_new_access_token(
    user_id: UserId,
    raw: RawAccessToken,
    expires: Option<OffsetDateTime>,
) -> NewAccessToken {
    NewAccessToken {
        id: AccessTokenId::new(),
        hashed_token: raw.into(),
        user_id,
        name: AccessTokenName::from("agent token"),
        scopes: HashSet::from([Scope::UsersRead]),
        origin: AccessTokenOrigin::User,
        expires,
    }
}

fn sample_access_token(
    user_id: UserId,
    raw: RawAccessToken,
    name: &str,
    scopes: HashSet<Scope>,
    expires: Option<OffsetDateTime>,
) -> AccessToken {
    AccessToken::create(NewAccessToken {
        id: AccessTokenId::new(),
        hashed_token: raw.into(),
        user_id,
        name: AccessTokenName::from(name),
        scopes,
        origin: AccessTokenOrigin::User,
        expires,
    })
}

fn sample_user(slug: &str) -> User {
    match User::create(NewUser {
        id: UserId::new(),
        email: email(&format!("{slug}@example.com")),
        profile: UserProfile {
            first_name: Some(FirstName::from("Ada")),
            last_name: Some(LastName::from("Lovelace")),
        },
        preferences: UserPreferences {
            language: Some(Language::En),
            currency: Some(Currency::Gbp),
            measurement_unit: Some(MeasurementUnit::Imperial),
            show_unassessed_or_sensitive_content: true,
        },
        account: UserAccount {
            tier: UserTier::Pro,
            role: UserRole::User,
            stripe_customer_id: None,
        },
    }) {
        Ok(user) => user,
        Err(error) => panic!("failed to create user: {error}"),
    }
}

async fn insert_user(
    users: &SqlxUserRepositoryFactory,
    tx: &mut ::platform_postgres::SqlxTransaction,
    user: &User,
) {
    if let Err(error) = users.in_transaction(tx).insert(user).await {
        panic!("failed to seed user through repository: {error}");
    }
}

async fn insert_token(
    tokens: &SqlxAccessTokenRepositoryFactory,
    tx: &mut ::platform_postgres::SqlxTransaction,
    token: &AccessToken,
) -> user_service::ports::VersionedAccessToken {
    match tokens.in_transaction(tx).insert(token).await {
        Ok(token) => token,
        Err(error) => panic!("failed to insert access token: {error}"),
    }
}

async fn find_token_by_id(
    tokens: &SqlxAccessTokenRepositoryFactory,
    tx: &mut ::platform_postgres::SqlxTransaction,
    user_id: UserId,
    access_token_id: AccessTokenId,
) -> user_service::ports::VersionedAccessToken {
    match tokens
        .in_transaction(tx)
        .find_by_id(user_id, access_token_id)
        .await
    {
        Ok(Some(token)) => token,
        Ok(None) => panic!("missing access token by id"),
        Err(error) => panic!("failed to find access token by id: {error}"),
    }
}

async fn find_token_by_hash(
    tokens: &SqlxAccessTokenRepositoryFactory,
    tx: &mut ::platform_postgres::SqlxTransaction,
    hashed_token: &user_core::access_token::HashedRawAccessToken,
) -> user_service::ports::VersionedAccessToken {
    match tokens
        .in_transaction(tx)
        .find_by_hashed_token(hashed_token)
        .await
    {
        Ok(Some(token)) => token,
        Ok(None) => panic!("missing access token by hash"),
        Err(error) => panic!("failed to find access token by hash: {error}"),
    }
}

fn email(value: &str) -> Email {
    match Email::try_from(value) {
        Ok(email) => email,
        Err(error) => panic!("invalid test email: {error}"),
    }
}

async fn begin(unit_of_work: &SqlxUnitOfWork) -> ::platform_postgres::SqlxTransaction {
    match unit_of_work.begin().await {
        Ok(tx) => tx,
        Err(error) => panic!("failed to begin transaction: {error}"),
    }
}

async fn commit(tx: ::platform_postgres::SqlxTransaction) {
    if let Err(error) = tx.commit().await {
        panic!("failed to commit transaction: {error}");
    }
}
