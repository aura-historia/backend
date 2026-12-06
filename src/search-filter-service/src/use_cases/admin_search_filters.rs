//! Read-only administrative access to every user's search filters. Administrators inspect
//! filters here; they never change them through these use cases.
use super::listing_source_references::{
    ListingSourceLookupError, ReferencedListingSources, SearchFilterDetails,
};
use crate::ports::{
    AdminSearchFilterReader, AdminSearchFilterSearchCursor, AdminSearchFilterSearchRequest,
    SearchFilterReadError,
};
use application::error::{BoxError, box_error};
use application::operation_context::{
    CredentialAuthorizationError, CredentialCapability, OperationContext, Principal,
};
use application::pagination::CursoredResult;
use listing_source_service::use_cases::queries::get_public_listing_sources_by_ids::GetPublicListingSourcesByIdsUseCase;
use search_filter_core::user_search_filter_id::UserSearchFilterId;
use std::sync::Arc;
use user_service::use_cases::queries::check_user_admin::{
    CheckUserAdminError, CheckUserAdminRequest, CheckUserAdminUseCase,
};

/// The largest page an administrator may request.
pub const MAX_ADMIN_SEARCH_FILTER_PAGE_SIZE: u64 = 100;

pub type AdminSearchFilterSearchPage =
    CursoredResult<SearchFilterDetails, AdminSearchFilterSearchCursor>;

#[derive(Debug, thiserror::Error)]
pub enum AdminSearchFilterError {
    #[error("authenticated actor required")]
    AuthenticatedActorRequired,
    #[error("administrator authority and credential capability required")]
    Forbidden,
    #[error("search filter not found")]
    NotFound,
    #[error("invalid page size")]
    InvalidPageSize,
    #[error("cursor belongs to another filter or sort scope")]
    CursorScopeMismatch,
    #[error("temporary admin search filter dependency failure")]
    TemporarilyUnavailable {
        #[source]
        source: BoxError,
    },
    #[error("invalid persisted search filter state")]
    InvalidPersistedState {
        #[source]
        source: BoxError,
    },
    #[error("admin search filter operation failed")]
    Internal {
        #[source]
        source: BoxError,
    },
}

#[async_trait::async_trait]
pub trait GetAdminSearchFilterUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        search_filter_id: UserSearchFilterId,
    ) -> Result<SearchFilterDetails, AdminSearchFilterError>;
}

pub struct GetAdminSearchFilterHandler<R, A> {
    filters: R,
    check_user_admin: A,
    listing_sources: Arc<dyn GetPublicListingSourcesByIdsUseCase>,
}

impl<R, A> GetAdminSearchFilterHandler<R, A> {
    pub fn new(
        filters: R,
        check_user_admin: A,
        listing_sources: Arc<dyn GetPublicListingSourcesByIdsUseCase>,
    ) -> Self {
        Self {
            filters,
            check_user_admin,
            listing_sources,
        }
    }
}

#[async_trait::async_trait]
impl<R, A> GetAdminSearchFilterUseCase for GetAdminSearchFilterHandler<R, A>
where
    R: AdminSearchFilterReader,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "get_admin_search_filter",
        skip_all,
        fields(
            search_filter_id = %search_filter_id,
            principal_type = context.principal.kind(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        search_filter_id: UserSearchFilterId,
    ) -> Result<SearchFilterDetails, AdminSearchFilterError> {
        authorize_admin(context, &self.check_user_admin).await?;
        let view = self
            .filters
            .find_by_id(search_filter_id)
            .await?
            .ok_or(AdminSearchFilterError::NotFound)?;
        let listing_sources = ReferencedListingSources::resolve(
            self.listing_sources.as_ref(),
            context,
            [&view.search],
        )
        .await?;
        Ok(listing_sources.details(view))
    }
}

#[async_trait::async_trait]
pub trait SearchAdminSearchFiltersUseCase: Send + Sync {
    async fn execute(
        &self,
        context: &OperationContext,
        request: AdminSearchFilterSearchRequest,
    ) -> Result<AdminSearchFilterSearchPage, AdminSearchFilterError>;
}

pub struct SearchAdminSearchFiltersHandler<R, A> {
    filters: R,
    check_user_admin: A,
    listing_sources: Arc<dyn GetPublicListingSourcesByIdsUseCase>,
}

impl<R, A> SearchAdminSearchFiltersHandler<R, A> {
    pub fn new(
        filters: R,
        check_user_admin: A,
        listing_sources: Arc<dyn GetPublicListingSourcesByIdsUseCase>,
    ) -> Self {
        Self {
            filters,
            check_user_admin,
            listing_sources,
        }
    }
}

#[async_trait::async_trait]
impl<R, A> SearchAdminSearchFiltersUseCase for SearchAdminSearchFiltersHandler<R, A>
where
    R: AdminSearchFilterReader,
    A: CheckUserAdminUseCase,
{
    #[tracing::instrument(
        name = "search_admin_search_filters",
        skip_all,
        fields(
            principal_type = context.principal.kind(),
            request_id = %context.request_id,
            correlation_id = %context.correlation_id,
        )
    )]
    async fn execute(
        &self,
        context: &OperationContext,
        request: AdminSearchFilterSearchRequest,
    ) -> Result<AdminSearchFilterSearchPage, AdminSearchFilterError> {
        authorize_admin(context, &self.check_user_admin).await?;
        validate_search(&request)?;
        let page = self.filters.search(&request).await?;
        let listing_sources = ReferencedListingSources::resolve(
            self.listing_sources.as_ref(),
            context,
            page.items.iter().map(|view| &view.search),
        )
        .await?;
        Ok(page.map_item(|view| listing_sources.details(view)))
    }
}

/// Requires `search-filters:read` from delegated credentials before any read, then persisted
/// administrator authority from users; internal principals need no role.
async fn authorize_admin<A: CheckUserAdminUseCase>(
    context: &OperationContext,
    check_user_admin: &A,
) -> Result<(), AdminSearchFilterError> {
    context
        .require_credential_capability(CredentialCapability::SearchFiltersRead)
        .map_err(|error| match error {
            CredentialAuthorizationError::AuthenticationRequired(_) => {
                AdminSearchFilterError::AuthenticatedActorRequired
            }
            CredentialAuthorizationError::InsufficientCapability { .. } => {
                AdminSearchFilterError::Forbidden
            }
        })?;
    match context.principal {
        Principal::Anonymous => Err(AdminSearchFilterError::AuthenticatedActorRequired),
        Principal::Service(_) | Principal::System => Ok(()),
        Principal::User(_) | Principal::DelegatedUser { .. } => check_user_admin
            .execute(context, CheckUserAdminRequest)
            .await
            .map(|_| ())
            .map_err(AdminSearchFilterError::from),
    }
}

fn validate_search(request: &AdminSearchFilterSearchRequest) -> Result<(), AdminSearchFilterError> {
    if !(1..=MAX_ADMIN_SEARCH_FILTER_PAGE_SIZE).contains(&request.cursor.size) {
        return Err(AdminSearchFilterError::InvalidPageSize);
    }
    if request
        .cursor
        .search_after
        .as_ref()
        .is_some_and(|after| after.scope != request.scope)
    {
        return Err(AdminSearchFilterError::CursorScopeMismatch);
    }
    Ok(())
}

impl From<CheckUserAdminError> for AdminSearchFilterError {
    fn from(error: CheckUserAdminError) -> Self {
        match error {
            CheckUserAdminError::AuthenticatedActorRequired => Self::AuthenticatedActorRequired,
            CheckUserAdminError::Forbidden => Self::Forbidden,
            CheckUserAdminError::TemporarilyUnavailable { source }
            | CheckUserAdminError::BeginTransactionFailed(source)
            | CheckUserAdminError::CommitTransactionFailed(source) => {
                Self::TemporarilyUnavailable { source }
            }
            CheckUserAdminError::InvalidReadModel { source } => {
                Self::InvalidPersistedState { source }
            }
            CheckUserAdminError::Internal { source } => Self::Internal { source },
        }
    }
}

impl From<SearchFilterReadError> for AdminSearchFilterError {
    fn from(error: SearchFilterReadError) -> Self {
        match error {
            SearchFilterReadError::ReadFailed { .. } => Self::TemporarilyUnavailable {
                source: box_error(error),
            },
            SearchFilterReadError::InvalidPersistedState { .. } => Self::InvalidPersistedState {
                source: box_error(error),
            },
        }
    }
}

impl From<ListingSourceLookupError> for AdminSearchFilterError {
    fn from(error: ListingSourceLookupError) -> Self {
        match error {
            ListingSourceLookupError::Unavailable(_) => Self::TemporarilyUnavailable {
                source: box_error(error),
            },
            ListingSourceLookupError::Invalid(_) => Self::InvalidPersistedState {
                source: box_error(error),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::SearchFilterView;
    use crate::ports::{
        AdminSearchFilterSearchResult, AdminSearchFilterSearchScope, AdminSearchFilterSort,
    };
    use application::error::static_error;
    use application::operation_context::{CorrelationId, RequestId};
    use application::pagination::Cursor;
    use domain_primitives::query::any_of_query::AnyOfQuery;
    use domain_primitives::sort::SortOrder;
    use listing_source_core::ListingSourceId;
    use listing_source_service::use_cases::queries::get_public_listing_sources_by_ids::{
        GetPublicListingSourcesByIdsError, GetPublicListingSourcesByIdsRequest,
    };
    use listing_source_service::use_cases::queries::public_listing_source::PublicListingSourceSummary;
    use localization::Language;
    use money::Currency;
    use product_listing_core::product_listing_search::ProductListingSearch;
    use search_filter_core::search_filter_state::SearchFilterState;
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use time::OffsetDateTime;
    use user_core::user_id::UserId;
    use user_service::use_cases::queries::check_user_admin::CheckUserAdminResult;

    #[derive(Default)]
    struct Calls {
        reads: usize,
        admin_checks: usize,
        lookups: Vec<BTreeSet<ListingSourceId>>,
    }

    #[derive(Clone, Default)]
    struct Fixture {
        calls: Arc<Mutex<Calls>>,
        views: Arc<Vec<SearchFilterView>>,
        admin: bool,
        read_error: Arc<Mutex<Option<SearchFilterReadError>>>,
    }

    #[async_trait::async_trait]
    impl AdminSearchFilterReader for Fixture {
        async fn find_by_id(
            &self,
            search_filter_id: UserSearchFilterId,
        ) -> Result<Option<SearchFilterView>, SearchFilterReadError> {
            self.calls.lock().unwrap().reads += 1;
            if let Some(error) = self.read_error.lock().unwrap().take() {
                return Err(error);
            }
            Ok(self
                .views
                .iter()
                .find(|view| view.search_filter_id == search_filter_id)
                .cloned())
        }

        async fn search(
            &self,
            request: &AdminSearchFilterSearchRequest,
        ) -> Result<AdminSearchFilterSearchResult, SearchFilterReadError> {
            self.calls.lock().unwrap().reads += 1;
            if let Some(error) = self.read_error.lock().unwrap().take() {
                return Err(error);
            }
            Ok(CursoredResult {
                items: self.views.to_vec(),
                cursor: Cursor {
                    size: request.cursor.size,
                    search_after: None,
                },
                total: None,
            })
        }
    }

    #[async_trait::async_trait]
    impl CheckUserAdminUseCase for Fixture {
        async fn execute(
            &self,
            _context: &OperationContext,
            _request: CheckUserAdminRequest,
        ) -> Result<CheckUserAdminResult, CheckUserAdminError> {
            self.calls.lock().unwrap().admin_checks += 1;
            if self.admin {
                Ok(CheckUserAdminResult)
            } else {
                Err(CheckUserAdminError::Forbidden)
            }
        }
    }

    #[async_trait::async_trait]
    impl GetPublicListingSourcesByIdsUseCase for Fixture {
        async fn execute(
            &self,
            _context: &OperationContext,
            request: GetPublicListingSourcesByIdsRequest,
        ) -> Result<Vec<PublicListingSourceSummary>, GetPublicListingSourcesByIdsError> {
            self.calls.lock().unwrap().lookups.push(request.ids);
            Ok(Vec::new())
        }
    }

    impl Fixture {
        fn admin(views: Vec<SearchFilterView>) -> Self {
            Self {
                views: Arc::new(views),
                admin: true,
                ..Default::default()
            }
        }

        fn get(&self) -> GetAdminSearchFilterHandler<Self, Self> {
            GetAdminSearchFilterHandler::new(self.clone(), self.clone(), Arc::new(self.clone()))
        }

        fn search(&self) -> SearchAdminSearchFiltersHandler<Self, Self> {
            SearchAdminSearchFiltersHandler::new(self.clone(), self.clone(), Arc::new(self.clone()))
        }

        fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
            self.calls.lock().unwrap()
        }
    }

    fn context(principal: Principal) -> OperationContext {
        OperationContext {
            principal,
            request_id: RequestId::new("request"),
            correlation_id: CorrelationId::new("correlation"),
        }
    }

    fn user() -> OperationContext {
        context(Principal::User(UserId::new()))
    }

    fn view(sources: &[ListingSourceId]) -> SearchFilterView {
        SearchFilterView {
            search_filter_id: UserSearchFilterId::new(),
            user_id: UserId::new(),
            name: "Saved".into(),
            notifications: true,
            state: SearchFilterState::Active,
            search: ProductListingSearch::new(Language::En, Currency::Eur)
                .with_listing_source_id_query(AnyOfQuery::from_iter(sources.iter().copied())),
            embedding: None,
            created: OffsetDateTime::UNIX_EPOCH,
            updated: OffsetDateTime::UNIX_EPOCH,
        }
    }

    fn scope() -> AdminSearchFilterSearchScope {
        AdminSearchFilterSearchScope {
            user_id: None,
            state: None,
            sort: AdminSearchFilterSort::Updated,
            order: SortOrder::Desc,
        }
    }

    fn request(
        size: u64,
        search_after: Option<AdminSearchFilterSearchCursor>,
    ) -> AdminSearchFilterSearchRequest {
        AdminSearchFilterSearchRequest {
            scope: scope(),
            cursor: Cursor { size, search_after },
        }
    }

    #[tokio::test]
    async fn should_authorize_capability_and_admin_role_before_validating_or_reading() {
        let user_id = UserId::new();
        let cases = [
            (Principal::Anonymous, true, Some("unauthenticated"), 0),
            (
                Principal::DelegatedUser {
                    user_id,
                    capabilities: BTreeSet::from([CredentialCapability::SearchFiltersWrite]),
                },
                true,
                Some("forbidden"),
                0,
            ),
            (
                Principal::DelegatedUser {
                    user_id,
                    capabilities: BTreeSet::from([CredentialCapability::SearchFiltersRead]),
                },
                true,
                None,
                1,
            ),
            (Principal::User(user_id), false, Some("forbidden"), 1),
            (Principal::User(user_id), true, None, 1),
            (Principal::Service("ops".to_owned()), false, None, 0),
            (Principal::System, false, None, 0),
        ];
        for (principal, admin, expected_error, expected_admin_checks) in cases {
            let fixture = Fixture {
                admin,
                ..Fixture::admin(vec![view(&[])])
            };
            let id = fixture.views[0].search_filter_id;
            // An invalid page proves the search authorizes before it validates the request.
            let search_result = fixture
                .search()
                .execute(&context(principal.clone()), request(0, None))
                .await;
            match expected_error {
                None => assert!(
                    matches!(search_result, Err(AdminSearchFilterError::InvalidPageSize)),
                    "{principal:?}"
                ),
                Some("unauthenticated") => assert!(
                    matches!(
                        search_result,
                        Err(AdminSearchFilterError::AuthenticatedActorRequired)
                    ),
                    "{principal:?}"
                ),
                Some(_) => assert!(
                    matches!(search_result, Err(AdminSearchFilterError::Forbidden)),
                    "{principal:?}"
                ),
            }
            assert_eq!(0, fixture.calls().reads, "{principal:?}");

            let result = fixture.get().execute(&context(principal.clone()), id).await;

            match expected_error {
                None => assert!(result.is_ok(), "{principal:?}"),
                Some("unauthenticated") => assert!(
                    matches!(
                        result,
                        Err(AdminSearchFilterError::AuthenticatedActorRequired)
                    ),
                    "{principal:?}"
                ),
                Some(_) => assert!(
                    matches!(result, Err(AdminSearchFilterError::Forbidden)),
                    "{principal:?}"
                ),
            }
            let calls = fixture.calls();
            assert_eq!(
                2 * expected_admin_checks,
                calls.admin_checks,
                "{principal:?}"
            );
            assert_eq!(
                usize::from(expected_error.is_none()),
                calls.reads,
                "{principal:?}"
            );
        }
    }

    #[tokio::test]
    async fn should_report_missing_filter_as_not_found() {
        let fixture = Fixture::admin(Vec::new());

        let result = fixture
            .get()
            .execute(&user(), UserSearchFilterId::new())
            .await;

        assert!(matches!(result, Err(AdminSearchFilterError::NotFound)));
        assert!(fixture.calls().lookups.is_empty());
    }

    #[tokio::test]
    async fn should_separate_temporary_read_failures_from_invalid_persisted_state() {
        for (error, temporary) in [
            (
                SearchFilterReadError::ReadFailed {
                    source: static_error("timeout"),
                },
                true,
            ),
            (
                SearchFilterReadError::InvalidPersistedState {
                    source: static_error("bad row"),
                },
                false,
            ),
        ] {
            let fixture = Fixture::admin(Vec::new());
            *fixture.read_error.lock().unwrap() = Some(error);

            let result = fixture.search().execute(&user(), request(21, None)).await;

            if temporary {
                assert!(matches!(
                    result,
                    Err(AdminSearchFilterError::TemporarilyUnavailable { .. })
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(AdminSearchFilterError::InvalidPersistedState { .. })
                ));
            }
        }
    }

    #[tokio::test]
    async fn should_reject_unbounded_pages_and_foreign_cursors_before_reading() {
        let foreign = AdminSearchFilterSearchCursor {
            search_filter_id: UserSearchFilterId::new(),
            created: OffsetDateTime::UNIX_EPOCH,
            updated: OffsetDateTime::UNIX_EPOCH,
            scope: AdminSearchFilterSearchScope {
                state: Some(SearchFilterState::Active),
                ..scope()
            },
        };
        for (request, expected_page_size_error) in [
            (request(0, None), true),
            (request(MAX_ADMIN_SEARCH_FILTER_PAGE_SIZE + 1, None), true),
            (request(21, Some(foreign)), false),
        ] {
            let fixture = Fixture::admin(Vec::new());

            let result = fixture.search().execute(&user(), request).await;

            if expected_page_size_error {
                assert!(matches!(
                    result,
                    Err(AdminSearchFilterError::InvalidPageSize)
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(AdminSearchFilterError::CursorScopeMismatch)
                ));
            }
            assert_eq!(0, fixture.calls().reads);
        }
    }

    #[tokio::test]
    async fn should_resolve_listing_sources_of_a_whole_page_in_one_lookup() {
        let [first, second] = [(); 2].map(|()| ListingSourceId::new());
        let fixture = Fixture::admin(vec![view(&[first]), view(&[second]), view(&[])]);

        let page = fixture
            .search()
            .execute(&user(), request(21, None))
            .await
            .unwrap();

        assert_eq!(3, page.items.len());
        assert_eq!(
            vec![BTreeSet::from([first, second])],
            fixture.calls().lookups
        );
    }
}
