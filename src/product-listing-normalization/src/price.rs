mod currency_marker;
mod display_number;
mod range;

#[cfg(test)]
use currency_marker::currency_marker_spans;
use currency_marker::{currency_markers, first_currency_marker_span, has_unsupported_dollar};
use display_number::{
    MAX_MINOR_UNITS, PriceNumberCandidate, PriceNumberCandidateQuality,
    extract_price_number_candidates, minor_unit_exponent, parse_price_number, percentages,
    price_number_candidate_quality, stands_alone,
};
use money::{Currency, MonetaryAmount, Price};
use product_listing_core::product_listing_price::{PriceRange, ProductListingPrice};
use range::display_range;
use regex::regex;
use std::borrow::Cow;
use std::collections::HashSet;

// ---------------------------------------------------------------------------
// Internal error type
// ---------------------------------------------------------------------------

/// Internal error for price parsing — carries no field context yet.
/// Callers map this to the appropriate [`NormalizationError`] variant.
#[derive(Debug, PartialEq)]
pub enum PriceNormalizationError {
    /// No recognised currency symbol or ISO code was found in the string.
    UnknownCurrency,
    /// A currency was detected but the numeric amount could not be parsed.
    ParseFailure,
    /// The selected amount carries a minus sign. Prices are never negative.
    NegativeAmount,
    /// The selected amount has nonzero digits beyond the currency's minor unit.
    ExcessPrecision,
    /// The text states a range layout that cannot be one range: mixed currencies, a lower
    /// bound that is not below the upper one, several ranges, or a range next to another price.
    InvalidRange,
}

pub type PriceError = PriceNormalizationError;

// ---------------------------------------------------------------------------
// Currency detection
// ---------------------------------------------------------------------------

/// Detects the currency from a raw price string.
///
/// Returns `None` if no recognized currency symbol or canonical ISO code is
/// present. ISO codes require token boundaries to avoid matching text within
/// other words.
pub fn detect_currency(raw: &str) -> Option<Currency> {
    currency_markers(raw)
        .into_iter()
        .next()
        .map(|marker| marker.currency)
}

// ---------------------------------------------------------------------------
// Price parsing
// ---------------------------------------------------------------------------

/// Strips currency symbols / codes and converts the remaining string to a
/// [`MonetaryAmount`] + [`Currency`] pair.
///
/// Handles formats such as:
///   - `"1.234,56 €"`   (European: dot-thousands, comma-decimal)
///   - `"1,234.56 USD"` (Anglo: comma-thousands, dot-decimal)
///   - `"£8,800"`       (Anglo: comma-thousands, no decimal)
///   - `"£1 234.56"`    (space-thousands)
///   - `"6 900 €"`      (narrow no-break space-thousands)
///   - `"1234.5"`       (single decimal digit)
///   - `"1'234.56"`     (apostrophe-thousands)
///   - `"12 € 50"`      (French: the euro sign as decimal separator)
///   - `"$370 30% off"` (a percentage next to the amount is never the amount)
///
/// The amount must be one written number (see [`display_number`]): `€ 12 50`, `1,234,56 $`,
/// `$37030% off` or `€ 1,5 Mio.` fail closed rather than read as a different amount.
///
/// If no amount is adjacent to a currency marker, the optional `fallback_currency` is used
/// (e.g. inferred from the ListingSource domain TLD). Ambiguous explicit currency-and-amount
/// pairs fail closed, except a dual-currency display (`€ 35.00 CHF 33.00`) whose fallback
/// currency selects exactly one amount. If neither currency source is present,
/// [`PriceError::UnknownCurrency`] is returned.
pub fn parse_price(
    raw: &str,
    fallback_currency: Option<Currency>,
) -> Result<(MonetaryAmount, Currency), PriceNormalizationError> {
    check_display_price_length(raw)?;
    if let Some(number) = euro_sign_decimal_number(raw) {
        return Ok((parse_price_number(&number, &Currency::Eur)?, Currency::Eur));
    }
    if has_amount_run_into_a_percentage(raw) || has_unsupported_dollar(raw) {
        return Err(PriceError::ParseFailure);
    }
    let pairs = price_currency_pairs(raw);
    let (number, currency) = if let Some(first_pair) = pairs.first() {
        let currency = first_pair.currency;
        if pairs.iter().any(|pair| pair.currency != currency) {
            let currency = fallback_currency.ok_or(PriceError::ParseFailure)?;
            let number =
                dual_currency_display_amount(raw, currency).ok_or(PriceError::ParseFailure)?;
            if has_negative_sign(raw, &number) {
                return Err(PriceError::NegativeAmount);
            }
            return Ok((parse_price_candidate(raw, &number, &currency)?, currency));
        }

        let mut candidates = Vec::new();
        for pair in pairs {
            if !candidates.iter().any(|candidate: &PriceNumberCandidate| {
                candidate.start == pair.candidate.start && candidate.end == pair.candidate.end
            }) {
                candidates.push(pair.candidate);
            }
        }

        (
            extract_price_number_candidate_from_candidates(raw, &currency, candidates)?,
            currency,
        )
    } else {
        let markers = currency_markers(raw);
        let currency = match fallback_currency {
            None if markers.is_empty() => return Err(PriceError::UnknownCurrency),
            None => return Err(PriceError::ParseFailure),
            // A currency the text states, even one no amount stands next to (`Preis in EUR:
            // 1.250`), is never overruled by the source's fallback currency.
            Some(fallback) if markers.iter().any(|marker| marker.currency != fallback) => {
                return Err(PriceError::ParseFailure);
            }
            Some(fallback) => fallback,
        };
        (
            extract_price_number_candidate_from_candidates(
                raw,
                &currency,
                extract_price_number_candidates(raw),
            )?,
            currency,
        )
    };

    if has_negative_sign(raw, &number) {
        return Err(PriceError::NegativeAmount);
    }
    let amount = parse_price_candidate(raw, &number, &currency)?;

    Ok((amount, currency))
}

/// The longest display price text read, in characters. A price is a label; longer text is no
/// price, and the bound keeps pairing every amount with every currency marker cheap on
/// untrusted input.
const MAX_DISPLAY_PRICE_CHARS: usize = 256;

fn check_display_price_length(raw: &str) -> Result<(), PriceError> {
    if raw.chars().nth(MAX_DISPLAY_PRICE_CHARS).is_some() {
        return Err(PriceError::ParseFailure);
    }
    Ok(())
}

/// A number before a percent sign that cannot be a percentage (`$1 04530% off`, `€ 37030%`),
/// or a currency marker written straight onto a percentage (`$30% off`), marks an amount that
/// ran into a discount badge, and which of the digits are the amount cannot be told.
fn has_amount_run_into_a_percentage(raw: &str) -> bool {
    let percentages = percentages(raw);
    let markers = currency_markers(raw);
    percentages.iter().any(|percentage| {
        !percentage.plausible || markers.iter().any(|marker| marker.end == percentage.start)
    })
}

/// Reads a candidate as an amount when it stands alone in `raw`, so that a number that
/// continues as a fraction, exponent, scale word or another script's digit is never read in part.
fn parse_price_candidate(
    raw: &str,
    candidate: &PriceNumberCandidate,
    currency: &Currency,
) -> Result<MonetaryAmount, PriceError> {
    if !stands_alone(raw, candidate) {
        return Err(PriceError::ParseFailure);
    }
    parse_price_number(&candidate.value, currency)
}

/// French price displays write the euro sign in place of the decimal separator (`12 € 50`,
/// `12€50`). Only a whole amount followed by exactly two cent digits qualifies, so `12 € 500`
/// and `€ 12 50` stay ambiguous.
fn euro_sign_decimal_number(raw: &str) -> Option<String> {
    let (integer, cents) = raw.trim().split_once('€')?;
    let integer = integer.trim_end();
    let cents = cents.trim_start();
    let is_group_separator = |c: char| matches!(c, ' ' | '\u{00a0}' | '\u{202f}');
    let digits = |group: &str| !group.is_empty() && group.chars().all(|c| c.is_ascii_digit());
    let mut groups = integer.split(is_group_separator);
    let first = groups.next()?;
    let rest = groups.collect::<Vec<_>>();
    // Thousands groups, when present, follow a leading group of one to three digits.
    let integer_is_valid = digits(first)
        && (rest.is_empty() || first.len() <= 3)
        && rest.iter().all(|group| group.len() == 3 && digits(group));
    let cents_are_valid = cents.len() == 2 && cents.chars().all(|c| c.is_ascii_digit());
    (integer_is_valid && cents_are_valid).then(|| {
        let integer: String = integer.chars().filter(char::is_ascii_digit).collect();
        format!("{integer}.{cents}")
    })
}

// ---------------------------------------------------------------------------
// Public field-level helper
// ---------------------------------------------------------------------------

/// Which bound of a stated range a single-amount field reads, such as an auction estimate
/// written as `€ 1.000 – 1.500`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeBound {
    Lower,
    Upper,
}

/// Parses an optional raw monetary price with explicit fallback currency context.
/// Blank values and deliberate price-on-request markers produce no monetary assertion. A stated
/// range yields its `range_bound`.
pub fn normalize_price(
    raw: Option<&str>,
    fallback_currency: Option<Currency>,
    range_bound: RangeBound,
) -> Result<Option<Price>, PriceNormalizationError> {
    let Some(raw) = raw else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    check_display_price_length(trimmed)?;

    let trimmed = &*drop_zero_cents_dash(trimmed);
    let request_evidence = price_on_request_evidence(trimmed);
    let parsed = drop_approximate_conversion(trimmed)
        .and_then(|price| parse_display_price(price, fallback_currency));
    match parsed {
        Ok(_) if request_evidence == PriceOnRequestEvidence::Explicit => Ok(None),
        Ok(parsed) => Ok(Some(parsed.amount.bound(range_bound))),
        Err(_) if request_evidence == PriceOnRequestEvidence::Explicit => Ok(None),
        Err(error) => Err(error),
    }
}

/// Parses the main ProductListing asking-price assertion.
///
/// A valid monetary price or range takes precedence over generic contact wording.
/// Price-on-request markers become an explicit ProductListing domain assertion rather than an
/// absence.
pub fn normalize_product_listing_price(
    raw: Option<&str>,
    fallback_currency: Option<Currency>,
) -> Result<Option<ProductListingPrice>, PriceNormalizationError> {
    let Some(raw) = raw else { return Ok(None) };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    check_display_price_length(trimmed)?;

    let trimmed = &*drop_zero_cents_dash(trimmed);
    let request_evidence = price_on_request_evidence(trimmed);
    let has_explicit_monetary_evidence = !price_currency_pairs(trimmed).is_empty();
    let parsed = drop_approximate_conversion(trimmed)
        .and_then(|price| parse_display_price(price, fallback_currency));
    match parsed {
        Ok(parsed)
            if request_evidence == PriceOnRequestEvidence::Explicit
                && parsed.currency_evidence == PriceCurrencyEvidence::Fallback =>
        {
            Ok(Some(ProductListingPrice::OnRequest))
        }
        Ok(_) if request_evidence == PriceOnRequestEvidence::Explicit => {
            Err(PriceNormalizationError::ParseFailure)
        }
        Ok(parsed) => Ok(Some(parsed.amount.into())),
        Err(error) if has_explicit_monetary_evidence => Err(error),
        Err(_) if request_evidence != PriceOnRequestEvidence::None => {
            Ok(Some(ProductListingPrice::OnRequest))
        }
        Err(error) => Err(error),
    }
}

/// German, Swiss and Dutch displays write whole amounts with a dash in place of the cents
/// (`2490,- €`, `1250.- €`, `1.250,– €`, `1'250.-- CHF`). The dash means no cents, so it is
/// dropped with its decimal separator before any other rule reads the amount, which keeps a dot
/// that groups the thousands of `CHF 1.250.-` from also reading as a decimal separator. A dash
/// followed by a digit is a range or a sign (`100,-200`) and stays. Several dash amounts list
/// several prices (`Bank 850.-, Stuhl 350.- €`) and stay ambiguous.
fn drop_zero_cents_dash(raw: &str) -> Cow<'_, str> {
    let dash = regex!(r"([0-9])[.,](?:--?|[\u{2013}\u{2014}])([^0-9\-\u{2013}\u{2014}]|$)");
    if dash.find_iter(raw).count() == 1 {
        dash.replace(raw, "${1}${2}")
    } else {
        Cow::Borrowed(raw)
    }
}

/// A display that follows its price with an approximate conversion into another currency
/// (`$1,250 / ≈ €1,080`) states the price before the slash; the converted amount is only a
/// guide, never the price. Only a price part with one amount and one currency of its own is
/// read. When it names no currency (`1,250 / ≈ €1,080`, `Lot 12 / ≈ € 680`), neither the
/// conversion nor a fallback currency can tell what it is, so the currency is unknown; any other
/// layout (several amounts or currencies, several conversions) fails closed.
fn drop_approximate_conversion(raw: &str) -> Result<&str, PriceError> {
    let Some((price, conversion)) = raw.split_once('/') else {
        return Ok(raw);
    };
    let Some(conversion) = conversion.trim_start().strip_prefix('≈') else {
        return Ok(raw);
    };
    let price = price.trim_end();
    let currencies = |text: &str| {
        currency_markers(text)
            .into_iter()
            .map(|marker| marker.currency)
            .collect::<HashSet<_>>()
    };
    let (price_currencies, conversion_currencies) = (currencies(price), currencies(conversion));
    if price_currencies.is_empty() {
        return Err(PriceError::UnknownCurrency);
    }
    if price_currencies.len() != 1
        || conversion_currencies.len() > 1
        || price_currencies == conversion_currencies
        || conversion.contains(['/', '≈'])
        || extract_price_number_candidates(price).len() != 1
    {
        return Err(PriceError::ParseFailure);
    }
    Ok(price)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PriceOnRequestEvidence {
    None,
    Explicit,
    GenericContact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PriceCurrencyEvidence {
    ExplicitMarker,
    Fallback,
}

/// The amount or range a display text states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayAmount {
    Single(Price),
    Range(PriceRange),
}

impl DisplayAmount {
    fn bound(self, bound: RangeBound) -> Price {
        match (self, bound) {
            (Self::Single(price), _) => price,
            (Self::Range(range), RangeBound::Lower) => range.min(),
            (Self::Range(range), RangeBound::Upper) => range.max(),
        }
    }
}

impl From<DisplayAmount> for ProductListingPrice {
    fn from(value: DisplayAmount) -> Self {
        match value {
            DisplayAmount::Single(price) => Self::Monetary(price),
            DisplayAmount::Range(range) => Self::Range(range),
        }
    }
}

struct ParsedDisplayPrice {
    amount: DisplayAmount,
    currency_evidence: PriceCurrencyEvidence,
}

fn parse_display_price(
    raw: &str,
    fallback_currency: Option<Currency>,
) -> Result<ParsedDisplayPrice, PriceNormalizationError> {
    if let Some(range) = display_range(raw, fallback_currency)? {
        return Ok(ParsedDisplayPrice {
            amount: DisplayAmount::Range(range.range),
            currency_evidence: if range.explicit_currency {
                PriceCurrencyEvidence::ExplicitMarker
            } else {
                PriceCurrencyEvidence::Fallback
            },
        });
    }
    let (amount, currency) = parse_price(raw, fallback_currency)?;
    Ok(ParsedDisplayPrice {
        amount: DisplayAmount::Single(Price::new(amount, currency)),
        currency_evidence: if price_currency_pairs(raw).is_empty() {
            PriceCurrencyEvidence::Fallback
        } else {
            PriceCurrencyEvidence::ExplicitMarker
        },
    })
}

/// Parses one machine-supplied decimal with no display-text interpretation.
///
/// The full value must be an unsigned ASCII decimal (`digits` or `digits.digits`). Extra
/// fractional precision is accepted only when it is trailing zero padding, so no nonzero value is
/// silently truncated.
pub(crate) fn normalize_machine_decimal_price(
    raw: &str,
    currency: Currency,
) -> Result<Price, PriceNormalizationError> {
    let (integer, fraction) = match raw.split_once('.') {
        Some((integer, fraction)) if !fraction.is_empty() && !fraction.contains('.') => {
            (integer, fraction)
        }
        Some(_) => return Err(PriceNormalizationError::ParseFailure),
        None => (raw, ""),
    };
    if integer.is_empty()
        || !integer.bytes().all(|digit| digit.is_ascii_digit())
        || !fraction.bytes().all(|digit| digit.is_ascii_digit())
    {
        return Err(PriceNormalizationError::ParseFailure);
    }

    let exponent = minor_unit_exponent(&currency) as usize;
    if fraction.len() > exponent && fraction[exponent..].bytes().any(|digit| digit != b'0') {
        return Err(PriceNormalizationError::ParseFailure);
    }

    let major = parse_machine_decimal_digits(integer)?;
    let minor_factor = 10_u64
        .checked_pow(exponent as u32)
        .ok_or(PriceNormalizationError::ParseFailure)?;
    let retained_fraction = &fraction[..fraction.len().min(exponent)];
    let fraction_digits = parse_machine_decimal_digits(retained_fraction)?;
    let fraction_scale = 10_u64
        .checked_pow((exponent - retained_fraction.len()) as u32)
        .ok_or(PriceNormalizationError::ParseFailure)?;
    let minor = major
        .checked_mul(minor_factor)
        .and_then(|amount| {
            fraction_digits
                .checked_mul(fraction_scale)
                .and_then(|fraction| amount.checked_add(fraction))
        })
        .filter(|minor| *minor <= MAX_MINOR_UNITS)
        .ok_or(PriceNormalizationError::ParseFailure)?;

    Ok(Price::new(MonetaryAmount::from(minor), currency))
}

fn parse_machine_decimal_digits(digits: &str) -> Result<u64, PriceNormalizationError> {
    digits.bytes().try_fold(0_u64, |value, digit| {
        let digit = digit
            .checked_sub(b'0')
            .filter(|digit| *digit <= 9)
            .ok_or(PriceNormalizationError::ParseFailure)?;
        value
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(digit)))
            .ok_or(PriceNormalizationError::ParseFailure)
    })
}

// ---------------------------------------------------------------------------
// Private helpers
// ---------------------------------------------------------------------------

/// A minus sign attached to the selected amount, or to the currency marker directly before it,
/// makes the price negative. Range separators (`100-200`) and word hyphens are not signs.
fn has_negative_sign(raw: &str, candidate: &PriceNumberCandidate) -> bool {
    let attached_sign = |end: usize| {
        let mut before = raw[..end].chars().rev();
        matches!(before.next(), Some('-' | '\u{2212}'))
            && before.next().is_none_or(|ch| !ch.is_alphanumeric())
    };
    if attached_sign(candidate.start) {
        return true;
    }
    currency_markers(raw).into_iter().any(|marker| {
        marker.end <= candidate.start
            && has_benign_currency_amount_gap(
                raw,
                (marker.start, marker.end),
                (candidate.start, candidate.end),
            )
            && attached_sign(marker.start)
    })
}

struct ParsedPriceNumberCandidate {
    candidate: PriceNumberCandidate,
    amount: MonetaryAmount,
    quality: PriceNumberCandidateQuality,
}

struct PriceCurrencyPair {
    candidate: PriceNumberCandidate,
    currency: Currency,
}

#[cfg(test)]
fn extract_price_number_candidate(raw: &str, currency: &Currency) -> Result<String, PriceError> {
    extract_price_number_candidate_from_candidates(raw, currency, price_like_number_candidates(raw))
        .map(|candidate| candidate.value)
}

fn extract_price_number_candidate_from_candidates(
    raw: &str,
    currency: &Currency,
    candidates: Vec<PriceNumberCandidate>,
) -> Result<PriceNumberCandidate, PriceError> {
    if let [single] = candidates.as_slice() {
        parse_price_candidate(raw, single, currency)?;
        return Ok(single.clone());
    }

    let mut parsed = Vec::new();
    for candidate in candidates {
        let quality = price_number_candidate_quality(&candidate.value);
        match parse_price_candidate(raw, &candidate, currency) {
            Ok(amount) => parsed.push(ParsedPriceNumberCandidate {
                amount,
                quality,
                candidate,
            }),
            // Scraped fragments often concatenate a malformed repeat with the clean price
            // (`€11.32795 €11.327,95`). A malformed repeat never decides the amount.
            Err(_) if quality == PriceNumberCandidateQuality::Malformed => {}
            Err(error) => return Err(error),
        }
    }

    match parsed.as_slice() {
        [] => Err(PriceError::ParseFailure),
        [single] => Ok(single.candidate.clone()),
        _ => select_price_number_candidate(raw, parsed),
    }
}

#[cfg(test)]
fn price_like_number_candidates(raw: &str) -> Vec<PriceNumberCandidate> {
    let candidates = extract_price_number_candidates(raw);
    let currency_markers = currency_marker_spans(raw);

    if currency_markers.is_empty() {
        return candidates;
    }

    candidates
        .iter()
        .filter(|candidate| {
            currency_markers.iter().any(|marker| {
                has_benign_currency_amount_gap(raw, (candidate.start, candidate.end), *marker)
            })
        })
        .cloned()
        .collect()
}

fn price_currency_pairs(raw: &str) -> Vec<PriceCurrencyPair> {
    let candidates = extract_price_number_candidates(raw);
    let markers = currency_markers(raw);
    let mut pairs = Vec::new();

    for candidate in candidates {
        for marker in &markers {
            if has_benign_currency_amount_gap(
                raw,
                (candidate.start, candidate.end),
                (marker.start, marker.end),
            ) {
                pairs.push(PriceCurrencyPair {
                    candidate: candidate.clone(),
                    currency: marker.currency,
                });
            }
        }
    }

    pairs
}

/// The amount shown for `currency` in a display such as `€ 35.00 CHF 33.00` or
/// `35.00 € 33.00 CHF`: every marker sits on the same side of its own distinct amount and every
/// currency is shown once. Any other layout is ambiguous.
fn dual_currency_display_amount(raw: &str, currency: Currency) -> Option<PriceNumberCandidate> {
    let markers = currency_markers(raw);
    let candidates = extract_price_number_candidates(raw);
    let layouts = [true, false]
        .into_iter()
        .filter_map(|marker_first| {
            markers
                .iter()
                .map(|marker| {
                    candidates
                        .iter()
                        .find(|candidate| {
                            let ordered = if marker_first {
                                marker.end <= candidate.start
                            } else {
                                candidate.end <= marker.start
                            };
                            ordered
                                && has_benign_currency_amount_gap(
                                    raw,
                                    (candidate.start, candidate.end),
                                    (marker.start, marker.end),
                                )
                        })
                        .map(|candidate| (marker.currency, candidate))
                })
                .collect::<Option<Vec<_>>>()
        })
        .collect::<Vec<_>>();
    let [pairs] = layouts.as_slice() else {
        return None;
    };
    let currencies = pairs
        .iter()
        .map(|(currency, _)| *currency)
        .collect::<HashSet<_>>();
    let amounts = pairs
        .iter()
        .map(|(_, amount)| amount.start)
        .collect::<HashSet<_>>();
    if pairs.len() < 2 || currencies.len() != pairs.len() || amounts.len() != pairs.len() {
        return None;
    }
    pairs
        .iter()
        .find(|(marker_currency, _)| *marker_currency == currency)
        .map(|(_, candidate)| (*candidate).clone())
}

fn select_price_number_candidate(
    raw: &str,
    candidates: Vec<ParsedPriceNumberCandidate>,
) -> Result<PriceNumberCandidate, PriceError> {
    if candidates
        .iter()
        .all(|candidate| candidate.amount == candidates[0].amount)
    {
        return Ok(best_price_number_candidate(raw, &candidates)?.clone());
    }

    let clean_candidates: Vec<_> = candidates
        .iter()
        .filter(|candidate| candidate.quality == PriceNumberCandidateQuality::Clean)
        .collect();
    let has_malformed_candidate = candidates
        .iter()
        .any(|candidate| candidate.quality == PriceNumberCandidateQuality::Malformed);

    if clean_candidates.len() == 1 && has_malformed_candidate {
        return Ok(clean_candidates[0].candidate.clone());
    }

    if clean_candidates.len() > 1 {
        return Err(PriceError::ParseFailure);
    }

    Ok(best_price_number_candidate(raw, &candidates)?.clone())
}

fn best_price_number_candidate<'a>(
    raw: &str,
    candidates: &'a [ParsedPriceNumberCandidate],
) -> Result<&'a PriceNumberCandidate, PriceError> {
    let currency_marker = first_currency_marker_span(raw);

    let best = match currency_marker {
        Some(marker) => candidates.iter().min_by_key(|candidate| {
            distance_between_spans((candidate.candidate.start, candidate.candidate.end), marker)
        }),
        None => candidates.first(),
    };

    best.map(|candidate| &candidate.candidate)
        .ok_or(PriceError::ParseFailure)
}

fn has_benign_currency_amount_gap(raw: &str, left: (usize, usize), right: (usize, usize)) -> bool {
    let gap = if left.1 <= right.0 {
        &raw[left.1..right.0]
    } else if right.1 <= left.0 {
        &raw[right.1..left.0]
    } else {
        return false;
    };

    gap.chars().take(4).count() <= 3 && gap.chars().all(is_benign_currency_amount_separator)
}

fn is_benign_currency_amount_separator(ch: char) -> bool {
    ch.is_whitespace()
}

fn distance_between_spans(left: (usize, usize), right: (usize, usize)) -> usize {
    right
        .0
        .saturating_sub(left.1)
        .max(left.0.saturating_sub(right.1))
}

fn price_on_request_evidence(raw: &str) -> PriceOnRequestEvidence {
    // Phrase-level matching prevents substring false positives such as a word
    // containing `poa`. CJK/Arabic forms are explicit phrases by themselves.
    let explicit = regex!(
        r"(?ix)
        \b(?:price\s+(?:on|upon)\s+request|price\s+available\s+on\s+request|on\s+request|call\s+for\s+price|ask\s+for\s+price|p\.?o\.?a\.?)\b|
        \b(?:preis\s+auf\s+anfrage|auf\s+anfrage)\b|
        \b(?:prix\s+sur\s+demande|sur\s+demande)\b|
        \b(?:prezzo\s+su\s+richiesta|su\s+richiesta)\b|
        \b(?:precio\s+a\s+consultar|consultar\s+precio)\b|
        \b(?:preço\s+sob\s+consulta|preco\s+sob\s+consulta|sob\s+consulta)\b|
        \b(?:prijs\s+op\s+aanvraag|op\s+aanvraag)\b|
        \b(?:cena\s+na\s+zapytanie|na\s+zapytanie)\b|
        цена\s+по\s+запросу|по\s+запросу|询价|面议|
        価格(?:は)?(?:お問い合わせ|要問い合わせ)|가격\s*문의|بالتفاوض|عند\s+الطلب
    "
    );
    if explicit.is_match(raw) {
        PriceOnRequestEvidence::Explicit
    } else if regex!(
        r"(?i)\b(?:contact\s+us|please\s+contact|enquir(?:e|ies)|inquir(?:e|ies))\b|お問い合わせ"
    )
    .is_match(raw)
    {
        PriceOnRequestEvidence::GenericContact
    } else {
        PriceOnRequestEvidence::None
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use money::{Currency, MonetaryAmount, Price};
    use strum::IntoEnumIterator;

    use super::currency_marker::{CURRENCY_SYMBOLS, currency_marker_spans};
    use super::{
        PriceError, PriceOnRequestEvidence, RangeBound, detect_currency,
        drop_approximate_conversion, extract_price_number_candidate,
        normalize_machine_decimal_price, normalize_price, normalize_product_listing_price,
        parse_price, price_on_request_evidence,
    };

    // -----------------------------------------------------------------------
    // detect_currency
    // -----------------------------------------------------------------------

    #[rstest]
    #[case("$100", Some(Currency::Usd))]
    #[case("USD 100", Some(Currency::Usd))]
    #[case("£100", Some(Currency::Gbp))]
    #[case("GBP 100", Some(Currency::Gbp))]
    #[case("€ 100", Some(Currency::Eur))]
    #[case("EUR 100", Some(Currency::Eur))]
    #[case("A$100", Some(Currency::Aud))]
    #[case("AUD 100", Some(Currency::Aud))]
    #[case("C$100", Some(Currency::Cad))]
    #[case("CAD 100", Some(Currency::Cad))]
    #[case("NZ$100", Some(Currency::Nzd))]
    #[case("NZD 100", Some(Currency::Nzd))]
    #[case("ZAR 100", Some(Currency::Zar))]
    #[case("CHF 100", Some(Currency::Chf))]
    #[case("100", None)]
    #[case("", None)]
    fn should_detect_currency_when_symbol_or_code_present(
        #[case] raw: &str,
        #[case] expected: Option<Currency>,
    ) {
        assert_eq!(detect_currency(raw), expected);
    }

    #[test]
    fn should_recognize_every_canonical_currency_code_as_a_token() {
        for currency in Currency::iter() {
            let raw = format!("{} 12", currency.as_str());
            assert_eq!(Some(currency), detect_currency(&raw));
            assert_eq!(
                vec![(0, currency.as_str().len())],
                currency_marker_spans(&raw)
            );
        }

        assert_eq!(None, detect_currency("priceEURvalue"));
        assert!(currency_marker_spans("priceEURvalue").is_empty());
    }

    #[test]
    fn should_recognize_supported_currency_symbols() {
        for &(currency, symbol) in CURRENCY_SYMBOLS {
            assert_eq!(Some(currency), detect_currency(symbol));
            assert_eq!(vec![(0, symbol.len())], currency_marker_spans(symbol));
        }
    }

    #[test]
    fn should_prefer_nzd_over_plain_dollar_when_nz_prefix_present() {
        assert_eq!(detect_currency("NZ$100"), Some(Currency::Nzd));
    }

    #[test]
    fn should_prefer_aud_over_plain_dollar_when_a_prefix_present() {
        assert_eq!(detect_currency("A$100"), Some(Currency::Aud));
    }

    #[test]
    fn should_prefer_cad_over_plain_dollar_when_c_prefix_present() {
        assert_eq!(detect_currency("C$100"), Some(Currency::Cad));
    }

    // -----------------------------------------------------------------------
    // parse_price — successful cases
    // -----------------------------------------------------------------------

    #[rstest]
    #[case("1.234,56 €", 123456, Currency::Eur)]
    #[case("1,234.56 USD", 123456, Currency::Usd)]
    #[case("£1 234.56", 123456, Currency::Gbp)]
    #[case("6\u{202f}900\u{00a0}€", 690000, Currency::Eur)]
    #[case("100 EUR", 10000, Currency::Eur)]
    #[case("€ 50,00", 5000, Currency::Eur)]
    #[case("€ 12,500", 1_250_000, Currency::Eur)]
    #[case("EUR 12,500", 1_250_000, Currency::Eur)]
    #[case("12\u{202f}500 €", 1_250_000, Currency::Eur)]
    #[case("$9.99", 999, Currency::Usd)]
    #[case("A$12.50", 1250, Currency::Aud)]
    #[case("C$99.99", 9999, Currency::Cad)]
    #[case("NZ$25.00", 2500, Currency::Nzd)]
    #[case("GBP 1234", 123400, Currency::Gbp)]
    #[case("0.50 USD", 50, Currency::Usd)]
    #[case("1.5 EUR", 150, Currency::Eur)]
    #[case("1'234.56 USD", 123456, Currency::Usd)]
    #[case("£ 0.01", 1, Currency::Gbp)]
    // UK/US comma-thousands prices (the comma is a thousands separator, not decimal)
    #[case("£8,800", 880000, Currency::Gbp)]
    #[case("$1,500", 150000, Currency::Usd)]
    #[case("$10,000", 1000000, Currency::Usd)]
    #[case("£1,800,000", 180000000, Currency::Gbp)]
    #[case("Preis: \u{20ac} 680,00 inkl. MwSt.", 68000, Currency::Eur)]
    #[case("\u{20ac} 680,00 inkl. MwSt.", 68000, Currency::Eur)]
    #[case("Item 02092 Price: \u{20ac} 680,00", 68000, Currency::Eur)]
    #[case("Item 02092 Price: $1,125", 112500, Currency::Usd)]
    #[case("Art.-Nr. 02092 Preis 680,00 \u{20ac}", 68000, Currency::Eur)]
    #[case("02092 / GBP 1,234.56", 123456, Currency::Gbp)]
    #[case(
        "Regular price \u{20ac}11.32795 \u{20ac}11.327,95",
        1132795,
        Currency::Eur
    )]
    #[case("\u{00a3}3,90000\u{00a3}3,900.00", 390000, Currency::Gbp)]
    #[case("$3,900$3,900.00", 390000, Currency::Usd)]
    #[case("EUR reference; USD 100", 10000, Currency::Usd)]
    fn should_parse_price_when_valid_string_provided(
        #[case] raw: &str,
        #[case] expected_amount: u64,
        #[case] expected_currency: Currency,
    ) {
        let (amount, currency) = parse_price(raw, None).unwrap();
        assert_eq!(*amount, expected_amount, "amount mismatch for '{}'", raw);
        assert_eq!(
            currency, expected_currency,
            "currency mismatch for '{}'",
            raw
        );
    }

    // -----------------------------------------------------------------------
    // parse_price — error cases
    // -----------------------------------------------------------------------

    #[rstest]
    #[case("no numbers here USD")]
    #[case("$100.00$80.00")]
    #[case("€")]
    #[case("CHF")]
    fn should_return_parse_failure_when_price_has_currency_but_no_number(#[case] raw: &str) {
        assert!(
            matches!(parse_price(raw, None), Err(PriceError::ParseFailure)),
            "expected ParseFailure for '{}'",
            raw
        );
    }

    #[test]
    fn should_reject_punctuation_between_currency_and_amount() {
        assert_eq!(
            Err(PriceError::ParseFailure),
            parse_price("EUR: 12,500", None)
        );
    }

    #[test]
    fn should_fail_closed_when_distinct_explicit_price_pairs_are_present() {
        assert_eq!(
            Err(PriceError::ParseFailure),
            parse_price("USD 100 / EUR 90", None)
        );
    }

    #[rstest]
    // Issue #3097: a sale price followed by its discount badge.
    #[case("$370 30% off", 37_000, Currency::Usd)]
    #[case("$1,045 30% off", 104_500, Currency::Usd)]
    #[case("€100 20% off", 10_000, Currency::Eur)]
    #[case("€ 1.250,00 (19% VAT)", 125_000, Currency::Eur)]
    #[case("1.250,00 € 19% MwSt.", 125_000, Currency::Eur)]
    #[case("2490,-€ 10% off", 249_000, Currency::Eur)]
    #[case("€ 370,-30%", 37_000, Currency::Eur)]
    fn should_read_the_amount_next_to_a_percentage(
        #[case] raw: &str,
        #[case] expected_minor: u64,
        #[case] expected_currency: Currency,
    ) {
        for fallback in [None, Some(Currency::Chf)] {
            assert_eq!(
                Ok(Some(Price::new(expected_minor.into(), expected_currency))),
                normalize_price(Some(raw), fallback, RangeBound::Lower),
                "{raw}"
            );
        }
    }

    #[rstest]
    // Issue #3097: `$370` and a `30% off` badge captured without a gap.
    #[case("$37030% off")]
    #[case("$530$37030% off")]
    #[case("€30%")]
    // A number before a percent sign that cannot be a percentage ran into the amount.
    #[case("€ 12 50030% off")]
    #[case("$1 04530% off")]
    #[case("$1,04530% off")]
    #[case("Was € 530 Now € 37030%")]
    #[case("530 € 37030% off")]
    #[case("$530 $ 37030% off")]
    #[case("€100 030% off")]
    // Digit groups a space joins that are no thousands.
    #[case("€ 12 50")]
    #[case("$370 50")]
    #[case("$450 2 available")]
    #[case("€ 1 2 3")]
    // Inconsistent grouping or a decimal separator that also groups.
    #[case("$1,234,56")]
    #[case("1.2.3 €")]
    #[case("1..2 €")]
    #[case("12.34.56 €")]
    #[case("£1,23,456")]
    #[case("€ 0,001")]
    #[case("€ 1250.000")]
    // A number that continues in another form.
    #[case(".50 €")]
    #[case("€ 1,5 Mio.")]
    #[case("$1.5M")]
    #[case("$1k")]
    #[case("£ 1/2")]
    #[case("€ 1e5")]
    #[case("€ 12\u{ff13}")]
    #[case("£1½")]
    // A dollar no supported currency names.
    #[case("Z$ 100")]
    #[case("AR$ 1.250")]
    #[case("AUS$100")]
    // Beyond the storable minor units.
    #[case("€ 92.233.720.368.547.758,08")]
    fn should_fail_closed_when_the_amount_is_not_one_written_number(#[case] raw: &str) {
        for fallback in [None, Some(Currency::Eur)] {
            assert_eq!(
                Err(PriceError::ParseFailure),
                normalize_price(Some(raw), fallback, RangeBound::Lower),
                "{raw}"
            );
        }
    }

    #[rstest]
    #[case("US$ 1,250", 125_000, Currency::Usd)]
    #[case("CA$1,250", 125_000, Currency::Cad)]
    #[case("AU$ 1,250.50", 125_050, Currency::Aud)]
    #[case("CAD$ 1,250", 125_000, Currency::Cad)]
    #[case("Mex$ 1,250", 125_000, Currency::Mxn)]
    #[case("Price$1,250", 125_000, Currency::Usd)]
    #[case("Our price$1,250.00", 125_000, Currency::Usd)]
    #[case("CHF 1\u{2019}250.–", 125_000, Currency::Chf)]
    #[case("₹1,23,456.00", 12_345_600, Currency::Inr)]
    // A code or a thin space between the amount and its currency.
    #[case("1.250EUR inkl. 19% MwSt.", 125_000, Currency::Eur)]
    #[case("Our price: CHF866,67 (19% VAT)", 86_667, Currency::Chf)]
    #[case("1\u{2009}250\u{2009}€", 125_000, Currency::Eur)]
    #[case("€\u{2009}1\u{2009}250", 125_000, Currency::Eur)]
    // A dash in place of the cents, before or after the currency.
    #[case("Preis: 1.250,– € inkl. 19% MwSt.", 125_000, Currency::Eur)]
    #[case("1.250,-- €", 125_000, Currency::Eur)]
    #[case("1'250.-- CHF", 125_000, Currency::Chf)]
    #[case("CHF 1.250.-", 125_000, Currency::Chf)]
    #[case("CHF 1.250.--", 125_000, Currency::Chf)]
    #[case("€ 1.250.-", 125_000, Currency::Eur)]
    // Abbreviations and ellipses next to the amount.
    #[case("€ 1.250 m. Rahmen", 125_000, Currency::Eur)]
    #[case("€ 1.250 k.A.", 125_000, Currency::Eur)]
    #[case("€ 1.250 mille fleurs", 125_000, Currency::Eur)]
    #[case("Price...1,250 €", 125_000, Currency::Eur)]
    // A price followed by an approximate conversion into another currency.
    #[case("$1,250 / ≈\u{a0}€1,080", 125_000, Currency::Usd)]
    #[case("£950 / ≈ $1,200", 95_000, Currency::Gbp)]
    // The Swiss franc abbreviation.
    #[case("SFr. 1250.00", 125_000, Currency::Chf)]
    #[case("sFr. 1'250.00", 125_000, Currency::Chf)]
    #[case("1250.00\u{a0}SFR", 125_000, Currency::Chf)]
    fn should_read_the_currency_the_text_states(
        #[case] raw: &str,
        #[case] expected_minor: u64,
        #[case] expected_currency: Currency,
    ) {
        // A fallback currency other than the stated one never decides.
        for fallback in [None, Some(Currency::Jpy)] {
            assert_eq!(
                Ok(Some(Price::new(expected_minor.into(), expected_currency))),
                normalize_price(Some(raw), fallback, RangeBound::Lower),
                "{raw}"
            );
        }
    }

    #[test]
    fn should_read_a_swiss_apostrophe_amount_with_the_fallback_currency() {
        assert_eq!(
            Ok(Some(Price::new(125_000_u64.into(), Currency::Chf))),
            normalize_price(
                Some("Fr. 1\u{2019}250.00"),
                Some(Currency::Chf),
                RangeBound::Lower
            )
        );
    }

    #[rstest]
    #[case("EUR reference; 100", Currency::Usd)]
    #[case("Preis in EUR: 1.250", Currency::Chf)]
    #[case("1.250 (EUR)", Currency::Chf)]
    #[case("Preis: 1.250,– € inkl. 19% MwSt. oder 1.400 CHF", Currency::Usd)]
    fn should_not_let_the_fallback_currency_overrule_a_stated_currency(
        #[case] raw: &str,
        #[case] fallback: Currency,
    ) {
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_price(Some(raw), Some(fallback), RangeBound::Lower),
            "{raw}"
        );
    }

    #[test]
    fn should_read_an_amount_without_a_paired_currency_in_the_stated_fallback_currency() {
        assert_eq!(
            Ok(Some(Price::new(125_000_u64.into(), Currency::Eur))),
            normalize_price(
                Some("Preis in EUR: 1.250"),
                Some(Currency::Eur),
                RangeBound::Lower
            )
        );
    }

    #[test]
    fn should_reject_display_price_text_longer_than_a_label() {
        let overlong = "€1 ".repeat(100);
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_price(Some(&overlong), Some(Currency::Eur), RangeBound::Lower)
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(Some(&overlong), Some(Currency::Eur))
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(
                Some(&format!("Price on request {}", "x".repeat(300))),
                None
            )
        );
        // The bound counts characters, so a label in a script of multi-byte characters fits.
        assert_eq!(
            Ok(Some(Price::new(2_160_u64.into(), Currency::Jpy))),
            normalize_price(
                Some(&format!("{}2,160 円", "税込価格・".repeat(40))),
                None,
                RangeBound::Lower
            )
        );
    }

    #[rstest]
    #[case("Preis € 35.00 CHF 33.00", Currency::Chf, 3300)]
    #[case("Preis € 35.00 CHF 33.00", Currency::Eur, 3500)]
    #[case("Preis € 2,266.00 CHF 2,130.00", Currency::Chf, 213000)]
    #[case("35,00 € 33,00 CHF", Currency::Chf, 3300)]
    fn should_select_the_fallback_currency_amount_of_a_dual_currency_display(
        #[case] raw: &str,
        #[case] fallback: Currency,
        #[case] expected_amount: u64,
    ) {
        assert_eq!(
            Ok((MonetaryAmount::from(expected_amount), fallback)),
            parse_price(raw, Some(fallback))
        );
    }

    #[rstest]
    #[case("Preis € 35.00 CHF 33.00", Currency::Usd)]
    #[case("€ 35.00 € 36.00 CHF 33.00", Currency::Chf)]
    #[case("€ 35.00 CHF", Currency::Chf)]
    #[case("€ 35.00 33.00 CHF", Currency::Chf)]
    fn should_fail_closed_when_a_dual_currency_display_is_ambiguous(
        #[case] raw: &str,
        #[case] fallback: Currency,
    ) {
        assert_eq!(
            Err(PriceError::ParseFailure),
            parse_price(raw, Some(fallback))
        );
    }

    #[rstest]
    // The conversion needs its own, different currency, and only one may follow the slash.
    #[case("$1,250 / 1,080 €")]
    #[case("$1,250 ≈ €1,080")]
    #[case("€ 1.000 – 1.500")]
    #[case("$1,250 ≈ €1,080")]
    #[case("$1,250 / €1,080")]
    fn should_not_drop_anything_but_one_approximate_conversion(#[case] raw: &str) {
        assert_eq!(Ok(raw), drop_approximate_conversion(raw), "{raw}");
    }

    /// The conversion is never the price, and a price part without a currency of its own is no
    /// bare amount either: whatever the fallback currency, its currency is unknown.
    #[rstest]
    #[case("1,250 / ≈ €1,080", None)]
    #[case("1,250 / ≈ €1,080", Some(Currency::Eur))]
    #[case("Lot 12 / ≈ € 680", Some(Currency::Eur))]
    #[case("¥120,000 / ≈ $800", Some(Currency::Usd))]
    #[case("Fr. 1250.- / ≈ €1,300", Some(Currency::Chf))]
    #[case("1,250 / ≈ €1,080 ($1,170)", Some(Currency::Usd))]
    fn should_leave_the_currency_unknown_when_only_the_conversion_names_one(
        #[case] raw: &str,
        #[case] fallback: Option<Currency>,
    ) {
        assert_eq!(
            Err(PriceError::UnknownCurrency),
            normalize_price(Some(raw), fallback, RangeBound::Lower),
            "{raw}"
        );
        assert_eq!(
            Err(PriceError::UnknownCurrency),
            normalize_product_listing_price(Some(raw), fallback),
            "{raw}"
        );
    }

    /// A display that is not one price followed by one conversion fails closed, so a fallback
    /// currency never picks an amount out of the conversion.
    #[rstest]
    #[case("$1,250 / ≈ €1,080 ($1,170)")]
    #[case("$1,250 / ≈ €1,080 / ≈ £900")]
    #[case("$1,250 / ≈ $1,080")]
    #[case("$1,250 € / ≈ £900")]
    #[case("Was $1,500 now $1,250 / ≈ €1,080")]
    fn should_fail_closed_when_a_conversion_display_is_not_one_price_and_one_conversion(
        #[case] raw: &str,
    ) {
        for fallback in [None, Some(Currency::Eur), Some(Currency::Usd)] {
            assert_eq!(
                Err(PriceError::ParseFailure),
                normalize_price(Some(raw), fallback, RangeBound::Lower),
                "{raw}"
            );
        }
    }

    #[test]
    fn should_keep_price_on_request_before_a_conversion_unasserted() {
        assert_eq!(
            Ok(None),
            normalize_price(Some("Price on request / ≈ €1,000"), None, RangeBound::Lower)
        );
    }

    #[rstest]
    #[case("700円", 700)]
    #[case("2,160 円", 2160)]
    #[case("110,000 円", 110_000)]
    fn should_parse_yen_kanji_suffix_as_jpy(#[case] raw: &str, #[case] expected_amount: u64) {
        assert_eq!(
            Ok((MonetaryAmount::from(expected_amount), Currency::Jpy)),
            parse_price(raw, None)
        );
    }

    #[rstest]
    #[case("23,800원", 23_800)]
    #[case("5,000 원", 5_000)]
    #[case("30% -> 23,800원", 23_800)]
    fn should_parse_won_hangul_suffix_as_krw(#[case] raw: &str, #[case] expected_amount: u64) {
        assert_eq!(
            Ok((MonetaryAmount::from(expected_amount), Currency::Krw)),
            parse_price(raw, None)
        );
    }

    #[rstest]
    #[case("12 € 50", 1_250)]
    #[case("12€50", 1_250)]
    #[case("7 € 50", 750)]
    #[case("1 250 € 00", 125_000)]
    #[case("1250€00", 125_000)]
    fn should_parse_the_euro_sign_as_decimal_separator(
        #[case] raw: &str,
        #[case] expected_minor: u64,
    ) {
        // The explicit euro sign wins over any fallback currency.
        for fallback in [None, Some(Currency::Chf)] {
            assert_eq!(
                Ok((MonetaryAmount::from(expected_minor), Currency::Eur)),
                parse_price(raw, fallback),
                "{raw}"
            );
        }
    }

    #[rstest]
    #[case("12 € 500")]
    #[case("12 € 5")]
    #[case("€ 12 50")]
    #[case("1250 50 € 00")]
    #[case("12 € 50 €")]
    #[case("-12 € 50")]
    fn should_not_read_other_euro_sign_layouts_as_decimal_separator(#[case] raw: &str) {
        assert_eq!(None, super::euro_sign_decimal_number(raw), "{raw}");
    }

    #[rstest]
    #[case("30 euro", 3_000)]
    #[case("Originele kaart: 45 euro", 4_500)]
    #[case("Prix : 120 euros", 12_000)]
    #[case("EURO 1.250,00", 125_000)]
    fn should_read_the_euro_word_as_eur(#[case] raw: &str, #[case] expected_minor: u64) {
        assert_eq!(
            Ok((MonetaryAmount::from(expected_minor), Currency::Eur)),
            parse_price(raw, None),
            "{raw}"
        );
    }

    #[rstest]
    #[case("Europe 1950")]
    #[case("Europa 30")]
    #[case("30 eurostar")]
    #[case("neuro 30")]
    fn should_not_read_euro_inside_another_word(#[case] raw: &str) {
        assert_eq!(None, detect_currency(raw), "{raw}");
        assert_eq!(
            Err(PriceError::UnknownCurrency),
            parse_price(raw, None),
            "{raw}"
        );
    }

    #[rstest]
    #[case("2490,- €", 249_000)]
    #[case("Preis: 2490,- €", 249_000)]
    #[case("Preis: 1290,- € (differenzbesteuert gemäß §25a UStG)", 129_000)]
    #[case("Preis: 1690,-€ - RESERVIERT", 169_000)]
    #[case("1250.- €", 125_000)]
    #[case("1.250,- €", 125_000)]
    #[case("€ 195,-", 19_500)]
    #[case("2200,00/jetzt 1950.-€ €", 195_000)]
    fn should_read_a_dash_in_place_of_the_cents_as_zero_cents(
        #[case] raw: &str,
        #[case] expected_minor: u64,
    ) {
        assert_eq!(
            Ok(Some(Price::new(expected_minor.into(), Currency::Eur))),
            normalize_price(Some(raw), None, RangeBound::Lower),
            "{raw}"
        );
    }

    #[rstest]
    // A dash before digits is a range or a sign, never cents.
    #[case("100,-200 €")]
    #[case("400,00 -1.650,00 €")]
    #[case("-195 €")]
    #[case("Art.-Nr. 12")]
    // Several dash amounts are several prices.
    #[case("Bank 850.-€, Stuhl 350.-e €")]
    #[case("natur 1950.-, weiß 2250.- €")]
    fn should_not_read_other_dashes_as_zero_cents(#[case] raw: &str) {
        assert_eq!(raw, super::drop_zero_cents_dash(raw), "{raw}");
    }

    #[test]
    fn should_not_infer_a_currency_from_a_zero_cents_dash() {
        assert_eq!(
            Err(PriceError::UnknownCurrency),
            normalize_price(Some("195,-"), None, RangeBound::Lower)
        );
    }

    #[rstest]
    #[case("")]
    #[case("   ")]
    #[case("no numbers here")]
    #[case("currency unavailable")]
    fn should_return_unknown_currency_when_no_currency_symbol_or_known_code(#[case] raw: &str) {
        assert!(
            matches!(parse_price(raw, None), Err(PriceError::UnknownCurrency)),
            "expected UnknownCurrency for '{}'",
            raw
        );
    }

    // -----------------------------------------------------------------------
    // parse_price — fallback currency
    // -----------------------------------------------------------------------

    #[rstest]
    #[case("18,00", Currency::Eur, 1800u64)]
    #[case("1590", Currency::Eur, 159000u64)]
    #[case("1590", Currency::Gbp, 159000u64)]
    #[case("1.234,56", Currency::Eur, 123456u64)]
    #[case("680,00 inkl. MwSt.", Currency::Eur, 68000u64)]
    fn should_parse_bare_price_when_fallback_currency_provided(
        #[case] raw: &str,
        #[case] fallback: Currency,
        #[case] expected_amount: u64,
    ) {
        let (amount, currency) = parse_price(raw, Some(fallback)).unwrap();
        assert_eq!(*amount, expected_amount, "amount mismatch for '{}'", raw);
        assert_eq!(currency, fallback, "currency mismatch for '{}'", raw);
    }

    #[rstest]
    #[case("42.000", Currency::Eur, 4_200_u64)]
    #[case("42.5", Currency::Eur, 4_250_u64)]
    #[case("42.50", Currency::Eur, 4_250_u64)]
    #[case("0", Currency::Eur, 0_u64)]
    #[case("42.050", Currency::Eur, 4_205_u64)]
    #[case("42.000", Currency::Jpy, 42_u64)]
    fn should_parse_machine_decimal_to_exact_minor_units(
        #[case] raw: &str,
        #[case] currency: Currency,
        #[case] expected_amount: u64,
    ) {
        let price = normalize_machine_decimal_price(raw, currency)
            .unwrap_or_else(|error| panic!("machine decimal should parse: {error:?}"));

        assert_eq!(currency, price.currency);
        assert_eq!(expected_amount, *price.monetary_amount);
    }

    #[rstest]
    #[case("")]
    #[case("42.")]
    #[case(".42")]
    #[case("+42")]
    #[case("-42")]
    #[case("42,00")]
    #[case("1,000")]
    #[case("1_000")]
    #[case("EUR 42")]
    #[case("42 EUR")]
    #[case("€42")]
    #[case("42e0")]
    #[case("42.001")]
    #[case(" 42")]
    #[case("42 ")]
    #[case("４２")]
    fn should_reject_noncanonical_machine_decimal_text(#[case] raw: &str) {
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_machine_decimal_price(raw, Currency::Eur)
        );
    }

    #[test]
    fn should_reject_machine_decimal_nonzero_precision_for_zero_minor_unit_currency() {
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_machine_decimal_price("42.5", Currency::Jpy)
        );
    }

    #[test]
    fn should_reject_machine_decimals_beyond_the_storable_minor_units() {
        let maximum = normalize_machine_decimal_price("92233720368547758.07", Currency::Eur)
            .unwrap_or_else(|error| panic!("maximum minor unit value should parse: {error:?}"));
        assert_eq!(i64::MAX as u64, *maximum.monetary_amount);
        for overflowing in ["92233720368547758.08", "184467440737095516.16"] {
            assert_eq!(
                Err(PriceError::ParseFailure),
                normalize_machine_decimal_price(overflowing, Currency::Eur)
            );
        }
    }

    #[rstest]
    #[case("Preis:  680,00 inkl. MwSt.", Currency::Eur, Some("680,00"))]
    #[case("  1 234.56 gross", Currency::Gbp, Some("1 234.56"))]
    #[case("6\u{202f}900\u{00a0}€", Currency::Eur, Some("6\u{202f}900"))]
    #[case("Item 02092 Price: \u{20ac} 680,00", Currency::Eur, Some("680,00"))]
    #[case("Item 02092 Price: $1,125", Currency::Usd, Some("1,125"))]
    #[case("Art.-Nr. 02092 Preis 680,00 \u{20ac}", Currency::Eur, Some("680,00"))]
    #[case("02092 / GBP 1,234.56", Currency::Gbp, Some("1,234.56"))]
    #[case(
        "Regular price \u{20ac}11.32795 \u{20ac}11.327,95",
        Currency::Eur,
        Some("11.327,95")
    )]
    #[case("no numbers here", Currency::Eur, None)]
    fn should_extract_price_number_candidate(
        #[case] raw: &str,
        #[case] currency: Currency,
        #[case] expected: Option<&str>,
    ) {
        match expected {
            Some(expected) => {
                let actual = extract_price_number_candidate(raw, &currency).unwrap();
                assert_eq!(actual, expected);
            }
            None => assert!(matches!(
                extract_price_number_candidate(raw, &currency),
                Err(PriceError::ParseFailure)
            )),
        }
    }

    #[rstest]
    #[case("-100 EUR")]
    #[case("EUR -100")]
    #[case("-€100")]
    #[case("€-100")]
    #[case("\u{2212}100 EUR")]
    #[case("Price: -100,00 €")]
    fn should_reject_negative_display_prices(#[case] raw: &str) {
        // A sign between an explicit marker and the amount also breaks the marker pairing.
        assert!(matches!(
            parse_price(raw, None),
            Err(PriceError::NegativeAmount | PriceError::ParseFailure)
        ));
        assert_eq!(
            Err(PriceError::NegativeAmount),
            normalize_price(Some(raw), Some(Currency::Eur), RangeBound::Lower)
        );
    }

    #[rstest]
    #[case("100-200 EUR")]
    #[case("Art.-Nr. 02092 Preis 680,00 €")]
    #[case("Vase - €100")]
    fn should_not_treat_ranges_or_word_hyphens_as_signs(#[case] raw: &str) {
        assert!(!matches!(
            parse_price(raw, None),
            Err(PriceError::NegativeAmount)
        ));
    }

    #[rstest]
    #[case("EUR 1.2345")]
    #[case("1,2345 €")]
    #[case("$9.9999")]
    fn should_reject_unsupported_nonzero_excess_precision(#[case] raw: &str) {
        assert_eq!(Err(PriceError::ExcessPrecision), parse_price(raw, None));
    }

    #[rstest]
    #[case("EUR 1.2300", 123)]
    #[case("\u{00a3}3,90000\u{00a3}3,900.00", 390000)]
    #[case("Regular price \u{20ac}11.32795 \u{20ac}11.327,95", 1132795)]
    fn should_keep_zero_padding_and_scraped_fragment_repairs(
        #[case] raw: &str,
        #[case] amount: u64,
    ) {
        assert_eq!(*parse_price(raw, None).unwrap().0, amount);
    }

    // -----------------------------------------------------------------------
    // price-on-request evidence
    // -----------------------------------------------------------------------

    #[test]
    fn should_preserve_on_request_and_prefer_explicit_monetary_prices() {
        use product_listing_core::product_listing_price::ProductListingPrice;

        assert_eq!(
            Ok(Some(ProductListingPrice::OnRequest)),
            normalize_product_listing_price(Some("Price on request"), None)
        );
        assert_eq!(
            Ok(Some(ProductListingPrice::OnRequest)),
            normalize_product_listing_price(Some("Preis auf Anfrage"), None)
        );
        assert_eq!(
            Ok(Some(ProductListingPrice::Monetary(Price::new(
                1_250_000_u64.into(),
                Currency::Eur,
            )))),
            normalize_product_listing_price(Some("€12,500 – contact us to buy"), None)
        );
        assert_eq!(
            Ok(Some(ProductListingPrice::Monetary(Price::new(
                900_000_u64.into(),
                Currency::Usd,
            )))),
            normalize_product_listing_price(Some("$9,000, call for more information"), None)
        );
        assert_eq!(
            Err(PriceError::UnknownCurrency),
            normalize_product_listing_price(Some("Request a callback"), None)
        );
    }

    #[rstest]
    #[case("가격문의")]
    #[case("お問い合わせください")]
    fn should_read_korean_and_japanese_request_wording_as_on_request(#[case] raw: &str) {
        use product_listing_core::product_listing_price::ProductListingPrice;

        assert_eq!(
            Ok(Some(ProductListingPrice::OnRequest)),
            normalize_product_listing_price(Some(raw), None),
            "{raw}"
        );
    }

    #[test]
    fn should_clear_monetary_only_price_when_display_text_is_request_marker() {
        assert_eq!(
            Ok(None),
            normalize_price(Some("Price on request"), None, RangeBound::Lower)
        );
    }

    #[rstest]
    // English
    #[case("Price on Request", true)]
    #[case("POA", true)]
    #[case("price available on request", true)]
    #[case("Please enquire", false)]
    #[case("Call for price", true)]
    // German
    #[case("Preis auf Anfrage", true)]
    #[case("auf Anfrage", true)]
    // French
    #[case("Prix sur demande", true)]
    #[case("sur demande", true)]
    // Italian
    #[case("Prezzo su richiesta", true)]
    #[case("Su Richiesta", true)]
    // Spanish
    #[case("Precio a consultar", true)]
    #[case("Consultar", false)]
    // Portuguese
    #[case("Preço sob consulta", true)]
    // Dutch
    #[case("Prijs op aanvraag", true)]
    // Polish
    #[case("Cena na zapytanie", true)]
    // Russian
    #[case("Цена по запросу", true)]
    // Chinese
    #[case("询价", true)]
    #[case("面议", true)]
    // Japanese
    #[case("価格はお問い合わせ", true)]
    #[case("お問い合わせください", false)]
    // Korean
    #[case("가격문의", true)]
    #[case("가격 문의", true)]
    // Arabic
    #[case("عند الطلب", true)]
    // Generic request or contact wording is not enough evidence.
    #[case("Request a callback", false)]
    #[case("Contact us about delivery", false)]
    #[case("Product enquiries welcome", false)]
    // Not markers
    #[case("$1200", false)]
    #[case("EUR 45", false)]
    #[case("1.500,00 €", false)]
    fn should_detect_explicit_price_on_request_markers(#[case] raw: &str, #[case] expected: bool) {
        assert_eq!(
            price_on_request_evidence(raw) == PriceOnRequestEvidence::Explicit,
            expected
        );
    }

    #[rstest]
    #[case("Price on request · Ref. 2025")]
    #[case("Preis auf Anfrage – Art.-Nr. 12345")]
    #[case("Prix sur demande – réf. 2025")]
    #[case("Price on request – phone 1234567")]
    #[case("€ Preis auf Anfrage · Ref 1234")]
    #[case("EUR price on request · SKU 1234")]
    fn should_prefer_explicit_request_price_over_incidental_numbers(#[case] raw: &str) {
        assert_eq!(
            Ok(Some(
                product_listing_core::product_listing_price::ProductListingPrice::OnRequest
            )),
            normalize_product_listing_price(Some(raw), Some(Currency::Eur))
        );
        assert_eq!(
            Ok(None),
            normalize_price(Some(raw), Some(Currency::Eur), RangeBound::Lower)
        );
    }

    #[test]
    fn should_not_treat_bajo_pedido_as_price_on_request() {
        assert_eq!(
            Err(PriceError::UnknownCurrency),
            normalize_product_listing_price(Some("bajo pedido"), None)
        );
    }

    #[test]
    fn should_reject_contradictory_or_ambiguous_explicit_price_assertions() {
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(Some("€12,500 – price on request"), None)
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(
                Some("CHF 12'000 – price on request"),
                Some(Currency::Chf),
            )
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(Some("USD 100 / EUR 90 — contact us"), None)
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(Some("USD 100 / EUR 90 — price on request"), None)
        );
    }
    // -----------------------------------------------------------------------
    // ranges
    // -----------------------------------------------------------------------

    fn eur_range(
        min: u64,
        max: u64,
    ) -> product_listing_core::product_listing_price::ProductListingPrice {
        product_listing_core::product_listing_price::PriceRange::from_amounts(
            Currency::Eur,
            min,
            max,
        )
        .expect("valid test range")
        .into()
    }

    #[rstest]
    // Issue #3107: one bound or a failure before.
    #[case("€ 1.000 - 1.500")]
    #[case("1.000 - 1.500 EUR")]
    #[case("€1.000 - €1.500")]
    #[case("1.000 bis 1.500 €")]
    // Two zero-cents dashes, which the single-price rule leaves alone.
    #[case("1.000,- – 1.500,- €")]
    #[case("Preis: 1.000,– bis 1.500,– € inkl. 19% MwSt.")]
    fn should_read_a_stated_range_as_the_asking_price(#[case] raw: &str) {
        for fallback in [None, Some(Currency::Eur), Some(Currency::Chf)] {
            assert_eq!(
                Ok(Some(eur_range(100_000, 150_000))),
                normalize_product_listing_price(Some(raw), fallback),
                "{raw} with {fallback:?}"
            );
        }
    }

    #[test]
    fn should_read_a_whole_text_range_in_the_fallback_currency() {
        assert_eq!(
            Ok(Some(eur_range(100_000, 150_000))),
            normalize_product_listing_price(Some("1.000 - 1.500"), Some(Currency::Eur))
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(Some("Lieferzeit 1 bis 2 Wochen"), Some(Currency::Eur))
        );
    }

    #[rstest]
    #[case("€ 1.000 - 1.500 CHF", PriceError::InvalidRange)]
    #[case("€ 1.500 - 1.000", PriceError::InvalidRange)]
    #[case("€ 1.000 – 1.000", PriceError::InvalidRange)]
    #[case("€ 100 - 200, € 300 - 400", PriceError::InvalidRange)]
    #[case("Was € 2.000 Now € 1.000 - 1.500", PriceError::InvalidRange)]
    #[case("€ 1.000 -1.500", PriceError::NegativeAmount)]
    // A sign or zero-cents dash keeps its meaning.
    #[case("100,-200 €", PriceError::NegativeAmount)]
    fn should_fail_closed_when_the_range_cannot_be_one(
        #[case] raw: &str,
        #[case] expected: PriceError,
    ) {
        assert_eq!(
            Err(expected),
            normalize_product_listing_price(Some(raw), None),
            "{raw}"
        );
    }

    #[test]
    fn should_read_a_dash_separated_dual_currency_display_with_the_fallback_currency() {
        assert_eq!(
            Ok(Some(Price::new(3_300_u64.into(), Currency::Chf).into())),
            normalize_product_listing_price(Some("€ 35.00 - CHF 33.00"), Some(Currency::Chf))
        );
    }

    #[rstest]
    #[case("€ -100 - 200")]
    #[case("€ 1.000 - −1.500")]
    fn should_never_read_a_signed_range_as_a_price(#[case] raw: &str) {
        assert!(
            normalize_product_listing_price(Some(raw), Some(Currency::Eur)).is_err(),
            "{raw}"
        );
    }

    #[rstest]
    #[case("2490,- €", 249_000)]
    #[case("€12,500 – contact us to buy", 1_250_000)]
    #[case("Vase - €100", 10_000)]
    #[case("1.250 € - 3 Stück", 125_000)]
    #[case("€ 1.250 - 3 Stück", 125_000)]
    #[case("Lot 12 – 680 €", 68_000)]
    #[case("€ 45 - 100 Stück", 4_500)]
    fn should_keep_single_prices_next_to_a_dash(#[case] raw: &str, #[case] minor: u64) {
        assert_eq!(
            Ok(Some(Price::new(minor.into(), Currency::Eur).into())),
            normalize_product_listing_price(Some(raw), None),
            "{raw}"
        );
    }

    #[test]
    fn should_prefer_explicit_request_wording_over_a_fallback_currency_range() {
        assert_eq!(
            Ok(Some(
                product_listing_core::product_listing_price::ProductListingPrice::OnRequest
            )),
            normalize_product_listing_price(
                Some("Price on request 100 - 200"),
                Some(Currency::Eur)
            )
        );
        assert_eq!(
            Err(PriceError::ParseFailure),
            normalize_product_listing_price(Some("€ 100 - 200 price on request"), None)
        );
    }

    #[test]
    fn should_never_panic_on_combinations_of_range_tokens() {
        const TOKENS: &[&str] = &[
            "1.000", "1 500", "2,50", "€", "円", "CHF", "-", "–", "～", " ", "\u{202f}", "bis",
            " to ", "entre ", " et ", ",-", "−", "%", ":", "ü",
        ];
        let mut text = String::new();
        for prefix in ["", "€ 1.000 "] {
            for a in TOKENS {
                for b in TOKENS {
                    for c in TOKENS {
                        text.clear();
                        text.push_str(prefix);
                        for token in [a, b, c] {
                            text.push_str(token);
                        }
                        for fallback in [None, Some(Currency::Eur)] {
                            let price = normalize_product_listing_price(Some(&text), fallback);
                            if let Ok(Some(price)) = price
                                && let Some((min, max)) = price.bounds()
                            {
                                assert!(min.monetary_amount <= max.monetary_amount, "{text}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[rstest]
    #[case(RangeBound::Lower, 100_000)]
    #[case(RangeBound::Upper, 150_000)]
    fn should_read_the_requested_bound_of_a_range_in_a_single_amount_field(
        #[case] bound: RangeBound,
        #[case] minor: u64,
    ) {
        assert_eq!(
            Ok(Some(Price::new(minor.into(), Currency::Eur))),
            normalize_price(Some("€ 1.000 – 1.500"), None, bound)
        );
        for bound in [RangeBound::Lower, RangeBound::Upper] {
            assert_eq!(
                Ok(Some(Price::new(120_000_u64.into(), Currency::Eur))),
                normalize_price(Some("€ 1.200"), None, bound)
            );
        }
        assert_eq!(
            Err(PriceError::InvalidRange),
            normalize_price(Some("€ 1.500 – 1.000"), None, bound)
        );
    }

    #[test]
    fn should_parse_added_currency_codes_and_safe_aliases() {
        for (code, currency, amount) in [
            ("SEK", Currency::Sek, 12345),
            ("DKK", Currency::Dkk, 12345),
            ("NOK", Currency::Nok, 12345),
            ("INR", Currency::Inr, 12345),
            ("TWD", Currency::Twd, 12345),
            ("HUF", Currency::Huf, 12345),
            ("RON", Currency::Ron, 12345),
            ("MXN", Currency::Mxn, 12345),
            ("THB", Currency::Thb, 12345),
            ("ARS", Currency::Ars, 12345),
        ] {
            assert_eq!(Some(currency), detect_currency(&format!("{code} 123.45")));
            assert_eq!(
                Ok((MonetaryAmount::from(amount as u64), currency)),
                parse_price(&format!("{code} 123.45"), None)
            );
            assert_eq!(None, detect_currency(&format!("prefix{code}suffix")));
        }
        // KRW has no minor unit; nonzero fractional digits are rejected, never truncated.
        assert_eq!(Some(Currency::Krw), detect_currency("KRW 123.45"));
        assert_eq!(
            Err(PriceError::ExcessPrecision),
            parse_price("KRW 123.45", None)
        );
        assert_eq!(
            Ok((MonetaryAmount::from(123_u64), Currency::Krw)),
            parse_price("KRW 123", None)
        );
        for (symbol, currency) in [
            ("₩", Currency::Krw),
            ("₹", Currency::Inr),
            ("NT$", Currency::Twd),
            ("MX$", Currency::Mxn),
            ("฿", Currency::Thb),
        ] {
            assert_eq!(Some(currency), detect_currency(&format!("{symbol}123")));
            assert_eq!(
                Ok((
                    MonetaryAmount::from(if currency == Currency::Krw {
                        123_u64
                    } else {
                        12300
                    }),
                    currency
                )),
                parse_price(&format!("{symbol}123"), None)
            );
        }
        for ambiguous in ["kr", "Ft", "lei"] {
            assert_eq!(None, detect_currency(ambiguous));
            assert_eq!(
                Err(PriceError::UnknownCurrency),
                parse_price(&format!("123 {ambiguous}"), None)
            );
        }
    }

    #[test]
    fn should_parse_argentine_peso_codes_and_fallback_with_two_minor_units() {
        for (raw, amount) in [
            ("ARS 750.000,00", 75_000_000_u64),
            ("750.000,00 ARS", 75_000_000),
            ("ARS 123,45", 12_345),
        ] {
            assert_eq!(
                Ok((MonetaryAmount::from(amount), Currency::Ars)),
                parse_price(raw, Some(Currency::Usd))
            );
        }
        assert_eq!(
            Ok((MonetaryAmount::from(75_000_000_u64), Currency::Ars)),
            parse_price("750.000,00", Some(Currency::Ars))
        );
        assert_ne!(Some(Currency::Ars), detect_currency("$750.000,00"));
    }
}
