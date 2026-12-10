//! Translates the semantic intent of active filters that have no translation yet: filters saved
//! while the translator failed, and filters saved before translations existed. Translations
//! prepared before match requirements existed are prepared again. Periodic matching runs it
//! first, so the run it is about to freeze already classifies the English intent and checks its
//! requirements.

use crate::intent_translation::{TranslationTrigger, translate_search_intent};
use crate::ports::{
    SearchIntentTranslationRecordOutcome, SearchIntentTranslationStore,
    SearchIntentTranslationStoreError, SearchIntentTranslator, UntranslatedSearchIntentPageRequest,
};
use futures::StreamExt;
use std::num::NonZeroUsize;
use std::time::Duration;
use time::OffsetDateTime;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchIntentTranslationBackfillPolicy {
    pub page_size: NonZeroUsize,
    /// Translation attempts per run, so a translator outage cannot hold up matching for long.
    /// Filters beyond it are translated by a later run.
    pub max_translations: usize,
    pub concurrency: NonZeroUsize,
    /// No translation starts after this much time, so a provider that hangs until each deadline
    /// cannot hold up matching for long either. A translation started before it may still take
    /// its full deadline; filters not attempted are translated by a later run.
    pub time_budget: Duration,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchIntentTranslationBackfillReport {
    /// Filters a translation was attempted for.
    pub filters_read: usize,
    pub translations_recorded: usize,
    pub translation_failures: usize,
    pub filters_changed: usize,
    pub attempt_limit_reached: bool,
    /// Some filters were left for a later run because the time budget ran out.
    pub time_budget_reached: bool,
    pub filters_deferred: usize,
}

#[async_trait::async_trait]
pub trait BackfillSearchIntentTranslationsUseCase: Send + Sync {
    async fn execute(
        &self,
    ) -> Result<SearchIntentTranslationBackfillReport, SearchIntentTranslationStoreError>;
}

pub struct BackfillSearchIntentTranslationsHandler<S, T> {
    store: S,
    translator: T,
    policy: SearchIntentTranslationBackfillPolicy,
}

impl<S, T> BackfillSearchIntentTranslationsHandler<S, T> {
    pub fn new(store: S, translator: T, policy: SearchIntentTranslationBackfillPolicy) -> Self {
        Self {
            store,
            translator,
            policy,
        }
    }
}

#[async_trait::async_trait]
impl<S, T> BackfillSearchIntentTranslationsUseCase for BackfillSearchIntentTranslationsHandler<S, T>
where
    S: SearchIntentTranslationStore,
    T: SearchIntentTranslator,
{
    #[tracing::instrument(name = "backfill_search_intent_translations", skip_all)]
    async fn execute(
        &self,
    ) -> Result<SearchIntentTranslationBackfillReport, SearchIntentTranslationStoreError> {
        let mut report = SearchIntentTranslationBackfillReport::default();
        // Every filter read is either recorded or marked attempted at this instant, so later
        // pages never return it again and a failing filter is retried only by a later run.
        let run_started = OffsetDateTime::now_utc();
        let budget_ends = Instant::now() + self.policy.time_budget;
        loop {
            let remaining = self
                .policy
                .max_translations
                .saturating_sub(report.filters_read);
            if remaining == 0 {
                report.attempt_limit_reached = true;
                break;
            }
            let page = self
                .store
                .find_untranslated_page(UntranslatedSearchIntentPageRequest {
                    attempted_before: run_started,
                    page_size: self.policy.page_size.get().min(remaining),
                })
                .await?;
            if page.is_empty() {
                break;
            }
            let translator = &self.translator;
            // Each translation checks the budget when it starts, not when its page is read.
            let translations = page
                .into_iter()
                .map(|filter| async move {
                    if Instant::now() >= budget_ends {
                        return (filter, None);
                    }
                    let translation = translate_search_intent(
                        translator,
                        &filter.search,
                        TranslationTrigger::Backfill,
                    )
                    .await;
                    (filter, Some(translation))
                })
                .collect::<Vec<_>>();
            let translated = futures::stream::iter(translations)
                .buffer_unordered(self.policy.concurrency.get())
                .collect::<Vec<_>>()
                .await;
            for (filter, attempt) in translated {
                // Neither recorded nor marked attempted, so a later run reads it again.
                let Some(translation) = attempt else {
                    report.time_budget_reached = true;
                    report.filters_deferred += 1;
                    continue;
                };
                report.filters_read += 1;
                let outcome = match translation {
                    Some(translation) => {
                        self.store
                            .record(filter.search_filter_id, filter.version, &translation)
                            .await?
                    }
                    None => {
                        report.translation_failures += 1;
                        self.store
                            .record_failed_attempt(filter.search_filter_id, run_started)
                            .await?;
                        continue;
                    }
                };
                match outcome {
                    SearchIntentTranslationRecordOutcome::Recorded => {
                        report.translations_recorded += 1;
                    }
                    SearchIntentTranslationRecordOutcome::FilterChanged => {
                        report.filters_changed += 1;
                        self.store
                            .record_failed_attempt(filter.search_filter_id, run_started)
                            .await?;
                    }
                }
            }
            if report.time_budget_reached {
                break;
            }
        }
        tracing::info!(
            filters_read = report.filters_read,
            translations_recorded = report.translations_recorded,
            translation_failures = report.translation_failures,
            filters_changed = report.filters_changed,
            attempt_limit_reached = report.attempt_limit_reached,
            time_budget_reached = report.time_budget_reached,
            filters_deferred = report.filters_deferred,
            "search_filter.intent_translation_backfill.completed"
        );
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent_translation::tests::{SlowTranslator, StubTranslator};
    use crate::ports::UntranslatedSearchIntent;
    use localization::Language;
    use money::Currency;
    use product_listing_core::product_listing_search::ProductListingSearch;
    use search_filter_core::SearchIntentTranslation;
    use search_filter_core::user_search_filter_id::UserSearchFilterId;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MemoryStore {
        filters: Mutex<Vec<UntranslatedSearchIntent>>,
        recorded: Mutex<Vec<(UserSearchFilterId, i64, SearchIntentTranslation)>>,
        attempted: Mutex<HashMap<UserSearchFilterId, OffsetDateTime>>,
        changed: Vec<UserSearchFilterId>,
    }

    impl MemoryStore {
        fn with_filters(queries: &[&str]) -> Self {
            let mut filters = queries
                .iter()
                .map(|query| UntranslatedSearchIntent {
                    search_filter_id: UserSearchFilterId::new(),
                    version: 3,
                    search: ProductListingSearch::new(Language::En, Currency::Eur)
                        .with_product_listing_query((*query).try_into().unwrap()),
                })
                .collect::<Vec<_>>();
            filters.sort_by_key(|filter| filter.search_filter_id.into_uuid());
            Self {
                filters: Mutex::new(filters),
                ..Self::default()
            }
        }
    }

    #[async_trait::async_trait]
    impl SearchIntentTranslationStore for MemoryStore {
        async fn find_untranslated_page(
            &self,
            request: UntranslatedSearchIntentPageRequest,
        ) -> Result<Vec<UntranslatedSearchIntent>, SearchIntentTranslationStoreError> {
            let recorded = self.recorded.lock().unwrap();
            let attempted = self.attempted.lock().unwrap();
            let mut page = self
                .filters
                .lock()
                .unwrap()
                .iter()
                .filter(|filter| {
                    attempted
                        .get(&filter.search_filter_id)
                        .is_none_or(|at| *at < request.attempted_before)
                })
                .filter(|filter| {
                    !recorded
                        .iter()
                        .any(|(id, _, _)| *id == filter.search_filter_id)
                })
                .cloned()
                .collect::<Vec<_>>();
            page.sort_by_key(|filter| {
                (
                    attempted.get(&filter.search_filter_id).copied(),
                    filter.search_filter_id.into_uuid(),
                )
            });
            page.truncate(request.page_size);
            Ok(page)
        }

        async fn record(
            &self,
            search_filter_id: UserSearchFilterId,
            expected_version: i64,
            translation: &SearchIntentTranslation,
        ) -> Result<SearchIntentTranslationRecordOutcome, SearchIntentTranslationStoreError>
        {
            if self.changed.contains(&search_filter_id) {
                return Ok(SearchIntentTranslationRecordOutcome::FilterChanged);
            }
            self.recorded.lock().unwrap().push((
                search_filter_id,
                expected_version,
                translation.clone(),
            ));
            Ok(SearchIntentTranslationRecordOutcome::Recorded)
        }

        async fn record_failed_attempt(
            &self,
            search_filter_id: UserSearchFilterId,
            attempted_at: OffsetDateTime,
        ) -> Result<(), SearchIntentTranslationStoreError> {
            self.attempted
                .lock()
                .unwrap()
                .insert(search_filter_id, attempted_at);
            Ok(())
        }
    }

    fn policy(max_translations: usize) -> SearchIntentTranslationBackfillPolicy {
        SearchIntentTranslationBackfillPolicy {
            page_size: NonZeroUsize::new(2).unwrap(),
            max_translations,
            concurrency: NonZeroUsize::new(2).unwrap(),
            time_budget: Duration::from_secs(3600),
        }
    }

    #[tokio::test]
    async fn should_record_current_translations_with_the_read_version() {
        let store = Arc::new(MemoryStore::with_filters(&["Vase", "Kommode", "Leuchter"]));
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            StubTranslator::default(),
            policy(10),
        );

        let report = handler.execute().await.unwrap();

        assert_eq!(3, report.translations_recorded);
        assert!(!report.attempt_limit_reached);
        let filters = store.filters.lock().unwrap();
        for (id, version, translation) in store.recorded.lock().unwrap().iter() {
            let filter = filters
                .iter()
                .find(|filter| filter.search_filter_id == *id)
                .unwrap();
            assert_eq!(3, *version);
            assert!(translation.is_current_for(&filter.search));
        }
    }

    #[tokio::test]
    async fn should_record_nothing_and_keep_going_when_the_translator_fails() {
        let store = Arc::new(MemoryStore::with_filters(&["Vase", "Kommode", "Leuchter"]));
        let translator = Arc::new(StubTranslator::failing());
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            Arc::clone(&translator),
            policy(10),
        );

        let report = handler.execute().await.unwrap();

        assert_eq!(3, report.translation_failures);
        assert_eq!(3, translator.calls());
        assert!(store.recorded.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn should_stop_at_the_attempt_limit() {
        let store = Arc::new(MemoryStore::with_filters(&["Vase", "Kommode", "Leuchter"]));
        let translator = Arc::new(StubTranslator::failing());
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            Arc::clone(&translator),
            policy(2),
        );

        let report = handler.execute().await.unwrap();

        assert_eq!(2, translator.calls());
        assert!(report.attempt_limit_reached);
    }

    #[tokio::test]
    async fn should_try_failing_filters_once_per_run_and_after_untried_ones() {
        let store = Arc::new(MemoryStore::with_filters(&["Vase", "Kommode", "Leuchter"]));
        let failing = Arc::new(StubTranslator::failing());
        BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            Arc::clone(&failing),
            policy(10),
        )
        .execute()
        .await
        .unwrap();
        assert_eq!(3, failing.calls());
        let late = UntranslatedSearchIntent {
            search_filter_id: UserSearchFilterId::new(),
            version: 1,
            search: ProductListingSearch::new(Language::En, Currency::Eur)
                .with_product_listing_query("Spiegel".try_into().unwrap()),
        };
        store.filters.lock().unwrap().push(late.clone());

        let translator = Arc::new(StubTranslator::default());
        let report = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            Arc::clone(&translator),
            policy(1),
        )
        .execute()
        .await
        .unwrap();

        assert_eq!(1, report.translations_recorded);
        assert_eq!(late.search_filter_id, store.recorded.lock().unwrap()[0].0);
    }

    #[tokio::test]
    async fn should_count_filters_changed_since_they_were_read() {
        let mut store = MemoryStore::with_filters(&["Vase"]);
        store.changed = vec![store.filters.lock().unwrap()[0].search_filter_id];
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::new(store),
            StubTranslator::default(),
            policy(10),
        );

        let report = handler.execute().await.unwrap();

        assert_eq!(1, report.filters_changed);
        assert_eq!(0, report.translations_recorded);
    }

    #[tokio::test(start_paused = true)]
    async fn should_record_a_translation_slower_than_the_interactive_deadline() {
        let store = Arc::new(MemoryStore::with_filters(&["Ölgemälde"]));
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            SlowTranslator {
                delay: crate::SEARCH_INTENT_TRANSLATION_DEADLINE + Duration::from_secs(5),
            },
            policy(10),
        );

        let report = handler.execute().await.unwrap();

        assert_eq!(1, report.translations_recorded);
        assert_eq!(0, report.translation_failures);
    }

    #[tokio::test(start_paused = true)]
    async fn should_start_no_translation_after_the_time_budget_and_leave_the_rest_for_later() {
        let store = Arc::new(MemoryStore::with_filters(&[
            "Vase", "Kommode", "Leuchter", "Spiegel", "Uhr",
        ]));
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            SlowTranslator {
                delay: Duration::from_secs(20),
            },
            SearchIntentTranslationBackfillPolicy {
                page_size: NonZeroUsize::new(5).unwrap(),
                max_translations: 10,
                concurrency: NonZeroUsize::new(2).unwrap(),
                time_budget: Duration::from_secs(30),
            },
        );
        let started = Instant::now();

        let report = handler.execute().await.unwrap();

        // Two start at 0 s and two at 20 s; the fifth would start at 40 s, past the budget.
        assert_eq!(4, report.translations_recorded);
        assert_eq!(4, report.filters_read);
        assert_eq!(1, report.filters_deferred);
        assert!(report.time_budget_reached);
        assert_eq!(Duration::from_secs(40), started.elapsed());
        assert!(store.attempted.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn should_not_report_the_time_budget_when_nothing_was_deferred() {
        let store = Arc::new(MemoryStore::with_filters(&["Vase", "Kommode"]));
        let handler = BackfillSearchIntentTranslationsHandler::new(
            Arc::clone(&store),
            SlowTranslator {
                delay: Duration::from_secs(20),
            },
            SearchIntentTranslationBackfillPolicy {
                time_budget: Duration::from_secs(10),
                ..policy(10)
            },
        );

        let report = handler.execute().await.unwrap();

        assert_eq!(2, report.translations_recorded);
        assert_eq!(0, report.filters_deferred);
        assert!(!report.time_budget_reached);
    }
}
