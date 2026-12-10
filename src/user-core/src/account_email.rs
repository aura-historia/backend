//! An account keeps its email address in the ASCII form the email provider sends to: an
//! international domain in punycode. A newsletter challenge holds a bare address in the same
//! form, so an account matches the consent for its own mailbox. Every sign-up entry point
//! parses through it.

pub use domain_primitives::email_address::AsciiAddressError;
use domain_primitives::email_address::ascii_address;
use serde_email::Email;

/// Parses an account's email address in its ASCII form. An ASCII address is kept as given; an
/// international domain becomes its punycode form, with the IDNA mapping that can also change
/// a lookalike spelling to the domain it resolves to. A non-ASCII local part has no ASCII form
/// and is rejected.
pub fn account_email(value: &str) -> Result<Email, AsciiAddressError> {
    let address = ascii_address(value)?;
    Email::try_from(address.as_ref()).map_err(|_| AsciiAddressError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::{AsciiAddressError, account_email};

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
