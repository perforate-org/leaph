//! A number as a template has it, `FM999,990.00`.

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::type_check::types::decimal_vt;

use super::figures::Figures;
use crate::postgres::INVALID;
use crate::scalar::{ExprEvaluationError, cast_to_decimal};
use crate::wrong::{Misspelt, Undefined};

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
    /// How many digits there are behind a `V`: the number is so many times ten as great.
    shift: Option<u32>,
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
    /// `None` of one that asks for [other figures](Figures).
    fn read(spelt: &str) -> Option<Self> {
        let mut template = Self {
            pieces: Vec::new(),
            width: Width::Filled,
            signed: Signed::Before,
            shift: None,
        };
        let mut rest = spelt;
        'pieces: while let Some(letter) = rest.chars().next() {
            if ["RN", "EEEE"]
                .iter()
                .any(|figures| super::after(rest, figures).is_some())
            {
                return None;
            }
            if let Some(more) = super::after(rest, "V") {
                (template.shift, rest) = (Some(0), more);
                continue;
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
                    if is_digit(*piece)
                        && let Some(shift) = &mut template.shift
                    {
                        *shift = shift.checked_add(1)?;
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
        let most = usize::from(template.shift.is_none());
        (points.count() <= most).then_some(template)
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
    if !number.is_numeric() {
        return Err(INVALID);
    }
    if let Some(figures) = Figures::read(template) {
        return figures.written(number);
    }
    let template = Template::read(template).ok_or(INVALID)?;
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
    let mut number = cast_to_decimal(number)?;
    if let Some(shift) = template.shift.filter(|shift| *shift > 0) {
        let greater = format!("{number}e{shift}").parse();
        number = greater.map_err(|_| ExprEvaluationError::NumericOverflow)?;
    }
    let number = number.round(places);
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

/// The number that `text` has where `template` has its parts. As in PostgreSQL, a letter that is
/// none of a number is passed over in the place of a digit.
///
/// One with more digits before the point than the template has there is
/// [`ExprEvaluationError::NumericOverflow`].
pub(in crate::postgres) fn read(
    text: &str,
    template: &str,
) -> Result<Decimal, ExprEvaluationError> {
    if let Some(figures) = Figures::read(template) {
        let number = figures.number(text);
        return number.ok_or_else(|| Undefined::RomanNumeral.error());
    }
    let template = Template::read(template).ok_or(INVALID)?;
    let count = |pieces: &[Piece]| pieces.iter().filter(|piece| is_digit(**piece)).count();
    let mut halves = template.pieces.split(|piece| *piece == Piece::Point);
    let room = halves.next().map_or(0, count);
    let mut reading = Reading {
        rest: text,
        signed: template.signed,
        side: None,
        digits: String::new(),
        point: if template.pieces.contains(&Piece::Point) {
            Point::Awaited
        } else {
            Point::Never
        },
        places: halves.next().map_or(0, count),
    };
    for piece in &template.pieces {
        reading.take(*piece);
    }
    let digits = reading.digits.trim_end_matches('.');
    let number: Decimal = digits.parse().map_err(|_| {
        // PostgreSQL has the place of a sign before the digits.
        let found = match reading.side {
            Some(Side::Below) => "-",
            _ => " ",
        };
        ExprEvaluationError::Misspelt(Box::new(Misspelt::malformed(
            found.to_owned(),
            &decimal_vt(None),
        )))
    })?;
    let whole = digits.split('.').next().unwrap_or_default();
    if whole.trim_start_matches('0').len() > room {
        return Err(ExprEvaluationError::NumericOverflow);
    }
    let less = template.shift.map(|shift| format!("{number}e-{shift}"));
    let number = less.map_or(Ok(number), |less| less.parse().map_err(|_| INVALID))?;
    Ok(match reading.side {
        Some(Side::Below) => -number,
        _ => number,
    })
}

/// Whether the point of a number has been read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Point {
    /// Its template has none.
    Never,
    Awaited,
    /// With so many digits behind it.
    Read(usize),
}

/// A number that is being read.
struct Reading<'a> {
    rest: &'a str,
    signed: Signed,
    side: Option<Side>,
    /// Its digits and its point.
    digits: String,
    point: Point,
    /// How many digits there may be behind the point.
    places: usize,
}

impl Reading<'_> {
    fn next(&self) -> Option<char> {
        self.rest.chars().next()
    }

    fn pass(&mut self) {
        let mut rest = self.rest.chars();
        rest.next();
        self.rest = rest.as_str();
    }

    /// Reads what `piece` stands for.
    fn take(&mut self, piece: Piece) {
        match piece {
            Piece::Digit | Piece::Zero | Piece::Point => self.digit(),
            Piece::Comma => {
                if self.next() == Some(',') {
                    self.pass();
                }
            }
            Piece::Sign => {
                self.sign();
            }
            Piece::Either | Piece::Minus | Piece::Plus => {
                if !self.sign() {
                    self.letter();
                }
            }
            Piece::Currency => self.letter(),
            Piece::Letter(_) => self.pass(),
            Piece::Ending(_) => {
                self.letter();
                self.letter();
            }
        }
    }

    /// Passes over a letter that a number has none of.
    fn letter(&mut self) {
        let is_other = |letter: char| !letter.is_ascii_digit() && !".,+-".contains(letter);
        if self.next().is_some_and(is_other) {
            self.pass();
        }
    }

    /// Reads a sign, if one comes next and there was none.
    fn sign(&mut self) -> bool {
        let side = match self.next() {
            Some('-') => Side::Below,
            Some('+') => Side::Above,
            Some('<') if self.signed == Signed::Angled => Side::Below,
            _ => return false,
        };
        if self.side.is_some() {
            return false;
        }
        self.side = Some(side);
        self.pass();
        true
    }

    fn digit(&mut self) {
        if self.next() == Some(' ') {
            self.pass();
        }
        if self.point == Point::Read(self.places) {
            return;
        }
        if matches!(self.digits.as_str(), "" | ".") {
            self.sign();
        }
        let Some(letter) = self.next() else {
            return;
        };
        self.pass();
        if letter == '.' && self.point == Point::Awaited {
            self.digits.push(letter);
            self.point = Point::Read(0);
        }
        if !letter.is_ascii_digit() {
            return;
        }
        self.digits.push(letter);
        if let Point::Read(count) = self.point {
            self.point = Point::Read(count.saturating_add(1));
        }
        // One right behind a digit counts where the template has a sign.
        if self.signed == Signed::Apart {
            self.sign();
        }
    }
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

    use super::{INVALID, read, written};
    use crate::scalar::ExprEvaluationError;

    fn exact(spelt: &str) -> Decimal {
        spelt.parse().expect("a decimal")
    }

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
    fn a_number_is_so_many_times_ten() {
        for (number, template, text) in [
            ("12", "99V999", " 12000"),
            ("12.45", "99V9", " 125"),
            ("12.45", "999V", "  12"),
            ("12.456", "FM99V99", "1246"),
            ("-3.5", "S99V9", " -35"),
            ("0", "99V999", "     0"),
        ] {
            let found = written(&Value::Decimal(exact(number)), template);
            assert_eq!(found.as_deref(), Ok(text), "{number} {template}");
        }
        assert_eq!(read("1234", "99V99"), Ok(exact("12.34")));
        assert_eq!(read("XIV", "RN"), Ok(exact("14")));
        assert_eq!(written(&Value::Int64(14), "fmrn").as_deref(), Ok("xiv"));
    }

    #[test]
    fn a_template_that_is_not_known_is_refused() {
        for template in ["RN9", "S9.99EEEE", "99V9.9", "9.9.9"] {
            assert!(written(&Value::Int64(1), template).is_err(), "{template}");
        }
        assert!(written(&Value::Bool(true), "9").is_err());
    }

    #[test]
    fn a_number_is_read_as_its_template_has_it() {
        for (text, template, number) in [
            ("12,454.8-", "99G999D9S", "-12454.8"),
            ("1234.5", "9999.9", "1234.5"),
            ("$1,234.50", "L9,999.99", "1234.50"),
            ("$1,234.50", "$9,999.99", "1234.50"),
            ("1.5", "999", "15"),
            ("-34,338,492", "99G999G999", "-34338492"),
            ("-34338492", "99G999G999", "-34338492"),
            ("<564646.654564>", "999999.999999PR", "-564646.654564"),
            ("0.00001-", "9.999999S", "-0.00001"),
            ("5.01-", "FM9.999999S", "-5.01"),
            ("5.01-", "FM9.999999MI", "-5.01"),
            ("5 4 4 4 4 8 . 7 8", "9 9 9 9 9 9 . 9 9", "544448.78"),
            (".01", "FM9.99", "0.01"),
            (".0", "99999999.99999999", "0.0"),
            ("0", "99.99", "0"),
            (".-01", "S99.99", "-0.01"),
            (".01-", "99.99S", "-0.01"),
            (" . 0 1-", " 9 9 . 9 9 S", "-0.01"),
            ("34,50", "999,99", "3450"),
            ("123,000", "999G", "123"),
            ("123456", "999G999", "123456"),
            ("$1234.56", "L9,999.99", "1234.56"),
            ("$1234.56", "L99,999.99", "1234.56"),
            ("$1,234.56", "L99,999.99", "1234.56"),
            ("1234.56", "L99,999.99", "1234.56"),
            ("1,234.56", "L99,999.99", "1234.56"),
            ("42nd", "99th", "42"),
            ("  12 ", "999", "12"),
            ("12a4", "9999", "124"),
            ("12", "0000", "12"),
            ("12345", "999", "123"),
            ("+12", "S99", "12"),
            ("-12", "S99", "-12"),
            ("12-", "99MI", "-12"),
            ("-12", "MI99", "-12"),
            ("+12", "SG99", "12"),
            ("12+", "99PL", "12"),
            ("1 234", "9 999", "1234"),
            ("1e3", "999", "13"),
            ("- 12", "999", "-12"),
            ("--12", "9999", "-12"),
            ("12.345", "99.9", "12.3"),
            ("(12)", "(99)", "12"),
            ("12%", "99%", "12"),
            ("12%", "999", "12"),
            ("x12", "\"x\"99", "12"),
            ("12", "99.99", "12"),
            ("12.", "99.99", "12"),
            ("1,2,3", "999", "12"),
            ("-0.5", "9.9", "-0.5"),
            ("-.5", "9.9", "-0.5"),
            ("12 34", "9999", "1234"),
            ("7", "9", "7"),
            ("<7>", "9PR", "-7"),
            ("7", "9PR", "7"),
            (
                "1234567890123456789012",
                "9999999999999999999999",
                "1234567890123456789012",
            ),
            ("12.5", "99D9", "12.5"),
            ("-12.5", "99D9MI", "-12.5"),
            ("12.5", "FM99D9", "12.5"),
            ("5", "MI9", "5"),
            ("+5", "9", "5"),
            ("12", "9,9", "12"),
            ("1,2", "9,9", "12"),
            ("1.2", "9,9", "1"),
            ("ab12", "9999", "12"),
            ("0.5", ".99", "0.5"),
            ("12-", "99", "12"),
            ("12-", "99S", "-12"),
            ("12-", "9 9S", "1"),
            ("123", "9 9", "13"),
            (".01-", ".9 9S", "0.0"),
            ("$34532", "MI99", "34"),
        ] {
            let found = read(text, template);
            assert_eq!(found, Ok(exact(number)), "{text} {template}");
        }
        for (text, template, said) in [
            ("abc", "999", " "),
            ("", "999", " "),
            ("USD12", "L99", " "),
            ("-", "9", "-"),
        ] {
            let said = format!("invalid input syntax for type numeric: \"{said}\"");
            assert_eq!(crate::wrong::said(read(text, template)), said, "{text}");
        }
        assert_eq!(
            crate::wrong::said(read("12", "RN")),
            "invalid Roman numeral"
        );
        assert_eq!(read("1.2.3", "9.9.9"), Err(INVALID));
    }

    #[test]
    fn a_number_has_no_more_digits_than_its_template() {
        for (text, template) in [("12", ".99"), ("12", "9D9"), ("12", "9D")] {
            let found = read(text, template);
            let far = Err(ExprEvaluationError::NumericOverflow);
            assert_eq!(found, far, "{text} {template}");
        }
    }
}
