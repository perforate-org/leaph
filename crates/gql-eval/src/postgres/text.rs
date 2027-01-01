//! Parts of a text, and texts made of others. Letters are Unicode code points.

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::postgres::quoted_name;
use leaph_gql::spelling;

use super::INVALID;
use crate::json::integer;
use crate::scalar::ExprEvaluationError;
use crate::wrong::{Undefined, Unknown};

/// How many bytes a text may have that is longer than those it is made of.
const LONGEST: usize = 16 << 20;

/// `length` bytes, if a text may have so many.
fn within(length: Option<usize>) -> Result<usize, ExprEvaluationError> {
    let length = length.filter(|length| *length <= LONGEST);
    length.ok_or(ExprEvaluationError::NumericOverflow)
}

/// `value` as PostgreSQL writes it.
pub(super) fn written(value: &Value) -> Result<String, ExprEvaluationError> {
    spelling::write(value).ok_or(INVALID)
}

/// `value` as a cast to a text has it: a truth value is a word, and a decimal has as many
/// `digits` after the point as its type says.
pub(super) fn cast(value: &Value, digits: i64) -> Result<String, ExprEvaluationError> {
    match value {
        Value::Bool(is) => Ok(is.to_string()),
        Value::Decimal(number) => {
            let digits = u32::try_from(digits.max(0)).map_err(|_| INVALID)?;
            Ok(number.shown(digits.min(Decimal::DIGITS)).to_string())
        }
        Value::List(entries) if digits > 0 => {
            let entries = entries.iter().map(|entry| match entry {
                Value::Decimal(_) => cast(entry, digits).map(Value::Text),
                entry => Ok(entry.clone()),
            });
            written(&Value::List(entries.collect::<Result<_, _>>()?))
        }
        Value::Inet(address) => Ok(address.block().to_string()),
        value => written(value),
    }
}

/// The texts of `values` that are not NULL with `between` between each two.
pub(super) fn concat(values: &[Value], between: &str) -> Result<Value, ExprEvaluationError> {
    let texts = values.iter().filter(|value| **value != Value::Null);
    let texts = texts.map(written).collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Text(texts.join(between)))
}

/// The text of a row of `values`: what is NULL is nothing at all, and what may be mistaken for
/// something else is in quotes.
pub(super) fn record(values: &[Value]) -> Result<Value, ExprEvaluationError> {
    let fields = values.iter().map(|value| {
        if *value == Value::Null {
            return Ok(String::new());
        }
        let field = written(value)?;
        let is_apart = |c: char| {
            c.is_ascii_whitespace() || matches!(c, '\u{b}' | '(' | ')' | ',' | '"' | '\\')
        };
        Ok(if field.is_empty() || field.contains(is_apart) {
            format!("\"{}\"", field.replace('\\', "\\\\").replace('"', "\"\""))
        } else {
            field
        })
    });
    let fields = fields.collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Text(format!("({})", fields.join(","))))
}

/// The place in `text` where the letter `count` begins, counted from 0, or its end.
fn offset(text: &str, count: usize) -> usize {
    text.char_indices()
        .nth(count)
        .map_or(text.len(), |(offset, _)| offset)
}

/// Where `text` is cut for `count` letters to be on the one side, or all but `-count` of them.
fn cut(length: usize, count: i64) -> usize {
    let letters = usize::try_from(count.unsigned_abs()).unwrap_or(usize::MAX);
    if count >= 0 {
        letters.min(length)
    } else {
        length.saturating_sub(letters)
    }
}

/// The first `count` letters of `text`, or all but the last `-count`.
pub(super) fn left(text: &str, count: i64) -> String {
    let cut = cut(text.chars().count(), count);
    text.chars().take(cut).collect()
}

/// The last `count` letters of `text`, or all but the first `-count`.
pub(super) fn right(text: &str, count: i64) -> String {
    let length = text.chars().count();
    let cut = cut(length, count);
    text.chars().skip(length.saturating_sub(cut)).collect()
}

/// The letters of `text` from the place `first`, counted from 1, `count` of them or all. A place
/// before the text counts too.
pub(super) fn substring(
    text: &str,
    first: i64,
    count: Option<i64>,
) -> Result<String, ExprEvaluationError> {
    if count.is_some_and(i64::is_negative) {
        return Err(Undefined::NegativeLength.error());
    }
    let place = |place: i64| usize::try_from(place.saturating_sub(1).max(0)).unwrap_or(usize::MAX);
    let start = place(first);
    let end = count.map_or(usize::MAX, |count| place(first.saturating_add(count)));
    let letters = text.chars().skip(start);
    Ok(letters.take(end.saturating_sub(start)).collect())
}

/// `text` with `to` in the place of each `from`.
pub(super) fn replace(text: &str, from: &str, to: &str) -> Result<String, ExprEvaluationError> {
    if from.is_empty() {
        return Ok(text.to_owned());
    }
    if to.len() > from.len() {
        let more = text.matches(from).count().checked_mul(to.len());
        let _ = within(more.and_then(|more| more.checked_add(text.len())))?;
    }
    Ok(text.replace(from, to))
}

/// `text` with each letter that is one of `letters` as the one of `others` at its place, or
/// without it where there is none.
pub(super) fn translate(text: &str, letters: &str, others: &str) -> String {
    let translated = text.chars().filter_map(|letter| {
        let place = letters.chars().position(|known| known == letter);
        place.map_or(Some(letter), |place| others.chars().nth(place))
    });
    translated.collect()
}

/// Where `part` begins in `text`, counted from 1, or 0 where it does not.
pub(super) fn position(text: &str, part: &str) -> Result<Value, ExprEvaluationError> {
    let before = text.find(part).and_then(|offset| text.get(..offset));
    let place = before.map_or(0, |before| before.chars().count().saturating_add(1));
    let place = i32::try_from(place).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(place))
}

/// The parts of `text` that have `between` between them. An empty one is between none.
fn parts<'a>(text: &'a str, between: &str) -> Vec<&'a str> {
    if between.is_empty() {
        return vec![text];
    }
    text.split(between).collect()
}

/// The part of `text` at `place`, counted from 1 or back from -1; an empty one where there is
/// none.
pub(super) fn split_part(
    text: &str,
    between: &str,
    place: i64,
) -> Result<String, ExprEvaluationError> {
    let parts = parts(text, between);
    let at = usize::try_from(place.unsigned_abs()).unwrap_or(usize::MAX);
    let at = at.checked_sub(1).ok_or(Undefined::PartZero.error())?;
    let part = if place > 0 {
        parts.get(at)
    } else {
        parts.iter().rev().nth(at)
    };
    Ok(part.copied().unwrap_or_default().to_owned())
}

/// The parts of `text` as an array: its letters where nothing is `between` them. One that is
/// `null` is a NULL.
pub(super) fn split(text: &str, between: Option<&str>, null: Option<&str>) -> Value {
    let part = |part: &str| {
        if Some(part) == null {
            Value::Null
        } else {
            Value::Text(part.to_owned())
        }
    };
    if text.is_empty() {
        return Value::List(Vec::new());
    }
    Value::List(match between {
        None => text
            .chars()
            .map(|letter| part(letter.encode_utf8(&mut [0; 4])))
            .collect(),
        Some(between) => parts(text, between).into_iter().map(part).collect(),
    })
}

/// `text` `count` times.
pub(super) fn repeat(text: &str, count: i64) -> Result<String, ExprEvaluationError> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let count = usize::try_from(count.max(0)).unwrap_or(usize::MAX);
    let _ = within(text.len().checked_mul(count))?;
    Ok(text.repeat(count))
}

/// The letters of `fill`, over and over, that `text` lacks for `length`, and `text` without those
/// that are too many.
pub(super) fn padding<'a>(
    text: &'a str,
    length: i64,
    fill: &str,
) -> Result<(String, &'a str), ExprEvaluationError> {
    let length = usize::try_from(length.max(0)).unwrap_or(usize::MAX);
    let missing = length.saturating_sub(text.chars().count());
    if missing == 0 {
        let end = offset(text, length);
        return Ok((String::new(), text.get(..end).unwrap_or(text)));
    }
    if fill.is_empty() {
        return Ok((String::new(), text));
    }
    let _ = within(missing.checked_mul(char::MAX.len_utf8()))?;
    Ok((fill.chars().cycle().take(missing).collect(), text))
}

/// `text` with the first letter of each word a capital and no other. A word is of letters and
/// digits.
pub(super) fn capitals(text: &str) -> String {
    let mut capitals = String::with_capacity(text.len());
    let mut is_within = false;
    for letter in text.chars() {
        if is_within {
            capitals.extend(letter.to_lowercase());
        } else {
            capitals.extend(letter.to_uppercase());
        }
        is_within = letter.is_alphanumeric();
    }
    capitals
}

/// The number of the first letter of `text`, or 0 for none.
pub(super) fn letter_number(text: &str) -> Result<Value, ExprEvaluationError> {
    let number = text.chars().next().map_or(0, u32::from);
    let number = i32::try_from(number).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(number))
}

/// The letter that has `number`, which is not 0.
pub(super) fn letter(number: &Value) -> Result<String, ExprEvaluationError> {
    let number = integer(number).ok_or(INVALID)?;
    if number == 0 {
        return Err(Undefined::NullLetter.error());
    }
    if number < 0 {
        return Err(Undefined::NegativeLetter.error());
    }
    let letter = u32::try_from(number).ok().and_then(char::from_u32);
    letter
        .map(String::from)
        .ok_or_else(|| Unknown::Letter(number).error())
}

/// `text`, to which more is added, if it may be so long.
pub(super) fn bounded(text: &str) -> Result<(), ExprEvaluationError> {
    within(Some(text.len())).map(drop)
}

/// `text` as a statement has it.
pub(super) fn literal(text: &str) -> String {
    let quoted = text.replace('\'', "''");
    if text.contains('\\') {
        format!("E'{}'", quoted.replace('\\', "\\\\"))
    } else {
        format!("'{quoted}'")
    }
}

/// The digits of `number` in base 16, those of one below zero as its own type has its bits.
pub(super) fn hexadecimal(number: &Value) -> Result<String, ExprEvaluationError> {
    let wide = integer(number).ok_or(INVALID)?;
    let is_wide = matches!(number, Value::Int64(_));
    Ok(match i32::try_from(wide) {
        Ok(number) if !is_wide => format!("{number:x}"),
        _ => format!("{wide:x}"),
    })
}

/// `text` with `by` in the place of `count` letters from `first` on, or of as many as it has.
pub(super) fn overlaid(
    text: &str,
    by: &str,
    first: i64,
    count: Option<i64>,
) -> Result<String, ExprEvaluationError> {
    let length = i64::try_from(by.chars().count()).map_err(|_| INVALID)?;
    let before = first.checked_sub(1).ok_or(INVALID)?;
    let start = substring(text, 1, Some(before))?;
    let rest = first.checked_add(count.unwrap_or(length)).ok_or(INVALID)?;
    Ok(start + by + &substring(text, rest, None)?)
}

/// Where the text of a value is in its room.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// `template` with `values` in the places that `%s`, `%I` and `%L` are at. `%2$s` is the second of
/// them, and `%-5s` has room for five letters.
pub(super) fn format(template: &str, values: &[Value]) -> Result<String, ExprEvaluationError> {
    let mut made = String::with_capacity(template.len());
    let mut rest = template;
    let mut next = 0;
    while let Some((before, spelt)) = rest.split_once('%') {
        made.push_str(before);
        if let Some(more) = spelt.strip_prefix('%') {
            made.push('%');
            rest = more;
            continue;
        }
        let mut spelt = spelt;
        if let Some((place, more)) = count(spelt)
            && let Some(more) = more.strip_prefix('$')
        {
            next = place.checked_sub(1).ok_or(INVALID)?;
            spelt = more;
        }
        let mut side = Side::Right;
        while let Some(more) = spelt.strip_prefix('-') {
            (side, spelt) = (Side::Left, more);
        }
        let mut width = 0;
        if let Some(more) = spelt.strip_prefix('*') {
            let given = values.get(next).ok_or(Undefined::TooFewArguments.error())?;
            let given = if *given == Value::Null {
                0
            } else {
                integer(given).ok_or(INVALID)?
            };
            if given < 0 {
                side = Side::Left;
            }
            width = usize::try_from(given.unsigned_abs()).map_err(|_| INVALID)?;
            (next, spelt) = (next + 1, more);
        } else if let Some((count, more)) = count(spelt) {
            (width, spelt) = (count, more);
        }
        let kind = spelt.chars().next().ok_or(INVALID)?;
        rest = spelt.get(1..).ok_or(INVALID)?;
        if !matches!(kind, 's' | 'I' | 'L') {
            return Err(Unknown::Placeholder(kind).error());
        }
        let value = values.get(next).ok_or(Undefined::TooFewArguments.error())?;
        let shown = shown(kind, value)?;
        next += 1;
        let width = within(Some(width))?;
        let filled = match side {
            Side::Left => format!("{shown:<width$}"),
            Side::Right => format!("{shown:>width$}"),
        };
        made.push_str(&filled);
        bounded(&made)?;
    }
    Ok(made + rest)
}

/// The number that `spelt` begins with, and what follows it.
fn count(spelt: &str) -> Option<(usize, &str)> {
    let end = spelt.find(|letter: char| !letter.is_ascii_digit())?;
    let (digits, rest) = spelt.split_at_checked(end)?;
    digits.parse().ok().map(|count| (count, rest))
}

/// `value` as a `kind` of [`format`]. A NULL is nothing, but the word as a literal, and no name.
fn shown(kind: char, value: &Value) -> Result<String, ExprEvaluationError> {
    match (kind, value) {
        ('s', Value::Null) => Ok(String::new()),
        ('L', Value::Null) => Ok("NULL".to_owned()),
        ('s', value) => written(value),
        ('L', value) => written(value).map(|value| literal(&value)),
        ('I', Value::Null) => Err(INVALID),
        ('I', value) => written(value).map(|value| quoted_name(&value)),
        _ => Err(INVALID),
    }
}

#[cfg(test)]
mod tests {
    use crate::wrong::said;
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction as F;

    use super::LONGEST;
    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(all: &[Option<&str>]) -> Value {
        let all = all.iter().map(|one| one.map_or(Value::Null, text));
        Value::List(all.collect())
    }

    /// Checks what a function makes of a text and numbers.
    fn check(all: &[(F, &str, &[i64], &str)]) {
        for (function, of, numbers, made) in all {
            let mut given = vec![text(of)];
            given.extend(numbers.iter().copied().map(Value::Int64));
            let found = eval_postgres_function(*function, &given);
            assert_eq!(found, Ok(text(made)), "{function:?} {of} {numbers:?}");
        }
    }

    #[test]
    fn a_part_of_a_text_is_told_by_its_places() {
        check(&[
            (F::Left, "あbcde", &[2], "あb"),
            (F::Left, "abcde", &[-2], "abc"),
            (F::Left, "ab", &[-5], ""),
            (F::Left, "ab", &[9], "ab"),
            (F::Left, "ab", &[0], ""),
            (F::Right, "abcdう", &[2], "dう"),
            (F::Right, "abcde", &[-2], "cde"),
            (F::Right, "ab", &[-5], ""),
            (F::Right, "ab", &[9], "ab"),
            (F::Substring, "abcdef", &[2], "bcdef"),
            (F::Substring, "abcdef", &[-3], "abcdef"),
            (F::Substring, "abcdef", &[0, 3], "ab"),
            (F::Substring, "abcdef", &[-1, 3], "a"),
            (F::Substring, "abcdef", &[-9, 3], ""),
            (F::Substring, "abcdef", &[3, 2], "cd"),
            (F::Substring, "abc", &[9], ""),
            (F::Substring, "abc", &[2, i64::MAX], "bc"),
            (F::Repeat, "ab", &[3], "ababab"),
            (F::Repeat, "ab", &[-1], ""),
            (F::Repeat, "", &[i64::MAX], ""),
            (F::Reverse, "abう", &[], "うba"),
            (
                F::Capitals,
                "hi THOMAS o'neil 2nd x_y",
                &[],
                "Hi Thomas O'Neil 2nd X_Y",
            ),
        ]);
        let refused = eval_postgres_function(
            F::Substring,
            &[text("abc"), Value::Int64(2), Value::Int64(-1)],
        );
        assert_eq!(said(refused), "negative substring length not allowed");
    }

    #[test]
    fn a_text_is_filled_to_a_length() {
        for (function, of, length, fill, made) in [
            (F::PadLeft, "hi", 5, "xy", "xyxhi"),
            (F::PadLeft, "héllo", 2, "x", "hé"),
            (F::PadLeft, "hi", 2, "x", "hi"),
            (F::PadLeft, "hi", 5, "", "hi"),
            (F::PadLeft, "hi", -1, "x", ""),
            (F::PadRight, "hi", 5, "xy", "hixyx"),
            (F::PadRight, "hello", 3, "x", "hel"),
        ] {
            let given = [text(of), Value::Int64(length), text(fill)];
            let found = eval_postgres_function(function, &given);
            assert_eq!(found, Ok(text(made)), "{function:?} {of} {length} {fill}");
        }
        check(&[
            (F::PadLeft, "hi", &[4], "  hi"),
            (F::PadRight, "hi", &[4], "hi  "),
        ]);
    }

    #[test]
    fn parts_are_replaced() {
        for (function, of, from, to, made) in [
            (F::Replace, "aXbX", "X", "--", "a--b--"),
            (F::Replace, "aXbX", "X", "", "ab"),
            (F::Replace, "ab", "", "x", "ab"),
            (F::Translate, "12345", "143", "ax", "a2x5"),
        ] {
            let given = [text(of), text(from), text(to)];
            let found = eval_postgres_function(function, &given);
            assert_eq!(found, Ok(text(made)), "{function:?} {of} {from} {to}");
        }
    }

    #[test]
    fn a_part_is_found_or_taken_by_its_number() {
        for (of, part, place) in [("highい", "い", 5), ("a", "z", 0), ("abc", "", 1)] {
            let found = eval_postgres_function(F::Position, &[text(of), text(part)]);
            assert_eq!(found, Ok(Value::Int32(place)), "{of} {part}");
        }
        for (prefix, is) in [("al", true), ("l", false)] {
            let found = eval_postgres_function(F::StartsWith, &[text("alpha"), text(prefix)]);
            assert_eq!(found, Ok(Value::Bool(is)), "{prefix}");
        }
        for (of, between, place, part) in [
            ("a,b,c", ",", 2, "b"),
            ("a,b,c", ",", -1, "c"),
            ("a,b", ",", 5, ""),
            ("a,b", ",", -3, ""),
            ("abc", "", 1, "abc"),
            ("abc", "", -1, "abc"),
            ("abc", "", 2, ""),
        ] {
            let given = [text(of), text(between), Value::Int64(place)];
            let found = eval_postgres_function(F::SplitPart, &given);
            assert_eq!(found, Ok(text(part)), "{of} {between} {place}");
        }
        let given = [text("a"), text(","), Value::Int64(0)];
        let refused = eval_postgres_function(F::SplitPart, &given);
        assert_eq!(said(refused), "field position must not be zero");
    }

    #[test]
    fn a_text_is_split_into_an_array() {
        let (a, b, none) = (Some("a"), Some("b"), None);
        let comma = || text(",");
        for (rest, parts) in [
            (vec![text("a,b,,a"), comma()], list(&[a, b, Some(""), a])),
            (
                vec![text("a,b,,a"), comma(), text("")],
                list(&[a, b, none, a]),
            ),
            (vec![text("a,b"), comma(), Value::Null], list(&[a, b])),
            (vec![text(""), comma()], list(&[])),
            (vec![text("ab"), Value::Null], list(&[a, b])),
            (vec![text("ab"), Value::Null, text("b")], list(&[a, none])),
            (vec![text("ab"), text("")], list(&[Some("ab")])),
            (vec![Value::Null, comma()], Value::Null),
        ] {
            let shown = format!("{rest:?}");
            let found = eval_postgres_function(F::Split, &rest);
            assert_eq!(found, Ok(parts), "{shown}");
        }
    }

    #[test]
    fn texts_are_made_of_what_is_no_null() {
        let some = [
            text("a"),
            Value::Null,
            Value::Int64(1),
            Value::Bool(true),
            Value::Bool(false),
        ];
        let found = eval_postgres_function(F::Concat, &some);
        assert_eq!(found, Ok(text("a1tf")));
        let mut given = vec![text(", ")];
        given.extend(some);
        let found = eval_postgres_function(F::ConcatBetween, &given);
        assert_eq!(found, Ok(text("a, 1, t, f")));
        let found = eval_postgres_function(F::Concat, &[Value::Null]);
        assert_eq!(found, Ok(text("")));
        let found = eval_postgres_function(F::ConcatBetween, &[Value::Null, text("a")]);
        assert_eq!(found, Ok(Value::Null));
    }

    #[test]
    fn a_row_quotes_the_values_that_want_it() {
        for (values, wanted) in [
            (vec![], "()"),
            (vec![Value::Null], "()"),
            (vec![Value::Null, Value::Null], "(,)"),
            (vec![text("")], "(\"\")"),
            (vec![Value::Int64(1), Value::Bool(true)], "(1,t)"),
            (vec![text("a b"), text("é'{}")], "(\"a b\",é'{})"),
            (
                ["\t", "\n", "\u{b}", "(", ")", ","].map(text).to_vec(),
                "(\"\t\",\"\n\",\"\u{b}\",\"(\",\")\",\",\")",
            ),
            (vec![text("a\"b"), text("a\\b")], "(\"a\"\"b\",\"a\\\\b\")"),
            (
                vec![Value::List(vec![Value::Int64(1), Value::Int64(2)])],
                "(\"{1,2}\")",
            ),
        ] {
            let found = eval_postgres_function(F::Record, &values);
            assert_eq!(found, Ok(text(wanted)));
        }
        let found = eval_postgres_function(F::Unescaped, &[text("\\0061b")]);
        assert_eq!(found, Ok(text("ab")));
        let found = eval_postgres_function(F::Unescaped, &[text("\\006")]);
        assert!(found.is_err());
        let found = eval_postgres_function(F::Unescaped, &[Value::Null]);
        assert_eq!(found, Ok(Value::Null));
    }

    #[test]
    fn a_value_is_cast_to_what_postgresql_writes() {
        let price = Value::Decimal("1.5".parse().expect("a decimal"));
        for (given, made) in [
            (vec![Value::Bool(true)], "true"),
            (vec![price.clone()], "1.5"),
            (vec![price.clone(), Value::Int64(2)], "1.50"),
            (
                vec![
                    Value::List(vec![price.clone(), Value::Null]),
                    Value::Int64(2),
                ],
                "{1.50,NULL}",
            ),
            (vec![Value::LocalDateTime(0, 0)], "1970-01-01 00:00:00"),
            (vec![text("a")], "a"),
        ] {
            let found = eval_postgres_function(F::Written, &given);
            assert_eq!(found, Ok(text(made)), "{given:?}");
        }
        let null = eval_postgres_function(F::Written, &[Value::Null]);
        assert_eq!(null, Ok(Value::Null));
        let record = eval_postgres_function(F::Written, &[Value::Record(Vec::new())]);
        assert_eq!(record, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn a_letter_has_a_number() {
        for (of, number) in [("x", 120), ("あい", 12354), ("", 0)] {
            let found = eval_postgres_function(F::LetterNumber, &[text(of)]);
            assert_eq!(found, Ok(Value::Int32(number)), "{of}");
        }
        let letter = |number| eval_postgres_function(F::Letter, &[Value::Int64(number)]);
        assert_eq!(letter(12354), Ok(text("あ")));
        for (number, why) in [
            (0, "null character not permitted"),
            (-1, "character number must be positive"),
            (0xD800, "requested character not valid for encoding: 55296"),
        ] {
            assert_eq!(said(letter(number)), why);
        }
    }

    #[test]
    fn a_text_grows_only_so_long() {
        let longest = i64::try_from(LONGEST).expect("a length");
        let long = eval_postgres_function(F::Repeat, &[text("a"), Value::Int64(longest)]);
        assert!(long.is_ok(), "as long as may be");
        for (function, given) in [
            (F::Repeat, vec![text("a"), Value::Int64(longest + 1)]),
            (F::Repeat, vec![text("ab"), Value::Int64(i64::MAX)]),
            (F::PadLeft, vec![text("a"), Value::Int64(longest)]),
            (F::PadRight, vec![text("a"), Value::Int64(i64::MAX)]),
            (
                F::Replace,
                vec![
                    text(&"a".repeat(5_000)),
                    text("a"),
                    text(&"b".repeat(5_000)),
                ],
            ),
            (
                F::ReplaceMatch,
                vec![
                    text(&"a".repeat(5_000)),
                    text("a"),
                    text(&"b".repeat(5_000)),
                    text("g"),
                ],
            ),
        ] {
            let found = eval_postgres_function(function, &given);
            let refused = Err(ExprEvaluationError::NumericOverflow);
            assert!(found == refused, "{function:?}");
        }
    }

    #[test]
    fn a_template_has_room_for_values() {
        let all = ["a b", "C d", "it's"].map(text);
        let format = |template: &str, rest: &[Value]| {
            let given = [&[text(template)], &all[..], rest].concat();
            eval_postgres_function(F::Format, &given)
        };
        let (null, five) = (Value::Null, Value::Int64(5));
        for (template, rest, made) in [
            (
                "%s-%I-%L-%%-%2$s-%-5s|%5s|",
                vec![null.clone(), Value::Int64(1)],
                "a b-\"C d\"-'it''s'-%-C d-it's |     |",
            ),
            ("%4$L %4$s.", vec![null.clone()], "NULL ."),
            ("%4$s", vec![Value::Bool(true)], "t"),
            ("%s é%s", vec![], "a b éC d"),
            ("none", vec![], "none"),
        ] {
            assert_eq!(format(template, &rest), Ok(text(made)), "{template}");
        }
        for (template, width, made) in [
            ("%*s|", five.clone(), "    x|"),
            ("%-*s|", five, "x    |"),
            ("%*s|", Value::Int64(-3), "x  |"),
            ("%*s|", null, "x|"),
        ] {
            let found = eval_postgres_function(F::Format, &[text(template), width, text("x")]);
            assert_eq!(found, Ok(text(made)), "{template}");
        }
        for template in ["%", "%d", "%4$I", "%0$s", "%5$s", "%99999999999s"] {
            assert!(format(template, &[Value::Null]).is_err(), "{template}");
        }
    }

    #[test]
    fn a_value_is_quoted_for_a_statement() {
        let quote = |function, value: Value| eval_postgres_function(function, &[value]);
        for (value, made) in [
            (text("a'b"), "'a''b'"),
            (text("a'b\\c"), "E'a''b\\\\c'"),
            (Value::Int64(12), "'12'"),
            (Value::Bool(true), "'true'"),
        ] {
            assert_eq!(quote(F::QuoteLiteral, value.clone()), Ok(text(made)));
            assert_eq!(quote(F::QuoteNullable, value), Ok(text(made)));
        }
        assert_eq!(quote(F::QuoteLiteral, Value::Null), Ok(Value::Null));
        assert_eq!(quote(F::QuoteNullable, Value::Null), Ok(text("NULL")));
    }

    #[test]
    fn a_number_has_the_bits_of_its_type() {
        for (number, made) in [
            (Value::Int32(255), "ff"),
            (Value::Int32(-1), "ffffffff"),
            (Value::Int64(-1), "ffffffffffffffff"),
            (Value::Int64(4_294_967_296), "100000000"),
        ] {
            let found = eval_postgres_function(F::Hexadecimal, &[number]);
            assert_eq!(found, Ok(text(made)));
        }
        assert!(eval_postgres_function(F::Hexadecimal, &[text("1")]).is_err());
    }

    #[test]
    fn a_text_is_laid_over_another() {
        for (by, places, made) in [
            ("X", vec![3], "abXdef"),
            ("XYZ", vec![3, 1], "abXYZdef"),
            ("zz", vec![2, 0], "azzbcdef"),
            ("XY", vec![6], "abcdeXY"),
            ("X", vec![9], "abcdefX"),
        ] {
            let mut given = vec![text("abcdef"), text(by)];
            given.extend(places.into_iter().map(Value::Int64));
            let found = eval_postgres_function(F::Overlaid, &given);
            assert_eq!(found, Ok(text(made)), "{by}");
        }
        let given = [text("abc"), text("x"), Value::Int64(0)];
        assert!(eval_postgres_function(F::Overlaid, &given).is_err());
    }
}
