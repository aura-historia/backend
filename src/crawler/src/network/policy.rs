use reqwest::header::HeaderValue;
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, SystemTime},
};
use url::Url;

const ALLOWED_HTTP_PORTS: &[u16] = &[80, 443];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublicTargetError {
    #[error("target must use HTTP or HTTPS without userinfo")]
    InvalidUrl,
    #[error("target must use a DNS hostname, not an IP literal")]
    IpLiteral,
    #[error("target port is not permitted")]
    InvalidPort,
    #[error("target DNS resolution timed out")]
    ResolutionTimeout,
    #[error("target DNS resolution failed")]
    Resolution,
    #[error("target does not resolve exclusively to public addresses")]
    UnsafeResolution,
    /// The answer was a redirect without a `Location` this request could follow; the text says
    /// which status and what the header held, so a failure the crawler records is diagnosable.
    #[error("redirect target is invalid: {0}")]
    InvalidRedirect(String),
}

#[derive(Debug, thiserror::Error)]
pub enum CrawlerClientError {
    #[error(transparent)]
    Target(#[from] PublicTargetError),
    #[error("platform TLS trust store is unavailable")]
    TrustStore(#[source] rustls::Error),
    #[error("crawler HTTP client could not be built")]
    Build(#[source] reqwest::Error),
}

/// Stable, scraper-specific health categories persisted on each ListingSource's scrape circuit.
///
/// This is intentionally separate from [`NetworkErrorKind`]: the latter also
/// contains URL-scoped and security outcomes which must not open a scrape
/// circuit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainFailureKind {
    Timeout,
    Connect,
    DnsTimeout,
    DnsResolution,
    Http408,
    Http429,
    Http503,
    Http504,
    Http5xxBurst,
    /// Distinct URLs of one batch answered the same status that rejects the
    /// crawler as such (`scraper::scrape_circuit`); the status is persisted as
    /// the circuit's diagnostic status code.
    HttpStatusBurst,
    /// Distinct URLs of one batch redirected to the same host other than their
    /// own (`scraper::scrape_circuit`), as when a shop moved to another domain.
    RedirectOffHostBurst,
    /// The shop's host accepted consecutive connections, of robots.txt or of
    /// pages, and closed each without an HTTP answer, the way nginx's
    /// `return 444` refuses a client ([`NetworkErrorKind::ConnectionDropped`]).
    ConnectionDropped,
}

impl DomainFailureKind {
    /// Every kind, so a table keyed by kind can be checked for completeness.
    pub const ALL: [DomainFailureKind; 12] = [
        Self::Timeout,
        Self::Connect,
        Self::DnsTimeout,
        Self::DnsResolution,
        Self::Http408,
        Self::Http429,
        Self::Http503,
        Self::Http504,
        Self::Http5xxBurst,
        Self::HttpStatusBurst,
        Self::RedirectOffHostBurst,
        Self::ConnectionDropped,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "TIMEOUT",
            Self::Connect => "CONNECT",
            Self::DnsTimeout => "DNS_TIMEOUT",
            Self::DnsResolution => "DNS_RESOLUTION",
            Self::Http408 => "HTTP_408",
            Self::Http429 => "HTTP_429",
            Self::Http503 => "HTTP_503",
            Self::Http504 => "HTTP_504",
            Self::Http5xxBurst => "HTTP_5XX_BURST",
            Self::HttpStatusBurst => "HTTP_STATUS_BURST",
            Self::RedirectOffHostBurst => "REDIRECT_OFF_HOST_BURST",
            Self::ConnectionDropped => "CONNECTION_DROPPED",
        }
    }

    /// Whether one observation of this kind opens the circuit. The other
    /// kinds need sustained evidence first (`scraper::scrape_circuit`): the
    /// [slow-host kinds](Self::is_slow_host), and a dropped connection, which
    /// on its own is a normal transient fault.
    pub const fn opens_on_first_failure(self) -> bool {
        !matches!(
            self,
            Self::Timeout | Self::Connect | Self::DnsTimeout | Self::ConnectionDropped
        )
    }

    /// Whether the kind also comes from a slow host, which is the shop
    /// segment the crawler targets: a timeout, a connection failure or a DNS
    /// timeout. A batch where enough URLs fail with these kinds opens the
    /// circuit (`scraper::scrape_circuit`).
    pub const fn is_slow_host(self) -> bool {
        matches!(self, Self::Timeout | Self::Connect | Self::DnsTimeout)
    }

    pub const fn base_cooldown(self) -> Duration {
        match self {
            Self::Http429 => Duration::from_secs(10 * 60),
            Self::Http503 => Duration::from_secs(15 * 60),
            Self::Http504 => Duration::from_secs(15 * 60),
            Self::HttpStatusBurst | Self::ConnectionDropped => Duration::from_secs(30 * 60),
            // A redirect off the shop's host is a change of the site, not a transient fault.
            Self::RedirectOffHostBurst => Duration::from_secs(6 * 60 * 60),
            Self::Http408
            | Self::Timeout
            | Self::Connect
            | Self::DnsTimeout
            | Self::Http5xxBurst => Duration::from_secs(5 * 60),
            Self::DnsResolution => Duration::from_secs(10 * 60),
        }
    }
}

/// A DNS target resolved for an outbound request, at most 30 seconds before it
/// ([`checked_resolutions`](super::checked_resolutions)).
///
/// Every returned address is public and is pinned into the reqwest client that
/// makes the request, preventing a later DNS rebind from changing the peer.
#[derive(Debug, Clone)]
pub struct PublicTarget {
    pub host: String,
    pub addresses: Vec<SocketAddr>,
}

/// Checks what a URL alone decides about a crawler target: an `http` or `https` scheme, no
/// credentials, a DNS host that is neither empty nor made only of dots (`http://./`) and is no
/// IP literal, and an allowed port. Offline checks such as image ranking run only this check,
/// so it rejects every URL that [`resolve_public_http_target`] rejects before resolving.
pub fn validate_public_http_url(url: &Url) -> Result<(&str, u16), PublicTargetError> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(PublicTargetError::InvalidUrl);
    }

    let host = url
        .host_str()
        .filter(|host| !host.trim_end_matches('.').is_empty())
        .ok_or(PublicTargetError::InvalidUrl)?;
    if matches!(url.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)))
        || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
    {
        return Err(PublicTargetError::IpLiteral);
    }

    let port = url
        .port_or_known_default()
        .filter(|port| ALLOWED_HTTP_PORTS.contains(port))
        .ok_or(PublicTargetError::InvalidPort)?;
    Ok((host, port))
}

pub async fn resolve_public_http_target(
    url: &Url,
    timeout: Duration,
) -> Result<PublicTarget, PublicTargetError> {
    let (host, port) = validate_public_http_url(url)?;
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let checked = super::checked_resolutions::checked_resolutions();
    if let Some(addresses) = checked.reusable(&host, port, std::time::Instant::now()) {
        return Ok(PublicTarget { host, addresses });
    }
    let addresses = tokio::time::timeout(timeout, tokio::net::lookup_host((host.as_str(), port)))
        .await
        .map_err(|_| PublicTargetError::ResolutionTimeout)?
        .map_err(|_| PublicTargetError::Resolution)?
        .collect::<Vec<_>>();

    if addresses.is_empty()
        || addresses
            .iter()
            .any(|address| !is_publicly_routable_ip(address.ip()))
    {
        return Err(PublicTargetError::UnsafeResolution);
    }
    crate::network::politeness::observe_resolution(&host, &addresses);
    checked.remember(&host, port, &addresses, std::time::Instant::now());

    Ok(PublicTarget { host, addresses })
}

/// Bounds for one crawler HTTP request. DNS resolution and connecting share
/// `connect`; `request` bounds the whole exchange, body included, and may
/// exceed `connect` for a host that answers slowly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestTimeouts {
    pub connect: Duration,
    pub request: Duration,
}

impl RequestTimeouts {
    pub const fn uniform(timeout: Duration) -> Self {
        Self {
            connect: timeout,
            request: timeout,
        }
    }
}

/// Client settings every crawler request shares: the crawler identity and
/// request headers, the platform trust store, HTTP/1.1, no automatic
/// redirects and bounded timeouts. Its responses are decoded transparently;
/// requests to shops use [`shop_client_builder`].
pub fn crawler_client_builder(
    timeouts: RequestTimeouts,
) -> Result<reqwest::ClientBuilder, CrawlerClientError> {
    let tls = crate::network::tls::platform_tls_config().map_err(CrawlerClientError::TrustStore)?;
    Ok(reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .user_agent(crate::network::CRAWLER_USER_AGENT)
        .default_headers(crate::network::crawler_request_headers())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeouts.request)
        .connect_timeout(timeouts.connect)
        .no_proxy()
        .http1_only())
}

/// The transfer encodings the scraper's clients name; [`response_body`](crate::network::response_body)
/// decodes them.
const SHOP_ACCEPT_ENCODING: &str = "gzip,br";

/// Client settings of every scraper request to a shop: [`crawler_client_builder`] with reqwest's
/// transparent decompression off, so that [`response_body`](crate::network::response_body) reads
/// each body as the shop framed it and decodes it within its limit, and with `Accept-Encoding`
/// naming the encodings it decodes. [`public_http_client`] adds the pinned public addresses;
/// tests build local clients from the same base.
pub fn shop_client_builder(
    timeouts: RequestTimeouts,
) -> Result<reqwest::ClientBuilder, CrawlerClientError> {
    Ok(crawler_client_builder(timeouts)?
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .default_headers(reqwest::header::HeaderMap::from_iter([(
            reqwest::header::ACCEPT_ENCODING,
            HeaderValue::from_static(SHOP_ACCEPT_ENCODING),
        )])))
}

/// A shop client for `url`, pinned to the public addresses its host resolved to within the last
/// 30 seconds. The process reuses the client, and its idle connections, for later requests that
/// resolve to the same addresses ([`pinned_clients`](super::pinned_clients)).
pub async fn public_http_client(
    url: &Url,
    timeouts: RequestTimeouts,
) -> Result<super::pinned_clients::PinnedClient, CrawlerClientError> {
    let target = resolve_public_http_target(url, timeouts.connect).await?;
    super::pinned_clients::pinned_client(&target, timeouts)
}

/// A `Location` value as text. Shops send non-ASCII targets as raw bytes, which
/// `HeaderValue::to_str` refuses: raw UTF-8, which `Url::join` percent-encodes, or the bytes of
/// another encoding, such as a Korean shop's EUC-KR. Bytes that are not UTF-8 are percent-encoded
/// one by one, as browsers send them back, so the shop reads its own bytes again; no byte is
/// reinterpreted, so no encoding is guessed.
pub fn location_text(value: &reqwest::header::HeaderValue) -> std::borrow::Cow<'_, str> {
    let bytes = value.as_bytes();
    match std::str::from_utf8(bytes) {
        Ok(text) => std::borrow::Cow::Borrowed(text),
        Err(_) => std::borrow::Cow::Owned(
            bytes
                .iter()
                .map(|&byte| {
                    if byte.is_ascii() {
                        char::from(byte).to_string()
                    } else {
                        format!("%{byte:02X}")
                    }
                })
                .collect(),
        ),
    }
}

/// The longest excerpt of a `Location` an invalid-redirect failure names.
const MAX_LOCATION_EXCERPT_CHARS: usize = 200;

/// Where a redirect answered with `status` and `headers` to a request of `current_url` leads.
pub fn redirect_target(
    current_url: &Url,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
) -> Result<Url, PublicTargetError> {
    let status = status.as_u16();
    let location = headers
        .get(reqwest::header::LOCATION)
        .map(location_text)
        .ok_or_else(|| {
            PublicTargetError::InvalidRedirect(format!("HTTP {status} without a Location header"))
        })?;
    current_url.join(&location).map_err(|error| {
        // The query and fragment may carry a session or login token, so only what precedes them
        // is quoted.
        let excerpt: String = location
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .chars()
            .take(MAX_LOCATION_EXCERPT_CHARS)
            .collect();
        PublicTargetError::InvalidRedirect(format!(
            "HTTP {status} Location `{}` is no URL ({error})",
            excerpt.escape_debug()
        ))
    })
}

pub fn is_same_or_www_host(left: &Url, right: &Url) -> bool {
    let Some(left) = left.host_str() else {
        return false;
    };
    let Some(right) = right.host_str() else {
        return false;
    };
    canonical_crawl_host(left) == canonical_crawl_host(right)
}

pub fn url_on_crawl_host(url: &Url, crawl_host: &str) -> bool {
    url.host_str()
        .is_some_and(|host| canonical_crawl_host(host) == canonical_crawl_host(crawl_host))
}

/// Whether `target`, a redirect target of `requested`, names the same page as `requested`: the
/// same path, apart from a trailing slash, and the same query, whatever its host. A shop that
/// moved to another domain redirects its pages that way.
pub fn redirect_keeps_page(requested: &Url, target: &Url) -> bool {
    requested.path().trim_end_matches('/') == target.path().trim_end_matches('/')
        && requested.query() == target.query()
}

/// Crawler ownership identity: lowercase DNS host, no trailing dot, and at
/// most one leading `www.` removed. This is deliberately crawler-local.
pub fn canonical_crawl_host(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// Compatibility name for the shared outbound HTTP destination policy.
pub fn is_publicly_routable_ip(address: IpAddr) -> bool {
    public_network_policy::is_safe_public_http_destination(address)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkErrorKind {
    UnsafeTarget,
    Timeout,
    Connect,
    DnsTimeout,
    DnsResolution,
    Request,
    HttpStatus(u16),
    /// robots.txt disallows the URL for the crawler.
    RobotsDisallowed,
    /// robots.txt could not be reached, so RFC 9309 disallows the whole origin.
    RobotsUnreachable,
    /// robots.txt asks for a `Crawl-delay` longer than the crawler honours, so the whole origin
    /// is refused rather than crawled faster than it asked
    /// ([`MAX_CRAWL_DELAY`](crate::network::robots::MAX_CRAWL_DELAY)).
    RobotsCrawlDelayTooLong,
    /// The shop answered the page, and the page's own robots directives (its `X-Robots-Tag`
    /// header or meta robots tag) forbid capturing it
    /// ([`robots_directives`](crate::network::robots_directives)).
    PageDirectiveDisallowed,
    /// The shop answered with a bot challenge or interstitial instead of the page
    /// ([`bot_challenge`](crate::network::bot_challenge)). It is not retried inline, since an
    /// immediate repeat meets the same challenge, and is retried after the transient cooldown.
    BotChallenge,
    /// The host accepted the connection and closed it without any HTTP answer
    /// ([`closed_without_answer`]). Once, it is a normal transient fault; repeated, it is how
    /// nginx's `return 444` and bad-bot blockers refuse the crawler.
    ConnectionDropped,
    /// robots.txt of the shop's own host was [dropped](Self::ConnectionDropped): the shop
    /// refuses the crawler before any page, so the scraper defers the rest of its batch.
    RobotsConnectionDropped,
    /// The shop answered with a body that is no HTML document, such as the image a WordPress
    /// attachment link redirects to; it was not read. A browser would not show it as a page, so it
    /// is no page of a product (`docs/crawler/networking.md#non-html-answers`).
    NotHtml,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkAction {
    Retry,
    TerminalRemoved,
    Terminal,
}

pub fn domain_failure_kind(kind: NetworkErrorKind) -> Option<DomainFailureKind> {
    match kind {
        NetworkErrorKind::Timeout => Some(DomainFailureKind::Timeout),
        NetworkErrorKind::Connect => Some(DomainFailureKind::Connect),
        NetworkErrorKind::DnsTimeout => Some(DomainFailureKind::DnsTimeout),
        NetworkErrorKind::DnsResolution => Some(DomainFailureKind::DnsResolution),
        NetworkErrorKind::HttpStatus(408) => Some(DomainFailureKind::Http408),
        NetworkErrorKind::HttpStatus(429) => Some(DomainFailureKind::Http429),
        NetworkErrorKind::HttpStatus(503) => Some(DomainFailureKind::Http503),
        NetworkErrorKind::HttpStatus(504) => Some(DomainFailureKind::Http504),
        NetworkErrorKind::ConnectionDropped | NetworkErrorKind::RobotsConnectionDropped => {
            Some(DomainFailureKind::ConnectionDropped)
        }
        _ => None,
    }
}

pub fn network_error_kind_for_public_target_error(error: PublicTargetError) -> NetworkErrorKind {
    match error {
        PublicTargetError::ResolutionTimeout => NetworkErrorKind::DnsTimeout,
        PublicTargetError::Resolution => NetworkErrorKind::DnsResolution,
        PublicTargetError::InvalidUrl
        | PublicTargetError::IpLiteral
        | PublicTargetError::InvalidPort
        | PublicTargetError::UnsafeResolution
        | PublicTargetError::InvalidRedirect(_) => NetworkErrorKind::UnsafeTarget,
    }
}

/// Longest wait a shop's request for less traffic is honoured for, whichever header carries it.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

pub fn parse_retry_after(value: &HeaderValue) -> Option<Duration> {
    parse_retry_after_at(value, SystemTime::now())
}

pub fn parse_retry_after_at(value: &HeaderValue, now: SystemTime) -> Option<Duration> {
    let value = value.to_str().ok()?.trim();

    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER));
    }

    let date = httpdate::parse_http_date(value).ok()?;
    let delay = date.duration_since(now).ok()?;
    Some(delay.min(MAX_RETRY_AFTER))
}

/// Upper bound for every durable cooldown that escalates with a failure streak.
pub const MAX_EXPONENTIAL_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60);

/// Doubles `base` for every consecutive failure after the first, capped at
/// `max`. A streak of zero behaves like the first failure.
pub fn exponential_cooldown(base: Duration, failure_streak: u32, max: Duration) -> Duration {
    let exponent = failure_streak.saturating_sub(1).min(31);
    base.saturating_mul(1_u32 << exponent).min(max)
}

pub fn domain_cooldown(
    kind: DomainFailureKind,
    failure_streak: u32,
    retry_after: Option<Duration>,
) -> Duration {
    let local = exponential_cooldown(
        kind.base_cooldown(),
        failure_streak,
        MAX_EXPONENTIAL_COOLDOWN,
    );
    retry_after
        .unwrap_or(Duration::ZERO)
        .max(local)
        .min(MAX_EXPONENTIAL_COOLDOWN)
}

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(1000),
            max_delay: Duration::from_secs(2),
        }
    }
}

/// The reqwest error surface the crawler classifies on. The workspace and the
/// Spider library pin different reqwest major versions, so both error types
/// implement this instead of each path keeping its own classifier.
pub trait ReqwestErrorLike: std::error::Error + 'static {
    fn is_timeout(&self) -> bool;
    fn is_connect(&self) -> bool;
    fn is_request(&self) -> bool;
    fn status_code(&self) -> Option<u16>;
}

impl ReqwestErrorLike for reqwest::Error {
    fn is_timeout(&self) -> bool {
        reqwest::Error::is_timeout(self)
    }

    fn is_connect(&self) -> bool {
        reqwest::Error::is_connect(self)
    }

    fn is_request(&self) -> bool {
        reqwest::Error::is_request(self)
    }

    fn status_code(&self) -> Option<u16> {
        self.status().map(|status| status.as_u16())
    }
}

/// `error` followed by its source chain, so a log shows the cause (for
/// example `invalid peer certificate: UnknownIssuer`) behind reqwest's
/// outermost `error sending request`.
pub fn error_with_sources(error: &dyn std::error::Error) -> String {
    std::iter::successors(Some(error), |error| error.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

/// Whether a request that failed after connecting failed because the peer closed or reset the
/// connection before a complete HTTP answer: hyper's incomplete message over plain HTTP, and an
/// end of stream without TLS `close_notify`, a reset or a broken pipe beneath it. hyper reports a
/// response head cut off part-way the same way, so a shop that crashes mid-answer counts too; the
/// circuit needs consecutive drops, which keeps such a one-off from opening it. A connection the
/// peer closes during the TLS handshake is a connect failure, which reqwest reports before this.
fn closed_without_answer(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |error| error.source()).any(|error| {
        error
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_incomplete_message)
            || error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                matches!(
                    error.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                )
            })
    })
}

pub fn classify_reqwest_error<E: ReqwestErrorLike>(err: &E) -> NetworkErrorKind {
    if err.is_timeout() {
        return NetworkErrorKind::Timeout;
    }
    if err.is_connect() {
        return NetworkErrorKind::Connect;
    }
    if err.is_request() {
        return if closed_without_answer(err) {
            NetworkErrorKind::ConnectionDropped
        } else {
            NetworkErrorKind::Request
        };
    }
    if let Some(status) = err.status_code() {
        return NetworkErrorKind::HttpStatus(status);
    }
    NetworkErrorKind::Unknown
}

pub fn action_for(kind: NetworkErrorKind) -> NetworkAction {
    match kind {
        NetworkErrorKind::HttpStatus(404) | NetworkErrorKind::HttpStatus(410) => {
            NetworkAction::TerminalRemoved
        }
        NetworkErrorKind::HttpStatus(403)
        | NetworkErrorKind::HttpStatus(408)
        | NetworkErrorKind::HttpStatus(425)
        | NetworkErrorKind::HttpStatus(429)
        | NetworkErrorKind::HttpStatus(500)
        | NetworkErrorKind::HttpStatus(502)
        | NetworkErrorKind::HttpStatus(503)
        | NetworkErrorKind::HttpStatus(504)
        | NetworkErrorKind::Timeout
        | NetworkErrorKind::Connect
        | NetworkErrorKind::DnsTimeout
        | NetworkErrorKind::DnsResolution
        | NetworkErrorKind::Request
        | NetworkErrorKind::ConnectionDropped => NetworkAction::Retry,
        NetworkErrorKind::UnsafeTarget
        | NetworkErrorKind::HttpStatus(_)
        | NetworkErrorKind::RobotsDisallowed
        | NetworkErrorKind::RobotsUnreachable
        | NetworkErrorKind::RobotsCrawlDelayTooLong
        | NetworkErrorKind::RobotsConnectionDropped
        | NetworkErrorKind::PageDirectiveDisallowed
        | NetworkErrorKind::BotChallenge
        | NetworkErrorKind::NotHtml
        | NetworkErrorKind::Unknown => NetworkAction::Terminal,
    }
}

impl NetworkErrorKind {
    /// The stable word logs and diagnostics name the kind by; an HTTP status code is no part of it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsafeTarget => "UNSAFE_TARGET",
            Self::Timeout => "TIMEOUT",
            Self::Connect => "CONNECT",
            Self::DnsTimeout => "DNS_TIMEOUT",
            Self::DnsResolution => "DNS_RESOLUTION",
            Self::Request => "REQUEST",
            Self::HttpStatus(_) => "HTTP_STATUS",
            Self::RobotsDisallowed => "ROBOTS_DISALLOWED",
            Self::RobotsUnreachable => "ROBOTS_UNREACHABLE",
            Self::RobotsCrawlDelayTooLong => "ROBOTS_CRAWL_DELAY_TOO_LONG",
            Self::PageDirectiveDisallowed => "PAGE_DIRECTIVE_DISALLOWED",
            Self::BotChallenge => "BOT_CHALLENGE",
            Self::ConnectionDropped => "CONNECTION_DROPPED",
            Self::RobotsConnectionDropped => "ROBOTS_CONNECTION_DROPPED",
            Self::NotHtml => "NOT_HTML",
            Self::Unknown => "UNKNOWN",
        }
    }

    /// robots.txt refused the request, so nothing reached the shop.
    pub fn is_robots_refusal(self) -> bool {
        matches!(
            self,
            Self::RobotsDisallowed | Self::RobotsUnreachable | Self::RobotsCrawlDelayTooLong
        )
    }

    /// The shop's robots rules refused the page: robots.txt before the request, or the page's
    /// own directives after the shop answered it. Honouring one is no failure to warn about.
    pub fn is_robots_rules_refusal(self) -> bool {
        self.is_robots_refusal() || self == Self::PageDirectiveDisallowed
    }
}

pub fn is_retryable_network_failure(kind: NetworkErrorKind) -> bool {
    action_for(kind) == NetworkAction::Retry
}

pub fn should_adapt_domain_delay(kind: NetworkErrorKind) -> bool {
    matches!(
        kind,
        NetworkErrorKind::HttpStatus(408)
            | NetworkErrorKind::HttpStatus(429)
            | NetworkErrorKind::HttpStatus(503)
            | NetworkErrorKind::HttpStatus(504)
            | NetworkErrorKind::Timeout
            | NetworkErrorKind::Connect
            | NetworkErrorKind::DnsTimeout
            | NetworkErrorKind::DnsResolution
    )
}

pub fn inline_retry_backoff_for(policy: RetryPolicy, attempt: u32) -> Duration {
    if attempt == 0 {
        return Duration::ZERO;
    }
    let factor = 2u32.saturating_pow(attempt.saturating_sub(1));
    let raw_ms = policy
        .base_delay
        .as_millis()
        .saturating_mul(u128::from(factor));
    let capped_ms = raw_ms.min(policy.max_delay.as_millis());
    Duration::from_millis(capped_ms as u64)
}

/// When a page whose robots directives refused its capture is fetched again: a shop changes a
/// page's directives rarely, so once a day, like a robots.txt refusal.
pub const PAGE_DIRECTIVE_RETRY_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60);

/// Durable cooldown persisted after all inline fetch attempts fail.
///
/// Do not use this inside a scraper batch worker between fetch attempts; use
/// [`inline_retry_backoff_for`] there so one slow crawl root cannot block the worker
/// for minutes.
pub fn durable_retry_cooldown_for(kind: NetworkErrorKind) -> Duration {
    match kind {
        NetworkErrorKind::UnsafeTarget
        | NetworkErrorKind::RobotsDisallowed
        | NetworkErrorKind::RobotsCrawlDelayTooLong
        | NetworkErrorKind::NotHtml => Duration::from_secs(24 * 60 * 60),
        NetworkErrorKind::PageDirectiveDisallowed => PAGE_DIRECTIVE_RETRY_COOLDOWN,
        NetworkErrorKind::RobotsUnreachable => Duration::from_secs(15 * 60),
        NetworkErrorKind::HttpStatus(429) => Duration::from_secs(10 * 60),
        NetworkErrorKind::HttpStatus(503) | NetworkErrorKind::HttpStatus(504) => {
            Duration::from_secs(15 * 60)
        }
        NetworkErrorKind::HttpStatus(403) => Duration::from_secs(2 * 60),
        NetworkErrorKind::HttpStatus(408)
        | NetworkErrorKind::HttpStatus(425)
        | NetworkErrorKind::HttpStatus(500)
        | NetworkErrorKind::HttpStatus(502)
        | NetworkErrorKind::Timeout
        | NetworkErrorKind::Connect
        | NetworkErrorKind::DnsTimeout
        | NetworkErrorKind::DnsResolution
        | NetworkErrorKind::Request
        | NetworkErrorKind::ConnectionDropped
        | NetworkErrorKind::RobotsConnectionDropped
        | NetworkErrorKind::BotChallenge
        | NetworkErrorKind::Unknown => Duration::from_secs(5 * 60),
        NetworkErrorKind::HttpStatus(_) => Duration::from_secs(24 * 60 * 60),
    }
}

/// Terminal statuses that reject the crawler or its request as such rather
/// than one page, so the same answer from several distinct URLs means the
/// ListingSource fails uniformly. HTTP 404 and 410 are product removals and never
/// belong here.
pub fn is_crawler_rejection_status(status: u16) -> bool {
    matches!(status, 401 | 403 | 405 | 418 | 421 | 451 | 501)
}

/// The HTTP statuses a product page answers on its own, rather than the shop for all its pages
/// or for the crawler: 500 and 502, which stay URL-scoped unless a burst of them opens the
/// `HTTP_5XX_BURST` scrape circuit, and every other 4xx and 5xx no rule of its own covers. 404
/// and 410 are removals; 408, 425, 429, 503 and 504 are transient or shop-wide answers with a
/// cooldown of their own, and the [crawler-rejection statuses](is_crawler_rejection_status)
/// refuse the crawler (`docs/crawler/scheduling-and-retries.md#fetch-retries`).
pub fn is_page_error_status(status: u16) -> bool {
    (400..=599).contains(&status)
        && !matches!(status, 404 | 408 | 410 | 425 | 429 | 503 | 504)
        && !is_crawler_rejection_status(status)
}

/// The consecutive [page errors](is_page_error_status) after which a product URL is parked.
/// With the doubling retry from five minutes a run of 500s spans about 42 hours, so a shop's bad
/// day does not park its pages; statuses retried daily span ten days.
pub const PAGE_ERROR_PARK_THRESHOLD: u32 = 10;

/// How long a parked product URL waits before its next fetch, which parks it again unless the
/// page answers.
pub const PARKED_PAGE_RETRY_DELAY: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// When a product URL whose fetch failed is fetched again
/// (`docs/crawler/scheduling-and-retries.md#fetch-retries`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlRetry {
    /// After the cooldown.
    After(Duration),
    /// The page has answered [`PAGE_ERROR_PARK_THRESHOLD`] page errors in a row, this one
    /// included, `page_errors` in all: it is fetched again only after
    /// [`PARKED_PAGE_RETRY_DELAY`].
    Parked { page_errors: u32 },
}

impl UrlRetry {
    pub fn delay(self) -> Duration {
        match self {
            Self::After(cooldown) => cooldown,
            Self::Parked { .. } => PARKED_PAGE_RETRY_DELAY,
        }
    }
}

/// The retry of a product URL whose fetch failed with `kind` after `prior_page_errors`
/// consecutive [page errors](is_page_error_status). Every other failure keeps the
/// [cooldown of its kind](durable_retry_cooldown_for); a page error doubles it for each one
/// before it in the run, capped at a day, and parks the URL once the run reaches
/// [`PAGE_ERROR_PARK_THRESHOLD`].
pub fn url_retry_after_fetch_failure(kind: NetworkErrorKind, prior_page_errors: u32) -> UrlRetry {
    let cooldown = durable_retry_cooldown_for(kind);
    if !matches!(kind, NetworkErrorKind::HttpStatus(status) if is_page_error_status(status)) {
        return UrlRetry::After(cooldown);
    }
    let page_errors = prior_page_errors.saturating_add(1);
    if page_errors >= PAGE_ERROR_PARK_THRESHOLD {
        return UrlRetry::Parked { page_errors };
    }
    UrlRetry::After(exponential_cooldown(
        cooldown,
        page_errors,
        MAX_EXPONENTIAL_COOLDOWN,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::local_tls;
    use reqwest::header::HeaderValue;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn location_text_should_join_to_a_percent_encoded_url_when_the_target_is_raw_utf8() {
        let location = HeaderValue::from_bytes("/products/好樣本".as_bytes()).unwrap();
        let base = Url::parse("https://shop.example/collections/all/products/x").unwrap();

        let target = base.join(&location_text(&location)).unwrap();

        assert_eq!(
            target.as_str(),
            "https://shop.example/products/%E5%A5%BD%E6%A8%A3%E6%9C%AC"
        );
    }

    fn redirect(
        current: &Url,
        status: u16,
        location: Option<&[u8]>,
    ) -> Result<Url, PublicTargetError> {
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(location) = location {
            headers.insert(
                reqwest::header::LOCATION,
                HeaderValue::from_bytes(location).unwrap(),
            );
        }
        redirect_target(
            current,
            reqwest::StatusCode::from_u16(status).unwrap(),
            &headers,
        )
    }

    #[test]
    fn redirect_target_should_follow_a_location_of_raw_euc_kr_bytes() {
        let current =
            Url::parse("https://www.nordicpark.co.kr/shop/shopdetail.html?branduid=1").unwrap();

        let target = redirect(&current, 302, Some(b"/shop/main.html?word=\xb0\xa1"));

        assert_eq!(
            target.map(|url| url.to_string()),
            Ok("https://www.nordicpark.co.kr/shop/main.html?word=%B0%A1".to_owned())
        );
    }

    /// A Location that is no URL is quoted up to its query, which may carry a session or login
    /// token the crawler must not log.
    #[test]
    fn redirect_target_should_quote_no_query_of_a_location_that_is_no_url() {
        let current = Url::parse("https://shop.example/item/1").unwrap();

        let refused = redirect(
            &current,
            302,
            Some(b"https://[::1/login?session=s3cr3t#t0k3n"),
        )
        .unwrap_err()
        .to_string();

        assert!(
            refused.contains("HTTP 302 Location `https://[::1/login`"),
            "{refused}"
        );
        assert!(
            !refused.contains("s3cr3t") && !refused.contains("t0k3n"),
            "{refused}"
        );
    }

    /// A refusal names the status and what the header held, so a recorded failure says why.
    #[test]
    fn redirect_target_should_name_the_status_of_a_redirect_without_a_location() {
        let current = Url::parse("https://shop.example/item/1").unwrap();

        let refused = redirect(&current, 304, None).unwrap_err();

        assert_eq!(
            refused.to_string(),
            "redirect target is invalid: HTTP 304 without a Location header"
        );
    }

    /// A Korean shop sends its EUC-KR bytes raw; they go back to it percent-encoded as they were.
    #[test]
    fn location_text_should_percent_encode_the_bytes_of_a_target_that_is_not_utf8() {
        let location =
            HeaderValue::from_bytes(b"/shop/shopdetail.html?branduid=1&search=\xc3\xbb\xb5\xbf")
                .unwrap();
        let base =
            Url::parse("https://www.nordicpark.co.kr/shop/shopdetail.html?branduid=1").unwrap();

        let target = base.join(&location_text(&location)).unwrap();

        assert_eq!(
            target.as_str(),
            "https://www.nordicpark.co.kr/shop/shopdetail.html?branduid=1&search=%C3%BB%B5%BF"
        );
    }

    /// Every request to a shop identifies the crawler and sends the crawler request headers and
    /// the transfer encodings the shop-body reader decodes, nothing else; the scraper, image
    /// probes and review inspection all build their clients from this base.
    #[tokio::test]
    async fn shop_client_builder_should_send_the_crawler_identity_and_request_headers() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0; 4096];
            let read = socket.read(&mut request).await.unwrap();
            let _ = socket
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            String::from_utf8_lossy(&request[..read]).into_owned()
        });

        let client = shop_client_builder(RequestTimeouts::uniform(Duration::from_secs(5)))
            .unwrap()
            .build()
            .unwrap();
        client
            .get(format!("http://{addr}/robots.txt"))
            .send()
            .await
            .unwrap();

        let request = server.await.unwrap();
        let headers = request
            .lines()
            .skip(1)
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.trim()))
            .filter(|(name, _)| name != "host")
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            headers,
            std::collections::BTreeMap::from([
                ("accept".to_owned(), crate::network::CRAWLER_ACCEPT),
                ("accept-encoding".to_owned(), "gzip,br"),
                ("user-agent".to_owned(), crate::network::CRAWLER_USER_AGENT),
            ])
        );
    }

    /// Certificate verification stays on with the platform trust store, and
    /// the failure names its cause instead of only `error sending request`.
    #[tokio::test]
    async fn crawler_client_builder_should_reject_an_untrusted_certificate_with_its_cause() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut connection = rustls::ServerConnection::new(local_tls::server_config()).unwrap();
            // The client aborts the handshake once it has seen the certificate.
            while connection.is_handshaking() && connection.complete_io(&mut socket).is_ok() {}
        });

        let error = crawler_client_builder(RequestTimeouts::uniform(Duration::from_secs(5)))
            .unwrap()
            .resolve("localhost", addr)
            .build()
            .unwrap()
            .get(format!("https://localhost:{}/", addr.port()))
            .send()
            .await
            .unwrap_err();
        server.join().unwrap();

        assert_eq!(classify_reqwest_error(&error), NetworkErrorKind::Connect);
        let details = error_with_sources(&error);
        assert!(details.contains("UnknownIssuer"), "{details}");
    }

    /// What a crawler request to a local server that reads the request and closes the
    /// connection without an answer fails with; `tls` serves it over TLS and closes the TCP
    /// connection without `close_notify`, as nginx's `return 444` does.
    async fn request_to_a_server_that_drops_it(tls: bool) -> reqwest::Error {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            use std::io::Read;
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0_u8; 1024];
            if !tls {
                let _ = socket.read(&mut request);
                return;
            }
            let mut connection = rustls::ServerConnection::new(local_tls::server_config()).unwrap();
            while connection.complete_io(&mut socket).is_ok()
                && connection.reader().read(&mut request).is_err()
            {}
        });

        let scheme = if tls { "https" } else { "http" };
        let error = crawler_client_builder(RequestTimeouts::uniform(Duration::from_secs(5)))
            .unwrap()
            .use_preconfigured_tls(local_tls::client_config())
            .resolve("localhost", addr)
            .build()
            .unwrap()
            .get(format!("{scheme}://localhost:{}/robots.txt", addr.port()))
            .send()
            .await
            .unwrap_err();
        server.join().unwrap();
        error
    }

    #[tokio::test]
    async fn should_classify_a_connection_closed_without_an_answer_as_dropped() {
        for tls in [false, true] {
            let error = request_to_a_server_that_drops_it(tls).await;

            assert_eq!(
                classify_reqwest_error(&error),
                NetworkErrorKind::ConnectionDropped,
                "tls={tls}: {}",
                error_with_sources(&error)
            );
        }
    }

    /// One dropped connection is a transient fault: it is retried inline and after the transient
    /// cooldown, and counts towards the circuit without opening it on its own.
    #[test]
    fn should_retry_a_dropped_connection_and_count_it_as_sustained_circuit_evidence() {
        assert_eq!(
            action_for(NetworkErrorKind::ConnectionDropped),
            NetworkAction::Retry
        );
        assert_eq!(
            action_for(NetworkErrorKind::RobotsConnectionDropped),
            NetworkAction::Terminal,
            "a robots.txt failure is never retried inline"
        );
        for kind in [
            NetworkErrorKind::ConnectionDropped,
            NetworkErrorKind::RobotsConnectionDropped,
        ] {
            assert_eq!(
                durable_retry_cooldown_for(kind),
                durable_retry_cooldown_for(NetworkErrorKind::Timeout)
            );
            assert_eq!(
                domain_failure_kind(kind),
                Some(DomainFailureKind::ConnectionDropped)
            );
            assert!(!kind.is_robots_refusal(), "the shop was reached");
            assert!(!should_adapt_domain_delay(kind));
        }
        assert!(!DomainFailureKind::ConnectionDropped.opens_on_first_failure());
        assert!(!DomainFailureKind::ConnectionDropped.is_slow_host());
    }

    #[test]
    fn should_cool_dropped_connections_down_for_thirty_minutes_growing_per_opening() {
        assert_eq!(
            domain_cooldown(DomainFailureKind::ConnectionDropped, 2, None),
            Duration::from_secs(60 * 60)
        );
        assert_eq!(
            domain_cooldown(DomainFailureKind::ConnectionDropped, 3, None),
            Duration::from_secs(2 * 60 * 60)
        );
    }

    #[test]
    fn should_mark_404_as_terminal_removed() {
        assert_eq!(
            action_for(NetworkErrorKind::HttpStatus(404)),
            NetworkAction::TerminalRemoved
        );
    }

    #[test]
    fn should_mark_410_as_terminal_removed() {
        assert_eq!(
            action_for(NetworkErrorKind::HttpStatus(410)),
            NetworkAction::TerminalRemoved
        );
    }

    #[test]
    fn should_retry_503() {
        assert_eq!(
            action_for(NetworkErrorKind::HttpStatus(503)),
            NetworkAction::Retry
        );
    }

    #[test]
    fn should_retry_403() {
        assert_eq!(
            action_for(NetworkErrorKind::HttpStatus(403)),
            NetworkAction::Retry
        );
    }

    #[test]
    fn should_calculate_durable_cooldown_403_for_two_minutes() {
        assert_eq!(
            durable_retry_cooldown_for(NetworkErrorKind::HttpStatus(403)),
            Duration::from_secs(2 * 60)
        );
    }

    #[test]
    fn should_retry_a_bot_challenge_after_the_transient_cooldown_and_not_inline() {
        assert_eq!(
            action_for(NetworkErrorKind::BotChallenge),
            NetworkAction::Terminal
        );
        assert_eq!(
            durable_retry_cooldown_for(NetworkErrorKind::BotChallenge),
            durable_retry_cooldown_for(NetworkErrorKind::Timeout)
        );
    }

    #[test]
    fn should_retry_a_page_directive_refusal_after_a_day_and_not_inline() {
        assert_eq!(
            action_for(NetworkErrorKind::PageDirectiveDisallowed),
            NetworkAction::Terminal
        );
        assert_eq!(
            durable_retry_cooldown_for(NetworkErrorKind::PageDirectiveDisallowed),
            Duration::from_secs(24 * 60 * 60)
        );
        assert!(!NetworkErrorKind::PageDirectiveDisallowed.is_robots_refusal());
        assert!(NetworkErrorKind::PageDirectiveDisallowed.is_robots_rules_refusal());
    }

    #[test]
    fn should_retry_timeout() {
        assert_eq!(action_for(NetworkErrorKind::Timeout), NetworkAction::Retry);
    }

    #[test]
    fn should_identify_retryable_network_failures() {
        assert!(is_retryable_network_failure(NetworkErrorKind::Timeout));
        assert!(is_retryable_network_failure(NetworkErrorKind::Connect));
        assert!(is_retryable_network_failure(NetworkErrorKind::Request));
        assert!(is_retryable_network_failure(NetworkErrorKind::HttpStatus(
            429
        )));
        assert!(is_retryable_network_failure(NetworkErrorKind::HttpStatus(
            500
        )));
        assert!(is_retryable_network_failure(NetworkErrorKind::HttpStatus(
            503
        )));
    }

    #[test]
    fn should_adapt_domain_delay_for_domain_health_signals() {
        assert!(should_adapt_domain_delay(NetworkErrorKind::Timeout));
        assert!(should_adapt_domain_delay(NetworkErrorKind::Connect));
        assert!(should_adapt_domain_delay(NetworkErrorKind::HttpStatus(408)));
        assert!(should_adapt_domain_delay(NetworkErrorKind::HttpStatus(429)));
        assert!(should_adapt_domain_delay(NetworkErrorKind::HttpStatus(503)));
        assert!(should_adapt_domain_delay(NetworkErrorKind::HttpStatus(504)));
    }

    #[test]
    fn should_classify_dns_failures_without_treating_server_errors_as_domain_failures() {
        assert_eq!(
            network_error_kind_for_public_target_error(PublicTargetError::ResolutionTimeout),
            NetworkErrorKind::DnsTimeout
        );
        assert_eq!(
            network_error_kind_for_public_target_error(PublicTargetError::Resolution),
            NetworkErrorKind::DnsResolution
        );
        assert_eq!(domain_failure_kind(NetworkErrorKind::HttpStatus(500)), None);
        assert_eq!(
            domain_failure_kind(NetworkErrorKind::HttpStatus(503)),
            Some(DomainFailureKind::Http503)
        );
    }

    #[test]
    fn should_parse_delta_and_http_date_retry_after_values() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert_eq!(
            parse_retry_after_at(&HeaderValue::from_static("120"), now),
            Some(Duration::from_secs(120))
        );

        let future = httpdate::fmt_http_date(SystemTime::UNIX_EPOCH + Duration::from_secs(1_090));
        let future = HeaderValue::from_str(&future).expect("valid HTTP date header");
        assert_eq!(
            parse_retry_after_at(&future, now),
            Some(Duration::from_secs(90))
        );
        assert_eq!(
            parse_retry_after_at(&HeaderValue::from_static("not-a-delay"), now),
            None
        );
    }

    #[test]
    fn should_exponentially_backoff_scrape_circuits_and_cap_retry_after() {
        assert_eq!(
            domain_cooldown(DomainFailureKind::Http429, 1, None),
            Duration::from_secs(10 * 60)
        );
        assert_eq!(
            domain_cooldown(DomainFailureKind::Http429, 2, None),
            Duration::from_secs(20 * 60)
        );
        assert_eq!(
            domain_cooldown(
                DomainFailureKind::Http429,
                1,
                Some(Duration::from_secs(2 * 60 * 60))
            ),
            Duration::from_secs(2 * 60 * 60)
        );
        assert_eq!(
            domain_cooldown(
                DomainFailureKind::Http429,
                99,
                Some(Duration::from_secs(48 * 60 * 60))
            ),
            Duration::from_secs(24 * 60 * 60)
        );
    }

    #[test]
    fn should_cool_a_status_burst_down_for_thirty_minutes_growing_per_burst() {
        assert_eq!(
            domain_cooldown(DomainFailureKind::HttpStatusBurst, 1, None),
            Duration::from_secs(30 * 60)
        );
        assert_eq!(
            domain_cooldown(DomainFailureKind::HttpStatusBurst, 2, None),
            Duration::from_secs(60 * 60)
        );
    }

    #[test]
    fn should_use_fifteen_minute_base_cooldown_for_http_504() {
        assert_eq!(
            DomainFailureKind::Http504.base_cooldown(),
            Duration::from_secs(15 * 60)
        );
    }

    #[test]
    fn should_not_adapt_domain_delay_for_url_scoped_retryable_failures() {
        assert!(!should_adapt_domain_delay(NetworkErrorKind::Request));
        assert!(!should_adapt_domain_delay(NetworkErrorKind::HttpStatus(
            425
        )));
        assert!(!should_adapt_domain_delay(NetworkErrorKind::HttpStatus(
            500
        )));
        assert!(!should_adapt_domain_delay(NetworkErrorKind::HttpStatus(
            502
        )));
    }

    #[test]
    fn should_not_identify_terminal_network_failures_as_retryable() {
        assert!(!is_retryable_network_failure(NetworkErrorKind::HttpStatus(
            404
        )));
        assert!(!is_retryable_network_failure(NetworkErrorKind::HttpStatus(
            410
        )));
        assert!(!is_retryable_network_failure(NetworkErrorKind::HttpStatus(
            418
        )));
        assert!(!is_retryable_network_failure(NetworkErrorKind::Unknown));
    }

    #[test]
    fn should_calculate_short_inline_retry_backoff_exponentially_with_cap() {
        let policy = RetryPolicy {
            max_attempts: 3,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_millis(250),
        };

        assert_eq!(
            inline_retry_backoff_for(policy, 1),
            Duration::from_millis(100)
        );
        assert_eq!(
            inline_retry_backoff_for(policy, 2),
            Duration::from_millis(200)
        );
        assert_eq!(
            inline_retry_backoff_for(policy, 3),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn should_cap_default_inline_retry_backoff_at_two_seconds() {
        let policy = RetryPolicy::default();

        assert_eq!(inline_retry_backoff_for(policy, 3), Duration::from_secs(2));
    }

    #[test]
    fn should_reject_ip_literals_userinfo_and_nonstandard_ports() {
        for raw_url in [
            "http://127.0.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/",
            "https://user:password@example.com/",
            "https://example.com:8080/",
        ] {
            let url = Url::parse(raw_url).unwrap();
            assert!(
                validate_public_http_url(&url).is_err(),
                "{raw_url} must be rejected"
            );
        }
    }

    #[rstest::rstest]
    #[case::single_dot("http://./a.jpg")]
    #[case::several_dots("https://.../a.jpg")]
    #[case::dots_with_a_port("https://..:443/")]
    fn should_reject_a_host_made_only_of_dots(#[case] raw_url: &str) {
        let url = Url::parse(raw_url).unwrap();

        assert!(matches!(
            validate_public_http_url(&url),
            Err(PublicTargetError::InvalidUrl)
        ));
    }

    #[test]
    fn should_accept_a_fully_qualified_host_with_a_trailing_dot() {
        let url = Url::parse("https://example.com./a.jpg").unwrap();

        assert_eq!(
            validate_public_http_url(&url).unwrap(),
            ("example.com.", 443)
        );
    }

    #[test]
    fn should_reject_private_special_use_and_mixed_addresses() {
        for raw_address in [
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "192.168.1.1",
            "::1",
            "::ffff:1.1.1.1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "2001:db8::1",
            "4000::1",
            "6000::1",
            "8000::1",
            "a000::1",
            "c000::1",
            "e000::1",
            "64:ff9b:1::1",
            "100:0:0:1::1",
            "3fff::1",
            "5f00::1",
        ] {
            assert!(
                !is_publicly_routable_ip(raw_address.parse().unwrap()),
                "{raw_address} must be rejected"
            );
        }
        assert!(is_publicly_routable_ip("1.1.1.1".parse().unwrap()));
        assert!(is_publicly_routable_ip(
            "2606:4700:4700::1111".parse().unwrap()
        ));
        let public = SocketAddr::from(([1, 1, 1, 1], 443));
        let private = SocketAddr::from(([10, 0, 0, 1], 443));
        assert!(is_publicly_routable_ip(public.ip()));
        assert!(
            ![public, private]
                .iter()
                .all(|address| is_publicly_routable_ip(address.ip()))
        );
    }

    #[test]
    fn should_keep_public_neighbors_of_special_use_prefixes_routable() {
        for raw_address in [
            "192.1.0.1",
            "192.2.0.1",
            "198.50.0.1",
            "198.52.0.1",
            "203.1.0.1",
        ] {
            assert!(
                is_publicly_routable_ip(raw_address.parse().unwrap()),
                "{raw_address} must not be rejected by a broad octet rule"
            );
        }
    }

    #[test]
    fn should_match_only_bare_and_www_host_variants() {
        let bare = Url::parse("https://example.com/products/1").unwrap();
        let www = Url::parse("https://www.example.com/products/1").unwrap();
        let subdomain = Url::parse("https://catalog.example.com/products/1").unwrap();

        assert!(is_same_or_www_host(&bare, &www));
        assert_eq!(canonical_crawl_host("Example.COM."), "example.com");
        assert_eq!(canonical_crawl_host("www.example.com"), "example.com");
        assert!(url_on_crawl_host(&www, "example.com"));
        assert!(!is_same_or_www_host(&bare, &subdomain));
        assert!(!url_on_crawl_host(&subdomain, "example.com"));
    }

    /// A product URL the shop answers with a page error on every fetch is retried with a growing
    /// delay and then parked, instead of indefinitely (#2890).
    mod url_retry {
        use super::*;

        const FIVE_MINUTES: Duration = Duration::from_secs(5 * 60);
        const ONE_DAY: Duration = Duration::from_secs(24 * 60 * 60);

        #[test]
        fn should_take_only_statuses_a_page_answers_on_its_own_as_page_errors() {
            for status in [400, 406, 409, 414, 422, 500, 502, 505, 520] {
                assert!(is_page_error_status(status), "{status}");
            }
            for status in [
                200, 301, 401, 403, 404, 405, 408, 410, 418, 421, 425, 429, 451, 501, 503, 504,
            ] {
                assert!(!is_page_error_status(status), "{status}");
            }
        }

        #[test]
        fn should_retry_a_single_server_error_after_the_transient_cooldown() {
            assert_eq!(
                url_retry_after_fetch_failure(NetworkErrorKind::HttpStatus(500), 0),
                UrlRetry::After(FIVE_MINUTES)
            );
            assert_eq!(
                url_retry_after_fetch_failure(NetworkErrorKind::HttpStatus(502), 0),
                UrlRetry::After(FIVE_MINUTES)
            );
        }

        #[test]
        fn should_double_the_delay_for_each_server_error_before_it_in_the_run() {
            let delays = (0..PAGE_ERROR_PARK_THRESHOLD - 1)
                .map(|prior| {
                    url_retry_after_fetch_failure(NetworkErrorKind::HttpStatus(500), prior).delay()
                })
                .collect::<Vec<_>>();

            let expected = (0..PAGE_ERROR_PARK_THRESHOLD - 1)
                .map(|prior| FIVE_MINUTES * (1 << prior))
                .collect::<Vec<_>>();
            assert_eq!(delays, expected);
            let run_before_parking: Duration = delays.iter().sum();
            assert!(run_before_parking > ONE_DAY);
        }

        #[test]
        fn should_retry_another_page_error_daily_until_the_run_parks_it() {
            for prior in 0..PAGE_ERROR_PARK_THRESHOLD - 1 {
                assert_eq!(
                    url_retry_after_fetch_failure(NetworkErrorKind::HttpStatus(400), prior),
                    UrlRetry::After(ONE_DAY),
                    "{prior}"
                );
            }
            assert_eq!(
                url_retry_after_fetch_failure(
                    NetworkErrorKind::HttpStatus(400),
                    PAGE_ERROR_PARK_THRESHOLD - 1
                ),
                UrlRetry::Parked {
                    page_errors: PAGE_ERROR_PARK_THRESHOLD
                }
            );
        }

        #[test]
        fn should_park_the_url_when_the_run_reaches_the_threshold() {
            let retry = url_retry_after_fetch_failure(
                NetworkErrorKind::HttpStatus(500),
                PAGE_ERROR_PARK_THRESHOLD - 1,
            );

            assert_eq!(
                retry,
                UrlRetry::Parked {
                    page_errors: PAGE_ERROR_PARK_THRESHOLD
                }
            );
            assert_eq!(retry.delay(), PARKED_PAGE_RETRY_DELAY);
        }

        #[test]
        fn should_park_again_when_a_parked_url_still_answers_a_page_error() {
            assert_eq!(
                url_retry_after_fetch_failure(
                    NetworkErrorKind::HttpStatus(502),
                    PAGE_ERROR_PARK_THRESHOLD,
                ),
                UrlRetry::Parked {
                    page_errors: PAGE_ERROR_PARK_THRESHOLD + 1
                }
            );
        }

        #[test]
        fn should_keep_the_cooldown_of_every_other_failure_kind_whatever_the_run() {
            for kind in [
                NetworkErrorKind::HttpStatus(503),
                NetworkErrorKind::HttpStatus(504),
                NetworkErrorKind::HttpStatus(429),
                NetworkErrorKind::HttpStatus(403),
                NetworkErrorKind::HttpStatus(501),
                NetworkErrorKind::Timeout,
                NetworkErrorKind::BotChallenge,
            ] {
                assert_eq!(
                    url_retry_after_fetch_failure(kind, 50),
                    UrlRetry::After(durable_retry_cooldown_for(kind)),
                    "{kind:?}"
                );
            }
        }
    }
}
