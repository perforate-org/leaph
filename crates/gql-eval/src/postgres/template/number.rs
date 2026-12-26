//! A number as a template has it, `FM999,990.00`.

use leaph_decimal::Decimal;
use leaph_gql::Value;

use crate::postgres::INVALID;
use crate::scalar::{ExprEvaluationError, cast_to_decimal};

/// A part of a template of a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    /// `9`: a digit, or a blank before the first.
    Digit,
    /// `0`: a digit in any case.
    Zero,
    /// `.` or `D`
    Point,
    /// `,` or `G`
    Comma,
    /// `S`: the sign beside the digits.
    Sign,
    /// `MI`: a minus or a blank.
    Minus,
    /// `PL`: a plus or a blank.
    Plus,
    /// `SG`: a minus or a plus.
    Either,
    /// `L`: the sign of a currency, of which there is none.
    Currency,
    /// `TH` or `th`: the ending of a whole number.
    Ending(super::Ending),
    Letter(char),
}

/// How the sign of a number is shown that has no part for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signed {
    /// Before the first digit.
    Before,
    /// By a part of its own.
    Apart,
    /// `PR`: one below zero is between `<` and `>`.
    Angled,
}

/// Whether what fills a number to its width is there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Width {
    Filled,
    Bare,
}

struct Template {
    pieces: Vec<Piece>,
    width: Width,
    signed: Signed,
}

const WORDS: &[(&str, Piece)] = &[
    ("MI", Piece::Minus),
    ("PL", Piece::Plus),
    ("SG", Piece::Either),
    ("S", Piece::Sign),
    ("TH", Piece::Ending(super::Ending::Upper)),
    ("th", Piece::Ending(super::Ending::Lower)),
    ("L", Piece::Currency),
    ("9", Piece::Digit),
    ("0", Piece::Zero),
    (".", Piece::Point),
    ("D", Piece::Point),
    (",", Piece::Comma),
    ("G", Piece::Comma),
];

impl Template {
    /// `None` of one that asks for what is not here: roman numbers, exponents and shifts.
    fn read(spelt: &str) -> Option<Self> {
        let mut template = Self {
            pieces: Vec::new(),
            width: Width::Filled,
            signed: Signed::Before,
        };
        let mut rest = spelt;
        'pieces: while let Some(letter) = rest.chars().next() {
            for unknown in ["RN", "EEEE", "V"] {
                if super::after(rest, unknown).is_some() {
                    return None;
                }
            }
            if let Some(more) = super::after(rest, "FM") {
                (template.width, rest) = (Width::Bare, more);
                continue;
            }
            if let Some(more) = super::after(rest, "PR") {
                (template.signed, rest) = (Signed::Angled, more);
                continue;
            }
            for (word, piece) in WORDS {
                let is_cased = matches!(piece, Piece::Ending(_));
                let more = if is_cased {
                    rest.strip_prefix(word)
                } else {
                    super::after(rest, word)
                };
                if let Some(more) = more {
                    if matches!(piece, Piece::Sign | Piece::Minus | Piece::Either) {
                        template.signed = Signed::Apart;
                    }
                    template.pieces.push(*piece);
                    rest = more;
                    continue 'pieces;
                }
            }
            rest = rest.get(letter.len_utf8()..).unwrap_or_default();
            if letter != '"' {
                template.pieces.push(Piece::Letter(letter));
                continue;
            }
            let (quoted, more) = rest.split_once('"').unwrap_or((rest, ""));
            template.pieces.extend(quoted.chars().map(Piece::Letter));
            rest = more;
        }
        let points = template
            .pieces
            .iter()
            .filter(|piece| **piece == Piece::Point);
        (points.count() <= 1).then_some(template)
    }
}

const fn is_digit(piece: Piece) -> bool {
    matches!(piece, Piece::Digit | Piece::Zero)
}

/// `number` as `template` has it. One with more digits before the point than that is all `#`.
pub(in crate::postgres) fn written(
    number: &Value,
    template: &str,
) -> Result<String, ExprEvaluationError> {
    let template = Template::read(template).ok_or(INVALID)?;
    if !number.is_numeric() {
        return Err(INVALID);
    }
    let point = template
        .pieces
        .iter()
        .position(|piece| *piece == Piece::Point);
    let (before, behind) = template
        .pieces
        .split_at(point.unwrap_or(template.pieces.len()));
    let places = behind.iter().filter(|piece| is_digit(**piece)).count();
    let places = u32::try_from(places)
        .unwrap_or(u32::MAX)
        .min(Decimal::DIGITS);
    let number = cast_to_decimal(number)?.round(places);
    let shown = number.abs().shown(places).to_string();
    let (whole, fraction) = shown.split_once('.').unwrap_or((&shown, ""));
    let whole = if whole == "0" { "" } else { whole };
    let room = before.iter().filter(|piece| is_digit(**piece)).count();
    let row = Row {
        template: &template,
        side: if number.is_negative() {
            Side::Below
        } else {
            Side::Above
        },
        fit: if whole.len() > room {
            Fit::TooLong
        } else {
            Fit::Within
        },
        whole,
        fraction,
        room,
        // The digits from the first that is asked for in any case are there.
        zeros: before
            .iter()
            .filter(|piece| is_digit(**piece))
            .position(|piece| *piece == Piece::Zero)
            .map_or(0, |place| room - place),
    };
    Ok(row.written(before, behind))
}

/// Which side of zero a number is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Below,
    Above,
}

/// Whether there is room for the digits before the point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Within,
    TooLong,
}

/// A number to be written.
struct Row<'a> {
    template: &'a Template,
    side: Side,
    fit: Fit,
    whole: &'a str,
    fraction: &'a str,
    /// How many digits there may be before the point.
    room: usize,
    /// How many digits there are at least.
    zeros: usize,
}

impl Row<'_> {
    fn is_bare(&self) -> bool {
        self.template.width == Width::Bare
    }

    /// What goes right before the first digit of a number whose template begins with `before`.
    fn sign(&self, before: &[Piece]) -> &'static str {
        let mut first = before.iter().take_while(|piece| !is_digit(**piece));
        match (self.template.signed, self.side) {
            (Signed::Angled, Side::Below) => "<",
            (Signed::Apart, side) => match side {
                _ if !first.any(|piece| *piece == Piece::Sign) => "",
                Side::Below => "-",
                Side::Above => "+",
            },
            (Signed::Before, Side::Below) => "-",
            _ if self.is_bare() => "",
            _ => " ",
        }
    }

    fn written(&self, before: &[Piece], behind: &[Piece]) -> String {
        let has_places = behind.iter().any(|piece| is_digit(*piece));
        // The sign goes with the first digit, or else with the point.
        let mut sign = Some(self.sign(before));
        let mut digits = self.whole.chars();
        let mut left = self.room;
        let mut text = String::new();
        for piece in before {
            if !is_digit(*piece) {
                match piece {
                    Piece::Sign if sign.is_some() => {}
                    Piece::Comma if sign.is_none() => text.push(','),
                    Piece::Comma if self.is_bare() => {}
                    Piece::Comma => text.push(' '),
                    piece => self.mark(*piece, &mut text),
                }
                continue;
            }
            let is_there = self.fit == Fit::TooLong || left <= self.whole.len();
            if is_there || left <= self.zeros || (left == 1 && !has_places) {
                text.push_str(sign.take().unwrap_or_default());
                let digit = if is_there { digits.next() } else { None };
                text.push(match self.fit {
                    Fit::Within => digit.unwrap_or('0'),
                    Fit::TooLong => '#',
                });
            } else if !self.is_bare() {
                text.push(' ');
            }
            left -= 1;
        }
        text.push_str(sign.take().unwrap_or_default());
        // As in PostgreSQL, a point that no digit follows ends a number that there is room for.
        if behind.is_empty() || has_places || self.fit == Fit::TooLong {
            self.behind(behind, &mut text);
            match (self.template.signed, self.side) {
                (Signed::Angled, Side::Below) => text.push('>'),
                (Signed::Angled, Side::Above) if !self.is_bare() => text.push(' '),
                _ => {}
            }
        }
        text
    }

    /// Adds the point and what is behind it.
    fn behind(&self, behind: &[Piece], text: &mut String) {
        let digits = behind.iter().filter(|piece| is_digit(**piece));
        let kept = if self.is_bare() && self.fit == Fit::Within {
            // Zeros at the end are there only where the template asks for them.
            let asked = (1..)
                .zip(digits)
                .filter(|(_, piece)| **piece == Piece::Zero)
                .map(|(count, _)| count);
            let said = self.fraction.trim_end_matches('0').len();
            said.max(asked.max().unwrap_or(0))
        } else {
            digits.count()
        };
        let mut shown = self.fraction.chars().take(kept);
        for piece in behind {
            match piece {
                Piece::Point => {
                    if self.whole.is_empty() && self.zeros == 0 && kept == 0 {
                        text.push('0');
                    }
                    text.push('.');
                }
                Piece::Digit | Piece::Zero => {
                    text.extend(shown.next().map(|digit| match self.fit {
                        Fit::Within => digit,
                        Fit::TooLong => '#',
                    }));
                }
                Piece::Comma => text.push(','),
                piece => self.mark(*piece, text),
            }
        }
    }

    /// Adds what `piece`, which is no digit, says.
    fn mark(&self, piece: Piece, text: &mut String) {
        match (piece, self.side) {
            (Piece::Sign | Piece::Either | Piece::Minus, Side::Below) => text.push('-'),
            (Piece::Sign | Piece::Either | Piece::Plus, Side::Above) => text.push('+'),
            (Piece::Minus | Piece::Plus, _) if self.is_bare() => {}
            (Piece::Minus | Piece::Plus | Piece::Currency, _) => text.push(' '),
            (Piece::Ending(ending), Side::Above)
                if self.fraction.is_empty() && self.fit == Fit::Within =>
            {
                text.push_str(&super::ended(self.whole, ending));
            }
            (Piece::Letter(letter), _) => text.push(letter),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    //! The answers are those of PostgreSQL 16.

    use leaph_decimal::Decimal;
    use leaph_gql::Value;

    use super::written;

    #[test]
    fn a_number_is_as_its_template_has_it() {
        for (number, template, made) in [
            ("123.456", "000.th", " 123"),
            ("0.5", "MI0.990", " 0.500"),
            ("12", "FM999.00", "12.00"),
            ("1234.5", "FM000.90\"x\"", "###.##x"),
            ("0.001", "FM9,999.99th", "0."),
            ("-0.5", "MIFM9,999.00", "-.50"),
            ("1234.5", "PLFM9999999.990", "+1234.500"),
            ("1234.5", "FM9990D99PR", "1234.5"),
            ("10.10", "9,999D99S", "   10.10+"),
            ("-12", "999.09 %", " -12.00 %"),
            ("-1234.5", "FM999,990.990PR", "<1,234.500>"),
            ("0.5", "FM99G999.99\"x\"", ".5x"),
            ("1234.5", "MIFM99G999.90", "1,234.50"),
            ("-0.5", "MI000.99", "-000.50"),
            ("-123.456", "S9990.9", " -123.5"),
            ("3", "$999,990.9", "$       3.0"),
            ("-12", "S0D99", "-#.##"),
            ("12345678", "PL990.99", "+ ###.##"),
            ("123.456", "SG9,999.99", "+  123.46"),
            ("2", "999.09 %", "   2.00 %"),
            ("0.001", "FM0S", "0+"),
            ("-0.5", "PL999.90", "    -.50"),
            ("-123.456", "S9,999", "  -123"),
            ("11", "9PR", " # "),
            ("-0.004", "MI9,999,999D99", "          .00"),
            ("-0.5", "9990.9PR", "   <0.5>"),
            ("12", "L000", "  012"),
            ("-0.5", "FM9999999.th", "-1"),
            ("3", "0D99PR", " 3.00 "),
            ("12", "9,999D99\"x\"", "    12.00x"),
            ("-1", "99G999.", "     -1"),
            ("1234.5", "FM990.990MI", "###.###"),
            ("0.001", "PL0999.9", "+ 0000.0"),
            ("12345678", "9,999,999MI", "#,###,### "),
            ("999.999", "999.9th", " ###.#"),
            ("10.10", "9. %", " #. %"),
            ("1234.5", "SGFM9990.09", "+1234.5"),
            ("12345678", "LFM0999.99", " ####.##"),
            ("-123.456", "999,990.99th", "    -123.46"),
            ("1", "$FM999,990.90", "$1.00"),
            ("12345678", "0.9S", "#.#+"),
            ("21", "$FM9.990", "$#.###"),
            ("-0.5", "99G999\"x\"", "     -1x"),
            ("-123.456", "L0D99", " -#.##"),
            ("21", "PLFM9", "+#"),
            ("-1234.5", "FM999,990.99S", "1,234.5-"),
            ("-1234.5", "SG9990.00", "-1234.50"),
            ("999.999", "FM990.00PR", "###.##"),
            ("-1", "$000.990", "$-001.000"),
            ("0.5", "FM99G999.09 %", ".5 %"),
            ("-12", "0PR", "<#>"),
            ("-12", "FM99G999.99", "-12."),
            ("-0.5", "LFM9999999.00", " -.50"),
            ("12345678", "99G999D99", " ##,###.##"),
            ("-0.004", "PLFM000.09", "+000.0"),
            ("11", "$9", "$ #"),
            ("-123.456", "FM9990.90\"x\"", "-123.46x"),
            ("12345678", "FM000.S", "###.+"),
            ("-1234.5", "FM999S", "###-"),
            ("100", "FM0.990th", "#.###"),
            ("12345678", "SGFM990.90", "+###.##"),
            ("12345678", "FM0D99", "#.##"),
            ("12345678", "FM9,999.00S", "#,###.##+"),
            ("-0.004", "SGFM9999.9", "+0."),
            ("-12", "$FM0.", "$-#."),
            ("-12", "MI9.09", "-#.##"),
            ("-1234.5", "PL0.990", " -#.###"),
            ("-0.5", "LFM99G999D99", " -.5"),
            ("-1", "$FM999.90", "$-1.00"),
            ("-1234.5", "FM000th", "-###"),
            ("1234.5", "SG999.990", "+###.###"),
            ("-1234.5", "LFM999.990", " -###.###"),
            ("12345678", "990.00\"x\"", " ###.##x"),
            ("-123.456", "9.00 %", "-#.## %"),
            ("-1234.5", "FM0D99S", "#.##-"),
            ("-123.456", "9.09th", "-#.##"),
            ("-1234.5", "MIFM000.", "-###."),
            ("-0.5", "FM999,990.90 %", "-0.50 %"),
            ("-1234.5", "SGFM999", "-###"),
        ] {
            let number = Value::Decimal(number.parse::<Decimal>().expect("a number"));
            let found = written(&number, template);
            assert_eq!(found.as_deref(), Ok(made), "{number:?} as {template}");
        }
    }

    #[test]
    fn a_template_that_is_not_known_is_refused() {
        for template in ["RN", "9.99EEEE", "99V9", "9.9.9"] {
            assert!(written(&Value::Int64(1), template).is_err(), "{template}");
        }
        assert!(written(&Value::Bool(true), "9").is_err());
    }
}
