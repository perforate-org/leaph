//! The figures of a number that are no row of its digits: roman ones, `RN`, and those with an
//! exponent, `9.99EEEE`.

use leaph_decimal::Decimal;
use leaph_gql::Value;

use crate::scalar::{ExprEvaluationError, cast_to_decimal};

/// The values that roman numbers are made of, greatest first.
const ROMAN: &[(u32, &str)] = &[
    (1000, "M"),
    (900, "CM"),
    (500, "D"),
    (400, "CD"),
    (100, "C"),
    (90, "XC"),
    (50, "L"),
    (40, "XL"),
    (10, "X"),
    (9, "IX"),
    (5, "V"),
    (4, "IV"),
    (1, "I"),
];

/// How wide a roman number is: `MMMDCCCLXXXVIII`.
const WIDTH: usize = 15;

/// How large the letters of a roman number are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Case {
    Upper,
    Lower,
}

/// A template of such figures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Figures {
    /// `RN`, of letters of one case, and filled to its width.
    Roman(Case),
    /// `FMRN`
    BareRoman(Case),
    /// So many digits after the point, and an exponent.
    Exponent(u32),
}

impl Figures {
    /// `None` of a template of another kind.
    pub(super) fn read(template: &str) -> Option<Self> {
        let bare = super::after(template, "FM");
        let roman = bare.unwrap_or(template);
        let letters = match roman {
            "RN" | "Rn" => Some(Case::Upper),
            "rn" | "rN" => Some(Case::Lower),
            _ => None,
        };
        if let Some(letters) = letters {
            return Some(match bare {
                Some(_) => Self::BareRoman(letters),
                None => Self::Roman(letters),
            });
        }
        let start = template.len().checked_sub(4)?;
        let (digits, exponent) = template.split_at_checked(start)?;
        if !exponent.eq_ignore_ascii_case("EEEE") {
            return None;
        }
        let (whole, places) = digits.split_once(['.', 'D', 'd']).unwrap_or((digits, ""));
        let is_digits = |part: &str| part.bytes().all(|digit| matches!(digit, b'9' | b'0'));
        let is_so = !whole.is_empty() && is_digits(whole) && is_digits(places);
        let places = u32::try_from(places.len()).ok()?;
        (is_so && places < Decimal::DIGITS).then_some(Self::Exponent(places))
    }

    /// `number` in these figures.
    pub(super) fn written(self, number: &Value) -> Result<String, ExprEvaluationError> {
        let number = cast_to_decimal(number)?;
        Ok(match self {
            Self::Roman(letters) => format!("{:>WIDTH$}", roman(number, letters)),
            Self::BareRoman(letters) => roman(number, letters),
            Self::Exponent(places) => {
                with_exponent(number, places).ok_or(ExprEvaluationError::NumericOverflow)?
            }
        })
    }

    /// The number that `text` is in these figures.
    pub(super) fn number(self, text: &str) -> Option<Decimal> {
        match self {
            Self::Roman(_) | Self::BareRoman(_) => {
                let text = text.trim().to_ascii_uppercase();
                let mut rest = text.as_str();
                let mut number = 0_u32;
                for (value, letters) in ROMAN {
                    while let Some(more) = rest.strip_prefix(letters) {
                        (number, rest) = (number.checked_add(*value)?, more);
                    }
                }
                // What is not written as this number is, `IIII`, is none.
                let number = Decimal::from(i64::from(number));
                (roman(number, Case::Upper) == text).then_some(number)
            }
            Self::Exponent(_) => None,
        }
    }
}

/// `number`, rounded, in `letters`: all `#` where it is not from 1 to 3999.
fn roman(number: Decimal, letters: Case) -> String {
    let number = u32::try_from(number.round(0).mantissa()).ok();
    let Some(mut rest) = number.filter(|number| (1..=3999).contains(number)) else {
        return "#".repeat(WIDTH);
    };
    let mut text = String::new();
    for (value, letters) in ROMAN {
        while let Some(less) = rest.checked_sub(*value) {
            text.push_str(letters);
            rest = less;
        }
    }
    match letters {
        Case::Upper => text,
        Case::Lower => text.to_ascii_lowercase(),
    }
}

/// `number` as `1.23e+03`. As in PostgreSQL, one that is rounded up to ten keeps its exponent.
fn with_exponent(number: Decimal, places: u32) -> Option<String> {
    let sign = if number.is_negative() { '-' } else { ' ' };
    let number = number.abs();
    let digits = number.mantissa().checked_ilog10().unwrap_or(0);
    let exponent = i64::from(digits).checked_sub(i64::from(number.scale()))?;
    let first = Decimal::new(number.mantissa(), digits)?.round(places);
    let mark = if exponent < 0 { '-' } else { '+' };
    let exponent = exponent.unsigned_abs();
    Some(format!("{sign}{}e{mark}{exponent:02}", first.shown(places)))
}

#[cfg(test)]
mod tests {
    //! The answers are those of PostgreSQL 18.

    use super::*;

    fn written(number: &str, template: &str) -> Option<String> {
        let number = Value::Decimal(number.parse().expect("a decimal"));
        Figures::read(template)?.written(&number).ok()
    }

    #[test]
    fn a_number_has_an_exponent() {
        for (number, template, text) in [
            ("1234.5", "9.99EEEE", " 1.23e+03"),
            ("1234.5", "9.999eeee", " 1.235e+03"),
            ("1234.5", "9EEEE", " 1e+03"),
            ("1234.5", "9999D9EEEE", " 1.2e+03"),
            ("-7.25", "9.99EEEE", "-7.25e+00"),
            ("0", "9.99EEEE", " 0.00e+00"),
            ("0.5", "0.0EEEE", " 5.0e-01"),
            ("99.995", "9.99EEEE", " 10.00e+01"),
            ("0.00012345", "9.999EEEE", " 1.235e-04"),
            ("1e30", "9.99EEEE", " 1.00e+30"),
        ] {
            assert_eq!(written(number, template).as_deref(), Some(text), "{number}");
        }
        for template in [
            "FM9.99EEEE",
            "S9.9EEEE",
            "9.99EEEEMI",
            "EEEE",
            ".9EEEE",
            "9.9.9EEEE",
        ] {
            assert_eq!(Figures::read(template), None, "{template}");
        }
        let exponent = Figures::read("9.9EEEE").expect("figures");
        assert_eq!(exponent.number("1.5e3"), None);
    }

    #[test]
    fn a_number_is_roman() {
        for (number, template, text) in [
            ("1", "RN", "              I"),
            ("1994", "rn", "        mcmxciv"),
            ("3888", "RN", "MMMDCCCLXXXVIII"),
            ("3999", "FMRN", "MMMCMXCIX"),
            ("444", "fmrn", "cdxliv"),
            ("4.6", "FMRN", "V"),
            ("4000", "FMRN", "###############"),
            ("0.4", "rn", "###############"),
            ("-5", "RN", "###############"),
        ] {
            assert_eq!(written(number, template).as_deref(), Some(text), "{number}");
        }
        let read = |text| Figures::read("RN").and_then(|figures| figures.number(text));
        for (text, number) in [("XIV", 14), (" mcmxciv ", 1994), ("MMXXVI", 2026)] {
            assert_eq!(read(text), Some(Decimal::from(number)), "{text}");
        }
        for text in ["", "IIII", "IC", "IVI", "VX", "abc", "MMMM"] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
