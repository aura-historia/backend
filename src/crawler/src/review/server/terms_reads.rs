//! The terms pages the terms check read lately, as the normalised text a decision fingerprints
//! (`docs/crawler/README.md#terms-check`). The author agent reads a source's terms pages through
//! the console before it decides; its decision then fingerprints the text it read instead of
//! fetching every page again within one request's deadline, which a shop's robots.txt
//! `Crawl-delay` would exceed. The store is bounded and forgets a read after a while, so a decision
//! never rests on stale text; a page it no longer holds is fetched again.

use listing_source_core::ListingSourceId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// The most page reads held at once; a new read beyond it forgets the oldest.
const MAX_TERMS_READS: usize = 256;

/// How long a read stands for a decision: about one agent run.
const TERMS_READ_TTL: Duration = Duration::from_secs(60 * 60);

type ReadKey = (ListingSourceId, String);

/// The normalised text of the terms pages read lately, per ListingSource and page. Clones share
/// the same reads.
#[derive(Clone, Default)]
pub(super) struct TermsReads {
    reads: Arc<Mutex<HashMap<ReadKey, (String, Instant)>>>,
}

impl TermsReads {
    /// Remembers `text`, the normalised text of `page` of the ListingSource, as read now.
    pub(super) fn remember(&self, listing_source_id: ListingSourceId, page: &Url, text: String) {
        self.remember_at(listing_source_id, page, text, Instant::now());
    }

    /// The normalised text of `page` of the ListingSource, if it was read within the TTL.
    pub(super) fn recall(&self, listing_source_id: ListingSourceId, page: &Url) -> Option<String> {
        self.recall_at(listing_source_id, page, Instant::now())
    }

    fn remember_at(
        &self,
        listing_source_id: ListingSourceId,
        page: &Url,
        text: String,
        now: Instant,
    ) {
        let mut reads = self.lock();
        reads.retain(|_, (_, read_at)| now.duration_since(*read_at) < TERMS_READ_TTL);
        if reads.len() >= MAX_TERMS_READS
            && let Some(oldest) = reads
                .iter()
                .min_by_key(|(_, (_, read_at))| *read_at)
                .map(|(key, _)| key.clone())
        {
            reads.remove(&oldest);
        }
        reads.insert((listing_source_id, page.to_string()), (text, now));
    }

    fn recall_at(
        &self,
        listing_source_id: ListingSourceId,
        page: &Url,
        now: Instant,
    ) -> Option<String> {
        self.lock()
            .get(&(listing_source_id, page.to_string()))
            .filter(|(_, read_at)| now.duration_since(*read_at) < TERMS_READ_TTL)
            .map(|(text, _)| text.clone())
    }

    /// The reads, also after a thread panicked holding them: each entry is written whole.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ReadKey, (String, Instant)>> {
        self.reads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(path: &str) -> Url {
        Url::parse(&format!("https://shop.example{path}")).unwrap()
    }

    #[test]
    fn should_recall_a_read_of_the_same_source_and_page_within_its_ttl_only() {
        let reads = TermsReads::default();
        let source = ListingSourceId::new();
        let now = Instant::now();
        reads.remember_at(source, &page("/agb"), "agb text".to_owned(), now);

        assert_eq!(
            reads.recall_at(source, &page("/agb"), now + TERMS_READ_TTL / 2),
            Some("agb text".to_owned())
        );
        assert_eq!(
            reads.recall_at(source, &page("/agb"), now + TERMS_READ_TTL),
            None
        );
        assert_eq!(reads.recall_at(source, &page("/impressum"), now), None);
        assert_eq!(
            reads.recall_at(ListingSourceId::new(), &page("/agb"), now),
            None
        );
    }

    #[test]
    fn should_forget_the_oldest_read_beyond_the_bound() {
        let reads = TermsReads::default();
        let source = ListingSourceId::new();
        let start = Instant::now();
        for index in 0..=MAX_TERMS_READS {
            reads.remember_at(
                source,
                &page(&format!("/page-{index}")),
                format!("text {index}"),
                start + Duration::from_millis(u64::try_from(index).unwrap()),
            );
        }
        let now = start + Duration::from_secs(1);

        assert_eq!(reads.recall_at(source, &page("/page-0"), now), None);
        assert_eq!(
            reads.recall_at(source, &page(&format!("/page-{MAX_TERMS_READS}")), now),
            Some(format!("text {MAX_TERMS_READS}"))
        );
        assert_eq!(reads.lock().len(), MAX_TERMS_READS);
    }
}
