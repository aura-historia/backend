//! The documents a fetched page has a browser load that Spider does not extract, which the
//! crawler follows like the page's links
//! (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
//!
//! Spider extracts only anchors, so a shop built as a `<frameset>` offers it no link at all: its
//! navigation and catalogue are the frames' documents. The crawler reads `<frame src>` and
//! `<iframe src>` itself and records them with the page's links, so the same follow rules admit
//! them and the crawl's frontier reaches them.
//!
//! The relay reads every page Spider fetches and must keep up with it, and most shop pages carry
//! an `<iframe>` (a tag manager's, a video's), so the page is not parsed into a document: each
//! frame tag is read on its own, in one pass over the bytes.

/// The tag names read, in lower case.
const FRAME_TAGS: [&[u8]; 2] = [b"frame", b"iframe"];

/// The elements whose content is text, not tags, in lower case: a frame tag written in a script
/// (a product description as a JSON string, a `document.write`) or a title is no frame of the
/// page. `<noscript>` is markup to a crawler, which runs no script.
const RAW_TEXT_TAGS: [&[u8]; 5] = [b"script", b"style", b"textarea", b"title", b"xmp"];

/// The documents `html` has a browser load that Spider does not extract, in document order, as
/// the page writes them: entities stay encoded, as in the anchors Spider reports, and are decoded
/// once where the links are resolved. They are the `src` of every `<frame>` and `<iframe>` tag.
/// Tags in comments and in the text of scripts, styles, titles and text areas are none of them,
/// and a tag the body ends inside of is dropped, as a browser drops it.
pub(super) fn page_sources(html: &[u8]) -> Vec<String> {
    let mut sources = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.iter().position(|byte| *byte == b'<') {
        rest = &rest[open + 1..];
        if let Some(comment) = rest.strip_prefix(b"!--") {
            rest = after(comment, b"-->");
            continue;
        }
        if let Some(element) = RAW_TEXT_TAGS.iter().find(|name| starts_tag(rest, name)) {
            rest = at_end_tag(&rest[element.len()..], element);
            continue;
        }
        let Some(name) = FRAME_TAGS.iter().find(|name| starts_tag(rest, name)) else {
            continue;
        };
        let (attributes, tag_len) = tag_attributes(&rest[name.len()..]);
        let src = attributes.and_then(|attributes| attribute(&attributes, b"src"));
        sources.extend(src.filter(|src| !src.trim().is_empty()));
        rest = &rest[(name.len() + tag_len).min(rest.len())..];
    }
    sources
}

/// What follows the first `end` in `bytes`; nothing when there is none.
fn after<'a>(bytes: &'a [u8], end: &[u8]) -> &'a [u8] {
    bytes
        .windows(end.len())
        .position(|window| window == end)
        .map_or(&[], |at| &bytes[at + end.len()..])
}

/// `text` from the `/` of the first end tag of `element` in any letter case on; nothing when
/// the element does not end.
fn at_end_tag<'a>(text: &'a [u8], element: &[u8]) -> &'a [u8] {
    let mut rest = text;
    while let Some(open) = rest.iter().position(|byte| *byte == b'<') {
        rest = &rest[open + 1..];
        if let Some(name) = rest.strip_prefix(b"/")
            && starts_tag(name, element)
        {
            return rest;
        }
    }
    &[]
}

/// Whether `bytes` start the tag `name` in any letter case, and not a longer name (`frameset`).
fn starts_tag(bytes: &[u8], name: &[u8]) -> bool {
    bytes.len() > name.len()
        && bytes[..name.len()].eq_ignore_ascii_case(name)
        && (matches!(bytes[name.len()], b'>' | b'/') || bytes[name.len()].is_ascii_whitespace())
}

/// An attribute of a tag: its name and its value, as the page writes them.
type Attribute<'a> = (&'a [u8], &'a [u8]);

/// The value of the first attribute named `name` in any letter case among `attributes`.
fn attribute(attributes: &[Attribute<'_>], name: &[u8]) -> Option<String> {
    attributes
        .iter()
        .find(|(attribute, _)| attribute.eq_ignore_ascii_case(name))
        .map(|(_, value)| String::from_utf8_lossy(value).into_owned())
}

/// The names and values of the attributes that follow a tag's name, and how many bytes the tag
/// has left up to its end, the first `>` outside a quoted value; `None` for a tag `attributes`
/// ends inside of.
fn tag_attributes(attributes: &[u8]) -> (Option<Vec<Attribute<'_>>>, usize) {
    let mut values = Vec::new();
    let mut at = 0;
    loop {
        while at < attributes.len()
            && (attributes[at].is_ascii_whitespace() || attributes[at] == b'/')
        {
            at += 1;
        }
        if at >= attributes.len() {
            return (None, at);
        }
        if attributes[at] == b'>' {
            return (Some(values), at + 1);
        }
        let name_start = at;
        // A name may start with `=`, which then is part of it.
        if attributes[at] == b'=' {
            at += 1;
        }
        while at < attributes.len()
            && !attributes[at].is_ascii_whitespace()
            && !matches!(attributes[at], b'=' | b'>' | b'/')
        {
            at += 1;
        }
        let name = &attributes[name_start..at];
        while at < attributes.len() && attributes[at].is_ascii_whitespace() {
            at += 1;
        }
        if attributes.get(at) != Some(&b'=') {
            continue;
        }
        at += 1;
        while at < attributes.len() && attributes[at].is_ascii_whitespace() {
            at += 1;
        }
        let value = match attributes.get(at) {
            Some(quote @ (b'"' | b'\'')) => {
                let start = at + 1;
                let end = attributes[start..]
                    .iter()
                    .position(|byte| byte == quote)
                    .map_or(attributes.len(), |len| start + len);
                at = end + 1;
                &attributes[start..end]
            }
            _ => {
                let start = at;
                while at < attributes.len()
                    && !attributes[at].is_ascii_whitespace()
                    && attributes[at] != b'>'
                {
                    at += 1;
                }
                &attributes[start..at]
            }
        };
        values.push((name, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_the_frames_of_a_frameset_page_in_document_order() {
        let html = br#"<HTML><HEAD><TITLE>Antiquariat</TITLE></HEAD>
            <FRAMESET COLS="200,*"><FRAME NAME="left" SRC="left_index.html" NORESIZE>
            <frameset rows="*,40"><frame src=body_index.html><frame name='f' src=' footer_index.html '/></frameset>
            <NOFRAMES>Your browser does not support frames.</NOFRAMES></FRAMESET></HTML>"#;

        assert_eq!(
            page_sources(html),
            ["left_index.html", "body_index.html", " footer_index.html "]
        );
    }

    #[test]
    fn should_read_iframes_of_an_ordinary_page_with_their_entities_encoded() {
        let html = br#"<html><body><a href="/a">a</a>
            <noscript><iframe src="https://www.googletagmanager.com/ns.html?id=GTM-X&amp;l=d"
              height="0" style="display:none"></iframe></noscript>
            <IFRAME title="a > b" SRC="/shop/catalogue.htm"></IFRAME></body></html>"#;

        assert_eq!(
            page_sources(html),
            [
                "https://www.googletagmanager.com/ns.html?id=GTM-X&amp;l=d",
                "/shop/catalogue.htm"
            ]
        );
    }

    #[test]
    fn should_read_the_first_source_however_the_attributes_are_spaced() {
        let html = b"<FRAME SRC = \"a\" src=b><frame\n=\tSRC=c><frame/src=d><frame a='x'src=e>";

        assert_eq!(page_sources(html), ["a", "c", "d", "e"]);
    }

    #[test]
    fn should_read_no_frame_in_a_comment_or_the_text_of_a_script() {
        let html = br#"<!-- <frame src="alt/navi.htm"> --><title><iframe src=t></title>
            <script>var p={"d":"<iframe width=\"560\" src=\"https:\/\/www.youtube.com\/embed\/abc\">"};
              document.write('<iframe src="/cgi-bin/count.pl?p=' + escape(location.href) + '">');</SCRIPT>
            <style>/* <frame src=s> */</style><iframe src="/katalog.htm"></iframe>"#;

        assert_eq!(page_sources(html), ["/katalog.htm"]);
    }

    #[test]
    fn should_find_no_frame_without_one_or_without_its_source() {
        for html in [
            &b"<html><body><a href=\"/frames/\">frames</a><frameset cols=\"*\"></body></html>"[..],
            b"<html><body><iframe srcdoc=\"<p>x</p>\"></iframe><frame src=\"  \"></body></html>",
            b"<iframe data-src=\"/lazy\">",
            b"<frameset src=\"x\"><framex src=\"y\">",
            b"<frame src=",
            b"<iframe src=\"https://shop.example/kat",
            b"<frame src=a",
            b"<script><frame src=a>",
            b"<!-- <frame src=a>",
            b"",
        ] {
            assert!(
                page_sources(html).is_empty(),
                "{}",
                String::from_utf8_lossy(html)
            );
        }
    }
}
