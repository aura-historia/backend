use crate::{AURA_API, BUSINESS_SCHEMA, OPENSEARCH, api_support};

use api_support::{
    assert_problem, json_response, seed_access_token_for, seed_listing_source, seed_product,
    seed_user, seed_user_with_tier,
};
use listing_source_core::ListingSourceId;
use product_listing_core::product_listing_id::ProductListingId;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use test_api::{IntegrationTestService, aura_integration_test, get_postgres_client};
use user_core::{
    access_token::{RawAccessToken, Scope},
    tier::UserTier,
};

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_create_owned_search_filter() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let response = reqwest::Client::new()
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token))
        .json(&search_filter_body())
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to create search filter: {error}"));
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let content_language = response
        .headers()
        .get(reqwest::header::CONTENT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let has_last_modified = response
        .headers()
        .contains_key(reqwest::header::LAST_MODIFIED);
    let (status, body) = json_response(response).await;
    let filter_id = search_filter_id(&body);

    assert_eq!(reqwest::StatusCode::CREATED, status);
    assert_eq!(Some(format!("/v1/me/search-filters/{filter_id}")), location);
    assert_eq!(Some("en"), content_language.as_deref());
    assert!(has_last_modified);
    assert_saved_filter_response(&body);
    assert!(filter_id.starts_with("sf_"));
    assert_eq!(serde_json::json!(user_id.to_string()), body["userId"]);
    assert_eq!(serde_json::json!("desk"), body["search"]["productQuery"][0]);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_list_owned_search_filters() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;

    let response = client
        .get(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list search filters: {error}"));
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store"), cache_control.as_deref());
    assert_eq!(serde_json::json!(1), body["total"]);
    assert_saved_filter_response(&body["items"][0]);
    assert_eq!(
        serde_json::json!(filter_id),
        body["items"][0]["userSearchFilterId"]
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_get_owned_search_filter_with_representation_headers() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;

    let response = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to get search filter: {error}"));
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let content_language = response
        .headers()
        .get(reqwest::header::CONTENT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let has_last_modified = response
        .headers()
        .contains_key(reqwest::header::LAST_MODIFIED);
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store"), cache_control.as_deref());
    assert_eq!(Some("en"), content_language.as_deref());
    assert!(has_last_modified);
    assert_saved_filter_response(&body);
    assert_eq!(serde_json::json!(filter_id), body["userSearchFilterId"]);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_update_owned_search_filter_without_replacing_unsupplied_search_fields() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;

    let response = client
        .patch(format!(
            "{}/v1/me/search-filters/{filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .json(&serde_json::json!({
            "notifications": false,
            "search": { "productQuery": ["desk chair"] }
        }))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to update search filter: {error}"));
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store"), cache_control.as_deref());
    assert_saved_filter_response(&body);
    assert_eq!(serde_json::json!(false), body["notifications"]);
    assert_eq!(
        serde_json::json!("desk chair"),
        body["search"]["productQuery"][0]
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_echo_typed_intent_while_storing_its_internal_translation() {
    let user_id = seed_user_with_tier("USER", UserTier::Ultimate).await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let typed = serde_json::json!({
        "productQuery": ["Manschettenknöpfe Gold"],
        "enhancedSearchDescription": "Goldene Manschettenknöpfe mit rotem Stein"
    });
    let created = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .json(&serde_json::json!({
            "name": "Manschettenknöpfe",
            "search": {
                "language": "en",
                "currency": "EUR",
                "productQuery": typed["productQuery"],
                "enhancedSearchDescription": typed["enhancedSearchDescription"]
            }
        }))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to create search filter: {error}"));
    let (status, created) = json_response(created).await;
    assert_eq!(reqwest::StatusCode::CREATED, status);
    let filter_id = search_filter_id(&created);
    let renamed = client
        .patch(format!(
            "{}/v1/me/search-filters/{filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token.clone()))
        .json(&serde_json::json!({ "name": "Renamed" }))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to rename search filter: {error}"));
    let (_, renamed) = json_response(renamed).await;
    let fetched = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token.clone()))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to get search filter: {error}"));
    let (_, fetched) = json_response(fetched).await;
    let listed = client
        .get(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list search filters: {error}"));
    let (_, listed) = json_response(listed).await;

    for (response, filter) in [
        ("create", &created),
        ("rename", &renamed),
        ("get", &fetched),
        ("list", &listed["items"][0]),
    ] {
        assert_eq!(
            typed["productQuery"], filter["search"]["productQuery"],
            "{response}"
        );
        assert_eq!(
            typed["enhancedSearchDescription"], filter["search"]["enhancedSearchDescription"],
            "{response}"
        );
        assert!(!filter.to_string().contains("ENGLISH"), "{response}");
    }
    let stored: serde_json::Value =
        sqlx::query_scalar("SELECT intent_translation FROM search_filters WHERE user_id = $1")
            .bind(user_id.into_uuid())
            .fetch_one(&get_postgres_client().await)
            .await
            .unwrap();
    assert_eq!(
        serde_json::json!(["ENGLISH Manschettenknöpfe Gold"]),
        stored["english"]["product_queries"]
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_preserve_saved_filter_and_freshness_for_top_level_null_patches() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let mut request = search_filter_body();
    request["notifications"] = serde_json::json!(false);
    let response = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .json(&request)
        .send()
        .await
        .unwrap();
    let (status, created) = json_response(response).await;
    assert_eq!(reqwest::StatusCode::CREATED, status);
    assert_eq!(false, created["notifications"]);
    let url = format!(
        "{}/v1/me/search-filters/{}",
        AURA_API.base_url(),
        search_filter_id(&created)
    );

    for patch in [
        serde_json::json!({}),
        serde_json::json!({"name": null}),
        serde_json::json!({"notifications": null}),
        serde_json::json!({"state": null}),
        serde_json::json!({"search": null}),
        serde_json::json!({"acceptShippingDestination": null}),
    ] {
        let response = client
            .patch(&url)
            .bearer_auth(String::from(token.clone()))
            .json(&patch)
            .send()
            .await
            .unwrap();
        let (status, updated) = json_response(response).await;
        assert_eq!(reqwest::StatusCode::OK, status, "{patch}: {updated}");
        assert_eq!(created, updated, "{patch}");
    }

    for field in ["language", "currency", "productQuery"] {
        let response = client
            .patch(&url)
            .bearer_auth(String::from(token.clone()))
            .json(&serde_json::json!({"search": {field: null}}))
            .send()
            .await
            .unwrap();
        let (status, body) = json_response(response).await;
        assert_problem(
            status,
            &body,
            reqwest::StatusCode::BAD_REQUEST,
            "BAD_BODY_VALUE",
        );
    }

    let response = client
        .get(&url)
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap();
    let (status, stored) = json_response(response).await;
    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(created, stored);
}

fn assert_saved_filter_response(body: &serde_json::Value) {
    for field in [
        "userId",
        "userSearchFilterId",
        "name",
        "notifications",
        "state",
        "search",
        "created",
        "updated",
        "listingSources",
    ] {
        assert!(
            !body[field].is_null(),
            "missing saved-filter field: {field}"
        );
    }
    assert!(body.get("createdBy").is_none());
    assert!(body.get("updatedBy").is_none());
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_delete_owned_search_filter() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;

    let response = client
        .delete(format!(
            "{}/v1/me/search-filters/{filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to delete search filter: {error}"));

    assert_eq!(reqwest::StatusCode::NO_CONTENT, response.status());
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_list_search_filter_matches() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;
    let (product_listing_id, _, _) = seed_search_filter_match(user_id, &filter_id).await;

    let response = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}/matches",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list search filter matches: {error}"));
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store"), cache_control.as_deref());
    assert!(body["items"].is_array());
    assert_eq!(serde_json::json!(1), body["size"]);
    assert!(body.get("total").is_none_or(serde_json::Value::is_u64));
    assert!(body.get("searchAfter").is_none());
    assert_eq!(
        serde_json::json!(product_listing_id.to_string()),
        body["items"][0]["item"]["productListingId"]
    );
    assert_eq!(
        "CURRENT",
        body["items"][0]["item"]["pricing"]["valuation"]["type"]
    );
    assert!(
        body["items"][0]["item"]["eventId"]
            .as_str()
            .is_some_and(|value| value.starts_with("evt_"))
    );
    assert!(
        body["items"][0]["item"]["source"]["listingSourceId"]
            .as_str()
            .is_some_and(|value| value.starts_with("ls_"))
    );
    assert!(
        body["items"][0]["item"]["pricing"]["valuation"]["fxRateId"]
            .as_str()
            .is_some_and(|value| value.starts_with("fx_"))
    );
    assert_eq!(
        serde_json::json!(filter_id),
        body["items"][0]["userState"]["searchFilter"]["userSearchFilterId"]
    );
    assert_eq!(
        serde_json::json!("Desk alerts"),
        body["items"][0]["userState"]["searchFilter"]["userSearchFilterName"]
    );
    assert_eq!(
        serde_json::json!(false),
        body["items"][0]["userState"]["searchFilter"]["matchFeedback"]
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_accept_json_string_search_after_for_search_filter_matches() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;
    let (product_listing_id, _, _) = seed_search_filter_match(user_id, &filter_id).await;
    let search_after =
        serde_json::json!(["1970-01-01T00:00:00Z", ProductListingId::new().to_string(),])
            .to_string();

    let response = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}/matches",
            AURA_API.base_url()
        ))
        .query(&[("searchAfter", search_after)])
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| {
            panic!("failed to list search filter matches with cursor: {error}")
        });
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(
        serde_json::json!(product_listing_id.to_string()),
        body["items"][0]["item"]["productListingId"]
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_return_next_match_cursor_for_non_terminal_page() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;
    seed_search_filter_match(user_id, &filter_id).await;
    seed_search_filter_match(user_id, &filter_id).await;

    let response = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}/matches",
            AURA_API.base_url()
        ))
        .query(&[("size", "1")])
        .bearer_auth(String::from(token.clone()))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list persisted search filter matches: {error}"));
    let (status, body) = json_response(response).await;
    let search_after = body["searchAfter"].clone();
    let search_after_items = search_after
        .as_array()
        .unwrap_or_else(|| panic!("non-terminal match page is missing searchAfter: {body}"));

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(2, search_after_items.len());
    let search_after = serde_json::to_string(&search_after)
        .unwrap_or_else(|error| panic!("failed to serialize match cursor: {error}"));

    let response = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}/matches",
            AURA_API.base_url()
        ))
        .query(&[("searchAfter", search_after)])
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| {
            panic!("failed to continue persisted search filter matches: {error}")
        });
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some(1), body["items"].as_array().map(Vec::len));
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_clamp_search_filter_match_page_size() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;
    seed_search_filter_match(user_id, &filter_id).await;
    seed_search_filter_match(user_id, &filter_id).await;

    for (size, expected) in [("0", 1), ("1", 1), ("21", 2), ("100", 2), ("101", 2)] {
        let response = client
            .get(format!(
                "{}/v1/me/search-filters/{filter_id}/matches",
                AURA_API.base_url()
            ))
            .query(&[("size", size)])
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to list search filter matches: {error}"));
        let (status, body) = json_response(response).await;

        assert_eq!(reqwest::StatusCode::OK, status);
        assert_eq!(serde_json::json!(expected), body["size"]);
        assert_eq!(Some(expected), body["items"].as_array().map(Vec::len));
    }

    for size in ["not-an-integer", "-1"] {
        let response = client
            .get(format!(
                "{}/v1/me/search-filters/{filter_id}/matches",
                AURA_API.base_url()
            ))
            .query(&[("size", size)])
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to list search filter matches: {error}"));
        let (status, body) = json_response(response).await;

        assert_problem(
            status,
            &body,
            reqwest::StatusCode::BAD_REQUEST,
            "BAD_QUERY_PARAMETER_VALUE",
        );
    }
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_invalid_search_filter_match_cursors() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;
    let product_listing_id = ProductListingId::new();

    for cursor in [
        "not-json".to_owned(),
        "{}".to_owned(),
        "[]".to_owned(),
        serde_json::json!(["only-one-value"]).to_string(),
        serde_json::json!(["bad-date", product_listing_id]).to_string(),
    ] {
        let response = client
            .get(format!(
                "{}/v1/me/search-filters/{filter_id}/matches",
                AURA_API.base_url()
            ))
            .query(&[("searchAfter", cursor)])
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to list search filter matches: {error}"));
        let (status, body) = json_response(response).await;

        assert_problem(
            status,
            &body,
            reqwest::StatusCode::BAD_REQUEST,
            "BAD_QUERY_PARAMETER_VALUE",
        );
    }

    for invalid_id in [
        ListingSourceId::new().to_string(),
        product_listing_id.as_uuid().to_string(),
    ] {
        let response = client
            .get(format!(
                "{}/v1/me/search-filters/{filter_id}/matches",
                AURA_API.base_url()
            ))
            .query(&[(
                "searchAfter",
                serde_json::json!(["2026-08-05T12:30:00Z", invalid_id]).to_string(),
            )])
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to list search filter matches: {error}"));
        let (status, body) = json_response(response).await;

        assert_problem(
            status,
            &body,
            reqwest::StatusCode::BAD_REQUEST,
            "INVALID_OBJECT_ID",
        );
    }
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_expose_persisted_matches_only_at_matches_route() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;

    let matches = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}/matches",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token.clone()))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list persisted search filter matches: {error}"));
    assert_eq!(reqwest::StatusCode::OK, matches.status());

    let obsolete = client
        .get(format!(
            "{}/v1/me/search-filters/{filter_id}/product-listings",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to call obsolete search filter route: {error}"));
    assert_eq!(reqwest::StatusCode::NOT_FOUND, obsolete.status());
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_serialize_concurrent_search_filter_creates_at_free_quota() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let pool = get_postgres_client().await;
    let quota = usize::from(UserTier::Free.active_search_filter_quota());
    let template_id = create_search_filter(&client, &token)
        .await
        .parse::<UserSearchFilterId>()
        .unwrap_or_else(|error| panic!("invalid search filter identifier: {error}"));
    copy_search_filter(&pool, template_id, quota - 2, "ACTIVE").await;
    let first_request = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .json(&search_filter_body())
        .send();
    let second_request = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token))
        .json(&search_filter_body())
        .send();

    let (first, second) = tokio::join!(first_request, second_request);
    let mut statuses = [
        first
            .unwrap_or_else(|error| panic!("first concurrent create failed: {error}"))
            .status(),
        second
            .unwrap_or_else(|error| panic!("second concurrent create failed: {error}"))
            .status(),
    ];
    statuses.sort();

    assert_eq!(
        [
            reqwest::StatusCode::CREATED,
            reqwest::StatusCode::UNPROCESSABLE_ENTITY,
        ],
        statuses
    );
    let active_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM search_filters WHERE user_id = $1 AND state = 'ACTIVE'",
    )
    .bind(uuid::Uuid::from(user_id))
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to count active search filters: {error}"));
    assert_eq!(quota as i64, active_count);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_serialize_concurrent_search_filter_reactivations_at_free_quota() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let first_filter_id = create_search_filter(&client, &token).await;
    let pool = get_postgres_client().await;
    let quota = usize::from(UserTier::Free.active_search_filter_quota());
    copy_search_filter(
        &pool,
        first_filter_id
            .parse::<UserSearchFilterId>()
            .unwrap_or_else(|error| panic!("invalid first search filter identifier: {error}")),
        quota - 1,
        "ACTIVE",
    )
    .await;
    let second_filter_id = UserSearchFilterId::new();

    sqlx::query(
        "UPDATE search_filters SET state = 'INACTIVE_BY_USER' WHERE user_search_filter_id = $1",
    )
    .bind(
        first_filter_id
            .parse::<UserSearchFilterId>()
            .unwrap_or_else(|error| panic!("invalid first search filter identifier: {error}"))
            .as_uuid(),
    )
    .execute(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to inactivate first search filter: {error}"));
    sqlx::query(
        "INSERT INTO search_filters (user_search_filter_id, user_id, name, notifications, state, search, enhanced_search_description, embedding, language, currency, version, created, updated, matching_evidence_policy) SELECT $1, user_id, 'Second alerts', notifications, 'INACTIVE_BY_USER', search, enhanced_search_description, embedding, language, currency, version, created, updated, matching_evidence_policy FROM search_filters WHERE user_search_filter_id = $2",
    )
    .bind(second_filter_id.as_uuid())
    .bind(
        first_filter_id
            .parse::<UserSearchFilterId>()
            .unwrap_or_else(|error| panic!("invalid first search filter identifier: {error}"))
            .as_uuid(),
    )
    .execute(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to seed second inactive search filter: {error}"));

    let first_request = client
        .patch(format!(
            "{}/v1/me/search-filters/{first_filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token.clone()))
        .json(&serde_json::json!({ "state": "ACTIVE" }))
        .send();
    let second_request = client
        .patch(format!(
            "{}/v1/me/search-filters/{second_filter_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .json(&serde_json::json!({ "state": "ACTIVE" }))
        .send();

    let (first, second) = tokio::join!(first_request, second_request);
    let mut statuses = [
        first
            .unwrap_or_else(|error| panic!("first concurrent reactivation failed: {error}"))
            .status(),
        second
            .unwrap_or_else(|error| panic!("second concurrent reactivation failed: {error}"))
            .status(),
    ];
    statuses.sort();

    assert_eq!(
        [
            reqwest::StatusCode::OK,
            reqwest::StatusCode::UNPROCESSABLE_ENTITY
        ],
        statuses
    );
    let active_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM search_filters WHERE user_id = $1 AND state = 'ACTIVE'",
    )
    .bind(uuid::Uuid::from(user_id))
    .fetch_one(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to count active search filters: {error}"));
    assert_eq!(quota as i64, active_count);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_ultimate_create_and_reactivation_once_the_active_quota_is_reached() {
    let user_id = seed_user_with_tier("USER", UserTier::Ultimate).await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let pool = get_postgres_client().await;
    let quota = usize::from(UserTier::Ultimate.active_search_filter_quota());
    let template_id = create_search_filter(&client, &token)
        .await
        .parse::<UserSearchFilterId>()
        .unwrap_or_else(|error| panic!("invalid search filter identifier: {error}"));
    let mut active_ids = vec![template_id];
    active_ids.extend(copy_search_filter(&pool, template_id, quota - 1, "ACTIVE").await);
    let restricted_id =
        copy_search_filter(&pool, template_id, 1, "INACTIVE_BY_RESTRICTED_PLAN").await[0];

    let created = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .json(&search_filter_body())
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to create search filter: {error}"));
    let (status, body) = json_response(created).await;
    assert_problem(
        status,
        &body,
        reqwest::StatusCode::UNPROCESSABLE_ENTITY,
        "SEARCH_FILTER_QUOTA_EXCEEDED",
    );
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains(&format!("{quota}/{quota}"))),
        "unexpected quota detail: {body}"
    );

    let patch_state = |filter_id: UserSearchFilterId, state: &'static str| {
        client
            .patch(format!(
                "{}/v1/me/search-filters/{filter_id}",
                AURA_API.base_url()
            ))
            .bearer_auth(String::from(token.clone()))
            .json(&serde_json::json!({ "state": state }))
            .send()
    };
    let reactivated = patch_state(restricted_id, "ACTIVE")
        .await
        .unwrap_or_else(|error| panic!("failed to reactivate search filter: {error}"));
    let (status, body) = json_response(reactivated).await;
    assert_problem(
        status,
        &body,
        reqwest::StatusCode::UNPROCESSABLE_ENTITY,
        "SEARCH_FILTER_QUOTA_EXCEEDED",
    );

    let deactivated = patch_state(active_ids[0], "INACTIVE_BY_USER")
        .await
        .unwrap_or_else(|error| panic!("failed to deactivate search filter: {error}"));
    assert_eq!(reqwest::StatusCode::OK, deactivated.status());
    let reactivated = patch_state(restricted_id, "ACTIVE")
        .await
        .unwrap_or_else(|error| panic!("failed to reactivate search filter: {error}"));
    assert_eq!(
        reqwest::StatusCode::OK,
        reactivated.status(),
        "a freed slot admits the reactivation"
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_update_search_filter_match_feedback() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let filter_id = create_search_filter(&client, &token).await;
    let (product_listing_id, _, _) = seed_search_filter_match(user_id, &filter_id).await;

    let response = client
        .patch(format!(
            "{}/v1/me/search-filters/{filter_id}/matches/{product_listing_id}",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token))
        .json(&serde_json::json!({ "feedback": true }))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to update search filter match feedback: {error}"));
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let has_last_modified = response
        .headers()
        .contains_key(reqwest::header::LAST_MODIFIED);
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store"), cache_control.as_deref());
    assert!(has_last_modified);
    assert_eq!(
        serde_json::json!(product_listing_id.to_string()),
        body["productListingId"]
    );
    assert!(
        body["originEventId"]
            .as_str()
            .is_some_and(|value| value.starts_with("evt_"))
    );
    assert_eq!(serde_json::json!(true), body["feedback"]);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_require_authentication_for_search_filter_routes() {
    let response = reqwest::Client::new()
        .get(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list search filters without auth: {error}"));
    let (status, body) = json_response(response).await;

    assert_problem(
        status,
        &body,
        reqwest::StatusCode::UNAUTHORIZED,
        "INVALID_CREDENTIALS",
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_search_filter_routes_without_required_scope() {
    let user_id = seed_user("USER").await;
    let token = seed_access_token_for(user_id, std::collections::HashSet::new()).await;

    let response = reqwest::Client::new()
        .get(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list search filters without scope: {error}"));
    let (status, body) = json_response(response).await;

    assert_problem(status, &body, reqwest::StatusCode::FORBIDDEN, "FORBIDDEN");

    let response = reqwest::Client::new()
        .get(format!(
            "{}/v1/me/search-filters/{}/matches",
            AURA_API.base_url(),
            UserSearchFilterId::new()
        ))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| {
            panic!("failed to list search filter matches without scope: {error}")
        });
    let (status, body) = json_response(response).await;

    assert_problem(status, &body, reqwest::StatusCode::FORBIDDEN, "FORBIDDEN");
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_noncanonical_search_filter_identifier() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let search_filter_id = UserSearchFilterId::new();

    for invalid_id in [
        ProductListingId::new().to_string(),
        search_filter_id.as_uuid().to_string(),
        "sf_not-a-typeid".to_owned(),
    ] {
        let response = reqwest::Client::new()
            .get(format!(
                "{}/v1/me/search-filters/{invalid_id}",
                AURA_API.base_url()
            ))
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to get invalid search filter: {error}"));
        let (status, body) = json_response(response).await;

        assert_problem(
            status,
            &body,
            reqwest::StatusCode::BAD_REQUEST,
            "INVALID_OBJECT_ID",
        );
    }
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_accept_typed_object_ids_in_search_filter_body_and_response() {
    let user_id = seed_user_with_tier("USER", UserTier::Pro).await;
    let token = search_filters_token(user_id).await;
    let listing_source_id = ListingSourceId::new();
    let product_listing_id = ProductListingId::new();
    let mut body = search_filter_body();
    body["search"]["listingSourceId"] = serde_json::json!([listing_source_id]);
    body["search"]["excludeProductListingId"] = serde_json::json!([product_listing_id]);

    let response = reqwest::Client::new()
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token))
        .json(&body)
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to create typed search filter: {error}"));
    let (status, response_body) = json_response(response).await;

    assert_eq!(
        reqwest::StatusCode::CREATED,
        status,
        "response body: {response_body}"
    );
    assert_eq!(
        serde_json::json!([listing_source_id]),
        response_body["search"]["listingSourceId"]
    );
    assert_eq!(
        serde_json::json!([product_listing_id]),
        response_body["search"]["excludeProductListingId"]
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_return_referenced_listing_sources_on_every_search_filter_response() {
    let user_id = seed_user_with_tier("USER", UserTier::Pro).await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();
    let [included, excluded] = [seed_listing_source().await, seed_listing_source().await]
        .map(|id| ListingSourceId::try_from(id).unwrap_or_else(|error| panic!("{error}")));
    let mut body = search_filter_body();
    body["search"]["listingSourceId"] = serde_json::json!([included]);
    body["search"]["excludeListingSourceId"] = serde_json::json!([excluded]);
    let mut both = [included, excluded];
    both.sort();

    let response = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .json(&body)
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to create search filter: {error}"));
    let (status, created) = json_response(response).await;
    assert_eq!(reqwest::StatusCode::CREATED, status, "{created}");
    assert_eq!(both.to_vec(), listing_source_ids(&created));
    assert!(created["listingSources"][0]["name"].is_string());
    let filter_id = search_filter_id(&created);

    let (_, fetched) = json_response(
        client
            .get(format!(
                "{}/v1/me/search-filters/{filter_id}",
                AURA_API.base_url()
            ))
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to get search filter: {error}")),
    )
    .await;
    assert_eq!(both.to_vec(), listing_source_ids(&fetched));

    let (_, listed) = json_response(
        client
            .get(format!("{}/v1/me/search-filters", AURA_API.base_url()))
            .bearer_auth(String::from(token.clone()))
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to list search filters: {error}")),
    )
    .await;
    assert_eq!(both.to_vec(), listing_source_ids(&listed["items"][0]));

    let patch = |search: serde_json::Value| {
        client
            .patch(format!(
                "{}/v1/me/search-filters/{filter_id}",
                AURA_API.base_url()
            ))
            .bearer_auth(String::from(token.clone()))
            .json(&serde_json::json!({ "search": search }))
            .send()
    };

    let (status, patched) = json_response(
        patch(serde_json::json!({"excludeListingSourceId": []}))
            .await
            .unwrap_or_else(|error| panic!("failed to patch search filter: {error}")),
    )
    .await;
    assert_eq!(reqwest::StatusCode::OK, status, "{patched}");
    assert_eq!(vec![included], listing_source_ids(&patched));

    let (status, patched) = json_response(
        patch(serde_json::json!({"listingSourceId": []}))
            .await
            .unwrap_or_else(|error| panic!("failed to patch search filter: {error}")),
    )
    .await;
    assert_eq!(reqwest::StatusCode::OK, status, "{patched}");
    assert!(listing_source_ids(&patched).is_empty(), "{patched}");
    assert!(
        patched["search"].get("listingSourceId").is_none(),
        "{patched}"
    );
}

fn listing_source_ids(filter: &serde_json::Value) -> Vec<ListingSourceId> {
    serde_json::from_value(
        filter["listingSources"]
            .as_array()
            .unwrap_or_else(|| panic!("listingSources must be an array: {filter}"))
            .iter()
            .map(|source| source["listingSourceId"].clone())
            .collect(),
    )
    .unwrap_or_else(|error| panic!("listingSources IDs must be canonical: {error}"))
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_noncanonical_object_ids_in_search_filter_body() {
    let user_id = seed_user("USER").await;
    let token = search_filters_token(user_id).await;
    let listing_source_id = ListingSourceId::new();
    let product_listing_id = ProductListingId::new();

    for (field, invalid_id) in [
        ("listingSourceId", ProductListingId::new().to_string()),
        ("listingSourceId", listing_source_id.as_uuid().to_string()),
        ("listingSourceId", "ls_not-a-typeid".to_owned()),
        (
            "excludeProductListingId",
            ListingSourceId::new().to_string(),
        ),
        (
            "excludeProductListingId",
            product_listing_id.as_uuid().to_string(),
        ),
        ("excludeProductListingId", "pl_not-a-typeid".to_owned()),
    ] {
        let mut body = search_filter_body();
        body["search"][field] = serde_json::json!([invalid_id]);
        let response = reqwest::Client::new()
            .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
            .bearer_auth(String::from(token.clone()))
            .json(&body)
            .send()
            .await
            .unwrap_or_else(|error| panic!("failed to post invalid search filter: {error}"));
        let (status, response_body) = json_response(response).await;

        assert_problem(
            status,
            &response_body,
            reqwest::StatusCode::BAD_REQUEST,
            "INVALID_OBJECT_ID",
        );
    }
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_preview_search_filter_criteria_without_saving_them() {
    let user_id = seed_user_with_tier("USER", UserTier::Pro).await;
    let token = search_filters_token(user_id).await;
    let client = reqwest::Client::new();

    let response = preview_search_filter(
        &client,
        &token,
        serde_json::json!({ "search": search_filter_body()["search"].clone() }),
    )
    .await;
    let cache_control = response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let (status, body) = json_response(response).await;
    let saved = client
        .get(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token))
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to list search filters after preview: {error}"));
    let (_, saved) = json_response(saved).await;

    assert_eq!(reqwest::StatusCode::OK, status);
    assert_eq!(Some("no-store"), cache_control.as_deref());
    assert_eq!(
        serde_json::json!({ "items": [], "candidateLimitReached": false }),
        body
    );
    assert_eq!(serde_json::json!([]), saved["items"]);
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_reject_preview_criteria_the_users_tier_may_not_save() {
    let user_id = seed_user_with_tier("USER", UserTier::Free).await;
    let token = search_filters_token(user_id).await;

    let response = preview_search_filter(
        &reqwest::Client::new(),
        &token,
        serde_json::json!({
            "search": {
                "language": "en",
                "currency": "EUR",
                "productQuery": ["desk"],
                "enhancedSearchDescription": "Only oak desks"
            }
        }),
    )
    .await;
    let (status, body) = json_response(response).await;

    assert_problem(
        status,
        &body,
        reqwest::StatusCode::UNPROCESSABLE_ENTITY,
        "SEARCH_FILTER_RESTRICTED_FEATURE",
    );
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_require_search_filter_write_scope_to_preview() {
    let user_id = seed_user_with_tier("USER", UserTier::Pro).await;
    let token = seed_access_token_for(
        user_id,
        std::collections::HashSet::from([Scope::SearchFiltersRead]),
    )
    .await;

    let response = preview_search_filter(
        &reqwest::Client::new(),
        &token,
        serde_json::json!({ "search": search_filter_body()["search"].clone() }),
    )
    .await;
    let (status, body) = json_response(response).await;

    assert_problem(status, &body, reqwest::StatusCode::FORBIDDEN, "FORBIDDEN");
}

async fn preview_search_filter(
    client: &reqwest::Client,
    token: &RawAccessToken,
    body: serde_json::Value,
) -> reqwest::Response {
    client
        .post(format!(
            "{}/v1/me/search-filters/preview",
            AURA_API.base_url()
        ))
        .bearer_auth(String::from(token.clone()))
        .json(&body)
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to preview search filter: {error}"))
}

async fn search_filters_token(user_id: user_core::user_id::UserId) -> RawAccessToken {
    seed_access_token_for(
        user_id,
        std::collections::HashSet::from([Scope::SearchFiltersRead, Scope::SearchFiltersWrite]),
    )
    .await
}

async fn create_search_filter(client: &reqwest::Client, token: &RawAccessToken) -> String {
    let response = client
        .post(format!("{}/v1/me/search-filters", AURA_API.base_url()))
        .bearer_auth(String::from(token.clone()))
        .json(&search_filter_body())
        .send()
        .await
        .unwrap_or_else(|error| panic!("failed to create search filter fixture: {error}"));
    let (status, body) = json_response(response).await;

    assert_eq!(reqwest::StatusCode::CREATED, status);
    search_filter_id(&body)
}

async fn seed_search_filter_match(
    user_id: user_core::user_id::UserId,
    filter_id: &str,
) -> (ProductListingId, String, String) {
    let product_listing_id = seed_product().await;
    let pool = get_postgres_client().await;
    let (listing_source_id, source_listing_id, origin_event_id) =
        sqlx::query_as::<_, (uuid::Uuid, String, uuid::Uuid)>(
            "SELECT listing_source_id, source_listing_id, current_event_id FROM product_listings WHERE product_listing_id = $1",
        )
        .bind(uuid::Uuid::from(product_listing_id))
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read product match fixture: {error}"));
    let filter_id = filter_id
        .parse::<UserSearchFilterId>()
        .unwrap_or_else(|error| panic!("invalid search filter fixture ID: {error}"));

    sqlx::query(
        "INSERT INTO search_filter_matches (user_id, user_search_filter_id, product_listing_id, origin_event_id, user_search_filter_name, feedback) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(uuid::Uuid::from(user_id))
    .bind(filter_id.as_uuid())
    .bind(uuid::Uuid::from(product_listing_id))
    .bind(origin_event_id)
    .bind("Desk alerts")
    .bind(false)
    .execute(&pool)
    .await
    .unwrap_or_else(|error| panic!("failed to seed search filter match: {error}"));

    (
        product_listing_id,
        ListingSourceId::try_from(listing_source_id)
            .unwrap_or_else(|error| panic!("invalid listing source fixture ID: {error}"))
            .to_string(),
        source_listing_id,
    )
}

fn search_filter_body() -> serde_json::Value {
    serde_json::json!({
        "name": "Desk alerts",
        "search": {
            "language": "en",
            "currency": "EUR",
            "productQuery": ["desk"]
        }
    })
}

/// Stores `count` copies of an API-created filter in `state`, bypassing the quota. Copying keeps the
/// stored search and embedding that a filter must have to load.
async fn copy_search_filter(
    pool: &sqlx::PgPool,
    template_id: UserSearchFilterId,
    count: usize,
    state: &str,
) -> Vec<UserSearchFilterId> {
    let mut filter_ids = Vec::with_capacity(count);
    for position in 0..count {
        let filter_id = UserSearchFilterId::new();
        sqlx::query(
            "INSERT INTO search_filters (user_search_filter_id, user_id, name, notifications, state, search, enhanced_search_description, embedding, language, currency, version, created, updated, matching_evidence_policy) SELECT $1, user_id, $2, notifications, $3, search, enhanced_search_description, embedding, language, currency, version, created, updated, matching_evidence_policy FROM search_filters WHERE user_search_filter_id = $4",
        )
        .bind(filter_id.as_uuid())
        .bind(format!("{state} copy {position}"))
        .bind(state)
        .bind(template_id.as_uuid())
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("failed to copy search filter as {state}: {error}"));
        filter_ids.push(filter_id);
    }
    filter_ids
}

fn search_filter_id(body: &serde_json::Value) -> String {
    body["userSearchFilterId"]
        .as_str()
        .unwrap_or_else(|| panic!("search filter response is missing ID"))
        .to_owned()
}

#[aura_integration_test(services = [crate::api_support::API_TEST_STATE, BUSINESS_SCHEMA, OPENSEARCH, &AURA_API], isolated = true)]
async fn should_let_administrators_page_and_read_every_users_search_filters() {
    let client = reqwest::Client::new();
    let [first_user, second_user] = [seed_user("USER").await, seed_user("USER").await];
    let first_filter = create_search_filter(&client, &search_filters_token(first_user).await).await;
    let second_filter =
        create_search_filter(&client, &search_filters_token(second_user).await).await;
    let admin_token = seed_access_token_for(
        seed_user("ADMIN").await,
        std::collections::HashSet::from([Scope::SearchFiltersRead]),
    )
    .await;
    let admin_get = |path: String| {
        client
            .get(format!("{}{path}", AURA_API.base_url()))
            .bearer_auth(String::from(admin_token.clone()))
            .send()
    };

    let first_page = admin_get("/v1/admin/search-filters?size=1".to_owned())
        .await
        .unwrap();
    let first_page_cache_control = cache_control(&first_page);
    let (first_status, first_body) = json_response(first_page).await;
    let search_after = first_body["searchAfter"]
        .as_str()
        .unwrap_or_else(|| panic!("first page must continue: {first_body}"))
        .to_owned();
    let (last_status, last_body) = json_response(
        admin_get(format!(
            "/v1/admin/search-filters?size=1&searchAfter={search_after}"
        ))
        .await
        .unwrap(),
    )
    .await;
    let (owner_status, owner_body) = json_response(
        admin_get(format!("/v1/admin/search-filters?userId={first_user}"))
            .await
            .unwrap(),
    )
    .await;
    let detail = admin_get(format!("/v1/admin/search-filters/{second_filter}"))
        .await
        .unwrap();
    let detail_language = detail
        .headers()
        .get(reqwest::header::CONTENT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);
    let (detail_status, detail_body) = json_response(detail).await;
    let missing = admin_get(format!(
        "/v1/admin/search-filters/{}",
        UserSearchFilterId::new()
    ))
    .await
    .unwrap();
    let missing_cache_control = cache_control(&missing);
    let (missing_status, missing_body) = json_response(missing).await;

    assert_eq!(reqwest::StatusCode::OK, first_status);
    assert_eq!(Some("no-store"), first_page_cache_control.as_deref());
    assert_eq!(serde_json::json!(1), first_body["size"]);
    assert_saved_filter_response(&first_body["items"][0]);
    assert_eq!(reqwest::StatusCode::OK, last_status);
    assert!(last_body["searchAfter"].is_null(), "{last_body}");
    let mut traversed = [&first_body, &last_body]
        .map(|page| search_filter_id(&page["items"][0]))
        .to_vec();
    traversed.sort();
    let mut expected = vec![first_filter.clone(), second_filter.clone()];
    expected.sort();
    assert_eq!(expected, traversed);
    assert_eq!(reqwest::StatusCode::OK, owner_status);
    assert_eq!(serde_json::json!(1), owner_body["size"]);
    assert_eq!(
        serde_json::json!(first_filter),
        owner_body["items"][0]["userSearchFilterId"]
    );
    assert_eq!(reqwest::StatusCode::OK, detail_status);
    assert_eq!(Some("en"), detail_language.as_deref());
    assert_eq!(
        serde_json::json!(second_user.to_string()),
        detail_body["userId"]
    );
    assert_saved_filter_response(&detail_body);
    assert_problem(
        missing_status,
        &missing_body,
        reqwest::StatusCode::NOT_FOUND,
        "SEARCH_FILTER_NOT_FOUND",
    );
    assert_eq!(Some("no-store"), missing_cache_control.as_deref());
}

fn cache_control(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}
