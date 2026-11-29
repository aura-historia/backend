use user_core::tier::UserTier;

/// Each tier's limit of active entries of one kind, `None` for a tier without a limit. The
/// limits come from [`UserTier`], so the overviews count users at the limits the plans enforce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminTierQuotas {
    pub free: Option<u16>,
    pub pro: Option<u16>,
    pub ultimate: Option<u16>,
}

impl AdminTierQuotas {
    pub fn active_search_filters() -> Self {
        Self::from_tiers(|tier| Some(tier.active_search_filter_quota()))
    }

    pub fn active_watchlist_entries() -> Self {
        Self::from_tiers(UserTier::active_watchlist_quota)
    }

    fn from_tiers(quota: impl Fn(UserTier) -> Option<u16>) -> Self {
        Self {
            free: quota(UserTier::Free),
            pro: quota(UserTier::Pro),
            ultimate: quota(UserTier::Ultimate),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_take_each_tier_limit_from_the_plans() {
        assert_eq!(
            AdminTierQuotas {
                free: Some(3),
                pro: Some(7),
                ultimate: Some(20),
            },
            AdminTierQuotas::active_search_filters()
        );
        assert_eq!(
            AdminTierQuotas {
                free: Some(50),
                pro: Some(200),
                ultimate: None,
            },
            AdminTierQuotas::active_watchlist_entries()
        );
    }
}
