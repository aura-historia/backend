//! Disposable email domains: throwaway mailboxes that expire or that anyone can read. No account
//! may be registered with one. The list is the community-maintained
//! [disposable-email-domains](https://github.com/disposable-email-domains/disposable-email-domains)
//! list (CC0), vendored verbatim, with Aura's own additions and exemptions;
//! `docs/infra.md#disposable-email-domains` owns their upkeep.

use serde_email::Email;
use std::{collections::HashSet, sync::LazyLock};

const UPSTREAM: &str = include_str!("../disposable-email-domains/upstream.txt");
const ADDED: &str = include_str!("../disposable-email-domains/added.txt");
const EXEMPTED: &str = include_str!("../disposable-email-domains/exempted.txt");

static DISPOSABLE_DOMAINS: LazyLock<DisposableDomains> =
    LazyLock::new(|| DisposableDomains::new(UPSTREAM, ADDED, EXEMPTED));

/// Whether `email`, an address in account form, is at a disposable email domain or one of its
/// subdomains. The domain matches in any letter case.
pub fn is_disposable(email: &Email) -> bool {
    DISPOSABLE_DOMAINS.cover(email)
}

struct DisposableDomains(HashSet<&'static str>);

impl DisposableDomains {
    /// An exemption removes exactly the upstream entry it names.
    fn new(upstream: &'static str, added: &'static str, exempted: &'static str) -> Self {
        let exempted: HashSet<_> = entries(exempted).collect();
        Self(
            entries(upstream)
                .chain(entries(added))
                .filter(|domain| !exempted.contains(domain))
                .collect(),
        )
    }

    fn cover(&self, email: &Email) -> bool {
        // A valid address always has a domain; refuse rather than pass one that does not.
        let Some((_, domain)) = email.as_str().rsplit_once('@') else {
            return true;
        };
        let domain = domain.to_ascii_lowercase();
        let mut candidate = domain.as_str();
        loop {
            if self.0.contains(candidate) {
                return true;
            }
            let Some((_, parent)) = candidate.split_once('.') else {
                return false;
            };
            candidate = parent;
        }
    }
}

/// The domains of a list file: one per line, blank lines and `#` comments ignored.
fn entries(list: &'static str) -> impl Iterator<Item = &'static str> {
    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

#[cfg(test)]
mod tests {
    use super::{ADDED, DisposableDomains, EXEMPTED, UPSTREAM, entries, is_disposable};
    use serde_email::Email;
    use std::collections::HashSet;

    fn email(value: &str) -> Email {
        Email::try_from(value).unwrap()
    }

    #[test]
    fn should_refuse_a_listed_domain_and_its_subdomains_in_any_case() {
        for address in [
            "test@byom.de",
            "test@mail.byom.de",
            "Test@BYOM.De",
            "jane@mailinator.com",
        ] {
            assert!(is_disposable(&email(address)), "{address}");
        }
    }

    #[test]
    fn should_accept_a_domain_that_only_ends_like_a_listed_one() {
        for address in ["jane@notbyom.de", "jane@de.byom", "jane@example.test"] {
            assert!(!is_disposable(&email(address)), "{address}");
        }
    }

    /// Guards each refresh of the upstream list against refusing a mailbox provider real
    /// customers use; exempt such an entry instead.
    #[test]
    fn should_accept_common_mailbox_providers() {
        for domain in [
            "aol.com",
            "arcor.de",
            "bluewin.ch",
            "fastmail.com",
            "freenet.de",
            "gmail.com",
            "gmx.at",
            "gmx.ch",
            "gmx.de",
            "gmx.net",
            "googlemail.com",
            "hotmail.com",
            "icloud.com",
            "live.com",
            "mail.de",
            "mailbox.org",
            "me.com",
            "online.de",
            "outlook.com",
            "outlook.de",
            "posteo.de",
            "proton.me",
            "protonmail.com",
            "t-online.de",
            "tutanota.com",
            "web.de",
            "yahoo.com",
            "yahoo.de",
            "zoho.com",
        ] {
            assert!(
                !is_disposable(&email(&format!("jane@{domain}"))),
                "{domain}"
            );
        }
    }

    #[test]
    fn should_add_local_domains_and_exempt_upstream_entries() {
        let domains = DisposableDomains::new(
            "listed.example\nfalse-positive.example\n",
            "# Aura's additions\n\nadded.example\n",
            "# Aura's exemptions\nfalse-positive.example\n",
        );

        for (address, disposable) in [
            ("jane@listed.example", true),
            ("jane@added.example", true),
            ("jane@sub.added.example", true),
            ("jane@false-positive.example", false),
            ("jane@unlisted.example", false),
        ] {
            assert_eq!(disposable, domains.cover(&email(address)), "{address}");
        }
    }

    #[test]
    fn should_list_each_domain_once_in_lowercase_ascii() {
        for (file, list) in [
            ("upstream.txt", UPSTREAM),
            ("added.txt", ADDED),
            ("exempted.txt", EXEMPTED),
        ] {
            let mut seen = HashSet::new();
            for domain in entries(list) {
                assert!(is_lowercase_domain(domain), "{file}: {domain:?}");
                assert!(seen.insert(domain), "{file}: {domain} listed twice");
            }
        }
    }

    /// An addition upstream already covers, or an exemption of an entry upstream no longer
    /// lists, is stale after a refresh: remove it.
    #[test]
    fn should_keep_additions_and_exemptions_current_with_upstream() {
        let upstream = DisposableDomains::new(UPSTREAM, "", "");
        for domain in entries(ADDED) {
            assert!(
                !upstream.cover(&email(&format!("jane@{domain}"))),
                "added.txt: upstream already lists {domain}"
            );
        }
        let upstream: HashSet<_> = entries(UPSTREAM).collect();
        for domain in entries(EXEMPTED) {
            assert!(
                upstream.contains(domain),
                "exempted.txt: upstream no longer lists {domain}"
            );
        }
    }

    fn is_lowercase_domain(domain: &str) -> bool {
        let labels: Vec<_> = domain.split('.').collect();
        labels.len() >= 2
            && labels.iter().all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            })
    }
}
