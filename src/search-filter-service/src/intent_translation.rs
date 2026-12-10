//! Bounded English translation of a search's semantic intent, with its match requirements, for
//! matching.
//!
//! A translation is an optimisation of matching quality, never a precondition: every failure
//! yields no translation, and matching then classifies the user's original text. Only metadata
//! is logged, never the original or translated text.

use crate::match_candidates::has_semantic_intent;
use crate::ports::SearchIntentTranslator;
use product_listing_core::product_listing_search::ProductListingSearch;
use search_filter_core::SearchIntentTranslation;
use std::time::{Duration, Instant};

/// Bound on one interactive translation with its requirements, which typically takes 2–7
/// seconds: writes and previews keep a user waiting. A translation cut off here leaves the filter
/// without its English intent and checks until the next run's backfill prepares it.
pub const SEARCH_INTENT_TRANSLATION_DEADLINE: Duration = Duration::from_secs(10);

/// Bound on one backfill translation. No user waits, but a filter that times out matches without
/// its checks until the next run, a day later, so a slow provider response gets more time. The
/// backfill's time budget, not this deadline, bounds how long it holds up the run. A provider
/// adapter's own request timeout must not be shorter.
pub const BACKFILL_SEARCH_INTENT_TRANSLATION_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TranslationTrigger {
    Create,
    Update,
    Preview,
    Backfill,
}

impl TranslationTrigger {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Update => "update",
            Self::Preview => "preview",
            Self::Backfill => "backfill",
        }
    }

    const fn deadline(self) -> Duration {
        match self {
            Self::Create | Self::Update | Self::Preview => SEARCH_INTENT_TRANSLATION_DEADLINE,
            Self::Backfill => BACKFILL_SEARCH_INTENT_TRANSLATION_DEADLINE,
        }
    }
}

/// The current translation of `search`'s semantic intent, or `None` when it has none or the
/// translator fails, times out or answers for other text.
pub(crate) async fn translate_search_intent<T>(
    translator: &T,
    search: &ProductListingSearch,
    trigger: TranslationTrigger,
) -> Option<SearchIntentTranslation>
where
    T: SearchIntentTranslator + ?Sized,
{
    if !has_semantic_intent(search) {
        return None;
    }
    let started = Instant::now();
    let result = tokio::time::timeout(trigger.deadline(), translator.translate(search)).await;
    let (translation, outcome, failure_category) = match result {
        Ok(Ok(translation)) if translation.is_current_for(search) => {
            let outcome = if translation.english_intent().is_some() {
                "translated"
            } else {
                "already_english"
            };
            (Some(translation), outcome, None)
        }
        Ok(Ok(_)) => (None, "failed", Some("fingerprint_mismatch")),
        Ok(Err(error)) => (None, "failed", Some(error.category())),
        Err(_) => (None, "failed", Some("timeout")),
    };
    tracing::info!(
        eventType = "SEARCH_INTENT_TRANSLATION",
        trigger = trigger.as_str(),
        outcome,
        failureCategory = failure_category,
        requirementCount = translation
            .as_ref()
            .and_then(SearchIntentTranslation::requirements)
            .map(|requirements| requirements.as_slice().len()),
        durationMs = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "Completed saved-search intent translation."
    );
    translation
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ports::SearchIntentTranslatorError;
    use application::error::static_error;
    use search_filter_core::{EnglishSearchIntent, MatchRequirements};
    use std::sync::Mutex;

    /// Translates every query to `english <query>`; failure and staleness are opt-in.
    #[derive(Default)]
    pub(crate) struct StubTranslator {
        pub(crate) fail: bool,
        pub(crate) already_english: bool,
        pub(crate) translate_other_text: bool,
        pub(crate) calls: Mutex<usize>,
    }

    impl StubTranslator {
        pub(crate) fn failing() -> Self {
            Self {
                fail: true,
                ..Self::default()
            }
        }

        pub(crate) fn calls(&self) -> usize {
            *self.calls.lock().unwrap()
        }
    }

    pub(crate) fn english_of(search: &ProductListingSearch) -> EnglishSearchIntent {
        EnglishSearchIntent::new(
            search
                .product_listing_query
                .iter()
                .map(|query| format!("english {}", query.as_ref()).try_into().unwrap())
                .collect(),
            search
                .enhanced_search_description
                .as_ref()
                .map(|description| {
                    format!("english {}", description.as_ref())
                        .as_str()
                        .try_into()
                        .unwrap()
                }),
        )
    }

    #[async_trait::async_trait]
    impl SearchIntentTranslator for StubTranslator {
        async fn translate(
            &self,
            search: &ProductListingSearch,
        ) -> Result<SearchIntentTranslation, SearchIntentTranslatorError> {
            *self.calls.lock().unwrap() += 1;
            if self.fail {
                return Err(SearchIntentTranslatorError::TemporarilyUnavailable {
                    source: static_error("translator offline"),
                });
            }
            if self.already_english {
                return Ok(SearchIntentTranslation::already_english(
                    search,
                    MatchRequirements::none(),
                )
                .unwrap());
            }
            let mut source = search.clone();
            if self.translate_other_text {
                source.enhanced_search_description = Some("other text".try_into().unwrap());
                source.product_listing_query.clear();
            }
            Ok(SearchIntentTranslation::english(
                &source,
                english_of(&source),
                MatchRequirements::none(),
            )
            .unwrap())
        }
    }

    fn search(query: &str) -> ProductListingSearch {
        ProductListingSearch::new(localization::Language::En, money::Currency::Eur)
            .with_product_listing_query(query.try_into().unwrap())
    }

    #[tokio::test]
    async fn should_translate_only_searches_with_semantic_intent() {
        let translator = StubTranslator::default();
        let without_text =
            ProductListingSearch::new(localization::Language::De, money::Currency::Eur);

        assert_eq!(
            None,
            translate_search_intent(&translator, &without_text, TranslationTrigger::Create).await
        );
        assert_eq!(0, translator.calls());
    }

    #[tokio::test]
    async fn should_yield_no_translation_when_the_translator_fails() {
        let search = search("Manschettenknöpfe");

        assert_eq!(
            None,
            translate_search_intent(
                &StubTranslator::failing(),
                &search,
                TranslationTrigger::Update
            )
            .await
        );
    }

    #[tokio::test]
    async fn should_discard_a_translation_of_other_text() {
        let translator = StubTranslator {
            translate_other_text: true,
            ..StubTranslator::default()
        };

        assert_eq!(
            None,
            translate_search_intent(
                &translator,
                &search("Broschen"),
                TranslationTrigger::Backfill
            )
            .await
        );
    }

    /// Answers like [`StubTranslator`] after `delay`.
    pub(crate) struct SlowTranslator {
        pub(crate) delay: Duration,
    }

    #[async_trait::async_trait]
    impl SearchIntentTranslator for SlowTranslator {
        async fn translate(
            &self,
            search: &ProductListingSearch,
        ) -> Result<SearchIntentTranslation, SearchIntentTranslatorError> {
            tokio::time::sleep(self.delay).await;
            StubTranslator::default().translate(search).await
        }
    }

    fn translator_answering_just_before(deadline: Duration) -> SlowTranslator {
        SlowTranslator {
            delay: deadline - Duration::from_millis(1),
        }
    }

    fn translator_answering_just_after(deadline: Duration) -> SlowTranslator {
        SlowTranslator {
            delay: deadline + Duration::from_millis(1),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_bound_interactive_translations_by_the_interactive_deadline() {
        for trigger in [
            TranslationTrigger::Create,
            TranslationTrigger::Update,
            TranslationTrigger::Preview,
        ] {
            let search = search("Vase");
            let before = translator_answering_just_before(SEARCH_INTENT_TRANSLATION_DEADLINE);
            let after = translator_answering_just_after(SEARCH_INTENT_TRANSLATION_DEADLINE);

            assert!(
                translate_search_intent(&before, &search, trigger)
                    .await
                    .is_some(),
                "{trigger:?}"
            );
            assert_eq!(
                None,
                translate_search_intent(&after, &search, trigger).await,
                "{trigger:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_give_backfill_translations_their_own_longer_deadline() {
        let search = search("Ölgemälde");
        let after_interactive = translator_answering_just_after(SEARCH_INTENT_TRANSLATION_DEADLINE);
        let before = translator_answering_just_before(BACKFILL_SEARCH_INTENT_TRANSLATION_DEADLINE);
        let after = translator_answering_just_after(BACKFILL_SEARCH_INTENT_TRANSLATION_DEADLINE);

        assert!(
            translate_search_intent(&after_interactive, &search, TranslationTrigger::Backfill)
                .await
                .is_some()
        );
        assert!(
            translate_search_intent(&before, &search, TranslationTrigger::Backfill)
                .await
                .is_some()
        );
        assert_eq!(
            None,
            translate_search_intent(&after, &search, TranslationTrigger::Backfill).await
        );
    }
}
