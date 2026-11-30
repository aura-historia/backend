use ::application::transaction::{Transaction, UnitOfWork};
use ::platform_postgres::SqlxUnitOfWork;
use serde_email::Email;
use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};
use time::{Date, OffsetDateTime, macros::date};
use user_core::role::UserRole;
use user_core::tier::UserTier;
use user_core::user::{NewUser, User, UserAccount, UserPreferences, UserProfile};
use user_core::user_id::UserId;
use user_postgres::{SqlxUserActivityWriter, SqlxUserRepositoryFactory};
use user_service::ports::{UserActivityWriter, UserRepository, UserRepositoryFactory};

const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_record_the_latest_day_without_changing_version_or_update_time() {
    let pool = get_postgres_client().await;
    let user = insert_user(&pool).await;
    let writer = SqlxUserActivityWriter::new(pool.clone());
    let before = account_row(&pool, user).await;

    record(&writer, user, date!(2026 - 11 - 30)).await;
    let first = account_row(&pool, user).await;
    record(&writer, user, date!(2026 - 11 - 29)).await;
    record(&writer, user, date!(2026 - 11 - 30)).await;
    let late = account_row(&pool, user).await;
    record(&writer, user, date!(2026 - 12 - 01)).await;
    let next = account_row(&pool, user).await;

    assert_eq!(None, before.last_active_on);
    assert_eq!(Some(date!(2026 - 11 - 30)), first.last_active_on);
    assert_eq!(Some(date!(2026 - 11 - 30)), late.last_active_on);
    assert_eq!(Some(date!(2026 - 12 - 01)), next.last_active_on);
    for row in [first, late, next] {
        assert_eq!((before.version, before.updated), (row.version, row.updated));
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_record_nothing_for_a_missing_user() {
    let pool = get_postgres_client().await;
    let writer = SqlxUserActivityWriter::new(pool.clone());

    record(&writer, UserId::new(), date!(2026 - 11 - 30)).await;

    let recorded: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE last_active_on IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap_or_else(|error| panic!("failed to count users: {error}"));
    assert_eq!(0, recorded);
}

#[derive(sqlx::FromRow)]
struct AccountRow {
    version: i64,
    updated: OffsetDateTime,
    last_active_on: Option<Date>,
}

async fn account_row(pool: &sqlx::PgPool, user_id: UserId) -> AccountRow {
    sqlx::query_as("SELECT version, updated, last_active_on FROM users WHERE user_id = $1")
        .bind(user_id.into_uuid())
        .fetch_one(pool)
        .await
        .unwrap_or_else(|error| panic!("failed to read user: {error}"))
}

async fn record(writer: &SqlxUserActivityWriter, user_id: UserId, day: Date) {
    if let Err(error) = writer.record_active_day(user_id, day).await {
        panic!("failed to record activity: {error}");
    }
}

async fn insert_user(pool: &sqlx::PgPool) -> UserId {
    let user = match User::create(NewUser {
        id: UserId::new(),
        email: Email::try_from("user-activity@example.com")
            .unwrap_or_else(|error| panic!("invalid test email: {error}")),
        profile: UserProfile {
            first_name: None,
            last_name: None,
        },
        preferences: UserPreferences {
            language: None,
            currency: None,
            measurement_unit: None,
            show_unassessed_or_sensitive_content: false,
        },
        account: UserAccount {
            tier: UserTier::Free,
            role: UserRole::User,
            stripe_customer_id: None,
        },
    }) {
        Ok(user) => user,
        Err(error) => panic!("failed to create user: {error}"),
    };
    let unit_of_work = SqlxUnitOfWork::new(pool.clone());
    let mut tx = unit_of_work
        .begin()
        .await
        .unwrap_or_else(|error| panic!("failed to begin transaction: {error}"));
    if let Err(error) = SqlxUserRepositoryFactory::new()
        .in_transaction(&mut tx)
        .insert(&user)
        .await
    {
        panic!("failed to insert user: {error}");
    }
    tx.commit()
        .await
        .unwrap_or_else(|error| panic!("failed to commit transaction: {error}"));
    user.id()
}
