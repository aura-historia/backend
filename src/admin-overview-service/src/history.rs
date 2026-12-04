//! The admin overviews' history: the figures of each closed UTC day, recorded once at its close.
//!
//! Past levels such as active users or active saved searches cannot be derived again from
//! current state, so a day's figures exist only when its close was recorded. A day without a
//! record is missing from [`AdminHistory::days`], never reported as zero.

use crate::{
    listing_source_type_breakdown::ByListingSourceType,
    use_cases::{
        get_admin_overview::{
            AdminOverviewProductListingLifecycleCounts, AdminOverviewUserTierCounts,
        },
        get_admin_product_listing_overview::AdminProductListingMeasurement,
        get_admin_search_filter_overview::{
            AdminMatchFeedback, AdminSearchFilterMatchingRun, AdminSearchFilterStateCounts,
            ByMatchingEvidencePolicy,
        },
        get_admin_user_overview::{AdminActiveUsers, AdminActiveUsersByTier},
        get_admin_watchlist_overview::AdminWatchlistStateCounts,
    },
};
use time::{Date, OffsetDateTime};

/// How many closed UTC days a history covers: the days that end with the day before the read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminHistoryDays(u16);

impl AdminHistoryDays {
    /// The days a drill-down overview covers unless asked otherwise, and the landing trends.
    pub const DEFAULT: Self = Self(30);
    pub const MAX: u16 = 365;

    pub const fn get(self) -> u16 {
        self.0
    }
}

impl Default for AdminHistoryDays {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("history days must be between 1 and {}", AdminHistoryDays::MAX)]
pub struct InvalidAdminHistoryDays;

impl TryFrom<u16> for AdminHistoryDays {
    type Error = InvalidAdminHistoryDays;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if (1..=Self::MAX).contains(&value) {
            Ok(Self(value))
        } else {
            Err(InvalidAdminHistoryDays)
        }
    }
}

/// The recorded days among the UTC days `from` to `to`, oldest first. `to` is the last closed
/// day, the one before the read; the read's own day is the live part of an overview.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminHistory<T> {
    pub from: Date,
    pub to: Date,
    pub days: Vec<AdminHistoryDay<T>>,
}

impl<T> AdminHistory<T> {
    /// The same days with each day's figures projected by `project`.
    pub fn map<U>(self, mut project: impl FnMut(T) -> U) -> AdminHistory<U> {
        AdminHistory {
            from: self.from,
            to: self.to,
            days: self
                .days
                .into_iter()
                .map(|day| AdminHistoryDay {
                    day: day.day,
                    as_of: day.as_of,
                    statistics: project(day.statistics),
                })
                .collect(),
        }
    }
}

/// The figures of one closed UTC day, read at `as_of`, normally seconds after the day ended.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminHistoryDay<T> {
    pub day: Date,
    pub as_of: OffsetDateTime,
    pub statistics: T,
}

/// An overview's live figures with the history of its daily figures.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminOverviewWithHistory<O, T> {
    pub overview: O,
    pub history: AdminHistory<T>,
}

/// Every recorded figure of one day. Levels are counted at the record's `as_of`; flows count
/// what was created within the day and still existed at `as_of`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminDailyStatistics {
    pub users: AdminDailyUserStatistics,
    pub search_filters: AdminDailySearchFilterStatistics,
    pub watchlist: AdminDailyWatchlistStatistics,
    pub listing_sources: AdminDailyListingSourceStatistics,
    pub product_listings: AdminDailyProductListingStatistics,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdminDailyUserStatistics {
    pub total: u64,
    pub by_tier: AdminOverviewUserTierCounts,
    pub suspended: u64,
    /// Users created within the day.
    pub signups: u64,
    /// Accounts deleted within the day.
    pub deletions: u64,
    /// Users by their last active day: the runs of UTC days end with the recorded day. Activity
    /// on the next day before the record counts as well.
    pub active: AdminActiveUsers,
    pub active_by_tier: AdminActiveUsersByTier,
    pub with_marketing_consent: u64,
    /// Users whose consent is granted and last changed within the day.
    pub marketing_consent_granted: u64,
    /// Users whose consent is withdrawn and last changed within the day.
    pub marketing_consent_withdrawn: u64,
    pub with_active_search_filter: u64,
    pub with_active_watchlist: u64,
    pub with_integration: u64,
    /// Users with an integration used in the 168 hours up to the day's end, or since.
    pub with_integration_used_last_7_days: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminDailySearchFilterStatistics {
    pub total: u64,
    pub by_state: AdminSearchFilterStateCounts,
    pub active_with_notifications: u64,
    pub active_by_matching_evidence_policy: ByMatchingEvidencePolicy<u64>,
    /// Saved searches created within the day.
    pub created: u64,
    /// Saved-search matches created within the day.
    pub matches_created: u64,
    /// Feedback on the matches created in the 720 hours up to the day's end.
    pub match_feedback_last_30_days: AdminMatchFeedback,
    /// The matching run whose window ended within the day, with its status at `as_of`.
    pub matching_run: Option<AdminSearchFilterMatchingRun>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminDailyWatchlistStatistics {
    pub total: u64,
    pub by_state: AdminWatchlistStateCounts,
    pub active_with_notifications: u64,
    /// Entries created within the day.
    pub created: u64,
    /// ProductListings with at least one active entry.
    pub watched_listings: u64,
    /// Watched active listings whose availability is sold out, unavailable or out of stock.
    pub watched_listings_active_sold_or_unavailable: u64,
    /// Watchlist price notifications created within the day.
    pub price_changed_alerts: u64,
    /// Watchlist availability notifications created within the day.
    pub availability_changed_alerts: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AdminDailyListingSourceStatistics {
    pub total: u64,
    pub by_type: ByListingSourceType<u64>,
    /// Sources with at least one listing created within the day.
    pub with_new_listings: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdminDailyProductListingStatistics {
    /// Exact below an estimated 100,000 listings, from planner statistics from there on, as in
    /// the live overview.
    pub total: u64,
    pub by_lifecycle: AdminOverviewProductListingLifecycleCounts,
    /// Listings created within the day.
    pub created: u64,
    pub coverage: AdminDailyProductListingCoverage,
}

/// Shares of the measured active listings, each from 0 to 1, measured like the live
/// ProductListing overview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdminDailyProductListingCoverage {
    pub measurement: AdminProductListingMeasurement,
    pub images: f64,
    pub availability: f64,
    pub embedding: f64,
}

/// The headline figures of a day for the landing overview, each the same figure as in its
/// drill-down's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminDailyTrends {
    pub users: u64,
    pub signups: u64,
    /// Users active on the day.
    pub active_users: u64,
    pub active_search_filters: u64,
    pub active_watchlist_entries: u64,
    pub active_product_listings: u64,
    pub product_listings_created: u64,
}

impl From<AdminDailyStatistics> for AdminDailyTrends {
    fn from(value: AdminDailyStatistics) -> Self {
        Self {
            users: value.users.total,
            signups: value.users.signups,
            active_users: value.users.active.today,
            active_search_filters: value.search_filters.by_state.active,
            active_watchlist_entries: value.watchlist.by_state.active,
            active_product_listings: value.product_listings.by_lifecycle.active,
            product_listings_created: value.product_listings.created,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::{date, datetime};

    #[test]
    fn should_accept_history_days_from_one_to_a_year_only() {
        for days in [1, 30, 365] {
            assert_eq!(
                Ok(days),
                AdminHistoryDays::try_from(days).map(AdminHistoryDays::get)
            );
        }
        for days in [0, 366, u16::MAX] {
            assert_eq!(
                Err(InvalidAdminHistoryDays),
                AdminHistoryDays::try_from(days)
            );
        }
        assert_eq!(30, AdminHistoryDays::default().get());
    }

    #[test]
    fn should_project_every_day_and_keep_the_range() {
        let history = AdminHistory {
            from: date!(2026 - 11 - 04),
            to: date!(2026 - 12 - 03),
            days: vec![
                AdminHistoryDay {
                    day: date!(2026 - 11 - 05),
                    as_of: datetime!(2026-11-06 00:00:02 UTC),
                    statistics: 2_u64,
                },
                AdminHistoryDay {
                    day: date!(2026 - 12 - 03),
                    as_of: datetime!(2026-12-04 00:00:03 UTC),
                    statistics: 5,
                },
            ],
        };

        let projected = history.map(|users| users * 10);

        assert_eq!(date!(2026 - 11 - 04), projected.from);
        assert_eq!(date!(2026 - 12 - 03), projected.to);
        assert_eq!(
            vec![
                (
                    date!(2026 - 11 - 05),
                    datetime!(2026-11-06 00:00:02 UTC),
                    20
                ),
                (
                    date!(2026 - 12 - 03),
                    datetime!(2026-12-04 00:00:03 UTC),
                    50
                ),
            ],
            projected
                .days
                .into_iter()
                .map(|day| (day.day, day.as_of, day.statistics))
                .collect::<Vec<_>>()
        );
    }
}
