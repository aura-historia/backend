//! Why the scraper retires a product URL as `DUPLICATE`. A retired URL is never scraped again,
//! so every retirement records the product URL it duplicates, the evidence and the time
//! (`docs/crawler/scheduling-and-retries.md#captured-identity`), and any retirement can be found
//! and undone with one UPDATE.

use crate::scraper::same_product::{PageDeclaration, SameProductEvidence};
use url::Url;

/// The most declared copies one carrier takes. A shop names a product's language versions, so a
/// carrier has as many copies as the shop has other languages; a head that names one product on
/// every page, such as a theme's broken canonical link, would retire every product it shows.
/// Past the limit a page is captured as before the declared-copy rule, a duplicate listing at
/// worst (`docs/crawler/scheduling-and-retries.md#declared-copies`).
pub const MAX_DECLARED_COPIES_PER_CARRIER: u64 = 16;

/// The evidence that a retired URL duplicates another product URL of its ListingSource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateEvidence {
    /// The URL redirects to a product URL its ListingSource already stores.
    RedirectDestination,
    /// The URL's page shows the identity the other URL carries, and the same-product rule shows
    /// one product.
    SameProduct(SameProductEvidence),
    /// The URL's page names the other URL, which carries a listing captured under another
    /// identity, as its canonical page or as its translation: the shop numbers each language
    /// version on its own, or the page derives no identity, so only its declaration shows one
    /// product.
    DeclaredCopy(PageDeclaration),
}

impl DuplicateEvidence {
    /// The persisted value (`listing_source_urls.duplicate_evidence`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RedirectDestination => "REDIRECT_DESTINATION",
            Self::SameProduct(SameProductEvidence::Spelling) => "SPELLING",
            Self::SameProduct(SameProductEvidence::CanonicalLink) => "CANONICAL_LINK",
            Self::SameProduct(SameProductEvidence::LanguageAlternate) => "LANGUAGE_ALTERNATE",
            Self::SameProduct(SameProductEvidence::IdentityToken) => "IDENTITY_TOKEN",
            Self::SameProduct(SameProductEvidence::LanguageDirectory) => "LANGUAGE_DIRECTORY",
            Self::SameProduct(SameProductEvidence::Title) => "TITLE",
            Self::DeclaredCopy(PageDeclaration::CanonicalLink) => "CANONICAL_LINK_OTHER_IDENTITY",
            Self::DeclaredCopy(PageDeclaration::LanguageAlternate) => {
                "LANGUAGE_ALTERNATE_OTHER_IDENTITY"
            }
        }
    }
}

/// A retirement of a product URL as the duplicate of `duplicate_of`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateRetirement {
    pub duplicate_of: Url,
    pub evidence: DuplicateEvidence,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    #[case(DuplicateEvidence::RedirectDestination, "REDIRECT_DESTINATION")]
    #[case(
        DuplicateEvidence::SameProduct(SameProductEvidence::Spelling),
        "SPELLING"
    )]
    #[case(
        DuplicateEvidence::SameProduct(SameProductEvidence::CanonicalLink),
        "CANONICAL_LINK"
    )]
    #[case(
        DuplicateEvidence::SameProduct(SameProductEvidence::LanguageAlternate),
        "LANGUAGE_ALTERNATE"
    )]
    #[case(
        DuplicateEvidence::SameProduct(SameProductEvidence::IdentityToken),
        "IDENTITY_TOKEN"
    )]
    #[case(
        DuplicateEvidence::SameProduct(SameProductEvidence::LanguageDirectory),
        "LANGUAGE_DIRECTORY"
    )]
    #[case(DuplicateEvidence::SameProduct(SameProductEvidence::Title), "TITLE")]
    #[case(
        DuplicateEvidence::DeclaredCopy(PageDeclaration::CanonicalLink),
        "CANONICAL_LINK_OTHER_IDENTITY"
    )]
    #[case(
        DuplicateEvidence::DeclaredCopy(PageDeclaration::LanguageAlternate),
        "LANGUAGE_ALTERNATE_OTHER_IDENTITY"
    )]
    fn should_persist_each_evidence_in_screaming_snake_case(
        #[case] evidence: DuplicateEvidence,
        #[case] persisted: &str,
    ) {
        assert_eq!(evidence.as_str(), persisted);
    }
}
