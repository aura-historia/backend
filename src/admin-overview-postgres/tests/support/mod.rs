//! Seeds business rows for the admin overview reader tests.

#![allow(dead_code)]

use serde_json::json;
use uuid::Uuid;

pub async fn execute(pool: &sqlx::PgPool, statement: &'static str) {
    if let Err(error) = sqlx::query(statement).execute(pool).await {
        panic!("failed to execute `{statement}`: {error}");
    }
}

pub async fn seed_party(pool: &sqlx::PgPool) -> Uuid {
    let party_id = Uuid::now_v7();
    let result =
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(party_id)
            .bind(format!("party-{}", Uuid::new_v4().simple()))
            .bind("Admin overview party")
            .execute(pool)
            .await;
    if let Err(error) = result {
        panic!("failed to seed party: {error}");
    }
    party_id
}

/// The ListingSource attributes the overviews group by.
#[derive(Debug, Clone, Copy)]
pub struct SourceSeed<'a> {
    pub listing_source_type: &'a str,
    pub platform_technology: Option<&'a str>,
}

impl SourceSeed<'_> {
    pub const DEALER: Self = Self {
        listing_source_type: "DEALER",
        platform_technology: None,
    };
}

pub async fn seed_listing_source(
    pool: &sqlx::PgPool,
    party_id: Uuid,
    seed: SourceSeed<'_>,
) -> Uuid {
    let listing_source_id = Uuid::now_v7();
    let result = sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type, platform_technology) VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(listing_source_id)
        .bind(format!("source-{}", Uuid::new_v4().simple()))
        .bind("Admin overview source")
        .bind(party_id)
        .bind(seed.listing_source_type)
        .bind(seed.platform_technology)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed listing source: {error}");
    }
    listing_source_id
}

/// Locates a ListingSource through an active location of its operator with
/// business-association evidence, as an administrator's location default does.
pub async fn locate_listing_source(
    pool: &sqlx::PgPool,
    listing_source_id: Uuid,
    party_id: Uuid,
    country: &str,
) {
    let party_location_id = Uuid::now_v7();
    let location_result = sqlx::query(
            "INSERT INTO party_locations (party_location_id, party_id, label, geography, lifecycle, created_actor, updated_actor) VALUES ($1, $2, 'Shop', $3, 'ACTIVE', 'test', 'test')",
        )
        .bind(party_location_id)
        .bind(party_id)
        .bind(json!({ "country": country }))
        .execute(pool)
        .await;
    if let Err(error) = location_result {
        panic!("failed to seed party location: {error}");
    }
    let default_result = sqlx::query(
            "INSERT INTO listing_source_location_defaults (listing_source_id, party_id, party_location_id, business_evidence, revision, updated_actor) VALUES ($1, $2, $3, $4, 2, 'test')",
        )
        .bind(listing_source_id)
        .bind(party_id)
        .bind(party_location_id)
        .bind(json!({ "reference": "https://example.test/imprint", "scope": "ASSOCIATED_BUSINESS" }))
        .execute(pool)
        .await;
    if let Err(error) = default_result {
        panic!("failed to seed listing source location default: {error}");
    }
}

/// The ProductListing facts the overviews measure; [`ListingSeed::ACTIVE`] has none of them.
#[derive(Debug, Clone, Copy)]
pub struct ListingSeed<'a> {
    pub lifecycle: &'a str,
    pub availability: Option<&'a str>,
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub images: usize,
    /// `MONETARY`, `RANGE` or `ON_REQUEST`.
    pub price_kind: Option<&'a str>,
    pub embedded: bool,
    pub created_hours_ago: i32,
}

impl ListingSeed<'_> {
    pub const ACTIVE: Self = Self {
        lifecycle: "ACTIVE",
        availability: None,
        title: None,
        description: None,
        images: 0,
        price_kind: None,
        embedded: false,
        created_hours_ago: 0,
    };

    pub const WITHDRAWN: Self = Self {
        lifecycle: "WITHDRAWN",
        ..Self::ACTIVE
    };
}

/// A seeded ProductListing and the event it was discovered with.
#[derive(Debug, Clone, Copy)]
pub struct SeededListing {
    pub product_listing_id: Uuid,
    pub event_id: Uuid,
}

pub async fn seed_product_listing(
    pool: &sqlx::PgPool,
    listing_source_id: Uuid,
    seed: ListingSeed<'_>,
) -> SeededListing {
    let product_listing_id = Uuid::now_v7();
    let event_id = Uuid::now_v7();
    let slug_suffix = Uuid::new_v4().simple().to_string();
    let product_listing_slug_id = format!("listing-{}", &slug_suffix[..6]);
    let images: Vec<String> = (0..seed.images)
        .map(|index| format!("https://example.test/image-{index}.jpg"))
        .collect();
    let (price_amount, price_max_amount, price_currency) = match seed.price_kind {
        Some("MONETARY") => (Some(10_000_i64), None, Some("EUR")),
        Some("RANGE") => (Some(10_000_i64), Some(20_000_i64), Some("EUR")),
        _ => (None, None, None),
    };
    let embedding = seed.embedded.then(|| vec![0.5_f32; 768]);
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => panic!("failed to begin product listing seed transaction: {error}"),
    };
    let listing_result = sqlx::query(
            "INSERT INTO product_listings (product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id, embedding_source_event_id, listing_source_id, source_listing_id, lifecycle, availability, url, title_text, title_language, description_text, description_language, product_images, price_kind, price_amount, price_max_amount, price_currency, embedding, created) VALUES ($1, $2, $3, $3, $3, $4, $5, $6, $7, 'https://example.test/listing', $8, CASE WHEN $8::text IS NULL THEN NULL ELSE 'de' END, $9, CASE WHEN $9::text IS NULL THEN NULL ELSE 'de' END, $10, $11, $12, $13, $14, $15, date_trunc('milliseconds', now()) - make_interval(hours => $16))",
        )
        .bind(product_listing_id)
        .bind(product_listing_slug_id)
        .bind(event_id)
        .bind(listing_source_id)
        .bind(product_listing_id.to_string())
        .bind(seed.lifecycle)
        .bind(seed.availability)
        .bind(seed.title)
        .bind(seed.description)
        .bind(json!(images))
        .bind(seed.price_kind)
        .bind(price_amount)
        .bind(price_max_amount)
        .bind(price_currency)
        .bind(embedding)
        .bind(seed.created_hours_ago)
        .execute(&mut *transaction)
        .await;
    if let Err(error) = listing_result {
        panic!("failed to seed product listing: {error}");
    }
    let event_result = sqlx::query(
            "INSERT INTO product_listing_events (event_id, product_listing_id, event_type, event_group, event_type_schema_version, payload, event_time) VALUES ($1, $2, 'PRODUCT_LISTING_DISCOVERED', 'DOMAIN', 1, $3, now())",
        )
        .bind(event_id)
        .bind(product_listing_id)
        .bind(json!({}))
        .execute(&mut *transaction)
        .await;
    if let Err(error) = event_result {
        panic!("failed to seed product listing event: {error}");
    }
    if let Err(error) = transaction.commit().await {
        panic!("failed to commit product listing seed transaction: {error}");
    }
    SeededListing {
        product_listing_id,
        event_id,
    }
}

/// Seeds listings numbered `first..=last` with one discovery event each.
pub async fn seed_product_listings_in_bulk(
    pool: &sqlx::PgPool,
    listing_source_id: Uuid,
    (first, last): (i64, i64),
    lifecycle: &str,
    availability: Option<&str>,
) {
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => panic!("failed to begin bulk product listing seed transaction: {error}"),
    };
    let listings_result = sqlx::query(
            "INSERT INTO product_listings (product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id, embedding_source_event_id, listing_source_id, source_listing_id, lifecycle, availability, url) SELECT md5('listing-' || n)::uuid, 'bulk-listing-' || n || '-' || substr(md5(n::text), 1, 6), md5('event-' || n)::uuid, md5('event-' || n)::uuid, md5('event-' || n)::uuid, $3, 'bulk-' || n, $4, $5, 'https://example.test/listing' FROM generate_series($1::bigint, $2::bigint) n",
        )
        .bind(first)
        .bind(last)
        .bind(listing_source_id)
        .bind(lifecycle)
        .bind(availability)
        .execute(&mut *transaction)
        .await;
    if let Err(error) = listings_result {
        panic!("failed to bulk seed product listings: {error}");
    }
    let events_result = sqlx::query(
            "INSERT INTO product_listing_events (event_id, product_listing_id, event_type, event_group, event_type_schema_version, payload, event_time) SELECT md5('event-' || n)::uuid, md5('listing-' || n)::uuid, 'PRODUCT_LISTING_DISCOVERED', 'DOMAIN', 1, '{}'::jsonb, now() FROM generate_series($1::bigint, $2::bigint) n",
        )
        .bind(first)
        .bind(last)
        .execute(&mut *transaction)
        .await;
    if let Err(error) = events_result {
        panic!("failed to bulk seed product listing events: {error}");
    }
    // Report the inserts to the cumulative statistics at commit, not up to 10 s later when idle.
    let flush_result = sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(&mut *transaction)
        .await;
    if let Err(error) = flush_result {
        panic!("failed to request a statistics flush: {error}");
    }
    if let Err(error) = transaction.commit().await {
        panic!("failed to commit bulk product listing seed transaction: {error}");
    }
}

/// Committed inserts reach the cumulative statistics asynchronously; ANALYZE must run after
/// them, or their late report would be added on top of the live count it measured.
pub async fn wait_for_reported_inserts(pool: &sqlx::PgPool, expected: i64) {
    for _ in 0..300 {
        let reported = sqlx::query_scalar::<_, i64>(
            "SELECT n_tup_ins FROM pg_stat_user_tables WHERE relid = 'product_listings'::regclass",
        )
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read insert statistics: {error}"));
        if reported >= expected {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("product listing inserts were not reported to the cumulative statistics");
}

/// The User attributes the overviews count; [`UserSeed::FREE`] is a plain free user.
#[derive(Debug, Clone, Copy)]
pub struct UserSeed<'a> {
    pub tier: &'a str,
    pub role: &'a str,
    pub suspended: bool,
    pub stripe_customer: bool,
    pub marketing_email_consent: bool,
    /// When the consent last changed; `None` when it never did.
    pub consent_changed_hours_ago: Option<i32>,
    pub language: Option<&'a str>,
    pub currency: Option<&'a str>,
    pub measurement_unit: Option<&'a str>,
    pub shows_sensitive_content: bool,
    pub created_hours_ago: i32,
}

impl UserSeed<'_> {
    pub const FREE: Self = Self {
        tier: "FREE",
        role: "USER",
        suspended: false,
        stripe_customer: false,
        marketing_email_consent: false,
        consent_changed_hours_ago: None,
        language: None,
        currency: None,
        measurement_unit: None,
        shows_sensitive_content: false,
        created_hours_ago: 1_000,
    };
}

pub async fn seed_user(pool: &sqlx::PgPool, seed: UserSeed<'_>) -> Uuid {
    let user_id = Uuid::now_v7();
    let result = sqlx::query(
            "INSERT INTO users (user_id, email, tier, role, suspended, stripe_customer_id, marketing_email_consent, marketing_email_consent_revision, marketing_email_consent_changed_at, language, currency, measurement_unit, show_unassessed_or_sensitive_content, created) VALUES ($1, $2, $3, $4, $5, $6, $7, CASE WHEN $8::integer IS NULL THEN 0 ELSE 1 END, now() - make_interval(hours => $8), $9, $10, $11, $12, now() - make_interval(hours => $13))",
        )
        .bind(user_id)
        .bind(format!("{user_id}@admin-overview.test"))
        .bind(seed.tier)
        .bind(seed.role)
        .bind(seed.suspended)
        .bind(seed.stripe_customer.then(|| format!("cus_{}", user_id.simple())))
        .bind(seed.marketing_email_consent)
        .bind(seed.consent_changed_hours_ago)
        .bind(seed.language)
        .bind(seed.currency)
        .bind(seed.measurement_unit)
        .bind(seed.shows_sensitive_content)
        .bind(seed.created_hours_ago)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed user: {error}");
    }
    user_id
}

/// The saved-search attributes the overviews count; [`SearchFilterSeed::active`] matches a
/// text query with notifications on.
#[derive(Debug, Clone)]
pub struct SearchFilterSeed {
    pub state: &'static str,
    pub notifications: bool,
    pub matching_evidence_policy: &'static str,
    pub language: &'static str,
    /// The persisted search document; the overviews read only its criteria keys.
    pub search: serde_json::Value,
    pub enhanced_description: Option<&'static str>,
    pub intent_preparation: IntentPreparationSeed,
    pub intent_translation_attempted: bool,
    pub created_hours_ago: i32,
}

/// The stored intent preparation; the overviews read only whether it lists requirements.
#[derive(Debug, Clone, Copy)]
pub enum IntentPreparationSeed {
    Current,
    /// Prepared before match requirements existed, so the backfill prepares it again.
    Legacy,
    Missing,
}

impl IntentPreparationSeed {
    fn json(&self) -> Option<serde_json::Value> {
        match self {
            Self::Current => Some(json!({ "requirements": [] })),
            Self::Legacy => Some(json!({})),
            Self::Missing => None,
        }
    }
}

impl SearchFilterSeed {
    pub fn active() -> Self {
        Self {
            state: "ACTIVE",
            notifications: true,
            matching_evidence_policy: "TEXT_ONLY",
            language: "de",
            search: search_document(json!({})),
            enhanced_description: None,
            intent_preparation: IntentPreparationSeed::Current,
            intent_translation_attempted: false,
            created_hours_ago: 1_000,
        }
    }
}

/// A persisted search document with a text query and no other criteria, overridden by
/// `criteria`.
pub fn search_document(criteria: serde_json::Value) -> serde_json::Value {
    let mut search = json!({
        "language": "de",
        "currency": "EUR",
        "product_listing_query": ["vase"],
        "enhanced_search_description": null,
        "exclude_product_listing_id_query": [],
        "listing_source_id_query": [],
        "exclude_listing_source_id_query": [],
        "auction_id_query": [],
        "price_query": null,
        "availability_query": null,
        "created_query": null,
        "updated_query": null,
        "lot_bidding_opens_query": null,
        "lot_scheduled_closes_query": null,
    });
    if let (Some(search), Some(criteria)) = (search.as_object_mut(), criteria.as_object()) {
        for (key, value) in criteria {
            search.insert(key.clone(), value.clone());
        }
    }
    search
}

pub async fn seed_search_filter(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    seed: SearchFilterSeed,
) -> Uuid {
    let user_search_filter_id = Uuid::now_v7();
    let embedding = seed.enhanced_description.map(|_| vec![0.5_f32; 768]);
    let result = sqlx::query(
            "INSERT INTO search_filters (user_search_filter_id, user_id, name, notifications, state, search, enhanced_search_description, embedding, language, currency, matching_evidence_policy, intent_translation, intent_translation_attempted, created) VALUES ($1, $2, 'Vases', $3, $4, $5, $6, $7, $8, 'EUR', $9, $10::jsonb, CASE WHEN $11 THEN now() END, now() - make_interval(hours => $12))",
        )
        .bind(user_search_filter_id)
        .bind(user_id)
        .bind(seed.notifications)
        .bind(seed.state)
        .bind(seed.search)
        .bind(seed.enhanced_description)
        .bind(embedding)
        .bind(seed.language)
        .bind(seed.matching_evidence_policy)
        .bind(seed.intent_preparation.json())
        .bind(seed.intent_translation_attempted)
        .bind(seed.created_hours_ago)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed search filter: {error}");
    }
    user_search_filter_id
}

/// A saved-search match of `listing`, created `created_hours_ago` with the user's `feedback`.
pub async fn seed_search_filter_match(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    user_search_filter_id: Uuid,
    listing: SeededListing,
    feedback: Option<bool>,
    created_hours_ago: i32,
) {
    let result = sqlx::query(
            "INSERT INTO search_filter_matches (user_id, user_search_filter_id, product_listing_id, origin_event_id, feedback, created) VALUES ($1, $2, $3, $4, $5, now() - make_interval(hours => $6))",
        )
        .bind(user_id)
        .bind(user_search_filter_id)
        .bind(listing.product_listing_id)
        .bind(listing.event_id)
        .bind(feedback)
        .bind(created_hours_ago)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed search filter match: {error}");
    }
}

/// The watchlist attributes the overviews count; [`WatchlistSeed::ACTIVE`] notifies.
#[derive(Debug, Clone, Copy)]
pub struct WatchlistSeed<'a> {
    pub state: &'a str,
    pub notifications: bool,
    pub created_hours_ago: i32,
}

impl WatchlistSeed<'_> {
    pub const ACTIVE: Self = Self {
        state: "ACTIVE",
        notifications: true,
        created_hours_ago: 1_000,
    };
}

pub async fn seed_watchlist_entry(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    listing: SeededListing,
    seed: WatchlistSeed<'_>,
) {
    let result = sqlx::query(
            "INSERT INTO product_listing_watchlist (user_id, product_listing_id, notifications, state, active_since, notifications_enabled_since, created) VALUES ($1, $2, $3, $4, CASE WHEN $4 = 'ACTIVE' THEN now() END, CASE WHEN $3 THEN now() END, now() - make_interval(hours => $5))",
        )
        .bind(user_id)
        .bind(listing.product_listing_id)
        .bind(seed.notifications)
        .bind(seed.state)
        .bind(seed.created_hours_ago)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed watchlist entry: {error}");
    }
}

/// A watchlist notification of `kind` about `listing`, created `created_hours_ago`.
pub async fn seed_watchlist_notification(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    listing: SeededListing,
    kind: &str,
    created_hours_ago: i32,
) {
    let result = sqlx::query(
            "INSERT INTO notifications (notification_id, user_id, kind, origin_event_id, product_listing_id, payload, created) VALUES ($1, $2, $3, $4, $5, '{}'::jsonb, now() - make_interval(hours => $6))",
        )
        .bind(Uuid::now_v7())
        .bind(user_id)
        .bind(kind)
        .bind(listing.event_id)
        .bind(listing.product_listing_id)
        .bind(created_hours_ago)
        .execute(pool)
        .await;
    if let Err(error) = result {
        panic!("failed to seed watchlist notification: {error}");
    }
}
