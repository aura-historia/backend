//! The Users by their last active day, mapped from the user overview row.

use super::UserOverviewRow;
use crate::row_mapping::{AdminOverviewRowMappingError, count};
use admin_overview_service::use_cases::get_admin_user_overview::{
    AdminActiveUsers, AdminActiveUsersByTier, AdminUserActivity,
};

pub(super) fn activity(
    users: u64,
    row: &UserOverviewRow,
) -> Result<AdminUserActivity, AdminOverviewRowMappingError> {
    let active = active_users(
        "active",
        row.active_today,
        row.active_last_7_days,
        row.active_last_30_days,
    )?;
    let active_by_tier = AdminActiveUsersByTier {
        free: active_users(
            "free_active",
            row.free_active_today,
            row.free_active_last_7_days,
            row.free_active_last_30_days,
        )?,
        pro: active_users(
            "pro_active",
            row.pro_active_today,
            row.pro_active_last_7_days,
            row.pro_active_last_30_days,
        )?,
        ultimate: active_users(
            "ultimate_active",
            row.ultimate_active_today,
            row.ultimate_active_last_7_days,
            row.ultimate_active_last_30_days,
        )?,
    };
    if active.last_30_days > users {
        return Err(invalid_activity("more active users than users"));
    }
    if sum(&active_by_tier) != active {
        return Err(invalid_activity("tiers do not add up to the active users"));
    }
    Ok(AdminUserActivity {
        active,
        active_by_tier,
    })
}

/// Counts of each run of days, which must contain the shorter ones.
fn active_users(
    field: &'static str,
    today: i64,
    last_7_days: i64,
    last_30_days: i64,
) -> Result<AdminActiveUsers, AdminOverviewRowMappingError> {
    let counts = AdminActiveUsers {
        today: count(field, today)?,
        last_7_days: count(field, last_7_days)?,
        last_30_days: count(field, last_30_days)?,
    };
    if counts.today > counts.last_7_days || counts.last_7_days > counts.last_30_days {
        return Err(AdminOverviewRowMappingError::Measure {
            field,
            reason: "a window counts more than a longer one",
        });
    }
    Ok(counts)
}

fn sum(by_tier: &AdminActiveUsersByTier) -> AdminActiveUsers {
    let tiers = [by_tier.free, by_tier.pro, by_tier.ultimate];
    AdminActiveUsers {
        today: tiers.iter().map(|tier| tier.today).sum(),
        last_7_days: tiers.iter().map(|tier| tier.last_7_days).sum(),
        last_30_days: tiers.iter().map(|tier| tier.last_30_days).sum(),
    }
}

fn invalid_activity(reason: &'static str) -> AdminOverviewRowMappingError {
    AdminOverviewRowMappingError::Measure {
        field: "activity",
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USERS: u64 = 6;

    fn with_activity() -> UserOverviewRow {
        UserOverviewRow {
            active_today: 1,
            active_last_7_days: 3,
            active_last_30_days: 5,
            free_active_today: 1,
            free_active_last_7_days: 2,
            free_active_last_30_days: 3,
            pro_active_last_7_days: 1,
            pro_active_last_30_days: 1,
            ultimate_active_last_30_days: 1,
            ..Default::default()
        }
    }

    #[test]
    fn should_map_active_users_overall_and_by_tier() {
        let activity = activity(USERS, &with_activity())
            .unwrap_or_else(|error| panic!("activity mapping failed: {error}"));

        assert_eq!(
            AdminActiveUsers {
                today: 1,
                last_7_days: 3,
                last_30_days: 5,
            },
            activity.active
        );
        assert_eq!(
            AdminActiveUsers {
                today: 0,
                last_7_days: 0,
                last_30_days: 1,
            },
            activity.active_by_tier.ultimate
        );
    }

    #[test]
    fn should_reject_activity_that_no_valid_state_yields() {
        for invalid in [
            UserOverviewRow {
                active_today: 4,
                free_active_today: 4,
                ..with_activity()
            },
            UserOverviewRow {
                pro_active_today: 1,
                ..with_activity()
            },
            UserOverviewRow {
                active_last_30_days: 7,
                ultimate_active_last_30_days: 3,
                ..with_activity()
            },
            UserOverviewRow {
                free_active_today: -1,
                ..with_activity()
            },
        ] {
            assert!(activity(USERS, &invalid).is_err());
        }
    }
}
