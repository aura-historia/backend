use crate::newsletter_confirmation_id::NewsletterConfirmationId;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::fmt;

pub const NEWSLETTER_CONFIRMATION_TOKEN_MAX_ENCODED_LENGTH: usize = 512;
const TOKEN_BYTES: usize = 32;
/// Separates confirmation tokens from any other use of the same key; a new token format takes
/// a new label.
const TOKEN_DERIVATION_LABEL: &[u8] = b"newsletter-confirmation/v1";

/// The secret that derives every newsletter confirmation token. The API and the worker each
/// hold a copy (`docs/marketing-consent.md`, Grants and double opt-in). It is the configured
/// string without surrounding whitespace, so a trailing newline in one copy cannot make the two
/// disagree; it is at least 32 bytes and is never formatted or logged.
#[derive(Clone)]
pub struct NewsletterConfirmationTokenKey {
    key: Vec<u8>,
    mac: Hmac<Sha256>,
}

/// The configured key is shorter than [`NewsletterConfirmationTokenKey::MIN_BYTES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the newsletter confirmation token key must hold at least {} bytes",
    NewsletterConfirmationTokenKey::MIN_BYTES
)]
pub struct WeakNewsletterConfirmationTokenKey;

impl NewsletterConfirmationTokenKey {
    pub const MIN_BYTES: usize = 32;

    pub fn new(key: impl Into<String>) -> Result<Self, WeakNewsletterConfirmationTokenKey> {
        let key = key.into();
        let key = key.trim().as_bytes();
        if key.len() < Self::MIN_BYTES {
            return Err(WeakNewsletterConfirmationTokenKey);
        }
        let mac = Hmac::new_from_slice(key).map_err(|_| WeakNewsletterConfirmationTokenKey)?;
        Ok(Self {
            key: key.to_vec(),
            mac,
        })
    }
}

impl PartialEq for NewsletterConfirmationTokenKey {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for NewsletterConfirmationTokenKey {}

impl fmt::Debug for NewsletterConfirmationTokenKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("NewsletterConfirmationTokenKey([REDACTED])")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NewsletterConfirmationTokenDigest([u8; 32]);

impl NewsletterConfirmationTokenDigest {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn try_from_bytes(bytes: &[u8]) -> Result<Self, InvalidNewsletterConfirmationToken> {
        let digest: [u8; 32] = bytes
            .try_into()
            .map_err(|_| InvalidNewsletterConfirmationToken)?;
        Ok(Self(digest))
    }
}

impl fmt::Debug for NewsletterConfirmationTokenDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("NewsletterConfirmationTokenDigest([REDACTED])")
    }
}

/// A transient URL-safe bearer proof. Its contents are never displayed or serialized.
#[derive(Clone, PartialEq, Eq)]
pub struct RawNewsletterConfirmationToken(String);

impl RawNewsletterConfirmationToken {
    /// The token of one confirmation: HMAC-SHA256 over a version label and the confirmation
    /// ID. Each send of a confirmation renders the same token, and the database holds only its
    /// digest, so nothing stored yields a token without the key.
    pub fn derive(key: &NewsletterConfirmationTokenKey, id: NewsletterConfirmationId) -> Self {
        let mut mac = key.mac.clone();
        mac.update(TOKEN_DERIVATION_LABEL);
        mac.update(id.as_uuid().as_bytes());
        Self::from_entropy(mac.finalize().into_bytes().into())
    }

    /// Construct from exactly 32 bytes of secret material.
    pub fn from_entropy(bytes: [u8; TOKEN_BYTES]) -> Self {
        Self(URL_SAFE_NO_PAD.encode(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn digest(&self) -> NewsletterConfirmationTokenDigest {
        NewsletterConfirmationTokenDigest(Sha256::digest(self.0.as_bytes()).into())
    }
}

impl TryFrom<&str> for RawNewsletterConfirmationToken {
    type Error = InvalidNewsletterConfirmationToken;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        if value.len() > NEWSLETTER_CONFIRMATION_TOKEN_MAX_ENCODED_LENGTH {
            return Err(InvalidNewsletterConfirmationToken);
        }
        let decoded = URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| InvalidNewsletterConfirmationToken)?;
        if decoded.len() != TOKEN_BYTES || URL_SAFE_NO_PAD.encode(&decoded) != value {
            return Err(InvalidNewsletterConfirmationToken);
        }
        Ok(Self(value.to_owned()))
    }
}

impl fmt::Debug for RawNewsletterConfirmationToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RawNewsletterConfirmationToken([REDACTED])")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid newsletter confirmation token")]
pub struct InvalidNewsletterConfirmationToken;

impl fmt::Debug for InvalidNewsletterConfirmationToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("InvalidNewsletterConfirmationToken")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        InvalidNewsletterConfirmationToken, NEWSLETTER_CONFIRMATION_TOKEN_MAX_ENCODED_LENGTH,
        NewsletterConfirmationTokenKey, RawNewsletterConfirmationToken,
        WeakNewsletterConfirmationTokenKey,
    };
    use crate::newsletter_confirmation_id::NewsletterConfirmationId;
    use uuid::Uuid;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn key(value: &str) -> NewsletterConfirmationTokenKey {
        NewsletterConfirmationTokenKey::new(value).unwrap()
    }

    fn confirmation_id(value: &str) -> NewsletterConfirmationId {
        NewsletterConfirmationId::try_from(Uuid::parse_str(value).unwrap()).unwrap()
    }

    #[test]
    fn should_derive_the_same_canonical_token_for_one_confirmation_and_key() {
        let id = NewsletterConfirmationId::new();

        let token = RawNewsletterConfirmationToken::derive(&key(KEY), id);

        assert_eq!(token, RawNewsletterConfirmationToken::derive(&key(KEY), id));
        assert_eq!(
            token,
            RawNewsletterConfirmationToken::try_from(token.as_str()).unwrap()
        );
    }

    #[test]
    fn should_derive_a_different_token_for_another_confirmation_or_key() {
        let id = NewsletterConfirmationId::new();
        let token = RawNewsletterConfirmationToken::derive(&key(KEY), id);

        assert_ne!(
            token,
            RawNewsletterConfirmationToken::derive(&key(KEY), NewsletterConfirmationId::new())
        );
        assert_ne!(
            token,
            RawNewsletterConfirmationToken::derive(&key(&KEY.replace('0', "1")), id)
        );
    }

    /// Pins the derivation, so a change to the label or the input breaks every link already
    /// sent only on purpose: HMAC-SHA256 over `newsletter-confirmation/v1` and the ID's bytes.
    #[test]
    fn should_keep_the_derivation_stable() {
        let token = RawNewsletterConfirmationToken::derive(
            &key(KEY),
            confirmation_id("01890a5d-ac96-774b-bcce-b302099a8057"),
        );

        assert_eq!(
            "NS2wRU1jW5CIKhDn5XBO_kOCp08CRuskiLrdx5Knf4U",
            token.as_str()
        );
    }

    #[test]
    fn should_reject_a_key_shorter_than_32_bytes_without_its_surrounding_whitespace() {
        for weak in [KEY[1..].to_owned(), format!("  {}\n", &KEY[1..])] {
            assert_eq!(
                WeakNewsletterConfirmationTokenKey,
                NewsletterConfirmationTokenKey::new(weak).unwrap_err()
            );
        }
    }

    #[test]
    fn should_derive_the_same_token_when_one_copy_of_the_key_has_surrounding_whitespace() {
        let id = confirmation_id("01890a5d-ac96-774b-bcce-b302099a8057");
        let padded = key(&format!(" {KEY}\n"));

        assert!(padded == key(KEY));
        assert_eq!(
            RawNewsletterConfirmationToken::derive(&key(KEY), id).as_str(),
            RawNewsletterConfirmationToken::derive(&padded, id).as_str()
        );
    }

    #[test]
    fn should_not_reveal_the_key_in_debug_output() {
        assert_eq!(
            "NewsletterConfirmationTokenKey([REDACTED])",
            format!("{:?}", key(KEY))
        );
    }

    #[test]
    fn encodes_32_random_bytes_as_canonical_url_safe_token_and_hashes_it() {
        let token = RawNewsletterConfirmationToken::from_entropy([0x5a; 32]);
        assert_eq!(43, token.as_str().len());
        assert!(
            token
                .as_str()
                .bytes()
                .all(|byte| { byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' })
        );
        assert_eq!(
            token,
            RawNewsletterConfirmationToken::try_from(token.as_str()).unwrap()
        );
        assert_eq!(32, token.digest().as_bytes().len());
        assert!(!format!("{token:?}").contains(token.as_str()));
    }

    #[test]
    fn rejects_malformed_or_noncanonical_tokens_without_echoing_them() {
        for value in [
            "",
            "not-a-token",
            &"a".repeat(NEWSLETTER_CONFIRMATION_TOKEN_MAX_ENCODED_LENGTH + 1),
        ] {
            let error = RawNewsletterConfirmationToken::try_from(value)
                .expect_err("malformed input must fail");
            assert_eq!(InvalidNewsletterConfirmationToken, error);
            assert!(value.is_empty() || !error.to_string().contains(value));
        }
    }

    #[test]
    fn digest_debug_is_redacted() {
        let token = RawNewsletterConfirmationToken::from_entropy([0xa5; 32]);
        assert!(format!("{:?}", token.digest()).contains("REDACTED"));
    }
}
