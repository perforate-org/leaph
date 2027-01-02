//! What is told of an error beside its message: the five letters by which clients of
//! `PostgreSQL` know what kind of error it is, a detail and a hint.

use std::borrow::Cow;

use leaph_gql::value::vector::VectorError;

use crate::postgres::NotSearched;
use crate::scalar::ExprEvaluationError;
use crate::wrong::{Beside, Misreading, Undefined, Unknown};

const BAD_SETTING: &str = "22023";
const DATA: &str = "22000";
const LOGARITHM: &str = "2201E";
const MISTYPED: &str = "42804";
const NO_SUCH_TIME: &str = "22008";
const NOTHING: &str = "22004";
const NULL: &str = "23502";
const OUT_OF_RANGE: &str = "22003";
const POWER: &str = "2201F";
const TOO_LARGE: &str = "54000";
const UNREADABLE: &str = "22P02";
const UNREADABLE_TIME: &str = "22007";

impl ExprEvaluationError {
    /// The state that tells a client what kind of error it is: that of `PostgreSQL`, if it has the
    /// error.
    #[must_use]
    pub fn state(&self) -> &str {
        match self {
            Self::DivisionByZero => "22012",
            Self::MoreThanOne | Self::Repeated => "21000",
            Self::Beyond(why) if why.is_time() => NO_SUCH_TIME,
            Self::NumericOverflow
            | Self::NumericPrecisionOverflow
            | Self::NonFiniteNumeric
            | Self::Beyond(_) => OUT_OF_RANGE,
            Self::OutsideDomain => "23514",
            Self::NullInDomain => NULL,
            Self::Search(why) => of_search(*why),
            Self::Vector(why) => of_vector(*why),
            Self::Misspelt(why) => of_misspelt(why.how()),
            Self::NoOperator(_) => "42883",
            Self::Uncastable(..) => "42846",
            Self::Undefined(why) => of_undefined(*why),
            Self::Unknown(why) => of_unknown(why),
            Self::Raised(why) => why.state(),
            Self::InvalidValue | Self::IncomparableValues | Self::UnsupportedNumericConversion => {
                MISTYPED
            }
        }
    }

    /// More about what there is of it, as `PostgreSQL` says it, if anything.
    #[must_use]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "these errors grow, and there is nothing to add to most"
    )]
    pub fn detail(&self) -> Option<Cow<'_, str>> {
        let beside = match self {
            Self::Raised(why) => return why.detail().map(Cow::Borrowed),
            Self::Misspelt(why) => why.more().filter(|beside| *beside != Beside::Order)?,
            Self::Unknown(why) => return of_kind(why).map(Cow::Borrowed),
            _ => return None,
        };
        Some(Cow::Owned(beside.to_string()))
    }

    /// What to do about it, as `PostgreSQL` says it, if anything.
    #[must_use]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "these errors grow, and there is nothing to add to most"
    )]
    pub fn hint(&self) -> Option<Cow<'_, str>> {
        let beside = match self {
            Self::Raised(why) => return why.hint().map(Cow::Borrowed),
            Self::Misspelt(why) => why.more().filter(|beside| *beside == Beside::Order)?,
            Self::Unknown(why) => return instead_of(why).map(Cow::Borrowed),
            Self::Undefined(Undefined::EscapeString) => {
                return Some(Cow::Borrowed(
                    "Escape string must be empty or one character.",
                ));
            }
            _ => return None,
        };
        Some(Cow::Owned(beside.to_string()))
    }
}

/// What a value would be that is none for `why`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these errors grow, and there is nothing to add to most"
)]
const fn of_kind(why: &Unknown) -> Option<&'static str> {
    match why {
        Unknown::Figure(..) => Some("Value must be an integer."),
        Unknown::Word(..) => {
            Some("The given value did not match any of the allowed values for this field.")
        }
        Unknown::Great(_) => Some("Value must be in the range -2147483648 to 2147483647."),
        _ => None,
    }
}

/// What to write instead of what is refused for `why`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "these errors grow, and there is nothing to add to most"
)]
const fn instead_of(why: &Unknown) -> Option<&'static str> {
    match why {
        Unknown::Hour(_) => Some("Use the 24-hour clock, or give an hour between 1 and 12."),
        Unknown::Placeholder(_) => Some("For a single \"%\" use \"%%\"."),
        _ => None,
    }
}

const fn of_misspelt(how: Misreading) -> &'static str {
    match how {
        Misreading::Malformed => UNREADABLE,
        Misreading::MalformedTime => UNREADABLE_TIME,
        Misreading::MalformedSearch => "42601",
        Misreading::TooGreat => OUT_OF_RANGE,
        Misreading::NoSuchTime => NO_SUCH_TIME,
        Misreading::TooLong => "22015",
    }
}

const fn of_undefined(why: Undefined) -> &'static str {
    match why {
        Undefined::NegativeRoot | Undefined::ComplexPower | Undefined::ZeroToNegative => POWER,
        Undefined::LogarithmOfZero | Undefined::LogarithmOfNegative => LOGARITHM,
        Undefined::NegativeFactorial | Undefined::OutsideDomain => OUT_OF_RANGE,
        Undefined::EqualBounds
        | Undefined::InfiniteBounds
        | Undefined::NoNumber
        | Undefined::NoBuckets => "2201G",
        Undefined::NegativeLength => "22011",
        Undefined::RomanNumeral => UNREADABLE,
        Undefined::EscapeString => "22025",
        Undefined::NullLetter => TOO_LARGE,
        Undefined::NullLength | Undefined::NullPlace => NOTHING,
        Undefined::TooFewPlaces
        | Undefined::ReversedPlaces
        | Undefined::OpenPlaces
        | Undefined::TooFewValues => "2202E",
        Undefined::FirstPlace => "0A000",
        Undefined::PartZero
        | Undefined::NegativeLetter
        | Undefined::TooFewArguments
        | Undefined::HalfByte
        | Undefined::BrokenBase64 => BAD_SETTING,
    }
}

const fn of_unknown(why: &Unknown) -> &'static str {
    match why {
        Unknown::Unsupported(..) => "0A000",
        Unknown::Pattern(_) => "2201B",
        Unknown::Letter(_) => TOO_LARGE,
        Unknown::Day(_) | Unknown::Clock(_) | Unknown::Moment(_) | Unknown::Great(_) => {
            NO_SUCH_TIME
        }
        Unknown::Figure(..) | Unknown::Word(..) | Unknown::Hour(_) => UNREADABLE_TIME,
        Unknown::Label(..) => UNREADABLE,
        Unknown::Zone(_)
        | Unknown::Unit(..)
        | Unknown::Encoding(_)
        | Unknown::Digit(_)
        | Unknown::Placeholder(_)
        | Unknown::Flag(_)
        | Unknown::Global(_) => BAD_SETTING,
    }
}

const fn of_search(why: NotSearched) -> &'static str {
    match why {
        NotSearched::Configuration => "42704",
        NotSearched::TooLong => TOO_LARGE,
        NotSearched::Word => NOTHING,
        NotSearched::Letter | NotSearched::Weights | NotSearched::Option => BAD_SETTING,
    }
}

const fn of_vector(why: VectorError) -> &'static str {
    match why {
        VectorError::Malformed => UNREADABLE,
        VectorError::TooLong => TOO_LARGE,
        VectorError::TooGreat => OUT_OF_RANGE,
        VectorError::Null => NOTHING,
        VectorError::Empty
        | VectorError::NotANumber
        | VectorError::Infinite
        | VectorError::Unequal(..)
        | VectorError::Unexpected { .. }
        | _ => DATA,
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::{BinaryOp, Keyword, ValueType};
    use leaph_gql::spelling::Kind;
    use leaph_gql::value::vector::VectorError;

    use crate::cast::eval_cast_expr;
    use crate::postgres::NotSearched;
    use crate::scalar::{ExprEvaluationError as Wrong, eval_binary_expr};
    use crate::wrong::{Raised, Undefined, Unknown};

    fn some() -> String {
        "some".to_owned()
    }

    #[test]
    fn what_no_value_comes_of_has_a_state() {
        for (why, state) in [
            (Wrong::DivisionByZero, "22012"),
            (Wrong::NumericOverflow, "22003"),
            (Wrong::MoreThanOne, "21000"),
            (Wrong::OutsideDomain, "23514"),
            (Wrong::NullInDomain, "23502"),
            (Wrong::InvalidValue, "42804"),
            (Wrong::Search(NotSearched::Configuration), "42704"),
            (Wrong::Search(NotSearched::TooLong), "54000"),
            (Wrong::Search(NotSearched::Word), "22004"),
            (Wrong::Search(NotSearched::Letter), "22023"),
            (Wrong::Vector(VectorError::Malformed), "22P02"),
            (Wrong::Vector(VectorError::TooLong), "54000"),
            (Wrong::Vector(VectorError::TooGreat), "22003"),
            (Wrong::Vector(VectorError::Null), "22004"),
            (Wrong::Vector(VectorError::Unequal(1, 2)), "22000"),
        ] {
            assert_eq!(why.state(), state, "{why:?}");
        }
    }

    #[test]
    fn what_a_function_makes_nothing_of_has_a_state() {
        for (why, state) in [
            (Undefined::NegativeRoot, "2201F"),
            (Undefined::LogarithmOfZero, "2201E"),
            (Undefined::NegativeFactorial, "22003"),
            (Undefined::NoBuckets, "2201G"),
            (Undefined::NegativeLength, "22011"),
            (Undefined::RomanNumeral, "22P02"),
            (Undefined::EscapeString, "22025"),
            (Undefined::NullLetter, "54000"),
            (Undefined::NullLength, "22004"),
            (Undefined::NullPlace, "22004"),
            (Undefined::TooFewPlaces, "2202E"),
            (Undefined::FirstPlace, "0A000"),
            (Undefined::PartZero, "22023"),
        ] {
            assert_eq!(Wrong::Undefined(why).state(), state, "{why:?}");
        }
        let kind = Kind::of(&Value::Bool(true));
        for (why, state) in [
            (Unknown::Unsupported(some(), kind), "0A000"),
            (Unknown::Pattern(some()), "2201B"),
            (Unknown::Letter(-1), "54000"),
            (Unknown::Day(some()), "22008"),
            (Unknown::Hour(13), "22007"),
            (Unknown::Label(some(), some()), "22P02"),
            (Unknown::Zone(some()), "22023"),
        ] {
            let why = Wrong::Unknown(Box::new(why));
            assert_eq!(why.state(), state, "{why:?}");
        }
        assert_eq!(Wrong::Uncastable(kind, kind).state(), "42846");
    }

    #[test]
    fn a_text_that_says_no_value_has_a_state() {
        let int = || ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        };
        for (text, target, state) in [
            ("zz", int(), "22P02"),
            ("99999999999", int(), "22003"),
            ("zz", ValueType::Date, "22007"),
            ("2020-13-01", ValueType::Date, "22008"),
            ("99999999999999 years", ValueType::Duration, "22015"),
            ("a b", ValueType::TsQuery, "42601"),
        ] {
            let came = eval_cast_expr(Value::Text(text.to_owned()), &target);
            let found = came.as_ref().err().map(Wrong::state);
            assert_eq!(found, Some(state), "{text}");
        }
        let came = eval_binary_expr(Value::Bool(true), BinaryOp::Add, Value::Int32(1));
        assert_eq!(came.as_ref().err().map(Wrong::state), Some("42883"));
    }

    #[test]
    fn some_errors_say_more() {
        let array = ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(ValueType::String {
                min_length: None,
                max_length: None,
            }),
            max_length: None,
        };
        let cast =
            |text: &str, to: &ValueType| eval_cast_expr(Value::Text(text.to_owned()), to).err();
        let unknown = |why| Some(Wrong::Unknown(Box::new(why)));
        for (why, detail, hint) in [
            (
                cast("a", &array),
                Some("Array value must start with \"{\" or dimension information."),
                None,
            ),
            (
                cast("2020-13-01", &ValueType::Date),
                None,
                Some("Perhaps you need a different \"DateStyle\" setting."),
            ),
            (
                unknown(Unknown::Figure(some(), some())),
                Some("Value must be an integer."),
                None,
            ),
            (
                unknown(Unknown::Word(some(), some())),
                Some("The given value did not match any of the allowed values for this field."),
                None,
            ),
            (
                unknown(Unknown::Great(some())),
                Some("Value must be in the range -2147483648 to 2147483647."),
                None,
            ),
            (
                unknown(Unknown::Hour(13)),
                None,
                Some("Use the 24-hour clock, or give an hour between 1 and 12."),
            ),
            (
                unknown(Unknown::Placeholder('x')),
                None,
                Some("For a single \"%\" use \"%%\"."),
            ),
            (unknown(Unknown::Day(some())), None, None),
            (
                Some(Wrong::Undefined(Undefined::EscapeString)),
                None,
                Some("Escape string must be empty or one character."),
            ),
            (Some(Wrong::Undefined(Undefined::PartZero)), None, None),
            (Some(Wrong::DivisionByZero), None, None),
        ] {
            let found = why.as_ref().map(|why| (why.detail(), why.hint()));
            assert_eq!(
                found,
                Some((detail.map(Into::into), hint.map(Into::into))),
                "{why:?}"
            );
        }
    }

    #[test]
    fn what_is_raised_says_its_state_itself() {
        let (state, message) = (Value::Text("AB123".to_owned()), Value::Text(some()));
        let raised = Raised::of([&state, &message, &Value::Null, &Value::Null]);
        let why = raised.map(|why| Wrong::Raised(Box::new(why)));
        assert_eq!(why.as_ref().map(Wrong::state), Some("AB123"));
    }
}
