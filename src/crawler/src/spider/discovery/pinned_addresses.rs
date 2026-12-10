//! Pins a crawl's Spider clients to the addresses the destination policy checked for its host
//! (`docs/crawler/networking.md#destination-policy`).

use crate::network::policy::PublicTarget;
use spider::reqwest::ClientBuilder;
use spider::reqwest::dns::{Name, Resolve, Resolving};
use std::sync::Arc;

/// `builder` reaching `target`'s host, in either spelling, only at its checked addresses, and
/// no other host at all: a URL on another host or one Spider spells differently is refused
/// before any lookup instead of resolving through the system resolver unchecked.
pub(super) fn pinned_to(builder: ClientBuilder, target: &PublicTarget) -> ClientBuilder {
    builder
        .dns_resolver(Arc::new(PinnedAddressesOnly))
        .resolve_to_addrs(&target.host, &target.addresses)
        .resolve_to_addrs(&format!("{}.", target.host), &target.addresses)
}

/// The resolver of a pinned client: every name it is asked for is one the client is not pinned
/// to, since pinned names never reach it.
struct PinnedAddressesOnly;

impl Resolve for PinnedAddressesOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let name = name.as_str().to_owned();
        Box::pin(async move { Err(format!("{name} is not a host the client is pinned to").into()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spider::discovery::website_spider::SpiderClients;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A loopback shop that answers every request with 204 and returns its port.
    async fn spawn_loopback_shop() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = [0_u8; 1024];
                    let _ = socket.read(&mut request).await;
                    let _ = socket
                        .write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        port
    }

    #[tokio::test]
    async fn should_reach_only_the_pinned_addresses_whatever_the_hosts_spelling() {
        let port = spawn_loopback_shop().await;
        let target = PublicTarget {
            host: "pinned-shop.test".to_owned(),
            addresses: vec![format!("127.0.0.1:{port}").parse().unwrap()],
        };
        let clients = SpiderClients::build(Duration::from_secs(2), move |builder| {
            pinned_to(builder, &target)
        })
        .unwrap();

        for client in [clients.shop_body.clone(), clients.library().unwrap()] {
            for spelling in ["pinned-shop.test", "pinned-shop.test."] {
                let answer = client
                    .get(format!("http://{spelling}:{port}/"))
                    .send()
                    .await
                    .unwrap_or_else(|error| {
                        panic!("{spelling} must reach its pinned address: {error}")
                    });
                assert_eq!(answer.status().as_u16(), 204);
            }
            let unpinned = client.get(format!("http://localhost:{port}/")).send().await;
            assert!(
                unpinned.is_err_and(|error| error.is_connect()),
                "a host the client is not pinned to is never resolved"
            );
        }
    }
}
