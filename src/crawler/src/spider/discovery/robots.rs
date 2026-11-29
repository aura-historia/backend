//! robots.txt for a Spider crawl, through the crawler's shared RFC 9309
//! rules. The Spider library's own robots handling stays off: its regex mode
//! ignores the group naming the crawler and matches paths unanchored. Spider
//! offers no pre-fetch hook besides its URL deny list, so the rules reach it
//! as deny-list patterns.

use super::website_spider::{
    CrawlFailureKind, SpiderClients, SpiderDiscoveryError, SpiderTransport, SpiderTransportError,
};
use crate::network::policy::{
    NetworkErrorKind, classify_reqwest_error, is_same_or_www_host,
    network_error_kind_for_public_target_error,
};
use crate::network::response_body::{ShopBodyError, read_body_prefix};
use crate::network::robots::{
    DenyList, MAX_CRAWL_DELAY, MAX_ROBOTS_TXT_BYTES, MAX_ROBOTS_TXT_REDIRECTS, RobotsFetchStep,
    RobotsPolicy, RobotsRules, robots_txt_url,
};
use crate::spider::utils::url::CrawledUrl;
use std::time::Duration;
use thiserror::Error;
use tracing::{debug, info};
use url::Url;

/// What robots.txt allows a crawl below an established root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CrawlRobots {
    pub(super) deny_list: DenyList,
    pub(super) crawl_delay: Option<Duration>,
    /// The rules themselves, to admit crawl seeds; none when robots.txt is unavailable, which
    /// allows everything.
    pub(super) rules: Option<RobotsRules>,
    /// Stable label for the crawl diagnostics.
    pub(super) policy: &'static str,
}

impl CrawlRobots {
    /// Whether robots.txt allows the crawler to request `url`.
    pub(super) fn allows(&self, url: &Url) -> bool {
        self.rules.as_ref().is_none_or(|rules| rules.allows(url))
    }
}

/// Fetches robots.txt for `root` and admits the crawl. A root robots.txt
/// disallows, or a robots.txt that cannot be read, fails the crawl before
/// Spider fetches anything else.
pub(super) async fn admit_crawl(
    transport: &dyn SpiderTransport,
    root: &Url,
    root_client: &spider::reqwest::Client,
    timeout: Duration,
) -> Result<CrawlRobots, SpiderDiscoveryError> {
    match fetch_robots_policy(transport, root, root_client, timeout).await? {
        FetchedRobots::Policy(policy) => admit_policy(root, policy),
        FetchedRobots::Unreachable(unreachable) => {
            Err(robots_unreachable_error(Some(Box::new(unreachable))))
        }
    }
}

/// Reads robots.txt of the configured crawl `root`'s origin before the root itself is requested,
/// so an origin robots.txt refuses (a disallowed root, a `Crawl-delay` the crawler does not
/// honour, an unreachable robots.txt, or a dropped connection) is refused without any page
/// request. Answers the policy, to admit the established root by once the preflight has
/// followed it. `None` leaves the decision to [`admit_crawl`] after the preflight: the client
/// could not be built or the request failed on the shop's own host, which the preflight then
/// meets and classifies as it classifies a root request (TLS, connect, timeout).
pub(super) async fn read_before_preflight(
    transport: &dyn SpiderTransport,
    root: &Url,
    timeout: Duration,
) -> Result<Option<RobotsPolicy>, SpiderDiscoveryError> {
    let Ok(SpiderClients {
        shop_body: client, ..
    }) = transport.client_for(root, timeout).await
    else {
        return Ok(None);
    };
    match fetch_robots_policy(transport, root, &client, timeout).await {
        Ok(FetchedRobots::Policy(policy)) => {
            check_policy(root, &policy)?;
            Ok(Some(policy))
        }
        Ok(FetchedRobots::Unreachable(unreachable)) => {
            Err(robots_unreachable_error(Some(Box::new(unreachable))))
        }
        Err(
            dropped @ SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::AccessDenied,
                ..
            },
        ) => Err(dropped),
        Err(error) => {
            debug!(
                crawl_root = %root,
                error = %error,
                "robots.txt request failed before the crawl-root preflight; the preflight decides"
            );
            Ok(None)
        }
    }
}

/// Admits the crawl of `root` under the robots.txt `policy` it read.
pub(super) fn admit_policy(
    root: &Url,
    policy: RobotsPolicy,
) -> Result<CrawlRobots, SpiderDiscoveryError> {
    check_policy(root, &policy)?;
    let label = policy.label();
    Ok(match policy {
        RobotsPolicy::Rules(rules) => crawl_robots(root, &rules, label),
        RobotsPolicy::Unavailable | RobotsPolicy::Unreachable => CrawlRobots {
            deny_list: DenyList::default(),
            crawl_delay: None,
            rules: None,
            policy: label,
        },
    })
}

/// Why `policy` refuses a crawl of `root`: an unreachable robots.txt, a `Crawl-delay` the
/// crawler does not honour, or a disallowed root.
fn check_policy(root: &Url, policy: &RobotsPolicy) -> Result<(), SpiderDiscoveryError> {
    match policy {
        RobotsPolicy::Unreachable => Err(robots_unreachable_error(None)),
        RobotsPolicy::Rules(rules) if rules.crawl_delay_too_long() => {
            info!(
                event = "crawler.spider.robots_crawl_delay_too_long",
                crawl_root = %root,
                crawl_delay_secs = rules.crawl_delay().map(|delay| delay.as_secs_f64()),
                max_crawl_delay_secs = MAX_CRAWL_DELAY.as_secs(),
                "robots.txt asks for a longer Crawl-delay than the crawler honours; refusing the crawl"
            );
            Err(SpiderDiscoveryError::Preflight {
                kind: CrawlFailureKind::RobotsBlocked,
                reason: "robots.txt asks for a Crawl-delay above the 60 s the crawler honours",
                source: Some(Box::new(CrawlDelayTooLong {
                    rule: rules.crawl_delay_rule().unwrap_or_default(),
                })),
                root_reroot: None,
            })
        }
        RobotsPolicy::Rules(rules) if !rules.allows(root) => Err(SpiderDiscoveryError::preflight(
            CrawlFailureKind::RobotsBlocked,
            "robots.txt disallows the crawl root",
        )),
        RobotsPolicy::Rules(_) | RobotsPolicy::Unavailable => Ok(()),
    }
}

fn crawl_robots(root: &Url, rules: &RobotsRules, policy: &'static str) -> CrawlRobots {
    let deny_list = rules.deny_list();
    if !deny_list.failing_closed.is_empty() {
        info!(
            event = "crawler.spider.robots_rules_failing_closed",
            crawl_root = %root,
            disallow_patterns = ?deny_list.failing_closed,
            "Spider skips URLs these robots.txt Disallow rules cover although an Allow exception permits them"
        );
    }
    CrawlRobots {
        deny_list,
        crawl_delay: rules.crawl_delay(),
        rules: Some(rules.clone()),
        policy,
    }
}

/// The `Crawl-delay` rule that refused a crawl, with its group, for the failure log.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("robots.txt states {rule}")]
struct CrawlDelayTooLong {
    rule: String,
}

/// Why robots.txt could not be reached: the HTTP status it answered, or the kind of the
/// transport failure when it gave no answer. Neither carries a response body or credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnreachableCause {
    Status(u16),
    Transport(NetworkErrorKind),
}

impl std::fmt::Display for UnreachableCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status(status) => write!(f, "HTTP status {status}"),
            Self::Transport(kind) => write!(f, "transport error {kind:?}"),
        }
    }
}

/// The robots.txt a crawl treated as unreachable, in the stored URL spelling, so the failure
/// log names what was requested and what came back.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("robots.txt at {url} is unreachable: {cause}")]
pub struct RobotsUnreachable {
    url: String,
    cause: UnreachableCause,
}

impl RobotsUnreachable {
    fn new(robots_url: &Url, cause: UnreachableCause) -> Self {
        Self {
            url: CrawledUrl::new(robots_url.clone()).to_string(),
            cause,
        }
    }

    /// The robots.txt URL that was requested.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The HTTP status robots.txt answered, when it answered.
    pub fn status(&self) -> Option<u16> {
        match self.cause {
            UnreachableCause::Status(status) => Some(status),
            UnreachableCause::Transport(_) => None,
        }
    }

    /// The transport error kind, when robots.txt gave no answer.
    pub fn transport_error(&self) -> Option<&'static str> {
        match self.cause {
            UnreachableCause::Status(_) => None,
            UnreachableCause::Transport(kind) => Some(kind.as_str()),
        }
    }
}

/// The outcome of reading robots.txt; an unreachable one keeps its cause.
enum FetchedRobots {
    Policy(RobotsPolicy),
    Unreachable(RobotsUnreachable),
}

/// One robots.txt answer: what to do next, or the unreachable answer with its status.
enum RobotsStep {
    Fetched(RobotsFetchStep),
    Unreachable(RobotsUnreachable),
}

/// Redirects are followed to any public host, as RFC 9309 asks.
async fn fetch_robots_policy(
    transport: &dyn SpiderTransport,
    root: &Url,
    root_client: &spider::reqwest::Client,
    timeout: Duration,
) -> Result<FetchedRobots, SpiderDiscoveryError> {
    let mut robots_url = robots_txt_url(root);
    for hop in 0..=MAX_ROBOTS_TXT_REDIRECTS {
        match robots_txt_step(transport, root, root_client, &robots_url, timeout).await {
            Ok(RobotsStep::Fetched(RobotsFetchStep::Policy(policy))) => {
                return Ok(FetchedRobots::Policy(policy));
            }
            Ok(RobotsStep::Fetched(RobotsFetchStep::Redirect(next))) => robots_url = next,
            Ok(RobotsStep::Unreachable(unreachable)) => {
                return Ok(FetchedRobots::Unreachable(unreachable));
            }
            Err((kind, source)) => {
                let shop_host = is_same_or_www_host(root, &robots_url);
                return match RobotsPolicy::for_failed_request(kind, hop > 0, shop_host) {
                    Some(RobotsPolicy::Unreachable) => Ok(FetchedRobots::Unreachable(
                        RobotsUnreachable::new(&robots_url, UnreachableCause::Transport(kind)),
                    )),
                    Some(policy) => Ok(FetchedRobots::Policy(policy)),
                    None => Err(robots_request_failed(kind, source)),
                };
            }
        }
    }
    Ok(FetchedRobots::Policy(RobotsPolicy::Unavailable))
}

type RobotsRequestError = (NetworkErrorKind, application::error::BoxError);

/// One robots.txt request. Requests to the root's origin reuse the client
/// pinned to it in preflight; any other target is validated first.
async fn robots_txt_step(
    transport: &dyn SpiderTransport,
    root: &Url,
    root_client: &spider::reqwest::Client,
    robots_url: &Url,
    timeout: Duration,
) -> Result<RobotsStep, RobotsRequestError> {
    let client = if robots_url.origin() == root.origin() {
        root_client.clone()
    } else {
        transport
            .client_for(robots_url, timeout)
            .await
            .map(|clients| clients.shop_body)
            .map_err(|error| {
                let kind = match &error {
                    SpiderTransportError::Target(target) => {
                        network_error_kind_for_public_target_error(target.clone())
                    }
                    SpiderTransportError::Client(_) => NetworkErrorKind::Unknown,
                };
                (kind, Box::new(error) as application::error::BoxError)
            })?
    };
    let response = client
        .get(robots_url.clone())
        .send()
        .await
        .map_err(request_error)?;
    let status = response.status();
    debug!(robots_url = %robots_url, status = status.as_u16(), "Fetched robots.txt for spider");
    if status.is_success() {
        let body = read_body_prefix(response, MAX_ROBOTS_TXT_BYTES)
            .await
            .map_err(body_error)?;
        return Ok(RobotsStep::Fetched(RobotsFetchStep::Policy(
            RobotsPolicy::from_body(&body),
        )));
    }
    let location = response
        .headers()
        .get("location")
        .map(crate::network::policy::location_text);
    Ok(
        match RobotsFetchStep::for_unsuccessful(status.as_u16(), location.as_deref(), robots_url) {
            RobotsFetchStep::Policy(RobotsPolicy::Unreachable) => RobotsStep::Unreachable(
                RobotsUnreachable::new(robots_url, UnreachableCause::Status(status.as_u16())),
            ),
            step => RobotsStep::Fetched(step),
        },
    )
}

fn request_error(error: spider::reqwest::Error) -> RobotsRequestError {
    (classify_reqwest_error(&error), Box::new(error))
}

fn body_error(error: ShopBodyError<spider::reqwest::Error>) -> RobotsRequestError {
    match error {
        ShopBodyError::Transport(error) => request_error(error),
        error @ (ShopBodyError::TooLarge { .. } | ShopBodyError::Decode { .. }) => {
            (NetworkErrorKind::Unknown, Box::new(error))
        }
    }
}

fn robots_unreachable_error(source: Option<application::error::BoxError>) -> SpiderDiscoveryError {
    SpiderDiscoveryError::Preflight {
        kind: CrawlFailureKind::ServerError,
        reason: "robots.txt is unreachable, which disallows the crawl",
        source,
        root_reroot: None,
    }
}

/// A failed robots.txt request of the crawl root's own host fails the crawl. A connection the
/// host closed without an answer is the shop refusing the crawler (`AccessDenied`), as for the
/// crawl root itself; any other failure is a connection fault.
fn robots_request_failed(
    kind: NetworkErrorKind,
    source: application::error::BoxError,
) -> SpiderDiscoveryError {
    let (kind, reason) = match kind {
        NetworkErrorKind::ConnectionDropped => (
            CrawlFailureKind::AccessDenied,
            "robots.txt connection closed without an answer",
        ),
        _ => (CrawlFailureKind::ConnectError, "robots.txt request failed"),
    };
    SpiderDiscoveryError::Preflight {
        kind,
        reason,
        source: Some(source),
        root_reroot: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::local_tls;
    use std::net::SocketAddr;

    /// Pins `localhost` to a local TLS server whose certificate the clients accept.
    struct LocalTlsTransport(SocketAddr);

    #[async_trait::async_trait]
    impl SpiderTransport for LocalTlsTransport {
        async fn client_for(
            &self,
            _url: &Url,
            timeout: Duration,
        ) -> Result<SpiderClients, SpiderTransportError> {
            let addr = self.0;
            SpiderClients::build(timeout, move |builder| {
                builder
                    .resolve("localhost", addr)
                    .tls_backend_preconfigured(local_tls::client_config())
            })
            .map_err(SpiderTransportError::Client)
        }
    }

    /// A shop that ends robots.txt without `Content-Length` or chunked framing by closing TLS
    /// without `close_notify` (#3008) is read like any other; Spider's own decoding client fails it.
    #[tokio::test]
    async fn should_read_robots_txt_when_a_close_delimited_answer_ends_without_close_notify() {
        let answer = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nUser-agent: *\nDisallow: /private/\n".to_vec();
        let transport = LocalTlsTransport(local_tls::serve_without_close_notify(answer, 1));
        let root = Url::parse(&format!("https://localhost:{}/", transport.0.port())).unwrap();
        let timeout = Duration::from_secs(5);
        let clients = transport.client_for(&root, timeout).await.unwrap();

        let fetched = fetch_robots_policy(&transport, &root, &clients.shop_body, timeout)
            .await
            .unwrap();

        let FetchedRobots::Policy(policy) = fetched else {
            panic!("robots.txt was read as unreachable");
        };
        assert!(policy.check(&root.join("/private/item").unwrap()).is_err());
        assert!(policy.check(&root.join("/item").unwrap()).is_ok());
    }

    #[test]
    fn should_name_the_robots_url_and_status_without_credentials() {
        let url = Url::parse("https://user:secret@example.com/robots.txt?utm_source=mail").unwrap();

        let unreachable = RobotsUnreachable::new(&url, UnreachableCause::Status(503));

        assert_eq!(unreachable.url(), "https://example.com/robots.txt");
        assert_eq!(unreachable.status(), Some(503));
        assert_eq!(unreachable.transport_error(), None);
        assert_eq!(
            unreachable.to_string(),
            "robots.txt at https://example.com/robots.txt is unreachable: HTTP status 503"
        );
    }

    #[test]
    fn should_name_the_transport_error_kind_when_robots_txt_gave_no_answer() {
        let url = Url::parse("https://example.com/robots.txt").unwrap();

        let unreachable =
            RobotsUnreachable::new(&url, UnreachableCause::Transport(NetworkErrorKind::Timeout));

        assert_eq!(unreachable.status(), None);
        assert_eq!(unreachable.transport_error(), Some("TIMEOUT"));
    }

    fn root() -> Url {
        Url::parse("https://example.com/").unwrap()
    }

    #[test]
    fn should_pace_the_crawl_at_a_crawl_delay_up_to_the_cap() {
        let policy = RobotsPolicy::from_body(b"User-agent: *\nCrawl-delay: 60\n");

        let robots = admit_policy(&root(), policy).unwrap();

        assert_eq!(robots.crawl_delay, Some(MAX_CRAWL_DELAY));
    }

    #[test]
    fn should_refuse_the_crawl_when_the_crawl_delay_exceeds_the_cap() {
        let policy = RobotsPolicy::from_body(b"User-agent: *\nAllow: /\nCrawl-delay: 120\n");

        let error = admit_policy(&root(), policy).unwrap_err();

        let SpiderDiscoveryError::Preflight {
            kind,
            reason,
            source: Some(source),
            ..
        } = error
        else {
            panic!("expected a preflight failure with its rule: {error:?}");
        };
        assert_eq!(kind, CrawlFailureKind::RobotsBlocked);
        assert!(reason.contains("Crawl-delay"), "{reason}");
        assert_eq!(
            source.to_string(),
            "robots.txt states User-agent: *; Crawl-delay: 120"
        );
    }
}
