//! A schema's `sanitize` affixes: regexes the crawler anchors at the start (`<field>_prefix`) or
//! the end (`<field>_suffix`) of each extracted value of a field, for text the shop adds to the
//! one element that holds the value, such as an item number after a title, a `VERKAUFT-` before
//! it or the shop's name after a description. The crawler anchors them, so an affix never cuts
//! text out of the middle of a value.
//!
//! A kept affix (`<field>_keep_prefix`, `<field>_keep_suffix`, `<field>_keep_line`) is the
//! opposite: the value becomes the affix's match alone, such as the sold marker `SOLD` at the start
//! of a heading or `VERKAUFT` on a line of its own inside a paragraph, and a value without a match
//! is dropped ([`KeptAffixes`]).

use regex::{Regex, RegexBuilder};

/// Most patterns one key may list.
pub(crate) const MAX_AFFIX_PATTERNS: usize = 10;
/// Longest pattern, in characters.
pub(crate) const MAX_AFFIX_PATTERN_CHARS: usize = 200;
/// Compiled size limit of one pattern, far above what a short affix needs (Unicode `\w` included)
/// and far below the regex crate's default, so a pathological pattern is refused when validated.
const AFFIX_REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Where an affix is anchored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Prefix,
    Suffix,
}

/// What an affix does with its match, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Anchor {
    /// Cuts the match off the value's start or end ([`Affixes`]).
    Cut(Side),
    /// Keeps the match at the value's start or end alone ([`KeptAffixes`]).
    Keep(Side),
    /// Keeps the match alone when it is a whole line of the value, as a `<br>` or a block
    /// element lays one out ([`KeptAffixes`]), so a marker the shop writes on a line of its own
    /// inside a paragraph counts as one an element of its own holds, and prose never does.
    KeepLine,
}

impl Anchor {
    /// A cut affix is anchored at the value's very start or end. A kept one is anchored at the
    /// value's or the line's first or last letter or digit, so punctuation around a marker, such
    /// as the `+++` of `+++ verkauft / sold +++`, needs no pattern; its match is group 1.
    fn anchored(self, pattern: &str) -> String {
        match self {
            Self::Cut(Side::Prefix) => format!(r"\A(?:{pattern})"),
            Self::Cut(Side::Suffix) => format!(r"(?:{pattern})\z"),
            Self::Keep(Side::Prefix) => format!(r"\A[^\p{{L}}\p{{N}}]*({pattern})"),
            Self::Keep(Side::Suffix) => format!(r"({pattern})[^\p{{L}}\p{{N}}]*\z"),
            Self::KeepLine => {
                format!(r"(?m)^[^\p{{L}}\p{{N}}\n]*({pattern})[^\p{{L}}\p{{N}}\n]*$")
            }
        }
    }
}

/// One field's compiled prefixes and suffixes.
#[derive(Debug, Clone, Default)]
pub(super) struct Affixes {
    prefixes: Vec<Regex>,
    suffixes: Vec<Regex>,
}

impl Affixes {
    /// Adds the patterns of one side. A pattern that does not compile, which validation refuses
    /// before a schema is stored, is left out.
    pub(super) fn add(&mut self, side: Side, patterns: &[String]) {
        let compiled = compiled(Anchor::Cut(side), patterns);
        match side {
            Side::Prefix => self.prefixes.extend(compiled),
            Side::Suffix => self.suffixes.extend(compiled),
        }
    }

    /// Cuts the longest matching prefix and suffix off `value` and trims the whitespace they
    /// leave. Fails safe: a value the affixes would leave without a letter or digit, or whose
    /// prefix and suffix overlap, is returned unchanged, so an affix never clears a value.
    pub(super) fn strip(&self, value: String) -> String {
        let start = self
            .prefixes
            .iter()
            .filter_map(|prefix| prefix.find(&value))
            .map(|found| found.end())
            .max()
            .unwrap_or(0);
        let end = self
            .suffixes
            .iter()
            .filter_map(|suffix| suffix.find(&value))
            .map(|found| found.start())
            .min()
            .unwrap_or(value.len());
        if (start == 0 && end == value.len()) || start >= end {
            return value;
        }
        let kept = value[start..end].trim();
        if !kept.chars().any(char::is_alphanumeric) {
            return value;
        }
        kept.to_owned()
    }
}

/// One field's compiled kept prefixes, suffixes and lines.
#[derive(Debug, Clone, Default)]
pub(super) struct KeptAffixes {
    prefixes: Vec<Regex>,
    suffixes: Vec<Regex>,
    lines: Vec<Regex>,
}

impl KeptAffixes {
    /// Adds the patterns of one side. A pattern that does not compile, which validation refuses
    /// before a schema is stored, is left out.
    pub(super) fn add(&mut self, anchor: Anchor, patterns: &[String]) {
        let compiled = compiled(anchor, patterns);
        match anchor {
            Anchor::Keep(Side::Prefix) => self.prefixes.extend(compiled),
            Anchor::Keep(Side::Suffix) => self.suffixes.extend(compiled),
            Anchor::KeepLine => self.lines.extend(compiled),
            Anchor::Cut(_) => {}
        }
    }

    /// The longest match of a prefix, or else of a suffix, or else of a line pattern on the
    /// value's first such line, without the whitespace around it; `None` when none matches. A
    /// match counts only as whole words: one that a letter or digit continues, such as
    /// `verkauft` at the start of `verkaufte Arbeiten`, is no match.
    pub(super) fn keep(&self, value: &str) -> Option<String> {
        let longest = |regexes: &[Regex]| {
            regexes
                .iter()
                .filter_map(|regex| regex.captures(value)?.get(1))
                .filter(|found| is_whole_words(value, found.start(), found.end()))
                .max_by_key(|found| found.len())
        };
        longest(&self.prefixes)
            .or_else(|| longest(&self.suffixes))
            .or_else(|| longest(&self.lines))
            .map(|found| found.as_str().trim())
            .filter(|kept| kept.chars().any(char::is_alphanumeric))
            .map(str::to_owned)
    }
}

/// Neither a letter nor a digit adjoins `value[start..end]`.
fn is_whole_words(value: &str, start: usize, end: usize) -> bool {
    let adjoins = |character: Option<char>| character.is_some_and(char::is_alphanumeric);
    !adjoins(value[..start].chars().next_back()) && !adjoins(value[end..].chars().next())
}

/// The patterns anchored as `anchor` says. A pattern that does not compile, which validation
/// refuses before a schema is stored, is left out.
fn compiled(anchor: Anchor, patterns: &[String]) -> impl Iterator<Item = Regex> + '_ {
    patterns
        .iter()
        .filter_map(move |pattern| compile(anchor, pattern).ok())
}

/// The first unusable pattern of a key's list, with the reason: the pattern's start, or an
/// empty text when the list as a whole is unusable.
pub(super) fn invalid_patterns(
    anchor: Anchor,
    patterns: &[String],
) -> Option<(String, &'static str)> {
    if patterns.len() > MAX_AFFIX_PATTERNS {
        return Some((String::new(), "the key lists more than 10 patterns"));
    }
    patterns.iter().enumerate().find_map(|(index, pattern)| {
        let reason = if pattern.trim().is_empty() {
            Some("a pattern must not be blank")
        } else if pattern.chars().count() > MAX_AFFIX_PATTERN_CHARS {
            Some("a pattern holds at most 200 characters")
        } else if patterns[..index].contains(pattern) {
            Some("the pattern is listed twice")
        } else if !compiles_alone(pattern) {
            Some("the pattern is no valid regex")
        } else {
            match compile(anchor, pattern) {
                Err(_) => Some("the pattern is no valid regex"),
                Ok(_) if matches_empty_text(pattern) => Some("the pattern matches an empty text"),
                Ok(_) => None,
            }
        };
        reason.map(|reason| (pattern.chars().take(80).collect(), reason))
    })
}

fn compile(anchor: Anchor, pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(&anchor.anchored(pattern))
        .size_limit(AFFIX_REGEX_SIZE_LIMIT)
        .build()
}

/// The pattern compiles on its own, so its parentheses are balanced and anchoring it inside a
/// group cannot turn part of it into an unanchored alternative, such as `a)|(b`.
fn compiles_alone(pattern: &str) -> bool {
    RegexBuilder::new(pattern)
        .size_limit(AFFIX_REGEX_SIZE_LIMIT)
        .build()
        .is_ok()
}

fn matches_empty_text(pattern: &str) -> bool {
    Regex::new(&format!(r"\A(?:{pattern})\z")).is_ok_and(|whole| whole.is_match(""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    fn affixes(prefixes: &[&str], suffixes: &[&str]) -> Affixes {
        let owned = |patterns: &[&str]| patterns.iter().map(|&p| p.to_owned()).collect::<Vec<_>>();
        let mut affixes = Affixes::default();
        affixes.add(Side::Prefix, &owned(prefixes));
        affixes.add(Side::Suffix, &owned(suffixes));
        affixes
    }

    #[rstest]
    // antiquites-maurin.com: the item number after the name.
    #[case(
        &[],
        &[r"\d+-\d+"],
        "Armoire Provençale de mariée en noyer fin XVIII 100-2346",
        "Armoire Provençale de mariée en noyer fin XVIII"
    )]
    // koerbertoys.com: the item number in brackets.
    #[case(&[], &[r"\(\d+\)"], "Arnold Jeep 2700 (74416)", "Arnold Jeep 2700")]
    // antike-tueren-baustoffe.de: a sold marker before and the stock code after the name.
    #[case(
        &[r"\(VERKAUFT\)"],
        &[r"-\s+[A-Z]+\d*/\d+"],
        "(VERKAUFT) Eichentür um 1890/00 -  HD1/149",
        "Eichentür um 1890/00"
    )]
    #[case(
        &[r"\(VERKAUFT\)"],
        &[r"-\s+[A-Z]+\d*/\d+"],
        "Antike Abstellkammertür 1900 - IE/69",
        "Antike Abstellkammertür 1900"
    )]
    // g-riedmann.at: the sold prefix glued to the name.
    #[case(
        &["VERKAUFT-"],
        &[],
        "VERKAUFT-50 Kronen, ohne Lotterieaufdruck - Donaustaat",
        "50 Kronen, ohne Lotterieaufdruck - Donaustaat"
    )]
    // antik-falkensee.de: the stock code in square brackets.
    #[case(
        &[],
        &[r"\[\w+\]"],
        "Aventoft Kirchspiel 3 Scheine Notgeld[2268wno]",
        "Aventoft Kirchspiel 3 Scheine Notgeld"
    )]
    // burbriantiek.nl: the shop name after the description.
    #[case(
        &[],
        &[r"\|\s*Burbri"],
        "Antieke kast Antiek stijl in hout, in goed staat te koop | Burbri",
        "Antieke kast Antiek stijl in hout, in goed staat te koop"
    )]
    fn should_strip_the_shops_affixes_when_the_value_carries_them(
        #[case] prefixes: &[&str],
        #[case] suffixes: &[&str],
        #[case] value: &str,
        #[case] stripped: &str,
    ) {
        assert_eq!(
            stripped,
            affixes(prefixes, suffixes).strip(value.to_owned())
        );
    }

    #[test]
    fn should_leave_the_value_unchanged_when_no_affix_matches() {
        assert_eq!(
            "Arnold Jeep 2700 (74416) Blechspielzeug ",
            affixes(&["VERKAUFT-"], &[r"\(\d+\)"])
                .strip("Arnold Jeep 2700 (74416) Blechspielzeug ".to_owned())
        );
    }

    #[test]
    fn should_never_cut_from_the_middle_when_the_text_sits_inside_the_value() {
        assert_eq!(
            "Vase VERKAUFT-Etikett",
            affixes(&["VERKAUFT-"], &["VERKAUFT"]).strip("Vase VERKAUFT-Etikett".to_owned())
        );
    }

    #[test]
    fn should_keep_the_value_when_nothing_but_affixes_would_remain() {
        assert_eq!(
            "VERKAUFT-",
            affixes(&["VERKAUFT-"], &[]).strip("VERKAUFT-".to_owned())
        );
        assert_eq!(
            "(74416)",
            affixes(&[], &[r"\(\d+\)"]).strip("(74416)".to_owned())
        );
        assert_eq!(
            "VERKAUFT - 12",
            affixes(&["VERKAUFT"], &[r"VERKAUFT\s*-\s*\d+"]).strip("VERKAUFT - 12".to_owned())
        );
    }

    #[test]
    fn should_strip_the_longest_affix_whatever_the_listed_order() {
        for suffixes in [
            [r"\(\d+\)", r"\s*-\s*\(\d+\)"],
            [r"\s*-\s*\(\d+\)", r"\(\d+\)"],
        ] {
            assert_eq!(
                "Tin car",
                affixes(&[], &suffixes).strip("Tin car - (74416)".to_owned())
            );
        }
    }

    #[test]
    fn should_anchor_at_the_value_and_not_at_a_line_when_the_pattern_sets_multi_line() {
        assert_eq!(
            "Kommode\n(12)\nEiche",
            affixes(&[], &[r"(?m)\(\d+\)$"]).strip("Kommode\n(12)\nEiche".to_owned())
        );
    }

    #[rstest]
    #[case(&[""], "a pattern must not be blank")]
    #[case(&["(VERKAUFT"], "the pattern is no valid regex")]
    #[case(&[r"a)|(b"], "the pattern is no valid regex")]
    #[case(&[r"(\d+)?"], "the pattern matches an empty text")]
    #[case(&[r"\(\d+\)", r"\(\d+\)"], "the pattern is listed twice")]
    fn should_refuse_unusable_patterns(#[case] patterns: &[&str], #[case] reason: &str) {
        let patterns = patterns.iter().map(|&p| p.to_owned()).collect::<Vec<_>>();
        for anchor in [
            Anchor::Cut(Side::Suffix),
            Anchor::Keep(Side::Suffix),
            Anchor::KeepLine,
        ] {
            assert_eq!(
                Some(reason),
                invalid_patterns(anchor, &patterns).map(|(_, reason)| reason)
            );
        }
    }

    #[test]
    fn should_refuse_overlong_and_too_many_patterns() {
        let overlong = vec!["x".repeat(MAX_AFFIX_PATTERN_CHARS + 1)];
        assert!(invalid_patterns(Anchor::Cut(Side::Prefix), &overlong).is_some());
        let many = (0..=MAX_AFFIX_PATTERNS)
            .map(|index| format!("VERKAUFT{index}-"))
            .collect::<Vec<_>>();
        assert!(invalid_patterns(Anchor::Keep(Side::Prefix), &many).is_some());
        assert_eq!(
            None,
            invalid_patterns(Anchor::KeepLine, &many[..MAX_AFFIX_PATTERNS])
        );
    }

    fn owned(patterns: &[&str]) -> Vec<String> {
        patterns.iter().map(|&p| p.to_owned()).collect()
    }

    fn kept(prefixes: &[&str], suffixes: &[&str]) -> KeptAffixes {
        let mut kept = KeptAffixes::default();
        kept.add(Anchor::Keep(Side::Prefix), &owned(prefixes));
        kept.add(Anchor::Keep(Side::Suffix), &owned(suffixes));
        kept
    }

    fn kept_lines(lines: &[&str]) -> KeptAffixes {
        let mut kept = KeptAffixes::default();
        kept.add(Anchor::KeepLine, &owned(lines));
        kept
    }

    #[rstest]
    // antike-moebel.at: the sold marker before the name in the h1.
    #[case(&["SOLD"], &[], "SOLD – Biedermeier chair, cherry", "SOLD")]
    // senger-bamberg.de: the sold marker opens the description paragraph, on a line of its own.
    #[case(
        &["VERKAUFT"],
        &[],
        "VERKAUFT\nEichenholz, vollrund geschnitzt,\noriginale Fassung\nHöhe: 56 cm",
        "VERKAUFT"
    )]
    // xn--antiquitten-kaufen-stb.com: the marker between punctuation in an unclassed span.
    #[case(&["(?i)verkauft"], &[], "+++ verkauft / sold +++", "verkauft")]
    // antiquitaeten-koenig-soest.de: the sold marker after the name in the h1.
    #[case(
        &[],
        &["Nicht mehr verfügbar"],
        "Art-Déco Anrichte, Makassar, Schwarzlack, Frankreich um 1930 – Nicht mehr verfügbar –",
        "Nicht mehr verfügbar"
    )]
    fn should_keep_only_the_marker_when_the_value_starts_or_ends_with_it(
        #[case] prefixes: &[&str],
        #[case] suffixes: &[&str],
        #[case] value: &str,
        #[case] marker: &str,
    ) {
        assert_eq!(
            Some(marker.to_owned()),
            kept(prefixes, suffixes).keep(value)
        );
    }

    #[rstest]
    // An available item's heading.
    #[case("Biedermeier chair, cherry")]
    // The marker inside prose is never kept: only the value's start or end is read.
    #[case("Helene Varges hat nie Buch geführt, an wen sie ihre Arbeiten verkauft hat.")]
    // A word the marker only begins is no match.
    #[case("Verkaufte Arbeiten der Künstlerin")]
    #[case("SOLDIER figure, tin")]
    fn should_keep_nothing_when_the_value_holds_no_marker_at_its_start_or_end(#[case] value: &str) {
        assert_eq!(
            None,
            kept(&["(?i)verkauft", "SOLD"], &["Nicht mehr verfügbar"]).keep(value)
        );
    }

    #[test]
    fn should_keep_the_longest_prefix_before_any_suffix() {
        let kept = kept(&["Sold", "Sold out"], &["Reserved"]);
        assert_eq!(
            Some("Sold out".to_owned()),
            kept.keep("Sold out - Chair - Reserved")
        );
        assert_eq!(Some("Reserved".to_owned()), kept.keep("Chair - Reserved"));
    }

    #[rstest]
    // senger-bamberg.de: the sold marker on a line of its own inside the paragraph.
    #[case(
        "(1823 – Mailand – 1894)\n\nVERKAUFT\n\nMailand, um 1873\nCarraramarmor",
        "VERKAUFT"
    )]
    #[case("VERKAUFT\nEichenholz, vollrund geschnitzt", "VERKAUFT")]
    #[case("Eichenholz\n+++ VERKAUFT +++", "VERKAUFT")]
    fn should_keep_the_marker_when_a_line_holds_it_alone(
        #[case] value: &str,
        #[case] marker: &str,
    ) {
        assert_eq!(
            Some(marker.to_owned()),
            kept_lines(&["VERKAUFT"]).keep(value)
        );
    }

    #[rstest]
    // A line that holds the marker in prose, or starts with it, is no line of the marker alone.
    #[case("Mailand, um 1873\nDas Gegenstück wurde VERKAUFT.")]
    #[case("VERKAUFT an einen Sammler in Mailand\nCarraramarmor")]
    #[case("Mailand, um 1873\nnicht VERKAUFT")]
    fn should_keep_nothing_when_no_line_holds_the_marker_alone(#[case] value: &str) {
        assert_eq!(None, kept_lines(&["VERKAUFT"]).keep(value));
    }
}
