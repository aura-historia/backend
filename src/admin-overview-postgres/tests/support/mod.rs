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

pub async fn seed_product_listing(
    pool: &sqlx::PgPool,
    listing_source_id: Uuid,
    seed: ListingSeed<'_>,
) {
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
