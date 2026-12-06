use crate::ports::{SearchFilterReadError, SearchFilterView};
use application::pagination::{Cursor, CursoredResult};
use domain_primitives::sort::SortOrder;
use search_filter_core::search_filter_state::SearchFilterState;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use time::OffsetDateTime;
use user_core::user_id::UserId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AdminSearchFilterSort {
    Created,
    #[default]
    Updated,
}

/// The normalized filters and ordering of one administrative traversal over every user's
/// search filters. A cursor is valid only for the scope that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminSearchFilterSearchScope {
    pub user_id: Option<UserId>,
    pub state: Option<SearchFilterState>,
    pub sort: AdminSearchFilterSort,
    pub order: SortOrder,
}

/// Continues after the last returned filter by its sort timestamps, with the filter ID breaking
/// timestamp ties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminSearchFilterSearchCursor {
    pub search_filter_id: UserSearchFilterId,
    pub created: OffsetDateTime,
    pub updated: OffsetDateTime,
    pub scope: AdminSearchFilterSearchScope,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminSearchFilterSearchRequest {
    pub scope: AdminSearchFilterSearchScope,
    pub cursor: Cursor<AdminSearchFilterSearchCursor>,
}

pub type AdminSearchFilterSearchResult =
    CursoredResult<SearchFilterView, AdminSearchFilterSearchCursor>;

/// Reads search filters regardless of their owner. Readers do not authorize callers.
#[async_trait::async_trait]
pub trait AdminSearchFilterReader: Send + Sync {
    async fn find_by_id(
        &self,
        search_filter_id: UserSearchFilterId,
    ) -> Result<Option<SearchFilterView>, SearchFilterReadError>;

    async fn search(
        &self,
        request: &AdminSearchFilterSearchRequest,
    ) -> Result<AdminSearchFilterSearchResult, SearchFilterReadError>;
}
