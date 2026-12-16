#![allow(clippy::result_large_err)]

pub(crate) mod discovery;
mod error;
mod form;

pub(crate) use form::{
    OAuthForm, OAuthQuery, required_form, required_form_access_token, required_form_client_id,
    required_form_client_secret,
};

pub mod authorize;
pub mod create_client;
pub mod delete_client;
pub mod get_client;
pub mod get_consent_client;
pub mod get_metadata_document_consent_client;
pub mod introspect;
pub mod list_clients;
pub mod revoke;
pub mod token;
pub mod token_by_third_party_code;
pub mod update_client;

use crate::error::{ApiError, BAD_BODY_VALUE, BAD_QUERY_PARAMETER_VALUE};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use oauth_core::refresh_token::OFFLINE_ACCESS_SCOPE;
use std::collections::HashSet;
use user_core::access_token::Scope;

pub(crate) fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

pub(crate) fn scope_strings(scopes: HashSet<Scope>) -> Vec<String> {
    let mut values = scopes
        .into_iter()
        .map(|scope| scope.as_str().to_owned())
        .collect::<Vec<_>>();
    values.sort();
    values
}

pub(crate) fn scope_string(scopes: &HashSet<Scope>) -> String {
    let mut values = scopes
        .iter()
        .map(|scope| scope.as_str().to_owned())
        .collect::<Vec<_>>();
    values.sort();
    values.join(" ")
}

pub(crate) fn parse_scopes(
    values: impl IntoIterator<Item = String>,
) -> Result<HashSet<Scope>, Response> {
    values
        .into_iter()
        .map(|value| parse_scope(&value))
        .collect()
}

/// The scopes of an OAuth request, and whether it also asked for `offline_access`.
pub(crate) struct RequestedScope {
    pub scopes: HashSet<Scope>,
    pub offline_access: bool,
}

/// Parses an OAuth `scope` parameter, accepting `offline_access` beside Aura scopes.
pub(crate) fn parse_requested_scope(value: Option<&str>) -> Result<RequestedScope, Response> {
    let value = value.unwrap_or("");
    let offline_access = value
        .split_whitespace()
        .any(|scope| scope == OFFLINE_ACCESS_SCOPE);
    let scopes = value
        .split_whitespace()
        .filter(|scope| *scope != OFFLINE_ACCESS_SCOPE)
        .map(|scope| parse_scope_with_field(scope, "scope", true))
        .collect::<Result<_, _>>()?;
    Ok(RequestedScope {
        scopes,
        offline_access,
    })
}

fn parse_scope(value: &str) -> Result<Scope, Response> {
    parse_scope_with_field(value, "scope", false)
}

fn parse_scope_with_field(
    value: &str,
    field: &'static str,
    query: bool,
) -> Result<Scope, Response> {
    let scope = match value {
        "product-listings:write" => Scope::ProductListingsWrite,
        "listing-sources:write" => Scope::ListingSourcesWrite,
        "auctions:read" => Scope::AuctionsRead,
        "product-listings:read" => Scope::ProductListingsRead,
        "auctions:write" => Scope::AuctionsWrite,
        "listing-sources:read" => Scope::ListingSourcesRead,
        "parties:read" => Scope::PartiesRead,
        "parties:write" => Scope::PartiesWrite,
        "partnership-applications:read" => Scope::PartnershipApplicationsRead,
        "partnership-applications:write" => Scope::PartnershipApplicationsWrite,
        "partnerships:read" => Scope::PartnershipsRead,
        "partnerships:write" => Scope::PartnershipsWrite,
        "admin-overview:read" => Scope::AdminOverviewRead,
        "content-notices:read" => Scope::ContentNoticesRead,
        "content-notices:write" => Scope::ContentNoticesWrite,
        "search-filters:read" => Scope::SearchFiltersRead,
        "notifications:read" => Scope::NotificationsRead,
        "notifications:write" => Scope::NotificationsWrite,
        "users:read" => Scope::UsersRead,
        "users:write" => Scope::UsersWrite,
        "access-tokens:read" => Scope::AccessTokensRead,
        "access-tokens:write" => Scope::AccessTokensWrite,
        "search-filters:write" => Scope::SearchFiltersWrite,
        "watchlist:read" => Scope::WatchlistRead,
        "watchlist:write" => Scope::WatchlistWrite,
        _ => {
            let error = ApiError::bad_request(if query {
                BAD_QUERY_PARAMETER_VALUE
            } else {
                BAD_BODY_VALUE
            })
            .with_detail(format!("Unsupported scope '{value}'."));
            return Err(if query {
                error.with_query_field(field)
            } else {
                error
            }
            .into_response());
        }
    };
    Ok(scope)
}

#[cfg(test)]
pub(crate) mod test_support {
    use axum::response::IntoResponse;

    pub(crate) const SECRET_MARKER: &str = "qa-synthetic-credential-marker-not-real";

    pub(crate) fn form(fields: &[(&str, String)]) -> std::collections::HashMap<String, String> {
        fields
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    /// Returns the status and parsed problem body after asserting that no
    /// part of the response reflects `secret`.
    pub(crate) async fn secret_free_problem(
        response: impl IntoResponse,
        secret: &str,
    ) -> (u16, serde_json::Value) {
        let response = response.into_response();
        assert_eq!(
            "no-store",
            response.headers()[axum::http::header::CACHE_CONTROL]
        );
        assert_eq!("no-cache", response.headers()[axum::http::header::PRAGMA]);
        let status = response.status().as_u16();
        for (name, value) in response.headers() {
            assert!(
                !value
                    .as_bytes()
                    .windows(secret.len())
                    .any(|w| w == secret.as_bytes()),
                "header {name} reflects the submitted credential"
            );
        }
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap_or_else(|error| panic!("failed to read OAuth error body: {error}"));
        let text = String::from_utf8(body.to_vec())
            .unwrap_or_else(|error| panic!("OAuth error body is not UTF-8: {error}"));
        assert!(!text.contains(secret), "{text}");
        let body = serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("failed to parse OAuth error body: {error}"));
        (status, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parse_canonical_auction_read_for_oauth_scopes() {
        let expected = HashSet::from([Scope::AuctionsRead]);

        assert_eq!(
            expected,
            parse_scopes(["auctions:read".to_owned()]).unwrap_or_else(|_| unreachable!())
        );
        assert_eq!(
            expected,
            parse_requested_scope(Some("auctions:read"))
                .map(|requested| requested.scopes)
                .unwrap_or_else(|_| unreachable!())
        );
        assert_eq!("auctions:read", scope_string(&expected));
        assert_eq!(vec!["auctions:read".to_owned()], scope_strings(expected));
    }

    #[test]
    fn should_parse_canonical_product_listing_read_for_oauth_scopes() {
        let expected = HashSet::from([Scope::ProductListingsRead]);

        assert_eq!(
            expected,
            parse_scopes(["product-listings:read".to_owned()]).unwrap_or_else(|_| unreachable!())
        );
        assert_eq!(
            expected,
            parse_requested_scope(Some("product-listings:read"))
                .map(|requested| requested.scopes)
                .unwrap_or_else(|_| unreachable!())
        );
        assert_eq!("product-listings:read", scope_string(&expected));
        assert_eq!(
            vec!["product-listings:read".to_owned()],
            scope_strings(expected)
        );
    }

    #[test]
    fn should_reject_noncanonical_auction_read_for_oauth_scopes() {
        for value in [
            "auction:read",
            "AUCTIONS_READ",
            "auctions:READ",
            "auctions:delete",
        ] {
            assert!(parse_scopes([value.to_owned()]).is_err(), "{value}");
            assert!(
                parse_requested_scope(Some(value))
                    .map(|requested| requested.scopes)
                    .is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn should_parse_listing_source_write_for_oauth_scopes() {
        let expected = HashSet::from([Scope::ListingSourcesWrite]);

        assert_eq!(
            expected,
            parse_scopes(["listing-sources:write".to_owned()]).unwrap_or_else(|_| unreachable!())
        );
        assert_eq!(
            expected,
            parse_requested_scope(Some("listing-sources:write"))
                .map(|requested| requested.scopes)
                .unwrap_or_else(|_| unreachable!())
        );
        assert_eq!("listing-sources:write", scope_string(&expected));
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
            let expected = HashSet::from([scope]);
            assert_eq!(
                expected,
                parse_scopes([value.to_owned()]).unwrap_or_else(|_| panic!("{value}"))
            );
            assert_eq!(
                expected,
                parse_requested_scope(Some(value))
                    .map(|requested| requested.scopes)
                    .unwrap_or_else(|_| panic!("{value}"))
            );
            assert_eq!(value, scope_string(&expected));
        }
    }

    #[test]
    fn should_separate_offline_access_from_aura_scopes() {
        let requested = parse_requested_scope(Some("users:read offline_access watchlist:read"))
            .unwrap_or_else(|_| unreachable!());
        assert!(requested.offline_access);
        assert_eq!(
            HashSet::from([Scope::UsersRead, Scope::WatchlistRead]),
            requested.scopes
        );

        let requested =
            parse_requested_scope(Some("users:read")).unwrap_or_else(|_| unreachable!());
        assert!(!requested.offline_access);
        assert!(parse_requested_scope(Some("offline_access openid")).is_err());
    }
}
