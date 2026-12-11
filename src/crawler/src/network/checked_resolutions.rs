//! The public addresses a host resolved to, kept briefly once checked, so a shop's next page and
//! the images of its products do not resolve its host again for every request
//! (`docs/crawler/networking.md#destination-policy`).
//!
//! Only a resolution that passed the public-address check is kept, so a reused one never names
//! an address a fresh check would refuse: a host that later resolves elsewhere is reached at the
//! checked addresses until the entry expires.

use dashmap::DashMap;
use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// How long a checked resolution is reused: shorter than the time most shops' DNS answers live,
/// so a host that moves is followed about as soon as a resolver's cache would follow it.
const REUSE_FOR: Duration = Duration::from_secs(30);

/// Hosts kept at most; once full, expired entries are dropped, and every entry when none expired.
const MAX_HOSTS: usize = 10_000;

struct CheckedResolution {
    checked_at: Instant,
    addresses: Vec<SocketAddr>,
}

#[derive(Default)]
pub(super) struct CheckedResolutions {
    by_host: DashMap<(String, u16), CheckedResolution>,
}

static CHECKED_RESOLUTIONS: LazyLock<CheckedResolutions> =
    LazyLock::new(CheckedResolutions::default);

/// The process's checked resolutions.
pub(super) fn checked_resolutions() -> &'static CheckedResolutions {
    &CHECKED_RESOLUTIONS
}

impl CheckedResolutions {
    /// The addresses `host` and `port` were checked to resolve to within the last
    /// [`REUSE_FOR`], at `now`.
    pub(super) fn reusable(&self, host: &str, port: u16, now: Instant) -> Option<Vec<SocketAddr>> {
        let key = (host.to_owned(), port);
        let entry = self.by_host.get(&key)?;
        if now.saturating_duration_since(entry.checked_at) < REUSE_FOR {
            return Some(entry.addresses.clone());
        }
        drop(entry);
        self.by_host.remove_if(&key, |_, entry| {
            now.saturating_duration_since(entry.checked_at) >= REUSE_FOR
        });
        None
    }

    /// Keeps `addresses`, which passed the public-address check at `now`, for `host` and `port`.
    pub(super) fn remember(&self, host: &str, port: u16, addresses: &[SocketAddr], now: Instant) {
        if self.by_host.len() >= MAX_HOSTS {
            self.by_host
                .retain(|_, entry| now.saturating_duration_since(entry.checked_at) < REUSE_FOR);
            if self.by_host.len() >= MAX_HOSTS {
                self.by_host.clear();
            }
        }
        self.by_host.insert(
            (host.to_owned(), port),
            CheckedResolution {
                checked_at: now,
                addresses: addresses.to_vec(),
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.by_host.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(spelled: &[&str]) -> Vec<SocketAddr> {
        spelled
            .iter()
            .map(|address| address.parse().unwrap())
            .collect()
    }

    #[test]
    fn should_reuse_a_checked_resolution_of_the_same_host_and_port_until_it_expires() {
        let resolutions = CheckedResolutions::default();
        let checked_at = Instant::now();
        let shop = addresses(&["93.184.215.14:443"]);
        resolutions.remember("shop.example", 443, &shop, checked_at);

        assert_eq!(
            resolutions.reusable("shop.example", 443, checked_at + REUSE_FOR / 2),
            Some(shop)
        );
        assert_eq!(resolutions.reusable("shop.example", 80, checked_at), None);
        assert_eq!(resolutions.reusable("other.example", 443, checked_at), None);
        assert_eq!(
            resolutions.reusable("shop.example", 443, checked_at + REUSE_FOR),
            None,
            "an expired resolution is resolved again"
        );
        assert_eq!(resolutions.len(), 0, "and dropped");
    }

    #[test]
    fn should_stay_bounded_when_every_kept_host_is_fresh() {
        let resolutions = CheckedResolutions::default();
        let now = Instant::now();
        let shop = addresses(&["93.184.215.14:443"]);
        for host in 0..MAX_HOSTS {
            resolutions.remember(&format!("shop{host}.example"), 443, &shop, now);
        }

        resolutions.remember("one-more.example", 443, &shop, now);

        assert_eq!(resolutions.len(), 1);
        assert!(resolutions.reusable("one-more.example", 443, now).is_some());
    }
}
