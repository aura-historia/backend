use crate::bounded_text::{LAYOUT_CHARACTERS, bounded_text_newtype};

bounded_text_newtype!(
    /// Why an administrator rejected a notice, written for the notifier in their language and
    /// sent to them with the decision. Trimmed, 1–5000 characters, no control characters other
    /// than line breaks and tabs: the rules of [`crate::notice_explanation::NoticeExplanation`].
    RejectionReason,
    max_chars(5000),
    allowed_controls(LAYOUT_CHARACTERS)
);

#[cfg(test)]
mod tests {
    use super::RejectionReason;
    use crate::bounded_text::BoundedTextError;

    #[test]
    fn should_trim_and_keep_line_breaks_within_the_bounds() {
        assert_eq!(
            "The image is\r\n\tlicensed.",
            RejectionReason::try_from("  The image is\r\n\tlicensed.\n")
                .unwrap()
                .as_str()
        );
        let longest = "x".repeat(RejectionReason::MAX_CHARS);
        assert!(RejectionReason::try_from(longest).is_ok());
    }

    #[test]
    fn should_reject_blank_too_long_or_control_characters() {
        assert_eq!(
            Err(BoundedTextError::Blank),
            RejectionReason::try_from(" \n\t ")
        );
        assert_eq!(
            Err(BoundedTextError::TooLong {
                max_chars: 5000,
                actual_chars: 5001,
            }),
            RejectionReason::try_from("x".repeat(5001))
        );
        assert_eq!(
            Err(BoundedTextError::ControlCharacter),
            RejectionReason::try_from("escape\u{1b}[0m")
        );
    }

    #[test]
    fn should_not_reveal_the_reason_in_debug_output() {
        let reason = RejectionReason::try_from("private detail").unwrap();

        assert!(!format!("{reason:?}").contains("private"));
    }
}
