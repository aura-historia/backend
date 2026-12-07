//! Mass-removal guard of a scraper batch: a batch that would capture the removal of most
//! of the URLs it scraped captures none of them.
//!
//! The rule is pure. The scraper cron counts a batch's new removals and scraped URLs, asks for
//! the decision once the batch has scraped its last URL and captures or holds the removals. An
//! operator confirms a real bulk clearance per ListingSource in the review console for a bounded
//! time; the scraper reads that confirmation when it decides. A mass removal the source's batches
//! keep holding for [`MASS_REMOVAL_SELF_CONFIRMATION_DAYS`], on the shop's own answers and while
//! the shop kept serving other product pages, the scraper confirms itself
//! ([`MassRemovalEpisode`]), unless an operator revoked a confirmation of the source.
//! `docs/crawler/scheduling-and-retries.md` (mass-removal guard) owns the durable contract.

use crate::scraper::scraper_service::domain::errors::RemovalEvidenceKind;
use time::{Duration, OffsetDateTime};

/// New removals one batch must reach before their share is judged, so a shop with few due URLs
/// is never held back by its own few removals.
pub const MASS_REMOVAL_MIN_URLS: usize = 10;
/// The share of a batch's scraped URLs, in percent, that its new removals must exceed to be
/// held: more than half, so the guard holds a batch that would remove most of what it checked.
pub const MASS_REMOVAL_MAX_SHARE_PERCENT: usize = 50;
/// `last_error_kind` the scraper records for a URL whose removal the guard held back, which the
/// ListingSource overview counts as held removals.
pub const MASS_REMOVAL_HELD_ERROR_KIND: &str = "MassRemovalHeld";
/// The most hours an operator's confirmation of a mass removal holds: a week, so a forgotten
/// confirmation never leaves a source unguarded for long.
pub const MASS_REMOVAL_CONFIRMATION_MAX_HOURS: u32 = 7 * 24;

/// How long a ListingSource's batches must have held a mass removal, without a gap of more than
/// [`MASS_REMOVAL_EPISODE_GAP_HOURS`], before the scraper confirms it itself: the removal is no
/// passing state of the shop or the crawl. Time alone does not tell a clearance from a lasting
/// fault, so the episode must also show [the shop's own answers](HeldBatch::shop_answered) and
/// [live pages](MASS_REMOVAL_SELF_CONFIRMATION_MIN_LIVE_PAGES).
pub const MASS_REMOVAL_SELF_CONFIRMATION_DAYS: i64 = 3;
/// The product pages the held batches of an episode must still have captured as offered, in all,
/// before the scraper confirms its mass removal itself: a shop that keeps serving its other
/// products cleared these, while an outage, a block or a maintenance page that makes every page
/// look removed leaves none.
pub const MASS_REMOVAL_SELF_CONFIRMATION_MIN_LIVE_PAGES: u64 = MASS_REMOVAL_MIN_URLS as u64;
/// The longest time between two holds of one episode, in hours: a held URL is fetched again
/// about a day later, so two days without a hold mean the removals stopped, and the next hold
/// starts a new episode.
pub const MASS_REMOVAL_EPISODE_GAP_HOURS: i64 = 48;
/// How long the scraper's own confirmation of a mass removal holds, in hours: long enough for the
/// held URLs, made due at once, to be fetched again and captured.
pub const MASS_REMOVAL_SELF_CONFIRMATION_HOURS: u32 = 24;

/// What one batch's held mass removal shows towards the scraper's own confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldBatch {
    /// Product pages the batch found still offered: captured, or unchanged since their last
    /// capture. A page that failed to load or waits on a review, a recheck of a removal already
    /// captured and a listing page under a listing-row rule show none.
    pub live_pages: u64,
    /// Whether every held removal is the shop's own answer for the product URL, a gone status or
    /// a redirect to its homepage or to a page a review rejected. A removal the crawler judged
    /// with rules of its own, such as a removed-page template, a schema that fails on the page,
    /// a placeholder, a shared redirect target, a redirect to a page its URL pattern classes as
    /// no product page or a declared copy on a live page, can be the crawler's fault, which no
    /// wait settles.
    pub shop_answered: bool,
}

impl HeldBatch {
    /// What a batch that found `offered_pages` pages still offered and held removals each shown
    /// by one of `evidence` holds.
    pub fn of(offered_pages: u64, evidence: impl IntoIterator<Item = RemovalEvidenceKind>) -> Self {
        Self {
            live_pages: offered_pages,
            shop_answered: evidence.into_iter().all(is_the_shops_answer),
        }
    }
}

/// Whether `kind` is the shop's own answer for a product URL. Exhaustive, so a new kind of
/// evidence is judged here before it can confirm a mass removal.
fn is_the_shops_answer(kind: RemovalEvidenceKind) -> bool {
    match kind {
        RemovalEvidenceKind::GoneStatus
        | RemovalEvidenceKind::RedirectToHomepage
        | RemovalEvidenceKind::RedirectToRejectedPage => true,
        RemovalEvidenceKind::RedirectToNonProductPage
        | RemovalEvidenceKind::RedirectToStoredNonProductPage
        | RemovalEvidenceKind::RedirectToDisallowedPage
        | RemovalEvidenceKind::RedirectToSharedPage
        | RemovalEvidenceKind::RemovedPageTemplate
        | RemovalEvidenceKind::RemovedPageClassification
        | RemovalEvidenceKind::PlaceholderPage
        | RemovalEvidenceKind::PersistentPageDirectiveRefusal
        | RemovalEvidenceKind::DeclaredCopy
        | RemovalEvidenceKind::ListingRowGone => false,
    }
}

/// The run of holds of one ListingSource's mass removal: when its batches first held one, when
/// they last did, and how many product pages they still captured as offered meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MassRemovalEpisode {
    pub held_since: OffsetDateTime,
    pub last_held: OffsetDateTime,
    pub live_pages: u64,
}

impl MassRemovalEpisode {
    /// The episode after `batch` held a mass removal at `now`: `previous` goes on when its last
    /// hold was at most [`MASS_REMOVAL_EPISODE_GAP_HOURS`] ago, and a new one starts otherwise. A
    /// `now` before the latest hold, a clock that stepped back, keeps the latest hold.
    /// A batch whose removals are not all [the shop's answers](HeldBatch::shop_answered) ends the
    /// episode, `None`: what the crawler judged by its own rules waits for an operator.
    pub fn after_hold(
        previous: Option<Self>,
        batch: HeldBatch,
        now: OffsetDateTime,
    ) -> Option<Self> {
        if !batch.shop_answered {
            return None;
        }
        Some(match previous {
            Some(previous)
                if now - previous.last_held <= Duration::hours(MASS_REMOVAL_EPISODE_GAP_HOURS) =>
            {
                Self {
                    held_since: previous.held_since,
                    last_held: now.max(previous.last_held),
                    live_pages: previous.live_pages.saturating_add(batch.live_pages),
                }
            }
            _ => Self {
                held_since: now,
                last_held: now,
                live_pages: batch.live_pages,
            },
        })
    }

    /// Whether the scraper confirms the mass removal itself: the episode has lasted
    /// [`MASS_REMOVAL_SELF_CONFIRMATION_DAYS`] and its batches still captured
    /// [`MASS_REMOVAL_SELF_CONFIRMATION_MIN_LIVE_PAGES`] offered pages.
    pub fn confirms_itself(&self) -> bool {
        self.last_held - self.held_since >= Duration::days(MASS_REMOVAL_SELF_CONFIRMATION_DAYS)
            && self.live_pages >= MASS_REMOVAL_SELF_CONFIRMATION_MIN_LIVE_PAGES
    }
}

/// How long an operator's confirmation of a ListingSource's mass removal holds, in whole hours
/// from 1 to [`MASS_REMOVAL_CONFIRMATION_MAX_HOURS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MassRemovalConfirmationHours(u32);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("hours must be a whole number from 1 to {MASS_REMOVAL_CONFIRMATION_MAX_HOURS}, not {0}")]
pub struct InvalidMassRemovalConfirmationHours(pub u32);

impl MassRemovalConfirmationHours {
    pub fn try_from_hours(hours: u32) -> Result<Self, InvalidMassRemovalConfirmationHours> {
        (1..=MASS_REMOVAL_CONFIRMATION_MAX_HOURS)
            .contains(&hours)
            .then_some(Self(hours))
            .ok_or(InvalidMassRemovalConfirmationHours(hours))
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

/// The new removals of a batch that the guard holds back: at least [`MASS_REMOVAL_MIN_URLS`]
/// and more than [`MASS_REMOVAL_MAX_SHARE_PERCENT`] percent of the URLs it scraped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MassRemoval {
    removals: usize,
    scraped_urls: usize,
}

impl MassRemoval {
    /// The mass removal `removals` new removals among `scraped_urls` scraped URLs are, or `None`
    /// when the batch may capture them. `scraped_urls` counts the URLs the batch fetched, not the
    /// rechecks of pages whose removal is already captured.
    pub fn of(removals: usize, scraped_urls: usize) -> Option<Self> {
        let scraped_urls = scraped_urls.max(removals);
        (removals >= MASS_REMOVAL_MIN_URLS
            && removals * 100 > scraped_urls * MASS_REMOVAL_MAX_SHARE_PERCENT)
            .then_some(Self {
                removals,
                scraped_urls,
            })
    }

    pub fn removals(self) -> usize {
        self.removals
    }

    pub fn scraped_urls(self) -> usize {
        self.scraped_urls
    }

    /// The removals' share of the scraped URLs, from 0 to 1.
    pub fn share(self) -> f64 {
        self.removals as f64 / self.scraped_urls as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_hold_a_batch_that_would_remove_every_url_it_scraped() {
        let mass = MassRemoval::of(50, 50).expect("every scraped URL removed");

        assert_eq!((mass.removals(), mass.scraped_urls()), (50, 50));
        assert_eq!(mass.share(), 1.0);
    }

    #[test]
    fn should_hold_a_batch_whose_removals_are_just_more_than_half() {
        assert!(MassRemoval::of(11, 21).is_some());
    }

    #[test]
    fn should_capture_removals_that_are_half_of_the_batch_or_less() {
        assert_eq!(MassRemoval::of(10, 20), None);
        assert_eq!(MassRemoval::of(30, 100), None);
    }

    #[test]
    fn should_capture_fewer_removals_than_the_minimum_whatever_their_share() {
        assert_eq!(MassRemoval::of(MASS_REMOVAL_MIN_URLS - 1, 9), None);
        assert_eq!(MassRemoval::of(1, 1), None);
    }

    #[test]
    fn should_accept_a_confirmation_of_one_hour_through_a_week() {
        for hours in [1, 24, MASS_REMOVAL_CONFIRMATION_MAX_HOURS] {
            let confirmation = MassRemovalConfirmationHours::try_from_hours(hours);

            assert_eq!(
                confirmation.map(MassRemovalConfirmationHours::get),
                Ok(hours)
            );
        }
    }

    #[test]
    fn should_refuse_a_confirmation_of_no_hours_or_more_than_a_week() {
        for hours in [0, MASS_REMOVAL_CONFIRMATION_MAX_HOURS + 1] {
            assert_eq!(
                MassRemovalConfirmationHours::try_from_hours(hours),
                Err(InvalidMassRemovalConfirmationHours(hours))
            );
        }
    }

    #[test]
    fn should_judge_removals_against_at_least_themselves() {
        let mass = MassRemoval::of(12, 0).expect("removals are scraped URLs too");

        assert_eq!(mass.scraped_urls(), 12);
    }

    fn at(hours: i64) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH + Duration::hours(hours)
    }

    /// A batch that held 12 of its 16 scraped URLs on gone statuses, so 4 pages stayed offered.
    fn shop_answered_batch() -> HeldBatch {
        HeldBatch::of(4, [RemovalEvidenceKind::GoneStatus; 12])
    }

    /// The episode of `batch` held at each of `hours`.
    fn held_at(batch: HeldBatch, hours: &[i64]) -> Option<MassRemovalEpisode> {
        hours.iter().fold(None, |episode, hour| {
            MassRemovalEpisode::after_hold(episode, batch, at(*hour))
        })
    }

    #[test]
    fn should_confirm_a_mass_removal_the_shop_answered_daily_for_three_days() {
        for hours in [&[0, 24, 48][..], &[0, 24, 48, 71]] {
            let episode = held_at(shop_answered_batch(), hours).expect("an episode");
            assert!(!episode.confirms_itself(), "{hours:?}");
        }

        let episode = held_at(shop_answered_batch(), &[0, 24, 48, 72]).expect("an episode");

        assert_eq!((episode.held_since, episode.live_pages), (at(0), 4 * 4));
        assert!(episode.confirms_itself());
    }

    /// An outage, a block or a maintenance page makes every page look removed for as long as it
    /// lasts: with no page still offered, no wait confirms it.
    #[test]
    fn should_never_confirm_a_mass_removal_that_left_no_page_offered() {
        let every_page_gone = HeldBatch::of(0, [RemovalEvidenceKind::GoneStatus; 50]);

        let episode = held_at(every_page_gone, &[0, 24, 48, 72, 96, 240]).expect("an episode");

        assert_eq!(episode.live_pages, 0);
        assert!(!episode.confirms_itself());
    }

    /// A removal the crawler judged with its own rules, such as a removed-page template that
    /// began to match every page, ends the episode, so it waits for an operator however long.
    #[rstest::rstest]
    #[case::removed_page_template(RemovalEvidenceKind::RemovedPageTemplate)]
    #[case::placeholder(RemovalEvidenceKind::PlaceholderPage)]
    #[case::shared_redirect(RemovalEvidenceKind::RedirectToSharedPage)]
    #[case::schema_fails(RemovalEvidenceKind::RedirectToNonProductPage)]
    #[case::classification(RemovalEvidenceKind::RemovedPageClassification)]
    #[case::url_pattern_class(RemovalEvidenceKind::RedirectToStoredNonProductPage)]
    #[case::declared_copy(RemovalEvidenceKind::DeclaredCopy)]
    #[case::disallowed_redirect(RemovalEvidenceKind::RedirectToDisallowedPage)]
    #[case::page_directive_refusal(RemovalEvidenceKind::PersistentPageDirectiveRefusal)]
    #[case::listing_row_gone(RemovalEvidenceKind::ListingRowGone)]
    fn should_end_the_episode_on_a_removal_the_crawler_judged(
        #[case] crawler_judged: RemovalEvidenceKind,
    ) {
        let mixed = HeldBatch::of(
            4,
            [RemovalEvidenceKind::GoneStatus; 11]
                .into_iter()
                .chain([crawler_judged]),
        );
        let held = held_at(shop_answered_batch(), &[0, 24, 48]);

        assert_eq!(MassRemovalEpisode::after_hold(held, mixed, at(72)), None);
    }

    #[test]
    fn should_start_a_new_episode_after_two_days_without_a_hold() {
        let held_on = held_at(shop_answered_batch(), &[0, 48]).expect("an episode");
        let after_a_gap =
            MassRemovalEpisode::after_hold(Some(held_on), shop_answered_batch(), at(97))
                .expect("an episode");

        assert_eq!(held_on.held_since, at(0));
        assert_eq!(
            (after_a_gap.held_since, after_a_gap.live_pages),
            (at(97), 4)
        );
        assert!(!after_a_gap.confirms_itself());
    }

    /// A database clock that stepped back never moves the latest hold before the episode began,
    /// which its stored shape refuses.
    #[test]
    fn should_keep_the_latest_hold_when_the_clock_steps_back() {
        let held = held_at(shop_answered_batch(), &[0]);

        let episode = MassRemovalEpisode::after_hold(held, shop_answered_batch(), at(-1))
            .expect("an episode");

        assert_eq!((episode.held_since, episode.last_held), (at(0), at(0)));
        assert_eq!(episode.live_pages, 8);
    }
}
