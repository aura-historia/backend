//! Case normalization for listing titles written entirely in capitals.
//!
//! Some sources publish every title in capitals (`ANTIKER EICHENSTUHL MIT GESCHNITZTER LEHNE`),
//! which reads as shouting. Capitals carry no information in such a title, so each word is
//! capitalized: `Antiker Eichenstuhl Mit Geschnitzter Lehne`.
//!
//! Words are capitalized rather than lowercased after the first letter because antique titles
//! consist mostly of proper names, nouns and loanwords, and German nouns are capitalized in any
//! case; sentence case would turn `MEISSEN` or `EICHENSTUHL` into a lowercase word. The cost is a
//! capitalized `Mit`, which is far less jarring than capitals.
//!
//! Some words keep their capitals because a capitalized form would be wrong: Roman numerals such
//! as the `XV` of `LOUIS XV KOMMODE`, acronyms and units such as `KPM`, `WMF` and `CM`, and Greek
//! words, whose capitals have lost the accents a lowercase form needs.
//!
//! A title is repaired only when it has no lowercase letter at all. Mixed-case titles are never
//! touched, because their capitals are deliberate: acronyms (`WMF`), Roman numerals, brands and
//! the nouns of German. A title needs a word of several capitals to count, so a bare acronym such
//! as `KPM` or `BMW R75` stays. An acronym with a vowel, such as `IWC`, cannot be told from a
//! short word and is capitalized like one.

use regex::{Regex, regex};
use std::borrow::Cow;

/// Capitals a single word needs for a title to count as shouted.
const MIN_SHOUTED_WORD_CAPITALS: usize = 4;

pub(super) fn normalize(text: &str) -> Cow<'_, str> {
    if !is_shouted(text) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        words()
            .replace_all(text, |word: &regex::Captures| capitalize_word(&word[0]))
            .into_owned(),
    )
}

/// Matches a word: letters, digits and combining marks, joined by inner apostrophes.
fn words() -> &'static Regex {
    regex!(r"[\p{L}\p{N}\p{M}]+(?:['’][\p{L}\p{N}\p{M}]+)*")
}

fn is_shouted(text: &str) -> bool {
    !text.chars().any(is_lowercase_letter)
        && words().find_iter(text).any(|word| {
            word.as_str().chars().filter(|c| c.is_uppercase()).count() >= MIN_SHOUTED_WORD_CAPITALS
        })
}

/// Letters that have no capital in ordinary capitals text: `ß` is spelled `SS` or kept, and
/// the ordinal indicators of `Nº` stay as they are.
fn is_lowercase_letter(c: char) -> bool {
    c.is_lowercase() && !matches!(c, 'ß' | 'ª' | 'º')
}

/// Keeps the word's first character, which is already a capital or has no case, and lowercases
/// the rest. Keeping it avoids the expansion of `ß` and `ẞ` into `SS`.
fn capitalize_word(word: &str) -> String {
    if keeps_capitals(word) {
        return word.to_owned();
    }
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let lower = word.to_lowercase();
    let tail: String = lower.chars().skip(first.to_lowercase().count()).collect();
    // `İ` lowercases to `i` and a combining dot, which only repeats the dot of the `i`.
    let tail = tail.replace("i\u{307}", "i");
    let mut capitalized = String::with_capacity(word.len());
    capitalized.push(first);
    capitalized.push_str(&tail);
    capitalized
}

fn keeps_capitals(word: &str) -> bool {
    is_roman_numeral(word) || is_acronym(word) || is_greek(word)
}

/// Matches two to five Latin capitals without a vowel, the abbreviations and units that few
/// words are spelled like: `KPM`, `WMF`, `DDR`, `BMW`, `NR` and `CM`. `Y` counts as a vowel.
fn is_acronym(word: &str) -> bool {
    (2..=5).contains(&word.len())
        && word
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() && !b"AEIOUY".contains(&byte))
}

/// Greek capitals carry no accents, so a lowercase form would be misspelled.
fn is_greek(word: &str) -> bool {
    regex!(r"\p{Greek}").is_match(word)
}

/// Matches the Roman numerals up to 49 that titles use for rulers, centuries and series.
/// Larger numerals are left out because they spell ordinary words, such as `MIX` and `DIV`.
fn is_roman_numeral(word: &str) -> bool {
    regex!(r"^(?:XL|X{0,3})(?:IX|IV|V?I{0,3})$").is_match(word)
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[rstest::rstest]
    #[case::german(
        "ANTIKER EICHENSTUHL MIT GESCHNITZTER LEHNE",
        "Antiker Eichenstuhl Mit Geschnitzter Lehne"
    )]
    #[case::single_word("MEISSEN", "Meissen")]
    #[case::short_title("VASE", "Vase")]
    #[case::digits_and_punctuation(
        "KOMMODE, UM 1920 - 2ND HAND (RESTAURIERT)",
        "Kommode, Um 1920 - 2nd Hand (Restauriert)"
    )]
    #[case::hyphenated("LOUIS-QUINZE KOMMODE", "Louis-Quinze Kommode")]
    #[case::inner_apostrophe("L'ANGE ET DON'T", "L'ange Et Don't")]
    #[case::accents("ÖLGEMÄLDE ÉCOLE FRANÇAISE", "Ölgemälde École Française")]
    #[case::sharp_s("GROßE STÜHLE", "Große Stühle")]
    #[case::ordinal_indicator("LOTE Nº 5 ANTIGUO", "Lote Nº 5 Antiguo")]
    #[case::dotted_capital_i("İZMİR TEPPICH", "İzmir Teppich")]
    fn should_capitalize_each_word_when_title_is_shouted(
        #[case] raw: &str,
        #[case] expected: &str,
    ) {
        assert_eq!(normalize(raw), expected);
    }

    #[rstest::rstest]
    #[case::ruler("LOUIS XV KOMMODE", "Louis XV Kommode")]
    #[case::century("XIX JAHRHUNDERT SCHRANK", "XIX Jahrhundert Schrank")]
    #[case::series("NAPOLEON III STIL", "Napoleon III Stil")]
    #[case::word_spelled_like_a_larger_numeral("MIX AUS PORZELLAN", "Mix Aus Porzellan")]
    fn should_keep_roman_numerals_when_title_is_shouted(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(normalize(raw), expected);
    }

    #[rstest::rstest]
    #[case::brand("KPM BERLIN TELLER", "KPM Berlin Teller")]
    #[case::brand_after_words("SCHALE VON WMF, 120 CM", "Schale Von WMF, 120 CM")]
    #[case::country("DDR PLAKAT 1960", "DDR Plakat 1960")]
    #[case::longest_acronym("PRSTN KOMMODE", "PRSTN Kommode")]
    #[case::six_letters_without_a_vowel("PRSTNK KOMMODE", "Prstnk Kommode")]
    #[case::acronym_with_a_vowel("IWC SCHAFFHAUSEN", "Iwc Schaffhausen")]
    #[case::acronym_with_a_digit("BMW R75 SIDECAR", "BMW R75 Sidecar")]
    fn should_keep_acronyms_when_title_is_shouted(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(normalize(raw), expected);
    }

    #[rstest::rstest]
    #[case::greek_only("ΑΡΧΑΙΑ ΒΑΣΗ ΜΑΡΜΑΡΟ", "ΑΡΧΑΙΑ ΒΑΣΗ ΜΑΡΜΑΡΟ")]
    #[case::greek_among_latin("ΑΡΧΑΙΑ VASE KOMMODE", "ΑΡΧΑΙΑ Vase Kommode")]
    fn should_leave_greek_words_when_title_is_shouted(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(normalize(raw), expected);
    }

    #[rstest::rstest]
    #[case::forty_nine("LOUIS XLIX KOMMODE", "Louis XLIX Kommode")]
    #[case::thirty_nine("LOUIS XXXIX KOMMODE", "Louis XXXIX Kommode")]
    #[case::fifty("LOUIS L KOMMODE", "Louis L Kommode")]
    #[case::fifty_one("LOUIS LI KOMMODE", "Louis Li Kommode")]
    #[case::sixty_four("LOUIS LXIV KOMMODE", "Louis Lxiv Kommode")]
    fn should_keep_roman_numerals_up_to_forty_nine(#[case] raw: &str, #[case] expected: &str) {
        assert_eq!(normalize(raw), expected);
    }

    #[test]
    fn should_capitalize_decomposed_input() {
        assert_eq!(
            normalize("OLGEMA\u{308}LDE ECOLE"),
            "Olgema\u{308}lde Ecole"
        );
    }

    #[rstest::rstest]
    #[case::mixed_case("Antiker Eichenstuhl")]
    #[case::acronym_among_lowercase("WMF Silber Schale")]
    #[case::one_lowercase_word("ANTIKER SCHRANK, 120 cm")]
    #[case::lowercase_ending("ANTIKER STUHL aus Eiche")]
    #[case::bare_acronym("KPM")]
    #[case::acronyms_only("WMF KPM DDR")]
    #[case::model_designation("BMW R75")]
    #[case::no_letters("1920 - 1930")]
    #[case::caseless_script("宋代青瓷碗")]
    #[case::empty("")]
    fn should_leave_title_unchanged_when_it_is_not_shouted(#[case] raw: &str) {
        assert_eq!(normalize(raw), raw);
    }

    #[test]
    fn should_borrow_when_nothing_changes() {
        assert!(matches!(
            normalize("Antiker Stuhl"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn should_be_stable_when_applied_to_its_own_output() {
        for raw in [
            "ANTIKER EICHENSTUHL MIT GESCHNITZTER LEHNE",
            "LOUIS XV KOMMODE",
            "L'ANGE ET DON'T",
            "ΕΛΛΑΣ ΑΣ",
            "İSTANBUL TEPPICH",
            "XXXVIII ẞ",
            "XXXVIII ᾼ",
        ] {
            let once = normalize(raw).into_owned();
            assert_eq!(normalize(&once), once, "{raw:?}");
        }
    }
}
