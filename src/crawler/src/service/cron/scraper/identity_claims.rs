//! The identities a scraper batch's first scrapes claimed before their captures are durable
//! (`docs/crawler/networking.md#duplicate-source-listing-ids`).

use super::declared_copy::warn_declared_carrier_saturated;
use crate::scraper::duplicate_retirement::MAX_DECLARED_COPIES_PER_CARRIER;
use crate::scraper::same_product::{PageDeclaration, PageDeclarations};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

/// The URL that claimed an identity in the batch, with the title its scrape found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Claimant {
    pub(super) url: url::Url,
    pub(super) title: Option<String>,
}

/// Why a first scrape may not claim its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ClaimRefusal {
    /// Another URL claimed the identity first.
    Claimed(Claimant),
    /// The page's head names, by `declaration`, a URL that claimed another identity first: the
    /// page is a declared copy of that URL's product
    /// (`docs/crawler/scheduling-and-retries.md#declared-copies`).
    DeclaredCopy {
        claimant_url: url::Url,
        declaration: PageDeclaration,
    },
}

/// The identities a batch's first scrapes claimed, each with the URL that claimed it. A captured
/// URL's identity reaches the database only once the raw-capture collector pushes its capture,
/// in batches, so until then the database lookup cannot see it: another spelling of the same
/// product scraped later in the batch finds the claim here instead. A claim lasts only while its
/// capture may still become durable: the [`IdentityClaim`] releases it when the claimant ends
/// without a durable capture, so a later spelling is scraped as a first scrape again rather than
/// retired as the duplicate of a URL that captured nothing. The pass waits for the collector
/// before it ends, so later passes find the identity in the database.
#[derive(Default)]
pub(super) struct ClaimedIdentities(Mutex<Claims>);

#[derive(Default)]
struct Claims {
    /// The URL that claimed each identity.
    claimants: HashMap<String, Claimant>,
    /// The first scrapes refused so far as the declared copies of each claimant URL.
    declared_copies: HashMap<url::Url, u64>,
    /// The captured pages withdrawn so far as the declared copies of each stored carrier URL,
    /// which the carrier's stored count shows only once the batch settles their removals.
    withdrawn_copies: HashMap<url::Url, u64>,
}

impl ClaimedIdentities {
    /// Claims `source_listing_id` for `url`, whose page's head declares `declarations`, or
    /// refuses: another URL claimed the identity first, or the head names a URL that claimed
    /// another identity first. One lock covers the check and the claim, so of two language
    /// versions with their own identities scraped side by side only the first captures. The URL
    /// that holds the claim may claim it again. A claimant that already has
    /// [`MAX_DECLARED_COPIES_PER_CARRIER`] declared copies in the batch gives way to another the
    /// head names; when every named claimant has them, the page claims its own identity, and the
    /// saturation is warned about.
    pub(super) fn claim(
        self: &Arc<Self>,
        source_listing_id: &str,
        url: &url::Url,
        title: Option<&str>,
        declarations: &PageDeclarations,
    ) -> Result<IdentityClaim, ClaimRefusal> {
        let mut claims = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match claims.claimants.get(source_listing_id) {
            Some(claimant) if claimant.url != *url => {
                return Err(ClaimRefusal::Claimed(claimant.clone()));
            }
            Some(_) => return Ok(self.claim_of(source_listing_id, url)),
            None => {}
        }
        if let Some((claimant_url, declaration)) = claims.declared_claimant(url, declarations) {
            let copies = claims
                .declared_copies
                .entry(claimant_url.clone())
                .or_default();
            if *copies < MAX_DECLARED_COPIES_PER_CARRIER {
                *copies += 1;
                return Err(ClaimRefusal::DeclaredCopy {
                    claimant_url,
                    declaration,
                });
            }
            warn_declared_carrier_saturated(url, &claimant_url, *copies);
        }
        claims.claimants.insert(
            source_listing_id.to_owned(),
            Claimant {
                url: url.clone(),
                title: title.map(str::to_owned),
            },
        );
        Ok(self.claim_of(source_listing_id, url))
    }

    /// The URL other than `url` that claimed `source_listing_id` in this batch, without claiming
    /// it: a captured URL whose page shows the identity is judged against the claimant as
    /// against a carrier, since the claimant's capture is not stored yet.
    pub(super) fn claimant(&self, source_listing_id: &str, url: &url::Url) -> Option<Claimant> {
        let claims = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        claims
            .claimants
            .get(source_listing_id)
            .filter(|claimant| claimant.url != *url)
            .cloned()
    }

    /// How many captured pages the batch is withdrawing as the declared copies of `carrier`.
    pub(super) fn withdrawn_copies(&self, carrier: &url::Url) -> u64 {
        let claims = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        claims.withdrawn_copies.get(carrier).copied().unwrap_or(0)
    }

    /// Counts one more captured page the batch withdraws as a declared copy of `carrier`.
    pub(super) fn record_withdrawn_copy(&self, carrier: &url::Url) {
        let mut claims = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *claims.withdrawn_copies.entry(carrier.clone()).or_default() += 1;
    }

    /// Releases `url`'s claim of `source_listing_id`; a claim another URL holds stays.
    pub(super) fn release(&self, source_listing_id: &str, url: &url::Url) {
        let mut claims = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if claims
            .claimants
            .get(source_listing_id)
            .is_some_and(|claimant| claimant.url == *url)
        {
            claims.claimants.remove(source_listing_id);
        }
    }

    fn claim_of(self: &Arc<Self>, source_listing_id: &str, url: &url::Url) -> IdentityClaim {
        IdentityClaim {
            claims: Arc::clone(self),
            source_listing_id: source_listing_id.to_owned(),
            url: url.clone(),
            kept: false,
        }
    }
}

impl Claims {
    /// The claimant other than `url` that `declarations` name and that captured a title, as a
    /// stored carrier must have: the lowest URL with fewer than
    /// [`MAX_DECLARED_COPIES_PER_CARRIER`] declared copies, else the lowest URL.
    fn declared_claimant(
        &self,
        url: &url::Url,
        declarations: &PageDeclarations,
    ) -> Option<(url::Url, PageDeclaration)> {
        if declarations.is_empty() {
            return None;
        }
        self.claimants
            .values()
            .filter(|claimant| claimant.url != *url && claimant.title.is_some())
            .filter_map(|claimant| {
                declarations
                    .declaration_naming(&claimant.url)
                    .map(|declaration| (&claimant.url, declaration))
            })
            .min_by_key(|(claimant_url, _)| {
                let saturated = self
                    .declared_copies
                    .get(*claimant_url)
                    .is_some_and(|copies| *copies >= MAX_DECLARED_COPIES_PER_CARRIER);
                (saturated, claimant_url.as_str())
            })
            .map(|(claimant_url, declaration)| (claimant_url.clone(), declaration))
    }
}

/// A claim a first scrape holds until its outcome is known: [`IdentityClaim::keep`] once its
/// capture is durable keeps it for the rest of the batch; dropped without that, on any other
/// outcome (a failed or stale write, an error before the capture was queued, a closed collector),
/// it is released.
pub(super) struct IdentityClaim {
    claims: Arc<ClaimedIdentities>,
    source_listing_id: String,
    url: url::Url,
    kept: bool,
}

impl IdentityClaim {
    /// Keeps the claim: the claimant's capture is durable.
    pub(super) fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for IdentityClaim {
    fn drop(&mut self) {
        if !self.kept {
            self.claims.release(&self.source_listing_id, &self.url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDENTITY: &str = "#2798";

    fn url(path: &str) -> url::Url {
        url::Url::parse(&format!("https://example.com{path}")).unwrap()
    }

    /// The head of a page served under `page`, canonical to `canonical` and naming `alternates`.
    fn head(page: &url::Url, canonical: &url::Url, alternates: &[&url::Url]) -> PageDeclarations {
        let alternates: String = alternates
            .iter()
            .map(|alternate| format!(r#"<link rel="alternate" hreflang="x" href="{alternate}">"#))
            .collect();
        PageDeclarations::of_page(
            page,
            &format!(
                r#"<html><head><link rel="canonical" href="{canonical}">{alternates}</head></html>"#
            ),
        )
    }

    #[test]
    fn should_refuse_a_first_scrape_whose_head_names_a_claimant_of_another_identity() {
        let claims = Arc::new(ClaimedIdentities::default());
        let german = url("/de/ouvrages/weihnachtskatalog/");
        let english = url("/en/ouvrages/christmas-catalogue/");
        let _claim = claims
            .claim(
                "33817",
                &german,
                Some("Weihnachtskatalog"),
                &head(&german, &german, &[&english]),
            )
            .unwrap();

        assert_eq!(
            claims
                .claim(
                    "33818",
                    &english,
                    None,
                    &head(&english, &english, &[&german])
                )
                .err(),
            Some(ClaimRefusal::DeclaredCopy {
                claimant_url: german,
                declaration: PageDeclaration::LanguageAlternate,
            })
        );
    }

    /// A head that names one product on every page must not retire every product of a batch:
    /// past the limit a page claims its own identity.
    #[test]
    fn should_claim_a_page_whose_declared_claimant_has_the_most_copies_it_takes() {
        let claims = Arc::new(ClaimedIdentities::default());
        let featured = url("/product/featured");
        let _claim = claims
            .claim(
                "1",
                &featured,
                Some("Featured"),
                &head(&featured, &featured, &[]),
            )
            .unwrap();
        let naming_featured = |index: u64| {
            let page = url(&format!("/product/{index}"));
            let declarations = head(&page, &featured, &[]);
            claims.claim(&format!("p{index}"), &page, None, &declarations)
        };

        for index in 0..MAX_DECLARED_COPIES_PER_CARRIER {
            assert!(
                matches!(
                    naming_featured(index).err(),
                    Some(ClaimRefusal::DeclaredCopy { .. })
                ),
                "copy {index} is refused"
            );
        }
        assert!(naming_featured(MAX_DECLARED_COPIES_PER_CARRIER).is_ok());
    }

    /// Past the limit a page names another claimant its head names, as a stored carrier past
    /// the limit gives way to the next page the head names.
    #[test]
    fn should_refuse_a_page_as_the_copy_of_a_named_claimant_that_is_not_saturated() {
        let claims = Arc::new(ClaimedIdentities::default());
        let featured = url("/product/featured");
        let other = url("/product/other");
        for (identity, page) in [("1", &featured), ("2", &other)] {
            claims
                .claim(identity, page, Some("Featured"), &head(page, page, &[]))
                .unwrap()
                .keep();
        }
        for index in 0..MAX_DECLARED_COPIES_PER_CARRIER {
            let page = url(&format!("/product/{index}"));
            assert!(
                claims
                    .claim(
                        &format!("p{index}"),
                        &page,
                        None,
                        &head(&page, &featured, &[])
                    )
                    .is_err()
            );
        }
        let english = url("/en/product/featured");

        assert_eq!(
            claims
                .claim("3", &english, None, &head(&english, &featured, &[&other]))
                .err(),
            Some(ClaimRefusal::DeclaredCopy {
                claimant_url: other,
                declaration: PageDeclaration::LanguageAlternate,
            })
        );
    }

    /// A claimant whose scrape found no title carries no listing the scheduler would keep its
    /// copies retired for, as a stored carrier without a captured title carries none: the page
    /// claims its own identity instead of being put back on every pass.
    #[test]
    fn should_claim_a_page_whose_head_names_only_a_claimant_without_a_title() {
        let claims = Arc::new(ClaimedIdentities::default());
        let german = url("/de/ouvrages/weihnachtskatalog/");
        let english = url("/en/ouvrages/christmas-catalogue/");
        let _claim = claims
            .claim("33817", &german, None, &head(&german, &german, &[&english]))
            .unwrap();

        assert!(
            claims
                .claim(
                    "33818",
                    &english,
                    Some("Christmas catalogue"),
                    &head(&english, &english, &[&german])
                )
                .is_ok()
        );
    }

    /// A shop that routes its products by a pager-shaped parameter gives each product its own
    /// URL that differs only there; a self-canonical names the page itself, never the product
    /// one parameter value away (#3261).
    #[test]
    fn should_claim_a_page_whose_head_names_only_itself_beside_a_claimant_one_parameter_away() {
        let claims = Arc::new(ClaimedIdentities::default());
        let first = url("/detail.php?pg=41");
        let second = url("/detail.php?pg=42");
        let _first = claims
            .claim("41", &first, Some("Bowl"), &head(&first, &first, &[]))
            .unwrap();

        assert!(
            claims
                .claim("42", &second, Some("Vase"), &head(&second, &second, &[]))
                .is_ok()
        );
    }

    #[test]
    fn should_answer_the_first_claimant_to_another_url() {
        let claims = Arc::new(ClaimedIdentities::default());
        let first = url("/product/223/table/");
        let second = url("/product/223/table-1/");

        let claim = claims
            .claim(
                IDENTITY,
                &first,
                Some("Table"),
                &PageDeclarations::default(),
            )
            .unwrap();
        let again = claims
            .claim(
                IDENTITY,
                &first,
                Some("Table"),
                &PageDeclarations::default(),
            )
            .unwrap();

        assert_eq!(
            claims
                .claim(IDENTITY, &second, None, &PageDeclarations::default())
                .err(),
            Some(ClaimRefusal::Claimed(Claimant {
                url: first,
                title: Some("Table".to_owned())
            }))
        );
        assert!(
            claims
                .claim(
                    "another identity",
                    &second,
                    None,
                    &PageDeclarations::default()
                )
                .is_ok()
        );
        claim.keep();
        again.keep();
    }

    /// The claimant's capture failed: a later spelling claims the identity itself instead of
    /// being retired as the duplicate of a URL that captured nothing.
    #[test]
    fn should_name_the_claimant_to_another_url_without_claiming() {
        let claims = Arc::new(ClaimedIdentities::default());
        let first = url("/product/223/table/");
        let captured = url("/product/9/dresser/");

        assert_eq!(claims.claimant(IDENTITY, &captured), None);
        let claim = claims
            .claim(
                IDENTITY,
                &first,
                Some("Table"),
                &PageDeclarations::default(),
            )
            .unwrap();

        assert_eq!(
            claims.claimant(IDENTITY, &captured),
            Some(Claimant {
                url: first.clone(),
                title: Some("Table".to_owned())
            })
        );
        assert_eq!(claims.claimant(IDENTITY, &first), None);
        assert_eq!(claims.claimant("another identity", &captured), None);
        drop(claim);
        assert_eq!(claims.claimant(IDENTITY, &captured), None);
    }

    #[test]
    fn should_release_a_claim_whose_capture_did_not_become_durable() {
        let claims = Arc::new(ClaimedIdentities::default());
        let first = url("/product/223/table/");
        let second = url("/product/223/table-1/");

        drop(
            claims
                .claim(IDENTITY, &first, None, &PageDeclarations::default())
                .unwrap(),
        );

        assert!(
            claims
                .claim(IDENTITY, &second, None, &PageDeclarations::default())
                .is_ok()
        );
    }

    #[test]
    fn should_keep_a_claim_whose_capture_is_durable() {
        let claims = Arc::new(ClaimedIdentities::default());
        let first = url("/product/223/table/");
        let second = url("/product/223/table-1/");

        claims
            .claim(IDENTITY, &first, None, &PageDeclarations::default())
            .unwrap()
            .keep();

        assert_eq!(
            claims
                .claim(IDENTITY, &second, None, &PageDeclarations::default())
                .err(),
            Some(ClaimRefusal::Claimed(Claimant {
                url: first,
                title: None
            }))
        );
    }

    #[test]
    fn should_not_release_a_claim_another_url_holds() {
        let claims = Arc::new(ClaimedIdentities::default());
        let first = url("/product/223/table/");
        let second = url("/product/223/table-1/");
        claims
            .claim(IDENTITY, &first, None, &PageDeclarations::default())
            .unwrap()
            .keep();

        claims.release(IDENTITY, &second);

        assert!(
            claims
                .claim(IDENTITY, &second, None, &PageDeclarations::default())
                .is_err()
        );
    }
}
