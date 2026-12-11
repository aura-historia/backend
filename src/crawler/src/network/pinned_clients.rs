//! Shop clients kept across requests, so a shop's next page or image reuses the connection of the
//! last one instead of paying DNS, TCP and TLS set-up again.
//!
//! Every request still takes its host's checked addresses first, resolved anew once a resolution
//! is 30 seconds old ([`resolve_public_http_target`](super::policy::resolve_public_http_target));
//! a client is reused only for the same host and the same checked addresses, to which it is
//! pinned, so a pooled connection never reaches an address the current resolution did not admit.

use super::policy::{CrawlerClientError, PublicTarget, RequestTimeouts, shop_client_builder};
use super::politeness::evict_oldest;
use dashmap::DashMap;
use reqwest::dns::{Name, Resolve, Resolving};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use url::Url;

/// How long an idle connection is kept for the shop's next request. The scraper fetches a shop's
/// pages one after another, about a second apart, so a connection idle for longer belongs to a
/// batch that ended. It stays below the five seconds many servers keep an idle connection open,
/// so a request is seldom written onto a connection the shop is closing.
const IDLE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(4);

/// Idle connections kept per host: as many as a shop's busiest client opens at once, so the next
/// product's requests find every connection the last one opened. The scraper requests one page of
/// a shop at a time, but validates up to four of its images at once, and a review inspection of
/// the same shop may run beside them.
const IDLE_CONNECTIONS_PER_HOST: usize = 5;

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
    // A request names its host as its URL spells it, so the host's fully qualified spelling is
    // pinned too; any other name fails at the resolver instead of being resolved unchecked.
    let client = shop_client_builder(timeouts)?
        .pool_idle_timeout(IDLE_CONNECTION_TIMEOUT)
        .pool_max_idle_per_host(IDLE_CONNECTIONS_PER_HOST)
        .dns_resolver(Arc::new(PinnedAddressesOnly))
        .resolve_to_addrs(&target.host, &target.addresses)
        .resolve_to_addrs(&format!("{}.", target.host), &target.addresses)
        .build()
        .map_err(CrawlerClientError::Build)?;
    Ok(PooledClient {
        client,
        last_access: AtomicU64::new(0),
    })
}

/// The resolver of a pinned client: it refuses every name, so the client reaches only the
/// addresses it is pinned to.
struct PinnedAddressesOnly;

impl Resolve for PinnedAddressesOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let name = name.as_str().to_owned();
        Box::pin(async move { Err(format!("{name} is not a host the client is pinned to").into()) })
    }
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

    /// A loopback shop answering every request with 204, and its port.
    async fn spawn_loopback_shop() -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0_u8; 1024];
                let _ = socket.read(&mut request).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });
        port
    }

    /// A loopback shop that keeps its connections alive and answers every request with 204 after
    /// a short pause, so requests sent together each need a connection; its port and the
    /// connections it accepted.
    async fn spawn_keep_alive_shop() -> (u16, Arc<AtomicU64>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&accepted);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(async move {
                    let mut request = [0_u8; 1024];
                    while matches!(socket.read(&mut request).await, Ok(read) if read > 0) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        if socket
                            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });
        (port, accepted)
    }

    #[tokio::test]
    async fn should_keep_every_connection_a_products_images_opened_for_the_next_product() {
        let (port, accepted) = spawn_keep_alive_shop().await;
        let client = PinnedClients::default()
            .client(
                &target("pinned-shop.test", &[&format!("127.0.0.1:{port}")]),
                timeouts(2, 2),
            )
            .unwrap();
        let images_at_once = |client: PinnedClient| async move {
            let requests = (0..4).map(|image| {
                client
                    .get(
                        Url::parse(&format!("http://pinned-shop.test:{port}/{image}.jpg")).unwrap(),
                    )
                    .send()
            });
            for answer in futures::future::join_all(requests).await {
                assert_eq!(answer.unwrap().status(), reqwest::StatusCode::NO_CONTENT);
            }
        };

        images_at_once(client.clone()).await;
        images_at_once(client).await;

        assert_eq!(
            accepted.load(Ordering::Relaxed),
            4,
            "the second product's images reuse the four connections of the first"
        );
    }

    #[tokio::test]
    async fn should_reach_only_the_pinned_addresses_whatever_the_hosts_spelling() {
        let port = spawn_loopback_shop().await;
        let clients = PinnedClients::default();
        let client = clients
            .client(
                &target("pinned-shop.test", &[&format!("127.0.0.1:{port}")]),
                timeouts(2, 2),
            )
            .unwrap();

        for spelling in ["pinned-shop.test", "pinned-shop.test."] {
            let answer = client
                .get(Url::parse(&format!("http://{spelling}:{port}/")).unwrap())
                .send()
                .await
                .unwrap_or_else(|error| {
                    panic!("{spelling} must reach its pinned address: {error}")
                });
            assert_eq!(answer.status(), reqwest::StatusCode::NO_CONTENT);
        }
        let unpinned = client
            .get(Url::parse(&format!("http://localhost:{port}/")).unwrap())
            .send()
            .await;
        assert!(
            unpinned.is_err_and(|error| error.is_connect()),
            "a host the client is not pinned to is never resolved"
        );
    }
}
