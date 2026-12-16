use crate::{Currency, HasMinorUnitExponent};
use std::ops::{Deref, Sub};

#[cfg_attr(feature = "test-data", derive(fake::Dummy))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MonetaryAmount(#[cfg_attr(feature = "test-data", dummy(faker = "0..=1000000000"))] u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, thiserror::Error)]
#[error("Monetary amount cannot be negative.")]
pub struct NegativeMonetaryAmountError;

impl Deref for MonetaryAmount {
    type Target = u64;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Sub for MonetaryAmount {
    type Output = Result<Self, NegativeMonetaryAmountError>;

    fn sub(self, rhs: Self) -> Self::Output {
        self.0
            .checked_sub(rhs.0)
            .map(Self)
            .ok_or(NegativeMonetaryAmountError)
    }
}

impl From<u8> for MonetaryAmount {
    fn from(value: u8) -> Self {
        Self(value.into())
    }
}

impl From<u16> for MonetaryAmount {
    fn from(value: u16) -> Self {
        Self(value.into())
    }
}

impl From<u32> for MonetaryAmount {
    fn from(value: u32) -> Self {
        Self(value.into())
    }
}

impl From<u64> for MonetaryAmount {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<MonetaryAmount> for u64 {
    fn from(value: MonetaryAmount) -> Self {
        value.0
    }
}

#[cfg_attr(feature = "test-data", derive(fake::Dummy))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    pub monetary_amount: MonetaryAmount,
    pub currency: Currency,
}

impl Price {
    pub fn new(monetary_amount: MonetaryAmount, currency: Currency) -> Self {
        Self {
            monetary_amount,
            currency,
        }
    }

    /// Writes the price with the symbol of its currency, placed where that currency puts it, and
    /// the digits as `number_format` writes them. Amounts always show every minor unit.
    pub fn format(self, number_format: NumberFormat) -> String {
        let exponent = u32::from(self.currency.minor_unit_exponent().0);
        let divisor = 10u64.pow(exponent);
        let majors = number_format.group(self.monetary_amount.0 / divisor);
        let amount = if exponent == 0 {
            majors
        } else {
            let minors = self.monetary_amount.0 % divisor;
            let width = exponent as usize;
            let decimal_separator = number_format.decimal_separator;
            format!("{majors}{decimal_separator}{minors:0>width$}")
        };
        let currency_symbol = self.currency.currency_symbol();

        if self.currency.is_leading_sign() {
            format!("{currency_symbol}{amount}")
        } else {
            format!("{amount} {currency_symbol}")
        }
    }
}

/// How a reader's language writes the digits of an amount. The currency owns its symbol and
/// where it goes; the language owns the separators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumberFormat {
    pub group_separator: &'static str,
    pub decimal_separator: &'static str,
    /// The fewest integer digits that are grouped: with 2, `1234` stays whole and `12345`
    /// becomes `12 345`.
    pub minimum_grouping_digits: usize,
}

impl NumberFormat {
    const GROUP_SIZE: usize = 3;

    fn group(self, majors: u64) -> String {
        let digits = majors.to_string();
        if digits.len() < Self::GROUP_SIZE + self.minimum_grouping_digits {
            return digits;
        }
        let leading = digits.len() % Self::GROUP_SIZE;
        let mut grouped = String::with_capacity(digits.len() * 2);
        for (index, digit) in digits.char_indices() {
            if index != 0 && index % Self::GROUP_SIZE == leading {
                grouped.push_str(self.group_separator);
            }
            grouped.push(digit);
        }
        grouped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    const DOT_AND_COMMA: NumberFormat = NumberFormat {
        group_separator: ",",
        decimal_separator: ".",
        minimum_grouping_digits: 1,
    };
    const SPACE_AND_COMMA: NumberFormat = NumberFormat {
        group_separator: " ",
        decimal_separator: ",",
        minimum_grouping_digits: 1,
    };
    const GROUPING_FROM_FIVE_DIGITS: NumberFormat = NumberFormat {
        group_separator: ".",
        decimal_separator: ",",
        minimum_grouping_digits: 2,
    };

    #[rstest]
    #[case(0, "0")]
    #[case(999, "999")]
    #[case(1_000, "1,000")]
    #[case(12_345, "12,345")]
    #[case(123_456, "123,456")]
    #[case(1_234_567, "1,234,567")]
    #[case(u64::MAX, "18,446,744,073,709,551,615")]
    fn should_group_the_integer_digits_in_threes(#[case] majors: u64, #[case] expected: &str) {
        assert_eq!(expected, DOT_AND_COMMA.group(majors));
    }

    #[rstest]
    #[case(999, "999")]
    #[case(1_000, "1000")]
    #[case(9_999, "9999")]
    #[case(10_000, "10.000")]
    #[case(1_234_567, "1.234.567")]
    fn should_leave_short_numbers_whole_when_grouping_starts_at_five_digits(
        #[case] majors: u64,
        #[case] expected: &str,
    ) {
        assert_eq!(expected, GROUPING_FROM_FIVE_DIGITS.group(majors));
    }

    #[rstest]
    #[case(Currency::Eur, 0, "0.00 €")]
    #[case(Currency::Eur, 5, "0.05 €")]
    #[case(Currency::Eur, 123_456_789, "1,234,567.89 €")]
    #[case(Currency::Usd, 150_000, "$1,500.00")]
    #[case(Currency::Jpy, 1_234_567, "¥1,234,567")]
    fn should_group_majors_but_never_minor_units(
        #[case] currency: Currency,
        #[case] amount: u64,
        #[case] expected: &str,
    ) {
        assert_eq!(
            expected,
            Price::new(amount.into(), currency).format(DOT_AND_COMMA)
        );
    }

    #[test]
    fn should_write_the_separators_of_the_number_format_around_the_currency_symbol() {
        let eur = Price::new(123_456_789_u64.into(), Currency::Eur);
        let usd = Price::new(123_456_789_u64.into(), Currency::Usd);

        assert_eq!("1 234 567,89 €", eur.format(SPACE_AND_COMMA));
        assert_eq!("$1 234 567,89", usd.format(SPACE_AND_COMMA));
        assert_eq!("1.234.567,89 €", eur.format(GROUPING_FROM_FIVE_DIGITS));
        assert_eq!(
            "1234,50 €",
            Price::new(123_450_u64.into(), Currency::Eur).format(GROUPING_FROM_FIVE_DIGITS)
        );
    }

    #[test]
    fn should_reject_subtraction_below_zero() {
        assert_eq!(
            MonetaryAmount::from(1_u64) - MonetaryAmount::from(2_u64),
            Err(NegativeMonetaryAmountError)
        );
    }
}
