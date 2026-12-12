//! An account keeps its email address in the ASCII form the email provider sends to: an
//! international domain in punycode. A newsletter challenge holds a bare address in the same
//! form, so an account matches the consent for its own mailbox. Every sign-up entry point
//! parses through it.

pub use domain_primitives::email_address::AsciiAddressError;
use domain_primitives::email_address::{ascii_address, is_bare_address};
use serde_email::Email;

/// Parses an account's email address in its ASCII form. An ASCII address is kept as given; an
/// international domain becomes its punycode form, with the IDNA mapping that can also change
/// a lookalike spelling to the domain it resolves to. A non-ASCII local part has no ASCII form
/// and is rejected, as is an address with display text or spaces, which the email provider
/// cannot send to.
pub fn account_email(value: &str) -> Result<Email, AsciiAddressError> {
    if !is_bare_address(value) {
        return Err(AsciiAddressError::Invalid);
    }
    let address = ascii_address(value)?;
    Email::try_from(address.as_ref()).map_err(|_| AsciiAddressError::Invalid)
}

/// Whether an account's stored email names the mailbox of `email`, an address in account form.
/// An account registered before accounts kept this form can hold its address as entered.
pub fn is_same_mailbox(stored: &Email, email: &Email) -> bool {
    stored == email || account_email(stored.as_str()).is_ok_and(|stored| &stored == email)
}

#[cfg(test)]
mod tests {
    use super::{AsciiAddressError, account_email, is_same_mailbox};
    use serde_email::Email;

    fn email(value: &str) -> Email {
        Email::try_from(value).unwrap()
    }

    #[test]
    fn should_match_a_stored_address_as_entered_to_its_account_form() {
        for stored in ["ada@xn--mller-kva.example", "ada@müller.example"] {
            assert!(
                is_same_mailbox(&email(stored), &email("ada@xn--mller-kva.example")),
                "{stored}"
            );
        }
    }

    #[test]
    fn should_not_match_another_mailbox() {
        for (stored, address) in [
            ("ada@müller.example", "grace@xn--mller-kva.example"),
            ("dörte@example.com", "dorte@example.com"),
        ] {
            assert!(
                !is_same_mailbox(&email(stored), &email(address)),
                "{stored} {address}"
            );
        }
    }

    /// The user pool compares addresses case-sensitively, so an account does too.
    #[test]
    fn should_compare_an_ascii_address_case_sensitively() {
        assert!(!is_same_mailbox(
            &email("Ada@example.com"),
            &email("ada@example.com")
        ));
    }

    #[test]
    fn should_keep_an_ascii_address_as_given() {
        assert_eq!(
            "Jane.Doe@Example.com",
            account_email("Jane.Doe@Example.com").unwrap().as_str()
        );
    }

    /// Only an international domain is lowercased, by the IDNA mapping; a client reproduces this.
    #[test]
    fn should_lowercase_only_an_international_domain() {
        assert_eq!(
            "Jane@xn--mller-antik-thb.example",
            account_email("Jane@Müller-Antik.Example").unwrap().as_str()
        );
    }

    #[test]
    fn should_keep_an_international_domain_in_punycode() {
        for (value, expected) in [
            (
                "jane@müller-antik.example",
                "jane@xn--mller-antik-thb.example",
            ),
            ("jane@ｅｘａｍｐｌｅ.test", "jane@example.test"),
            ("jane@exa\u{200B}mple.test", "jane@example.test"),
        ] {
            assert_eq!(
                expected,
                account_email(value).unwrap().as_str(),
                "{value:?}"
            );
        }
    }

    #[test]
    fn should_reject_a_non_ascii_local_part() {
        for value in ["dörte@example.com", "jane\u{200B}@example.com"] {
            assert_eq!(
                Err(AsciiAddressError::NonAsciiLocalPart),
                account_email(value),
                "{value:?}"
            );
        }
    }

    /// The email provider takes only a bare address, and display text would hide the mailbox's
    /// domain from every rule that reads it.
    #[test]
    fn should_reject_an_address_with_display_text_or_spaces() {
        for value in [
            "Jane <jane@example.com>",
            " <jane@example.com>",
            "\"Jane\" <jane@example.com>",
            "x <y> <jane@example.com>",
            "jane@example.com ",
        ] {
            assert_eq!(
                Err(AsciiAddressError::Invalid),
                account_email(value),
                "{value:?}"
            );
        }
    }

    #[test]
    fn should_reject_an_address_that_is_invalid_in_its_ascii_form() {
        for value in ["jane", "jane@müller..example", "jane@１２７.０.０.１"] {
            assert_eq!(
                Err(AsciiAddressError::Invalid),
                account_email(value),
                "{value:?}"
            );
        }
    }
}
