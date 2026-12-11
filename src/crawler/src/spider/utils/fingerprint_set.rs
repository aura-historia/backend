use std::collections::HashSet;
use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::LazyLock;

/// The keys every fingerprint of the process is taken with, chosen at random so a shop cannot
/// pick URLs whose fingerprints collide.
static FINGERPRINT_KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// The 64-bit fingerprint a crawl holds `value` by instead of `value` itself: equal values, as
/// their [`Hash`] defines equality, give equal fingerprints.
pub fn fingerprint<T: Hash + ?Sized>(value: &T) -> u64 {
    FINGERPRINT_KEYS.hash_one(value)
}

/// A set of the URLs a crawl met, each held as a 64-bit fingerprint instead of the URL: a crawl
/// of a large shop meets hundreds of thousands of pages, and these sets only answer whether one
/// was met and how many were. Two URLs share a fingerprint with a chance of about one in 10^7
/// for a crawl of a million pages, and then count once.
#[derive(Debug, Default)]
pub struct FingerprintSet(HashSet<u64>);

impl FingerprintSet {
    /// Adds `entry`; whether it was not in the set before.
    pub fn insert(&mut self, entry: &str) -> bool {
        self.0.insert(fingerprint(entry))
    }

    pub fn contains(&self, entry: &str) -> bool {
        self.0.contains(&fingerprint(entry))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many of this set's entries `other` does not hold.
    pub fn count_missing_from(&self, other: &Self) -> usize {
        self.0.difference(&other.0).count()
    }
}

impl<E: AsRef<str>> FromIterator<E> for FingerprintSet {
    fn from_iter<I: IntoIterator<Item = E>>(entries: I) -> Self {
        let mut set = Self::default();
        for entry in entries {
            set.insert(entry.as_ref());
        }
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_hold_each_entry_once_and_count_what_another_set_lacks() {
        let mut stored: FingerprintSet = ["https://shop.example/p/1", "https://shop.example/p/2"]
            .into_iter()
            .collect();
        let listed: FingerprintSet = ["https://shop.example/p/2"].into_iter().collect();

        assert!(!stored.insert("https://shop.example/p/1"));
        assert!(stored.insert("https://shop.example/p/3"));
        assert!(stored.contains("https://shop.example/p/3"));
        assert!(!listed.contains("https://shop.example/p/3"));
        assert_eq!(stored.len(), 3);
        assert_eq!(stored.count_missing_from(&listed), 2);
    }
}
