use crate::{AURA_API, BUSINESS_SCHEMA, OPENSEARCH, api_support};
use api_support::{
    assert_problem, cognito_access_token_for_test_user, json_response, seed_access_token_for,
    seed_listing_source, seed_partnership_application, seed_user, seed_user_with_tier,
};
use listing_source_core::ListingSourceId;
use serde_json::json;
use test_api::{IntegrationTestService, aura_integration_test};
use time::OffsetDateTime;
use user_core::{access_token::Scope, tier::UserTier};

async fn get_overview(token: &str) -> (reqwest::StatusCode, serde_json::Value, Option<String>) {
    get_admin(token, "/v1/admin/overview").await
}

async fn get_admin(
    token: &str,
    path: &str,
) -> (reqwest::StatusCode, serde_json::Value, Option<String>) {
    let response = reqwest::Client::new()
        .get(format!("{}{path}", AURA_API.base_url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to call admin overview API: {error}"));
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let (status, body) = json_response(response).await;
    (status, body, cache_control)
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_aggregate_representative_admin_overview_counts() {
    let admin_id = seed_user("ADMIN").await;
    let pro_user = seed_user_with_tier("USER", UserTier::Pro).await;
    let ultimate_user = seed_user_with_tier("USER", UserTier::Ultimate).await;
    let listing_source_id = seed_listing_source().await;
    let timestamp = OffsetDateTime::now_utc();
    seed_partnership_application(
        pro_user,
        "SUBMITTED",
        json!({
            "type": "EXISTING_LISTING_SOURCE",
            "listing_source_id": listing_source_id,
        }),
        timestamp,
        timestamp,
    )
    .await;
    seed_partnership_application(
        ultimate_user,
        "REJECTED",
        json!({
            "type": "EXISTING_LISTING_SOURCE",
            "listing_source_id": listing_source_id,
        }),
        timestamp,
        timestamp,
    )
    .await;
    super::content_notices::submit_provider_opt_out(
        ListingSourceId::try_from(listing_source_id)
            .unwrap_or_else(|error| panic!("invalid seeded listing source id: {error}")),
    )
    .await;
    let token = String::from(
        seed_access_token_for(
            admin_id,
            std::collections::HashSet::from([Scope::AdminOverviewRead]),
        )
        .await,
    );

    let (status, body, cache_control) = get_overview(&token).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store".to_owned()), cache_control);
    assert_eq!(json!(3), body["users"]["total"]);
    assert_eq!(json!(1), body["users"]["byTier"]["free"]);
    assert_eq!(json!(1), body["users"]["byTier"]["pro"]);
    assert_eq!(json!(1), body["users"]["byTier"]["ultimate"]);
    assert_eq!(json!(2), body["users"]["byRole"]["user"]);
    assert_eq!(json!(1), body["users"]["byRole"]["admin"]);
    assert_eq!(json!(2), body["partnershipApplications"]["total"]);
    assert_eq!(
        json!(1),
        body["partnershipApplications"]["byState"]["submitted"]
    );
    assert_eq!(
        json!(1),
        body["partnershipApplications"]["byState"]["rejected"]
    );
    assert_eq!(json!(1), body["contentNotices"]["total"]);
    assert_eq!(json!(1), body["contentNotices"]["byState"]["submitted"]);
    assert_eq!(json!(1), body["parties"]["total"]);
    assert_eq!(json!(1), body["listingSources"]["total"]);
    assert_eq!(
        json!(1),
        body["listingSources"]["methodAssignments"]["partnerApi"]
    );
    assert_eq!(json!(1), body["partnerships"]["total"]);
    assert_eq!(json!(0), body["productListings"]["total"]);
    assert_eq!(json!([]), body["trends"]["days"]);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_non_admin_overview_request() {
    let user_id = seed_user("USER").await;
    let token = String::from(
        seed_access_token_for(
            user_id,
            std::collections::HashSet::from([Scope::AdminOverviewRead]),
        )
        .await,
    );

    let (status, body, cache_control) = get_overview(&token).await;

    assert_eq!(Some("no-store".to_owned()), cache_control);
    assert_problem(status, &body, reqwest::StatusCode::FORBIDDEN, "FORBIDDEN");
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_serve_drill_down_overviews_to_admins_only() {
    let admin_id = seed_user("ADMIN").await;
    let user_id = seed_user("USER").await;
    seed_listing_source().await;
    let token_for = |user_id| async move {
        String::from(
            seed_access_token_for(
                user_id,
                std::collections::HashSet::from([Scope::AdminOverviewRead]),
            )
            .await,
        )
    };
    let admin_token = token_for(admin_id).await;
    let user_token = token_for(user_id).await;
    // The user's web-app session records their activity even where the request is forbidden,
    // and the admin's access token records the admin's.
    let (status, _, _) = get_admin(
        &cognito_access_token_for_test_user(user_id),
        "/v1/admin/users/overview",
    )
    .await;
    assert_eq!(reqwest::StatusCode::FORBIDDEN, status);

    let (status, sources, cache_control) =
        get_admin(&admin_token, "/v1/admin/listing-sources/overview").await;
    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store".to_owned()), cache_control);
    assert_eq!(json!(1), sources["schemaVersion"]);
    assert_eq!(json!(1), sources["sources"]["total"]);
    assert_eq!(json!(1), sources["sources"]["withoutCountry"]);
    assert_eq!(None, sources.get("listingStatistics"));

    let (status, listings, cache_control) =
        get_admin(&admin_token, "/v1/admin/product-listings/overview").await;
    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store".to_owned()), cache_control);
    assert_eq!(json!("EXACT"), listings["measurement"]);
    assert_eq!(json!(0), listings["all"]["listings"]);
    assert_eq!(json!(0), listings["counts"]["total"]);

    let (status, users, cache_control) = get_admin(&admin_token, "/v1/admin/users/overview").await;
    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store".to_owned()), cache_control);
    assert_eq!(json!(2), users["accounts"]["total"]);
    assert_eq!(json!(1), users["accounts"]["byRole"]["admin"]);
    assert_eq!(
        json!({ "today": 2, "last7Days": 2, "last30Days": 2 }),
        users["activity"]["active"]
    );

    for path in [
        "/v1/admin/search-filters/overview",
        "/v1/admin/watchlist/overview",
    ] {
        let (status, body, cache_control) = get_admin(&admin_token, path).await;
        assert_eq!(reqwest::StatusCode::OK, status, "{path}");
        assert_eq!(Some("no-store".to_owned()), cache_control);
        assert_eq!(json!(1), body["schemaVersion"]);
        assert_eq!(json!([]), body["history"]["days"], "{path}");
    }

    for path in [
        "/v1/admin/listing-sources/overview",
        "/v1/admin/product-listings/overview",
        "/v1/admin/users/overview",
        "/v1/admin/search-filters/overview",
        "/v1/admin/watchlist/overview",
    ] {
        let (status, body, _) = get_admin(&user_token, path).await;
        assert_problem(status, &body, reqwest::StatusCode::FORBIDDEN, "FORBIDDEN");
    }
}
