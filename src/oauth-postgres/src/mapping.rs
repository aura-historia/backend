use crate::rows::{
    AuthorizationCodeRow, OAuthClientRow, OAuthClientViewRow, OAuthConnectionRow,
    RefreshTokenFamilyRow, ThirdPartyExchangeCodeRow,
};
use credential_core::metadata_document_client_id::{
    InvalidMetadataDocumentClientId, MetadataDocumentClientId,
};
use credential_core::oauth_client_id::OAuthClientId;
use credential_core::oauth_connection_id::OAuthConnectionId;
use credential_core::scope::Scope;
use oauth_core::authorization_code::{
    AuthorizationCode, CodeChallengeMethod, OAuthAuthorizationCode, OAuthCodeChallenge,
    RehydratedAuthorizationCodeState,
};
use oauth_core::client::{
    InvalidOAuthRedirectUris, OAuthClient, OAuthClientName, OAuthRedirectUris,
    RehydratedOAuthClientState,
};
use oauth_core::client_identifier::OAuthClientIdentifier;
use oauth_core::connection::{OAuthConnection, RehydratedOAuthConnectionState};
use oauth_core::refresh_token::{
    HashedRawRefreshToken, IssuedRefreshToken, PresentedRefreshToken, RefreshTokenFamily,
    RefreshTokenFamilyId, RehydratedRefreshTokenFamilyState,
};
use oauth_core::resource::{AuraResource, InvalidResource};
use oauth_core::third_party_exchange_code::{
    RehydratedThirdPartyExchangeCodeGrantState, ThirdPartyExchangeCode, ThirdPartyExchangeCodeGrant,
};
use oauth_service::ports::{OAuthClientStorageVersion, PersistedOAuthClient, VersionedOAuthClient};
use std::collections::HashSet;
use user_core::access_token::{AccessTokenId, HashedRawOAuthClientSecret, RawAccessToken};
use user_core::user_id::UserId;

pub(crate) const OAUTH_CLIENT_COLUMNS: &str = "\
    client_id, client_secret_short_token AS secret_short, \
    client_secret_long_token_hash AS secret_hash, name, redirect_uris, tos_uri, policy_uri, \
    client_uri, logo_uri, scopes, version, created, updated";
pub(crate) const OAUTH_CLIENT_VIEW_COLUMNS: &str = "\
    client_id, name, redirect_uris, tos_uri, policy_uri, client_uri, logo_uri, scopes, created, \
    updated";
pub(crate) const AUTHORIZATION_CODE_COLUMNS: &str = "\
    authorization_code AS code, client_id, metadata_document_client_id, user_id, redirect_uri, \
    scopes, code_challenge, code_challenge_method, resource, issues_refresh_token, \
    expires_at AS expires";
pub(crate) const OAUTH_CONNECTION_COLUMNS: &str = "\
    connection_id, user_id, client_id, client_name, scopes, created, last_used";
pub(crate) const THIRD_PARTY_EXCHANGE_CODE_COLUMNS: &str = "\
    third_party_exchange_code AS code, access_token_id, access_token, \
    access_token_expires_at AS access_token_expires, scopes, expires_at AS expires";

#[allow(clippy::enum_variant_names)]
#[derive(Debug, thiserror::Error)]
pub(crate) enum OAuthRowMappingError {
    #[error("persisted OAuth URL is invalid")]
    InvalidUrl(#[source] url::ParseError),
    #[error("persisted OAuth redirect URI set is invalid")]
    InvalidRedirectUris(#[source] InvalidOAuthRedirectUris),
    #[error("persisted OAuth resource is invalid")]
    InvalidResource(#[source] InvalidResource),
    #[error("persisted OAuth scope is invalid: {0}")]
    InvalidScope(String),
    #[error("persisted OAuth code challenge method is invalid: {0}")]
    InvalidCodeChallengeMethod(String),
    #[error("persisted OAuth access token is invalid")]
    InvalidAccessToken(#[source] user_core::access_token::InvalidRawTokenError),
    #[error("persisted OAuth client identifier is invalid")]
    InvalidOAuthClientId(#[source] domain_primitives::object_id::ObjectIdError),
    #[error("persisted metadata document client identifier is invalid")]
    InvalidMetadataDocumentClientId(#[source] InvalidMetadataDocumentClientId),
    #[error("persisted authorization code must name exactly one client")]
    AmbiguousAuthorizationCodeClient,
    #[error("persisted user identifier is invalid")]
    InvalidUserId(#[source] domain_primitives::object_id::ObjectIdError),
    #[error("persisted access token identifier is invalid")]
    InvalidAccessTokenId(#[source] domain_primitives::object_id::ObjectIdError),
    #[error("persisted authorization code is invalid")]
    InvalidAuthorizationCode(#[source] uuid::Error),
    #[error("persisted third-party exchange code is invalid")]
    InvalidThirdPartyExchangeCode(#[source] uuid::Error),
    #[error("persisted OAuth connection identifier is invalid")]
    InvalidOAuthConnectionId(#[source] domain_primitives::object_id::ObjectIdError),
    #[error("a persisted refresh token may only belong to a metadata document client's code")]
    RegisteredClientRefreshToken,
    #[error("persisted OAuth client version is invalid")]
    InvalidVersion(#[from] domain_primitives::version::InvalidVersionError),
}

impl TryFrom<OAuthClientRow> for VersionedOAuthClient {
    type Error = OAuthRowMappingError;

    fn try_from(row: OAuthClientRow) -> Result<Self, Self::Error> {
        let version = OAuthClientStorageVersion::try_from(row.version)?;
        let client = OAuthClient::rehydrate(RehydratedOAuthClientState {
            client_id: OAuthClientId::try_from(row.client_id)
                .map_err(OAuthRowMappingError::InvalidOAuthClientId)?,
            hashed_client_secret: HashedRawOAuthClientSecret::new(
                row.secret_short,
                row.secret_hash,
            ),
            name: OAuthClientName::from(row.name),
            redirect_uris: parse_redirect_uris(row.redirect_uris)?,
            tos_uri: url::Url::parse(&row.tos_uri).map_err(OAuthRowMappingError::InvalidUrl)?,
            policy_uri: url::Url::parse(&row.policy_uri)
                .map_err(OAuthRowMappingError::InvalidUrl)?,
            client_uri: url::Url::parse(&row.client_uri)
                .map_err(OAuthRowMappingError::InvalidUrl)?,
            logo_uri: url::Url::parse(&row.logo_uri).map_err(OAuthRowMappingError::InvalidUrl)?,
            scopes: parse_scopes(row.scopes)?,
        });

        Ok(PersistedOAuthClient {
            value: client,
            version,
            created: row.created,
            updated: row.updated,
        })
    }
}

impl TryFrom<OAuthClientViewRow> for oauth_service::ports::OAuthClientView {
    type Error = OAuthRowMappingError;

    fn try_from(row: OAuthClientViewRow) -> Result<Self, Self::Error> {
        Ok(Self {
            client_id: OAuthClientId::try_from(row.client_id)
                .map_err(OAuthRowMappingError::InvalidOAuthClientId)?,
            name: OAuthClientName::from(row.name),
            redirect_uris: parse_redirect_uris(row.redirect_uris)?.into_set(),
            tos_uri: url::Url::parse(&row.tos_uri).map_err(OAuthRowMappingError::InvalidUrl)?,
            policy_uri: url::Url::parse(&row.policy_uri)
                .map_err(OAuthRowMappingError::InvalidUrl)?,
            client_uri: url::Url::parse(&row.client_uri)
                .map_err(OAuthRowMappingError::InvalidUrl)?,
            logo_uri: url::Url::parse(&row.logo_uri).map_err(OAuthRowMappingError::InvalidUrl)?,
            scopes: parse_scopes(row.scopes)?,
            created: row.created,
            updated: row.updated,
        })
    }
}

/// Exactly one client column is set; the schema enforces it and the mapping fails closed.
fn authorization_code_client(
    client_id: Option<uuid::Uuid>,
    metadata_document_client_id: Option<String>,
) -> Result<OAuthClientIdentifier, OAuthRowMappingError> {
    match (client_id, metadata_document_client_id) {
        (Some(client_id), None) => OAuthClientId::try_from(client_id)
            .map(OAuthClientIdentifier::Registered)
            .map_err(OAuthRowMappingError::InvalidOAuthClientId),
        (None, Some(client_id)) => MetadataDocumentClientId::try_from(client_id)
            .map(OAuthClientIdentifier::MetadataDocument)
            .map_err(OAuthRowMappingError::InvalidMetadataDocumentClientId),
        _ => Err(OAuthRowMappingError::AmbiguousAuthorizationCodeClient),
    }
}

impl TryFrom<AuthorizationCodeRow> for AuthorizationCode {
    type Error = OAuthRowMappingError;

    fn try_from(row: AuthorizationCodeRow) -> Result<Self, Self::Error> {
        Ok(AuthorizationCode::rehydrate(
            RehydratedAuthorizationCodeState {
                code: OAuthAuthorizationCode::try_from(row.code)
                    .map_err(OAuthRowMappingError::InvalidAuthorizationCode)?,
                client_id: authorization_code_client(
                    row.client_id,
                    row.metadata_document_client_id,
                )?,
                user_id: UserId::try_from(row.user_id)
                    .map_err(OAuthRowMappingError::InvalidUserId)?,
                redirect_uri: url::Url::parse(&row.redirect_uri)
                    .map_err(OAuthRowMappingError::InvalidUrl)?,
                scopes: parse_scopes(row.scopes)?,
                resource: row
                    .resource
                    .as_deref()
                    .map(AuraResource::try_from)
                    .transpose()
                    .map_err(OAuthRowMappingError::InvalidResource)?,
                code_challenge: OAuthCodeChallenge::from(row.code_challenge),
                code_challenge_method: parse_code_challenge_method(&row.code_challenge_method)?,
                issues_refresh_token: row.issues_refresh_token,
                expires: row.expires,
            },
        ))
        .and_then(|code| {
            if code.issues_refresh_token()
                && matches!(code.client_id(), OAuthClientIdentifier::Registered(_))
            {
                Err(OAuthRowMappingError::RegisteredClientRefreshToken)
            } else {
                Ok(code)
            }
        })
    }
}

impl TryFrom<OAuthConnectionRow> for OAuthConnection {
    type Error = OAuthRowMappingError;

    fn try_from(row: OAuthConnectionRow) -> Result<Self, Self::Error> {
        Ok(OAuthConnection::rehydrate(RehydratedOAuthConnectionState {
            id: OAuthConnectionId::try_from(row.connection_id)
                .map_err(OAuthRowMappingError::InvalidOAuthConnectionId)?,
            user_id: UserId::try_from(row.user_id).map_err(OAuthRowMappingError::InvalidUserId)?,
            client_id: MetadataDocumentClientId::try_from(row.client_id)
                .map_err(OAuthRowMappingError::InvalidMetadataDocumentClientId)?,
            client_name: OAuthClientName::from(row.client_name),
            scopes: parse_scopes(row.scopes)?,
            created: row.created,
            last_used: row.last_used,
        }))
    }
}

impl TryFrom<RefreshTokenFamilyRow> for (RefreshTokenFamily, PresentedRefreshToken) {
    type Error = OAuthRowMappingError;

    fn try_from(row: RefreshTokenFamilyRow) -> Result<Self, Self::Error> {
        let family = RefreshTokenFamily::rehydrate(RehydratedRefreshTokenFamilyState {
            id: RefreshTokenFamilyId::from(row.family_id),
            connection_id: OAuthConnectionId::try_from(row.connection_id)
                .map_err(OAuthRowMappingError::InvalidOAuthConnectionId)?,
            scopes: parse_scopes(row.scopes)?,
            resource: AuraResource::try_from(row.resource.as_str())
                .map_err(OAuthRowMappingError::InvalidResource)?,
            created: row.created,
            absolute_expires: row.absolute_expires_at,
            current: IssuedRefreshToken {
                hashed_token: HashedRawRefreshToken::new(
                    row.current_token_short,
                    row.current_token_hash,
                ),
                issued: row.current_issued,
                expires: row.expires_at,
            },
        });
        let presented = match row.presented_replaced_at {
            Some(at) => PresentedRefreshToken::Replaced { at },
            None => PresentedRefreshToken::Current,
        };
        Ok((family, presented))
    }
}

impl TryFrom<ThirdPartyExchangeCodeRow> for ThirdPartyExchangeCodeGrant {
    type Error = OAuthRowMappingError;

    fn try_from(row: ThirdPartyExchangeCodeRow) -> Result<Self, Self::Error> {
        Ok(ThirdPartyExchangeCodeGrant::rehydrate(
            RehydratedThirdPartyExchangeCodeGrantState {
                code: ThirdPartyExchangeCode::try_from(row.code)
                    .map_err(OAuthRowMappingError::InvalidThirdPartyExchangeCode)?,
                access_token_id: AccessTokenId::try_from(row.access_token_id)
                    .map_err(OAuthRowMappingError::InvalidAccessTokenId)?,
                access_token: RawAccessToken::try_from(row.access_token)
                    .map_err(OAuthRowMappingError::InvalidAccessToken)?,
                access_token_expires: row.access_token_expires,
                scopes: parse_scopes(row.scopes)?,
                expires: row.expires,
            },
        ))
    }
}

pub(crate) fn scope_values(scopes: &HashSet<Scope>) -> Vec<String> {
    scopes.iter().copied().map(scope_to_db).collect()
}

fn parse_urls(values: Vec<String>) -> Result<HashSet<url::Url>, OAuthRowMappingError> {
    values
        .into_iter()
        .map(|value| url::Url::parse(&value).map_err(OAuthRowMappingError::InvalidUrl))
        .collect()
}

fn parse_redirect_uris(values: Vec<String>) -> Result<OAuthRedirectUris, OAuthRowMappingError> {
    OAuthRedirectUris::try_from(parse_urls(values)?)
        .map_err(OAuthRowMappingError::InvalidRedirectUris)
}

pub(crate) fn parse_scopes(values: Vec<String>) -> Result<HashSet<Scope>, OAuthRowMappingError> {
    values
        .into_iter()
        .map(|value| scope_from_db(&value))
        .collect()
}

fn scope_to_db(scope: Scope) -> String {
    scope.as_str().to_owned()
}

fn scope_from_db(value: &str) -> Result<Scope, OAuthRowMappingError> {
    match value {
        "auctions:read" => Ok(Scope::AuctionsRead),
        "product-listings:read" => Ok(Scope::ProductListingsRead),
        "auctions:write" => Ok(Scope::AuctionsWrite),
        "listing-sources:read" => Ok(Scope::ListingSourcesRead),
        "parties:read" => Ok(Scope::PartiesRead),
        "parties:write" => Ok(Scope::PartiesWrite),
        "partnership-applications:read" => Ok(Scope::PartnershipApplicationsRead),
        "partnership-applications:write" => Ok(Scope::PartnershipApplicationsWrite),
        "partnerships:read" => Ok(Scope::PartnershipsRead),
        "partnerships:write" => Ok(Scope::PartnershipsWrite),
        "admin-overview:read" => Ok(Scope::AdminOverviewRead),
        "content-notices:read" => Ok(Scope::ContentNoticesRead),
        "content-notices:write" => Ok(Scope::ContentNoticesWrite),
        "search-filters:read" => Ok(Scope::SearchFiltersRead),
        "notifications:read" => Ok(Scope::NotificationsRead),
        "notifications:write" => Ok(Scope::NotificationsWrite),
        "product-listings:write" => Ok(Scope::ProductListingsWrite),
        "listing-sources:write" => Ok(Scope::ListingSourcesWrite),
        "users:read" => Ok(Scope::UsersRead),
        "users:write" => Ok(Scope::UsersWrite),
        "access-tokens:read" => Ok(Scope::AccessTokensRead),
        "access-tokens:write" => Ok(Scope::AccessTokensWrite),
        "search-filters:write" => Ok(Scope::SearchFiltersWrite),
        "watchlist:read" => Ok(Scope::WatchlistRead),
        "watchlist:write" => Ok(Scope::WatchlistWrite),
        _ => Err(OAuthRowMappingError::InvalidScope(value.to_owned())),
    }
}

fn parse_code_challenge_method(value: &str) -> Result<CodeChallengeMethod, OAuthRowMappingError> {
    match value {
        "S256" => Ok(CodeChallengeMethod::S256),
        _ => Err(OAuthRowMappingError::InvalidCodeChallengeMethod(
            value.to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn uuid_v7_fixture() -> Uuid {
        Uuid::parse_str("01890a5d-ac96-774b-bf1d-d5586c639f75")
            .unwrap_or_else(|error| panic!("invalid UUIDv7 fixture: {error}"))
    }

    fn uuid_v4_fixture() -> Uuid {
        Uuid::from_u128(0x550e8400e29b41d4a716446655440000)
    }

    #[test]
    fn should_map_listing_source_write_scope_from_storage() {
        assert_eq!(
            HashSet::from([Scope::ListingSourcesWrite]),
            parse_scopes(vec!["listing-sources:write".to_owned()])
                .unwrap_or_else(|_| unreachable!())
        );
    }

    #[test]
    fn should_round_trip_canonical_auction_read_scope() {
        let scopes = HashSet::from([Scope::AuctionsRead]);
        assert_eq!(vec!["auctions:read".to_owned()], scope_values(&scopes));
        assert_eq!(
            scopes,
            parse_scopes(vec!["auctions:read".to_owned()]).expect("canonical scope")
        );
        for invalid in ["auction:read", "AUCTIONS:READ", "auctions:delete"] {
            assert!(matches!(
                scope_from_db(invalid),
                Err(OAuthRowMappingError::InvalidScope(_))
            ));
        }
    }

    #[test]
    fn should_round_trip_canonical_product_listing_read_scope() {
        let scopes = HashSet::from([Scope::ProductListingsRead]);
        assert_eq!(
            vec!["product-listings:read".to_owned()],
            scope_values(&scopes)
        );
        assert_eq!(
            scopes,
            parse_scopes(vec!["product-listings:read".to_owned()]).expect("canonical scope")
        );
        for invalid in [
            "product-listing:read",
            "PRODUCT-LISTINGS:READ",
            "product-listings:delete",
        ] {
            assert!(matches!(
                scope_from_db(invalid),
                Err(OAuthRowMappingError::InvalidScope(_))
            ));
        }
    }

    fn oauth_client_view_row(client_id: Uuid) -> OAuthClientViewRow {
        OAuthClientViewRow {
            client_id,
            name: "Client".to_owned(),
            redirect_uris: vec!["https://client.example/callback".to_owned()],
            tos_uri: "https://client.example/tos".to_owned(),
            policy_uri: "https://client.example/policy".to_owned(),
            client_uri: "https://client.example".to_owned(),
            logo_uri: "https://client.example/logo.png".to_owned(),
            scopes: vec![],
            created: time::OffsetDateTime::UNIX_EPOCH,
            updated: time::OffsetDateTime::UNIX_EPOCH,
        }
    }

    fn authorization_code_row(client_id: Uuid, user_id: Uuid) -> AuthorizationCodeRow {
        AuthorizationCodeRow {
            code: uuid_v7_fixture().to_string(),
            client_id: Some(client_id),
            metadata_document_client_id: None,
            user_id,
            redirect_uri: "https://client.example/callback".to_owned(),
            scopes: vec![],
            resource: None,
            code_challenge: "challenge".to_owned(),
            code_challenge_method: "S256".to_owned(),
            issues_refresh_token: false,
            expires: time::OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn should_map_a_metadata_document_client_and_reject_ambiguous_or_invalid_clients() {
        let client_id = "https://agent.example/client.json";
        let mut row = authorization_code_row(uuid_v7_fixture(), uuid_v7_fixture());
        row.client_id = None;
        row.metadata_document_client_id = Some(client_id.to_owned());
        assert_eq!(
            &OAuthClientIdentifier::MetadataDocument(client_id.parse().unwrap()),
            AuthorizationCode::try_from(row).unwrap().client_id()
        );

        for (registered, metadata_document) in [
            (None, None),
            (Some(uuid_v7_fixture()), Some(client_id.to_owned())),
        ] {
            let mut row = authorization_code_row(uuid_v7_fixture(), uuid_v7_fixture());
            row.client_id = registered;
            row.metadata_document_client_id = metadata_document;
            assert!(matches!(
                AuthorizationCode::try_from(row),
                Err(OAuthRowMappingError::AmbiguousAuthorizationCodeClient)
            ));
        }
        let mut row = authorization_code_row(uuid_v7_fixture(), uuid_v7_fixture());
        row.client_id = None;
        row.metadata_document_client_id = Some("https://agent.example:443/client.json".to_owned());
        assert!(matches!(
            AuthorizationCode::try_from(row),
            Err(OAuthRowMappingError::InvalidMetadataDocumentClientId(_))
        ));
    }

    #[test]
    fn should_reject_a_registered_client_code_that_issues_refresh_tokens() {
        let mut row = authorization_code_row(uuid_v7_fixture(), uuid_v7_fixture());
        row.issues_refresh_token = true;
        assert!(matches!(
            AuthorizationCode::try_from(row),
            Err(OAuthRowMappingError::RegisteredClientRefreshToken)
        ));

        let mut row = authorization_code_row(uuid_v7_fixture(), uuid_v7_fixture());
        row.client_id = None;
        row.metadata_document_client_id = Some("https://agent.example/client.json".to_owned());
        row.issues_refresh_token = true;
        assert!(
            AuthorizationCode::try_from(row)
                .unwrap()
                .issues_refresh_token()
        );
    }

    #[test]
    fn should_reject_invalid_persisted_resource_instead_of_using_the_legacy_default() {
        for resource in [
            "",
            "https://foreign.example",
            "https://mcp.aura-historia.com/v1#fragment",
        ] {
            let mut row = authorization_code_row(uuid_v7_fixture(), uuid_v7_fixture());
            row.resource = Some(resource.to_owned());
            assert!(matches!(
                AuthorizationCode::try_from(row),
                Err(OAuthRowMappingError::InvalidResource(_))
            ));
        }
    }

    fn third_party_exchange_code_row(access_token_id: Uuid) -> ThirdPartyExchangeCodeRow {
        ThirdPartyExchangeCodeRow {
            code: uuid_v7_fixture().to_string(),
            access_token_id,
            access_token: RawAccessToken::new().into(),
            access_token_expires: None,
            scopes: vec![],
            expires: time::OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum PersistedObjectIdCase {
        OAuthClientView,
        AuthorizationCodeClient,
        AuthorizationCodeUser,
        ExchangeCodeAccessToken,
    }

    #[test]
    fn should_reject_uuid_v4_object_ids_in_uncovered_oauth_mappings() {
        let valid = uuid_v7_fixture();
        let invalid = uuid_v4_fixture();
        let cases = [
            PersistedObjectIdCase::OAuthClientView,
            PersistedObjectIdCase::AuthorizationCodeClient,
            PersistedObjectIdCase::AuthorizationCodeUser,
            PersistedObjectIdCase::ExchangeCodeAccessToken,
        ];

        for case in cases {
            let result = match case {
                PersistedObjectIdCase::OAuthClientView => {
                    oauth_service::ports::OAuthClientView::try_from(oauth_client_view_row(invalid))
                        .map(|_| ())
                }
                PersistedObjectIdCase::AuthorizationCodeClient => {
                    AuthorizationCode::try_from(authorization_code_row(invalid, valid)).map(|_| ())
                }
                PersistedObjectIdCase::AuthorizationCodeUser => {
                    AuthorizationCode::try_from(authorization_code_row(valid, invalid)).map(|_| ())
                }
                PersistedObjectIdCase::ExchangeCodeAccessToken => {
                    ThirdPartyExchangeCodeGrant::try_from(third_party_exchange_code_row(invalid))
                        .map(|_| ())
                }
            };
            let rejected = match case {
                PersistedObjectIdCase::OAuthClientView
                | PersistedObjectIdCase::AuthorizationCodeClient => {
                    matches!(result, Err(OAuthRowMappingError::InvalidOAuthClientId(_)))
                }
                PersistedObjectIdCase::AuthorizationCodeUser => {
                    matches!(result, Err(OAuthRowMappingError::InvalidUserId(_)))
                }
                PersistedObjectIdCase::ExchangeCodeAccessToken => {
                    matches!(result, Err(OAuthRowMappingError::InvalidAccessTokenId(_)))
                }
            };

            assert!(rejected, "OAuth mapping accepted UUIDv4 for {case:?}");
        }
    }

    #[test]
    fn should_reject_non_v7_persisted_oauth_client_id() {
        let row = OAuthClientRow {
            client_id: Uuid::new_v4(),
            secret_short: "short".to_owned(),
            secret_hash: "hash".to_owned(),
            name: "Client".to_owned(),
            redirect_uris: vec!["https://client.example/callback".to_owned()],
            tos_uri: "https://client.example/tos".to_owned(),
            policy_uri: "https://client.example/policy".to_owned(),
            client_uri: "https://client.example".to_owned(),
            logo_uri: "https://client.example/logo.png".to_owned(),
            scopes: vec![],
            version: 1,
            created: time::OffsetDateTime::UNIX_EPOCH,
            updated: time::OffsetDateTime::UNIX_EPOCH,
        };

        assert!(matches!(
            VersionedOAuthClient::try_from(row),
            Err(OAuthRowMappingError::InvalidOAuthClientId(_))
        ));
    }

    #[test]
    fn should_rehydrate_versioned_oauth_client_with_operational_metadata() {
        let row = OAuthClientRow {
            client_id: uuid_v7_fixture(),
            secret_short: "short".to_owned(),
            secret_hash: "hash".to_owned(),
            name: "Client".to_owned(),
            redirect_uris: vec!["https://client.example/callback".to_owned()],
            tos_uri: "https://client.example/tos".to_owned(),
            policy_uri: "https://client.example/policy".to_owned(),
            client_uri: "https://client.example".to_owned(),
            logo_uri: "https://client.example/logo.png".to_owned(),
            scopes: vec!["product-listings:write".to_owned()],
            version: 1,
            created: time::OffsetDateTime::UNIX_EPOCH,
            updated: time::OffsetDateTime::UNIX_EPOCH,
        };

        let persisted = match VersionedOAuthClient::try_from(row) {
            Ok(persisted) => persisted,
            Err(error) => panic!("persisted OAuth client must map: {error}"),
        };

        assert_eq!(OAuthClientStorageVersion::INITIAL, persisted.version);
        assert_eq!(&OAuthClientName::from("Client"), persisted.value.name());
        assert_eq!(1, persisted.value.redirect_uris().as_set().len());
        assert_eq!(time::OffsetDateTime::UNIX_EPOCH, persisted.created);
        assert_eq!(time::OffsetDateTime::UNIX_EPOCH, persisted.updated);
    }

    #[test]
    fn should_reject_http_redirect_uri_in_persisted_oauth_client() {
        let row = OAuthClientRow {
            client_id: uuid_v7_fixture(),
            secret_short: "short".to_owned(),
            secret_hash: "hash".to_owned(),
            name: "Client".to_owned(),
            redirect_uris: vec!["http://client.example/callback".to_owned()],
            tos_uri: "https://client.example/tos".to_owned(),
            policy_uri: "https://client.example/policy".to_owned(),
            client_uri: "https://client.example".to_owned(),
            logo_uri: "https://client.example/logo.png".to_owned(),
            scopes: vec!["product-listings:write".to_owned()],
            version: 1,
            created: time::OffsetDateTime::UNIX_EPOCH,
            updated: time::OffsetDateTime::UNIX_EPOCH,
        };

        assert!(matches!(
            VersionedOAuthClient::try_from(row),
            Err(OAuthRowMappingError::InvalidRedirectUris(_))
        ));
    }

    #[test]
    fn should_reject_fragment_redirect_uri_in_persisted_oauth_client() {
        let row = OAuthClientRow {
            client_id: uuid_v7_fixture(),
            secret_short: "short".to_owned(),
            secret_hash: "hash".to_owned(),
            name: "Client".to_owned(),
            redirect_uris: vec!["https://client.example/callback#fragment".to_owned()],
            tos_uri: "https://client.example/tos".to_owned(),
            policy_uri: "https://client.example/policy".to_owned(),
            client_uri: "https://client.example".to_owned(),
            logo_uri: "https://client.example/logo.png".to_owned(),
            scopes: vec!["product-listings:write".to_owned()],
            version: 1,
            created: time::OffsetDateTime::UNIX_EPOCH,
            updated: time::OffsetDateTime::UNIX_EPOCH,
        };

        assert!(matches!(
            VersionedOAuthClient::try_from(row),
            Err(OAuthRowMappingError::InvalidRedirectUris(_))
        ));
    }

    #[test]
    fn should_reject_invalid_oauth_client_storage_version() {
        let row = OAuthClientRow {
            client_id: uuid_v7_fixture(),
            secret_short: "short".to_owned(),
            secret_hash: "hash".to_owned(),
            name: "Client".to_owned(),
            redirect_uris: vec!["https://client.example/callback".to_owned()],
            tos_uri: "https://client.example/tos".to_owned(),
            policy_uri: "https://client.example/policy".to_owned(),
            client_uri: "https://client.example".to_owned(),
            logo_uri: "https://client.example/logo.png".to_owned(),
            scopes: vec!["product-listings:write".to_owned()],
            version: 0,
            created: time::OffsetDateTime::UNIX_EPOCH,
            updated: time::OffsetDateTime::UNIX_EPOCH,
        };

        assert!(matches!(
            VersionedOAuthClient::try_from(row),
            Err(OAuthRowMappingError::InvalidVersion(_))
        ));
    }
    #[test]
    fn should_round_trip_new_credential_scopes() {
        for (scope, value) in [
            (Scope::AuctionsWrite, "auctions:write"),
            (Scope::ListingSourcesRead, "listing-sources:read"),
            (Scope::PartiesRead, "parties:read"),
            (Scope::PartiesWrite, "parties:write"),
            (
                Scope::PartnershipApplicationsRead,
                "partnership-applications:read",
            ),
            (
                Scope::PartnershipApplicationsWrite,
                "partnership-applications:write",
            ),
            (Scope::PartnershipsRead, "partnerships:read"),
            (Scope::PartnershipsWrite, "partnerships:write"),
            (Scope::AdminOverviewRead, "admin-overview:read"),
            (Scope::ContentNoticesRead, "content-notices:read"),
            (Scope::ContentNoticesWrite, "content-notices:write"),
            (Scope::SearchFiltersRead, "search-filters:read"),
            (Scope::NotificationsRead, "notifications:read"),
            (Scope::NotificationsWrite, "notifications:write"),
        ] {
            assert_eq!(
                HashSet::from([scope]),
                parse_scopes(vec![value.to_owned()]).expect("canonical scope")
            );
            assert_eq!(value, scope.as_str());
        }
    }
}
