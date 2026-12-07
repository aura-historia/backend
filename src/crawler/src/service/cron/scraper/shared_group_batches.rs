//! The scrape batches a pass runs at once per listed shared platform or edge
//! (`docs/crawler/networking.md#politeness-groups`).

use crate::network::politeness::{PolitenessGroup, SHOPIFY, politeness_group};
use crate::scraper::candidate_service::ScraperCandidate;
use crate::service::cron::DEFAULT_SHARED_GROUP_BATCHES;
use listing_source_core::ListingSourceId;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use tokio::task::Id;

/// The running batches of each shared group, by the task that runs them, at most
/// `shopify_max_batches` of Shopify's and [`DEFAULT_SHARED_GROUP_BATCHES`] of every other group.
pub(super) struct SharedGroupBatches {
    shopify_max_batches: NonZeroUsize,
    groups_by_task: HashMap<Id, String>,
    running: HashMap<String, usize>,
}

impl SharedGroupBatches {
    pub(super) fn new(shopify_max_batches: NonZeroUsize) -> Self {
        Self {
            shopify_max_batches,
            groups_by_task: HashMap::new(),
            running: HashMap::new(),
        }
    }

    /// Whether a batch of the ListingSource crawled on `crawl_host` may start now: always for
    /// a shop outside a shared group, otherwise while its group runs fewer than the maximum.
    pub(super) fn admits(&self, crawl_host: &str) -> bool {
        shared_group_key(crawl_host).is_none_or(|group| {
            self.running.get(&group).copied().unwrap_or(0) < self.max_batches(&group)
        })
    }

    /// How many batches of `group` run at once.
    fn max_batches(&self, group: &str) -> usize {
        if group == SHOPIFY {
            self.shopify_max_batches.get()
        } else {
            DEFAULT_SHARED_GROUP_BATCHES.get()
        }
    }

    /// Removes from `pending` the ListingSource batches their group's maximum holds back now,
    /// in their order, so the pass defers them instead of waiting for its shared groups.
    pub(super) fn take_held_back(
        &self,
        pending: &mut VecDeque<(ListingSourceId, Vec<ScraperCandidate>)>,
    ) -> Vec<(ListingSourceId, Vec<ScraperCandidate>)> {
        let (held_back, admitted): (Vec<_>, Vec<_>) = std::mem::take(pending)
            .into_iter()
            .partition(|(_, candidates)| {
                candidates
                    .first()
                    .is_some_and(|candidate| !self.admits(&candidate.crawl_host))
            });
        *pending = admitted.into();
        held_back
    }

    /// Counts the batch `task` runs for the ListingSource crawled on `crawl_host`.
    pub(super) fn started(&mut self, task: Id, crawl_host: &str) {
        if let Some(group) = shared_group_key(crawl_host) {
            *self.running.entry(group.clone()).or_default() += 1;
            self.groups_by_task.insert(task, group);
        }
    }

    /// Stops counting the batch of `task`, which ended or failed to join.
    pub(super) fn ended(&mut self, task: Id) {
        let Some(group) = self.groups_by_task.remove(&task) else {
            return;
        };
        if let Some(running) = self.running.get_mut(&group) {
            *running = running.saturating_sub(1);
            if *running == 0 {
                self.running.remove(&group);
            }
        }
    }
}

/// The key of `crawl_host`'s politeness group when it is a listed shared platform or edge.
fn shared_group_key(crawl_host: &str) -> Option<String> {
    let PolitenessGroup {
        key,
        shared_platform,
        ..
    } = politeness_group(crawl_host);
    shared_platform.then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::cron::test_support::scraper_candidate;
    use tokio::task::JoinSet;

    async fn task_ids(count: usize) -> Vec<Id> {
        let mut tasks = JoinSet::new();
        (0..count).map(|_| tasks.spawn(async {}).id()).collect()
    }

    #[tokio::test]
    async fn should_hold_back_a_shared_platform_batch_while_its_group_runs_the_maximum() {
        let tasks = task_ids(DEFAULT_SHARED_GROUP_BATCHES.get() + 1).await;
        let mut batches = SharedGroupBatches::new(DEFAULT_SHARED_GROUP_BATCHES);
        for (index, task) in tasks
            .iter()
            .take(DEFAULT_SHARED_GROUP_BATCHES.get())
            .enumerate()
        {
            batches.started(*task, &format!("shop-{index}.shopnetzwerk.com"));
        }
        batches.started(
            tasks[DEFAULT_SHARED_GROUP_BATCHES.get()],
            "own-shop.example",
        );

        assert!(!batches.admits("next.shopnetzwerk.com"));
        assert!(
            batches.admits("other-shop.example"),
            "a shop outside the group is not held back"
        );

        batches.ended(tasks[0]);

        assert!(batches.admits("next.shopnetzwerk.com"));
    }

    #[tokio::test]
    async fn should_hold_back_a_shopify_batch_at_the_tuned_maximum_and_others_at_the_default() {
        let tasks = task_ids(4).await;
        for (index, host) in ["tuned-0.example", "tuned-1.example", "tuned-2.example"]
            .iter()
            .enumerate()
        {
            crate::network::politeness::observe_resolution(
                host,
                &[std::net::SocketAddr::from((
                    [23, 227, 38, 65 + index as u8],
                    443,
                ))],
            );
        }
        let mut batches = SharedGroupBatches::new(NonZeroUsize::new(2).unwrap());
        batches.started(tasks[0], "tuned-0.example");
        batches.started(tasks[1], "tuned-1.example");
        batches.started(tasks[2], "running-0.shopnetzwerk.com");
        batches.started(tasks[3], "running-1.shopnetzwerk.com");

        assert!(!batches.admits("tuned-2.example"));
        assert!(
            batches.admits("running-2.shopnetzwerk.com"),
            "another platform keeps the default maximum"
        );
    }

    #[tokio::test]
    async fn should_take_only_the_batches_their_full_group_holds_back_when_asked() {
        let tasks = task_ids(DEFAULT_SHARED_GROUP_BATCHES.get()).await;
        let mut batches = SharedGroupBatches::new(DEFAULT_SHARED_GROUP_BATCHES);
        for (index, task) in tasks.iter().enumerate() {
            batches.started(*task, &format!("running-{index}.shopnetzwerk.com"));
        }
        let batch = |host: &str| {
            let candidate = scraper_candidate(
                "Shop",
                url::Url::parse(&format!("https://{host}/p/1")).unwrap(),
            );
            (candidate.listing_source_id, vec![candidate])
        };
        let mut pending = VecDeque::from([
            batch("held-1.shopnetzwerk.com"),
            batch("own-shop.example"),
            batch("held-2.shopnetzwerk.com"),
            batch("other-shop.example"),
        ]);

        let held_back = batches.take_held_back(&mut pending);

        let hosts = |batches: &[(ListingSourceId, Vec<ScraperCandidate>)]| {
            batches
                .iter()
                .map(|(_, candidates)| candidates[0].crawl_host.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            hosts(&held_back),
            ["held-1.shopnetzwerk.com", "held-2.shopnetzwerk.com"]
        );
        assert_eq!(
            hosts(pending.make_contiguous()),
            ["own-shop.example", "other-shop.example"]
        );
    }

    #[tokio::test]
    async fn should_not_count_a_batch_twice_when_its_task_ends_twice() {
        let tasks = task_ids(DEFAULT_SHARED_GROUP_BATCHES.get()).await;
        let mut batches = SharedGroupBatches::new(DEFAULT_SHARED_GROUP_BATCHES);
        for task in &tasks {
            batches.started(*task, "shop.shopnetzwerk.com");
        }

        batches.ended(tasks[0]);
        batches.ended(tasks[0]);
        batches.started(tasks[0], "shop.shopnetzwerk.com");

        assert!(!batches.admits("shop.shopnetzwerk.com"));
    }
}
