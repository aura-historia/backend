use crate::rejection_reason::RejectionReason;
use time::OffsetDateTime;
use user_core::user_id::UserId;

/// An administrator's final decision on a notice. See `docs/content-notices.md`, States.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentNoticeDecision {
    pub outcome: ContentNoticeDecisionOutcome,
    pub decided_at: OffsetDateTime,
    /// The deciding administrator. A person decides every notice; no automated means do.
    pub decided_by: UserId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentNoticeDecisionOutcome {
    /// The target is removed, with what the removal found when the decision was taken.
    Approved { effect: ContentNoticeRemovalEffect },
    /// Nothing is removed; the reason is sent to the notifier.
    Rejected { reason: RejectionReason },
}

/// What approving a notice did to its target, recorded when the decision was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum_macros::EnumIter)]
pub enum ContentNoticeRemovalEffect {
    /// The decision withdrew the listing source or took the listing down.
    Removed,
    /// The listing source was already withdrawn, or the listing already taken down, for another
    /// reason; that removal stays and the decision added none.
    AlreadyRemoved,
    /// The target no longer existed, so there was nothing to remove.
    TargetNotFound,
}

impl ContentNoticeRemovalEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "REMOVED",
            Self::AlreadyRemoved => "ALREADY_REMOVED",
            Self::TargetNotFound => "TARGET_NOT_FOUND",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        use strum::IntoEnumIterator;

        Self::iter().find(|effect| effect.as_str() == value)
    }
}

#[cfg(test)]
mod tests {
    use super::ContentNoticeRemovalEffect;
    use strum::IntoEnumIterator;

    #[test]
    fn should_round_trip_exact_removal_effect_codes() {
        for effect in ContentNoticeRemovalEffect::iter() {
            assert_eq!(
                Some(effect),
                ContentNoticeRemovalEffect::from_code(effect.as_str())
            );
        }
        assert_eq!(
            vec!["REMOVED", "ALREADY_REMOVED", "TARGET_NOT_FOUND"],
            ContentNoticeRemovalEffect::iter()
                .map(ContentNoticeRemovalEffect::as_str)
                .collect::<Vec<_>>()
        );
        assert_eq!(None, ContentNoticeRemovalEffect::from_code("removed"));
    }
}
