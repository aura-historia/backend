//! The frames of a fetched page, whose documents the crawler follows like the page's links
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

/// The `src` of every `<frame>` and `<iframe>` tag of `html`, in document order, as the page
/// writes them: entities stay encoded, as in the anchors Spider reports, and are decoded once
/// where the links are resolved. A tag inside a comment or a script is read too; what it names
/// passes the follow rules like any found link.
pub(super) fn frame_sources(html: &[u8]) -> Vec<String> {
    let mut sources = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.iter().position(|byte| *byte == b'<') {
        rest = &rest[open + 1..];
        let Some(name) = FRAME_TAGS.iter().find(|name| starts_tag(rest, name)) else {
            continue;
        };
        let (src, tag_len) = src_attribute(&rest[name.len()..]);
        sources.extend(src.filter(|src| !src.trim().is_empty()));
        rest = &rest[(name.len() + tag_len).min(rest.len())..];
    }
    sources
}

/// Whether `bytes` start the tag `name` in any letter case, and not a longer name (`frameset`).
fn starts_tag(bytes: &[u8], name: &[u8]) -> bool {
    bytes.len() > name.len()
        && bytes[..name.len()].eq_ignore_ascii_case(name)
        && (matches!(bytes[name.len()], b'>' | b'/') || bytes[name.len()].is_ascii_whitespace())
}

/// The `src` value of the attributes that follow a tag's name, and how many bytes the tag has
/// left up to its end, the first `>` outside a quoted value, or to the end of `attributes`.
fn src_attribute(attributes: &[u8]) -> (Option<String>, usize) {
    let mut src = None;
    let mut at = 0;
    loop {
        while at < attributes.len()
            && (attributes[at].is_ascii_whitespace() || attributes[at] == b'/')
        {
            at += 1;
        }
        if at >= attributes.len() || attributes[at] == b'>' {
            return (src, at + 1);
        }
        let name_start = at;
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
        if src.is_none() && name.eq_ignore_ascii_case(b"src") {
            src = Some(String::from_utf8_lossy(value).into_owned());
        }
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
            frame_sources(html),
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
            frame_sources(html),
            [
                "https://www.googletagmanager.com/ns.html?id=GTM-X&amp;l=d",
                "/shop/catalogue.htm"
            ]
        );
    }

    #[test]
    fn should_find_no_frame_without_one_or_without_its_source() {
        for html in [
            &b"<html><body><a href=\"/frames/\">frames</a><frameset cols=\"*\"></body></html>"[..],
            b"<html><body><iframe srcdoc=\"<p>x</p>\"></iframe><frame src=\"  \"></body></html>",
            b"<iframe data-src=\"/lazy\"",
            b"<frame src=",
            b"",
        ] {
            assert!(
                frame_sources(html).is_empty(),
                "{}",
                String::from_utf8_lossy(html)
            );
        }
    }
}
