//! Email address rules shared by every context that sends to an address outside a user
//! account. The email provider takes only a bare ASCII address; an international domain is
//! sent in its punycode form. `docs/events/flow.md` (External email delivery) owns the
//! contract.

use std::borrow::Cow;

/// Why an address has no ASCII form the email provider can send to. It never repeats the
/// address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AsciiAddressError {
    #[error("email address is invalid")]
    Invalid,
    #[error("email address must use only ASCII characters before the @")]
    NonAsciiLocalPart,
}

/// Whether the address has no display text, spaces or controls around or inside it.
pub fn is_bare_address(value: &str) -> bool {
    !value.chars().any(|character| {
        matches!(character, '<' | '>') || character.is_whitespace() || character.is_control()
    })
}

/// Returns an ASCII address unchanged and converts an international domain to its punycode
/// form (`jane@müller-antik.example` becomes `jane@xn--mller-antik-thb.example`). A
/// non-ASCII local part is rejected: the provider cannot address it.
///
/// The conversion applies the full IDNA mapping, so a spelling such as a fullwidth
/// `ｅｘａｍｐｌｅ.com` becomes `example.com`: use the converted address, not the input,
/// wherever the recipient's identity matters. It checks neither bareness nor address syntax;
/// callers do both.
pub fn ascii_address(value: &str) -> Result<Cow<'_, str>, AsciiAddressError> {
    if value.is_ascii() {
        return Ok(Cow::Borrowed(value));
    }
    let (local_part, domain) = value.rsplit_once('@').ok_or(AsciiAddressError::Invalid)?;
    if !local_part.is_ascii() {
        return Err(AsciiAddressError::NonAsciiLocalPart);
    }
    // Host parsing percent-decodes, which an email domain must not undergo.
    if domain.contains('%') {
        return Err(AsciiAddressError::Invalid);
    }
    match url::Host::parse(domain) {
        Ok(url::Host::Domain(ascii_domain)) => {
            Ok(Cow::Owned(format!("{local_part}@{ascii_domain}")))
        }
        _ => Err(AsciiAddressError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::{AsciiAddressError, ascii_address, is_bare_address};
    use std::borrow::Cow;

    #[test]
    fn should_return_an_ascii_address_unchanged() {
        assert!(matches!(
            ascii_address("Jane.Doe@Example.com"),
            Ok(Cow::Borrowed("Jane.Doe@Example.com"))
        ));
    }

    #[test]
    fn should_convert_an_international_domain_with_the_idna_mapping() {
        for (value, expected) in [
            (
                "Jane@Müller-Antik.example",
                "Jane@xn--mller-antik-thb.example",
            ),
            ("jane@ｅｘａｍｐｌｅ.test", "jane@example.test"),
        ] {
            assert_eq!(Ok(expected), ascii_address(value).as_deref(), "{value}");
        }
    }

    #[test]
    fn should_reject_a_non_ascii_local_part() {
        for value in ["dörte@example.com", "dörte@müller.example"] {
            assert_eq!(
                Err(AsciiAddressError::NonAsciiLocalPart),
                ascii_address(value),
                "{value}"
            );
        }
    }

    #[test]
    fn should_reject_an_international_domain_that_is_not_a_domain() {
        for value in [
            "jane@ü%2Eexample.com",
            "jane-at-müller.example",
            "jane@１２７.０.０.１",
        ] {
            assert_eq!(
                Err(AsciiAddressError::Invalid),
                ascii_address(value),
                "{value}"
            );
        }
    }

    #[test]
    fn should_tell_a_bare_address_from_display_text_spaces_and_controls() {
        assert!(is_bare_address("jane@müller.example"));
        for value in [
            "Jane <jane@example.com>",
            "<jane@example.com>",
            "\"jane doe\"@example.com",
            "jane@mü ller.example",
            "jane\u{7}@example.com",
        ] {
            assert!(!is_bare_address(value), "{value:?}");
        }
    }
}
