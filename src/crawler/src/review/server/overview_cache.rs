//! The console's shared overview: `GET /api/overview` aggregates every product URL, about a
//! second of database work, and every open console tab polls it every 15 seconds. The console
//! answers all of them from one read for [`OVERVIEW_MAX_AGE`], reads at most once at a time, and
//! reads again after a human changed something, so their change shows at once; the agents'
//! changes show with the next read. The contract is in `docs/crawler/operations.md`
//! (review service).

use crate::review::model::ConsoleOverview;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

/// How long the console answers the overview from one read.
pub(super) const OVERVIEW_MAX_AGE: Duration = Duration::from_secs(30);

/// A read, when it was made and the generation it was made in.
type LastRead<T> = Option<(Instant, u64, Arc<T>)>;

/// The last overview read and when, shared by every request of the console. A change moves the
/// generation, which a read of an earlier generation does not answer for; moving it never waits
/// for a read in progress.
pub(super) struct OverviewCache<T = ConsoleOverview> {
    last: Arc<Mutex<LastRead<T>>>,
    generation: Arc<AtomicU64>,
}

impl<T> Clone for OverviewCache<T> {
    fn clone(&self) -> Self {
        Self {
            last: Arc::clone(&self.last),
            generation: Arc::clone(&self.generation),
        }
    }
}

impl<T> Default for OverviewCache<T> {
    fn default() -> Self {
        Self {
            last: Arc::default(),
            generation: Arc::default(),
        }
    }
}

impl<T> OverviewCache<T> {
    /// The overview read less than [`OVERVIEW_MAX_AGE`] ago since the last change, or else the
    /// one `read` answers. Requests that arrive during a read wait for it and share its answer; a
    /// failed read is not kept, so the next request reads again. A read a change overtook answers
    /// its waiting requests but not the next one.
    pub(super) async fn get_or_read<F, Fut, E>(&self, read: F) -> Result<Arc<T>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let mut last = self.last.lock().await;
        let generation = self.generation.load(Ordering::SeqCst);
        if let Some((read_at, read_generation, value)) = last.as_ref()
            && *read_generation == generation
            && read_at.elapsed() < OVERVIEW_MAX_AGE
        {
            return Ok(Arc::clone(value));
        }
        let value = Arc::new(read().await?);
        *last = Some((Instant::now(), generation, Arc::clone(&value)));
        Ok(value)
    }

    /// Makes the next request read again: something the overview counts changed. It does not
    /// wait for a read in progress.
    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Reads the number of reads made before this one.
    async fn read_counting(cache: &OverviewCache<usize>, reads: &AtomicUsize) -> usize {
        *cache
            .get_or_read(|| async { Ok::<_, ()>(reads.fetch_add(1, Ordering::SeqCst)) })
            .await
            .unwrap_or_else(|()| panic!("the read succeeds"))
    }

    #[tokio::test(start_paused = true)]
    async fn should_answer_from_one_read_until_it_is_too_old() {
        let cache = OverviewCache::default();
        let reads = AtomicUsize::new(0);

        let first = read_counting(&cache, &reads).await;
        tokio::time::advance(OVERVIEW_MAX_AGE - Duration::from_secs(1)).await;
        let still = read_counting(&cache, &reads).await;
        tokio::time::advance(Duration::from_secs(1)).await;
        let fresh = read_counting(&cache, &reads).await;

        assert_eq!((first, still, fresh), (0, 0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn should_read_once_for_requests_that_arrive_during_a_read() {
        let cache = OverviewCache::default();
        let reads = AtomicUsize::new(0);
        let slow_read = || async {
            let n = reads.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok::<_, ()>(n)
        };

        let answers = tokio::join!(
            cache.get_or_read(slow_read),
            cache.get_or_read(slow_read),
            cache.get_or_read(slow_read)
        );

        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(
            [answers.0, answers.1, answers.2].map(|answer| answer.ok().map(|n| *n)),
            [Some(0), Some(0), Some(0)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn should_read_again_after_a_failed_read_and_after_a_change() {
        let cache = OverviewCache::default();
        let reads = AtomicUsize::new(0);

        let failed = cache
            .get_or_read(|| async { Err::<usize, _>("database down") })
            .await;
        let read = read_counting(&cache, &reads).await;
        cache.invalidate();
        let after_change = read_counting(&cache, &reads).await;

        assert_eq!(failed.err(), Some("database down"));
        assert_eq!((read, after_change), (0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_keep_a_read_a_change_overtook() {
        let cache = OverviewCache::default();
        let reads = AtomicUsize::new(0);
        let overtaken = cache.get_or_read(|| async {
            let n = reads.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok::<_, ()>(n)
        });
        let change = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cache.invalidate();
        };

        let (during, ()) = tokio::join!(overtaken, change);
        let next = read_counting(&cache, &reads).await;

        assert_eq!(during.ok().map(|n| *n), Some(0));
        assert_eq!(next, 1, "the change came after the read began");
    }
}
