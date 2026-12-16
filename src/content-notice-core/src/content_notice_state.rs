/// Lifecycle state of a content notice: `SUBMITTED` until an administrator decides it, then
/// `APPROVED` or `REJECTED` for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum_macros::EnumIter)]
pub enum ContentNoticeState {
    Submitted,
    Approved,
    Rejected,
}

impl ContentNoticeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "SUBMITTED",
            Self::Approved => "APPROVED",
            Self::Rejected => "REJECTED",
        }
    }

    pub fn from_code(value: &str) -> Option<Self> {
        use strum::IntoEnumIterator;

        Self::iter().find(|state| state.as_str() == value)
    }
}

#[cfg(test)]
mod tests {
    use super::ContentNoticeState;
    use strum::IntoEnumIterator;

    #[test]
    fn should_use_exact_state_codes() {
        assert_eq!(
            vec!["SUBMITTED", "APPROVED", "REJECTED"],
            ContentNoticeState::iter()
                .map(ContentNoticeState::as_str)
                .collect::<Vec<_>>()
        );
        for state in ContentNoticeState::iter() {
            assert_eq!(Some(state), ContentNoticeState::from_code(state.as_str()));
        }
        assert_eq!(None, ContentNoticeState::from_code("submitted"));
        assert_eq!(None, ContentNoticeState::from_code("DECIDED"));
    }
}
