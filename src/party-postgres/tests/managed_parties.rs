use application::operation_context::{
    CorrelationId, CredentialCapability, OperationContext, Principal, RequestId,
};
use party_core::party_id::PartyId;
use party_postgres::SqlxManagedPartyReaderFactory;
use party_service::{
    ports::managed_party_reader::ManagedPartyAccess, use_cases::queries::list_managed_parties::*,
};
use platform_postgres::SqlxUnitOfWork;
use sqlx::PgPool;
use test_api::{IntegrationTestService, aura_integration_test, get_postgres_client};
use user_core::user_id::UserId;
use uuid::Uuid;

const BUSINESS_SCHEMA: test_api::Postgres = test_api::Postgres::new("migrations");

fn context(user_id: UserId) -> OperationContext {
    OperationContext {
        principal: Principal::DelegatedUser {
            user_id,
            capabilities: [CredentialCapability::PartiesRead].into(),
        },
        request_id: RequestId::new("managed-parties-test"),
        correlation_id: CorrelationId::new("managed-parties-test"),
    }
}

async fn party(pool: &PgPool, name: &str) -> PartyId {
    let id = PartyId::new();
    sqlx::query("INSERT INTO parties(party_id,party_slug_id,name) VALUES ($1,$2,$3)")
        .bind(id.into_uuid())
        .bind(format!("managed-{}", id.as_uuid().simple()))
        .bind(name)
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn user(pool: &PgPool) -> UserId {
    let id = UserId::new();
    sqlx::query("INSERT INTO users(user_id,email,tier,role) VALUES ($1,$2,'FREE','USER')")
        .bind(id.into_uuid())
        .bind(format!("{}@example.test", id.as_uuid().simple()))
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn partnership(pool: &PgPool, party_id: PartyId, members: &[UserId]) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query("INSERT INTO partnerships(partnership_id,party_id) VALUES ($1,$2)")
        .bind(id)
        .bind(party_id.into_uuid())
        .execute(pool)
        .await
        .unwrap();
    for member in members {
        sqlx::query("INSERT INTO partnership_members(user_id,partnership_id) VALUES ($1,$2)")
            .bind(member.into_uuid())
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }
    id
}

async fn grant(pool: &PgPool, party_id: PartyId, user_id: UserId) {
    sqlx::query(
        "INSERT INTO party_location_management_grants(party_id,user_id,granted_actor) \
         VALUES ($1,$2,'system:test')",
    )
    .bind(party_id.into_uuid())
    .bind(user_id.into_uuid())
    .execute(pool)
    .await
    .unwrap();
}

async fn execute(pool: &PgPool, sql: &'static str, id: Uuid) {
    sqlx::query(sql).bind(id).execute(pool).await.unwrap();
}

async fn managed(pool: &PgPool, user_id: UserId) -> Vec<(PartyId, Vec<ManagedPartyAccess>)> {
    let handler = ListManagedPartiesHandler::new(
        SqlxUnitOfWork::new(pool.clone()),
        SqlxManagedPartyReaderFactory,
    );
    let mut request = ListManagedPartiesRequest {
        size: 1,
        after: None,
    };
    let mut parties = Vec::new();
    loop {
        let page = handler.execute(&context(user_id), request).await.unwrap();
        assert!(page.items.len() <= 1);
        parties.extend(
            page.items
                .into_iter()
                .map(|party| (party.party_id, party.access)),
        );
        let Some(next) = page.next else {
            return parties;
        };
        request = ListManagedPartiesRequest {
            size: 1,
            after: Some(next),
        };
    }
}

#[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
async fn should_list_current_member_and_grant_parties_by_name_and_drop_revoked_authority() {
    let pool = get_postgres_client().await;
    let user_id = user(&pool).await;
    let other_user = user(&pool).await;
    // Bytewise name order: uppercase sorts before lowercase.
    let member_only = party(&pool, "Antiques and More").await;
    let grant_only = party(&pool, "Zebra Antiques").await;
    let both = party(&pool, "Bric-a-brac").await;
    let dissolved = party(&pool, "Closed Shop").await;
    let foreign = party(&pool, "Another Partner").await;
    let unmanaged = party(&pool, "Unrelated").await;
    let member_partnership = partnership(&pool, member_only, &[user_id]).await;
    let both_partnership = partnership(&pool, both, &[user_id]).await;
    let dissolved_partnership = partnership(&pool, dissolved, &[user_id]).await;
    partnership(&pool, foreign, &[other_user]).await;
    partnership(&pool, unmanaged, &[]).await;
    grant(&pool, grant_only, user_id).await;
    grant(&pool, both, user_id).await;
    grant(&pool, foreign, other_user).await;
    execute(
        &pool,
        "UPDATE partnerships SET business_state='DISSOLVED' WHERE partnership_id=$1",
        dissolved_partnership,
    )
    .await;

    use ManagedPartyAccess::{LocationGrant, PartnershipMember};
    assert_eq!(
        vec![
            (member_only, vec![PartnershipMember]),
            (both, vec![PartnershipMember, LocationGrant]),
            (grant_only, vec![LocationGrant]),
        ],
        managed(&pool, user_id).await
    );

    // Revoking one basis keeps the other; revoking the last removes the Party.
    execute(
        &pool,
        "DELETE FROM partnership_members WHERE partnership_id=$1",
        both_partnership,
    )
    .await;
    sqlx::query("DELETE FROM party_location_management_grants WHERE party_id=$1 AND user_id=$2")
        .bind(grant_only.into_uuid())
        .bind(user_id.into_uuid())
        .execute(&pool)
        .await
        .unwrap();
    execute(
        &pool,
        "UPDATE partnerships SET business_state='DISSOLVED' WHERE partnership_id=$1",
        member_partnership,
    )
    .await;
    assert_eq!(
        vec![(both, vec![LocationGrant])],
        managed(&pool, user_id).await
    );

    execute(
        &pool,
        "UPDATE users SET suspended=true WHERE user_id=$1",
        user_id.into_uuid(),
    )
    .await;
    assert!(managed(&pool, user_id).await.is_empty());
    assert!(managed(&pool, user(&pool).await).await.is_empty());
}
