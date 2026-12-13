//! Images of a matched element: its ordered image URL candidates, joined into one group as
//! an `image_url` rule captures them, whether it carries image markup at all, and whether
//! it is an empty gallery slot.

use super::IMAGE_CANDIDATE_SEPARATOR;
use super::visible_text::has_visible_text;
use crate::scraper::css_selector::srcset::srcset_candidates;
use std::borrow::Cow;
use std::collections::HashSet;
use url::Url;

/// The element's image URL candidates joined into one group, or `None` when it has none.
pub(super) fn image_url_candidate_group(element: &scraper::ElementRef<'_>) -> Option<String> {
    let candidates = image_url_candidates_for_element(element);
    if candidates.is_empty() {
        return None;
    }

    Some(candidates.join(IMAGE_CANDIDATE_SEPARATOR.encode_utf8(&mut [0; 4])))
}

/// Whether `element` is a gallery slot without an image, as galleries render for photos a
/// product does not have (`<a rel="lightbox" href="#"></a>`, also with a hidden
/// `<img src="//:0">` inside): its own attributes name an image context, and it holds no
/// image URL candidate, no image markup, no attribute that names an image file and no
/// visible text, where a URL capture can never fetch names no image (see
/// [`is_unfetchable_url`]). An element that holds an image
/// the rule cannot read, such as a gallery wrapper around its `<img>` or a slot whose
/// `data-largeimg` names the photo, is no placeholder, and neither is a control with a label
/// or a layout element such as `<div class="w-full"></div>`.
pub(super) fn is_gallery_placeholder(element: &scraper::ElementRef<'_>) -> bool {
    element_attrs_name_image_context(element)
        && image_url_candidate_group(element).is_none()
        && !element_has_image_like_evidence(element)
        && !element_names_image_file(element)
        && !has_visible_text(element)
}

/// Whether an attribute of `element` or of a descendant names an image file, such as a
/// lazy loader's `data-bg` that neither the image URL candidates nor the image markup
/// check read.
fn element_names_image_file(element: &scraper::ElementRef<'_>) -> bool {
    element
        .descendants()
        .filter_map(scraper::ElementRef::wrap)
        .any(|node| {
            node.value().attrs().any(|(name, value)| {
                has_known_image_extension(value) && !holds_only_unfetchable_urls(name, value)
            })
        })
}

fn image_url_candidates_for_element(element: &scraper::ElementRef<'_>) -> Vec<String> {
    let mut candidates = OrderedImageCandidates::default();

    for attr in [
        "data-large_image",
        "data-full",
        "data-original",
        "data-zoom-image",
    ] {
        push_attr_candidate(
            &mut candidates,
            element,
            attr,
            ImageCandidateSource::ImageSpecific,
        );
    }
    for attr in ["data-src", "data-lazy-src", "content"] {
        push_attr_candidate(
            &mut candidates,
            element,
            attr,
            ImageCandidateSource::ImageSpecific,
        );
    }
    push_attr_candidate(
        &mut candidates,
        element,
        "href",
        image_link_source_for_element(element, element.value().attr("href")),
    );

    if let Some((href, source)) = nearest_anchor_href(element) {
        candidates.push(href, source);
    }

    for srcset in picture_source_srcsets(element) {
        if let Some((url, _)) = largest_srcset_candidate(Some(srcset)) {
            candidates.push(url, ImageCandidateSource::ImageSpecific);
        }
    }
    if let Some((url, _)) = largest_srcset_candidate(element.value().attr("srcset")) {
        candidates.push(url, ImageCandidateSource::ImageSpecific);
    }

    push_attr_candidate(
        &mut candidates,
        element,
        "src",
        ImageCandidateSource::ImageSpecific,
    );

    let candidates = candidates.into_vec();
    if !candidates.is_empty() || !is_link(element) {
        return candidates;
    }
    let wrapped = if links_to_a_page(element) {
        wrapped_image_candidates(element)
    } else {
        Vec::new()
    };
    if wrapped.is_empty() {
        image_named_link_href(element)
    } else {
        wrapped
    }
}

/// Whether the link `element`, which opens no image, links to a page, such as a product
/// card's link to the item. A link without a page to open (`#`, `javascript:;`, `mailto:`),
/// such as a gallery thumbnail a script drives, is none, and neither is a lightbox slide,
/// which opens a video or other content in place, nor a link to a video.
fn links_to_a_page(element: &scraper::ElementRef<'_>) -> bool {
    viewer_opens_image(element).is_none()
        && element.value().attr("data-fancybox").is_none()
        && element
            .value()
            .attr("href")
            .is_some_and(|href| names_a_page(href) && !names_a_video(href))
}

fn names_a_page(href: &str) -> bool {
    let href = href.trim();
    let lower = href.to_ascii_lowercase();
    !href.is_empty()
        && !href.starts_with('#')
        && !["javascript:", "mailto:", "tel:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme))
        && !is_unfetchable_url(href)
}

/// The `href` of a link whose attributes name an image context (`image`, `photo`, `thumb`,
/// `full`) or whose URL mentions an image location ([`mentions_an_image_location`]) when it
/// wraps no picture to take instead: the answer such a link gave before card links and image
/// locations were told apart, so a schema that selects it keeps fitting the page. Empty for
/// any other link, and for a link to a video or whose viewer `data-type` names other content.
fn image_named_link_href(element: &scraper::ElementRef<'_>) -> Vec<String> {
    let Some(href) = element.value().attr("href").map(str::trim) else {
        return Vec::new();
    };
    if viewer_opens_image(element) == Some(false)
        || names_a_video(href)
        || !(names_image_context_or_full(element) || mentions_an_image_location(href))
        || !is_probably_image_url(href, ImageCandidateSource::ImageLikeLink)
    {
        return Vec::new();
    }
    vec![href.to_owned()]
}

/// The candidates of the first `<img>` with any that a link to a page wraps: a product card's
/// picture, which a rule that selects the card's link itself takes as the card's image. A
/// lazy loader's `data:` placeholder before it names no image and is passed over.
fn wrapped_image_candidates(link: &scraper::ElementRef<'_>) -> Vec<String> {
    link.descendants()
        .filter_map(scraper::ElementRef::wrap)
        .filter(|node| node.value().name() == "img")
        .map(|image| image_url_candidates_for_element(&image))
        .find(|candidates| !candidates.is_empty())
        .unwrap_or_default()
}

fn is_link(element: &scraper::ElementRef<'_>) -> bool {
    element.value().name() == "a"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageCandidateSource {
    ImageSpecific,
    ImageLikeLink,
    GenericLink,
}

#[derive(Default)]
struct OrderedImageCandidates {
    seen: HashSet<String>,
    values: Vec<String>,
}

impl OrderedImageCandidates {
    fn push(&mut self, value: String, source: ImageCandidateSource) {
        let trimmed = value.trim();
        if trimmed.is_empty() || !is_probably_image_url(trimmed, source) {
            return;
        }

        let normalized = trimmed.to_owned();
        if self.seen.insert(normalized.clone()) {
            self.values.push(normalized);
        }
    }

    fn into_vec(self) -> Vec<String> {
        self.values
    }
}

fn push_attr_candidate(
    candidates: &mut OrderedImageCandidates,
    element: &scraper::ElementRef<'_>,
    attr: &str,
    source: ImageCandidateSource,
) {
    if let Some(value) = element
        .value()
        .attr(attr)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        candidates.push(value.to_owned(), source);
    }
}

fn nearest_anchor_href(
    element: &scraper::ElementRef<'_>,
) -> Option<(String, ImageCandidateSource)> {
    for ancestor in element.ancestors() {
        let Some(ancestor) = scraper::ElementRef::wrap(ancestor) else {
            continue;
        };
        if ancestor.value().name() == "a" {
            let href = ancestor.value().attr("href")?;
            return Some((
                href.to_owned(),
                image_link_source_for_element(&ancestor, Some(href)),
            ));
        }
    }
    None
}

/// Whether the `href` of `element` opens an image. A video ([`names_a_video`]) never does.
/// For an `<a>`, a viewer `data-type` decides
/// first: one of [`NON_IMAGE_VIEWER_TYPES`] opens no image, whatever the link's path or names
/// say, and `image` on a lightbox link opens one. Otherwise the link opens an image when its
/// path names an image location ([`path_names_image_location`]) or the link itself is a gallery
/// or zoom link
/// ([`link_opens_image`]); any other `<a>` counts only when it names an image file, so a
/// product card's link around its picture, which opens the item's page, is no image. Only an
/// `<a>` is such a card link: another element with an `href`, such as `<link rel="image_src">`,
/// keeps the wider rule that its attributes name an image context or `full`.
fn image_link_source_for_element(
    element: &scraper::ElementRef<'_>,
    href: Option<&str>,
) -> ImageCandidateSource {
    if href.is_some_and(names_a_video) {
        return ImageCandidateSource::GenericLink;
    }
    let names_image = if is_link(element) {
        match viewer_opens_image(element) {
            Some(false) => return ImageCandidateSource::GenericLink,
            Some(true) if is_viewer_link(element) => return ImageCandidateSource::ImageLikeLink,
            _ => link_opens_image(element),
        }
    } else {
        names_image_context_or_full(element)
    };
    if href.is_some_and(path_names_image_location) || names_image {
        ImageCandidateSource::ImageLikeLink
    } else {
        ImageCandidateSource::GenericLink
    }
}

/// Terms that name an image context in an element's class, id, `rel` or gallery data
/// attribute.
const IMAGE_CONTEXT_TERMS: &[&str] = &[
    "image",
    "images",
    "img",
    "photo",
    "photos",
    "gallery",
    "thumbnail",
    "thumb",
    "zoom",
    "lightbox",
    "fancybox",
    "prettyphoto",
];

/// Terms in a link's class, id, `rel` or gallery data attribute that say the link opens the
/// image itself, as a gallery, zoom or lightbox viewer does. Terms that only say the link
/// wraps an image, such as `image`, `photo` or `thumb`, do not: a product card names the link
/// around its picture so (Jimdo's `j-catalog-product-image-link`), and it opens the item's
/// page.
const IMAGE_LINK_TERMS: &[&str] = &["gallery", "zoom", "lightbox", "fancybox", "prettyphoto"];

/// Parts of a class, id or `rel` token that name a full-size image. A token that is `full`
/// itself does too, but not one that only contains it: `w-full` or `rounded-full` are layout
/// utilities that card links carry.
const FULL_SIZE_IMAGE_TERMS: &[&str] = &[
    "fullsize",
    "full-size",
    "full_size",
    "fullscreen",
    "full-image",
    "fullimage",
    "full-img",
    "fullres",
    "full-res",
    "fullimg",
    "fullview",
    "full-view",
    "image-full",
    "img-full",
    "photo-full",
];

/// Data attributes whose presence makes a link a lightbox or gallery viewer's, whatever their
/// value: these viewers open the link as an image. Fancybox opens an extensionless link as a
/// page or a video unless it says `data-type="image"`, so neither its `data-fancybox` nor that
/// attribute's value, a group name such as `gallery`, makes a link an image link.
const GALLERY_LINK_ATTRIBUTES: &[&str] = &["data-lightbox", "data-gallery"];

/// The `data-type` values with which a lightbox viewer (Fancybox and its kin) opens a link as
/// something other than an image.
const NON_IMAGE_VIEWER_TYPES: &[&str] = &["iframe", "ajax", "video", "html", "inline"];

/// What a lightbox viewer's `data-type` says the link opens: `Some(true)` for `image`,
/// `Some(false)` for one of [`NON_IMAGE_VIEWER_TYPES`], `None` without either.
fn viewer_opens_image(element: &scraper::ElementRef<'_>) -> Option<bool> {
    let content = element.value().attr("data-type")?.trim();
    if content.eq_ignore_ascii_case("image") {
        Some(true)
    } else if NON_IMAGE_VIEWER_TYPES
        .iter()
        .any(|kind| content.eq_ignore_ascii_case(kind))
    {
        Some(false)
    } else {
        None
    }
}

/// Whether a link is a lightbox viewer's: it has `data-fancybox`, or its own attributes mark
/// it as a gallery or zoom link.
fn is_viewer_link(element: &scraper::ElementRef<'_>) -> bool {
    element.value().attr("data-fancybox").is_some() || link_opens_image(element)
}

/// Whether a link's own attributes mark it as one that opens an image (see
/// [`IMAGE_LINK_TERMS`], [`FULL_SIZE_IMAGE_TERMS`] and [`GALLERY_LINK_ATTRIBUTES`]).
fn link_opens_image(element: &scraper::ElementRef<'_>) -> bool {
    let attr_text = link_attr_text(element);
    attr_text.split_whitespace().any(names_image_viewer)
        || attr_text.split_whitespace().any(names_full_size_image)
        || GALLERY_LINK_ATTRIBUTES
            .iter()
            .any(|attribute| element.value().attr(attribute).is_some())
}

/// The class, id, `rel`, `data-gallery` and `data-lightbox` attributes of a link, lowercased:
/// [`image_context_attr_text`] without `data-fancybox`'s group name.
fn link_attr_text(element: &scraper::ElementRef<'_>) -> String {
    joined_lowercase_attrs(
        element,
        &["class", "id", "rel", "data-gallery", "data-lightbox"],
    )
}

/// Parts of a class or id token, between `-` or `_`, that name what the link does on the page
/// rather than what it
/// opens: a card's zoom effect on hover (`hover-zoom`), a menu or navigation entry
/// (`gallery-menu-item`, `nav-gallery`). A token that holds one names no image viewer.
const NON_VIEWER_TOKEN_PARTS: &[&str] = &["hover", "menu", "nav"];

/// Whether a class, id or `rel` token names an image viewer: it holds one of
/// [`IMAGE_LINK_TERMS`], and none of its `-` or `_` separated parts is one of
/// [`NON_VIEWER_TOKEN_PARTS`] (so `zoom-unavailable` is still a viewer's).
fn names_image_viewer(token: &str) -> bool {
    IMAGE_LINK_TERMS.iter().any(|term| token.contains(term))
        && !token
            .split(['-', '_'])
            .any(|part| NON_VIEWER_TOKEN_PARTS.contains(&part))
}

fn names_full_size_image(token: &str) -> bool {
    token == "full"
        || FULL_SIZE_IMAGE_TERMS
            .iter()
            .any(|term| token.contains(term))
}

/// Whether `element`'s own attributes name an image context or contain `full`: the rule every
/// element with an `href` had before card links were told apart.
fn names_image_context_or_full(element: &scraper::ElementRef<'_>) -> bool {
    let attr_text = image_context_attr_text(element);
    attr_text.contains("full") || names_image_context(&attr_text)
}

/// Whether `element`'s own attributes name an image context. `full` alone does not: it
/// also names layout utilities such as `w-full` or `rounded-full`.
fn element_attrs_name_image_context(element: &scraper::ElementRef<'_>) -> bool {
    names_image_context(&image_context_attr_text(element))
}

/// The class, id, `rel` and gallery data attributes of `element`, lowercased.
fn image_context_attr_text(element: &scraper::ElementRef<'_>) -> String {
    joined_lowercase_attrs(
        element,
        &[
            "class",
            "id",
            "rel",
            "data-gallery",
            "data-lightbox",
            "data-fancybox",
        ],
    )
}

fn joined_lowercase_attrs(element: &scraper::ElementRef<'_>, attributes: &[&str]) -> String {
    attributes
        .iter()
        .filter_map(|attribute| element.value().attr(attribute))
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn names_image_context(attr_text: &str) -> bool {
    IMAGE_CONTEXT_TERMS
        .iter()
        .any(|term| attr_text.contains(term))
}

/// Words that name an image location as a URL's directory (`/images/`, `/wp-content/uploads/`)
/// or file (`/image.php`), or as the first label of its host (`images.squarespace-cdn.com`).
const IMAGE_LOCATION_TERMS: &[&str] = &[
    "photo", "photos", "image", "images", "imagen", "imagenes", "imagens", "media", "uploads",
    "cdn",
];

/// What an image location word is joined with in a technical name, such as `imagehandler`,
/// `photogallery`, `image-cache`, `images_resized` or the host `imagedelivery.net`.
const IMAGE_LOCATION_SUFFIXES: &[&str] = &[
    "bank",
    "cache",
    "data",
    "db",
    "delivery",
    "files",
    "galerie",
    "galleries",
    "gallery",
    "handler",
    "library",
    "proxy",
    "resized",
    "server",
    "service",
    "store",
];

/// Whether `href` names an image location: a directory of its path or the first label of its
/// host is an image location word ([`is_numbered_image_location_word`]), its last segment's
/// stem before any `.` or `;` is one ([`is_image_location_word`], as in `/photos/`,
/// `/image.php`, `/ImageHandler.ashx`), or a host label ends in `cdn` (`cdn.shopify.com`,
/// `image.jimcdn.com`). A product or category slug that only starts with such a word
/// (`/photo-frame-victorian/`, `/collections/photo-frames/`, `/mediaeval-oak-chest`,
/// `/photographs/`) names no image location, and neither does the query.
pub(crate) fn path_names_image_location(href: &str) -> bool {
    let link = LinkParts::of(href);
    let host_names_location = link.host.as_deref().is_some_and(|host| {
        host.split('.')
            .next()
            .is_some_and(is_numbered_image_location_word)
            || host.split('.').any(|label| label.ends_with("cdn"))
    });
    let mut segments = link.path.split('/').filter(|segment| !segment.is_empty());
    let last = segments.next_back();
    host_names_location
        || segments.any(is_numbered_image_location_word)
        || last
            .and_then(|segment| segment.split(['.', ';']).next())
            .is_some_and(is_image_location_word)
}

/// Whether `word` is one of [`IMAGE_LOCATION_TERMS`], alone or joined, directly or by `-` or
/// `_`, with one of [`IMAGE_LOCATION_SUFFIXES`].
fn is_image_location_word(word: &str) -> bool {
    image_location_term_remainders(word).any(|rest| {
        rest.is_empty()
            || IMAGE_LOCATION_SUFFIXES.contains(&rest)
            || rest
                .strip_prefix(['-', '_'])
                .is_some_and(|suffix| IMAGE_LOCATION_SUFFIXES.contains(&suffix))
    })
}

/// Whether `word` is an image location word ([`is_image_location_word`]) or one followed by a
/// number (`cdn11`, `images-2`), as directories and hosts are numbered.
fn is_numbered_image_location_word(word: &str) -> bool {
    is_image_location_word(word)
        || image_location_term_remainders(word).any(|rest| {
            let digits = rest.strip_prefix(['-', '_']).unwrap_or(rest);
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// What follows each of [`IMAGE_LOCATION_TERMS`] that `word` starts with.
fn image_location_term_remainders(word: &str) -> impl Iterator<Item = &str> {
    IMAGE_LOCATION_TERMS
        .iter()
        .filter_map(move |term| word.strip_prefix(term))
}

/// Whether `href` mentions an image location anywhere, as the crawler read links before
/// [`path_names_image_location`]: it also matches product slugs (`/photographs/…`), so it
/// decides only for a selected link that otherwise yields nothing
/// ([`image_named_link_href`]).
fn mentions_an_image_location(href: &str) -> bool {
    let lower = href.to_ascii_lowercase();
    [
        "/photo", "/photos", "/image", "/images", "/media", "/uploads", "/cdn/", "cdn.",
    ]
    .iter()
    .any(|term| lower.contains(term))
}

/// Hosts that serve videos, whose pages a lightbox opens in a player.
const VIDEO_HOSTS: &[&str] = &[
    "youtube.com",
    "youtube-nocookie.com",
    "youtu.be",
    "vimeo.com",
    "dailymotion.com",
    "dai.ly",
    "wistia.com",
    "wistia.net",
];

/// File extensions of videos.
const VIDEO_EXTENSIONS: &[&str] = &[".mp4", ".webm", ".mov", ".m4v", ".ogv"];

/// Whether `href` opens a video: its host is one of [`VIDEO_HOSTS`] or a subdomain of one, or
/// its path ends in one of [`VIDEO_EXTENSIONS`]. A video is no image, whatever the link around
/// it is called, and its poster is no product photo.
fn names_a_video(href: &str) -> bool {
    let link = LinkParts::of(href);
    link.host.is_some_and(|host| {
        VIDEO_HOSTS.iter().any(|video_host| {
            host == *video_host
                || host
                    .strip_suffix(video_host)
                    .is_some_and(|subdomain| subdomain.ends_with('.'))
        })
    }) || VIDEO_EXTENSIONS
        .iter()
        .any(|extension| link.path.ends_with(extension))
}

/// The base a relative link resolves against, whose host ([`RELATIVE_LINK_HOST`]) no link
/// names.
const RELATIVE_LINK_BASE: &str = "http://relative-link.invalid/";
const RELATIVE_LINK_HOST: &str = "relative-link.invalid";

/// The host and lowercased path of a link, without its query and fragment. A relative link,
/// or one that does not parse, has no host.
struct LinkParts {
    host: Option<String>,
    path: String,
}

impl LinkParts {
    fn of(href: &str) -> Self {
        let Ok(url) = Url::parse(RELATIVE_LINK_BASE).and_then(|base| base.join(href.trim())) else {
            return Self {
                host: None,
                path: String::new(),
            };
        };
        let host = url
            .host_str()
            .filter(|host| *host != RELATIVE_LINK_HOST)
            .map(str::to_owned);
        Self {
            host,
            path: url.path().to_ascii_lowercase(),
        }
    }
}

fn picture_source_srcsets<'a>(element: &scraper::ElementRef<'a>) -> Vec<&'a str> {
    let Some(parent_node) = element.parent() else {
        return Vec::new();
    };
    let Some(parent) = scraper::ElementRef::wrap(parent_node) else {
        return Vec::new();
    };
    if parent.value().name() != "picture" {
        return Vec::new();
    }

    parent
        .children()
        .filter_map(scraper::ElementRef::wrap)
        .filter(|child| child.value().name() == "source")
        .filter_map(|child| child.value().attr("srcset"))
        .collect()
}

fn largest_srcset_candidate(srcset: Option<&str>) -> Option<(String, usize)> {
    srcset_candidates(srcset?)
        .map(|(url, descriptors)| (url.to_owned(), srcset_descriptor_width(descriptors)))
        .max_by_key(|(_, width)| *width)
}

/// The width a `srcset` candidate's `descriptors` give with a `w` descriptor (`800w`), 0 without
/// one. The widest candidate, the last of equally wide ones, is the one image extraction takes,
/// and the one the page projection keeps.
pub(crate) fn srcset_descriptor_width(descriptors: &str) -> usize {
    descriptors
        .split_whitespace()
        .find_map(|part| part.strip_suffix('w'))
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or_default()
}

/// Whether `url`, read from `source`, can name an image. A URL capture can never fetch
/// never does (see [`is_unfetchable_url`]), and neither does a URL template a script has not
/// filled in (see [`has_unresolved_template_token`]).
fn is_probably_image_url(url: &str, source: ImageCandidateSource) -> bool {
    if is_unfetchable_url(url) || has_unresolved_template_token(url) {
        return false;
    }
    match source {
        ImageCandidateSource::ImageSpecific | ImageCandidateSource::ImageLikeLink => {
            is_url_like(url) || has_known_image_extension(url)
        }
        ImageCandidateSource::GenericLink => has_known_image_extension(url),
    }
}

fn is_url_like(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with('/')
}

/// Whether capture can never fetch `url`, whatever page it stands on: it names an authority
/// without a host (see [`is_hostless_url`]) or it is a `data:` URI, which galleries and lazy
/// loaders use as a blank or blurred placeholder until a script sets the real source and
/// which capture rejects because it fetches only `http` and `https` URLs. Such a URL names
/// no image, so an element whose only image is one is an empty slot.
fn is_unfetchable_url(url: &str) -> bool {
    is_hostless_url(url) || is_data_url(url)
}

/// Whether `url` holds a placeholder token such as `{width}`, literal or percent-encoded as
/// `%7Bwidth%7D`, that a lazy loader's script replaces before the browser fetches the image:
/// Shopify themes using lazysizes write `data-src="…/photo_{width}x.jpg"` next to
/// `data-widths` and a working `src`. Capture runs no script, and the template itself does
/// not resolve, so it is no image URL candidate and the element's next candidate stands in.
/// Unlike an [unfetchable URL](is_unfetchable_url) it still is image markup: a script loads
/// a real image from it, so a slot holding only such an image is no empty placeholder.
fn has_unresolved_template_token(url: &str) -> bool {
    url.to_ascii_lowercase()
        .replace("%7b", "{")
        .replace("%7d", "}")
        .split('{')
        .skip(1)
        .any(|after_brace| {
            after_brace.split_once('}').is_some_and(|(token, _)| {
                !token.is_empty()
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
        })
}

/// Whether `url` is a `data:` URI, its scheme compared case-insensitively.
fn is_data_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

/// Whether `url` names an authority without a host, such as the `//:0` some galleries give
/// the hidden image of an empty slot. Capture resolves image URLs with the same parser and
/// discards such a URL. A relative URL names no authority and takes the page's host.
fn is_hostless_url(url: &str) -> bool {
    let absolute = match url.strip_prefix("//") {
        Some(scheme_relative) => Cow::Owned(format!("https://{scheme_relative}")),
        None => Cow::Borrowed(url),
    };
    matches!(Url::parse(&absolute), Err(url::ParseError::EmptyHost))
}

/// Whether the attribute `name="value"` holds at least one URL and capture can fetch none of
/// them (see [`is_unfetchable_url`]).
fn holds_only_unfetchable_urls(name: &str, value: &str) -> bool {
    let mut urls = attribute_urls(name, value).peekable();
    urls.peek().is_some() && urls.all(is_unfetchable_url)
}

/// The URLs the attribute `name="value"` may hold: one per candidate of a `srcset` (see
/// [`srcset_candidates`]), any attribute whose name ends in `srcset`, such as a lazy
/// loader's `data-lazy-srcset`; otherwise the whole trimmed value when it is a `data:` URI,
/// whose payload may hold spaces and commas, and else the URLs it lists as a `srcset` lists
/// them, so `/a.jpg, /b.jpg` names two while a comma inside a URL keeps it whole.
fn attribute_urls<'a>(name: &str, value: &'a str) -> impl Iterator<Item = &'a str> {
    let trimmed = value.trim();
    let whole_data_uri =
        (!name.to_ascii_lowercase().ends_with("srcset") && is_data_url(trimmed)).then_some(trimmed);
    let parts = whole_data_uri
        .is_none()
        .then(|| srcset_candidates(value).map(|(url, _)| url));
    whole_data_uri
        .into_iter()
        .chain(parts.into_iter().flatten())
}

/// Attributes of an image element that never hold an image URL.
const NON_SOURCE_ATTRIBUTES: [&str; 17] = [
    "alt",
    "title",
    "class",
    "id",
    "style",
    "width",
    "height",
    "sizes",
    "type",
    "media",
    "loading",
    "decoding",
    "fetchpriority",
    "crossorigin",
    "itemprop",
    "border",
    "role",
];

/// Whether no attribute of `element` names an image capture could fetch, or a script could
/// load from it: every image source attribute holds only URLs capture can never fetch (see
/// [`holds_only_unfetchable_urls`]), its style names no background image, and no other
/// attribute, except those that never hold an image URL, holds a URL that has a path or
/// names an image file, such as the `data-lazy-srcset` of a lazy loader this rule does not
/// list. Such a value fails closed: the element stays image markup.
fn names_no_fetchable_image(element: &scraper::ElementRef<'_>) -> bool {
    !names_background_image(element)
        && element.value().attrs().all(|(name, value)| {
            if IMAGE_SOURCE_ATTRIBUTES.contains(&name) {
                holds_only_unfetchable_urls(name, value)
            } else {
                NON_SOURCE_ATTRIBUTES.contains(&name) || !names_fetchable_url(name, value)
            }
        })
}

/// Whether the attribute `name="value"` holds a URL capture may fetch that has a path or
/// names an image file, unlike a plain token such as `data-id="5"`.
fn names_fetchable_url(name: &str, value: &str) -> bool {
    attribute_urls(name, value).any(|url| {
        !is_unfetchable_url(url) && (url.contains('/') || has_known_image_extension(url))
    })
}

/// Whether `url` mentions a known image file extension anywhere, case-insensitively.
pub(crate) fn has_known_image_extension(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains(".jpg")
        || lower.contains(".jpeg")
        || lower.contains(".png")
        || lower.contains(".webp")
        || lower.contains(".gif")
        || lower.contains(".avif")
}

/// Elements that are image markup.
const IMAGE_ELEMENTS: [&str; 3] = ["img", "picture", "source"];

/// Attributes that hold an image source, as image elements and lazy loaders write them.
const IMAGE_SOURCE_ATTRIBUTES: [&str; 10] = [
    "src",
    "srcset",
    "data-src",
    "data-srcset",
    "data-lazy",
    "data-lazy-src",
    "data-large_image",
    "data-full",
    "data-original",
    "data-zoom-image",
];

/// Whether `element` or a descendant carries image markup: an `img`, `picture` or `source`
/// element, an image source attribute or a CSS background image. An unfetchable image or
/// picture (see [`is_unfetchable_image`] and [`is_unfetchable_picture`]) is none, because
/// capture can never fetch it. A hidden image with a real URL still is: lazy-loading
/// galleries hide their images until a script runs.
pub(crate) fn element_has_image_like_evidence(element: &scraper::ElementRef<'_>) -> bool {
    let elements = || element.descendants().filter_map(scraper::ElementRef::wrap);
    // Pictures go first: removing an image also removes every identical copy, also one
    // inside a picture, whose markup would then no longer match.
    let markup = elements()
        .filter(is_unfetchable_picture)
        .chain(elements().filter(is_unfetchable_image))
        // `img` and `source` are void elements and an unfetchable `picture` holds only
        // them, so their markup holds nothing else.
        .fold(element.html(), |markup, image| {
            markup.replace(&image.html(), "")
        });
    markup_has_image_evidence(&markup)
}

/// Whether `element` is an `img` or `source` element with an image source attribute that
/// names no image capture could fetch (see [`names_no_fetchable_image`]), such as the hidden
/// `<img src="//:0">` of an empty gallery slot or an `<img src="data:image/gif;base64,…">`
/// placeholder. An image element without an image source is not: a script may still fill
/// it in.
fn is_unfetchable_image(element: &scraper::ElementRef<'_>) -> bool {
    matches!(element.value().name(), "img" | "source")
        && IMAGE_SOURCE_ATTRIBUTES
            .iter()
            .any(|attribute| element.value().attr(attribute).is_some())
        && names_no_fetchable_image(element)
}

/// Whether `element` is a `picture` element that holds at least one element, all of them
/// unfetchable images (see [`is_unfetchable_image`]), and that itself names no image a
/// script could load (see [`names_no_fetchable_image`]). An empty `picture` is not: a
/// script may still fill it in.
fn is_unfetchable_picture(element: &scraper::ElementRef<'_>) -> bool {
    let mut children = element
        .children()
        .filter_map(scraper::ElementRef::wrap)
        .peekable();
    element.value().name() == "picture"
        && names_no_fetchable_image(element)
        && children.peek().is_some()
        && children.all(|child| is_unfetchable_image(&child))
}

/// Whether `element`'s own style names a background image.
fn names_background_image(element: &scraper::ElementRef<'_>) -> bool {
    element
        .value()
        .attr("style")
        .is_some_and(|style| style.to_ascii_lowercase().contains("background-image"))
}

/// Whether serialized `markup` names an image element, an image source attribute or a CSS
/// background image anywhere, case-insensitively. A background image counts wherever its
/// declaration stands, also as the first one of a `style` attribute.
fn markup_has_image_evidence(markup: &str) -> bool {
    let markup = markup.to_ascii_lowercase();
    IMAGE_ELEMENTS
        .iter()
        .any(|name| markup.contains(&format!("<{name}")))
        || IMAGE_SOURCE_ATTRIBUTES
            .iter()
            .any(|attribute| markup.contains(&format!(" {attribute}=")))
        || markup.contains("background-image")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use scraper::Html;

    const ALL_SOURCES: [ImageCandidateSource; 3] = [
        ImageCandidateSource::ImageSpecific,
        ImageCandidateSource::ImageLikeLink,
        ImageCandidateSource::GenericLink,
    ];

    /// A URL whose authority names no host, which capture cannot resolve either, is no
    /// image URL candidate wherever it is read from, even with an image file name.
    #[rstest]
    #[case::scheme_relative("//:0")]
    #[case::scheme_relative_image_file("//:0/blank.gif")]
    #[case::absolute("https://:0/photo.jpg")]
    #[case::uppercase_scheme("HTTP://:8080")]
    #[case::userinfo_without_a_host("//user@:0")]
    fn should_reject_a_url_without_a_host_as_an_image_url_candidate(#[case] url: &str) {
        for source in ALL_SOURCES {
            assert!(!is_probably_image_url(url, source), "{source:?} took {url}");
        }
    }

    /// A `data:` URI, which capture never fetches, is no image URL candidate wherever it is
    /// read from, even when its payload mentions an image file.
    #[rstest]
    #[case::base64_gif("data:image/gif;base64,R0lGODlhAQABAAAAACw=")]
    #[case::uppercase_scheme("DATA:image/png;base64,iVBORw0KGgo=")]
    #[case::svg_naming_an_image_file("data:image/svg+xml,%3Csvg%3E%3Cimage href='a.jpg'/%3E")]
    fn should_reject_a_data_uri_as_an_image_url_candidate(#[case] url: &str) {
        for source in ALL_SOURCES {
            assert!(!is_probably_image_url(url, source), "{source:?} took {url}");
        }
    }

    /// A URL template a lazy loader fills in, which capture cannot fetch, is no image URL
    /// candidate wherever it is read from.
    #[rstest]
    #[case::literal_token("//shop.example.com/cdn/shop/files/photo_{width}x.jpg?v=1")]
    #[case::encoded_token("https://shop.example.com/cdn/shop/files/photo_%7Bwidth%7Dx.heic?v=1")]
    #[case::lowercase_encoded_token("/cdn/shop/files/photo_%7bwidth%7dx.jpg")]
    #[case::width_and_height("/images/photo_{width}x{height}.jpg")]
    #[case::other_token("/images/{size}/photo.jpg")]
    fn should_reject_a_url_with_an_unresolved_template_token_as_an_image_url_candidate(
        #[case] url: &str,
    ) {
        for source in ALL_SOURCES {
            assert!(!is_probably_image_url(url, source), "{source:?} took {url}");
        }
    }

    /// Markup of leoleovintage.de: a lazysizes gallery image of a Shopify theme, whose
    /// `data-src` is a template the theme's script fills in from `data-widths`.
    const LEO_LEO_GALLERY_IMAGE: &str = r#"<img class="lazyload" src="//leoleovintage.de/cdn/shop/files/IMG_5449Kopie_300x300.heic?v=1" data-src="//leoleovintage.de/cdn/shop/files/IMG_5449Kopie_{width}x.heic?v=1" data-widths="[180, 360, 540, 720, 900, 1080, 1296, 1512, 1728, 2048]" alt="">"#;

    #[test]
    fn should_fall_back_to_the_src_when_the_data_src_is_an_unresolved_template() {
        let html = Html::parse_fragment(LEO_LEO_GALLERY_IMAGE);
        let selector = scraper::Selector::parse("img").unwrap();
        let image = html.select(&selector).next().unwrap();

        assert_eq!(
            image_url_candidates_for_element(&image),
            vec!["//leoleovintage.de/cdn/shop/files/IMG_5449Kopie_300x300.heic?v=1"]
        );
    }

    #[rstest]
    #[case::empty_braces("/images/photo%7B%7D.jpg")]
    #[case::braces_around_punctuation("/images/photo{a.b}.jpg")]
    fn should_keep_a_url_whose_braces_hold_no_template_token_as_an_image_url_candidate(
        #[case] url: &str,
    ) {
        assert!(is_probably_image_url(
            url,
            ImageCandidateSource::ImageSpecific
        ));
    }

    #[test]
    fn should_take_the_widest_real_candidate_of_a_srcset_with_a_data_uri() {
        assert_eq!(
            largest_srcset_candidate(Some("data:image/gif;base64,R0lG 1w, /a.jpg 800w")),
            Some(("/a.jpg".to_owned(), 800))
        );
    }

    #[test]
    fn should_extract_the_widest_srcset_url_whole_when_it_holds_commas() {
        let html = Html::parse_fragment(
            r#"<img src="/photo-100x100.jpg" srcset="https://res.example.com/w_400,h_300/photo.jpg 400w, https://res.example.com/w_1200,h_900/photo.jpg 1200w">"#,
        );
        let selector = scraper::Selector::parse("img").unwrap();
        let image = html.select(&selector).next().unwrap();

        assert_eq!(
            image_url_candidates_for_element(&image),
            vec![
                "https://res.example.com/w_1200,h_900/photo.jpg",
                "/photo-100x100.jpg"
            ]
        );
    }

    #[rstest]
    #[case::scheme_relative("//cdn.example.com/photo.jpg")]
    #[case::absolute_with_a_port("https://cdn.example.com:8443/photo.jpg")]
    #[case::ipv6_host("//[::1]/photo.jpg")]
    #[case::root_relative("/uploads/photo.jpg")]
    #[case::relative("uploads/photo.jpg")]
    fn should_keep_a_url_with_a_host_or_a_relative_url_as_an_image_url_candidate(
        #[case] url: &str,
    ) {
        assert!(is_probably_image_url(
            url,
            ImageCandidateSource::ImageSpecific
        ));
    }

    /// Markup of harrisonantiquefurniture.co.uk: an empty slot of its lightbox gallery.
    const HARRISON_EMPTY_SLOT: &str = r##"<a href="#" id="_EKM_PRODUCTIMAGE_LINK_9_2" rel="lightbox[1] mousezoom[1]" data-thumbnailimg="" data-largeimg="" data-video="" target="_blank"/>
<img itemprop="image" src="//:0" alt="variant attributes" width="200" height="200" id="_EKM_PRODUCTIMAGE_9_2" border="0" style="display:none;" /></a>"##;

    fn has_image_markup(markup: &str) -> bool {
        element_has_image_like_evidence(&Html::parse_fragment(markup).root_element())
    }

    #[rstest]
    #[case::hidden_hostless_image(HARRISON_EMPTY_SLOT)]
    #[case::hostless_srcset(r#"<source srcset="//:0 1x, //:0 2x">"#)]
    #[case::several_hostless_images(r#"<img src="//:0"><img src="//:0">"#)]
    #[case::padded_hostless_src(r#"<img src=" //:0 ">"#)]
    #[case::hostless_picture(
        r#"<picture><source srcset="//:0 1x, //:0 2x"><img src="//:0"></picture>"#
    )]
    #[case::data_uri_image(r#"<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=">"#)]
    #[case::data_uri_srcset(r#"<source srcset="data:image/gif;base64,R0lG 1x, //:0 2x">"#)]
    #[case::svg_data_uri_with_spaces_and_commas(
        r#"<img src="data:image/svg+xml,%3Csvg viewBox='0 0 1 1'%3E%3Cpath d='M0 0,1 1'/%3E%3C/svg%3E">"#
    )]
    #[case::placeholder_with_plain_data_attributes(
        r#"<img src="data:image/gif;base64,R0lG" data-id="5" data-ll-status="loading" loading="lazy">"#
    )]
    #[case::identical_image_before_a_hostless_picture(
        r#"<img src="//:0"><picture><img src="//:0"></picture>"#
    )]
    #[case::data_uri_picture(
        r#"<picture>
            <source type="image/webp" srcset="data:image/webp;base64,UklG">
            <img src="data:image/gif;base64,R0lG" alt="">
        </picture>"#
    )]
    fn should_find_no_image_markup_when_capture_can_fetch_no_image_source(#[case] markup: &str) {
        assert!(!has_image_markup(markup));
    }

    #[rstest]
    #[case::hidden_image_with_a_real_url(
        r##"<a href="#" rel="lightbox"><img src="/uploads/photo.jpg" style="display:none"></a>"##
    )]
    #[case::lazy_image_behind_a_hostless_src(r#"<img src="//:0" data-src="/uploads/photo">"#)]
    #[case::srcset_with_a_real_candidate(r#"<source srcset="//:0 1x, /uploads/photo.jpg 2x">"#)]
    #[case::hostless_image_with_a_background(
        r#"<img src="//:0" style="background-image: url(/uploads/photo.jpg)">"#
    )]
    #[case::image_without_a_source(r#"<img class="lazy">"#)]
    #[case::real_image_next_to_a_hostless_one(r#"<img src="//:0"><img src="/uploads/photo">"#)]
    #[case::real_image_inside_an_element_with_a_hostless_source(
        r#"<div data-src="//:0"><img src="/uploads/photo"></div>"#
    )]
    #[case::lazy_image_behind_a_data_uri_src(
        r#"<img src="data:image/gif;base64,R0lG" data-src="/uploads/photo">"#
    )]
    #[case::picture_with_a_real_source(
        r#"<picture><source srcset="/uploads/photo.webp"><img src="//:0"></picture>"#
    )]
    #[case::picture_with_a_lazy_source(
        r#"<picture><source data-srcset="/uploads/photo.webp"><img src="data:image/gif;base64,R0lG"></picture>"#
    )]
    #[case::picture_with_an_image_without_a_source(
        r#"<picture><source srcset="//:0"><img class="lazy"></picture>"#
    )]
    #[case::empty_picture(r#"<picture></picture>"#)]
    #[case::lazy_source_in_an_unlisted_attribute(
        r#"<img src="data:image/gif;base64,R0lG" data-lazy-srcset="https://cdn.example.com/p/123?w=800 800w">"#
    )]
    #[case::lazy_image_file_in_an_unlisted_attribute(r#"<img src="//:0" data-bg="photo.jpg">"#)]
    #[case::picture_with_a_lazy_source_in_an_unlisted_attribute(
        r#"<picture><img src="data:image/gif;base64,R0lG" data-lazy-src-retina="/p/123"></picture>"#
    )]
    #[case::hostless_picture_with_a_lazy_source_of_its_own(
        r#"<picture data-src="/uploads/photo"><img src="//:0"></picture>"#
    )]
    #[case::hostless_picture_with_a_background(
        r#"<picture style="background-image: url(/uploads/photo)"><img src="//:0"></picture>"#
    )]
    #[case::lazy_image_with_only_a_url_template(
        r#"<img class="lazyload" data-src="/cdn/shop/files/photo_{width}x.jpg" data-widths="[180, 360]">"#
    )]
    #[case::hostless_picture_next_to_a_real_image(
        r#"<picture><img src="//:0"></picture><img src="/uploads/photo">"#
    )]
    fn should_find_image_markup_when_an_image_may_have_a_source(#[case] markup: &str) {
        assert!(has_image_markup(markup));
    }

    /// A host-less URL names no image file, even with an image file name.
    #[test]
    fn should_take_a_slot_whose_hidden_image_file_has_no_host_for_a_placeholder() {
        let html =
            Html::parse_fragment(r##"<a href="#" rel="lightbox"><img src="//:0/blank.gif"></a>"##);
        let selector = scraper::Selector::parse("a").unwrap();
        let slot = html.select(&selector).next().unwrap();

        assert!(is_gallery_placeholder(&slot));
    }

    /// A gallery slot whose only image is a host-less `picture` or a `data:` URI placeholder
    /// holds no image capture can fetch.
    #[rstest]
    #[case::hostless_picture(
        r##"<a href="#" rel="lightbox"><picture><source srcset="//:0"><img src="//:0"></picture></a>"##
    )]
    #[case::data_uri_image(
        r##"<a href="#" rel="lightbox"><img src="data:image/png;base64,iVBORw0KGgo=" alt=""></a>"##
    )]
    fn should_take_a_slot_whose_only_image_is_unfetchable_for_a_placeholder(#[case] markup: &str) {
        let html = Html::parse_fragment(markup);
        let selector = scraper::Selector::parse("a").unwrap();
        let slot = html.select(&selector).next().unwrap();

        assert!(is_gallery_placeholder(&slot));
    }

    #[rstest]
    #[case::first_declaration(r#"<div style="background-image: url(/uploads/photo)"></div>"#)]
    #[case::after_a_semicolon(r#"<div style="color: red;background-image: url(/media/1)"></div>"#)]
    #[case::after_a_space(r#"<div style="color: red; background-image: url(/media/1)"></div>"#)]
    #[case::uppercase(r#"<div STYLE="BACKGROUND-IMAGE: url(/uploads/photo)"></div>"#)]
    fn should_find_image_markup_in_a_style_with_a_background_image(#[case] markup: &str) {
        assert!(has_image_markup(markup));
    }
}
