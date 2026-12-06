//! Query, cursor and page of the read-only administrative search over every user's search filters.
use super::input::{SavedSearchInputError, SavedSearchInputErrorKind};
use super::presentation::SearchFilterData;
use application::pagination::Cursor;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use domain_primitives::sort::SortOrder;
use schemars::JsonSchema;
use search_filter_core::search_filter_state::SearchFilterState;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use search_filter_service::ports::{
    AdminSearchFilterSearchCursor, AdminSearchFilterSearchRequest, AdminSearchFilterSearchScope,
    AdminSearchFilterSort,
};
use search_filter_service::use_cases::AdminSearchFilterSearchPage;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use user_core::user_id::UserId;

const DEFAULT_PAGE_SIZE: u64 = 21;
const MAX_PAGE_SIZE: u64 = search_filter_service::use_cases::MAX_ADMIN_SEARCH_FILTER_PAGE_SIZE;
const CURSOR_VERSION: u8 = 1;
const MAX_CURSOR_LENGTH: usize = 2048;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdminSearchFiltersQuery {
    user_id: Option<String>,
    state: Option<String>,
    sort: Option<String>,
    order: Option<String>,
    #[schemars(range(max = u64::MAX))]
    size: Option<u64>,
    search_after: Option<String>,
}

impl AdminSearchFiltersQuery {
    pub fn into_request(self) -> Result<AdminSearchFilterSearchRequest, SavedSearchInputError> {
        let scope = ScopeData {
            user_id: self.user_id,
            state: self.state,
            sort: self.sort.unwrap_or_else(|| "updated".to_owned()),
            order: self.order.unwrap_or_else(|| "desc".to_owned()),
        }
        .into_scope()?;
        let search_after = self.search_after.map(decode_cursor).transpose()?;
        Ok(AdminSearchFilterSearchRequest {
            scope,
            cursor: Cursor {
                size: self
                    .size
                    .unwrap_or(DEFAULT_PAGE_SIZE)
                    .clamp(1, MAX_PAGE_SIZE),
                search_after,
            },
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScopeData {
    user_id: Option<String>,
    state: Option<String>,
    sort: String,
    order: String,
}

impl ScopeData {
    fn into_scope(self) -> Result<AdminSearchFilterSearchScope, SavedSearchInputError> {
        Ok(AdminSearchFilterSearchScope {
            user_id: self
                .user_id
                .map(|raw| {
                    raw.parse::<UserId>().map_err(|_| {
                        SavedSearchInputError::new(SavedSearchInputErrorKind::Identifier)
                            .with_query_field("userId")
                            .with_detail("must be a valid User ID")
                    })
                })
                .transpose()?,
            state: self
                .state
                .map(|raw| {
                    SearchFilterState::from_code(&raw).ok_or_else(|| {
                        query_error(
                            "state",
                            "state must be ACTIVE, INACTIVE_BY_USER or INACTIVE_BY_RESTRICTED_PLAN.",
                        )
                    })
                })
                .transpose()?,
            sort: match self.sort.as_str() {
                "created" => AdminSearchFilterSort::Created,
                "updated" => AdminSearchFilterSort::Updated,
                _ => return Err(query_error("sort", "sort must be created or updated.")),
            },
            order: SortOrder::try_from(self.order.as_str())
                .map_err(|_| query_error("order", "order must be asc or desc."))?,
        })
    }
}

impl From<AdminSearchFilterSearchScope> for ScopeData {
    fn from(scope: AdminSearchFilterSearchScope) -> Self {
        Self {
            user_id: scope.user_id.map(|id| id.to_string()),
            state: scope.state.map(|state| state.as_str().to_owned()),
            sort: match scope.sort {
                AdminSearchFilterSort::Created => "created",
                AdminSearchFilterSort::Updated => "updated",
            }
            .to_owned(),
            order: scope.order.as_str().to_owned(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorData {
    version: u8,
    user_search_filter_id: String,
    #[serde(with = "time::serde::rfc3339")]
    created: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated: OffsetDateTime,
    scope: ScopeData,
}

fn decode_cursor(encoded: String) -> Result<AdminSearchFilterSearchCursor, SavedSearchInputError> {
    let invalid = || query_error("searchAfter", "Invalid cursor.");
    if encoded.len() > MAX_CURSOR_LENGTH {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let data: CursorData = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if data.version != CURSOR_VERSION {
        return Err(invalid());
    }
    Ok(AdminSearchFilterSearchCursor {
        search_filter_id: data
            .user_search_filter_id
            .parse::<UserSearchFilterId>()
            .map_err(|_| invalid())?,
        created: data.created,
        updated: data.updated,
        scope: data.scope.into_scope().map_err(|_| invalid())?,
    })
}

fn encode_cursor(cursor: AdminSearchFilterSearchCursor) -> String {
    URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&CursorData {
            version: CURSOR_VERSION,
            user_search_filter_id: cursor.search_filter_id.to_string(),
            created: cursor.created,
            updated: cursor.updated,
            scope: cursor.scope.into(),
        })
        .expect("admin search filter cursor serializes"),
    )
}

/// One page of the administrative search; `searchAfter` is omitted on the final page.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdminSearchFilterPageData {
    items: Vec<SearchFilterData>,
    #[schemars(range(max = u64::MAX))]
    size: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    search_after: Option<String>,
}

impl From<AdminSearchFilterSearchPage> for AdminSearchFilterPageData {
    fn from(page: AdminSearchFilterSearchPage) -> Self {
        Self {
            size: page.items.len(),
            items: page.items.into_iter().map(Into::into).collect(),
            search_after: page.cursor.search_after.map(encode_cursor),
        }
    }
}

fn query_error(field: &'static str, detail: &str) -> SavedSearchInputError {
    SavedSearchInputError::new(SavedSearchInputErrorKind::QueryValue)
        .with_query_field(field)
        .with_detail(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<AdminSearchFilterSearchRequest, SavedSearchInputError> {
        serde_qs::from_str::<AdminSearchFiltersQuery>(raw)
            .map_err(|_| query_error("query", "Invalid query."))?
            .into_request()
    }

    #[test]
    fn should_default_to_newest_updated_first_and_clamp_page_size() {
        let request = parse("").unwrap();

        assert_eq!(DEFAULT_PAGE_SIZE, request.cursor.size);
        assert_eq!(AdminSearchFilterSort::Updated, request.scope.sort);
        assert_eq!(SortOrder::Desc, request.scope.order);
        assert_eq!(None, request.scope.user_id);
        assert_eq!(None, request.scope.state);
        assert_eq!(1, parse("size=0").unwrap().cursor.size);
        assert_eq!(MAX_PAGE_SIZE, parse("size=101").unwrap().cursor.size);
    }

    #[test]
    fn should_roundtrip_cursor_with_its_normalized_scope() {
        let user_id = UserId::new();
        let request = parse(&format!(
            "userId={user_id}&state=INACTIVE_BY_USER&sort=created&order=asc"
        ))
        .unwrap();
        let cursor = AdminSearchFilterSearchCursor {
            search_filter_id: UserSearchFilterId::new(),
            created: OffsetDateTime::UNIX_EPOCH,
            updated: OffsetDateTime::UNIX_EPOCH,
            scope: request.scope.clone(),
        };

        let encoded = encode_cursor(cursor.clone());
        let continued = parse(&format!(
            "userId={user_id}&state=INACTIVE_BY_USER&sort=created&order=asc&searchAfter={encoded}"
        ))
        .unwrap();

        assert_eq!(Some(user_id), request.scope.user_id);
        assert_eq!(Some(SearchFilterState::InactiveByUser), request.scope.state);
        assert_eq!(Some(cursor), continued.cursor.search_after);
    }

    #[test]
    fn should_reject_malformed_or_unknown_query_values() {
        for (raw, field) in [
            ("userId=no", Some("userId")),
            ("state=PAUSED", Some("state")),
            ("sort=name", Some("sort")),
            ("order=random", Some("order")),
            ("searchAfter=garbage", Some("searchAfter")),
            ("extra=true", Some("query")),
        ] {
            let error = parse(raw).unwrap_err();
            assert_eq!(field, error.field, "{raw}");
            assert!(error.query, "{raw}");
        }
        assert!(matches!(
            parse("userId=no").unwrap_err().kind,
            SavedSearchInputErrorKind::Identifier
        ));
        assert!(
            parse(&format!(
                "searchAfter={}",
                "a".repeat(MAX_CURSOR_LENGTH + 1)
            ))
            .is_err()
        );
    }
}
