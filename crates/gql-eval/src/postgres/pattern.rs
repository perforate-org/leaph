//! What regular expressions find in a text. The time it takes is that of the text by that of the
//! pattern at most.

use std::cell::RefCell;

use leaph_gql::Value;
use regex_lite::{Captures, Regex, RegexBuilder};

use super::{INVALID, text};
use crate::scalar::ExprEvaluationError;

/// Whether upper and lower case are told apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Case {
    /// They are.
    Sensitive,
    /// They are the same.
    Insensitive,
}

/// Which of the matches are replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    First,
    Every,
}

thread_local! {
    /// The pattern that a text was matched against last: the next one, of another row, is most
    /// often matched against the same.
    static LAST: RefCell<Option<(Case, String, Regex)>> = const { RefCell::new(None) };
}

/// What `of` makes of `pattern`.
fn with<T>(
    pattern: &str,
    case: Case,
    of: impl FnOnce(&Regex) -> T,
) -> Result<T, ExprEvaluationError> {
    LAST.with_borrow_mut(|last| {
        let is_last = |(by, of, _): &(Case, String, Regex)| *by == case && of.as_str() == pattern;
        if !last.as_ref().is_some_and(is_last) {
            let read = RegexBuilder::new(pattern)
                .case_insensitive(case == Case::Insensitive)
                .build();
            *last = Some((case, pattern.to_owned(), read.map_err(|_| INVALID)?));
        }
        let found = last.as_ref().map(|(_, _, read)| of(read));
        found.ok_or(INVALID)
    })
}

/// Whether `pattern` is found in `text`.
pub(super) fn matches(text: &str, pattern: &str, case: Case) -> Result<bool, ExprEvaluationError> {
    with(pattern, case, |pattern| pattern.is_match(text))
}

/// What `pattern` finds first in `text`: what is in its first parentheses, if it has any.
pub(super) fn found(text: &str, pattern: &str) -> Result<Option<String>, ExprEvaluationError> {
    with(pattern, Case::Sensitive, |pattern| {
        let found = pattern.captures(text)?;
        let place = usize::from(found.len() > 1);
        found.get(place).map(|found| found.as_str().to_owned())
    })
}

/// What `flags` say: a `g` that every match counts, and an `i` that either case does.
fn told(flags: &str) -> Result<(Case, Which), ExprEvaluationError> {
    let (mut case, mut which) = (Case::Sensitive, Which::First);
    for flag in flags.chars() {
        match flag {
            'g' => which = Which::Every,
            'i' => case = Case::Insensitive,
            'c' => case = Case::Sensitive,
            _ => return Err(INVALID),
        }
    }
    Ok((case, which))
}

/// What `pattern` finds first in `text`, as an array of what is in each of its parentheses, or of
/// all of it where there are none; NULL where it finds nothing.
pub(super) fn parts(text: &str, pattern: &str, flags: &str) -> Result<Value, ExprEvaluationError> {
    let (case, Which::First) = told(flags)? else {
        return Err(INVALID);
    };
    with(pattern, case, |pattern| {
        let Some(found) = pattern.captures(text) else {
            return Value::Null;
        };
        let first = usize::from(found.len() > 1);
        let parts = found
            .iter()
            .skip(first)
            .map(|part| part.map_or(Value::Null, |part| Value::Text(part.as_str().to_owned())));
        Value::List(parts.collect())
    })
}

/// The parts of `text` between what `pattern` finds. Nothing that it finds at an end or right
/// after another cuts it.
pub(super) fn split(text: &str, pattern: &str, flags: &str) -> Result<Value, ExprEvaluationError> {
    let (case, Which::First) = told(flags)? else {
        return Err(INVALID);
    };
    with(pattern, case, |pattern| {
        let mut parts = Vec::new();
        let mut end = 0;
        for found in pattern.find_iter(text) {
            if found.is_empty() && (found.start() == end || found.start() == text.len()) {
                continue;
            }
            let part = text.get(end..found.start()).unwrap_or_default();
            parts.push(Value::Text(part.to_owned()));
            end = found.end();
        }
        parts.push(Value::Text(text.get(end..).unwrap_or_default().to_owned()));
        Value::List(parts)
    })
}

/// `text` with `by` in the place of what `pattern` finds: of the first, or of each where `flags`
/// has a `g`. An `i` there is for either case.
pub(super) fn replaced(
    text: &str,
    pattern: &str,
    by: &str,
    flags: &str,
) -> Result<String, ExprEvaluationError> {
    let (case, which) = told(flags)?;
    with(pattern, case, |pattern| {
        let mut whole = String::with_capacity(text.len());
        let mut end = 0;
        for captures in pattern.captures_iter(text) {
            let Some(found) = captures.get(0) else {
                break;
            };
            whole.push_str(text.get(end..found.start()).unwrap_or_default());
            fill(&mut whole, by, &captures);
            text::bounded(&whole)?;
            end = found.end();
            if which == Which::First {
                break;
            }
        }
        whole.push_str(text.get(end..).unwrap_or_default());
        Ok(whole)
    })?
}

/// Adds `by` to `whole`, in which `\1` is what the first parentheses found, and `\&` all of it.
fn fill(whole: &mut String, by: &str, found: &Captures<'_>) {
    let mut letters = by.chars();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            whole.push(letter);
            continue;
        }
        let group = |place: usize| found.get(place).map_or("", |found| found.as_str());
        match letters.next() {
            Some('&') => whole.push_str(group(0)),
            Some(digit @ '1'..='9') => {
                let place = digit
                    .to_digit(10)
                    .and_then(|place| usize::try_from(place).ok());
                whole.push_str(place.map_or("", group));
            }
            Some('\\') | None => whole.push('\\'),
            Some(other) => whole.extend(['\\', other]),
        }
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    fn texts(all: &[&str]) -> Vec<Value> {
        all.iter()
            .map(|one| Value::Text((*one).to_owned()))
            .collect()
    }

    #[test]
    fn what_a_pattern_finds_is_replaced() {
        for (given, made) in [
            (vec!["abab", "b", "-"], "a-ab"),
            (vec!["abab", "b", "-", "g"], "a-a-"),
            (vec!["foobarbaz", "b(..)", "X\\1Y", "g"], "fooXarYXazY"),
            (vec!["foobarbaz", "b..", "[\\&]"], "foo[bar]baz"),
            (vec!["FOO", "o", "x", "gi"], "Fxx"),
            (vec!["FOO", "o", "x", "gic"], "FOO"),
            (vec!["abc", "", "-", "g"], "-a-b-c-"),
            (vec!["abc", "(z)?b", "[\\1]"], "a[]c"),
            (vec!["abc", "b", "\\q"], "a\\qc"),
            (vec!["abc", "b", "\\\\"], "a\\c"),
            (vec!["abc", "b", "x\\"], "ax\\c"),
        ] {
            let found = eval_postgres_function(PostgresFunction::ReplaceMatch, &texts(&given));
            assert_eq!(found, Ok(Value::Text(made.to_owned())), "{given:?}");
        }
        for given in [vec!["a", "(", "b"], vec!["a", "a", "b", "z"]] {
            let found = eval_postgres_function(PostgresFunction::ReplaceMatch, &texts(&given));
            assert_eq!(found, Err(ExprEvaluationError::InvalidValue), "{given:?}");
        }
    }

    #[test]
    fn what_a_pattern_finds_is_a_part() {
        for (given, part) in [
            (["foobar", "o.b"], Some("oob")),
            (["foobar", "o(.)b"], Some("o")),
            (["foobar", "o(z)?b"], None),
            (["foobar", "z"], None),
        ] {
            let found = eval_postgres_function(PostgresFunction::Substring, &texts(&given));
            let part = part.map_or(Value::Null, |part| Value::Text(part.to_owned()));
            assert_eq!(found, Ok(part), "{given:?}");
        }
    }

    #[test]
    fn the_parts_of_a_match_are_an_array() {
        for (given, made) in [
            (vec!["foobar", "(o)(.)"], Some(vec!["o", "o"])),
            (vec!["foo", "o"], Some(vec!["o"])),
            (vec!["foo", "x"], None),
            (vec!["fooBAR", "b(a)", "i"], Some(vec!["A"])),
        ] {
            let found = eval_postgres_function(PostgresFunction::Match, &texts(&given));
            let made = made.map_or(Value::Null, |made| Value::List(texts(&made)));
            assert_eq!(found, Ok(made), "{given:?}");
        }
        let found = eval_postgres_function(PostgresFunction::Match, &texts(&["a", "(b)|a"]));
        assert_eq!(found, Ok(Value::List(vec![Value::Null])));
    }

    #[test]
    fn a_text_is_cut_where_a_pattern_is() {
        for (given, made) in [
            (vec!["a1b2c", "\\d"], vec!["a", "b", "c"]),
            (vec!["1a1", "\\d"], vec!["", "a", ""]),
            (vec!["abc", ""], vec!["a", "b", "c"]),
            (vec!["hello  world", "\\s+"], vec!["hello", "world"]),
            (vec!["aXbxc", "x", "i"], vec!["a", "b", "c"]),
            (vec!["abc", "x"], vec!["abc"]),
            (vec!["", "x"], vec![""]),
        ] {
            let found = eval_postgres_function(PostgresFunction::SplitByMatch, &texts(&given));
            assert_eq!(found, Ok(Value::List(texts(&made))), "{given:?}");
        }
        for function in [PostgresFunction::Match, PostgresFunction::SplitByMatch] {
            for given in [vec!["a", "a", "g"], vec!["a", "("]] {
                let refused = eval_postgres_function(function, &texts(&given));
                assert_eq!(refused, Err(ExprEvaluationError::InvalidValue), "{given:?}");
            }
        }
    }
}
