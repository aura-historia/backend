use crate::mapping::{AuctionRow, map_error, map_stored_auction};
use application::{
    error::{BoxError, box_error},
    pagination::{Cursor, CursoredResult},
};
use auction_core::{AuctionSchedule, AuctionSchedulePoint};
use auction_service::ports::{
    AuctionDirectoryCursor, AuctionDirectoryReadError, AuctionDirectoryReader,
    AuctionSourceOperatorSummary, ListAuctionsDirectoryRequest, ListAuctionsDirectoryResult,
    PublicAuctionDirectoryItem, PublicAuctionDirectorySourceSummary,
};
use domain_primitives::sort::SortOrder;
use listing_source_core::{ListingSourceId, ListingSourceName, ListingSourceSlugId};
use party_core::party_name::PartyName;
use sqlx::{PgPool, Postgres, QueryBuilder};

#[derive(Clone)]
pub struct SqlxAuctionDirectoryReader {
    pool: PgPool,
}

impl SqlxAuctionDirectoryReader {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(Debug, sqlx::FromRow)]
struct AuctionDirectoryRow {
    auction_id: uuid::Uuid,
    listing_source_id: uuid::Uuid,
    source_auction_id: String,
    name_text: Option<String>,
    name_language: Option<String>,
    catalogue_url: Option<String>,
    format: Option<String>,
    bidding_opens_at: Option<time::OffsetDateTime>,
    live_starts_at: Option<time::OffsetDateTime>,
    lots_begin_closing_at: Option<time::OffsetDateTime>,
    scheduled_end_at: Option<time::OffsetDateTime>,
    reported_status: Option<String>,
    reported_lot_count: Option<i64>,
    version: i64,
    created: time::OffsetDateTime,
    updated: time::OffsetDateTime,
    listing_source_slug_id: String,
    listing_source_name: String,
    operator_name: String,
    operator_partner: bool,
}

impl AuctionDirectoryRow {
    fn auction(self) -> AuctionRow {
        AuctionRow {
            auction_id: self.auction_id,
            listing_source_id: self.listing_source_id,
            source_auction_id: self.source_auction_id,
            name_text: self.name_text,
            name_language: self.name_language,
            catalogue_url: self.catalogue_url,
            format: self.format,
            bidding_opens_at: self.bidding_opens_at,
            live_starts_at: self.live_starts_at,
            lots_begin_closing_at: self.lots_begin_closing_at,
            scheduled_end_at: self.scheduled_end_at,
            reported_status: self.reported_status,
            reported_lot_count: self.reported_lot_count,
            version: self.version,
            created: self.created,
            updated: self.updated,
        }
    }
}

#[async_trait::async_trait]
impl AuctionDirectoryReader for SqlxAuctionDirectoryReader {
    async fn list(
        &self,
        request: &ListAuctionsDirectoryRequest,
    ) -> Result<ListAuctionsDirectoryResult, AuctionDirectoryReadError> {
        let cursor = request.cursor.clone().unwrap_or_default();
        let size = cursor.size.clamp(1, 100);
        let size_usize = usize::try_from(size).map_err(invalid_read_model)?;
        let limit = i64::try_from(size + 1).map_err(invalid_read_model)?;

        let mut builder = QueryBuilder::<Postgres>::new(
            "SELECT a.auction_id, a.listing_source_id, a.source_auction_id, a.name_text, a.name_language, a.catalogue_url, a.format, a.bidding_opens_at, a.live_starts_at, a.lots_begin_closing_at, a.scheduled_end_at, a.reported_status, a.reported_lot_count, a.version, a.created, a.updated, s.listing_source_slug_id, s.name AS listing_source_name, source_operator.name AS operator_name, operator_partnership.partnership_id IS NOT NULL AS operator_partner FROM auctions a JOIN listing_sources s ON s.listing_source_id = a.listing_source_id JOIN parties source_operator ON source_operator.party_id = s.operator_party_id LEFT JOIN partnerships operator_partnership ON operator_partnership.party_id = s.operator_party_id AND operator_partnership.business_state = 'ACTIVE' WHERE s.lifecycle = 'ACTIVE'",
        );
        push_filters(&mut builder, request)?;
        push_pagination(&mut builder, request, cursor.search_after.as_ref());
        builder.push(" LIMIT ").push_bind(limit);

        let mut connection = self.pool.acquire().await.map_err(query_error)?;
        let mut rows = builder
            .build_query_as::<AuctionDirectoryRow>()
            .fetch_all(&mut *connection)
            .await
            .map_err(query_error)?;
        let has_more = rows.len() > size_usize;
        if has_more {
            rows.truncate(size_usize);
        }
        let items = rows
            .into_iter()
            .map(map_directory_item)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|source| AuctionDirectoryReadError::InvalidReadModel { source })?;
        let search_after = has_more.then(|| {
            let item = &items[items.len() - 1];
            AuctionDirectoryCursor {
                created: item.created,
                auction_id: item.auction_id,
                scheduled: request
                    .sort
                    .and_then(|role| schedule_instant(&item.schedule, role)),
                scope: request.scope(),
            }
        });

        Ok(CursoredResult {
            items,
            cursor: Cursor { size, search_after },
            total: None,
        })
    }
}

fn push_filters(
    builder: &mut QueryBuilder<Postgres>,
    request: &ListAuctionsDirectoryRequest,
) -> Result<(), AuctionDirectoryReadError> {
    if let Some(listing_source_id) = request.listing_source_id {
        builder
            .push(" AND a.listing_source_id = ")
            .push_bind(listing_source_id.as_uuid());
    }
    if let Some(format) = request.format {
        builder.push(" AND a.format = ").push_bind(format.as_str());
    }
    if let Some(reported_status) = request.reported_status {
        builder
            .push(" AND a.reported_status = ")
            .push_bind(reported_status.as_str());
    }
    if let Some(schedule) = request.schedule.as_ref() {
        let (Some(min), Some(max)) = (schedule.range.min, schedule.range.max) else {
            return Err(AuctionDirectoryReadError::InvalidReadModel {
                source: box_error(std::io::Error::other(
                    "Auction directory schedule filter has incomplete range",
                )),
            });
        };
        builder
            .push(" AND a.")
            .push(schedule_column(schedule.role))
            .push(" >= ")
            .push_bind(min)
            .push(" AND a.")
            .push(schedule_column(schedule.role))
            .push(" < ")
            .push_bind(max);
    }
    Ok(())
}

fn push_pagination(
    builder: &mut QueryBuilder<Postgres>,
    request: &ListAuctionsDirectoryRequest,
    search_after: Option<&AuctionDirectoryCursor>,
) {
    let comparison = match request.order() {
        SortOrder::Asc => ">",
        SortOrder::Desc => "<",
    };
    let direction = match request.order() {
        SortOrder::Asc => " ASC",
        SortOrder::Desc => " DESC",
    };
    if let Some(role) = request.sort {
        let column = schedule_column(role);
        if let Some(after) = search_after {
            if let Some(instant) = after.scheduled {
                builder
                    .push(" AND (a.")
                    .push(column)
                    .push(" ")
                    .push(comparison)
                    .push(" ")
                    .push_bind(instant)
                    .push(" OR (a.")
                    .push(column)
                    .push(" = ")
                    .push_bind(instant)
                    .push(" AND a.auction_id ")
                    .push(comparison)
                    .push(" ")
                    .push_bind(after.auction_id.as_uuid())
                    .push(") OR a.")
                    .push(column)
                    .push(" IS NULL)");
            } else {
                builder
                    .push(" AND a.")
                    .push(column)
                    .push(" IS NULL AND a.auction_id ")
                    .push(comparison)
                    .push(" ")
                    .push_bind(after.auction_id.as_uuid());
            }
        }
        builder
            .push(" ORDER BY a.")
            .push(column)
            .push(direction)
            .push(" NULLS LAST, a.auction_id")
            .push(direction);
    } else {
        if let Some(after) = search_after {
            builder
                .push(" AND (a.created, a.auction_id) ")
                .push(comparison)
                .push(" (")
                .push_bind(after.created)
                .push(", ")
                .push_bind(after.auction_id.as_uuid())
                .push(")");
        }
        builder
            .push(" ORDER BY a.created")
            .push(direction)
            .push(", a.auction_id")
            .push(direction);
    }
}

fn schedule_instant(
    schedule: &AuctionSchedule,
    role: AuctionSchedulePoint,
) -> Option<time::OffsetDateTime> {
    match role {
        AuctionSchedulePoint::BiddingOpens => schedule.bidding_opens(),
        AuctionSchedulePoint::LiveStarts => schedule.live_starts(),
        AuctionSchedulePoint::LotsBeginClosing => schedule.lots_begin_closing(),
        AuctionSchedulePoint::ScheduledEnd => schedule.scheduled_end(),
    }
}

fn schedule_column(role: AuctionSchedulePoint) -> &'static str {
    match role {
        AuctionSchedulePoint::BiddingOpens => "bidding_opens_at",
        AuctionSchedulePoint::LiveStarts => "live_starts_at",
        AuctionSchedulePoint::LotsBeginClosing => "lots_begin_closing_at",
        AuctionSchedulePoint::ScheduledEnd => "scheduled_end_at",
    }
}

fn map_directory_item(row: AuctionDirectoryRow) -> Result<PublicAuctionDirectoryItem, BoxError> {
    let source_id = ListingSourceId::try_from(row.listing_source_id).map_err(box_error)?;
    let source = PublicAuctionDirectorySourceSummary {
        listing_source_id: source_id,
        slug_id: ListingSourceSlugId::raw(row.listing_source_slug_id.clone()).map_err(box_error)?,
        name: ListingSourceName::try_from(row.listing_source_name.clone()).map_err(box_error)?,
        operator: AuctionSourceOperatorSummary {
            name: PartyName::try_from(row.operator_name.clone()).map_err(box_error)?,
            partner: row.operator_partner,
        },
    };
    let stored = map_stored_auction(row.auction()).map_err(map_error)?;
    if stored.auction.key().listing_source_id() != source_id {
        return Err(box_error(std::io::Error::other(
            "persisted Auction source does not match its joined ListingSource",
        )));
    }
    let auction = stored.auction;
    Ok(PublicAuctionDirectoryItem {
        auction_id: auction.id(),
        source,
        name: auction.name().cloned(),
        format: auction.format(),
        schedule: auction.schedule().clone(),
        reported_status: auction.reported_status(),
        created: stored.created,
    })
}

fn query_error(error: sqlx::Error) -> AuctionDirectoryReadError {
    AuctionDirectoryReadError::QueryFailed {
        source: box_error(error),
    }
}

fn invalid_read_model(
    error: impl std::error::Error + Send + Sync + 'static,
) -> AuctionDirectoryReadError {
    AuctionDirectoryReadError::InvalidReadModel {
        source: box_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_use_exact_persisted_schedule_column_names() {
        assert_eq!(
            "bidding_opens_at",
            schedule_column(AuctionSchedulePoint::BiddingOpens)
        );
        assert_eq!(
            "live_starts_at",
            schedule_column(AuctionSchedulePoint::LiveStarts)
        );
        assert_eq!(
            "lots_begin_closing_at",
            schedule_column(AuctionSchedulePoint::LotsBeginClosing)
        );
        assert_eq!(
            "scheduled_end_at",
            schedule_column(AuctionSchedulePoint::ScheduledEnd)
        );
    }
}
