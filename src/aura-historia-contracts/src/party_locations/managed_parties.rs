//! The caller's own Party-location management context (`GET /v1/me/parties`).
use crate::product_listing_management::QueryInputError;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use party_core::{party_id::PartyId, party_name::PartyName};
use party_service::{
    ports::managed_party_reader::{ManagedParty, ManagedPartyAccess, ManagedPartyPosition},
    use_cases::queries::list_managed_parties::{
        ListManagedPartiesRequest, ListManagedPartiesResult, ManagedPartiesContinuation,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use user_core::user_id::UserId;

const ORDER: &str = "name-c-asc-id-asc";
const VERSION: u8 = 1;
const MAX_CONTINUATION_BYTES: usize = 4096;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManagedPartiesQuery {
    /// Defaults to 50. Allowed range is 1 through 100.
    #[schemars(range(min = 1, max = 100))]
    pub size: Option<u32>,
    /// Opaque continuation bound to the authenticated actor and Party ordering.
    #[schemars(length(max = 4096))]
    pub after: Option<String>,
}

impl ManagedPartiesQuery {
    pub fn into_request(self) -> Result<ListManagedPartiesRequest, QueryInputError> {
        let size = self.size.unwrap_or(50);
        if !(1..=100).contains(&size) {
            return Err(QueryInputError::invalid(
                "size",
                "size must be between 1 and 100.",
            ));
        }
        Ok(ListManagedPartiesRequest {
            size,
            after: self.after.as_deref().map(decode).transpose()?,
        })
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ManagedPartyAccessData {
    PartnershipMember,
    LocationGrant,
}

impl From<ManagedPartyAccess> for ManagedPartyAccessData {
    fn from(value: ManagedPartyAccess) -> Self {
        match value {
            ManagedPartyAccess::PartnershipMember => Self::PartnershipMember,
            ManagedPartyAccess::LocationGrant => Self::LocationGrant,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ManagedPartyData {
    #[schemars(schema_with = "party_id_schema")]
    party_id: PartyId,
    name: String,
    #[schemars(length(min = 1, max = 2))]
    access: Vec<ManagedPartyAccessData>,
}

fn party_id_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    crate::wire::schema::object_id(PartyId::PREFIX)
}

impl From<ManagedParty> for ManagedPartyData {
    fn from(value: ManagedParty) -> Self {
        Self {
            party_id: value.party_id,
            name: value.name.to_string(),
            access: value.access.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ManagedPartiesPageData {
    pub items: Vec<ManagedPartyData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub next: Option<String>,
}

impl From<ListManagedPartiesResult> for ManagedPartiesPageData {
    fn from(value: ListManagedPartiesResult) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            next: value.next.map(encode),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorData {
    version: u8,
    order: String,
    user_id: UserId,
    name: String,
    party_id: PartyId,
}

fn invalid_cursor() -> QueryInputError {
    QueryInputError::invalid("after", "Invalid managed-party continuation.")
}

fn decode(value: &str) -> Result<ManagedPartiesContinuation, QueryInputError> {
    if value.len() > MAX_CONTINUATION_BYTES {
        return Err(invalid_cursor());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| invalid_cursor())?;
    let data: CursorData = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
    if data.version != VERSION || data.order != ORDER || data.name.contains('\0') {
        return Err(invalid_cursor());
    }
    // A stored name is canonical; a name the constructor would change was never issued.
    let name = PartyName::try_from(data.name.as_str()).map_err(|_| invalid_cursor())?;
    if name.as_ref() != data.name {
        return Err(invalid_cursor());
    }
    Ok(ManagedPartiesContinuation {
        user_id: data.user_id,
        position: ManagedPartyPosition {
            name,
            party_id: data.party_id,
        },
    })
}

fn encode(value: ManagedPartiesContinuation) -> String {
    URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&CursorData {
            version: VERSION,
            order: ORDER.into(),
            user_id: value.user_id,
            name: value.position.name.to_string(),
            party_id: value.position.party_id,
        })
        .expect("typed managed-party continuation"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use schemars::generate::SchemaSettings;
    use serde_json::json;

    fn continuation() -> ManagedPartiesContinuation {
        ManagedPartiesContinuation {
            user_id: UserId::new(),
            position: ManagedPartyPosition {
                name: PartyName::try_from("Antiques and More").unwrap(),
                party_id: PartyId::new(),
            },
        }
    }

    #[test]
    fn should_round_trip_continuations_and_reject_altered_or_oversized_ones() {
        let continuation = continuation();
        let encoded = encode(continuation.clone());
        assert_eq!(continuation, decode(&encoded).unwrap());
        let mut data: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap();
        for (field, invalid) in [
            ("version", json!(2)),
            ("order", json!("id-asc")),
            ("userId", json!("invalid")),
            ("partyId", json!(UserId::new())),
            ("name", json!(" ")),
            ("name", json!(" padded ")),
            ("name", json!("bad\0name")),
        ] {
            let original = data[field].clone();
            data[field] = invalid;
            let altered = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&data).unwrap());
            assert!(decode(&altered).is_err(), "{field}");
            data[field] = original;
        }
        assert!(decode("garbage").is_err());
        assert!(decode(&"a".repeat(MAX_CONTINUATION_BYTES + 1)).is_err());
    }

    #[test]
    fn should_accept_only_documented_query_fields_and_sizes() {
        for (value, allowed) in [
            (json!({}), true),
            (json!({"size":1}), true),
            (json!({"size":100}), true),
            (json!({"size":0}), false),
            (json!({"size":101}), false),
            (json!({"userId":"spoof"}), false),
        ] {
            let accepted = serde_json::from_value::<ManagedPartiesQuery>(value.clone())
                .ok()
                .and_then(|query| query.into_request().ok())
                .is_some();
            assert_eq!(allowed, accepted, "{value}");
        }
        assert_eq!(
            50,
            ManagedPartiesQuery::default().into_request().unwrap().size
        );
    }

    #[test]
    fn should_serialize_parties_with_access_bases_and_omit_terminal_next() {
        let party_id = PartyId::new();
        let page = ManagedPartiesPageData::from(ListManagedPartiesResult {
            items: vec![ManagedParty {
                party_id,
                name: PartyName::try_from("Antiques and More").unwrap(),
                access: vec![
                    ManagedPartyAccess::PartnershipMember,
                    ManagedPartyAccess::LocationGrant,
                ],
            }],
            next: None,
        });
        let actual = serde_json::to_value(page).unwrap();
        assert_eq!(
            json!({"items":[{"partyId":party_id,"name":"Antiques and More","access":["PARTNERSHIP_MEMBER","LOCATION_GRANT"]}]}),
            actual
        );
        let schema = SchemaSettings::default()
            .for_serialize()
            .into_generator()
            .into_root_schema_for::<ManagedPartiesPageData>();
        let validator = jsonschema::validator_for(schema.as_value()).unwrap();
        assert!(validator.is_valid(&actual));
        assert!(validator.is_valid(&json!({"items":[],"next":"opaque"})));
        assert!(!validator.is_valid(&json!({"items":[],"next":null})));
    }
}
