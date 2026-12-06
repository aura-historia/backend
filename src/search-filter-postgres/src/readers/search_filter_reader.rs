use crate::mapping::{FILTER_COLUMNS, FilterRow};
use application::error::box_error;
use application::pagination::{Cursor, CursoredResult};
use domain_primitives::sort::SortOrder;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use search_filter_service::ports::{
    AdminSearchFilterReader, AdminSearchFilterSearchCursor, AdminSearchFilterSearchRequest,
    AdminSearchFilterSearchResult, AdminSearchFilterSort, SearchFilterReadError,
    SearchFilterReader, SearchFilterView,
};
use sqlx::{PgPool, Postgres, QueryBuilder};
use user_core::user_id::UserId;

#[derive(Clone)]
pub struct SqlxSearchFilterReader {
    pub(super) pool: PgPool,
}

impl SqlxSearchFilterReader {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait::async_trait]
impl SearchFilterReader for SqlxSearchFilterReader {
    async fn find_for_user(
        &self,
        user_id: UserId,
    ) -> Result<Vec<SearchFilterView>, SearchFilterReadError> {
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(FILTER_COLUMNS)
            .push(" FROM search_filters WHERE user_id=$1 ORDER BY created DESC");
        query
            .build_query_as::<FilterRow>()
            .bind(user_id.into_uuid())
            .fetch_all(&self.pool)
            .await
            .map_err(read_failed)?
            .into_iter()
            .map(FilterRow::into_view)
            .collect()
    }

    async fn find_for_user_by_id(
        &self,
        user_id: UserId,
        id: UserSearchFilterId,
    ) -> Result<Option<SearchFilterView>, SearchFilterReadError> {
        let id = id.into_uuid();
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(FILTER_COLUMNS)
            .push(" FROM search_filters WHERE user_id=$1 AND user_search_filter_id=$2");
        query
            .build_query_as::<FilterRow>()
            .bind(user_id.into_uuid())
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(read_failed)?
            .map(FilterRow::into_view)
            .transpose()
    }
}

#[async_trait::async_trait]
impl AdminSearchFilterReader for SqlxSearchFilterReader {
    async fn find_by_id(
        &self,
        id: UserSearchFilterId,
    ) -> Result<Option<SearchFilterView>, SearchFilterReadError> {
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(FILTER_COLUMNS)
            .push(" FROM search_filters WHERE user_search_filter_id=$1");
        query
            .build_query_as::<FilterRow>()
            .bind(id.into_uuid())
            .fetch_optional(&self.pool)
            .await
            .map_err(read_failed)?
            .map(FilterRow::into_view)
            .transpose()
    }

    async fn search(
        &self,
        request: &AdminSearchFilterSearchRequest,
    ) -> Result<AdminSearchFilterSearchResult, SearchFilterReadError> {
        let scope = &request.scope;
        let size = request.cursor.size;
        // One row beyond the page tells whether another page follows.
        let limit = i64::try_from(size.saturating_add(1)).unwrap_or(i64::MAX);
        let column = match scope.sort {
            AdminSearchFilterSort::Created => "created",
            AdminSearchFilterSort::Updated => "updated",
        };
        let (comparison, direction) = match scope.order {
            SortOrder::Asc => (" > ", " ASC"),
            SortOrder::Desc => (" < ", " DESC"),
        };
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(FILTER_COLUMNS)
            .push(" FROM search_filters WHERE TRUE");
        if let Some(user_id) = scope.user_id {
            query.push(" AND user_id=").push_bind(user_id.into_uuid());
        }
        if let Some(state) = scope.state {
            query.push(" AND state=").push_bind(state.as_str());
        }
        if let Some(after) = &request.cursor.search_after {
            query
                .push(" AND (")
                .push(column)
                .push(", user_search_filter_id)")
                .push(comparison)
                .push("(")
                .push_bind(match scope.sort {
                    AdminSearchFilterSort::Created => after.created,
                    AdminSearchFilterSort::Updated => after.updated,
                })
                .push(", ")
                .push_bind(after.search_filter_id.into_uuid())
                .push(")");
        }
        query
            .push(" ORDER BY ")
            .push(column)
            .push(direction)
            .push(", user_search_filter_id")
            .push(direction)
            .push(" LIMIT ")
            .push_bind(limit);
        let rows = query
            .build_query_as::<FilterRow>()
            .fetch_all(&self.pool)
            .await
            .map_err(read_failed)?;
        let has_more = rows.len() as u64 > size;
        let items = rows
            .into_iter()
            .take(rows_to_return(size))
            .map(FilterRow::into_view)
            .collect::<Result<Vec<_>, _>>()?;
        let search_after =
            items
                .last()
                .filter(|_| has_more)
                .map(|last| AdminSearchFilterSearchCursor {
                    search_filter_id: last.search_filter_id,
                    created: last.created,
                    updated: last.updated,
                    scope: scope.clone(),
                });
        Ok(CursoredResult {
            items,
            cursor: Cursor { size, search_after },
            total: None,
        })
    }
}

fn rows_to_return(size: u64) -> usize {
    usize::try_from(size).unwrap_or(usize::MAX)
}

fn read_failed(source: sqlx::Error) -> SearchFilterReadError {
    SearchFilterReadError::ReadFailed {
        source: box_error(source),
    }
}
