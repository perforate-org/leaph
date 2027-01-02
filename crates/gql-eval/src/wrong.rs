//! What is wrong with the operands of an operator, a function or a cast, in the words of
//! PostgreSQL.

use std::fmt;

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::spelling::{Kind, read};

use crate::scalar::ExprEvaluationError;

/// An operator that there is none of for operands of these kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Operation {
    sign: &'static str,
    left: Option<Kind>,
    right: Kind,
}

impl Operation {
    /// The one that is written as `sign` between what is of the kind `left` and of `right`.
    pub(crate) const fn between(left: Kind, sign: &'static str, right: Kind) -> Self {
        Self {
            sign,
            left: Some(left),
            right,
        }
    }

    /// The one that is written as `sign` before what is of the kind `right`.
    pub(crate) const fn before(sign: &'static str, right: Kind) -> Self {
        Self {
            sign,
            left: None,
            right,
        }
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("operator does not exist: ")?;
        if let Some(left) = self.left {
            write!(f, "{left} ")?;
        }
        write!(f, "{} {}", self.sign, self.right)
    }
}

/// What a function of a host says itself is wrong: `RAISE EXCEPTION`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raised {
    state: String,
    message: String,
    detail: Option<String>,
    hint: Option<String>,
}

impl Raised {
    /// What the state, the message, the detail and the hint say, each of which is a text. All but
    /// the state may be NULL.
    pub(crate) fn of([state, message, detail, hint]: [&Value; 4]) -> Option<Self> {
        let text = |value: &Value| {
            if let Value::Text(text) = value {
                Some(Some(text.clone()))
            } else {
                matches!(value, Value::Null).then_some(None)
            }
        };
        Some(Self {
            state: text(state)??,
            message: text(message)?.unwrap_or_default(),
            detail: text(detail)?,
            hint: text(hint)?,
        })
    }

    /// Five letters that tell a client what kind of error it is, as PostgreSQL has them.
    #[must_use]
    pub fn state(&self) -> &str {
        &self.state
    }

    /// What there is to say beside the message.
    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// What may be done about it.
    #[must_use]
    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }
}

impl fmt::Display for Raised {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// A text that says no value of the type that it is read as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Misspelt {
    text: String,
    kind: Option<Kind>,
    how: Misreading,
}

/// How a text says no value of a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum Misreading {
    /// It is not written as one.
    Malformed,
    /// It is not written as a date, a time or an interval.
    MalformedTime,
    /// It is not written as what is searched, or as what is searched for.
    MalformedSearch,
    /// It is written as a number that the type has no room for.
    TooGreat,
    /// It is written as a date or a time that there is none of, such as a day of a thirteenth
    /// month.
    NoSuchTime,
    /// It is written as an interval that is too long.
    TooLong,
}

impl Misspelt {
    /// `text`, which is no `target` since it is not written as one.
    pub(crate) fn malformed(text: String, target: &ValueType) -> Self {
        let kind = Kind::declared(target);
        let is_time = kind.is_some_and(Kind::is_time);
        let how = if is_time && read_otherwise(&text, target) {
            Misreading::NoSuchTime
        } else if *target == ValueType::Duration && without_digits(&text, target) {
            Misreading::TooLong
        } else if is_time || *target == ValueType::Duration {
            Misreading::MalformedTime
        } else if matches!(target, ValueType::TsVector | ValueType::TsQuery) {
            Misreading::MalformedSearch
        } else {
            Misreading::Malformed
        };
        Self { text, kind, how }
    }

    /// A text that stands for no bytes.
    pub(crate) fn no_bytes() -> Self {
        Self::malformed(String::new(), &ValueType::Bytes { max_length: None })
    }

    /// `text`, which is no `target` since that has no room for it.
    pub(crate) fn beyond(text: String, target: &ValueType) -> Self {
        let kind = Kind::declared(target);
        let is_whole = |text: &str| {
            let is_digit = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '_');
            text.trim().chars().all(is_digit)
        };
        let in_digits = read(&text, target);
        // The fraction of one that is to be whole is no matter of its size.
        let is_whole =
            matches!(&in_digits, Some(Value::Text(digits)) if is_whole(digits)) || is_whole(&text);
        let how = match kind {
            Some(kind) if kind.is_integer() && !is_whole => Misreading::Malformed,
            Some(kind) if kind.is_time() => Misreading::NoSuchTime,
            _ if *target == ValueType::Duration => Misreading::TooLong,
            _ => Misreading::TooGreat,
        };
        Self { text, kind, how }
    }

    /// How it says none.
    #[must_use]
    pub const fn how(&self) -> Misreading {
        self.how
    }

    /// What there is to say of that beside, as PostgreSQL says it, if anything.
    #[must_use]
    pub fn more(&self) -> Option<Beside> {
        if self.kind.is_some_and(Kind::is_array) {
            return ill_formed(&self.text);
        }
        (self.how == Misreading::NoSuchTime && is_out_of_order(&self.text)).then_some(Beside::Order)
    }
}

/// What there is to say beside that a text stands for no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Beside {
    /// An array begins otherwise.
    Start,
    /// An array ends before its end.
    End,
    /// An array goes on after its end.
    Junk,
    /// The day and the month may be meant the other way around.
    Order,
}

impl fmt::Display for Beside {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "Array value must start with \"{\" or dimension information.",
            Self::End => "Unexpected end of input.",
            Self::Junk => "Junk after closing right brace.",
            Self::Order => "Perhaps you need a different \"DateStyle\" setting.",
        })
    }
}

/// What is wrong with the braces of `text`, which is no array.
fn ill_formed(text: &str) -> Option<Beside> {
    let text = text.trim_start();
    if text.starts_with('[') {
        return None;
    }
    let Some(inner) = text.strip_prefix('{') else {
        return Some(Beside::Start);
    };
    let (mut open, mut is_quoted, mut is_escaped) = (1_usize, false, false);
    for (place, letter) in inner.char_indices() {
        match letter {
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            '"' => is_quoted = !is_quoted,
            '{' if !is_quoted => open = open.saturating_add(1),
            '}' if !is_quoted => open = open.saturating_sub(1),
            _ => {}
        }
        if open == 0 {
            let after = inner.get(place..)?.strip_prefix('}')?;
            return (!after.trim().is_empty()).then_some(Beside::Junk);
        }
    }
    Some(Beside::End)
}

/// Whether the date that `text` begins with has a month or a day that no year has.
fn is_out_of_order(text: &str) -> bool {
    let date = text.split_whitespace().next().unwrap_or_default();
    let date = date.split_once('T').map_or(date, |(date, _)| date);
    let parts: Vec<&str> = date.split('-').collect();
    let [_, month, day] = parts.as_slice() else {
        return false;
    };
    let is_beyond = |part: &str, most: u32| {
        part.parse::<u32>()
            .is_ok_and(|part| part == 0 || part > most)
    };
    is_beyond(month, 12) || is_beyond(day, 31)
}

/// Whether `text` says a date or a time as a `target` once each number of two digits in it is 1.
fn read_otherwise(text: &str, target: &ValueType) -> bool {
    let mut other = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let length = if digits == 0 {
            first.len_utf8()
        } else {
            digits
        };
        let (part, after) = rest.split_at_checked(length).unwrap_or((rest, ""));
        other.push_str(if digits == 2 { "01" } else { part });
        rest = after;
    }
    other != text && crate::cast::is_read(&other, target)
}

/// Whether `text` says an interval as a `target` once every number in it is 1.
fn without_digits(text: &str, target: &ValueType) -> bool {
    let mut other = String::with_capacity(text.len());
    for letter in text.chars() {
        if !letter.is_ascii_digit() {
            other.push(letter);
        } else if !other.ends_with('1') {
            other.push('1');
        }
    }
    other != text && read(&other, target).is_some()
}

impl fmt::Display for Misspelt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { text, kind, how } = self;
        let Some(kind) = kind else {
            return write!(f, "invalid input syntax: \"{text}\"");
        };
        let name = kind.plain_name();
        match how {
            Misreading::NoSuchTime => {
                write!(f, "date/time field value out of range: \"{text}\"")
            }
            Misreading::MalformedSearch => write!(f, "syntax error in {name}: \"{text}\""),
            Misreading::TooLong => write!(f, "interval field value out of range: \"{text}\""),
            Misreading::TooGreat if kind.is_integer() => {
                write!(f, "value \"{text}\" is out of range for type {name}")
            }
            Misreading::TooGreat if name == "numeric" => f.write_str(BEYOND_NUMERIC),
            Misreading::TooGreat => write!(f, "\"{text}\" is out of range for type {name}"),
            _ if kind.is_array() => write!(f, "malformed array literal: \"{text}\""),
            // These are as long as they please, and PostgreSQL does not repeat them.
            _ if matches!(name, "json" | "bytea") => {
                write!(f, "invalid input syntax for type {name}")
            }
            Misreading::Malformed | Misreading::MalformedTime => {
                write!(f, "invalid input syntax for type {name}: \"{text}\"")
            }
        }
    }
}

const BEYOND_NUMERIC: &str = "value overflows numeric format";

/// What a value that is not of the kind `of` lacks the room for in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beyond {
    of: Kind,
}

impl Beyond {
    /// That of a value of the kind `of`.
    pub(crate) const fn of(of: Kind) -> Self {
        Self { of }
    }

    /// That of an exact number.
    pub(crate) fn numeric() -> Self {
        Self::of(Kind::of(&Value::Decimal(Decimal::ZERO)))
    }

    /// Whether it is a date, a time or an interval.
    #[must_use]
    pub fn is_time(&self) -> bool {
        self.of.is_time() || self.of.plain_name() == "interval"
    }
}

impl fmt::Display for Beyond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.of.plain_name();
        match name {
            "numeric" => f.write_str(BEYOND_NUMERIC),
            "real" | "double precision" => f.write_str("value out of range: overflow"),
            "timestamp with time zone" => f.write_str("timestamp out of range"),
            "oid" => f.write_str("OID out of range"),
            name => write!(f, "{name} out of range"),
        }
    }
}

/// An operand that is of the kind which a function takes, and that it makes nothing of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum Undefined {
    /// The square root of a number below zero.
    NegativeRoot,
    /// The logarithm of zero.
    LogarithmOfZero,
    /// The logarithm of a number below zero.
    LogarithmOfNegative,
    /// A number below zero to the power of one that is not whole.
    ComplexPower,
    /// Zero to the power of a number below it.
    ZeroToNegative,
    /// The factorial of a number below zero.
    NegativeFactorial,
    /// What is no sine, cosine or tangent.
    OutsideDomain,
    /// Buckets between two bounds that are one.
    EqualBounds,
    /// Buckets between bounds of which one is infinite.
    InfiniteBounds,
    /// A bucket of what is no number, or between what is none.
    NoNumber,
    /// Less than one bucket.
    NoBuckets,
    /// A part of a text that is shorter than nothing.
    NegativeLength,
    /// More than one letter to take the next one as it is.
    EscapeString,
    /// The part of a text before the first.
    PartZero,
    /// The letter of a number below zero.
    NegativeLetter,
    /// The letter of zero.
    NullLetter,
    /// A template that wants more values than there are.
    TooFewArguments,
    /// A length of an array that is NULL.
    NullLength,
    /// An odd number of hexadecimal digits as bytes.
    HalfByte,
    /// Letters in base 64 that are no bytes.
    BrokenBase64,
    /// What is no number in Roman numerals.
    RomanNumeral,
    /// A place of an array that is to be changed and is NULL.
    NullPlace,
    /// One place of an array of arrays, that is to be changed.
    TooFewPlaces,
    /// The places from one to another that comes before it.
    ReversedPlaces,
    /// Those up to the last of an array that has none.
    OpenPlaces,
    /// More places than there are values for them.
    TooFewValues,
    /// An array that would begin at another place than 1.
    FirstPlace,
}

impl Undefined {
    /// That it is so, as why there is no value.
    pub(crate) const fn error(self) -> ExprEvaluationError {
        ExprEvaluationError::Undefined(self)
    }
}

impl fmt::Display for Undefined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NegativeRoot => "cannot take square root of a negative number",
            Self::LogarithmOfZero => "cannot take logarithm of zero",
            Self::LogarithmOfNegative => "cannot take logarithm of a negative number",
            Self::ComplexPower => {
                "a negative number raised to a non-integer power yields a complex result"
            }
            Self::ZeroToNegative => "zero raised to a negative power is undefined",
            Self::NegativeFactorial => "factorial of a negative number is undefined",
            Self::OutsideDomain => "input is out of range",
            Self::EqualBounds => "lower bound cannot equal upper bound",
            Self::InfiniteBounds => "lower and upper bounds must be finite",
            Self::NoNumber => "operand, lower bound, and upper bound cannot be NaN",
            Self::NoBuckets => "count must be greater than zero",
            Self::NegativeLength => "negative substring length not allowed",
            Self::EscapeString => "invalid escape string",
            Self::PartZero => "field position must not be zero",
            Self::NegativeLetter => "character number must be positive",
            Self::NullLetter => "null character not permitted",
            Self::TooFewArguments => "too few arguments for format()",
            Self::NullLength => "dimension values cannot be null",
            Self::HalfByte => "invalid hexadecimal data: odd number of digits",
            Self::BrokenBase64 => "invalid base64 end sequence",
            Self::RomanNumeral => "invalid Roman numeral",
            Self::NullPlace => "array subscript in assignment must not be null",
            Self::TooFewPlaces => "wrong number of array subscripts",
            Self::ReversedPlaces => "upper bound cannot be less than lower bound",
            Self::OpenPlaces => "array slice subscript must provide both boundaries",
            Self::TooFewValues => "source array too small",
            Self::FirstPlace => "arrays that do not begin at 1 are not supported",
        })
    }
}

/// A name or a letter that an operand has and that nothing goes by.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum Unknown {
    /// A time zone.
    Zone(String),
    /// A field of a date, a time or an interval of this kind.
    Unit(String, Kind),
    /// A field that there is, but not of one of this kind.
    Unsupported(String, Kind),
    /// A way to write bytes.
    Encoding(String),
    /// A letter that is no hexadecimal digit.
    Digit(char),
    /// What a template has a `%` before.
    Placeholder(char),
    /// A regular expression, and why it is none.
    Pattern(String),
    /// A letter that is no option of a regular expression.
    Flag(char),
    /// The option to find every match, of a function of this name that finds one.
    Global(&'static str),
    /// A number that no letter has.
    Letter(i64),
    /// A day that no month has.
    Day(String),
    /// A time that no day has.
    Clock(String),
    /// What a text says by a template, of which there is no such date or time.
    Moment(String),
    /// What a text has, and the pattern of a template for a number that it has it for.
    Figure(String, String),
    /// The same of a pattern for a name.
    Word(String, String),
    /// The pattern of a template that a text has too great a number for.
    Great(String),
    /// An hour that is not on a clock of twelve.
    Hour(i64),
    /// A label, and the enumerated type that has none like it.
    Label(String, String),
}

impl Unknown {
    /// That it is so, as why there is no value.
    pub(crate) fn error(self) -> ExprEvaluationError {
        ExprEvaluationError::Unknown(Box::new(self))
    }
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Zone(name) => write!(f, "time zone \"{name}\" not recognized"),
            Self::Unit(name, kind) => write!(f, "unit \"{name}\" not recognized for type {kind}"),
            Self::Unsupported(name, kind) => {
                write!(f, "unit \"{name}\" not supported for type {kind}")
            }
            Self::Encoding(name) => write!(f, "unrecognized encoding: \"{name}\""),
            Self::Label(label, of) => {
                write!(f, "invalid input value for enum {of}: \"{label}\"")
            }
            Self::Digit(letter) => write!(f, "invalid hexadecimal digit: \"{letter}\""),
            Self::Placeholder(letter) => {
                write!(f, "unrecognized format() type specifier \"{letter}\"")
            }
            Self::Day(day) => write!(f, "date field value out of range: {day}"),
            Self::Clock(time) => write!(f, "time field value out of range: {time}"),
            Self::Moment(text) => write!(f, "date/time field value out of range: \"{text}\""),
            Self::Figure(text, pattern) | Self::Word(text, pattern) => {
                write!(f, "invalid value \"{text}\" for \"{pattern}\"")
            }
            Self::Great(pattern) => {
                write!(
                    f,
                    "value for \"{pattern}\" in source string is out of range"
                )
            }
            Self::Hour(hour) => write!(f, "hour \"{hour}\" is invalid for the 12-hour clock"),
            Self::Flag(flag) => write!(f, "invalid regular expression option: \"{flag}\""),
            Self::Global(name) => {
                write!(f, "{name}() does not support the \"global\" option")
            }
            Self::Letter(number) => {
                write!(f, "requested character not valid for encoding: {number}")
            }
            Self::Pattern(why) => write!(f, "invalid regular expression: {why}"),
        }
    }
}

/// Why there is no value, in words.
#[cfg(test)]
pub(crate) fn said<T: fmt::Debug>(made: Result<T, ExprEvaluationError>) -> String {
    made.expect_err("no value").to_string()
}

#[cfg(test)]
mod tests {
    use leaph_gql::ast::ValueType;
    use leaph_gql::parser::parse_value_type;

    use super::{Beside, Misspelt};

    #[test]
    fn what_an_array_lacks_is_told() {
        let array = parse_value_type("LIST<STRING>").expect("a type");
        for (text, wanted) in [
            ("", Some(Beside::Start)),
            (" a", Some(Beside::Start)),
            ("{a", Some(Beside::End)),
            ("{{a}", Some(Beside::End)),
            ("{\"a}", Some(Beside::End)),
            ("{\\}", Some(Beside::End)),
            ("{\"\\\"}\"", Some(Beside::End)),
            ("{\"{\"}x", Some(Beside::Junk)),
            ("{é}}", Some(Beside::Junk)),
            (" {{a},b} ", None),
            ("[1:2]={a}", None),
        ] {
            let misspelt = Misspelt::malformed(text.to_owned(), &array);
            assert_eq!(misspelt.more(), wanted, "{text}");
        }
        assert_eq!(
            Beside::Start.to_string(),
            "Array value must start with \"{\" or dimension information."
        );
        assert_eq!(Beside::End.to_string(), "Unexpected end of input.");
        assert_eq!(Beside::Junk.to_string(), "Junk after closing right brace.");
    }

    #[test]
    fn a_date_that_may_be_meant_otherwise_is_told() {
        let date = ValueType::Date;
        for (text, is_told) in [
            ("2020-13-01", true),
            ("2020-00-01", true),
            ("2020-01-32", true),
            ("2020-12-00", true),
            ("2020-13-01T10:00:00", true),
            ("2020-13-01 10:00:00", true),
            ("2020-02-30", false),
            ("2020-11-31", false),
            ("2020-12-31 25:00:00", false),
            ("2020-13", false),
        ] {
            let misspelt = Misspelt::beyond(text.to_owned(), &date);
            let wanted = is_told.then_some(Beside::Order);
            assert_eq!(misspelt.more(), wanted, "{text}");
        }
        let text = Misspelt::malformed("x-13-01".to_owned(), &date);
        assert_eq!(text.more(), None);
        assert_eq!(
            Beside::Order.to_string(),
            "Perhaps you need a different \"DateStyle\" setting."
        );
    }
}
