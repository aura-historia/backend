use super::public_listing_source::{
    PublicListingSourceRow, ingestion_method_of_source, map_public_listing_source,
    public_card_columns, public_card_joins, source_location,
};
use application::error::box_error;
use listing_source_service::{
    ports::{
        PublicListingSourceSearchReadError, PublicListingSourceSearchReader,
        PublicListingSourceSearchReaderFactory,
    },
    use_cases::queries::{
        public_listing_source::PublicListingSourceSummary,
        search_public_listing_sources::{
            PublicListingSourceIngestion, PublicListingSourceSearchFilter,
            PublicListingSourceSearchPage, PublicListingSourceSearchPosition,
            SearchPublicListingSourcesRequest,
        },
    },
};
use platform_postgres::SqlxTransaction;
use sqlx::{Postgres, QueryBuilder};

const STATEMENT_TIMEOUT: &str = "150ms";

// Each query first selects the `page` CTE (`listing_source_id`, `match_tier`, `name_search`):
// the ranked source IDs of one page, continuing with [`push_page_scope`]. It then builds the cards
// of just that page with [`CARDS_OF_PAGE`], so a text match on thousands of sources locates only
// the sources it returns. The total counts the same CTE without continuation, order and limit.

/// Every source at match tier zero.
const BROWSE_SQL: &str = "WITH page AS (SELECT s.listing_source_id, 0::smallint AS match_tier, s.name_search FROM listing_sources s";
/// Follows the bound `query` and `prefix_pattern` of the `input` CTE.
const PREFIX_SQL_AFTER_INPUT: &str = "::text AS prefix_pattern), candidates AS (SELECT s.listing_source_id, CASE WHEN s.name_search = i.query THEN 0::smallint ELSE 1::smallint END AS match_tier FROM listing_sources s CROSS JOIN input i WHERE s.name_search LIKE i.prefix_pattern ESCAPE E'\\\\' UNION ALL SELECT s.listing_source_id, CASE WHEN p.name_search = i.query THEN 3::smallint ELSE 4::smallint END AS match_tier FROM parties p JOIN listing_sources s ON s.operator_party_id = p.party_id CROSS JOIN input i WHERE p.name_search LIKE i.prefix_pattern ESCAPE E'\\\\'), best AS (SELECT listing_source_id, min(match_tier) AS match_tier FROM candidates GROUP BY listing_source_id), page AS (SELECT b.listing_source_id, b.match_tier, s.name_search FROM best b JOIN listing_sources s ON s.listing_source_id = b.listing_source_id";
/// Follows the bound `query`, `prefix_pattern` and `contains_pattern` of the `input` CTE.
const CONTAINS_SQL_AFTER_INPUT: &str = "::text AS contains_pattern), candidates AS (SELECT s.listing_source_id, CASE WHEN s.name_search = i.query THEN 0::smallint WHEN s.name_search LIKE i.prefix_pattern ESCAPE E'\\\\' THEN 1::smallint ELSE 2::smallint END AS match_tier FROM listing_sources s CROSS JOIN input i WHERE s.name_search LIKE i.contains_pattern ESCAPE E'\\\\' UNION ALL SELECT s.listing_source_id, CASE WHEN p.name_search = i.query THEN 3::smallint WHEN p.name_search LIKE i.prefix_pattern ESCAPE E'\\\\' THEN 4::smallint ELSE 5::smallint END AS match_tier FROM parties p JOIN listing_sources s ON s.operator_party_id = p.party_id CROSS JOIN input i WHERE p.name_search LIKE i.contains_pattern ESCAPE E'\\\\'), best AS (SELECT listing_source_id, min(match_tier) AS match_tier FROM candidates GROUP BY listing_source_id), page AS (SELECT b.listing_source_id, b.match_tier, s.name_search FROM best b JOIN listing_sources s ON s.listing_source_id = b.listing_source_id";
const BROWSE_ORDER: &str =
    " ORDER BY s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT ";
const RANKED_ORDER: &str =
    " ORDER BY b.match_tier ASC, s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT ";
/// Closes the `page` CTE and builds its cards in rank order.
const CARDS_OF_PAGE: &str = concat!(
    ") SELECT ",
    public_card_columns!(),
    ", page.match_tier, page.name_search FROM page JOIN listing_sources s ON s.listing_source_id = page.listing_source_id",
    public_card_joins!(),
    " LEFT JOIN",
    source_location!(),
    " ORDER BY page.match_tier ASC, page.name_search COLLATE \"C\" ASC, page.listing_source_id ASC"
);
const SOURCE_LOCATION: &str = source_location!();
const INGESTION_METHOD_OF_SOURCE: &str = ingestion_method_of_source!();

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxPublicListingSourceSearchReaderFactory;

struct SqlxPublicListingSourceSearchReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[derive(Debug, sqlx::FromRow)]
struct PublicListingSourceSearchRow {
    #[sqlx(flatten)]
    source: PublicListingSourceRow,
    match_tier: i16,
    name_search: String,
}

#[derive(Debug, thiserror::Error)]
enum PublicListingSourceSearchRowMappingError {
    #[error("invalid public ListingSource search match tier persisted")]
    MatchTier,
    #[error("invalid public ListingSource search position")]
    Position(#[source] listing_source_service::use_cases::queries::search_public_listing_sources::PublicListingSourceSearchPositionError),
    #[error("invalid public ListingSource summary")]
    Summary(#[source] super::public_listing_source::PublicListingSourceMappingError),
}

impl SqlxPublicListingSourceSearchReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl PublicListingSourceSearchReaderFactory<SqlxTransaction>
    for SqlxPublicListingSourceSearchReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl PublicListingSourceSearchReader + 'tx {
        SqlxPublicListingSourceSearchReader {
            connection: tx.connection(),
        }
    }
}

#[async_trait::async_trait]
impl PublicListingSourceSearchReader for SqlxPublicListingSourceSearchReader<'_> {
    async fn search(
        &mut self,
        request: &SearchPublicListingSourcesRequest,
    ) -> Result<PublicListingSourceSearchPage, PublicListingSourceSearchReadError> {
        read_one_snapshot(self.connection).await?;
        set_statement_timeout(self.connection).await?;

        let Some(matching) = matching(self.connection, request).await? else {
            return page(Vec::new(), request.page_size(), 0);
        };

        let rows = fetch(
            self.connection,
            page_query(request, &matching),
            request.filter(),
        )
        .await?;
        let total = match total_without_counting(request, &rows) {
            Some(total) => total,
            None => count(self.connection, request.filter(), &matching).await?,
        };
        page(rows, request.page_size(), total)
    }
}

/// The total when the page is the whole result: the first page with no source beyond it.
fn total_without_counting(
    request: &SearchPublicListingSourcesRequest,
    rows: &[PublicListingSourceSearchRow],
) -> Option<u64> {
    (request.continuation().is_none() && rows.len() <= usize::from(request.page_size()))
        .then_some(rows.len() as u64)
}

/// How a request matches sources: every source when browsing, otherwise its normalized text as a
/// name prefix or, from three consecutive alphanumeric characters, anywhere in the name.
enum Matching {
    Browse,
    Prefix(String),
    Contains(String),
}

/// `None` when the text normalizes to nothing, so it can match no source.
async fn matching(
    connection: &mut sqlx::PgConnection,
    request: &SearchPublicListingSourcesRequest,
) -> Result<Option<Matching>, PublicListingSourceSearchReadError> {
    if request.query().is_browse() {
        return Ok(Some(Matching::Browse));
    }
    let normalized_query = normalize_query(
        connection,
        request.query().canonical_text().unwrap_or_default(),
    )
    .await?;
    Ok(if normalized_query.is_empty() {
        None
    } else if has_three_consecutive_alphanumeric(&normalized_query) {
        Some(Matching::Contains(normalized_query))
    } else {
        Some(Matching::Prefix(normalized_query))
    })
}

/// Reads the page and its total from one snapshot, so a response never contradicts itself while
/// sources change. It must be the first statement of the service-owned read transaction.
async fn read_one_snapshot(
    connection: &mut sqlx::PgConnection,
) -> Result<(), PublicListingSourceSearchReadError> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(connection)
        .await
        .map_err(temporary)?;
    Ok(())
}

/// Bounds each statement, the page and the count each on their own.
async fn set_statement_timeout(
    connection: &mut sqlx::PgConnection,
) -> Result<(), PublicListingSourceSearchReadError> {
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(STATEMENT_TIMEOUT)
        .execute(connection)
        .await
        .map_err(temporary)?;
    Ok(())
}

async fn normalize_query(
    connection: &mut sqlx::PgConnection,
    query: &str,
) -> Result<String, PublicListingSourceSearchReadError> {
    sqlx::query_scalar::<_, String>("SELECT public.aura_search_name($1)")
        .bind(query)
        .fetch_one(connection)
        .await
        .map_err(temporary)
}

/// A filtered search is planned for its values each time: how many sources a type or place
/// matches ranges from none to nearly all, and one cached plan cannot serve both.
async fn fetch(
    connection: &mut sqlx::PgConnection,
    mut builder: QueryBuilder<Postgres>,
    filter: &PublicListingSourceSearchFilter,
) -> Result<Vec<PublicListingSourceSearchRow>, PublicListingSourceSearchReadError> {
    builder
        .build_query_as::<PublicListingSourceSearchRow>()
        .persistent(filter.is_unrestricted())
        .fetch_all(connection)
        .await
        .map_err(temporary)
}

/// Counts every source the request matches, on all pages together. Planned like [`fetch`].
async fn count(
    connection: &mut sqlx::PgConnection,
    filter: &PublicListingSourceSearchFilter,
    matching: &Matching,
) -> Result<u64, PublicListingSourceSearchReadError> {
    let mut builder = open_page(matching);
    push_page_scope(&mut builder, filter);
    builder.push(") SELECT count(*) FROM page");
    let total = builder
        .build_query_scalar::<i64>()
        .persistent(filter.is_unrestricted())
        .fetch_one(connection)
        .await
        .map_err(temporary)?;
    u64::try_from(total).map_err(invalid)
}

/// One page of the matching sources after the request's continuation, with their cards.
fn page_query(
    request: &SearchPublicListingSourcesRequest,
    matching: &Matching,
) -> QueryBuilder<Postgres> {
    let mut builder = open_page(matching);
    push_page_scope(&mut builder, request.filter());
    if let Matching::Browse = matching {
        push_browse_cursor(&mut builder, request);
        builder.push(BROWSE_ORDER);
    } else {
        push_text_cursor(&mut builder, request);
        builder.push(RANKED_ORDER);
    }
    builder.push_bind(i64::from(request.page_size()) + 1);
    builder.push(CARDS_OF_PAGE);
    builder
}

/// Opens the `page` CTE on the sources `s` that `matching` selects, ready for their scope.
fn open_page(matching: &Matching) -> QueryBuilder<Postgres> {
    match matching {
        Matching::Browse => QueryBuilder::<Postgres>::new(BROWSE_SQL),
        Matching::Prefix(query) => {
            let prefix_pattern = format!("{}%", escaped_like(query));
            let mut builder = QueryBuilder::<Postgres>::new("WITH input AS (SELECT ");
            builder
                .push_bind(query.as_str())
                .push("::text AS query, ")
                .push_bind(prefix_pattern)
                .push(PREFIX_SQL_AFTER_INPUT);
            builder
        }
        Matching::Contains(query) => {
            let escaped = escaped_like(query);
            let prefix_pattern = format!("{escaped}%");
            let contains_pattern = format!("%{escaped}%");
            let mut builder = QueryBuilder::<Postgres>::new("WITH input AS (SELECT ");
            builder
                .push_bind(query.as_str())
                .push("::text AS query, ")
                .push_bind(prefix_pattern)
                .push("::text AS prefix_pattern, ")
                .push_bind(contains_pattern)
                .push(CONTAINS_SQL_AFTER_INPUT);
            builder
        }
    }
}

/// Applies the filter to the sources `s` of the page, which never holds a withdrawn source. Only
/// a location filter locates them, with an inner join so the planner can also start from the
/// location defaults.
fn push_page_scope(builder: &mut QueryBuilder<Postgres>, filter: &PublicListingSourceSearchFilter) {
    if filter.requires_location() {
        builder.push(" JOIN").push(SOURCE_LOCATION);
    }
    builder.push(" WHERE s.lifecycle = 'ACTIVE'");
    // One type compares with `=`, so browsing it walks the type's index in browse order.
    match filter.types() {
        [] => {}
        [source_type] => {
            builder
                .push(" AND s.listing_source_type = ")
                .push_bind(source_type.as_str());
        }
        types => {
            builder
                .push(" AND s.listing_source_type = ANY(")
                .push_bind(
                    types
                        .iter()
                        .map(|source_type| source_type.as_str())
                        .collect::<Vec<_>>(),
                )
                .push(")");
        }
    }
    if let Some(country) = filter.country() {
        push_located_in(builder, "country", country.alpha2());
    }
    if let Some(subdivision) = filter.subdivision() {
        push_located_in(builder, "subdivision", subdivision.as_str());
    }
    match filter.ingestion() {
        None => {}
        Some(PublicListingSourceIngestion::Ingested) => {
            builder.push(" AND EXISTS").push(INGESTION_METHOD_OF_SOURCE);
        }
        Some(PublicListingSourceIngestion::NotIngested) => {
            builder
                .push(" AND NOT EXISTS")
                .push(INGESTION_METHOD_OF_SOURCE);
        }
    }
}

/// Matches the derived `fact` of [`source_location`]: the submitted value, otherwise the resolved
/// one.
fn push_located_in(builder: &mut QueryBuilder<Postgres>, fact: &'static str, code: &'static str) {
    builder
        .push(format!(" AND (located.submitted_{fact} = "))
        .push_bind(code)
        .push(format!(
            " OR (located.submitted_{fact} IS NULL AND located.resolved_{fact} = "
        ))
        .push_bind(code)
        .push("))");
}

fn push_browse_cursor(
    builder: &mut QueryBuilder<Postgres>,
    request: &SearchPublicListingSourcesRequest,
) {
    let Some(continuation) = request.continuation() else {
        return;
    };
    let position = continuation.position();
    builder.push(" AND (s.name_search COLLATE \"C\" > ");
    builder.push_bind(position.name_search());
    builder.push(" COLLATE \"C\" OR (s.name_search COLLATE \"C\" = ");
    builder.push_bind(position.name_search());
    builder.push(" COLLATE \"C\" AND s.listing_source_id > ");
    builder.push_bind(position.listing_source_id().into_uuid());
    builder.push("))");
}

fn push_text_cursor(
    builder: &mut QueryBuilder<Postgres>,
    request: &SearchPublicListingSourcesRequest,
) {
    let Some(continuation) = request.continuation() else {
        return;
    };
    let position = continuation.position();
    builder.push(" AND (b.match_tier > ");
    builder.push_bind(i16::from(position.match_tier()));
    builder.push(" OR (b.match_tier = ");
    builder.push_bind(i16::from(position.match_tier()));
    builder.push(" AND s.name_search COLLATE \"C\" > ");
    builder.push_bind(position.name_search());
    builder.push(" COLLATE \"C\") OR (b.match_tier = ");
    builder.push_bind(i16::from(position.match_tier()));
    builder.push(" AND s.name_search COLLATE \"C\" = ");
    builder.push_bind(position.name_search());
    builder.push(" COLLATE \"C\" AND s.listing_source_id > ");
    builder.push_bind(position.listing_source_id().into_uuid());
    builder.push("))");
}

fn page(
    rows: Vec<PublicListingSourceSearchRow>,
    page_size: u8,
    total: u64,
) -> Result<PublicListingSourceSearchPage, PublicListingSourceSearchReadError> {
    let mut rows = rows
        .into_iter()
        .map(map_search_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    let has_more = rows.len() > usize::from(page_size);
    if has_more {
        rows.truncate(usize::from(page_size));
    }
    let next_position = has_more
        .then(|| rows.last().map(|(_, position)| position.clone()))
        .flatten();
    let items = rows.into_iter().map(|(summary, _)| summary).collect();

    Ok(PublicListingSourceSearchPage {
        items,
        next_position,
        total,
    })
}

fn map_search_row(
    row: PublicListingSourceSearchRow,
) -> Result<
    (
        PublicListingSourceSummary,
        PublicListingSourceSearchPosition,
    ),
    PublicListingSourceSearchRowMappingError,
> {
    let match_tier = u8::try_from(row.match_tier)
        .ok()
        .filter(|tier| *tier <= 5)
        .ok_or(PublicListingSourceSearchRowMappingError::MatchTier)?;
    let position = PublicListingSourceSearchPosition::new(
        match_tier,
        row.name_search,
        listing_source_core::ListingSourceId::try_from(row.source.listing_source_id)
            .map_err(|_| PublicListingSourceSearchRowMappingError::MatchTier)?,
    )
    .map_err(PublicListingSourceSearchRowMappingError::Position)?;
    let summary = map_public_listing_source(row.source)
        .map_err(PublicListingSourceSearchRowMappingError::Summary)?;

    Ok((summary, position))
}

fn escaped_like(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len());
    for character in query.chars() {
        if matches!(character, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern
}

fn has_three_consecutive_alphanumeric(query: &str) -> bool {
    let mut run = 0;
    for character in query.chars() {
        if character.is_alphanumeric() {
            run += 1;
            if run == 3 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn temporary(source: sqlx::Error) -> PublicListingSourceSearchReadError {
    PublicListingSourceSearchReadError::TemporarilyUnavailable {
        source: box_error(source),
    }
}

fn invalid(
    source: impl std::error::Error + Send + Sync + 'static,
) -> PublicListingSourceSearchReadError {
    PublicListingSourceSearchReadError::InvalidReadModel {
        source: box_error(source),
    }
}

#[cfg(test)]
mod tests {
    use super::super::public_listing_source_details_reader::DETAIL_BY_SLUG_SQL;
    use super::*;
    use crate::SqlxPublicListingSourceDetailsReaderFactory;
    use application::operation_context::{CorrelationId, OperationContext, Principal, RequestId};
    use geo::{CountryCode, SubdivisionCode};
    use listing_source_core::ListingSourceSlugId;
    use listing_source_core::ListingSourceType;
    use listing_source_service::use_cases::queries::{
        get_public_listing_source_by_slug::{
            GetPublicListingSourceBySlugHandler, GetPublicListingSourceBySlugRequest,
            GetPublicListingSourceBySlugUseCase,
        },
        get_public_listing_source_coverage::{
            GetPublicListingSourceCoverageHandler, GetPublicListingSourceCoverageUseCase,
        },
        search_public_listing_sources::{
            PublicListingSourceSearchContinuation, PublicListingSourceSearchQuery,
            SearchPublicListingSourcesHandler, SearchPublicListingSourcesRequest,
            SearchPublicListingSourcesResult, SearchPublicListingSourcesUseCase,
        },
    };
    use party_service::discovery::{
        DiscoverPartyLocationsError, PublicPartyLocation, PublicPartyLocationReader,
        PublicPartyLocationReaderFactory,
    };
    use platform_postgres::SqlxUnitOfWork;
    use std::time::{Duration, Instant};
    use test_api::{IntegrationTestService, Postgres, aura_integration_test, get_postgres_client};

    const BUSINESS_SCHEMA: Postgres = Postgres::new("migrations");

    #[test]
    fn should_escape_literal_like_metacharacters() {
        assert_eq!(r"100\%\_ready\\\\", escaped_like(r"100%_ready\\"));
    }

    #[test]
    fn should_select_contains_only_for_a_three_character_alphanumeric_run() {
        for query in ["mul", "CJK中文", "абв"] {
            assert!(has_three_consecutive_alphanumeric(query));
        }
        for query in ["mu", "a-b", "ab cd", "--"] {
            assert!(!has_three_consecutive_alphanumeric(query));
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_search_source_and_operator_names_with_ranked_literal_matching() {
        let pool = get_postgres_client().await;
        let operator_id = uuid::Uuid::now_v7();
        insert_party(&pool, operator_id, "muller-operator", "Müller Kunsthandel").await;
        insert_source(
            &pool,
            uuid::Uuid::now_v7(),
            "muller-source",
            "Müller Auktionshaus",
            operator_id,
        )
        .await;
        insert_source(
            &pool,
            uuid::Uuid::now_v7(),
            "operator-source",
            "Other Source",
            operator_id,
        )
        .await;

        let source_matches = search(&pool, request(Some("muller"), 21, None)).await;
        assert_eq!("Müller Auktionshaus", source_matches.items[0].name.as_ref());
        assert_eq!(2, source_matches.items.len());

        let operator_matches = search(&pool, request(Some("kunst"), 21, None)).await;
        assert_eq!(2, operator_matches.items.len());
        assert!(
            operator_matches
                .items
                .iter()
                .all(|item| item.operator.name.as_ref() == "Müller Kunsthandel")
        );

        let short_prefix = search(&pool, request(Some("au"), 21, None)).await;
        assert!(short_prefix.items.is_empty());
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_mark_partner_operators_on_every_search_path() {
        let pool = get_postgres_client().await;
        let partner_id = uuid::Uuid::now_v7();
        insert_party(&pool, partner_id, "partner-operator", "Partner Operator").await;
        sqlx::query(
            "INSERT INTO partnerships (partnership_id, party_id, business_state) VALUES ($1, $2, 'ACTIVE')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(partner_id)
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("insert test partnership: {error}"));
        insert_source(
            &pool,
            uuid::Uuid::now_v7(),
            "alpha-source",
            "Alpha Gallery",
            partner_id,
        )
        .await;
        let other_id = uuid::Uuid::now_v7();
        insert_party(&pool, other_id, "other-operator", "Other Operator").await;
        insert_source(
            &pool,
            uuid::Uuid::now_v7(),
            "alpine-source",
            "Alpine Gallery",
            other_id,
        )
        .await;

        for (path, query) in [
            ("browse", None),
            ("prefix", Some("al")),
            ("contains", Some("alp")),
        ] {
            let result = search(&pool, request(query, 21, None)).await;
            let partner = |slug: &str| {
                result
                    .items
                    .iter()
                    .find(|item| item.listing_source_slug_id.as_ref() == slug)
                    .map(|item| item.operator.partner)
            };

            assert_eq!(Some(true), partner("alpha-source"), "{path}");
            assert_eq!(Some(false), partner("alpine-source"), "{path}");
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_derive_view_link_from_the_source_referral_on_every_search_path() {
        let pool = get_postgres_client().await;
        let operator_id = uuid::Uuid::now_v7();
        insert_party(&pool, operator_id, "view-operator", "Gallery Operator").await;
        let referred_id = uuid::Uuid::now_v7();
        insert_source(
            &pool,
            referred_id,
            "alpha-source",
            "Alpha Gallery",
            operator_id,
        )
        .await;
        set_website(
            &pool,
            referred_id,
            "https://alpha.example.test/shop",
            Some(serde_json::json!({"kind":"PARTNERIZE","camref":"1101l3AbC"})),
        )
        .await;
        let plain_id = uuid::Uuid::now_v7();
        insert_source(
            &pool,
            plain_id,
            "alpine-source",
            "Alpine Gallery",
            operator_id,
        )
        .await;
        set_website(&pool, plain_id, "https://alpine.example.test/shop", None).await;

        for (path, query) in [
            ("browse", None),
            ("prefix", Some("al")),
            ("contains", Some("alp")),
        ] {
            let result = search(&pool, request(query, 21, None)).await;
            let view_link = |slug: &str| {
                result
                    .items
                    .iter()
                    .find(|item| item.listing_source_slug_id.as_ref() == slug)
                    .and_then(|item| item.website.as_ref())
                    .map(|website| website.view_link.clone())
            };

            let referred = view_link("alpha-source")
                .unwrap_or_else(|| panic!("{path}: alpha-source has no view link"));
            assert!(
                referred
                    .url()
                    .as_str()
                    .starts_with("https://prf.hn/click/camref:1101l3AbC/"),
                "{path}: {}",
                referred.url()
            );
            assert!(referred.is_affiliate(), "{path}");
            let plain = view_link("alpine-source")
                .unwrap_or_else(|| panic!("{path}: alpine-source has no view link"));
            assert!(
                plain
                    .url()
                    .as_str()
                    .starts_with("https://alpine.example.test/shop?utm_source=aura_historia"),
                "{path}: {}",
                plain.url()
            );
            assert!(!plain.is_affiliate(), "{path}");
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_traverse_more_than_a_thousand_matching_sources_without_duplicates() {
        let pool = get_postgres_client().await;
        let party_id = uuid::Uuid::now_v7();
        insert_party(&pool, party_id, "fanout-operator", "Fanout Operator").await;
        for index in 0..1_001 {
            insert_source(
                &pool,
                uuid::Uuid::now_v7(),
                &format!("catalogue-{index}"),
                &format!("Catalogue Match {index:04}"),
                party_id,
            )
            .await;
        }

        let mut result = search(&pool, request(Some("catalogue"), 50, None)).await;
        assert_eq!(50, result.items.len());
        assert!(result.continuation.is_some());

        let mut seen = std::collections::BTreeSet::new();
        loop {
            for item in result.items {
                assert!(seen.insert(item.listing_source_id));
            }
            let Some(continuation) = result.continuation else {
                break;
            };
            result = search(&pool, request(Some("catalogue"), 50, Some(continuation))).await;
        }
        assert_eq!(1_001, seen.len());
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_filter_by_type_and_location_default_in_alphabetical_order() {
        let pool = get_postgres_client().await;
        let operator = uuid::Uuid::now_v7();
        insert_party(&pool, operator, "located-operator", "Located Operator").await;
        let bavaria = insert_location(&pool, operator, Some(("DE", Some("DE-BY"))), "ACTIVE").await;
        let geocoded_bavaria = insert_location(&pool, operator, Some(("DE", None)), "ACTIVE").await;
        bind_accepted_resolution(&pool, geocoded_bavaria, "DE", "DE-BY").await;
        let berlin = insert_location(&pool, operator, Some(("DE", Some("DE-BE"))), "ACTIVE").await;
        let retired =
            insert_location(&pool, operator, Some(("DE", Some("DE-BY"))), "RETIRED").await;
        let unknown = insert_location(&pool, operator, None, "ACTIVE").await;
        for (slug, name, source_type, location, evidence) in [
            ("hotel", "Hotel Antiques", "DEALER", Some(bavaria), true),
            ("alpha", "Alpha Antiques", "DEALER", Some(bavaria), true),
            (
                "bravo",
                "Bravo Antiques",
                "DEALER",
                Some(geocoded_bavaria),
                true,
            ),
            (
                "charlie",
                "Charlie Antiques",
                "AUCTION_HOUSE",
                Some(bavaria),
                true,
            ),
            ("delta", "Delta Antiques", "DEALER", Some(berlin), true),
            ("echo", "Echo Antiques", "DEALER", None, false),
            ("foxtrot", "Foxtrot Antiques", "DEALER", Some(retired), true),
            ("golf", "Golf Antiques", "DEALER", Some(bavaria), false),
            ("india", "India Antiques", "DEALER", Some(unknown), true),
        ] {
            let id = uuid::Uuid::now_v7();
            insert_source(&pool, id, slug, name, operator).await;
            set_type(&pool, id, source_type).await;
            if let Some(location) = location {
                select_location(&pool, id, operator, location, evidence).await;
            }
        }
        let bavarian_dealers = || {
            PublicListingSourceSearchFilter::new(
                [ListingSourceType::Dealer],
                Some(CountryCode::DEU),
                Some(subdivision("DE-BY")),
                None,
            )
            .unwrap_or_else(|error| panic!("valid test filter: {error}"))
        };

        for query in [None, Some("lo"), Some("antiques")] {
            let first = search(&pool, filtered_request(query, bavarian_dealers(), 2, None)).await;
            assert_eq!(vec!["alpha", "bravo"], slugs(&first), "{query:?}");
            assert_eq!(3, first.total, "{query:?}");
            let second = search(
                &pool,
                filtered_request(query, bavarian_dealers(), 2, first.continuation),
            )
            .await;
            assert_eq!(vec!["hotel"], slugs(&second), "{query:?}");
            assert_eq!(3, second.total, "{query:?}");
            assert_eq!(None, second.continuation, "{query:?}");
        }

        let in_germany =
            PublicListingSourceSearchFilter::new([], Some(CountryCode::DEU), None, None)
                .unwrap_or_else(|error| panic!("valid test filter: {error}"));
        let germany = search(&pool, filtered_request(None, in_germany.clone(), 50, None)).await;
        assert_eq!(
            vec!["alpha", "bravo", "charlie", "delta", "hotel"],
            slugs(&germany)
        );
        let germany_paged = search(&pool, filtered_request(None, in_germany, 2, None)).await;
        assert_eq!(5, germany_paged.total);

        let all = search(&pool, request(None, 50, None)).await;
        let location = |slug: &str| {
            all.items
                .iter()
                .find(|item| item.listing_source_slug_id.as_ref() == slug)
                .map(|item| {
                    (
                        item.listing_source_type,
                        item.country.map(|country| country.alpha2()),
                        item.subdivision.map(|subdivision| subdivision.as_str()),
                    )
                })
                .unwrap_or_else(|| panic!("{slug} is listed"))
        };
        let dealer = ListingSourceType::Dealer;
        assert_eq!((dealer, Some("DE"), Some("DE-BY")), location("bravo"));
        assert_eq!(
            (ListingSourceType::AuctionHouse, Some("DE"), Some("DE-BY")),
            location("charlie")
        );
        assert_eq!((dealer, Some("DE"), Some("DE-BE")), location("delta"));
        for unlocated in ["echo", "foxtrot", "golf", "india"] {
            assert_eq!((dealer, None, None), location(unlocated), "{unlocated}");
        }
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_read_the_page_and_its_total_from_one_read_only_snapshot() {
        use application::transaction::{Transaction, UnitOfWork};

        let pool = get_postgres_client().await;
        let mut tx = SqlxUnitOfWork::new(pool.clone())
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin test transaction: {error}"));
        SqlxPublicListingSourceSearchReaderFactory::new()
            .in_transaction(&mut tx)
            .search(&request(None, 2, None))
            .await
            .unwrap_or_else(|error| panic!("search public sources: {error}"));
        let (isolation, read_only) = sqlx::query_as::<_, (String, String)>(
            "SELECT current_setting('transaction_isolation'), current_setting('transaction_read_only')",
        )
        .fetch_one(tx.connection())
        .await
        .unwrap_or_else(|error| panic!("read transaction settings: {error}"));
        tx.commit()
            .await
            .unwrap_or_else(|error| panic!("commit test transaction: {error}"));

        assert_eq!(
            ("repeatable read", "on"),
            (isolation.as_str(), read_only.as_str())
        );
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_count_every_match_on_every_page_and_filter_by_ingestion() {
        let pool = get_postgres_client().await;
        let operator = uuid::Uuid::now_v7();
        insert_party(&pool, operator, "count-operator", "Antique Count Operator").await;
        for (slug, name, methods) in [
            ("alpha", "Alpha Antiques", &["WEB_CRAWL"][..]),
            ("bravo", "Bravo Antiques", &[]),
            ("charlie", "Charlie Antiques", &["SHOPIFY", "WEB_CRAWL"]),
            ("delta", "Delta Antiques", &["PARTNER_API"]),
            ("echo", "Echo Antiques", &[]),
        ] {
            let id = uuid::Uuid::now_v7();
            insert_source(&pool, id, slug, name, operator).await;
            for method in methods {
                insert_ingestion_method(&pool, id, method).await;
            }
        }
        let ingestion = |ingestion| {
            PublicListingSourceSearchFilter::new([], None, None, ingestion)
                .unwrap_or_else(|error| panic!("valid test filter: {error}"))
        };

        for query in [None, Some("an"), Some("antiques")] {
            for (filter, expected) in [
                (
                    ingestion(None),
                    vec!["alpha", "bravo", "charlie", "delta", "echo"],
                ),
                (
                    ingestion(Some(PublicListingSourceIngestion::Ingested)),
                    vec!["alpha", "charlie", "delta"],
                ),
                (
                    ingestion(Some(PublicListingSourceIngestion::NotIngested)),
                    vec!["bravo", "echo"],
                ),
            ] {
                let mut continuation = None;
                let mut seen = Vec::new();
                loop {
                    let result = search(
                        &pool,
                        filtered_request(query, filter.clone(), 2, continuation),
                    )
                    .await;
                    assert_eq!(expected.len() as u64, result.total, "{query:?} {filter:?}");
                    seen.extend(slugs(&result).into_iter().map(str::to_owned));
                    continuation = result.continuation;
                    if continuation.is_none() {
                        break;
                    }
                }
                assert_eq!(expected, seen, "{query:?} {filter:?}");

                let whole = search(&pool, filtered_request(query, filter.clone(), 50, None)).await;
                assert_eq!(expected.len() as u64, whole.total, "{query:?} {filter:?}");
            }
        }

        let unmatched = search(&pool, request(Some("zz"), 2, None)).await;
        assert_eq!(0, unmatched.total);
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    async fn should_omit_a_source_from_every_search_path_and_total_when_it_is_withdrawn() {
        let pool = get_postgres_client().await;
        let operator = uuid::Uuid::now_v7();
        insert_party(&pool, operator, "antique-operator", "Antique Operator").await;
        let mut ids = Vec::new();
        for (slug, name) in [("alpha", "Alpha Antiques"), ("bravo", "Bravo Antiques")] {
            let id = uuid::Uuid::now_v7();
            insert_source(&pool, id, slug, name, operator).await;
            ids.push(id);
        }
        sqlx::query(
            "UPDATE listing_sources SET lifecycle = 'WITHDRAWN', withdrawal_reason = 'ADMIN', withdrawn_at = now(), withdrawn_by = $2 WHERE listing_source_id = $1",
        )
        .bind(ids[1])
        .bind(uuid::Uuid::now_v7())
        .execute(&pool)
        .await
        .unwrap_or_else(|error| panic!("withdraw test source: {error}"));

        // Browse, an operator-name prefix and a contains match on the source names.
        for query in [None, Some("an"), Some("antiques")] {
            let result = search(&pool, request(query, 21, None)).await;

            assert_eq!(vec!["alpha"], slugs(&result), "{query:?}");
            assert_eq!(1, result.total, "{query:?}");
        }
    }

    const PERFORMANCE_SOURCE_COUNTS: [i64; 3] = [1_000, 10_000, 100_000];
    const PERFORMANCE_SOURCES_PER_OPERATOR: i64 = 20;
    const PERFORMANCE_WARMUP_SAMPLE_COUNT: usize = 3;
    const PERFORMANCE_TIMING_SAMPLE_COUNT: usize = 25;
    const PERFORMANCE_P95_TARGET: Duration = Duration::from_millis(150);

    #[derive(Clone, Copy)]
    struct PerformanceScenario {
        source_count: i64,
        operator_count: i64,
    }

    impl PerformanceScenario {
        fn new(source_count: i64) -> Self {
            Self {
                source_count,
                operator_count: (source_count / PERFORMANCE_SOURCES_PER_OPERATOR).max(1),
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    struct PerformanceTiming {
        p50: Duration,
        p95: Duration,
    }

    #[derive(Clone, Copy)]
    struct PerformanceTimingResult {
        scenario: PerformanceScenario,
        operation: &'static str,
        timing: PerformanceTiming,
    }

    #[derive(sqlx::FromRow)]
    struct PerformanceCursor {
        listing_source_id: uuid::Uuid,
        name_search: String,
    }

    #[derive(sqlx::FromRow)]
    struct PostgreSqlPerformanceEnvironment {
        server_version: String,
        server_version_num: String,
        server_encoding: String,
        shared_buffers: String,
        effective_cache_size: String,
        work_mem: String,
        random_page_cost: String,
        jit: String,
        database_collation: String,
        database_ctype: String,
    }

    #[aura_integration_test(services = [BUSINESS_SCHEMA], isolated = true)]
    #[ignore = "opt-in real PostgreSQL public ListingSource search performance harness"]
    async fn should_capture_public_listing_source_search_postgres_performance() {
        let pool = get_postgres_client().await;
        let mut timing_results = Vec::new();
        for source_count in PERFORMANCE_SOURCE_COUNTS {
            timing_results.extend(
                run_performance_scenario(&pool, PerformanceScenario::new(source_count)).await,
            );
        }
        for result in timing_results {
            print_actual_timing_result(result);
        }
    }

    async fn run_performance_scenario(
        pool: &sqlx::PgPool,
        scenario: PerformanceScenario,
    ) -> Vec<PerformanceTimingResult> {
        sqlx::query("TRUNCATE TABLE listing_source_location_defaults, party_locations, listing_sources, parties, shipping_validity_changes RESTART IDENTITY CASCADE")
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("reset performance scenario: {error}"));
        seed_performance_sources(pool, scenario).await;
        sqlx::query("ANALYZE parties")
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("analyze performance parties: {error}"));
        for table in [
            "party_locations",
            "listing_source_location_defaults",
            "listing_sources",
            "listing_source_ingestion_methods",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("ANALYZE {table}")))
                .execute(pool)
                .await
                .unwrap_or_else(|error| panic!("analyze performance {table}: {error}"));
        }

        let source_count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM listing_sources")
            .fetch_one(pool)
            .await
            .unwrap_or_else(|error| panic!("count performance listing sources: {error}"));
        let operator_count = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM parties")
            .fetch_one(pool)
            .await
            .unwrap_or_else(|error| panic!("count performance operators: {error}"));
        assert_eq!(scenario.source_count, source_count);
        assert_eq!(scenario.operator_count, operator_count);

        let browse_cursor = performance_cursor(
            pool,
            "SELECT listing_source_id, name_search FROM listing_sources ORDER BY name_search COLLATE \"C\", listing_source_id LIMIT 11",
        )
        .await;
        let prefix_cursor = performance_cursor(
            pool,
            "SELECT listing_source_id, name_search FROM listing_sources WHERE name_search LIKE 'muller%' ORDER BY name_search COLLATE \"C\", listing_source_id LIMIT 11",
        )
        .await;
        let contains_cursor = performance_cursor(
            pool,
            "SELECT listing_source_id, name_search FROM listing_sources WHERE name_search LIKE '%auction%' AND name_search NOT LIKE 'muller%' ORDER BY name_search COLLATE \"C\", listing_source_id LIMIT 11",
        )
        .await;

        let mut transaction = pool
            .begin()
            .await
            .unwrap_or_else(|error| panic!("begin performance transaction: {error}"));
        let connection = &mut *transaction;
        print_performance_environment(connection, scenario).await;
        prepare_performance_queries(connection, scenario).await;

        let cases = vec![
            (
                "browse-first-page",
                performance_statement_name("public_listing_source_browse_first", scenario),
                "21".to_owned(),
            ),
            (
                "browse-later-page",
                performance_statement_name("public_listing_source_browse_later", scenario),
                format!(
                    "'{}', '{}', 21",
                    sql_literal(&browse_cursor.name_search),
                    browse_cursor.listing_source_id
                ),
            ),
            (
                "prefix-first-page",
                performance_statement_name("public_listing_source_prefix_first", scenario),
                "'mu', 'mu%', 21".to_owned(),
            ),
            (
                "prefix-later-page",
                performance_statement_name("public_listing_source_prefix_later", scenario),
                format!(
                    "'mu', 'mu%', 1, '{}', '{}', 21",
                    sql_literal(&prefix_cursor.name_search),
                    prefix_cursor.listing_source_id
                ),
            ),
            (
                "contains-first-page",
                performance_statement_name("public_listing_source_contains_first", scenario),
                "'auction', 'auction%', '%auction%', 21".to_owned(),
            ),
            (
                "contains-later-page",
                performance_statement_name("public_listing_source_contains_later", scenario),
                format!(
                    "'auction', 'auction%', '%auction%', 1, '{}', '{}', 21",
                    sql_literal(&contains_cursor.name_search),
                    contains_cursor.listing_source_id
                ),
            ),
            (
                "prefix-count",
                performance_statement_name("public_listing_source_prefix_count", scenario),
                "'mu', 'mu%'".to_owned(),
            ),
            (
                "contains-count",
                performance_statement_name("public_listing_source_contains_count", scenario),
                "'auction', 'auction%', '%auction%'".to_owned(),
            ),
            (
                "slug-lookup",
                performance_statement_name("public_listing_source_slug_lookup", scenario),
                "'performance-source-000009'".to_owned(),
            ),
        ];
        capture_plan_mode(connection, scenario, "force_custom_plan", &cases).await;
        capture_plan_mode(connection, scenario, "force_generic_plan", &cases).await;
        transaction
            .commit()
            .await
            .unwrap_or_else(|error| panic!("commit performance transaction: {error}"));
        capture_actual_reader_timings(pool, scenario).await
    }

    async fn capture_actual_reader_timings(
        pool: &sqlx::PgPool,
        scenario: PerformanceScenario,
    ) -> Vec<PerformanceTimingResult> {
        let unfiltered = PublicListingSourceSearchFilter::default;
        let bavarian_dealers = || {
            PublicListingSourceSearchFilter::new(
                [ListingSourceType::Dealer],
                Some(CountryCode::DEU),
                Some(subdivision("DE-BY")),
                None,
            )
            .unwrap_or_else(|error| panic!("valid performance filter: {error}"))
        };
        let in_austria = || {
            PublicListingSourceSearchFilter::new([], Some(CountryCode::AUT), None, None)
                .unwrap_or_else(|error| panic!("valid performance filter: {error}"))
        };
        let ingested = |country| {
            PublicListingSourceSearchFilter::new(
                [],
                country,
                None,
                Some(PublicListingSourceIngestion::Ingested),
            )
            .unwrap_or_else(|error| panic!("valid performance filter: {error}"))
        };
        let nowhere = || {
            PublicListingSourceSearchFilter::new(
                [ListingSourceType::AuctionHouse],
                Some(CountryCode::JPN),
                None,
                None,
            )
            .unwrap_or_else(|error| panic!("valid performance filter: {error}"))
        };
        let mut results = Vec::new();
        for (operation, timing) in [
            (
                "browse",
                measure_search_handler(pool, None, unfiltered(), true).await,
            ),
            (
                "prefix",
                measure_search_handler(pool, Some("mu"), unfiltered(), true).await,
            ),
            (
                "contains",
                measure_search_handler(pool, Some("auction"), unfiltered(), true).await,
            ),
            (
                "browse-type-country-subdivision",
                measure_search_handler(pool, None, bavarian_dealers(), true).await,
            ),
            (
                "browse-minority-country",
                measure_search_handler(pool, None, in_austria(), true).await,
            ),
            (
                "browse-without-matches",
                measure_search_handler(pool, None, nowhere(), false).await,
            ),
            (
                "browse-ingested",
                measure_search_handler(pool, None, ingested(None), true).await,
            ),
            (
                "browse-ingested-country",
                measure_search_handler(pool, None, ingested(Some(CountryCode::DEU)), true).await,
            ),
            (
                "contains-ingested",
                measure_search_handler(pool, Some("auction"), ingested(None), true).await,
            ),
            (
                "contains-type-country-subdivision",
                measure_search_handler(pool, Some("auction"), bavarian_dealers(), true).await,
            ),
            (
                "prefix-without-matches",
                measure_search_handler(pool, Some("mu"), nowhere(), false).await,
            ),
            ("slug", measure_slug_handler(pool).await),
            ("coverage", measure_coverage_handler(pool).await),
        ] {
            assert!(
                timing.p95 <= PERFORMANCE_P95_TARGET,
                "local p95 target exceeded for {operation} at {} ListingSources: {:.3} ms > {:.3} ms",
                scenario.source_count,
                timing.p95.as_secs_f64() * 1_000.0,
                PERFORMANCE_P95_TARGET.as_secs_f64() * 1_000.0,
            );
            results.push(PerformanceTimingResult {
                scenario,
                operation,
                timing,
            });
        }
        results
    }

    fn print_actual_timing_result(result: PerformanceTimingResult) {
        println!(
            "PUBLIC_LISTING_SOURCE_SEARCH_PERFORMANCE timing scenario_listing_sources={} scenario_operators={} operation={} warmup_samples={} measured_samples={} percentile=nearest-rank p50_ms={:.3} p95_ms={:.3} p95_target_ms={:.3} caveat=warm-local-sequential",
            result.scenario.source_count,
            result.scenario.operator_count,
            result.operation,
            PERFORMANCE_WARMUP_SAMPLE_COUNT,
            PERFORMANCE_TIMING_SAMPLE_COUNT,
            result.timing.p50.as_secs_f64() * 1_000.0,
            result.timing.p95.as_secs_f64() * 1_000.0,
            PERFORMANCE_P95_TARGET.as_secs_f64() * 1_000.0,
        );
    }

    async fn measure_search_handler(
        pool: &sqlx::PgPool,
        query: Option<&str>,
        filter: PublicListingSourceSearchFilter,
        expect_matches: bool,
    ) -> PerformanceTiming {
        let mut samples = Vec::with_capacity(PERFORMANCE_TIMING_SAMPLE_COUNT);
        for sample_index in 0..(PERFORMANCE_WARMUP_SAMPLE_COUNT + PERFORMANCE_TIMING_SAMPLE_COUNT) {
            let started = Instant::now();
            let result = search(pool, filtered_request(query, filter.clone(), 21, None)).await;
            assert_eq!(
                expect_matches,
                !result.items.is_empty(),
                "timed search must match the fixtures it expects"
            );
            if sample_index >= PERFORMANCE_WARMUP_SAMPLE_COUNT {
                samples.push(started.elapsed());
            }
        }
        summarize_timing(samples)
    }

    async fn measure_slug_handler(pool: &sqlx::PgPool) -> PerformanceTiming {
        let mut samples = Vec::with_capacity(PERFORMANCE_TIMING_SAMPLE_COUNT);
        for sample_index in 0..(PERFORMANCE_WARMUP_SAMPLE_COUNT + PERFORMANCE_TIMING_SAMPLE_COUNT) {
            let started = Instant::now();
            let profile = GetPublicListingSourceBySlugHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                SqlxPublicListingSourceDetailsReaderFactory::new(),
                crate::SqlxLocationDefaultReaderFactory,
                NoPublicLocations,
            )
            .execute(
                &performance_operation_context(),
                GetPublicListingSourceBySlugRequest {
                    slug_id: ListingSourceSlugId::raw("performance-source-000009")
                        .unwrap_or_else(|error| panic!("valid performance slug: {error}")),
                },
            )
            .await
            .unwrap_or_else(|error| panic!("timed public slug lookup: {error}"));
            assert_eq!(
                "performance-source-000009",
                profile.source.listing_source_slug_id.as_ref()
            );
            if sample_index >= PERFORMANCE_WARMUP_SAMPLE_COUNT {
                samples.push(started.elapsed());
            }
        }
        summarize_timing(samples)
    }

    async fn measure_coverage_handler(pool: &sqlx::PgPool) -> PerformanceTiming {
        let mut samples = Vec::with_capacity(PERFORMANCE_TIMING_SAMPLE_COUNT);
        for sample_index in 0..(PERFORMANCE_WARMUP_SAMPLE_COUNT + PERFORMANCE_TIMING_SAMPLE_COUNT) {
            let started = Instant::now();
            let coverage = GetPublicListingSourceCoverageHandler::new(
                SqlxUnitOfWork::new(pool.clone()),
                crate::SqlxPublicListingSourceCoverageReaderFactory::new(),
            )
            .execute(&performance_operation_context())
            .await
            .unwrap_or_else(|error| panic!("timed public coverage: {error}"));
            assert!(coverage.total().dealers + coverage.total().auction_houses > 0);
            if sample_index >= PERFORMANCE_WARMUP_SAMPLE_COUNT {
                samples.push(started.elapsed());
            }
        }
        summarize_timing(samples)
    }

    /// The timed slug has no location default, so no PartyLocation is ever read.
    struct NoPublicLocations;

    impl PublicPartyLocationReaderFactory<platform_postgres::SqlxTransaction> for NoPublicLocations {
        fn in_transaction<'tx>(
            &'tx self,
            _tx: &'tx mut platform_postgres::SqlxTransaction,
        ) -> impl PublicPartyLocationReader + 'tx {
            NoPublicLocations
        }
    }

    #[async_trait::async_trait]
    impl PublicPartyLocationReader for NoPublicLocations {
        async fn find(
            &mut self,
            _location_id: party_core::party_location_id::PartyLocationId,
        ) -> Result<Option<PublicPartyLocation>, DiscoverPartyLocationsError> {
            unreachable!("the timed performance source has no location default")
        }
    }

    fn summarize_timing(mut samples: Vec<Duration>) -> PerformanceTiming {
        assert_eq!(PERFORMANCE_TIMING_SAMPLE_COUNT, samples.len());
        samples.sort_unstable();
        PerformanceTiming {
            p50: samples[nearest_rank_index(samples.len(), 50)],
            p95: samples[nearest_rank_index(samples.len(), 95)],
        }
    }

    fn nearest_rank_index(sample_count: usize, percentile: usize) -> usize {
        ((sample_count * percentile).div_ceil(100)).saturating_sub(1)
    }

    fn performance_operation_context() -> OperationContext {
        OperationContext {
            principal: Principal::Anonymous,
            request_id: RequestId::new("performance-request"),
            correlation_id: CorrelationId::new("performance-correlation"),
        }
    }

    async fn seed_performance_sources(pool: &sqlx::PgPool, scenario: PerformanceScenario) {
        sqlx::query(
            "INSERT INTO parties (party_id, party_slug_id, name) SELECT ('00000000-0000-7000-8000-' || lpad(operator_index::text, 12, '0'))::uuid, 'performance-operator-' || lpad(operator_index::text, 6, '0'), CASE WHEN operator_index % 20 = 0 THEN 'Müller Auction Operator ' || operator_index ELSE 'Regional Operator ' || operator_index END FROM generate_series(0, $1) AS operator_index",
        )
        .bind(scenario.operator_count - 1)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("seed performance operators: {error}"));

        sqlx::query(
            "INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) SELECT ('00000000-0000-7001-8000-' || lpad(source_index::text, 12, '0'))::uuid, 'performance-source-' || lpad(source_index::text, 6, '0'), CASE WHEN source_index % 25 = 0 THEN 'Müller Auction House ' || source_index WHEN source_index % 25 = 1 THEN 'Auction Catalogue ' || source_index ELSE 'Regional Source ' || source_index END, ('00000000-0000-7000-8000-' || lpad((source_index % $1)::text, 12, '0'))::uuid, 'DEALER' FROM generate_series(0, $2) AS source_index",
        )
        .bind(scenario.operator_count)
        .bind(scenario.source_count - 1)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("seed performance listing sources: {error}"));

        // One site per operator: every tenth in Austria, the others alternately in Bavaria and
        // Berlin. Nine in ten sources select their operator's site.
        sqlx::query(
            "INSERT INTO party_locations (party_location_id, party_id, label, geography, lifecycle, created_actor, updated_actor) SELECT ('00000000-0000-7002-8000-' || lpad(operator_index::text, 12, '0'))::uuid, ('00000000-0000-7000-8000-' || lpad(operator_index::text, 12, '0'))::uuid, 'Site', jsonb_build_object('reference_release', 'iso-codes-4.20.1', 'address_text', 'Site', 'country', CASE WHEN operator_index % 10 = 0 THEN 'AT' ELSE 'DE' END, 'subdivision', CASE WHEN operator_index % 10 = 0 THEN 'AT-9' WHEN operator_index % 2 = 0 THEN 'DE-BY' ELSE 'DE-BE' END, 'postal_code', NULL), 'ACTIVE', 'SERVICE:test', 'SERVICE:test' FROM generate_series(0, $1) AS operator_index",
        )
        .bind(scenario.operator_count - 1)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("seed performance party locations: {error}"));
        sqlx::query(
            "INSERT INTO listing_source_location_defaults (listing_source_id, party_id, party_location_id, business_evidence, revision, updated_actor) SELECT ('00000000-0000-7001-8000-' || lpad(source_index::text, 12, '0'))::uuid, ('00000000-0000-7000-8000-' || lpad((source_index % $1)::text, 12, '0'))::uuid, ('00000000-0000-7002-8000-' || lpad((source_index % $1)::text, 12, '0'))::uuid, '{\"scope\": \"ASSOCIATED_BUSINESS\", \"reference\": \"performance\"}'::jsonb, 2, 'SERVICE:test' FROM generate_series(0, $2) AS source_index WHERE source_index % 10 <> 9",
        )
        .bind(scenario.operator_count)
        .bind(scenario.source_count - 1)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("seed performance location defaults: {error}"));
        // Two in three sources are ingested.
        sqlx::query(
            "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) SELECT ('00000000-0000-7001-8000-' || lpad(source_index::text, 12, '0'))::uuid, 'WEB_CRAWL' FROM generate_series(0, $1) AS source_index WHERE source_index % 3 <> 2",
        )
        .bind(scenario.source_count - 1)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("seed performance ingestion methods: {error}"));
    }

    async fn performance_cursor(pool: &sqlx::PgPool, query: &'static str) -> PerformanceCursor {
        sqlx::query_as::<_, PerformanceCursor>(query)
            .fetch_all(pool)
            .await
            .unwrap_or_else(|error| panic!("select performance cursor rows: {error}"))
            .into_iter()
            .nth(10)
            .unwrap_or_else(|| panic!("performance cursor fixture needs 11 ordered rows"))
    }

    async fn print_performance_environment(
        connection: &mut sqlx::PgConnection,
        scenario: PerformanceScenario,
    ) {
        let environment = sqlx::query_as::<_, PostgreSqlPerformanceEnvironment>(
            "SELECT current_setting('server_version') AS server_version, current_setting('server_version_num') AS server_version_num, current_setting('server_encoding') AS server_encoding, current_setting('shared_buffers') AS shared_buffers, current_setting('effective_cache_size') AS effective_cache_size, current_setting('work_mem') AS work_mem, current_setting('random_page_cost') AS random_page_cost, current_setting('jit') AS jit, database.datcollate AS database_collation, database.datctype AS database_ctype FROM pg_database AS database WHERE database.datname = current_database()",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap_or_else(|error| panic!("read performance environment: {error}"));
        let image_override = std::env::var("AURA_TEST_POSTGRES_IMAGE")
            .unwrap_or_else(|_| "test-api pinned image (no override)".to_owned());

        println!(
            "PUBLIC_LISTING_SOURCE_SEARCH_PERFORMANCE environment image_override={image_override:?} server_version={:?} server_version_num={} encoding={} database_collation={:?} database_ctype={:?} shared_buffers={} effective_cache_size={} work_mem={} random_page_cost={} jit={} scenario_operators={} scenario_listing_sources={}",
            environment.server_version,
            environment.server_version_num,
            environment.server_encoding,
            environment.database_collation,
            environment.database_ctype,
            environment.shared_buffers,
            environment.effective_cache_size,
            environment.work_mem,
            environment.random_page_cost,
            environment.jit,
            scenario.operator_count,
            scenario.source_count,
        );
    }

    async fn prepare_performance_queries(
        connection: &mut sqlx::PgConnection,
        scenario: PerformanceScenario,
    ) {
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_browse_first", scenario),
            "bigint",
            &format!("{BROWSE_SQL} WHERE s.lifecycle = 'ACTIVE' ORDER BY s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT $1{CARDS_OF_PAGE}"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_browse_later", scenario),
            "text, uuid, bigint",
            &format!("{BROWSE_SQL} WHERE s.lifecycle = 'ACTIVE' AND (s.name_search COLLATE \"C\" > $1 COLLATE \"C\" OR (s.name_search COLLATE \"C\" = $1 COLLATE \"C\" AND s.listing_source_id > $2)) ORDER BY s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT $3{CARDS_OF_PAGE}"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_prefix_first", scenario),
            "text, text, bigint",
            &format!("WITH input AS (SELECT $1::text AS query, $2{PREFIX_SQL_AFTER_INPUT} WHERE s.lifecycle = 'ACTIVE' ORDER BY b.match_tier ASC, s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT $3{CARDS_OF_PAGE}"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_prefix_later", scenario),
            "text, text, smallint, text, uuid, bigint",
            &format!("WITH input AS (SELECT $1::text AS query, $2{PREFIX_SQL_AFTER_INPUT} WHERE s.lifecycle = 'ACTIVE' AND (b.match_tier > $3 OR (b.match_tier = $3 AND s.name_search COLLATE \"C\" > $4 COLLATE \"C\") OR (b.match_tier = $3 AND s.name_search COLLATE \"C\" = $4 COLLATE \"C\" AND s.listing_source_id > $5)) ORDER BY b.match_tier ASC, s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT $6{CARDS_OF_PAGE}"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_contains_first", scenario),
            "text, text, text, bigint",
            &format!("WITH input AS (SELECT $1::text AS query, $2::text AS prefix_pattern, $3{CONTAINS_SQL_AFTER_INPUT} WHERE s.lifecycle = 'ACTIVE' ORDER BY b.match_tier ASC, s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT $4{CARDS_OF_PAGE}"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_contains_later", scenario),
            "text, text, text, smallint, text, uuid, bigint",
            &format!("WITH input AS (SELECT $1::text AS query, $2::text AS prefix_pattern, $3{CONTAINS_SQL_AFTER_INPUT} WHERE s.lifecycle = 'ACTIVE' AND (b.match_tier > $4 OR (b.match_tier = $4 AND s.name_search COLLATE \"C\" > $5 COLLATE \"C\") OR (b.match_tier = $4 AND s.name_search COLLATE \"C\" = $5 COLLATE \"C\" AND s.listing_source_id > $6)) ORDER BY b.match_tier ASC, s.name_search COLLATE \"C\" ASC, s.listing_source_id ASC LIMIT $7{CARDS_OF_PAGE}"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_prefix_count", scenario),
            "text, text",
            &format!("WITH input AS (SELECT $1::text AS query, $2{PREFIX_SQL_AFTER_INPUT} WHERE s.lifecycle = 'ACTIVE') SELECT count(*) FROM page"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_contains_count", scenario),
            "text, text, text",
            &format!("WITH input AS (SELECT $1::text AS query, $2::text AS prefix_pattern, $3{CONTAINS_SQL_AFTER_INPUT} WHERE s.lifecycle = 'ACTIVE') SELECT count(*) FROM page"),
        )
        .await;
        prepare_performance_query(
            connection,
            &performance_statement_name("public_listing_source_slug_lookup", scenario),
            "text",
            DETAIL_BY_SLUG_SQL,
        )
        .await;
    }

    async fn prepare_performance_query(
        connection: &mut sqlx::PgConnection,
        name: &str,
        parameter_types: &str,
        query: &str,
    ) {
        // Names, types, and SQL come only from this fixed harness; no external input reaches it.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PREPARE {name} ({parameter_types}) AS {query}"
        )))
        .persistent(false)
        .execute(&mut *connection)
        .await
        .unwrap_or_else(|error| panic!("prepare performance query {name}: {error}"));
    }

    async fn capture_plan_mode(
        connection: &mut sqlx::PgConnection,
        scenario: PerformanceScenario,
        mode: &str,
        cases: &[(&str, String, String)],
    ) {
        sqlx::query("SELECT set_config('plan_cache_mode', $1, true)")
            .bind(mode)
            .execute(&mut *connection)
            .await
            .unwrap_or_else(|error| panic!("set performance plan mode {mode}: {error}"));

        for (label, name, arguments) in cases {
            let plan = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS, SETTINGS, FORMAT TEXT) EXECUTE {name}({arguments})"
            )))
            .persistent(false)
            .fetch_all(&mut *connection)
            .await
            .unwrap_or_else(|error| panic!("explain performance {label} in {mode}: {error}"));
            assert!(
                !plan.is_empty(),
                "performance plan must not be empty: {label}"
            );
            println!(
                "PUBLIC_LISTING_SOURCE_SEARCH_PERFORMANCE scenario_listing_sources={} scenario_operators={} case={label} plan_cache_mode={mode}\n{}",
                scenario.source_count,
                scenario.operator_count,
                plan.join("\n")
            );
        }
    }

    fn performance_statement_name(base: &str, scenario: PerformanceScenario) -> String {
        format!("{base}_{}", scenario.source_count)
    }

    fn sql_literal(value: &str) -> String {
        value.replace('\'', "''")
    }

    fn request(
        query: Option<&str>,
        size: u8,
        continuation: Option<PublicListingSourceSearchContinuation>,
    ) -> SearchPublicListingSourcesRequest {
        filtered_request(
            query,
            PublicListingSourceSearchFilter::default(),
            size,
            continuation,
        )
    }

    fn filtered_request(
        query: Option<&str>,
        filter: PublicListingSourceSearchFilter,
        size: u8,
        continuation: Option<PublicListingSourceSearchContinuation>,
    ) -> SearchPublicListingSourcesRequest {
        SearchPublicListingSourcesRequest::new(
            PublicListingSourceSearchQuery::new(query.map(ToOwned::to_owned))
                .unwrap_or_else(|error| panic!("valid test query: {error}")),
            filter,
            size,
            continuation,
        )
        .unwrap_or_else(|error| panic!("valid test request: {error}"))
    }

    async fn search(
        pool: &sqlx::PgPool,
        request: SearchPublicListingSourcesRequest,
    ) -> SearchPublicListingSourcesResult {
        SearchPublicListingSourcesHandler::new(
            SqlxUnitOfWork::new(pool.clone()),
            SqlxPublicListingSourceSearchReaderFactory::new(),
        )
        .execute(
            &OperationContext {
                principal: Principal::Anonymous,
                request_id: RequestId::new("request"),
                correlation_id: CorrelationId::new("correlation"),
            },
            request,
        )
        .await
        .unwrap_or_else(|error| panic!("search public sources: {error}"))
    }

    async fn insert_party(pool: &sqlx::PgPool, id: uuid::Uuid, slug: &str, name: &str) {
        sqlx::query("INSERT INTO parties (party_id, party_slug_id, name) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(slug)
            .bind(name)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("insert test party: {error}"));
    }

    async fn set_website(
        pool: &sqlx::PgPool,
        id: uuid::Uuid,
        url: &str,
        referral_configuration: Option<serde_json::Value>,
    ) {
        sqlx::query("UPDATE listing_sources SET url = $2, referral_configuration = $3 WHERE listing_source_id = $1")
            .bind(id)
            .bind(url)
            .bind(referral_configuration)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("set test source website: {error}"));
    }

    async fn set_type(pool: &sqlx::PgPool, id: uuid::Uuid, source_type: &str) {
        sqlx::query(
            "UPDATE listing_sources SET listing_source_type = $2 WHERE listing_source_id = $1",
        )
        .bind(id)
        .bind(source_type)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("set test source type: {error}"));
    }

    async fn insert_location(
        pool: &sqlx::PgPool,
        party_id: uuid::Uuid,
        submitted: Option<(&str, Option<&str>)>,
        lifecycle: &str,
    ) -> uuid::Uuid {
        let location_id = uuid::Uuid::now_v7();
        let geography = submitted.map(|(country, subdivision)| {
            serde_json::json!({"reference_release": "iso-codes-4.20.1", "address_text": "Site", "country": country, "subdivision": subdivision, "postal_code": null})
        });
        sqlx::query("INSERT INTO party_locations (party_location_id, party_id, label, geography, lifecycle, created_actor, updated_actor) VALUES ($1, $2, 'Site', $3, $4, 'SERVICE:test', 'SERVICE:test')")
            .bind(location_id)
            .bind(party_id)
            .bind(geography)
            .bind(lifecycle)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("insert test party location: {error}"));
        location_id
    }

    /// Selects the location as the source's default, with business-association evidence when
    /// `evidence` is set.
    async fn select_location(
        pool: &sqlx::PgPool,
        source_id: uuid::Uuid,
        party_id: uuid::Uuid,
        location_id: uuid::Uuid,
        evidence: bool,
    ) {
        let business = evidence.then(
            || serde_json::json!({"scope": "ASSOCIATED_BUSINESS", "reference": "source catalogue"}),
        );
        sqlx::query("INSERT INTO listing_source_location_defaults (listing_source_id, party_id, party_location_id, business_evidence, revision, updated_actor) VALUES ($1, $2, $3, $4, 2, 'SERVICE:test')")
            .bind(source_id)
            .bind(party_id)
            .bind(location_id)
            .bind(business)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("insert test location default: {error}"));
    }

    /// Accepted geocoding of the location's first revision, in the shape `geo-postgres` stores.
    async fn bind_accepted_resolution(
        pool: &sqlx::PgPool,
        location_id: uuid::Uuid,
        country: &str,
        subdivision: &str,
    ) {
        const PROFILE: &str = "PUBLIC_LISTING_SOURCE_SEARCH_TEST";
        sqlx::query(
            "INSERT INTO geo_resolution_provider_controls (profile) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(PROFILE)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test geocoding profile: {error}"));
        let resolution_id = uuid::Uuid::now_v7();
        let evidence = serde_json::json!({
            "status": "ACCEPTED",
            "accepted_index": 0,
            "candidates": [{
                "description": {"reference_release": "iso-codes-4.20.1", "address_text": null, "country": country, "subdivision": subdivision, "postal_code": null},
                "position": null,
                "acceptable": true,
                "provider": "TEST",
                "product": "TEST",
                "data_source": "TEST",
                "region": "TEST",
                "profile": PROFILE,
                "external_reference": "synthetic-site",
                "attribution_url": "https://example.test/attribution"
            }],
        });
        sqlx::query("INSERT INTO geo_resolutions (resolution_id, fingerprint, profile, policy_version, scope_key, input, generation, status, evidence) VALUES ($1, $2, $3, 'PRECISION_FIRST_V1', $2, '{}', 1, 'ACCEPTED', $4)")
            .bind(resolution_id)
            .bind(resolution_id.simple().to_string().repeat(2))
            .bind(PROFILE)
            .bind(evidence)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("insert test geocoding resolution: {error}"));
        sqlx::query("INSERT INTO geo_resolution_bindings (subject_kind, subject_id, resolution_id, input_revision, guard) VALUES ('PARTY_LOCATION', $1, $2, 1, 1)")
            .bind(location_id)
            .bind(resolution_id)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("bind test geocoding resolution: {error}"));
    }

    fn subdivision(code: &str) -> SubdivisionCode {
        SubdivisionCode::new(code).unwrap_or_else(|error| panic!("valid test subdivision: {error}"))
    }

    fn slugs(result: &SearchPublicListingSourcesResult) -> Vec<&str> {
        result
            .items
            .iter()
            .map(|item| item.listing_source_slug_id.as_ref())
            .collect()
    }

    async fn insert_ingestion_method(pool: &sqlx::PgPool, source_id: uuid::Uuid, method: &str) {
        sqlx::query(
            "INSERT INTO listing_source_ingestion_methods (listing_source_id, ingestion_method) VALUES ($1, $2)",
        )
        .bind(source_id)
        .bind(method)
        .execute(pool)
        .await
        .unwrap_or_else(|error| panic!("insert test ingestion method: {error}"));
    }

    async fn insert_source(
        pool: &sqlx::PgPool,
        id: uuid::Uuid,
        slug: &str,
        name: &str,
        party_id: uuid::Uuid,
    ) {
        sqlx::query("INSERT INTO listing_sources (listing_source_id, listing_source_slug_id, name, operator_party_id, listing_source_type) VALUES ($1, $2, $3, $4, 'DEALER')")
            .bind(id)
            .bind(slug)
            .bind(name)
            .bind(party_id)
            .execute(pool)
            .await
            .unwrap_or_else(|error| panic!("insert test source: {error}"));
    }
}
