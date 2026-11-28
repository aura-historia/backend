use application::error::{box_error, static_error};
use party_core::{party_id::PartyId, party_name::PartyName};
use party_service::ports::managed_party_reader::{
    ManagedPartiesPage, ManagedParty, ManagedPartyAccess, ManagedPartyPosition,
    ManagedPartyReadError, ManagedPartyReader, ManagedPartyReaderFactory,
};
use platform_postgres::SqlxTransaction;
use sqlx::FromRow;
use user_core::user_id::UserId;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxManagedPartyReaderFactory;

struct ManagedPartySqlReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

impl ManagedPartyReaderFactory<SqlxTransaction> for SqlxManagedPartyReaderFactory {
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl ManagedPartyReader + 'tx {
        ManagedPartySqlReader {
            connection: tx.connection(),
        }
    }
}

#[derive(FromRow)]
struct ManagedPartyRow {
    party_id: Uuid,
    name: String,
    partnership_member: bool,
    location_grant: bool,
}

fn invalid(source: application::error::BoxError) -> ManagedPartyReadError {
    ManagedPartyReadError::InvalidReadModel { source }
}

impl TryFrom<ManagedPartyRow> for ManagedParty {
    type Error = ManagedPartyReadError;

    fn try_from(row: ManagedPartyRow) -> Result<Self, Self::Error> {
        let access: Vec<_> = [
            (
                row.partnership_member,
                ManagedPartyAccess::PartnershipMember,
            ),
            (row.location_grant, ManagedPartyAccess::LocationGrant),
        ]
        .into_iter()
        .filter_map(|(present, access)| present.then_some(access))
        .collect();
        if access.is_empty() {
            return Err(invalid(static_error("managed party without access basis")));
        }
        // The keyset compares raw stored names, so a name the constructor would trim cannot
        // continue a page correctly.
        let name = PartyName::try_from(row.name.as_str()).map_err(|e| invalid(box_error(e)))?;
        if name.as_ref() != row.name {
            return Err(invalid(static_error("noncanonical managed-party name")));
        }
        Ok(Self {
            party_id: PartyId::try_from(row.party_id).map_err(|e| invalid(box_error(e)))?,
            name,
            access,
        })
    }
}

#[async_trait::async_trait]
impl ManagedPartyReader for ManagedPartySqlReader<'_> {
    async fn list(
        &mut self,
        user_id: UserId,
        size: u32,
        after: Option<&ManagedPartyPosition>,
    ) -> Result<ManagedPartiesPage, ManagedPartyReadError> {
        if !(1..=100).contains(&size) {
            return Err(ManagedPartyReadError::InvalidReadModel {
                source: static_error("invalid managed-party page size"),
            });
        }
        // The same authority as PartyLocationAccess::can_manage_locations, read in one statement:
        // both bases are aggregated per Party before paging so neither hides the other.
        let rows = sqlx::query_as::<_, ManagedPartyRow>(
            r#"WITH authority AS (
                   SELECT g.party_id, FALSE AS partnership_member, TRUE AS location_grant
                   FROM party_location_management_grants g
                   WHERE g.user_id = $1
                   UNION ALL
                   SELECT p.party_id, TRUE, FALSE
                   FROM partnership_members m
                   JOIN partnerships p ON p.partnership_id = m.partnership_id
                   WHERE m.user_id = $1 AND p.business_state = 'ACTIVE'
               ), managed AS (
                   SELECT party_id,
                          bool_or(partnership_member) AS partnership_member,
                          bool_or(location_grant) AS location_grant
                   FROM authority GROUP BY party_id
               )
               SELECT party.party_id, party.name, managed.partnership_member, managed.location_grant
               FROM managed
               JOIN parties party ON party.party_id = managed.party_id
               WHERE EXISTS (SELECT 1 FROM users u WHERE u.user_id = $1 AND NOT u.suspended)
                 AND ($2::text IS NULL
                      OR (party.name COLLATE "C", party.party_id) > ($2 COLLATE "C", $3::uuid))
               ORDER BY party.name COLLATE "C" ASC, party.party_id ASC
               LIMIT $4"#,
        )
        .bind(user_id.into_uuid())
        .bind(after.map(|position| position.name.as_ref()))
        .bind(after.map(|position| position.party_id.into_uuid()))
        .bind(i64::from(size) + 1)
        .fetch_all(&mut *self.connection)
        .await
        .map_err(|source| ManagedPartyReadError::TemporarilyUnavailable {
            source: box_error(source),
        })?;
        page(rows, size)
    }
}

fn page(
    rows: Vec<ManagedPartyRow>,
    size: u32,
) -> Result<ManagedPartiesPage, ManagedPartyReadError> {
    let mut items = rows
        .into_iter()
        .map(ManagedParty::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    let next = if items.len() > size as usize {
        items.truncate(size as usize);
        items.last().map(|party| ManagedPartyPosition {
            name: party.name.clone(),
            party_id: party.party_id,
        })
    } else {
        None
    };
    Ok(ManagedPartiesPage { items, next })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(partnership_member: bool, location_grant: bool) -> ManagedPartyRow {
        ManagedPartyRow {
            party_id: PartyId::new().into_uuid(),
            name: "Antiques and More".to_owned(),
            partnership_member,
            location_grant,
        }
    }

    #[test]
    fn should_report_every_access_basis_in_stable_order() {
        for (member, grant, expected) in [
            (true, false, vec![ManagedPartyAccess::PartnershipMember]),
            (false, true, vec![ManagedPartyAccess::LocationGrant]),
            (
                true,
                true,
                vec![
                    ManagedPartyAccess::PartnershipMember,
                    ManagedPartyAccess::LocationGrant,
                ],
            ),
        ] {
            assert_eq!(
                expected,
                ManagedParty::try_from(row(member, grant)).unwrap().access
            );
        }
    }

    #[test]
    fn should_fail_closed_on_rows_without_basis_or_with_invalid_identity() {
        for invalid_row in [
            row(false, false),
            ManagedPartyRow {
                party_id: Uuid::new_v4(),
                ..row(true, false)
            },
            ManagedPartyRow {
                name: " ".to_owned(),
                ..row(true, false)
            },
            ManagedPartyRow {
                name: " Zeta".to_owned(),
                ..row(true, false)
            },
        ] {
            assert!(matches!(
                ManagedParty::try_from(invalid_row),
                Err(ManagedPartyReadError::InvalidReadModel { .. })
            ));
        }
    }

    #[test]
    fn should_continue_after_the_last_returned_party_only_when_more_exist() {
        let rows = || vec![row(true, false), row(false, true), row(true, true)];
        let page_of_two = page(rows(), 2).unwrap();
        assert_eq!(2, page_of_two.items.len());
        let next = page_of_two.next.unwrap();
        assert_eq!(page_of_two.items[1].party_id, next.party_id);
        let complete = page(rows(), 3).unwrap();
        assert_eq!(3, complete.items.len());
        assert!(complete.next.is_none());
    }
}
