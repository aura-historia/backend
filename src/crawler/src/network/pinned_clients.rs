//! Shop clients kept across requests, so a shop's next page or image reuses the connection of the
//! last one instead of paying DNS, TCP and TLS set-up again.
//!
//! Every request still resolves its host and checks each address first
//! ([`resolve_public_http_target`](super::policy::resolve_public_http_target)); a client is reused
//! only for the same host and the same checked addresses, to which it is pinned, so a pooled
//! connection never reaches an address the current resolution did not admit.

use super::policy::{CrawlerClientError, PublicTarget, RequestTimeouts, shop_client_builder};
use super::politeness::evict_oldest;
use dashmap::DashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use url::Url;

/// How long an idle connection is kept for the shop's next request. The scraper fetches a shop's
/// pages one after another, about a second apart, so a connection idle for longer belongs to a
/// batch that ended.
const IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle connections kept per host: the scraper requests one page of a shop at a time, and a review
/// inspection of the same shop may run beside it.
const IDLE_CONNECTIONS_PER_HOST: usize = 2;

/// A shop client pinned to a target's checked public addresses, which applies the request timeout
/// its caller asked for to every request it builds.
#[derive(Clone)]
pub struct PinnedClient {
    client: reqwest::Client,
    request_timeout: Duration,
}

impl PinnedClient {
    /// A client the caller built and checked itself, such as a test's loopback client.
    #[cfg(test)]
    pub(crate) fn unpooled(client: reqwest::Client, request_timeout: Duration) -> Self {
        Self {
            client,
            request_timeout,
        }
    }

    /// A `GET` of `url` bounded by the caller's request timeout.
    pub fn get(&self, url: Url) -> reqwest::RequestBuilder {
        self.client.get(url).timeout(self.request_timeout)
    }
}

struct PooledClient {
    client: reqwest::Client,
    last_access: AtomicU64,
}

#[derive(Default)]
struct PinnedClients {
    clients: DashMap<String, PooledClient>,
    access_counter: AtomicU64,
}

static PINNED_CLIENTS: LazyLock<PinnedClients> = LazyLock::new(PinnedClients::default);

/// The process's client for `target` and the connect timeout of `timeouts`, built on first use,
/// with `timeouts.request` applied to its requests.
pub(crate) fn pinned_client(
    target: &PublicTarget,
    timeouts: RequestTimeouts,
) -> Result<PinnedClient, CrawlerClientError> {
    PINNED_CLIENTS.client(target, timeouts)
}

impl PinnedClients {
    fn client(
        &self,
        target: &PublicTarget,
        timeouts: RequestTimeouts,
    ) -> Result<PinnedClient, CrawlerClientError> {
        let key = client_key(target, timeouts.connect);
        let access = self.access_counter.fetch_add(1, Ordering::Relaxed);
        if !self.clients.contains_key(&key) {
            evict_oldest(&self.clients, |pooled| &pooled.last_access);
        }
        let pooled = self
            .clients
            .entry(key)
            .or_try_insert_with(|| build_pinned_client(target, timeouts))?;
        pooled.last_access.store(access, Ordering::Relaxed);
        Ok(PinnedClient {
            client: pooled.client.clone(),
            request_timeout: timeouts.request,
        })
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.clients.len()
    }
}

fn build_pinned_client(
    target: &PublicTarget,
    timeouts: RequestTimeouts,
) -> Result<PooledClient, CrawlerClientError> {
    let client = shop_client_builder(timeouts)?
        .pool_idle_timeout(IDLE_CONNECTION_TIMEOUT)
        .pool_max_idle_per_host(IDLE_CONNECTIONS_PER_HOST)
        .resolve_to_addrs(&target.host, &target.addresses)
        .build()
        .map_err(CrawlerClientError::Build)?;
    Ok(PooledClient {
        client,
        last_access: AtomicU64::new(0),
    })
}

/// The host, the connect timeout and the checked addresses in a stable order: a client is shared
/// only by requests that would have built the same one.
fn client_key(target: &PublicTarget, connect_timeout: Duration) -> String {
    let mut addresses: Vec<String> = target.addresses.iter().map(ToString::to_string).collect();
    addresses.sort_unstable();
    addresses.dedup();
    format!(
        "{}|{}|{}",
        target.host,
        connect_timeout.as_millis(),
        addresses.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    fn target(host: &str, addresses: &[&str]) -> PublicTarget {
        PublicTarget {
            host: host.to_owned(),
            addresses: addresses
                .iter()
                .map(|address| address.parse::<SocketAddr>().unwrap())
                .collect(),
        }
    }

    fn timeouts(connect_secs: u64, request_secs: u64) -> RequestTimeouts {
        RequestTimeouts {
            connect: Duration::from_secs(connect_secs),
            request: Duration::from_secs(request_secs),
        }
    }

    #[test]
    fn should_share_one_client_per_host_addresses_and_connect_timeout() {
        let clients = PinnedClients::default();
        let shop = target("shop.example", &["93.184.215.14:443", "93.184.215.15:443"]);
        let same_addresses_reordered =
            target("shop.example", &["93.184.215.15:443", "93.184.215.14:443"]);

        clients.client(&shop, timeouts(15, 15)).unwrap();
        // Another request timeout is applied per request, so it shares the client.
        clients
            .client(&same_addresses_reordered, timeouts(15, 40))
            .unwrap();
        assert_eq!(clients.len(), 1);

        clients
            .client(
                &target("shop.example", &["93.184.215.99:443"]),
                timeouts(15, 15),
            )
            .unwrap();
        clients
            .client(
                &target("other.example", &["93.184.215.14:443"]),
                timeouts(15, 15),
            )
            .unwrap();
        clients.client(&shop, timeouts(8, 8)).unwrap();
        assert_eq!(
            clients.len(),
            4,
            "new addresses, another host or another connect timeout get a client of their own"
        );
    }

    #[test]
    fn should_apply_the_callers_request_timeout_to_each_request() {
        let clients = PinnedClients::default();
        let shop = target("shop.example", &["93.184.215.14:443"]);

        let request = clients
            .client(&shop, timeouts(15, 40))
            .unwrap()
            .get(Url::parse("https://shop.example/product").unwrap())
            .build()
            .unwrap();

        assert_eq!(request.timeout(), Some(&Duration::from_secs(40)));
    }
}
