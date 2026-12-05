//! The frames of a fetched page, whose documents the crawler follows like the page's links
//! (`docs/crawler/scheduling-and-retries.md#discovery-coverage`).
//!
//! Spider extracts only anchors, so a shop built as a `<frameset>` offers it no link at all: its
//! navigation and catalogue are the frames' documents. The crawler reads `<frame src>` and
//! `<iframe src>` itself and records them with the page's links, so the same follow rules admit
//! them and the crawl's frontier reaches them.

use scraper::{Html, Selector};
use std::sync::LazyLock;

/// How the elements start, in any letter case. `<frame` also starts `<frameset`, which has no
/// `src` and selects nothing.
const FRAME_TAG_STARTS: [&[u8]; 2] = [b"<frame", b"<iframe"];

static FRAMES: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("frame[src], iframe[src]").expect("frame selector"));

/// The `src` of every `<frame>` and `<iframe>` of `html`, in document order, as the page writes
/// them. The page is parsed only when it names one of the elements at all.
pub(super) fn frame_sources(html: &[u8]) -> Vec<String> {
    let names_frame = FRAME_TAG_STARTS.iter().any(|start| {
        html.windows(start.len())
            .any(|window| window.eq_ignore_ascii_case(start))
    });
    if !names_frame {
        return Vec::new();
    }
    Html::parse_document(&String::from_utf8_lossy(html))
        .select(&FRAMES)
        .filter_map(|frame| frame.value().attr("src"))
        .filter(|src| !src.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_the_frames_of_a_frameset_page_in_document_order() {
        let html = br#"<HTML><HEAD><TITLE>Antiquariat</TITLE></HEAD>
            <FRAMESET COLS="200,*"><FRAME SRC="left_index.html" NAME="nav">
            <frameset rows="*,40"><frame src="body_index.html"><frame src=" footer_index.html "></frameset>
            <NOFRAMES>Your browser does not support frames.</NOFRAMES></FRAMESET></HTML>"#;

        assert_eq!(
            frame_sources(html),
            ["left_index.html", "body_index.html", " footer_index.html "]
        );
    }

    #[test]
    fn should_read_iframes_of_an_ordinary_page() {
        let html = br#"<html><body><a href="/a">a</a>
            <iframe src="https://www.youtube.com/embed/x"></iframe>
            <IFRAME SRC="/shop/catalogue.htm"></IFRAME></body></html>"#;

        assert_eq!(
            frame_sources(html),
            ["https://www.youtube.com/embed/x", "/shop/catalogue.htm"]
        );
    }

    #[test]
    fn should_find_no_frame_without_one_or_without_its_source() {
        for html in [
            &b"<html><body><a href=\"/frames/\">frames</a></body></html>"[..],
            b"<html><body><iframe srcdoc=\"<p>x</p>\"></iframe><frame src=\"  \"></body></html>",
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
