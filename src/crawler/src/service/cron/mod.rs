mod config;
mod job;
mod metrics;
mod scraper;
mod spider;
mod stop;

pub use config::{
    CrawlerCronConfig, DEFAULT_SCRAPER_BATCH_TIME_BUDGET, DEFAULT_SHARED_GROUP_BATCHES,
    DEFAULT_SHOPIFY_SCRAPER_BATCHES,
};
pub use job::CrawlerCronJob;
pub use stop::CronStop;

#[cfg(test)]
pub(super) mod test_support {
    use crate::scraper::candidate_service::{ScrapeHealthSnapshot, ScraperCandidate};
    use crate::service::listing_source_registration::{
        ListingSourceRegistrationService, MockListingSourceRegistrationRepository,
        MockListingSourceRegistrationSource,
    };
    use crate::service::raw_capture::{
        MockProductListingRawCaptureService, ProductListingRawCaptureOutcome,
    };
    use listing_source_core::ListingSourceId;
    use std::hash::{Hash, Hasher};

    pub(super) fn noop_listing_source_registration() -> ListingSourceRegistrationService {
        let mut source = MockListingSourceRegistrationSource::new();
        source
            .expect_fetch_registered_listing_sources()
            .returning(|| Box::pin(async { Ok(vec![]) }));
        let mut repository = MockListingSourceRegistrationRepository::new();
        repository
            .expect_apply_snapshot()
            .returning(|_| {
                Box::pin(async {
                    Ok(crate::service::listing_source_registration::ListingSourceSnapshotResult::default())
                })
            });
        ListingSourceRegistrationService::new(Box::new(source), Box::new(repository))
    }

    pub(super) fn noop_raw_capture() -> Box<MockProductListingRawCaptureService> {
        let mut capture = MockProductListingRawCaptureService::new();
        capture.expect_capture().returning(|observations| {
            Box::pin(
                async move { vec![ProductListingRawCaptureOutcome::Persisted; observations.len()] },
            )
        });
        Box::new(capture)
    }

    /// A scraper candidate of `url` whose ListingSource is derived from the URL's host, so the
    /// candidates of one host form one ListingSource batch.
    pub(super) fn scraper_candidate(listing_source_name: &str, url: url::Url) -> ScraperCandidate {
        let crawl_host = url
            .host_str()
            .unwrap_or_default()
            .trim_start_matches("www.")
            .to_owned();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        crawl_host.hash(&mut hasher);
        let bits = hasher.finish();
        let mut raw = u128::from(bits) << 64 | u128::from(bits);
        raw = (raw & !(0xf_u128 << 76)) | (7_u128 << 76);
        raw = (raw & !(0x3_u128 << 62)) | (2_u128 << 62);
        let raw_uuid = uuid::Uuid::from_u128(raw);
        let listing_source_id = ListingSourceId::try_from(raw_uuid)
            .expect("test ListingSource UUID should use the UUIDv7 representation");
        ScraperCandidate {
            listing_source_id,
            crawl_host,
            listing_source_name: listing_source_name.to_string(),
            url_pattern: None,
            url: url.clone(),
            source_record_key: url.to_string(),
            last_source_listing_id: None,
            last_extracted_source_listing_id: None,
            last_captured_title: None,
            last_scraped_hash: None,
            last_scraped_schema_fingerprint: None,
            last_captured_raw_input_sha256: None,
            scrape_health: ScrapeHealthSnapshot {
                scrape_failure_streak: 0,
                last_scrape_error_kind: None,
                next_scrape_at: None,
            },
            is_circuit_probe: false,
            schema_review_wait: None,
            unsettled_redirect: None,
            removed_by_redirect_target: None,
            page_error_streak: 0,
            page_directive_refusals: None,
            identity_conflict_streak: 0,
            domain_move_undecided: false,
        }
    }
}
