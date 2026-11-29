//! Empty documents: a fetched page with no title, no visible text and nothing else a schema could
//! extract or a browser could render, such as the empty body a shop answers for a deleted
//! product, or one whose only script alerts and sends the browser to the homepage. No schema fits
//! such a page, so [scraping keeps it out of schema
//! authoring](crate::scraper::scraper_service::service::ScraperServiceImpl::keep_non_product_page_out_of_authoring)
//! (`docs/crawler/extraction-and-review.md#empty-documents`).

use regex::Regex;
use scraper::node::Element;
use scraper::{Html, Node};
use std::sync::LazyLock;

/// Elements that show or carry content without any text: media, embedded documents and the
/// controls of a form, such as a bot check's or a login wall's.
const CONTENT_ELEMENTS: [&str; 18] = [
    "img", "picture", "video", "audio", "iframe", "frame", "frameset", "object", "embed", "svg",
    "canvas", "math", "form", "input", "button", "select", "textarea", "a",
];

/// `<meta name>` values that only tell a browser how to render or index the page.
const RENDERING_HINT_NAMES: [&str; 7] = [
    "viewport",
    "referrer",
    "format-detection",
    "theme-color",
    "color-scheme",
    "robots",
    "googlebot",
];

/// `<meta http-equiv>` values that only describe the response.
const RESPONSE_HINT_HTTP_EQUIVS: [&str; 6] = [
    "content-type",
    "x-ua-compatible",
    "content-language",
    "cache-control",
    "pragma",
    "expires",
];

/// Inline script code that does nothing but show alerts and send the browser to the shop's
/// homepage, as some shop systems answer a deleted product
/// (`alert('상품이 존재하지 않습니다.');parent.location.href='/';`). The homepage is the root path
/// only: a navigation to any other page may lead to the product, so it is not matched.
static HOMEPAGE_NAVIGATION: LazyLock<Regex> = LazyLock::new(|| {
    let alert = r#"(?:window\.)?alert\(\s*(?:'[^'\\]*'|"[^"\\]*")\s*\)"#;
    let target = r#"(?:'/'|"/")"#;
    let navigation = format!(
        r"(?:(?:window|parent|top|self|document)\.)?location(?:\.href\s*=\s*{target}|\s*=\s*{target}|\.(?:replace|assign)\(\s*{target}\s*\))"
    );
    Regex::new(&format!(r"^(?:\s*{alert}\s*;)*\s*{navigation}\s*;?\s*$"))
        .expect("homepage navigation regex")
});

/// What an [`empty_document`] is: a blank page, or one whose only code sends the browser to the
/// homepage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmptyDocument {
    /// Nothing but markup without content, such as an empty body.
    Blank,
    /// Its only script shows alerts and navigates to the shop's homepage, the way an HTTP redirect
    /// to the homepage answers a removed product.
    NavigatesToHomepage,
}

/// What an empty document `html` is, `None` for any other page: it holds no text outside
/// `<script>` and `<style>`, title included, and nothing that shows or carries content without
/// text; its only code, if any, alerts and navigates to the homepage. Any lookalike fails closed
/// and is not empty: a script that loads or runs other code (a JavaScript-rendered shell, a bot
/// check), a form control (an access check, a login wall), a meta refresh, metadata a schema
/// could read, an event handler, media or a link.
pub(crate) fn empty_document(html: &str) -> Option<EmptyDocument> {
    let document = Html::parse_document(html);
    let mut navigates_to_homepage = false;
    for node in document.tree.root().descendants() {
        let shows_content = match node.value() {
            Node::Text(text) => {
                !text.trim().is_empty()
                    && !node
                        .parent()
                        .and_then(|parent| parent.value().as_element())
                        .is_some_and(|parent| matches!(parent.name(), "script" | "style"))
            }
            Node::Element(element) => {
                let code = || {
                    node.children()
                        .filter_map(|child| child.value().as_text())
                        .map(|text| &**text)
                        .collect::<String>()
                };
                match element_content(element, code) {
                    ElementContent::None => false,
                    ElementContent::HomepageNavigation => {
                        navigates_to_homepage = true;
                        false
                    }
                    ElementContent::Content => true,
                }
            }
            _ => false,
        };
        if shows_content {
            return None;
        }
    }
    Some(if navigates_to_homepage {
        EmptyDocument::NavigatesToHomepage
    } else {
        EmptyDocument::Blank
    })
}

/// What an element shows or carries on its own, apart from text nodes below it.
enum ElementContent {
    None,
    /// A script whose only code alerts and navigates to the homepage.
    HomepageNavigation,
    Content,
}

/// What `element` shows or carries on its own; `code` reads the text it holds, which a script
/// runs.
fn element_content(element: &Element, code: impl FnOnce() -> String) -> ElementContent {
    if element
        .attrs()
        .any(|(name, value)| name.starts_with("on") && !value.trim().is_empty())
    {
        return ElementContent::Content;
    }
    match element.name() {
        "script" if element.attr("src").is_some() => ElementContent::Content,
        "script" => {
            let code = code();
            if code.trim().is_empty() {
                ElementContent::None
            } else if HOMEPAGE_NAVIGATION.is_match(&code) {
                ElementContent::HomepageNavigation
            } else {
                ElementContent::Content
            }
        }
        "meta" if meta_carries_content(element) => ElementContent::Content,
        name if CONTENT_ELEMENTS.contains(&name) => ElementContent::Content,
        _ => ElementContent::None,
    }
}

/// Whether a `<meta>` element is more than a rendering or response hint: a refresh, which
/// redirects, or a value a schema could read, such as `og:title` or an `itemprop`.
fn meta_carries_content(element: &Element) -> bool {
    let is_hint = |value: Option<&str>, hints: &[&str]| {
        value.is_some_and(|value| hints.contains(&value.trim().to_ascii_lowercase().as_str()))
    };
    if element
        .attr("content")
        .is_none_or(|content| content.trim().is_empty())
    {
        return false;
    }
    let http_equiv = element.attr("http-equiv");
    if http_equiv.is_some() {
        return !is_hint(http_equiv, &RESPONSE_HINT_HTTP_EQUIVS);
    }
    element.attr("property").is_some()
        || element.attr("itemprop").is_some()
        || !is_hint(element.attr("name"), &RENDERING_HINT_NAMES)
}

#[cfg(test)]
mod tests {
    use super::{EmptyDocument, empty_document};

    fn is_empty_document(html: &str) -> bool {
        empty_document(html).is_some()
    }

    #[test]
    fn should_read_a_document_without_title_text_or_content_as_empty() {
        for html in [
            "",
            "   \n",
            "<html><head></head><body></body></html>",
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title> </title></head><body>\n</body></html>",
            "<html><body><script></script></body></html>",
            "<script type=\"text/javascript\">alert('상품이 존재하지 않습니다.');parent.location.href='/';</script>",
            "<script>window.location.replace(\"/\")</script>",
            "<html><head><meta name=\"viewport\" content=\"width=device-width\"><meta http-equiv=\"Content-Type\" content=\"text/html; charset=euc-kr\"><link rel=\"stylesheet\" href=\"/s.css\"><style>body{margin:0}</style></head><body><div class=\"wrap\"><span></span></div><!-- removed --></body></html>",
        ] {
            assert!(is_empty_document(html), "{html:?}");
        }
    }

    #[test]
    fn should_tell_a_homepage_navigation_from_a_blank_page() {
        assert_eq!(empty_document(""), Some(EmptyDocument::Blank));
        assert_eq!(
            empty_document("<html><body><script> </script></body></html>"),
            Some(EmptyDocument::Blank)
        );
        assert_eq!(
            empty_document(
                "<script type=\"text/javascript\">alert('상품이 존재하지 않습니다.');parent.location.href='/';</script>"
            ),
            Some(EmptyDocument::NavigatesToHomepage)
        );
    }

    #[test]
    fn should_not_read_a_page_with_a_title_or_visible_text_as_empty() {
        for html in [
            "<html><head><title>Antique chair</title></head><body></body></html>",
            "<html><body><p>Sold</p></body></html>",
            "plain text",
            "<html><body><noscript>Please enable JavaScript</noscript></body></html>",
        ] {
            assert!(!is_empty_document(html), "{html:?}");
        }
    }

    /// The lookalikes the empty-document rule must never take: each is near-empty but a page a
    /// browser, a schema or a later scrape could still read a product from.
    #[test]
    fn should_not_read_a_near_empty_lookalike_as_empty() {
        for (lookalike, html) in [
            (
                "JavaScript-rendered shell",
                "<html><head><script src=\"/app.js\"></script></head><body><div id=\"root\"></div></body></html>",
            ),
            (
                "inline script",
                "<html><body><script>window.location.reload()</script></body></html>",
            ),
            (
                "access check",
                "<html><body><form name=\"check\" method=\"post\"><input type=\"hidden\" name=\"is_newpage_ip_limit\" value=\"1\"></form></body></html>",
            ),
            (
                "navigation to another page",
                "<script>alert('Moved');location.href='/item/1';</script>",
            ),
            (
                "navigation after other code",
                "<script>track();parent.location.href='/';</script>",
            ),
            (
                "meta refresh",
                "<html><head><meta http-equiv=\"refresh\" content=\"0; url=/item/1\"></head><body></body></html>",
            ),
            (
                "Open Graph title",
                "<html><head><meta property=\"og:title\" content=\"Antique chair\"></head><body></body></html>",
            ),
            (
                "JSON-LD",
                "<html><head><script type=\"application/ld+json\">{\"@type\":\"Product\"}</script></head><body></body></html>",
            ),
            (
                "event handler",
                "<html><body onload=\"render()\"></body></html>",
            ),
            (
                "image",
                "<html><body><img src=\"/chair.jpg\"></body></html>",
            ),
            (
                "frame",
                "<html><body><iframe src=\"/shop\"></iframe></body></html>",
            ),
            ("link", "<html><body><a href=\"/item/1\"></a></body></html>"),
        ] {
            assert!(!is_empty_document(html), "{lookalike}: {html:?}");
        }
    }
}
