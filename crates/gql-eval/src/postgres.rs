//! What the functions that PostgreSQL has and GQL does not give, by PostgreSQL's rules.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a value of any kind that a rule does not name is refused"
)]

use std::cell::RefCell;

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::parser::is_reserved_keyword;
use leaph_gql::postgres::PostgresFunction;
use regex_lite::{Regex, RegexBuilder};

use crate::cast::eval_cast_expr;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, eval_quotient_expr};

/// An operand of a kind that the function does not take.
const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// How long a series may be: it is an array, which is all there at once.
const LONGEST: usize = 1_000_000;

/// What a text is.
const TEXT: ValueType = ValueType::String {
    min_length: None,
    max_length: None,
};

thread_local! {
    /// The pattern that a text was matched against last: the next one, of another row, is most
    /// often matched against the same.
    static LAST: RefCell<Option<(PostgresFunction, String, Regex)>> = const { RefCell::new(None) };
}

/// What `function` makes of `arguments`.
///
/// # Errors
///
/// [`ExprEvaluationError::InvalidValue`] where there are too few or too many arguments, or one is
/// of a kind that the function does not take, [`ExprEvaluationError::MoreThanOne`] of
/// [`PostgresFunction::Only`], and [`ExprEvaluationError::NumericOverflow`] of a series that is
/// too long.
pub fn eval_postgres_function(
    function: PostgresFunction,
    arguments: &[Value],
) -> Result<Value, ExprEvaluationError> {
    if function == PostgresFunction::ArrayToString
        && let [Value::List(all), Value::Text(between), Value::Null] = arguments
    {
        return joined(all, between, None).map(Value::Text);
    }
    if function == PostgresFunction::Zipped {
        return zipped(arguments);
    }
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    match (function, arguments) {
        (PostgresFunction::Element, [Value::List(all), place]) => {
            let place = integer(place).ok_or(INVALID)?;
            let place = usize::try_from(place).ok();
            let place = place.and_then(|place| place.checked_sub(1));
            Ok(place
                .and_then(|place| all.get(place))
                .cloned()
                .unwrap_or(Value::Null))
        }
        (PostgresFunction::ArrayLength | PostgresFunction::ArrayUpper, [Value::List(all), of]) => {
            let length = within(all, of)?.map(|length| i32::try_from(length).map(Value::Int32));
            let length = length.transpose();
            Ok(length
                .map_err(|_| ExprEvaluationError::NumericOverflow)?
                .unwrap_or(Value::Null))
        }
        (PostgresFunction::ArrayLower, [Value::List(all), of]) => {
            Ok(within(all, of)?.map_or(Value::Null, |_| Value::Int32(1)))
        }
        (PostgresFunction::Subscripts, [Value::List(all), of]) => {
            let length = within(all, of)?.unwrap_or(0);
            Ok(Value::List(
                (1_i32..).take(length).map(Value::Int32).collect(),
            ))
        }
        (PostgresFunction::ArrayToString, [Value::List(all), Value::Text(between)]) => {
            joined(all, between, None).map(Value::Text)
        }
        (
            PostgresFunction::ArrayToString,
            [
                Value::List(all),
                Value::Text(between),
                Value::Text(for_null),
            ],
        ) => joined(all, between, Some(for_null)).map(Value::Text),
        (PostgresFunction::Joined, [Value::List(all), Value::Text(between)]) => {
            if all.iter().all(|one| *one == Value::Null) {
                return Ok(Value::Null);
            }
            joined(all, between, None).map(Value::Text)
        }
        (PostgresFunction::Series, [first, last]) => series(first, last, 1),
        (PostgresFunction::Series, [first, last, step]) => {
            series(first, last, integer(step).ok_or(INVALID)?)
        }
        (PostgresFunction::Only, [Value::List(all)]) => match all.as_slice() {
            [] => Ok(Value::Null),
            [one] => Ok(one.clone()),
            _ => Err(ExprEvaluationError::MoreThanOne),
        },
        (PostgresFunction::Gathered, [Value::List(all)]) => gathered(all),
        (
            PostgresFunction::Matches | PostgresFunction::MatchesAnyCase,
            [Value::Text(text), Value::Text(pattern)],
        ) => matches(function, text, pattern).map(Value::Bool),
        (PostgresFunction::QuoteIdent, [Value::Text(name)]) => Ok(Value::Text(quoted(name))),
        (PostgresFunction::BitAnd, [one, other]) => bits(one, other, |one, other| one & other),
        (PostgresFunction::BitOr, [one, other]) => bits(one, other, |one, other| one | other),
        (PostgresFunction::Quotient, [left, right]) => eval_quotient_expr(left, right),
        _ => Err(INVALID),
    }
}

/// The entries of the arrays that `all` has, one after the other; NULL for none.
fn gathered(all: &[Value]) -> Result<Value, ExprEvaluationError> {
    if all.is_empty() {
        return Ok(Value::Null);
    }
    let mut entries = Vec::with_capacity(all.len());
    for one in all {
        let Value::List(one) = one else {
            return Err(INVALID);
        };
        entries.extend(one.iter().cloned());
    }
    Ok(Value::List(entries))
}

/// The entries of no array.
const NONE: &[Value] = &[];

/// `arrays` side by side, as long as the longest.
fn zipped(arrays: &[Value]) -> Result<Value, ExprEvaluationError> {
    let entries = arrays.iter().map(|array| match array {
        Value::List(entries) => Ok(entries.as_slice()),
        Value::Null => Ok(NONE),
        _ => Err(INVALID),
    });
    let entries = entries.collect::<Result<Vec<_>, _>>()?;
    let longest = entries.iter().map(|entries| entries.len()).max();
    let row = |place: usize| {
        let row = entries.iter().map(|entries| entries.get(place).cloned());
        Value::List(row.map(|entry| entry.unwrap_or(Value::Null)).collect())
    };
    Ok(Value::List((0..longest.unwrap_or(0)).map(row).collect()))
}

/// How many entries `all` has in the dimension `of`, if it has that one. An array of nothing has
/// none.
fn within(all: &[Value], of: &Value) -> Result<Option<usize>, ExprEvaluationError> {
    let mut entries = all;
    for _ in 1..integer(of).ok_or(INVALID)? {
        let Some(Value::List(inner)) = entries.first() else {
            return Ok(None);
        };
        entries = inner;
    }
    let is_dimension = integer(of).is_some_and(|of| of > 0) && !entries.is_empty();
    Ok(is_dimension.then_some(entries.len()))
}

/// The texts of `all` with `between` between each two, `for_null` in the place of a null or else
/// without the nulls.
fn joined(
    all: &[Value],
    between: &str,
    for_null: Option<&String>,
) -> Result<String, ExprEvaluationError> {
    let mut texts = Vec::with_capacity(all.len());
    for one in all {
        match one {
            Value::Null => texts.extend(for_null.cloned()),
            Value::List(inner) => texts.push(joined(inner, between, for_null)?),
            one => match eval_cast_expr(one.clone(), &TEXT)? {
                Value::Text(text) => texts.push(text),
                _ => return Err(INVALID),
            },
        }
    }
    Ok(texts.join(between))
}

/// The integers from `first` to `last`, `step` apart.
fn series(first: &Value, last: &Value, step: i64) -> Result<Value, ExprEvaluationError> {
    let mut next = Some(integer(first).ok_or(INVALID)?);
    let last = integer(last).ok_or(INVALID)?;
    if step == 0 {
        return Err(INVALID);
    }
    let mut all = Vec::new();
    while let Some(one) = next.filter(|one| if step > 0 { *one <= last } else { *one >= last }) {
        if all.len() == LONGEST {
            return Err(ExprEvaluationError::NumericOverflow);
        }
        all.push(Value::Int64(one));
        next = one.checked_add(step);
    }
    Ok(Value::List(all))
}

/// Whether `pattern` is found in `text`, by the `function` that tells upper from lower case or
/// the one that does not. The time it takes is that of the text by that of the pattern at most.
fn matches(
    function: PostgresFunction,
    text: &str,
    pattern: &str,
) -> Result<bool, ExprEvaluationError> {
    LAST.with_borrow_mut(|last| {
        let is_last = |(by, of, _): &(PostgresFunction, String, Regex)| {
            *by == function && of.as_str() == pattern
        };
        if !last.as_ref().is_some_and(is_last) {
            let read = RegexBuilder::new(pattern)
                .case_insensitive(function == PostgresFunction::MatchesAnyCase)
                .build();
            *last = Some((function, pattern.to_owned(), read.map_err(|_| INVALID)?));
        }
        let found = last.as_ref().map(|(_, _, read)| read.is_match(text));
        found.ok_or(INVALID)
    })
}

/// `name` as a statement has it: in quotes unless it is of small letters, digits and `_`, and no
/// word that GQL or SQL keeps for itself.
fn quoted(name: &str) -> String {
    let mut letters = name.chars();
    let is_first = |c: char| c.is_ascii_lowercase() || c == '_';
    let is_plain = letters.next().is_some_and(is_first)
        && letters.all(|c| is_first(c) || c.is_ascii_digit())
        && !is_reserved_keyword(name);
    if is_plain {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// `both` of the bits of two integers.
fn bits(
    one: &Value,
    other: &Value,
    both: impl Fn(i64, i64) -> i64,
) -> Result<Value, ExprEvaluationError> {
    let one = integer(one).ok_or(INVALID)?;
    let other = integer(other).ok_or(INVALID)?;
    Ok(Value::Int64(both(one, other)))
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;

    use super::{LONGEST, eval_postgres_function};
    use crate::scalar::ExprEvaluationError;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(all: &[i64]) -> Value {
        Value::List(all.iter().copied().map(Value::Int64).collect())
    }

    fn give(function: PostgresFunction, arguments: &[Value]) -> Value {
        eval_postgres_function(function, arguments).expect("a value")
    }

    fn refuse(function: PostgresFunction, arguments: &[Value]) -> ExprEvaluationError {
        eval_postgres_function(function, arguments).expect_err("no value")
    }

    #[test]
    fn an_element_is_found_by_its_place_from_one() {
        let at = |place| {
            give(
                PostgresFunction::Element,
                &[list(&[7, 8]), Value::Int32(place)],
            )
        };
        assert_eq!([at(1), at(2)], [Value::Int64(7), Value::Int64(8)]);
        assert_eq!(
            [at(0), at(3), at(-1)],
            [Value::Null, Value::Null, Value::Null]
        );
        let refused = refuse(PostgresFunction::Element, &[text("a"), Value::Int32(1)]);
        assert_eq!(refused, ExprEvaluationError::InvalidValue);
    }

    #[test]
    fn an_array_has_as_many_places_as_entries_in_each_dimension() {
        let nested = Value::List(vec![list(&[1, 2, 3]), list(&[4, 5, 6])]);
        let of = |function, array: &Value, dimension| {
            give(function, &[array.clone(), Value::Int32(dimension)])
        };
        for function in [PostgresFunction::ArrayLength, PostgresFunction::ArrayUpper] {
            assert_eq!(of(function, &nested, 1), Value::Int32(2));
            assert_eq!(of(function, &nested, 2), Value::Int32(3));
            assert_eq!(of(function, &nested, 3), Value::Null);
            assert_eq!(of(function, &nested, 0), Value::Null);
            assert_eq!(of(function, &list(&[]), 1), Value::Null);
        }
        assert_eq!(
            of(PostgresFunction::ArrayLower, &nested, 2),
            Value::Int32(1)
        );
        assert_eq!(of(PostgresFunction::ArrayLower, &list(&[]), 1), Value::Null);
        let places = Value::List(vec![Value::Int32(1), Value::Int32(2)]);
        assert_eq!(of(PostgresFunction::Subscripts, &nested, 1), places);
        assert_eq!(of(PostgresFunction::Subscripts, &list(&[]), 1), list(&[]));
    }

    #[test]
    fn texts_are_joined_with_another_between_them() {
        let some = Value::List(vec![text("a"), Value::Null, Value::Int32(2)]);
        let nulls = Value::List(vec![Value::Null]);
        let join = |function, array: &Value, more: &[Value]| {
            let mut arguments = vec![array.clone(), text(", ")];
            arguments.extend_from_slice(more);
            give(function, &arguments)
        };
        let whole = PostgresFunction::ArrayToString;
        assert_eq!(join(whole, &some, &[]), text("a, 2"));
        assert_eq!(join(whole, &some, &[text("-")]), text("a, -, 2"));
        assert_eq!(join(whole, &some, &[Value::Null]), text("a, 2"));
        assert_eq!(join(whole, &nulls, &[]), text(""));
        let nested = Value::List(vec![list(&[1, 2]), list(&[3])]);
        assert_eq!(join(whole, &nested, &[]), text("1, 2, 3"));
        assert_eq!(join(PostgresFunction::Joined, &some, &[]), text("a, 2"));
        assert_eq!(join(PostgresFunction::Joined, &nulls, &[]), Value::Null);
    }

    #[test]
    fn arrays_are_put_one_after_the_other_or_side_by_side() {
        let one = |value| Value::List(vec![value]);
        let gather = |all| give(PostgresFunction::Gathered, &[Value::List(all)]);
        let all = gather(vec![one(Value::Int64(1)), one(Value::Null), list(&[2, 3])]);
        let three = [
            Value::Int64(1),
            Value::Null,
            Value::Int64(2),
            Value::Int64(3),
        ];
        assert_eq!(all, Value::List(three.to_vec()));
        assert_eq!(gather(Vec::new()), Value::Null);
        let refused = refuse(PostgresFunction::Gathered, &[list(&[1])]);
        assert_eq!(refused, ExprEvaluationError::InvalidValue);

        let zip = |arrays: &[Value]| give(PostgresFunction::Zipped, arrays);
        let rows = vec![
            Value::List(vec![Value::Int64(1), text("a"), Value::Null]),
            Value::List(vec![Value::Int64(2), Value::Null, Value::Null]),
        ];
        let arrays = [list(&[1, 2]), one(text("a")), Value::Null];
        assert_eq!(zip(&arrays), Value::List(rows));
        assert_eq!(zip(&[]), list(&[]));
        let refused = refuse(PostgresFunction::Zipped, &[text("a")]);
        assert_eq!(refused, ExprEvaluationError::InvalidValue);
    }

    #[test]
    fn a_series_goes_from_the_first_to_the_last() {
        let series = |all: &[i64]| {
            let all: Vec<_> = all.iter().copied().map(Value::Int64).collect();
            eval_postgres_function(PostgresFunction::Series, &all)
        };
        assert_eq!(series(&[1, 3]), Ok(list(&[1, 2, 3])));
        assert_eq!(series(&[3, 1]), Ok(list(&[])));
        assert_eq!(series(&[1, 6, 2]), Ok(list(&[1, 3, 5])));
        assert_eq!(series(&[3, 1, -1]), Ok(list(&[3, 2, 1])));
        let last = [i64::MAX - 1, i64::MAX];
        assert_eq!(series(&last), Ok(list(&last)));
        assert_eq!(series(&[1, 2, 0]), Err(ExprEvaluationError::InvalidValue));
        let longest = i64::try_from(LONGEST).expect("a length");
        assert!(series(&[1, longest]).is_ok());
        assert_eq!(
            series(&[0, longest]),
            Err(ExprEvaluationError::NumericOverflow)
        );
    }

    #[test]
    fn the_only_one_is_a_value() {
        let only = PostgresFunction::Only;
        assert_eq!(give(only, &[list(&[])]), Value::Null);
        assert_eq!(give(only, &[list(&[4])]), Value::Int64(4));
        assert_eq!(
            refuse(only, &[list(&[4, 4])]),
            ExprEvaluationError::MoreThanOne
        );
    }

    #[test]
    fn a_pattern_is_found_in_a_text() {
        let found = |function, of: &str, pattern: &str| {
            eval_postgres_function(function, &[text(of), text(pattern)])
        };
        let (own, any) = (PostgresFunction::Matches, PostgresFunction::MatchesAnyCase);
        for (function, of, pattern, is) in [
            (own, "pg_toast", "^pg_toast", true),
            (own, "a pg_toast", "^pg_toast", false),
            (own, "note", "^(note)$", true),
            (own, "NOTE", "^(note)$", false),
            (any, "NOTE", "^(note)$", true),
            (own, "NOTE", "^(note)$", false),
        ] {
            assert_eq!(
                found(function, of, pattern),
                Ok(Value::Bool(is)),
                "{of} {pattern}"
            );
        }
        assert_eq!(found(own, "a", "("), Err(ExprEvaluationError::InvalidValue));
        assert_eq!(give(own, &[Value::Null, text("a")]), Value::Null);
    }

    #[test]
    fn a_name_is_quoted_where_it_must_be() {
        for (name, whole) in [
            ("note", "note"),
            ("_n1", "_n1"),
            ("1n", "\"1n\""),
            ("Note", "\"Note\""),
            ("a b", "\"a b\""),
            ("a\"b", "\"a\"\"b\""),
            ("select", "\"select\""),
            ("", "\"\""),
        ] {
            assert_eq!(
                give(PostgresFunction::QuoteIdent, &[text(name)]),
                text(whole)
            );
        }
    }

    #[test]
    fn integers_divide_towards_zero_and_others_do_not() {
        let quotient = |left, right| give(PostgresFunction::Quotient, &[left, right]);
        assert_eq!(quotient(Value::Int64(5), Value::Int64(2)), Value::Int64(2));
        assert_eq!(
            quotient(Value::Int32(-5), Value::Int32(2)),
            Value::Int32(-2)
        );
        assert_eq!(
            quotient(Value::Float64(5.0), Value::Int64(2)),
            Value::Float64(2.5)
        );
        assert_eq!(quotient(Value::Int64(5), Value::Null), Value::Null);
        assert_eq!(
            refuse(
                PostgresFunction::Quotient,
                &[Value::Int64(5), Value::Int64(0)]
            ),
            ExprEvaluationError::DivisionByZero
        );
        assert_eq!(
            refuse(PostgresFunction::Quotient, &[text("a"), Value::Int64(3)]),
            ExprEvaluationError::InvalidValue
        );
    }

    #[test]
    fn bits_are_of_both_or_either() {
        let both = [Value::Int16(6), Value::Int64(3)];
        assert_eq!(give(PostgresFunction::BitAnd, &both), Value::Int64(2));
        assert_eq!(give(PostgresFunction::BitOr, &both), Value::Int64(7));
        assert_eq!(
            refuse(PostgresFunction::BitAnd, &[text("a"), Value::Int64(3)]),
            ExprEvaluationError::InvalidValue
        );
    }
}
