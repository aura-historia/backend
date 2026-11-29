mod listing_statistics;
mod source_counts;

use crate::listing_source_ingestion_counts::read_listing_source_ingestion_counts;
use admin_overview_service::{
    ports::{
        AdminListingSourceOverviewReader, AdminListingSourceOverviewReaderFactory,
        AdminOverviewReadError,
    },
    use_cases::get_admin_listing_source_overview::AdminListingSourceOverview,
};
use listing_statistics::read_listing_statistics;
use platform_postgres::SqlxTransaction;
use source_counts::read_source_counts;

#[derive(Debug, Clone, Copy, Default)]
pub struct SqlxAdminListingSourceOverviewReaderFactory;

impl SqlxAdminListingSourceOverviewReaderFactory {
    pub fn new() -> Self {
        Self
    }
}

impl AdminListingSourceOverviewReaderFactory<SqlxTransaction>
    for SqlxAdminListingSourceOverviewReaderFactory
{
    fn in_transaction<'tx>(
        &'tx self,
        tx: &'tx mut SqlxTransaction,
    ) -> impl AdminListingSourceOverviewReader + 'tx {
        SqlxAdminListingSourceOverviewReader {
            connection: tx.connection(),
        }
    }
}

struct SqlxAdminListingSourceOverviewReader<'tx> {
    connection: &'tx mut sqlx::PgConnection,
}

#[async_trait::async_trait]
impl AdminListingSourceOverviewReader for SqlxAdminListingSourceOverviewReader<'_> {
    async fn read_listing_source_overview(
        &mut self,
    ) -> Result<AdminListingSourceOverview, AdminOverviewReadError> {
        let mut sources = read_source_counts(self.connection).await?;
        let ingestion = read_listing_source_ingestion_counts(self.connection).await?;
        sources.without_ingestion_method = ingestion.without_ingestion_method;
        sources.method_assignments = ingestion.method_assignments;
        let listing_statistics = read_listing_statistics(self.connection).await?;
        Ok(AdminListingSourceOverview {
            sources,
            listing_statistics,
        })
    }
}
