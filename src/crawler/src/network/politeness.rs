//! Politeness groups: the hosts whose requests share one request budget and
//! one rate-limit backoff ([politeness groups](../../../../docs/crawler/networking.md#politeness-groups)).
//!
//! A group spaces request starts across all its hosts by its current spacing,
//! never below the group's minimum. A 429 anywhere in the group pauses every
//! host of the group for the answer's `Retry-After` and doubles the spacing;
//! each successful response eases the spacing back towards the minimum. One
//! [`PolitenessGroups`] is shared by every component of the process that
//! requests shop pages, so they all count against the same groups.
//!
//! A shop on its own domain shares a group with the other shops of a listed
//! shared edge once the crawler resolved its host, or its `www.` twin, to the
//! edge's addresses: every fresh resolution of a host records it
//! ([`observe_resolution`]); a request that reuses a recent one records nothing new.

use crate::network::policy::canonical_crawl_host;
use dashmap::DashMap;
use dashmap::mapref::one::RefMut;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time::Instant;

/// Multi-tenant shop platforms whose shops, each on its own subdomain, sit
/// behind one rate limit, with the minimum spacing between request starts the
/// whole platform gets.
const SHARED_RATE_LIMIT_PLATFORMS: &[(&str, Duration)] =
    &[("shopnetzwerk.com", Duration::from_millis(250))];

/// Shop platforms that serve their shops, on the shops' own domains, from one
/// shared edge that rate-limits them together, by the IPv4 network the edge
/// answers from, with the minimum spacing between request starts the whole
/// edge gets and the one each of its shops gets.
///
/// Shopify limits each shop like a leaky bucket of about 40 requests that
/// drains a little under one request a second: one shop's requests 500 ms
/// apart met a 429 after about 70 of them, a second apart after about 520.
/// Its shops are therefore requested at most every 1.5 seconds.
const SHARED_EDGE_PLATFORMS: &[SharedEdge] = &[SharedEdge {
    key: SHOPIFY,
    network: Ipv4Addr::new(23, 227, 38, 0),
    prefix_len: 24,
    min_spacing: DEFAULT_SHOPIFY_MIN_SPACING,
    min_shop_delay: Duration::from_millis(1_500),
}];

/// The politeness group of Shopify's shared edge.
pub(crate) const SHOPIFY: &str = "shopify";

/// The spacing between request starts every Shopify shop together gets unless
/// [`PolitenessSettings::shopify_min_spacing`] tunes it. Shopify also limits
/// its shops together: 429s reach several of its shops within the same seconds.
pub const DEFAULT_SHOPIFY_MIN_SPACING: Duration = Duration::from_millis(250);

/// The part of the politeness groups an operator tunes
/// (`docs/crawler/operations.md#throughput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolitenessSettings {
    /// The spacing between request starts every Shopify shop together never
    /// drops below.
    pub shopify_min_spacing: Duration,
}

impl Default for PolitenessSettings {
    fn default() -> Self {
        Self {
            shopify_min_spacing: DEFAULT_SHOPIFY_MIN_SPACING,
        }
    }
}

/// A shared edge: the politeness group of every host that resolves into its
/// network.
#[derive(Debug)]
struct SharedEdge {
    key: &'static str,
    network: Ipv4Addr,
    prefix_len: u32,
    min_spacing: Duration,
    min_shop_delay: Duration,
}

impl SharedEdge {
    fn serves(&self, address: IpAddr) -> bool {
        let IpAddr::V4(address) = address.to_canonical() else {
            return false;
        };
        let mask = u32::MAX.checked_shl(32 - self.prefix_len).unwrap_or(0);
        u32::from(address) & mask == u32::from(self.network) & mask
    }
}

/// The hosts whose latest resolution answered with a listed shared edge's
/// addresses, by host as resolved. Process-local, like the groups' state: a
/// host is placed in its edge's group from its first resolution in the process
/// on. A shop's bare and `www.` hosts are kept apart, as they often resolve
/// apart (a registrar's forwarding server for the bare host, the edge for
/// `www.`), and the shop is on the edge when either of them is.
#[derive(Default)]
struct EdgeHosts {
    hosts: DashMap<String, EdgeHost>,
    access_counter: AtomicU64,
}

struct EdgeHost {
    edge: &'static SharedEdge,
    last_access: AtomicU64,
}

impl EdgeHosts {
    /// Records where `host` resolved to: onto a listed edge when any of its
    /// `addresses` is the edge's, off every edge otherwise, so a shop that left
    /// the platform leaves its group with its next resolution.
    fn observe(&self, host: &str, addresses: &[SocketAddr]) {
        let host = resolved_host(host);
        let edge = SHARED_EDGE_PLATFORMS
            .iter()
            .find(|edge| addresses.iter().any(|address| edge.serves(address.ip())));
        let Some(edge) = edge else {
            self.hosts.remove(&host);
            return;
        };
        let access = self.access_counter.fetch_add(1, Ordering::Relaxed);
        if !self.hosts.contains_key(&host) {
            evict_oldest(&self.hosts, |entry| &entry.last_access);
        }
        self.hosts.insert(
            host,
            EdgeHost {
                edge,
                last_access: AtomicU64::new(access),
            },
        );
    }

    /// The edge `host` or its `www.` twin last resolved to.
    fn edge_of(&self, host: &str) -> Option<&'static SharedEdge> {
        let host = resolved_host(host);
        let twin = host
            .strip_prefix("www.")
            .map_or_else(|| format!("www.{host}"), str::to_owned);
        [host, twin]
            .iter()
            .find_map(|host| self.hosts.get(host).map(|entry| entry.edge))
    }
}

/// `host` as a resolution names it: lowercase, without a trailing dot.
fn resolved_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Where the process last resolved each host on a listed shared edge.
static EDGE_HOSTS: LazyLock<EdgeHosts> = LazyLock::new(EdgeHosts::default);

/// Records that `host` resolved to `addresses`, which places it in a listed
/// shared edge's politeness group, or takes it out of one, for every later
/// request of the process.
pub fn observe_resolution(host: &str, addresses: &[SocketAddr]) {
    EDGE_HOSTS.observe(host, addresses);
}

const MAX_ENTRIES: usize = 10_000;
/// The group pause after a 429 without a usable `Retry-After`.
const RATE_LIMIT_DEFAULT_PAUSE: Duration = Duration::from_secs(10);
/// The longest group pause a 429 sets. A longer `Retry-After` is left to the
/// answering ListingSource's scrape circuit; the rest of the group resumes
/// after this pause at the raised spacing.
pub const RATE_LIMIT_MAX_PAUSE: Duration = Duration::from_secs(60);
/// The group spacing a first 429 raises to.
const RATE_LIMIT_SPACING_STEP: Duration = Duration::from_secs(1);
const RATE_LIMIT_MAX_SPACING: Duration = Duration::from_secs(10);
/// The share of the raised spacing above the group minimum that each
/// successful response keeps.
const RATE_LIMIT_SPACING_RECOVERY: f64 = 0.95;
/// A raised spacing this close to the group minimum is back at the minimum.
const RATE_LIMIT_SPACING_SNAP: Duration = Duration::from_millis(10);

/// The hosts whose requests share one request budget and one rate-limit
/// backoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolitenessGroup {
    /// The platform domain for a shop on a listed shared platform, the edge's
    /// name for a host on a listed shared edge, otherwise the host's
    /// registrable domain, or the canonical host when it has none.
    pub key: String,
    /// The spacing between request starts the group never drops below, as
    /// listed; [`PolitenessGroups`] applies the tuned one for Shopify, so only
    /// it reads this.
    pub(crate) min_spacing: Duration,
    /// The spacing between one shop's request starts the group's platform
    /// needs, which a crawl of the shop never drops below.
    pub min_shop_delay: Duration,
    /// Whether the group is a listed shared platform or edge, whose shops are
    /// known to be rate-limited together.
    pub shared_platform: bool,
}

/// The politeness group of `host`: its shared platform when it is one of a
/// listed platform's subdomains, its shared edge when the process last resolved
/// it to a listed edge, otherwise its registrable domain.
pub fn politeness_group(host: &str) -> PolitenessGroup {
    group_with_edges(host, &EDGE_HOSTS)
}

fn group_with_edges(host: &str, edges: &EdgeHosts) -> PolitenessGroup {
    let edge = edges.edge_of(host);
    let host = canonical_crawl_host(host);
    if let Some((platform, min_spacing)) =
        SHARED_RATE_LIMIT_PLATFORMS.iter().find(|(platform, _)| {
            host.strip_suffix(platform)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
        })
    {
        return PolitenessGroup {
            key: (*platform).to_owned(),
            min_spacing: *min_spacing,
            min_shop_delay: Duration::ZERO,
            shared_platform: true,
        };
    }
    if let Some(edge) = edge {
        return PolitenessGroup {
            key: edge.key.to_owned(),
            min_spacing: edge.min_spacing,
            min_shop_delay: edge.min_shop_delay,
            shared_platform: true,
        };
    }
    PolitenessGroup {
        key: registrable_domain(&host).unwrap_or(host),
        min_spacing: Duration::ZERO,
        min_shop_delay: Duration::ZERO,
        shared_platform: false,
    }
}

/// Whether `host`'s platform limits each of its shops, so one stream of
/// requests at its shop delay is all a shop may get.
pub fn limits_each_shop(host: &str) -> bool {
    !politeness_group(host).min_shop_delay.is_zero()
}

/// The registrable domain of `host` (one label below its public suffix) by
/// the public suffix list. The list's private section counts, so the tenants
/// of a hosting platform listed there (`shop.github.io`) stay apart.
/// `None` for an IP address or a host that is itself a public suffix.
fn registrable_domain(host: &str) -> Option<String> {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return None;
    }
    psl::domain_str(host).map(str::to_owned)
}

/// How a 429 slowed its politeness group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitBackoff {
    /// How long every host of the group waits before its next request.
    pub pause: Duration,
    /// The group's spacing between request starts after the 429.
    pub spacing: Duration,
}

/// A politeness group's shared pacing across its hosts.
struct GroupGate {
    min_spacing: Duration,
    /// The spacing between request starts; at least `min_spacing`.
    spacing: Duration,
    paused_until: Option<Instant>,
    /// The latest reserved request start of any host in the group.
    last_request_start: Option<Instant>,
    last_access: AtomicU64,
}

impl GroupGate {
    fn new(min_spacing: Duration, access_counter: u64) -> Self {
        Self {
            min_spacing,
            spacing: min_spacing,
            paused_until: None,
            last_request_start: None,
            last_access: AtomicU64::new(access_counter),
        }
    }

    /// The earliest start the group admits: after its pause, and the spacing
    /// after its latest reserved start.
    fn earliest_start(&self) -> Option<Instant> {
        let spaced = self
            .last_request_start
            .filter(|_| !self.spacing.is_zero())
            .map(|previous| previous + self.spacing);
        spaced.max(self.paused_until)
    }

    fn rate_limited(&mut self, now: Instant, retry_after: Option<Duration>) -> RateLimitBackoff {
        let pause = retry_after
            .unwrap_or(RATE_LIMIT_DEFAULT_PAUSE)
            .min(RATE_LIMIT_MAX_PAUSE);
        self.paused_until = self.paused_until.max(Some(now + pause));
        self.spacing = (self.spacing * 2)
            .max(RATE_LIMIT_SPACING_STEP)
            .min(RATE_LIMIT_MAX_SPACING)
            .max(self.min_spacing);
        RateLimitBackoff {
            pause,
            spacing: self.spacing,
        }
    }

    fn responded(&mut self) {
        let raised = self.spacing.saturating_sub(self.min_spacing);
        let kept = raised.mul_f64(RATE_LIMIT_SPACING_RECOVERY);
        self.spacing = if kept < RATE_LIMIT_SPACING_SNAP {
            self.min_spacing
        } else {
            self.min_spacing + kept
        };
    }
}

/// A latest start a reservation took over, with the one it replaced.
pub(crate) struct StartSlot {
    key: String,
    start: Instant,
    previous: Option<Instant>,
}

impl StartSlot {
    /// Takes over `latest` when `start` is later than it.
    pub(crate) fn book(key: &str, latest: &mut Option<Instant>, start: Instant) -> Option<Self> {
        let previous = *latest;
        previous.is_none_or(|previous| start > previous).then(|| {
            *latest = Some(start);
            Self {
                key: key.to_owned(),
                start,
                previous,
            }
        })
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Hands the start back, unless a later reservation already queued behind it.
    pub(crate) fn release(&self, latest: &mut Option<Instant>) {
        if *latest == Some(self.start) {
            *latest = self.previous;
        }
    }
}

/// A request start reserved in a politeness group. Waiting until
/// [`GroupStart::start`] and then calling [`GroupStart::claim`] uses it;
/// dropping it unclaimed hands it back.
#[must_use]
pub struct GroupStart<'a> {
    groups: &'a PolitenessGroups,
    start: Instant,
    slot: Option<StartSlot>,
}

impl GroupStart<'_> {
    /// When the request may start.
    pub fn start(&self) -> Instant {
        self.start
    }

    /// Marks the start as used: the request is being sent.
    pub fn claim(mut self) {
        self.slot = None;
    }
}

impl Drop for GroupStart<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take()
            && let Some(mut gate) = self.groups.gates.get_mut(slot.key())
        {
            slot.release(&mut gate.last_request_start);
        }
    }
}

/// The process's politeness groups, shared by every component that requests
/// shop pages.
#[derive(Default)]
pub struct PolitenessGroups {
    gates: DashMap<String, GroupGate>,
    access_counter: AtomicU64,
    settings: PolitenessSettings,
}

impl PolitenessGroups {
    /// The groups of a process, with the spacing `settings` tune.
    pub fn new(settings: PolitenessSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    /// The spacing between request starts `group` never drops below: the
    /// tuned one for Shopify, the listed one for every other group.
    fn min_spacing(&self, group: &PolitenessGroup) -> Duration {
        if group.key == SHOPIFY {
            self.settings.shopify_min_spacing
        } else {
            group.min_spacing
        }
    }

    /// Reserves the next request start of `host`'s group, no earlier than
    /// `not_before`.
    pub fn reserve_start(&self, host: &str, not_before: Instant) -> GroupStart<'_> {
        let Some(mut gate) = self.gate(host) else {
            return GroupStart {
                groups: self,
                start: not_before,
                slot: None,
            };
        };
        let start = gate
            .earliest_start()
            .map_or(not_before, |earliest| earliest.max(not_before));
        let key = gate.key().clone();
        let slot = StartSlot::book(&key, &mut gate.last_request_start, start);
        GroupStart {
            groups: self,
            start,
            slot,
        }
    }

    /// Records a successful response from `host`: one step of its group's
    /// recovery from a rate limit.
    pub fn record_response(&self, host: &str) {
        if let Some(mut gate) = self.gate(host) {
            gate.responded();
        }
    }

    /// Records a 429 from `host`: its whole group pauses for the answer's
    /// `Retry-After` (bounded) and spaces its requests further apart.
    pub fn record_rate_limit(
        &self,
        host: &str,
        retry_after: Option<Duration>,
    ) -> Option<RateLimitBackoff> {
        let now = Instant::now();
        self.gate(host)
            .map(|mut gate| gate.rate_limited(now, retry_after))
    }

    /// The gate of `host`'s group, created on first use and marked as accessed.
    fn gate(&self, host: &str) -> Option<RefMut<'_, String, GroupGate>> {
        let group = politeness_group(host);
        let min_spacing = self.min_spacing(&group);
        let key = group.key;
        if key.is_empty() {
            return None;
        }
        let access_counter = self.access_counter.fetch_add(1, Ordering::Relaxed);
        if !self.gates.contains_key(&key) {
            evict_oldest(&self.gates, |gate| &gate.last_access);
        }
        let gate = self
            .gates
            .entry(key)
            .or_insert_with(|| GroupGate::new(min_spacing, access_counter));
        gate.last_access.store(access_counter, Ordering::Relaxed);
        Some(gate)
    }

    /// The current spacing between request starts of `host`'s group.
    pub fn spacing(&self, host: &str) -> Duration {
        let group = politeness_group(host);
        self.gates
            .get(&group.key)
            .map_or_else(|| self.min_spacing(&group), |gate| gate.spacing)
    }

    /// The spacing between one crawl's request starts on `host`: its group's
    /// current spacing, and at least the delay one shop of its platform needs.
    pub fn shop_spacing(&self, host: &str) -> Duration {
        self.spacing(host)
            .max(politeness_group(host).min_shop_delay)
    }

    /// Waits for `host`'s group to admit one request start and takes it.
    /// Returns the time waited.
    pub async fn wait_for_turn(&self, host: &str) -> Duration {
        let now = Instant::now();
        let start = self.reserve_start(host, now);
        tokio::time::sleep_until(start.start()).await;
        start.claim();
        Instant::now().saturating_duration_since(now)
    }
}

/// Removes the least recently accessed entry once the map is full.
pub(crate) fn evict_oldest<V>(map: &DashMap<String, V>, last_access: impl Fn(&V) -> &AtomicU64) {
    if map.len() < MAX_ENTRIES {
        return;
    }

    let mut oldest_key: Option<String> = None;
    let mut oldest_access = u64::MAX;
    for entry in map.iter() {
        let access = last_access(entry.value()).load(Ordering::Relaxed);
        if access < oldest_access {
            oldest_access = access;
            oldest_key = Some(entry.key().clone());
        }
    }

    if let Some(key) = oldest_key {
        map.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_group_shared_platform_shops_under_the_platform_domain() {
        let shop = politeness_group("Paulvankuik.Shopnetzwerk.com.");
        let other_shop = politeness_group("www.antiquariat-zorn.shopnetzwerk.com");

        assert_eq!(shop.key, "shopnetzwerk.com");
        assert_eq!(other_shop, shop);
        assert!(shop.min_spacing > Duration::ZERO);
        assert!(shop.shared_platform);
        assert!(!politeness_group("catalog.example.com").shared_platform);
    }

    #[test]
    fn should_keep_unrelated_hosts_in_their_own_group() {
        let lookalike = politeness_group("notshopnetzwerk.com");

        assert_eq!(lookalike.key, "notshopnetzwerk.com");
        assert_eq!(lookalike.min_spacing, Duration::ZERO);
        assert_eq!(politeness_group("www.example.com").key, "example.com");
        assert_ne!(
            politeness_group("antiques.example.co.uk").key,
            politeness_group("antiques.example2.co.uk").key
        );
    }

    #[test]
    fn should_group_hosts_by_registrable_domain_when_no_platform_is_listed() {
        assert_eq!(politeness_group("catalog.example.com").key, "example.com");
        assert_eq!(
            politeness_group("shop.antiques.co.uk").key,
            "antiques.co.uk"
        );
        assert_eq!(
            politeness_group("Catalog.Example.CO.UK.").min_spacing,
            Duration::ZERO
        );
    }

    #[test]
    fn should_keep_tenants_of_a_listed_hosting_suffix_apart() {
        assert_ne!(
            politeness_group("a.github.io").key,
            politeness_group("b.github.io").key
        );
    }

    #[test]
    fn should_keep_hosts_without_a_registrable_domain_as_they_are() {
        assert_eq!(politeness_group("127.0.0.1").key, "127.0.0.1");
        assert_eq!(politeness_group("localhost").key, "localhost");
        assert_eq!(politeness_group("co.uk").key, "co.uk");
    }

    fn wait(groups: &PolitenessGroups, host: &str) -> Duration {
        let now = Instant::now();
        let start = groups.reserve_start(host, now);
        let wait = start.start() - now;
        start.claim();
        wait
    }

    #[tokio::test(start_paused = true)]
    async fn should_space_request_starts_across_shops_when_they_share_a_platform() {
        let groups = PolitenessGroups::default();
        let min_spacing = politeness_group("a.shopnetzwerk.com").min_spacing;

        let first = wait(&groups, "a.shopnetzwerk.com");
        let second = wait(&groups, "b.shopnetzwerk.com");
        let unrelated = wait(&groups, "example.com");

        assert_eq!(first, Duration::ZERO);
        assert_eq!(second, min_spacing);
        assert_eq!(unrelated, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn should_pause_the_whole_group_when_one_shop_answers_429() {
        let groups = PolitenessGroups::default();

        let backoff = groups
            .record_rate_limit("a.shopnetzwerk.com", Some(Duration::from_secs(8)))
            .unwrap();
        let other_shop = wait(&groups, "b.shopnetzwerk.com");
        let following_shop = wait(&groups, "c.shopnetzwerk.com");
        let unrelated = wait(&groups, "example.com");

        assert_eq!(backoff.pause, Duration::from_secs(8));
        assert_eq!(backoff.spacing, RATE_LIMIT_SPACING_STEP);
        assert_eq!(other_shop, Duration::from_secs(8));
        assert_eq!(
            following_shop,
            Duration::from_secs(8) + RATE_LIMIT_SPACING_STEP
        );
        assert_eq!(unrelated, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn should_bound_the_group_pause_when_retry_after_is_long() {
        let groups = PolitenessGroups::default();

        let backoff = groups
            .record_rate_limit("a.shopnetzwerk.com", Some(Duration::from_secs(600)))
            .unwrap();

        assert_eq!(backoff.pause, RATE_LIMIT_MAX_PAUSE);
        assert_eq!(wait(&groups, "b.shopnetzwerk.com"), RATE_LIMIT_MAX_PAUSE);
    }

    #[tokio::test(start_paused = true)]
    async fn should_raise_the_spacing_on_repeated_429s_and_recover_it_on_responses() {
        let groups = PolitenessGroups::default();
        let group = politeness_group("a.shopnetzwerk.com");

        groups.record_rate_limit("a.shopnetzwerk.com", None);
        let raised = groups
            .record_rate_limit("b.shopnetzwerk.com", None)
            .unwrap()
            .spacing;
        for _ in 0..200 {
            groups.record_response("c.shopnetzwerk.com");
        }

        assert_eq!(raised, RATE_LIMIT_SPACING_STEP * 2);
        assert_eq!(groups.spacing("a.shopnetzwerk.com"), group.min_spacing);
    }

    #[tokio::test(start_paused = true)]
    async fn should_wait_for_the_group_pause_before_taking_a_turn() {
        let groups = PolitenessGroups::default();

        groups.record_rate_limit("a.shopnetzwerk.com", Some(Duration::from_secs(8)));
        let waited = groups.wait_for_turn("b.shopnetzwerk.com").await;

        assert_eq!(waited, Duration::from_secs(8));
        assert_eq!(
            groups.spacing("b.shopnetzwerk.com"),
            RATE_LIMIT_SPACING_STEP
        );
        assert_eq!(groups.spacing("example.com"), Duration::ZERO);
    }

    fn at(address: [u8; 4]) -> SocketAddr {
        SocketAddr::from((address, 443))
    }

    #[test]
    fn should_group_the_hosts_that_resolve_to_a_shared_edge_whatever_their_domain() {
        let edges = EdgeHosts::default();
        edges.observe("www.antik-shop.example", &[at([23, 227, 38, 65])]);
        edges.observe("Kunsthandel.example.", &[at([23, 227, 38, 74])]);
        edges.observe(
            "dual.example",
            &[at([203, 0, 113, 9]), at([23, 227, 38, 1])],
        );
        edges.observe("next-door.example", &[at([23, 227, 39, 65])]);

        let shop = group_with_edges("www.antik-shop.example", &edges);
        let other_shop = group_with_edges("kunsthandel.example", &edges);

        assert_eq!(shop.key, "shopify");
        assert!(shop.shared_platform);
        assert_eq!(shop.min_spacing, Duration::from_millis(250));
        assert_eq!(shop.min_shop_delay, Duration::from_millis(1_500));
        assert_eq!(other_shop, shop);
        assert_eq!(group_with_edges("dual.example", &edges), shop);
        assert_eq!(
            group_with_edges("next-door.example", &edges).key,
            "next-door.example"
        );
        assert_eq!(
            group_with_edges("antik-shop.example", &edges),
            shop,
            "the bare host is the www host's twin"
        );
        assert_eq!(
            group_with_edges("blog.antik-shop.example", &edges).key,
            "antik-shop.example",
            "only the host that resolved to the edge is placed on it"
        );
        assert!(!group_with_edges("unresolved.example", &edges).shared_platform);
    }

    #[test]
    fn should_take_a_host_off_its_edge_when_it_resolves_elsewhere() {
        let edges = EdgeHosts::default();
        edges.observe("moved.example", &[at([23, 227, 38, 65])]);

        edges.observe("moved.example", &[at([198, 51, 100, 7])]);

        assert_eq!(
            group_with_edges("moved.example", &edges).key,
            "moved.example"
        );
    }

    /// A registrar's forwarding server answers for the bare host while `www.` points at the edge:
    /// resolving the bare host must not take the shop off the edge it reaches through `www.`.
    #[test]
    fn should_keep_a_shop_on_its_edge_when_only_its_www_twin_resolves_there() {
        let edges = EdgeHosts::default();
        edges.observe("www.forwarded.example", &[at([23, 227, 38, 74])]);

        edges.observe("forwarded.example", &[at([198, 51, 100, 7])]);

        assert_eq!(
            group_with_edges("www.forwarded.example", &edges).key,
            "shopify"
        );
        assert_eq!(group_with_edges("forwarded.example", &edges).key, "shopify");
    }

    #[test]
    fn should_space_a_shop_on_an_edge_by_its_shop_delay_unless_the_group_is_slower() {
        let groups = PolitenessGroups::default();
        observe_resolution("shop-spacing-a.example", &[at([23, 227, 38, 65])]);
        observe_resolution("shop-spacing-b.example", &[at([23, 227, 38, 74])]);

        let on_edge = groups.shop_spacing("shop-spacing-a.example");
        for _ in 0..2 {
            groups.record_rate_limit("shop-spacing-a.example", Some(Duration::from_secs(1)));
        }
        let after_429 = groups.shop_spacing("shop-spacing-b.example");

        assert_eq!(on_edge, Duration::from_millis(1_500));
        assert!(after_429 > Duration::from_millis(1_500), "{after_429:?}");
        assert_eq!(
            groups.shop_spacing("own-domain-shop.example"),
            Duration::ZERO
        );
    }

    #[test]
    fn should_keep_a_listed_platform_shop_in_its_platform_on_an_edge() {
        let edges = EdgeHosts::default();
        edges.observe("a.shopnetzwerk.com", &[at([23, 227, 38, 65])]);

        assert_eq!(
            group_with_edges("a.shopnetzwerk.com", &edges).key,
            "shopnetzwerk.com"
        );
    }

    #[test]
    fn should_recognise_an_edge_address_only_in_its_network() {
        let edge = &SHARED_EDGE_PLATFORMS[0];

        assert!(edge.serves(IpAddr::from([23, 227, 38, 0])));
        assert!(edge.serves(IpAddr::from([23, 227, 38, 255])));
        assert!(edge.serves("::ffff:23.227.38.65".parse().unwrap()));
        assert!(!edge.serves(IpAddr::from([23, 227, 37, 255])));
        assert!(!edge.serves(IpAddr::from([23, 227, 39, 0])));
        assert!(!edge.serves("2620:127:f00f:e::".parse().unwrap()));
    }

    #[tokio::test(start_paused = true)]
    async fn should_space_shopify_shops_by_the_tuned_spacing_and_other_groups_as_listed() {
        let tuned = Duration::from_millis(125);
        let groups = PolitenessGroups::new(PolitenessSettings {
            shopify_min_spacing: tuned,
        });
        observe_resolution("tuned-a.example", &[at([23, 227, 38, 65])]);
        observe_resolution("tuned-b.example", &[at([23, 227, 38, 74])]);

        assert_eq!(groups.spacing("tuned-a.example"), tuned);
        assert_eq!(wait(&groups, "tuned-a.example"), Duration::ZERO);
        assert_eq!(wait(&groups, "tuned-b.example"), tuned);
        assert_eq!(
            groups.spacing("a.shopnetzwerk.com"),
            politeness_group("a.shopnetzwerk.com").min_spacing
        );
        assert_eq!(
            PolitenessGroups::default().spacing("tuned-a.example"),
            DEFAULT_SHOPIFY_MIN_SPACING
        );
    }

    /// The process's groups place a host by its last resolution, so two shops of one edge on
    /// unrelated domains wait for each other's 429.
    #[tokio::test(start_paused = true)]
    async fn should_pause_every_shop_of_an_edge_when_one_answers_429() {
        let groups = PolitenessGroups::default();
        observe_resolution("pause-test-a.example", &[at([23, 227, 38, 65])]);
        observe_resolution("pause-test-b.example", &[at([23, 227, 38, 74])]);

        groups.record_rate_limit("pause-test-a.example", Some(Duration::from_secs(8)));

        assert_eq!(
            wait(&groups, "pause-test-b.example"),
            Duration::from_secs(8)
        );
        assert_eq!(wait(&groups, "pause-test-c.example"), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_an_unclaimed_group_start_hands_it_back() {
        let groups = PolitenessGroups::default();
        let min_spacing = politeness_group("a.shopnetzwerk.com").min_spacing;

        wait(&groups, "a.shopnetzwerk.com");
        drop(groups.reserve_start("b.shopnetzwerk.com", Instant::now()));

        assert_eq!(wait(&groups, "c.shopnetzwerk.com"), min_spacing);
    }
}
