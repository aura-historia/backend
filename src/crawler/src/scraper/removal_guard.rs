//! Mass-removal guard of a scraper batch: a batch that would capture the removal of most
//! of the URLs it scraped captures none of them.
//!
//! The rule is pure. The scraper cron counts a batch's new removals and scraped URLs, asks for
//! the decision once the batch has scraped its last URL and captures or holds the removals. An
//! operator confirms a real bulk clearance per ListingSource in the review console for a bounded
//! time; the scraper reads that confirmation when it decides. A mass removal the source's batches
//! keep holding for [`MASS_REMOVAL_SELF_CONFIRMATION_DAYS`] the scraper confirms itself
//! ([`MassRemovalEpisode`]).
//! `docs/crawler/scheduling-and-retries.md` (mass-removal guard) owns the durable contract.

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
/// [`MASS_REMOVAL_EPISODE_GAP_HOURS`], before the scraper confirms it itself: the held pages were
/// fetched again day after day and still showed the items removed, so the removal is no passing
/// state of the shop or the crawl.
pub const MASS_REMOVAL_SELF_CONFIRMATION_DAYS: i64 = 3;
/// The longest time between two holds of one episode, in hours: a held URL is fetched again
/// about a day later, so two days without a hold mean the removals stopped, and the next hold
/// starts a new episode.
pub const MASS_REMOVAL_EPISODE_GAP_HOURS: i64 = 48;
/// How long the scraper's own confirmation of a mass removal holds, in hours: long enough for the
/// held URLs, made due at once, to be fetched again and captured.
pub const MASS_REMOVAL_SELF_CONFIRMATION_HOURS: u32 = 24;

/// The run of holds of one ListingSource's mass removal: when its batches first held one, and
/// when they last did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MassRemovalEpisode {
    pub held_since: OffsetDateTime,
    pub last_held: OffsetDateTime,
}

impl MassRemovalEpisode {
    /// The episode after a batch held a mass removal at `now`: `previous` goes on when its last
    /// hold was at most [`MASS_REMOVAL_EPISODE_GAP_HOURS`] ago, and a new one starts otherwise.
    pub fn after_hold(previous: Option<Self>, now: OffsetDateTime) -> Self {
        match previous {
            Some(previous)
                if now - previous.last_held <= Duration::hours(MASS_REMOVAL_EPISODE_GAP_HOURS) =>
            {
                Self {
                    held_since: previous.held_since,
                    last_held: now,
                }
            }
            _ => Self {
                held_since: now,
                last_held: now,
            },
        }
    }

    /// Whether the scraper confirms the mass removal itself: the episode has lasted
    /// [`MASS_REMOVAL_SELF_CONFIRMATION_DAYS`].
    pub fn confirms_itself(&self) -> bool {
        self.last_held - self.held_since >= Duration::days(MASS_REMOVAL_SELF_CONFIRMATION_DAYS)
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

    #[test]
    fn should_confirm_a_mass_removal_held_daily_for_three_days() {
        let episode = [24, 48, 72].into_iter().fold(
            MassRemovalEpisode::after_hold(None, at(0)),
            |episode, hour| {
                assert!(!episode.confirms_itself());
                MassRemovalEpisode::after_hold(Some(episode), at(hour))
            },
        );

        assert_eq!(episode.held_since, at(0));
        assert!(episode.confirms_itself());
    }

    #[test]
    fn should_start_a_new_episode_after_two_days_without_a_hold() {
        let first = MassRemovalEpisode::after_hold(None, at(0));
        let held_on = MassRemovalEpisode::after_hold(Some(first), at(48));
        let after_a_gap = MassRemovalEpisode::after_hold(Some(held_on), at(97));

        assert_eq!(held_on.held_since, at(0));
        assert_eq!(after_a_gap.held_since, at(97));
        assert!(!after_a_gap.confirms_itself());
    }
}
