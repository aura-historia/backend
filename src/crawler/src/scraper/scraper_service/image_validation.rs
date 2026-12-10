use crate::network::pinned_clients::{PinnedClient, pinned_client};
use crate::network::policy::{
    CrawlerClientError, PublicTarget, PublicTargetError, RequestTimeouts, classify_reqwest_error,
    error_with_sources, public_http_client, redirect_target, resolve_public_http_target,
    validate_public_http_url,
};
use crate::network::response_body::{ShopBodyError, read_body_prefix};
use crate::scraper::css_selector::rule::split_image_candidate_group;
use crate::scraper::scraper_service::domain::product::count_image_probe;
use futures::stream::{self, StreamExt};
use regex::regex;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use url::Url;

/// The smallest image capture keeps, about 200×150 in either orientation: small archive photos
/// such as a 228×200 product shot pass, while icons, badges, logo strips and 150×150 or smaller
/// thumbnails stay below it. Larger shop resizes, such as a 300×300 catalogue thumbnail, pass, so
/// the first candidate of a group that clears the floor is kept even when a later one is larger.
const MIN_LONGEST_SIDE: usize = 200;
const MIN_SHORTEST_SIDE: usize = 150;
const IMAGE_PROBE_BYTES: &str = "bytes=0-32767";
const IMAGE_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
const IMAGE_PROBE_MAX_REDIRECTS: usize = 3;
/// Image candidate groups of one page validated at once: fewer than the six connections per host a
/// browser opens to load a page's images.
const IMAGE_GROUPS_VALIDATED_AT_ONCE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageValidation {
    Valid,
    Invalid,
    Unknown,
}

#[async_trait::async_trait]
pub(crate) trait ImageValidator: Send + Sync {
    async fn validate(&self, url: &Url) -> ImageValidation;
}

/// The image qualities one cache generation holds. The process validates the images of every page
/// it extracts, millions a day, so an unbounded cache grows with the catalogue until restart; two
/// generations of this size bound it to a few tens of MiB while keeping what was probed recently.
const IMAGE_QUALITY_CACHE_GENERATION: usize = 50_000;

pub(crate) struct ReqwestImageValidator {
    cache: Mutex<QualityCache>,
}

impl ReqwestImageValidator {
    pub(crate) fn new() -> Self {
        Self::with_generation_capacity(IMAGE_QUALITY_CACHE_GENERATION)
    }

    fn with_generation_capacity(capacity: usize) -> Self {
        Self {
            cache: Mutex::new(QualityCache::new(capacity)),
        }
    }
}

/// A bounded cache of decided image qualities in two generations: lookups read the current
/// generation, then the previous one, and promote what they find there. Once the current
/// generation is full it becomes the previous one, so the cache holds at most twice `capacity`
/// entries and forgets the URLs no page used for a whole generation.
struct QualityCache {
    capacity: usize,
    current: HashMap<String, ImageValidation>,
    previous: HashMap<String, ImageValidation>,
}

impl QualityCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            current: HashMap::new(),
            previous: HashMap::new(),
        }
    }

    fn get(&mut self, url: &str) -> Option<ImageValidation> {
        if let Some(validation) = self.current.get(url) {
            return Some(*validation);
        }
        let validation = self.previous.remove(url)?;
        self.insert(url.to_owned(), validation);
        Some(validation)
    }

    fn insert(&mut self, url: String, validation: ImageValidation) {
        if self.current.len() >= self.capacity && !self.current.contains_key(&url) {
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(url, validation);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.current.len() + self.previous.len()
    }
}

impl Default for ReqwestImageValidator {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl ImageValidator for ReqwestImageValidator {
    async fn validate(&self, url: &Url) -> ImageValidation {
        // Quality may be cached, but target safety is checked for every acceptance.
        // DNS answers can change after a prior successful image probe.
        let target = match resolve_public_http_target(url, IMAGE_PROBE_TIMEOUT).await {
            Ok(target) => target,
            Err(error) => return image_validation_for_target_error(error),
        };

        self.cached_quality(url, || image_quality(url, &target))
            .await
    }
}

impl ReqwestImageValidator {
    /// Returns the cached quality of `url`, or runs `probe` and caches its
    /// result unless it is `Unknown`. An unknown size usually comes from a
    /// transient probe failure, and a thumbnail-named image of unknown size is
    /// discarded, so caching it would drop the image until the process restarts.
    async fn cached_quality<F, Fut>(&self, url: &Url, probe: F) -> ImageValidation
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = ImageValidation>,
    {
        if let Some(cached) = self.cache.lock().expect("cache lock").get(url.as_str()) {
            return cached;
        }

        let validation = probe().await;
        if validation != ImageValidation::Unknown {
            self.cache
                .lock()
                .expect("cache lock")
                .insert(url.as_str().to_owned(), validation);
        }
        validation
    }
}

/// Decides an image's quality from the size its URL gives, or else from a probe of `target`, the
/// checked resolution of the URL's host.
async fn image_quality(url: &Url, target: &PublicTarget) -> ImageValidation {
    match ImageUrlHint::of(url) {
        ImageUrlHint::Dimensions(validation) => validation,
        ImageUrlHint::ThumbnailName | ImageUrlHint::NoHint => {
            probe_image_dimensions(url, target).await
        }
    }
}

/// Resolves each ordered image candidate group against `base_url` and keeps the
/// first candidate of each group that passes validation, without duplicates. An
/// empty result means the page has no usable image; it is not a failure.
///
/// Up to [`IMAGE_GROUPS_VALIDATED_AT_ONCE`] groups are validated at once, as a
/// browser loads a page's images; the candidates of one group are still tried in
/// order, and the kept images keep the order of their groups.
pub(crate) async fn filter_valid_image_urls(
    raw_images: Vec<String>,
    base_url: &Url,
    validator: &dyn ImageValidator,
) -> Vec<String> {
    let first_valid_candidates: Vec<Option<String>> = stream::iter(raw_images)
        .map(|raw| async move { first_valid_candidate(&raw, base_url, validator).await })
        .buffered(IMAGE_GROUPS_VALIDATED_AT_ONCE)
        .collect()
        .await;

    let mut seen = HashSet::new();
    first_valid_candidates
        .into_iter()
        .flatten()
        .filter(|normalized| seen.insert(normalized.clone()))
        .collect()
}

/// The first candidate of the image candidate group `raw` that passes validation,
/// resolved against `base_url` and normalized.
async fn first_valid_candidate(
    raw: &str,
    base_url: &Url,
    validator: &dyn ImageValidator,
) -> Option<String> {
    for raw_candidate in split_image_candidate_group(raw) {
        let Some(resolved) = resolve_image_candidate(raw_candidate, base_url) else {
            tracing::debug!("Discarding invalid image URL candidate");
            continue;
        };

        // Security validation always runs first. The URL hint may then
        // discard a target without replacing that result.
        let validation = ImageUrlHint::of(&resolved).settle(validator.validate(&resolved).await);
        match validation {
            ImageValidation::Invalid => {}
            ImageValidation::Valid | ImageValidation::Unknown => return Some(resolved.to_string()),
        }
    }
    None
}

/// Keeps the images [`filter_valid_image_urls`] would keep if DNS resolution and
/// the probe accepted every image, for offline schema ranking and the schema
/// matrix, which have no network access: the first candidate of each ordered
/// image candidate group, without duplicates, that passes the checks a URL alone
/// decides. A URL that capture's target check rejects (scheme, credentials, IP
/// literal, port) or whose own dimensions show a small image is therefore
/// rejected as at capture, while a URL that gives no size counts, `thumb`-named
/// or not, because only the capture-time probe can read its size.
pub(crate) fn filter_image_urls_offline(raw_images: &[String], base_url: &Url) -> Vec<String> {
    let mut seen = HashSet::new();
    raw_images
        .iter()
        .filter_map(|raw_image| {
            split_image_candidate_group(raw_image)
                .into_iter()
                .filter_map(|raw_candidate| resolve_image_candidate(raw_candidate, base_url))
                .find(passes_url_checks)
                .map(String::from)
        })
        .filter(|image_url| seen.insert(image_url.clone()))
        .collect()
}

/// Whether `url` passes the image checks that need no network access: the
/// target check that capture runs before resolving the host, and the dimensions
/// the URL itself gives.
fn passes_url_checks(url: &Url) -> bool {
    validate_public_http_url(url).is_ok() && !ImageUrlHint::of(url).rejects_by_itself()
}

/// Resolves one raw image candidate against the page URL. `None` means the
/// candidate is not a usable URL.
fn resolve_image_candidate(raw_candidate: &str, base_url: &Url) -> Option<Url> {
    let trimmed = raw_candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    Url::parse(trimmed).or_else(|_| base_url.join(trimmed)).ok()
}

/// What an image URL's text says about the image before any probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageUrlHint {
    /// Query `w`/`h` or `width`/`height`, or path dimensions such as
    /// `-300x200.`, give the image's size.
    Dimensions(ImageValidation),
    /// The URL gives no size and names a thumbnail. Shops also name full-size
    /// uploads this way, so only a probe that reads the size decides.
    ThumbnailName,
    /// The URL gives no size and no other hint.
    NoHint,
}

impl ImageUrlHint {
    fn of(url: &Url) -> Self {
        if let Some((width, height)) =
            dimensions_from_query(url).or_else(|| dimensions_from_path(url.path()))
        {
            return Self::Dimensions(validation_for_dimensions(width, height));
        }
        if names_thumbnail(url) {
            return Self::ThumbnailName;
        }
        Self::NoHint
    }

    /// Combines the hint with the validator's result. The hint can only
    /// reject an image, never accept one the validator rejected.
    fn settle(self, validation: ImageValidation) -> ImageValidation {
        match (self, validation) {
            (Self::Dimensions(ImageValidation::Invalid), _) => ImageValidation::Invalid,
            // An image of unknown size is normally kept, but a thumbnail-named
            // one may really be a thumbnail. Rejecting it lets a later
            // candidate of the same group take its place.
            (Self::ThumbnailName, ImageValidation::Unknown) => ImageValidation::Invalid,
            (_, validation) => validation,
        }
    }

    /// Whether the hint rejects the image even when the validator accepts it,
    /// so the decision needs no network access.
    fn rejects_by_itself(self) -> bool {
        self.settle(ImageValidation::Valid) == ImageValidation::Invalid
    }
}

fn names_thumbnail(url: &Url) -> bool {
    url.as_str().to_ascii_lowercase().contains("thumb")
}

/// Whether an image of `width` by `height` pixels is too small for capture to keep, such as an
/// icon or a loading spinner.
pub(crate) fn is_small_image(width: usize, height: usize) -> bool {
    validation_for_dimensions(width, height) == ImageValidation::Invalid
}

fn validation_for_dimensions(width: usize, height: usize) -> ImageValidation {
    let longest = width.max(height);
    let shortest = width.min(height);
    if longest >= MIN_LONGEST_SIDE && shortest >= MIN_SHORTEST_SIDE {
        ImageValidation::Valid
    } else {
        ImageValidation::Invalid
    }
}

fn dimensions_from_query(url: &Url) -> Option<(usize, usize)> {
    let mut width = None;
    let mut height = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "w" | "width" => width = value.parse::<usize>().ok(),
            "h" | "height" => height = value.parse::<usize>().ok(),
            _ => {}
        }
    }
    Some((width?, height?))
}

fn dimensions_from_path(path: &str) -> Option<(usize, usize)> {
    let captures = regex!(r"(?i)[-_/](\d{2,5})x(\d{2,5})(?:[._/?-]|$)").captures(path)?;
    let width = captures.get(1)?.as_str().parse::<usize>().ok()?;
    let height = captures.get(2)?.as_str().parse::<usize>().ok()?;
    Some((width, height))
}

/// Reads an image's dimensions from its first bytes, requested from `target`, the checked
/// resolution of `url`'s host; each redirect hop resolves and checks its own host.
async fn probe_image_dimensions(url: &Url, target: &PublicTarget) -> ImageValidation {
    count_image_probe();
    let timeouts = RequestTimeouts::uniform(IMAGE_PROBE_TIMEOUT);
    let mut current_url = url.clone();
    let mut redirect_count = 0;
    let response = loop {
        let client = if redirect_count == 0 {
            pinned_client(target, timeouts)
        } else {
            public_http_client(&current_url, timeouts).await
        };
        let client = match client {
            Ok(client) => client,
            Err(CrawlerClientError::Target(error)) => {
                tracing::debug!("Image dimension probe rejected target");
                return image_validation_for_target_error(error);
            }
            Err(error) => {
                tracing::debug!(
                    error = %error_with_sources(&error),
                    "Image dimension probe client unavailable"
                );
                return ImageValidation::Unknown;
            }
        };
        let response = match range_probe(&client, &current_url).send().await {
            Ok(response) => response,
            Err(err) => {
                tracing::debug!(
                    kind = ?classify_reqwest_error(&err),
                    error = %error_with_sources(&err),
                    "Image dimension probe failed"
                );
                return ImageValidation::Unknown;
            }
        };
        if !response.status().is_redirection() {
            break response;
        }
        let next_url = match redirect_target(&current_url, response.status(), response.headers()) {
            Ok(url) => url,
            Err(error) => {
                tracing::debug!("Image dimension probe rejected redirect");
                return image_validation_for_target_error(error);
            }
        };
        if redirect_count == IMAGE_PROBE_MAX_REDIRECTS || current_url == next_url {
            return ImageValidation::Unknown;
        }
        redirect_count += 1;
        current_url = next_url;
    };

    let response = match response.error_for_status() {
        Ok(response) => response,
        Err(err) => {
            tracing::debug!(
                kind = ?classify_reqwest_error(&err),
                "Image dimension probe returned non-success status"
            );
            return ImageValidation::Unknown;
        }
    };

    let bytes = match read_body_prefix(response, PROBE_READ_LIMIT).await {
        Ok(bytes) => bytes,
        Err(ShopBodyError::Transport(err)) => {
            tracing::debug!(
                kind = ?classify_reqwest_error(&err),
                "Image dimension probe body read failed"
            );
            return ImageValidation::Unknown;
        }
        Err(err) => {
            tracing::debug!(error = %err, "Image dimension probe body read failed");
            return ImageValidation::Unknown;
        }
    };

    match imagesize::blob_size(&bytes) {
        Ok(size) => validation_for_dimensions(size.width, size.height),
        Err(_) => {
            tracing::debug!("Image dimension parser could not read probed bytes");
            ImageValidation::Unknown
        }
    }
}

/// The request for the first bytes of an image. It asks for the identity encoding, overriding
/// the transfer encodings the crawler client names: a range applies to the encoded
/// representation, so the first bytes of a compressed image would be a truncated stream that
/// does not decode, not the image header the probe reads its dimensions from.
fn range_probe(client: &PinnedClient, url: &Url) -> reqwest::RequestBuilder {
    client
        .get(url.clone())
        .header(reqwest::header::RANGE, IMAGE_PROBE_BYTES)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
}

fn image_validation_for_target_error(error: PublicTargetError) -> ImageValidation {
    match error {
        // A URL is accepted only after current DNS resolution has established a
        // safe public target. Quality may remain unknown after that point, but
        // unresolved targets must never reach canonical ProductListing state.
        PublicTargetError::InvalidUrl
        | PublicTargetError::IpLiteral
        | PublicTargetError::InvalidPort
        | PublicTargetError::ResolutionTimeout
        | PublicTargetError::Resolution
        | PublicTargetError::UnsafeResolution
        | PublicTargetError::InvalidRedirect(_) => ImageValidation::Invalid,
    }
}

/// How much of an image a dimension probe reads, the bytes its range asks for, through the
/// [shop-body reader](crate::network::response_body) like every shop body.
const PROBE_READ_LIMIT: usize = 32 * 1024;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scraper::css_selector::rule::IMAGE_CANDIDATE_SEPARATOR;
    use rstest::rstest;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StaticValidator {
        validation: ImageValidation,
    }

    #[async_trait::async_trait]
    impl ImageValidator for StaticValidator {
        async fn validate(&self, _: &Url) -> ImageValidation {
            self.validation
        }
    }

    /// Looks `url` up in `validator`'s cache with a probe that returns `probed`
    /// and counts each probe it runs in `probes`.
    async fn cached_quality_with_probe(
        validator: &ReqwestImageValidator,
        url: &Url,
        probed: ImageValidation,
        probes: &AtomicUsize,
    ) -> ImageValidation {
        validator
            .cached_quality(url, || async {
                probes.fetch_add(1, Ordering::SeqCst);
                probed
            })
            .await
    }

    #[tokio::test]
    async fn should_probe_again_after_an_unknown_size_and_serve_decided_sizes_from_cache() {
        let validator = ReqwestImageValidator::new();
        let flaky = Url::parse(THUMBNAIL_NAMED_UPLOAD).unwrap();
        let small = Url::parse("https://example.com/images/badge.jpg").unwrap();
        let probes = AtomicUsize::new(0);
        let lookup = |url, probed| cached_quality_with_probe(&validator, url, probed, &probes);

        assert_eq!(
            lookup(&flaky, ImageValidation::Unknown).await,
            ImageValidation::Unknown
        );
        assert_eq!(
            lookup(&flaky, ImageValidation::Valid).await,
            ImageValidation::Valid
        );
        assert_eq!(
            probes.load(Ordering::SeqCst),
            2,
            "an unknown size is probed again"
        );

        assert_eq!(
            lookup(&flaky, ImageValidation::Invalid).await,
            ImageValidation::Valid
        );
        assert_eq!(
            lookup(&small, ImageValidation::Invalid).await,
            ImageValidation::Invalid
        );
        assert_eq!(
            lookup(&small, ImageValidation::Valid).await,
            ImageValidation::Invalid
        );
        assert_eq!(
            probes.load(Ordering::SeqCst),
            3,
            "valid and invalid sizes are served from the cache"
        );
    }

    #[tokio::test]
    async fn should_bound_the_cache_and_keep_recently_used_images_when_it_fills() {
        let validator = ReqwestImageValidator::with_generation_capacity(2);
        let probes = AtomicUsize::new(0);
        let lookup = |url, probed| cached_quality_with_probe(&validator, url, probed, &probes);
        let images: Vec<Url> = (0..10)
            .map(|n| Url::parse(&format!("https://example.com/images/{n}.jpg")).unwrap())
            .collect();
        let image = |n: usize| &images[n];

        for n in 0..10 {
            lookup(image(n), ImageValidation::Valid).await;
            // Image 0 is used by every page, so it stays cached however many others pass.
            lookup(image(0), ImageValidation::Invalid).await;
        }

        assert!(
            validator.cache.lock().unwrap().len() <= 4,
            "two generations of two entries"
        );
        assert_eq!(
            lookup(image(0), ImageValidation::Invalid).await,
            ImageValidation::Valid,
            "a recently used image is served from the cache"
        );
        let probes_before = probes.load(Ordering::SeqCst);
        assert_eq!(
            lookup(image(1), ImageValidation::Invalid).await,
            ImageValidation::Invalid,
            "an image no page used for a whole generation is probed again"
        );
        assert_eq!(probes.load(Ordering::SeqCst), probes_before + 1);
    }

    /// A range probe asks for the identity encoding on the wire, so the bytes it reads are the
    /// image's own first bytes, while the crawler client names gzip and brotli for pages.
    /// The probe requests the addresses the validator's own resolution checked: the image host
    /// here resolves nowhere, so only a probe that does not resolve it again reads the image.
    #[tokio::test]
    async fn should_probe_the_addresses_the_validator_checked_without_resolving_again() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request).await;
            let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
            png.extend_from_slice(&800_u32.to_be_bytes());
            png.extend_from_slice(&600_u32.to_be_bytes());
            png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&png).await;
        });
        let host = "unresolvable-image-host.invalid";
        let url = Url::parse(&format!("http://{host}:{}/photo.png", address.port())).unwrap();
        let target = PublicTarget {
            host: host.to_owned(),
            addresses: vec![address],
        };

        assert_eq!(
            probe_image_dimensions(&url, &target).await,
            ImageValidation::Valid
        );
    }

    #[tokio::test]
    async fn range_probe_should_ask_for_the_identity_encoding() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!(
            "http://{}/image.jpg",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0, "request ended before its headers");
                request.extend_from_slice(&buffer[..read]);
            }
            socket
                .write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8(request).unwrap().to_ascii_lowercase()
        });
        let timeout = std::time::Duration::from_secs(5);
        let client = PinnedClient::unpooled(
            crate::network::policy::shop_client_builder(RequestTimeouts::uniform(timeout))
                .unwrap()
                .build()
                .unwrap(),
            timeout,
        );

        range_probe(&client, &url).send().await.unwrap();

        let request = server.await.unwrap();
        let mut headers = request
            .lines()
            .filter(|line| line.starts_with("accept-encoding:") || line.starts_with("range:"))
            .collect::<Vec<_>>();
        headers.sort_unstable();
        assert_eq!(
            headers,
            vec!["accept-encoding: identity", "range: bytes=0-32767"]
        );
    }

    #[test]
    fn rejects_small_dimensions_from_path() {
        let url = Url::parse("https://example.com/photo-100x100.jpg").unwrap();
        assert_eq!(
            ImageUrlHint::of(&url),
            ImageUrlHint::Dimensions(ImageValidation::Invalid)
        );
    }

    #[test]
    fn accepts_large_dimensions_from_query() {
        let url = Url::parse("https://example.com/photo.jpg?width=640&height=640").unwrap();
        assert_eq!(
            ImageUrlHint::of(&url),
            ImageUrlHint::Dimensions(ImageValidation::Valid)
        );
    }

    #[tokio::test]
    async fn rejects_private_image_url_even_when_the_path_has_large_dimensions() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec!["http://127.0.0.1/image-800x600.jpg".to_string()],
            &base,
            &ReqwestImageValidator::new(),
        )
        .await;

        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn rejects_metadata_image_url_even_when_query_has_large_dimensions() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec!["http://169.254.169.254/photo.jpg?width=800&height=600".to_string()],
            &base,
            &ReqwestImageValidator::new(),
        )
        .await;

        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn filters_invalid_images_but_keeps_valid_ones() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec![
                "/image-100x100.jpg".to_string(),
                "/image-800x600.jpg".to_string(),
            ],
            &base,
            &StaticValidator {
                validation: ImageValidation::Unknown,
            },
        )
        .await;

        assert_eq!(result, vec!["https://example.com/image-800x600.jpg"]);
    }

    #[tokio::test]
    async fn accepts_first_valid_candidate_from_each_ordered_image_group() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec![
                format!("/image-100x100.jpg{IMAGE_CANDIDATE_SEPARATOR}/image-800x600.jpg"),
                format!("/other-80x80.jpg{IMAGE_CANDIDATE_SEPARATOR}/other-640x480.jpg"),
            ],
            &base,
            &StaticValidator {
                validation: ImageValidation::Unknown,
            },
        )
        .await;

        assert_eq!(
            result,
            vec![
                "https://example.com/image-800x600.jpg",
                "https://example.com/other-640x480.jpg"
            ]
        );
    }

    /// Answers `Valid` after a delay that shrinks with the image number in the path, so later
    /// images finish first, and records the most validations that ran at once.
    #[derive(Default)]
    struct SlowValidator {
        running: AtomicUsize,
        most_at_once: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ImageValidator for SlowValidator {
        async fn validate(&self, url: &Url) -> ImageValidation {
            let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_at_once.fetch_max(running, Ordering::SeqCst);
            let number: u64 = url
                .path()
                .trim_start_matches("/photo-")
                .trim_end_matches(".jpg")
                .parse()
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(100 - number * 10)).await;
            self.running.fetch_sub(1, Ordering::SeqCst);
            ImageValidation::Valid
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_validate_a_pages_image_groups_at_once_and_keep_their_order() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let validator = SlowValidator::default();
        let mut groups: Vec<String> = (0..8).map(|n| format!("/photo-{n}.jpg")).collect();
        groups.push("/photo-2.jpg".to_owned());

        let result = filter_valid_image_urls(groups, &base, &validator).await;

        let expected: Vec<String> = (0..8)
            .map(|n| format!("https://example.com/photo-{n}.jpg"))
            .collect();
        assert_eq!(
            result, expected,
            "group order kept, the repeated image once"
        );
        assert_eq!(
            validator.most_at_once.load(Ordering::SeqCst),
            IMAGE_GROUPS_VALIDATED_AT_ONCE
        );
    }

    #[tokio::test]
    async fn returns_no_image_when_all_images_are_invalid() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec![format!(
                "/image-100x100.jpg{IMAGE_CANDIDATE_SEPARATOR}/image-120x120.jpg"
            )],
            &base,
            &StaticValidator {
                validation: ImageValidation::Unknown,
            },
        )
        .await;

        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn treats_malformed_image_url_candidates_as_invalid() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec!["//".to_string()],
            &base,
            &StaticValidator {
                validation: ImageValidation::Unknown,
            },
        )
        .await;

        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn keeps_valid_fallback_candidate_after_malformed_candidate_in_same_group() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let result = filter_valid_image_urls(
            vec![format!("//{IMAGE_CANDIDATE_SEPARATOR}/image-800x600.jpg")],
            &base,
            &StaticValidator {
                validation: ImageValidation::Unknown,
            },
        )
        .await;

        assert_eq!(result, vec!["https://example.com/image-800x600.jpg"]);
    }

    /// A shop's full-size 768x768 upload whose file name starts with `thumbnail_`.
    const THUMBNAIL_NAMED_UPLOAD: &str =
        "https://example.com/wp-content/uploads/2018/02/thumbnail_IMG_5849_org_l.jpg?fit=768%2C768";

    #[tokio::test]
    async fn should_keep_thumbnail_named_upload_when_its_probe_reads_a_full_size() {
        let base = Url::parse("https://example.com/product/wall-light").unwrap();
        let result = filter_valid_image_urls(
            vec![THUMBNAIL_NAMED_UPLOAD.to_string()],
            &base,
            &StaticValidator {
                validation: ImageValidation::Valid,
            },
        )
        .await;

        assert_eq!(
            ImageUrlHint::of(&Url::parse(THUMBNAIL_NAMED_UPLOAD).unwrap()),
            ImageUrlHint::ThumbnailName,
            "the URL text leaves the decision to the probe"
        );
        assert_eq!(result, vec![THUMBNAIL_NAMED_UPLOAD]);
    }

    #[tokio::test]
    async fn should_fall_back_from_thumbnail_named_candidate_when_its_probe_cannot_read_the_size() {
        let base = Url::parse("https://example.com/product/wall-light").unwrap();
        let unknown_size = StaticValidator {
            validation: ImageValidation::Unknown,
        };

        let with_fallback = filter_valid_image_urls(
            vec![format!(
                "{THUMBNAIL_NAMED_UPLOAD}{IMAGE_CANDIDATE_SEPARATOR}/images/wall-light.jpg"
            )],
            &base,
            &unknown_size,
        )
        .await;
        let alone = filter_valid_image_urls(
            vec![THUMBNAIL_NAMED_UPLOAD.to_string()],
            &base,
            &unknown_size,
        )
        .await;

        assert_eq!(
            with_fallback,
            vec!["https://example.com/images/wall-light.jpg"]
        );
        assert!(alone.is_empty());
    }

    #[tokio::test]
    async fn should_keep_offline_the_images_capture_keeps_when_every_probe_accepts() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let raw_images = vec![
            format!("/image-100x100.jpg{IMAGE_CANDIDATE_SEPARATOR}/image-800x600.jpg"),
            "/photo.jpg?width=1000&height=100&mode=max".to_string(),
            THUMBNAIL_NAMED_UPLOAD.to_string(),
            "//".to_string(),
            "https://example.com/image-800x600.jpg".to_string(),
        ];
        let captured = filter_valid_image_urls(
            raw_images.clone(),
            &base,
            &StaticValidator {
                validation: ImageValidation::Valid,
            },
        )
        .await;

        assert_eq!(
            captured,
            vec![
                "https://example.com/image-800x600.jpg",
                THUMBNAIL_NAMED_UPLOAD
            ],
            "URL dimensions reject without a probe; a thumbnail name alone does not; a repeated image is kept once"
        );
        assert_eq!(filter_image_urls_offline(&raw_images, &base), captured);
    }

    /// Capture's target check rejects these URLs before resolving any host, so offline
    /// ranking rejects them too and falls back to the group's next candidate.
    #[tokio::test]
    async fn should_reject_offline_the_targets_capture_rejects_by_their_url() {
        let base = Url::parse("https://example.com/products/1").unwrap();
        let unsafe_targets: Vec<String> = [
            "http://10.0.0.5/image-800x600.jpg",
            "http://[::1]/image.jpg",
            "https://user:secret@example.com/image.jpg",
            "https://example.com:8443/image.jpg",
            "ftp://example.com/image.jpg",
        ]
        .map(String::from)
        .to_vec();

        let captured =
            filter_valid_image_urls(unsafe_targets.clone(), &base, &ReqwestImageValidator::new())
                .await;

        assert!(captured.is_empty());
        assert_eq!(filter_image_urls_offline(&unsafe_targets, &base), captured);
        assert_eq!(
            filter_image_urls_offline(
                &[format!(
                    "http://10.0.0.5/image.jpg{IMAGE_CANDIDATE_SEPARATOR}/image.jpg"
                )],
                &base
            ),
            vec!["https://example.com/image.jpg"]
        );
    }

    #[rstest]
    #[case::small_archive_photo(228, 200)]
    #[case::portrait_archive_photo(200, 228)]
    #[case::smallest_landscape(200, 150)]
    #[case::smallest_portrait(150, 200)]
    fn should_accept_a_small_photo_at_or_above_the_floor(
        #[case] width: usize,
        #[case] height: usize,
    ) {
        assert_eq!(
            validation_for_dimensions(width, height),
            ImageValidation::Valid
        );
    }

    #[rstest]
    #[case::favicon(32, 32)]
    #[case::icon(64, 64)]
    #[case::square_thumbnail(150, 150)]
    #[case::logo_strip(300, 80)]
    #[case::wide_banner(1000, 120)]
    #[case::just_below_the_longest_side(199, 150)]
    #[case::just_below_the_shortest_side(200, 149)]
    fn should_reject_an_icon_logo_or_thumbnail_below_the_floor(
        #[case] width: usize,
        #[case] height: usize,
    ) {
        assert_eq!(
            validation_for_dimensions(width, height),
            ImageValidation::Invalid
        );
    }

    #[tokio::test]
    async fn should_still_reject_resize_query_with_a_small_height() {
        let resized =
            "https://example.com/Object/636610351541085812.jpg?width=1000&height=100&mode=max";
        let base = Url::parse("https://example.com/objects/1").unwrap();
        let result = filter_valid_image_urls(
            vec![resized.to_string()],
            &base,
            &StaticValidator {
                validation: ImageValidation::Valid,
            },
        )
        .await;

        assert_eq!(
            ImageUrlHint::of(&Url::parse(resized).unwrap()),
            ImageUrlHint::Dimensions(ImageValidation::Invalid)
        );
        assert!(result.is_empty());
    }
}
