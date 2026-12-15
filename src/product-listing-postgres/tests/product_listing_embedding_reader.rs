use application::transaction::{Transaction, UnitOfWork};
use platform_postgres::SqlxUnitOfWork;
use product_listing_core::product_listing_id::ProductListingId;
use product_listing_core::product_listing_slug_id::ProductListingSlugId;
use product_listing_postgres::SqlxProductListingEmbeddingReaderFactory;
use product_listing_service::ports::{
    ProductListingEmbedding, ProductListingEmbeddingLookup, ProductListingEmbeddingReader,
    ProductListingEmbeddingReaderFactory,
};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");
const EMBEDDING_DIMENSIONS: usize = 768;

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_find_no_similarity_seed_of_a_taken_down_listing_until_lifted() {
    let pool = get_postgres_client().await;
    let (product_listing_id, title_slug_id) = insert_embedded_product(&pool).await;
    let lookups = [
        ProductListingEmbeddingLookup::ById(product_listing_id),
        ProductListingEmbeddingLookup::ByTitleSlug(title_slug_id),
    ];
    // A withdrawn listing keeps its embedding and its seed: only a takedown hides it.
    sqlx::query("UPDATE product_listings SET lifecycle = 'WITHDRAWN', availability = NULL WHERE product_listing_id = $1")
        .bind(product_listing_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("withdraw listing: {error}"));
    for lookup in lookups.clone() {
        assert!(
            find_embedding(&pool, &lookup).await.is_some(),
            "withdrawn seed is missing: {lookup:?}"
        );
    }

    set_taken_down(&pool, product_listing_id, true).await;

    for lookup in lookups.clone() {
        assert_eq!(None, find_embedding(&pool, &lookup).await, "{lookup:?}");
    }

    set_taken_down(&pool, product_listing_id, false).await;
    for lookup in lookups {
        let seed = find_embedding(&pool, &lookup)
            .await
            .unwrap_or_else(|| panic!("seed of the lifted listing is missing: {lookup:?}"));
        assert_eq!(product_listing_id, seed.product_listing_id);
        assert_eq!(
            Some(EMBEDDING_DIMENSIONS),
            seed.embedding.map(|embedding| embedding.len())
        );
    }
}

async fn find_embedding(
    pool: &sqlx::PgPool,
    lookup: &ProductListingEmbeddingLookup,
) -> Option<ProductListingEmbedding> {
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin transaction: {error}"));
    let seed = SqlxProductListingEmbeddingReaderFactory::new()
        .in_transaction(&mut tx)
        .find_embedding(lookup)
        .await
        .unwrap_or_else(|error| panic!("read embedding: {error:?}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit transaction: {error}"));
    seed
}

/// Marks the listing taken down, or lifts its takedown, the way the takedown commands leave it.
async fn set_taken_down(pool: &sqlx::PgPool, product_listing_id: ProductListingId, down: bool) {
    let statement = if down {
        "UPDATE product_listings SET lifecycle = 'WITHDRAWN', availability = NULL, takedown_reason = 'ADMIN', taken_down_at = now(), taken_down_by = gen_random_uuid() WHERE product_listing_id = $1"
    } else {
        "UPDATE product_listings SET lifecycle = 'ACTIVE', takedown_reason = NULL, taken_down_at = NULL, taken_down_by = NULL WHERE product_listing_id = $1"
    };
    sqlx::query(statement)
        .bind(product_listing_id.as_uuid())
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("set takedown: {error}"));
}

async fn insert_embedded_product(pool: &sqlx::PgPool) -> (ProductListingId, ProductListingSlugId) {
    let product_listing_id = ProductListingId::new();
    let event_id = uuid::Uuid::now_v7();
    let party_id = uuid::Uuid::now_v7();
    let listing_source_id = uuid::Uuid::now_v7();
    let title_slug_id = ProductListingSlugId::raw(&format!(
        "embedding-seed-{}",
        &product_listing_id.as_uuid().simple().to_string()[26..]
    ))
    .unwrap_or_else(|error| panic!("valid title slug: {error}"));
    let embedding = vec![0.1_f32; EMBEDDING_DIMENSIONS];
    let mut tx = pool
        .begin()
        .await
        .unwrap_or_else(|error| panic!("begin seed: {error}"));
    sqlx::query(
        "INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, 'Embedding party')",
    )
    .bind(party_id)
    .bind(format!("embedding-party-{party_id}"))
    .execute(&mut *tx)
    .await
    .unwrap_or_else(|error| panic!("seed party: {error}"));
    sqlx::query("INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, 'Embedding source', $3, 'DEALER')")
        .bind(listing_source_id)
        .bind(format!("embedding-source-{listing_source_id}"))
        .bind(party_id)
        .execute(&mut *tx)
        .await
        .unwrap_or_else(|error| panic!("seed listing source: {error}"));
    sqlx::query("INSERT INTO product_listings (product_listing_id, product_listing_title_slug_id, current_event_id, content_source_event_id, embedding_source_event_id, listing_source_id, source_listing_id, availability, lifecycle, url, product_images, embedding) VALUES ($1, $2, $3, $3, $3, $4, $5, 'AVAILABLE', 'ACTIVE', 'https://example.test/product', '[]', $6)")
        .bind(product_listing_id.into_uuid())
        .bind(title_slug_id.as_ref())
        .bind(event_id)
        .bind(listing_source_id)
        .bind(product_listing_id.to_string())
        .bind(embedding)
        .execute(&mut *tx)
        .await
        .unwrap_or_else(|error| panic!("seed product listing: {error}"));
    sqlx::query("INSERT INTO product_listing_events (event_id, product_listing_id, event_type, event_group, event_type_schema_version, payload, event_time) VALUES ($1, $2, 'PRODUCT_LISTING_DISCOVERED', 'DOMAIN', 1, $3, now())")
        .bind(event_id)
        .bind(product_listing_id.into_uuid())
        .bind(serde_json::json!({
            "listingSourceId": listing_source_id.to_string(),
            "sourceListingId": product_listing_id.to_string(),
            "title": null,
            "description": null,
            "pricing": {"price": null, "priceEstimateMin": null, "priceEstimateMax": null},
            "availability": "AVAILABLE",
            "url": "https://example.test/product",
            "imageCount": 0,
            "auction": null
        }))
        .execute(&mut *tx)
        .await
        .unwrap_or_else(|error| panic!("seed discovery event: {error}"));
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("commit seed: {error}"));
    (product_listing_id, title_slug_id)
}
