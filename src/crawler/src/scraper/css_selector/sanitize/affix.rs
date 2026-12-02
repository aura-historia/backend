//! A schema's `sanitize` affixes: regexes the crawler anchors at the start (`<field>_prefix`) or
//! the end (`<field>_suffix`) of each extracted value of a field, for text the shop adds to the
//! one element that holds the value, such as an item number after a title, a `VERKAUFT-` before
//! it or the shop's name after a description. The crawler anchors them, so an affix never cuts
//! text out of the middle of a value.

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

impl Side {
    fn anchored(self, pattern: &str) -> String {
        match self {
            Self::Prefix => format!(r"\A(?:{pattern})"),
            Self::Suffix => format!(r"(?:{pattern})\z"),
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
        let compiled = patterns
            .iter()
            .filter_map(|pattern| compile(side, pattern).ok());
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

/// The first unusable pattern of a key's list, with the reason: the pattern's start, or an
/// empty text when the list as a whole is unusable.
pub(super) fn invalid_patterns(side: Side, patterns: &[String]) -> Option<(String, &'static str)> {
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
            match compile(side, pattern) {
                Err(_) => Some("the pattern is no valid regex"),
                Ok(_) if matches_empty_text(pattern) => {
                    Some("the pattern matches an empty text, so it removes nothing for certain")
                }
                Ok(_) => None,
            }
        };
        reason.map(|reason| (pattern.chars().take(80).collect(), reason))
    })
}

fn compile(side: Side, pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(&side.anchored(pattern))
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
    #[case(&[r"(\d+)?"], "the pattern matches an empty text, so it removes nothing for certain")]
    #[case(&[r"\(\d+\)", r"\(\d+\)"], "the pattern is listed twice")]
    fn should_refuse_unusable_patterns(#[case] patterns: &[&str], #[case] reason: &str) {
        let patterns = patterns.iter().map(|&p| p.to_owned()).collect::<Vec<_>>();
        assert_eq!(
            Some(reason),
            invalid_patterns(Side::Suffix, &patterns).map(|(_, reason)| reason)
        );
    }

    #[test]
    fn should_refuse_overlong_and_too_many_patterns() {
        let overlong = vec!["x".repeat(MAX_AFFIX_PATTERN_CHARS + 1)];
        assert!(invalid_patterns(Side::Prefix, &overlong).is_some());
        let many = (0..=MAX_AFFIX_PATTERNS)
            .map(|index| format!("VERKAUFT{index}-"))
            .collect::<Vec<_>>();
        assert!(invalid_patterns(Side::Prefix, &many).is_some());
        assert_eq!(
            None,
            invalid_patterns(Side::Prefix, &many[..MAX_AFFIX_PATTERNS])
        );
    }
}
