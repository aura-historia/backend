use application::pagination::Cursor;
use application::transaction::{Transaction, UnitOfWork};
use domain_primitives::sort::SortOrder;
use localization::Language;
use money::Currency;
use platform_postgres::SqlxUnitOfWork;
use product_listing_core::product_listing_search::ProductListingSearch;
use search_filter_core::search_filter_state::SearchFilterState;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use search_filter_core::user_search_filter_name::UserSearchFilterName;
use search_filter_core::{MatchingEvidencePolicy, NewSearchFilter, SearchFilter};
use search_filter_postgres::{SqlxSearchFilterReader, SqlxSearchFilterRepositoryFactory};
use search_filter_service::ports::{
    AdminSearchFilterReader, AdminSearchFilterSearchRequest, AdminSearchFilterSearchScope,
    AdminSearchFilterSort, SearchFilterRepository, SearchFilterRepositoryFactory,
};
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{Duration, OffsetDateTime};
use user_core::user_id::UserId;

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_page_every_users_filters_by_sort_key_with_id_tie_breaks() {
    let pool = get_postgres_client().await;
    let reader = SqlxSearchFilterReader::new(pool.clone());
    let [first_user, second_user] = [seed_user(&pool).await, seed_user(&pool).await];
    let base = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    // Two filters share a timestamp, so only the ID orders them.
    let mut expected = vec![
        seed_filter(&pool, first_user, "ACTIVE", base, base).await,
        seed_filter(&pool, second_user, "ACTIVE", base, base).await,
        seed_filter(
            &pool,
            second_user,
            "INACTIVE_BY_USER",
            base,
            base + Duration::hours(1),
        )
        .await,
    ];
    expected.sort_by_key(|(updated, id)| {
        (
            std::cmp::Reverse(*updated),
            std::cmp::Reverse(id.into_uuid()),
        )
    });
    let scope = scope(None, None, AdminSearchFilterSort::Updated, SortOrder::Desc);

    let mut traversed = Vec::new();
    let mut search_after = None;
    loop {
        let page = reader
            .search(&AdminSearchFilterSearchRequest {
                scope: scope.clone(),
                cursor: Cursor {
                    size: 1,
                    search_after,
                },
            })
            .await
            .unwrap();
        assert!(page.items.len() <= 1);
        traversed.extend(page.items.iter().map(|view| view.search_filter_id));
        search_after = page.cursor.search_after;
        if search_after.is_none() {
            break;
        }
    }

    assert_eq!(
        expected.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
        traversed
    );
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_filter_by_owner_and_state_and_page_by_creation_ascending() {
    let pool = get_postgres_client().await;
    let reader = SqlxSearchFilterReader::new(pool.clone());
    let [owner, other] = [seed_user(&pool).await, seed_user(&pool).await];
    let base = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
    // Creation and update order disagree, so sorting by the wrong column reverses the result.
    let (_, older) = seed_filter(&pool, owner, "ACTIVE", base, base + Duration::hours(2)).await;
    let (_, newer) = seed_filter(&pool, owner, "ACTIVE", base + Duration::hours(1), base).await;
    seed_filter(&pool, owner, "INACTIVE_BY_RESTRICTED_PLAN", base, base).await;
    seed_filter(&pool, other, "ACTIVE", base, base).await;
    let scope = scope(
        Some(owner),
        Some(SearchFilterState::Active),
        AdminSearchFilterSort::Created,
        SortOrder::Asc,
    );

    let mut traversed = Vec::new();
    let mut search_after = None;
    loop {
        let page = reader
            .search(&AdminSearchFilterSearchRequest {
                scope: scope.clone(),
                cursor: Cursor {
                    size: 1,
                    search_after,
                },
            })
            .await
            .unwrap();
        assert!(page.items.iter().all(|view| view.user_id == owner));
        traversed.extend(page.items.iter().map(|view| view.search_filter_id));
        search_after = page.cursor.search_after;
        if search_after.is_none() {
            break;
        }
    }

    assert_eq!(vec![older, newer], traversed);
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_find_any_users_filter_by_id_and_fail_closed_on_invalid_rows() {
    let pool = get_postgres_client().await;
    let reader = SqlxSearchFilterReader::new(pool.clone());
    let owner = seed_user(&pool).await;
    let now = OffsetDateTime::now_utc();
    let (_, id) = seed_filter(&pool, owner, "ACTIVE", now, now).await;

    let found = reader.find_by_id(id).await.unwrap().unwrap();
    let missing = reader.find_by_id(UserSearchFilterId::new()).await.unwrap();
    sqlx::query("UPDATE search_filters SET search='{}'::jsonb WHERE user_search_filter_id=$1")
        .bind(id.into_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let invalid = reader.find_by_id(id).await;

    assert_eq!(owner, found.user_id);
    assert_eq!(None, missing);
    assert!(matches!(
        invalid,
        Err(search_filter_service::ports::SearchFilterReadError::InvalidPersistedState { .. })
    ));
}

fn scope(
    user_id: Option<UserId>,
    state: Option<SearchFilterState>,
    sort: AdminSearchFilterSort,
    order: SortOrder,
) -> AdminSearchFilterSearchScope {
    AdminSearchFilterSearchScope {
        user_id,
        state,
        sort,
        order,
    }
}

async fn seed_user(pool: &sqlx::PgPool) -> UserId {
    let id = UserId::new();
    sqlx::query(
        "INSERT INTO users (user_id, email, tier, role) VALUES ($1, $2, 'ULTIMATE', 'USER')",
    )
    .bind(id.into_uuid())
    .bind(format!("{}@example.test", id.into_uuid()))
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn seed_filter(
    pool: &sqlx::PgPool,
    user_id: UserId,
    state: &str,
    created: OffsetDateTime,
    updated: OffsetDateTime,
) -> (OffsetDateTime, UserSearchFilterId) {
    let filter = SearchFilter::create(NewSearchFilter {
        user_search_filter_id: UserSearchFilterId::new(),
        user_id,
        name: UserSearchFilterName::from("Saved"),
        notifications: true,
        state: SearchFilterState::Active,
        search: ProductListingSearch::new(Language::En, Currency::Eur),
        embedding: None,
        matching_evidence_policy: MatchingEvidencePolicy::EnhancedTextAndFourImages,
        intent_translation: None,
    });
    let unit = SqlxUnitOfWork::new(pool.clone());
    let mut tx = unit.begin().await.unwrap();
    SqlxSearchFilterRepositoryFactory
        .in_transaction(&mut tx)
        .insert(&filter)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE search_filters SET state=$2, created=$3, updated=$4 WHERE user_search_filter_id=$1",
    )
    .bind(filter.id().into_uuid())
    .bind(state)
    .bind(created)
    .bind(updated)
    .execute(pool)
    .await
    .unwrap();
    (updated, filter.id())
}
