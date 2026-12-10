use std::sync::LazyLock;

use regex::Regex;

use crate::review::model::CrawlerReviewPage;

pub const INDEX_HTML: &str = include_str!("ui/index.html");
pub const APP_JS: &str = include_str!("ui/app.js");
pub const STYLES_CSS: &str = include_str!("ui/styles.css");
pub const INSPECTOR_JS: &str = include_str!("ui/inspector.js");

const INSPECTOR_CSS: &str = r#"
.__crawler_review_hover { outline: 3px solid #f59e0b !important; outline-offset: 2px !important; cursor: crosshair !important; }
.__crawler_review_selected { outline: 3px solid #2563eb !important; outline-offset: 2px !important; background-color: rgba(37, 99, 235, 0.10) !important; }
"#;

pub fn instrument_review_page(page: &CrawlerReviewPage, html: &str) -> String {
    instrument_live_html(&page.url, html)
}

pub fn instrument_live_html(base_url: &str, html: &str) -> String {
    let raw_html =
        expose_noscript_fallbacks(&disable_page_directives(&disable_existing_scripts(html)));
    let base = format!(
        r#"<base href="{}"><style>{}</style>"#,
        escape_html_attr(base_url),
        INSPECTOR_CSS
    );
    // The preview policy admits this script by the hash of `INSPECTOR_JS`, so the element
    // must hold exactly that text.
    let script = format!("<script>{INSPECTOR_JS}</script>");

    let head_end = head_insert_position(&raw_html);
    let with_head = format!("{}{base}{}", &raw_html[..head_end], &raw_html[head_end..]);

    if with_head.contains("</body>") {
        with_head.replacen("</body>", &format!("{script}</body>"), 1)
    } else if with_head.contains("</BODY>") {
        with_head.replacen("</BODY>", &format!("{script}</BODY>"), 1)
    } else {
        format!("{with_head}{script}")
    }
}

/// Where the injected `<base>` goes: right after the opening `<head>` tag, with or without
/// attributes, else after `<html>`, else after the doctype. Text before a doctype would
/// put the page into quirks mode and change its layout.
fn head_insert_position(html: &str) -> usize {
    let lower = html.to_ascii_lowercase();
    ["<head", "<html", "<!doctype"]
        .into_iter()
        .find_map(|tag| after_opening_tag(&lower, tag))
        .unwrap_or(0)
}

fn after_opening_tag(lower_html: &str, tag: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = lower_html[from..].find(tag) {
        let name_end = from + found + tag.len();
        match lower_html.as_bytes().get(name_end) {
            Some(&byte) if byte == b'>' || byte == b'/' || byte.is_ascii_whitespace() => {
                return Some(name_end + lower_html[name_end..].find('>')? + 1);
            }
            _ => from = name_end,
        }
    }
    None
}

fn expose_noscript_fallbacks(html: &str) -> String {
    html.replace("<noscript", r#"<div data-crawler-review-noscript="true""#)
        .replace("<NOSCRIPT", r#"<DIV data-crawler-review-noscript="true""#)
        .replace("</noscript>", "</div>")
        .replace("</NOSCRIPT>", "</DIV>")
}

/// Renames the attributes through which a page could act beyond its own rendering: a
/// `<meta http-equiv>` refresh would navigate the preview frame to the live shop page, out of
/// the preview policy, and a `<meta name="referrer">` or `referrerpolicy` attribute would
/// override the preview's `no-referrer`.
fn disable_page_directives(html: &str) -> String {
    static DIRECTIVES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)(<[a-z][^<>]*?\s)(http-equiv|referrerpolicy|name\s*=\s*["']?\s*referrer\b)"#,
        )
        .unwrap_or_else(|error| panic!("{error}"))
    });
    DIRECTIVES
        .replace_all(html, "${1}data-crawler-review-disabled-$2")
        .into_owned()
}

fn disable_existing_scripts(html: &str) -> String {
    html.replace(
        "<script",
        r#"<script type="text/plain" data-crawler-review-disabled="true""#,
    )
    .replace(
        "<SCRIPT",
        r#"<SCRIPT type="text/plain" data-crawler-review-disabled="true""#,
    )
}

fn escape_html_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::{APP_JS, INSPECTOR_JS, instrument_live_html};
    use crate::network::policy::{DomainFailureKind, NetworkErrorKind};
    use crate::review::model::SourceLabel;
    use crate::scraper::plausibility::{CrossPageCheck, IdentityAgreementCheck, PlausibilityCheck};
    use crate::spider::discovery::website_spider::{CrawlCooldownProfile, CrawlFailureKind};

    fn code(check: impl serde::Serialize) -> String {
        match serde_json::to_value(check) {
            Ok(serde_json::Value::String(code)) => code,
            other => panic!("a check must serialize as its code: {other:?}"),
        }
    }

    /// The console explains the per-page, cross-page and identity agreement check codes of
    /// the schema matrix itself, so each code must keep the crawler's description and none
    /// may go stale.
    #[test]
    fn should_describe_every_plausibility_check_code_as_the_crawler_does() {
        let checks: Vec<(String, &str)> = PlausibilityCheck::ALL
            .into_iter()
            .map(|check| (code(check), check.description()))
            .chain(
                CrossPageCheck::ALL
                    .into_iter()
                    .map(|check| (code(check), check.description())),
            )
            .chain(
                IdentityAgreementCheck::ALL
                    .into_iter()
                    .map(|check| (code(check), check.description())),
            )
            .collect();
        let console_descriptions = APP_JS
            .split_once("const plausibilityCheckDescriptions = {")
            .and_then(|(_, rest)| rest.split_once("};"))
            .map(|(entries, _)| entries)
            .unwrap_or_else(|| panic!("app.js must define plausibilityCheckDescriptions"));

        for (code, description) in &checks {
            assert!(
                console_descriptions.contains(&format!("{code}: '{description}'")),
                "app.js must describe {code} as '{description}'"
            );
        }
        assert_eq!(
            console_descriptions.matches(": '").count(),
            checks.len(),
            "app.js describes a check code the crawler does not report"
        );
    }

    const BASE: &str = r#"<base href="https://shop.example/p?a=1&amp;b=2">"#;

    #[test]
    fn should_inject_the_base_right_after_a_head_tag_with_attributes() {
        let html = r#"<!DOCTYPE html><html lang="de"><HEAD prefix="og: x"><title>T</title></HEAD><header></header><body></body></html>"#;

        let preview = instrument_live_html("https://shop.example/p?a=1&b=2", html);

        assert!(preview.starts_with(&format!(
            r#"<!DOCTYPE html><html lang="de"><HEAD prefix="og: x">{BASE}<style>"#
        )));
        assert_eq!(preview.matches("<base ").count(), 1);
    }

    #[test]
    fn should_keep_the_doctype_first_when_the_page_has_no_head() {
        let doctype_only =
            instrument_live_html("https://shop.example/p?a=1&b=2", "<!doctype html><p>x</p>");
        let fragment = instrument_live_html("https://shop.example/p?a=1&b=2", "<p>x</p>");

        assert!(doctype_only.starts_with(&format!("<!doctype html>{BASE}")));
        assert!(fragment.starts_with(BASE));
    }

    /// The preview policy admits the inspector by the hash of `INSPECTOR_JS`, so the injected
    /// element must hold exactly that text, and shop scripts must be inert.
    #[test]
    fn should_inject_the_inspector_verbatim_and_disable_shop_scripts() {
        let preview = instrument_live_html(
            "https://shop.example/",
            "<html><head></head><body><script src=\"/a.js\"></script></body></html>",
        );

        assert!(preview.contains(&format!("<script>{INSPECTOR_JS}</script></body>")));
        assert!(preview.contains(
            r#"<script type="text/plain" data-crawler-review-disabled="true" src="/a.js">"#
        ));
    }

    /// Shop scripts stay inert, so the inspector itself reveals lazy images from the attributes
    /// lazy-loading scripts read: instrumenting must leave those attributes intact, and the
    /// inspector must copy each into the attribute whose syntax its value has, `src` or `srcset`.
    #[test]
    fn should_keep_lazy_image_attributes_for_the_inspector_to_reveal() {
        let lazy_attributes = [
            ("src", "data-src", "/a.jpg"),
            ("src", "data-lazy-src", "/b.jpg"),
            ("src", "data-original", "/c.jpg"),
            ("src", "data-lazy", "/d.jpg"),
            ("srcset", "data-srcset", "/e.webp 1x"),
            ("srcset", "data-lazy-srcset", "/f.jpg 2x"),
        ];
        let images: String = lazy_attributes
            .iter()
            .map(|(_, name, value)| {
                format!(
                    r#"<img src="data:image/gif;base64,R0lGOD" {name}="{value}" loading="lazy">"#
                )
            })
            .collect();
        let preview = instrument_live_html(
            "https://shop.example/",
            &format!(
                r#"<html><head></head><body>{images}<picture><source data-srcset="/g.webp"><img data-src="/g.jpg"></picture></body></html>"#
            ),
        );
        let sources = INSPECTOR_JS
            .split_once("const lazyImageSources = {")
            .and_then(|(_, rest)| rest.split_once("};"))
            .map(|(entries, _)| entries)
            .unwrap_or_else(|| panic!("inspector.js must define lazyImageSources"));
        let copied_into = |target: &str| {
            sources
                .lines()
                .find_map(|line| line.trim().strip_prefix(&format!("{target}: [")))
                .unwrap_or_else(|| {
                    panic!("lazyImageSources must name what it copies into {target}")
                })
        };

        for (target, name, value) in lazy_attributes {
            assert!(preview.contains(&format!(r#"{name}="{value}""#)));
            assert!(
                copied_into(target).contains(&format!("'{name}'")),
                "inspector.js must copy {name} into {target}"
            );
        }
        assert!(preview.contains(r#"<source data-srcset="/g.webp">"#));
    }

    #[test]
    fn should_not_take_a_header_element_for_the_head() {
        let preview = instrument_live_html(
            "https://shop.example/p?a=1&b=2",
            "<html><body><header>h</header></body></html>",
        );

        assert!(preview.starts_with(&format!("<html>{BASE}<style>")));
    }

    /// A refresh would navigate the preview frame to the live page, outside the preview
    /// policy; a referrer directive would override its `no-referrer`.
    #[test]
    fn should_disable_refresh_and_referrer_directives_of_the_shop_page() {
        let preview = instrument_live_html(
            "https://shop.example/",
            r#"<head><META HTTP-EQUIV="refresh" content="0;url=https://shop.example/x"><meta name="referrer" content="unsafe-url"><meta name="description" content="d"></head><body><p>the http-equiv name=referrer text</p><img referrerPolicy="unsafe-url" src="a.png"></body>"#,
        );

        assert!(preview.contains(r#"<META data-crawler-review-disabled-HTTP-EQUIV="refresh""#));
        assert!(preview.contains(r#"<meta data-crawler-review-disabled-name="referrer""#));
        assert!(preview.contains(r#"<meta name="description""#));
        assert!(preview.contains("<p>the http-equiv name=referrer text</p>"));
        assert!(
            preview.contains(r#"<img data-crawler-review-disabled-referrerPolicy="unsafe-url""#)
        );
    }

    /// The line of the console's failure table that describes `kind`.
    fn failure_entry(kind: &str) -> &'static str {
        let table = APP_JS
            .split_once("const FAILURES = {")
            .and_then(|(_, rest)| rest.split_once("\n};"))
            .map(|(entries, _)| entries)
            .unwrap_or_else(|| panic!("app.js must define FAILURES"));
        table
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{kind}: {{")))
            .unwrap_or_else(|| panic!("app.js must explain the failure kind {kind}"))
    }

    /// Every persisted crawl and scrape failure kind has a label, a cause and the next step the
    /// crawler's cooldown profile implies; a kind the table lacks would show as raw text.
    #[test]
    fn should_explain_every_crawl_and_scrape_failure_kind_as_the_crawler_retries_it() {
        for kind in CrawlFailureKind::ALL {
            let profile = match kind.cooldown_profile() {
                CrawlCooldownProfile::Transient => "transient",
                CrawlCooldownProfile::Recoverable => "recoverable",
                CrawlCooldownProfile::DurableBlock => "durable",
            };
            let entry = failure_entry(kind.as_str());
            assert!(
                entry.contains(&format!("profile: '{profile}'")),
                "app.js must give {kind} the {profile} profile: {entry}"
            );
            assert!(
                entry.contains("label: '") && entry.contains("cause: "),
                "{entry}"
            );
        }
        for kind in DomainFailureKind::ALL {
            let entry = failure_entry(kind.as_str());
            assert!(entry.contains("profile: 'circuit'"), "{entry}");
        }
    }

    /// A robots refusal names its source: robots.txt, or the page's own directives.
    #[test]
    fn should_explain_each_robots_refusal_by_its_source() {
        for (kind, label) in [
            (
                NetworkErrorKind::RobotsDisallowed,
                "Disallowed by robots.txt",
            ),
            (
                NetworkErrorKind::RobotsUnreachable,
                "robots.txt unreachable",
            ),
            (
                NetworkErrorKind::RobotsConnectionDropped,
                "robots.txt connection dropped",
            ),
            (
                NetworkErrorKind::RobotsCrawlDelayTooLong,
                "Crawl-delay too long",
            ),
            (
                NetworkErrorKind::PageDirectiveDisallowed,
                "Refused by page directives",
            ),
        ] {
            let entry = failure_entry(&format!("{kind:?}"));
            assert!(entry.contains(&format!("label: '{label}'")), "{entry}");
            assert!(entry.contains("profile: 'page'"), "{entry}");
        }
    }

    /// The labels the console offers are the ones the crawler offers for a new label, in their
    /// order; the retired one it only names.
    #[test]
    fn should_offer_exactly_the_source_labels_the_crawler_offers() {
        let table = APP_JS
            .split_once("const SOURCE_LABELS = {")
            .and_then(|(_, rest)| rest.split_once("\n};"))
            .map(|(entries, _)| entries)
            .unwrap_or_else(|| panic!("app.js must define SOURCE_LABELS"));
        let offered: Vec<&str> = table
            .lines()
            .filter_map(|line| line.trim_start().split_once(": '").map(|(key, _)| key))
            .collect();

        assert_eq!(
            SourceLabel::OFFERED.map(SourceLabel::as_str).to_vec(),
            offered
        );
        for label in SourceLabel::ALL
            .into_iter()
            .filter(|label| label.is_retired())
        {
            assert!(
                APP_JS.contains(&format!("    {}: '", label.as_str())),
                "app.js must name the retired label {label:?}"
            );
        }
    }

    /// The names in the `table` of app.js, a one-statement object literal.
    fn table_keys(table: &str) -> Vec<&'static str> {
        let entries = APP_JS
            .split_once(&format!("const {table} = {{"))
            .and_then(|(_, rest)| rest.split_once("};"))
            .map(|(entries, _)| entries)
            .unwrap_or_else(|| panic!("app.js must define {table}"));
        entries
            .split(": '")
            .filter_map(|before| {
                before
                    .rsplit(|character: char| character != '_' && !character.is_alphanumeric())
                    .next()
            })
            .filter(|key| !key.is_empty())
            .collect()
    }

    /// The console names every stage and reach the source list accepts and every label that can
    /// block a source, so no chip or reason shows a raw value.
    #[test]
    fn should_name_every_stage_reach_and_blocking_label() {
        use crate::review::model::{QueryValue, SourceReach, SourceStage};
        let sorted = |mut names: Vec<&'static str>| {
            names.sort_unstable();
            names
        };

        assert_eq!(
            sorted(table_keys("SOURCE_STAGE_NAMES")),
            sorted(SourceStage::VALUES.iter().map(|(name, _)| *name).collect())
        );
        assert_eq!(
            sorted(table_keys("SOURCE_REACH_NAMES")),
            sorted(SourceReach::VALUES.iter().map(|(name, _)| *name).collect())
        );
        assert_eq!(
            sorted(table_keys("BLOCKING_LABEL_NAMES")),
            sorted(SourceLabel::ALL.map(SourceLabel::as_str).to_vec())
        );
    }

    /// The parameters of every `#sources` link app.js writes out, without a value it fills in
    /// at run time.
    fn source_list_links() -> Vec<Vec<(&'static str, &'static str)>> {
        APP_JS
            .split("#sources&")
            .skip(1)
            .map(|rest| {
                let end = rest
                    .find(|character: char| {
                        !character.is_ascii_alphanumeric() && !"_=&".contains(character)
                    })
                    .unwrap_or(rest.len());
                rest[..end]
                    .split('&')
                    .filter_map(|parameter| parameter.split_once('='))
                    .filter(|(_, value)| !value.is_empty())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn should_link_only_to_source_lists_the_console_serves() {
        use crate::review::model::{
            QueryValue, SortDirection, SourceActivity, SourceReach, SourceSort, SourceStage,
            SourceStatus,
        };
        fn accepts<T: QueryValue>(value: &str) -> bool {
            T::VALUES.iter().any(|(name, _)| *name == value)
        }

        for (name, value) in source_list_links().into_iter().flatten() {
            let accepted = match name {
                "status" => accepts::<SourceStatus>(value),
                "reach" => accepts::<SourceReach>(value),
                "stage" => accepts::<SourceStage>(value),
                "activity" => accepts::<SourceActivity>(value),
                "sort" => accepts::<SourceSort>(value),
                "dir" => accepts::<SortDirection>(value),
                _ => false,
            };
            assert!(accepted, "the source list does not accept {name}={value}");
        }
    }

    /// The Live ring counts the reachable antique shops only, so the Overview also links every
    /// stage of all crawl-enabled sources: with the qualification gate off none is qualified.
    #[test]
    fn should_link_each_stage_of_the_reachable_shops_and_of_all_crawl_enabled_sources() {
        let links = source_list_links();

        for stage in [
            "scraping",
            "no_url_pattern",
            "no_product_schema",
            "not_scraping",
        ] {
            assert!(
                links.contains(&vec![("reach", "reachable"), ("stage", stage)]),
                "the Live ring must link the reachable sources in the stage {stage}"
            );
            assert!(
                links.contains(&vec![("stage", stage)]),
                "the Overview must link all sources in the stage {stage}"
            );
        }
    }

    /// A crawl-enabled source that needs no attention is not live once its last scraped page is
    /// older than the stale days, so its rows must not call it healthy.
    #[test]
    fn should_not_call_a_source_healthy_whose_last_scrape_is_older_than_the_stale_days() {
        assert!(
            APP_JS.contains(
                "if (scrapeLapsed(source)) return {key: 'healthy', tone: 'warn', text: `No page scraped for "
            ),
            "primaryStatus must tell a lapsed source from a healthy one"
        );
    }

    #[test]
    fn should_show_an_unknown_failure_kind_as_persisted() {
        assert!(
            APP_JS.contains("return {label: text || 'Unknown failure', cause: '', next: ''};"),
            "describeFailure falls back to the persisted kind"
        );
    }
}
