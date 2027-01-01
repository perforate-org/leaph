//! What regular expressions find in a text. The time it takes is that of the text by that of the
//! pattern at most.

use std::cell::RefCell;
use std::ops::Range;

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;
use regex_lite::{Captures, Regex, RegexBuilder};

use super::{INVALID, flags_of, text};
use crate::json::integer;
use crate::scalar::ExprEvaluationError;
use crate::wrong::{Undefined, Unknown};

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
                .dot_matches_new_line(true)
                .build();
            *last = Some((
                case,
                pattern.to_owned(),
                read.map_err(|why| Unknown::Pattern(plainly(why.to_string())).error())?,
            ));
        }
        let found = last.as_ref().map(|(_, _, read)| of(read));
        found.ok_or(INVALID)
    })
}

/// What `function` makes of a text and a pattern, if it is one of theirs.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let of = match function {
        PostgresFunction::MatchCount => count,
        PostgresFunction::MatchedPart => part,
        PostgresFunction::MatchedPlace => place,
        PostgresFunction::IsMatch => |text: &str, pattern: &str, rest: &[Value]| {
            let case = of_one(flags_of(rest)?, "regexp_like")?;
            matches(text, pattern, case).map(Value::Bool)
        },
        PostgresFunction::EveryMatch => {
            |text: &str, pattern: &str, rest: &[Value]| every(text, pattern, flags_of(rest)?)
        }
        PostgresFunction::Similar => |text: &str, pattern: &str, rest: &[Value]| {
            let pattern = of_sql(
                pattern,
                flags_of(rest).map(Some)?.filter(|_| !rest.is_empty()),
            )?;
            matches(text, &pattern, Case::Sensitive).map(Value::Bool)
        },
        _ => return None,
    };
    Some(match arguments {
        [Value::Text(text), Value::Text(pattern), rest @ ..] => of(text, pattern, rest),
        _ => Err(INVALID),
    })
}

/// What `pattern` finds in `text` from the byte `from` on, one after the other. After what is
/// nothing it goes on behind the next letter, and after any other where that ends.
fn each<'t>(pattern: &Regex, text: &'t str, from: usize) -> impl Iterator<Item = Captures<'t>> {
    let mut from = Some(from);
    std::iter::from_fn(move || {
        let start = from.take()?;
        let found = pattern.captures_at(text, start)?;
        let whole = found.get(0)?;
        from = if whole.is_empty() {
            let next = text.get(whole.end()..).and_then(|rest| rest.chars().next());
            next.map(|next| whole.end() + next.len_utf8())
        } else {
            Some(whole.end())
        };
        Some(found)
    })
}

/// How often `pattern` is found in `text`, from the letter on that `rest` begins with.
fn count(text: &str, pattern: &str, rest: &[Value]) -> Result<Value, ExprEvaluationError> {
    let (first, flags) = match rest {
        [] => (1, rest),
        [first, flags @ ..] => (integer(first).ok_or(INVALID)?, flags),
    };
    let case = of_one(flags_of(flags)?, "regexp_count")?;
    let Some(start) = start_of(text, first)? else {
        return Ok(Value::Int32(0));
    };
    let count = with(pattern, case, |pattern| each(pattern, text, start).count())?;
    let count = i32::try_from(count).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(count))
}

/// The byte that the letter at the place `first` of `text`, from 1, begins at, or the end right
/// after the last; `None` behind that.
fn start_of(text: &str, first: i64) -> Result<Option<usize>, ExprEvaluationError> {
    let before = before(first)?;
    let starts = text.char_indices().map(|(start, _)| start);
    Ok(starts.chain([text.len()]).nth(before))
}

/// How many are before the one at `place`, from 1.
fn before(place: i64) -> Result<usize, ExprEvaluationError> {
    let place = usize::try_from(place).ok();
    place.and_then(|place| place.checked_sub(1)).ok_or(INVALID)
}

/// The integer at `place` in `rest`, or `other` where there is none.
fn or(rest: &[Value], place: usize, other: i64) -> Result<i64, ExprEvaluationError> {
    let given = rest.get(place);
    given.map_or(Ok(other), |given| integer(given).ok_or(INVALID))
}

/// Where in `text` is what `pattern` finds, from the letter on that `rest` begins with, for the
/// time that comes next there. With `more`, what follows that in the call: the flags, and the
/// number of the parentheses that it is about. The call is of the function `name`.
fn nth(
    (text, pattern): (&str, &str),
    rest: &[Value],
    more: &[Value],
    name: &'static str,
) -> Result<Option<Range<usize>>, ExprEvaluationError> {
    let case = of_one(flags_of(more.get(..1).unwrap_or_default())?, name)?;
    let which = before(or(rest, 1, 1)?)?;
    let parentheses = usize::try_from(or(more, 1, 0)?).map_err(|_| INVALID)?;
    let Some(start) = start_of(text, or(rest, 0, 1)?)? else {
        return Ok(None);
    };
    with(pattern, case, |pattern| {
        let found = each(pattern, text, start).nth(which)?;
        found.get(parentheses).map(|found| found.range())
    })
}

/// `regexp_substr(text, pattern, …)`: NULL where nothing is found.
fn part(text: &str, pattern: &str, rest: &[Value]) -> Result<Value, ExprEvaluationError> {
    let found = nth(
        (text, pattern),
        rest,
        rest.get(2..).unwrap_or_default(),
        "regexp_substr",
    )?;
    let part = found.and_then(|found| text.get(found));
    Ok(part.map_or(Value::Null, |part| Value::Text(part.to_owned())))
}

/// `regexp_instr(text, pattern, …)`: 0 where nothing is found.
fn place(text: &str, pattern: &str, rest: &[Value]) -> Result<Value, ExprEvaluationError> {
    let side = or(rest, 2, 0)?;
    if !(0..=1).contains(&side) {
        return Err(INVALID);
    }
    let found = nth(
        (text, pattern),
        rest,
        rest.get(3..).unwrap_or_default(),
        "regexp_instr",
    )?;
    let place = found.and_then(|found| {
        let end = if side == 0 { found.start } else { found.end };
        text.get(..end)
    });
    let place = place.map_or(0, |before| before.chars().count().saturating_add(1));
    let place = i32::try_from(place).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(place))
}

/// What [`parts`] gives of the first that `pattern` finds in `text`, or of each where `flags` has
/// a `g`.
fn every(text: &str, pattern: &str, flags: &str) -> Result<Value, ExprEvaluationError> {
    let (case, which) = told(flags)?;
    let most = match which {
        Which::First => 1,
        Which::Every => usize::MAX,
    };
    with(pattern, case, |pattern| {
        let all = each(pattern, text, 0).take(most);
        Value::List(all.map(|found| parts_of(&found)).collect())
    })
}

/// The regular expression for `pattern`, one of `SIMILAR TO`, in which `escape` is before a letter
/// that stands for itself: a backslash unless another is given, and none if that is nothing.
fn of_sql(pattern: &str, escape: Option<&str>) -> Result<String, ExprEvaluationError> {
    let mut letters = escape.unwrap_or("\\").chars();
    let (escape, None) = (letters.next(), letters.next()) else {
        return Err(Undefined::EscapeString.error());
    };
    let mut whole = String::from("^(?:");
    let mut place = Place::Outside;
    let mut rest = pattern.chars();
    while let Some(letter) = rest.next() {
        if Some(letter) == escape {
            // One at the end is before nothing.
            let Some(letter) = rest.next() else {
                break;
            };
            if letter.is_ascii_alphanumeric() {
                whole.extend(['\\', letter]);
            } else {
                whole.push_str(&regex_lite::escape(letter.encode_utf8(&mut [0; 4])));
            }
            continue;
        }
        match (place, letter) {
            (_, '\\') | (Place::Outside, '.' | '^' | '$') => whole.extend(['\\', letter]),
            (Place::Outside, '%') => whole.push_str(".*"),
            (Place::Outside, '_') => whole.push('.'),
            (Place::Outside, '(') => whole.push_str("(?:"),
            (_, letter) => whole.push(letter),
        }
        place = match (place, letter) {
            (Place::Outside, '[') => Place::Brackets,
            (Place::Brackets, ']') => Place::Outside,
            _ => place,
        };
    }
    whole.push_str(")$");
    Ok(whole)
}

/// Where a letter of a pattern is.
#[derive(Clone, Copy)]
enum Place {
    /// In the brackets around the letters that one may be.
    Brackets,
    Outside,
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
            other => return Err(Unknown::Flag(other).error()),
        }
    }
    Ok((case, which))
}

/// What `flags` say to the function `name`, which finds one match and never every.
fn of_one(flags: &str, name: &'static str) -> Result<Case, ExprEvaluationError> {
    match told(flags)? {
        (case, Which::First) => Ok(case),
        (_, Which::Every) => Err(Unknown::Global(name).error()),
    }
}

/// What `pattern` finds first in `text`, as an array of what is in each of its parentheses, or of
/// all of it where there are none; NULL where it finds nothing.
pub(super) fn parts(text: &str, pattern: &str, flags: &str) -> Result<Value, ExprEvaluationError> {
    let case = of_one(flags, "regexp_match")?;
    with(pattern, case, |pattern| {
        let found = pattern.captures(text);
        found.map_or(Value::Null, |found| parts_of(&found))
    })
}

/// What is in each of the parentheses of `found`, or all of it where there are none.
fn parts_of(found: &Captures<'_>) -> Value {
    let first = usize::from(found.len() > 1);
    let parts = found.iter().skip(first);
    let parts =
        parts.map(|part| part.map_or(Value::Null, |part| Value::Text(part.as_str().to_owned())));
    Value::List(parts.collect())
}

/// The parts of `text` between what `pattern` finds. Nothing that it finds at an end or right
/// after another cuts it.
pub(super) fn split(text: &str, pattern: &str, flags: &str) -> Result<Value, ExprEvaluationError> {
    let case = of_one(flags, "regexp_split_to_array")?;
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
        for captures in each(pattern, text, 0) {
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

/// `why` a pattern is none, in the words of PostgreSQL where it has any for that.
fn plainly(why: String) -> String {
    let same = match why.as_str() {
        "found open group without closing ')'" | "found closing ')' without matching '('" => {
            "parentheses () not balanced"
        }
        "found unclosed character class"
        | "non-empty character class has no closing bracket"
        | "non-empty character class has no closing bracket after dash"
        | "negated character class has no closing bracket"
        | "character class begins with literal ']' but has no closing bracket" => {
            "brackets [] not balanced"
        }
        "invalid range in character class" => "invalid character range",
        "uncounted repetition operator must be applied to a sub-expression"
        | "counted repetition operator must be applied to a sub-expression" => {
            "quantifier operand invalid"
        }
        "found counted repetition with a min bigger than its max" => "invalid repetition count(s)",
        "found incomplete and unclosed counted repetition operator"
        | "found counted repetition operator with a comma that is unclosed"
        | "found counted repetition with min and max that is unclosed" => "braces {} not balanced",
        "saw start of escape sequence, but saw end of pattern before it finished"
        | "unrecognized escape sequence"
        | "invalid escape sequence in character class"
        | "expected hexadecimal number in braces, but got non-hex digit" => {
            "invalid escape \\ sequence"
        }
        _ => return why,
    };
    same.to_owned()
}

#[cfg(test)]
mod tests {
    use crate::wrong::said;
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;

    /// What is said of a pattern that is not closed.
    const UNCLOSED: &str = "invalid regular expression: parentheses () not balanced";

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    fn texts(all: &[&str]) -> Vec<Value> {
        all.iter()
            .map(|one| Value::Text((*one).to_owned()))
            .collect()
    }

    #[test]
    fn what_is_wrong_with_a_pattern_is_in_the_words_of_postgresql() {
        let (group, class) = ("parentheses () not balanced", "brackets [] not balanced");
        let (operand, count) = ("quantifier operand invalid", "invalid repetition count(s)");
        let (brace, escape) = ("braces {} not balanced", "invalid escape \\ sequence");
        for (pattern, why) in [
            ("(a", group),
            ("a)", group),
            ("[", class),
            ("[a", class),
            ("[a-", class),
            ("[^", class),
            ("[]a", class),
            ("[b-a]", "invalid character range"),
            ("*", operand),
            ("(+a)", operand),
            ("{2}", operand),
            ("a{2,1}", count),
            ("a{1", brace),
            ("a{1,", brace),
            ("a{1,2", brace),
            ("a\\", escape),
            ("\\j", escape),
            ("[\\j]", escape),
            ("\\x{zz}", escape),
            // Those that are not read here are not wrong to PostgreSQL.
            ("(a)\\1", "backreferences are not supported"),
        ] {
            let found =
                eval_postgres_function(PostgresFunction::ReplaceMatch, &texts(&["a", pattern, ""]));
            let whole = format!("invalid regular expression: {why}");
            assert_eq!(said(found), whole, "{pattern}");
        }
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
            (vec!["aab", "a*", "x", "g"], "xxbx"),
            (vec!["a\nb", "a.b", "x"], "x"),
            (vec!["abc", "(z)?b", "[\\1]"], "a[]c"),
            (vec!["abc", "b", "\\q"], "a\\qc"),
            (vec!["abc", "b", "\\\\"], "a\\c"),
            (vec!["abc", "b", "x\\"], "ax\\c"),
        ] {
            let found = eval_postgres_function(PostgresFunction::ReplaceMatch, &texts(&given));
            assert_eq!(found, Ok(Value::Text(made.to_owned())), "{given:?}");
        }
        for (given, why) in [
            (vec!["a", "(", "b"], UNCLOSED),
            (
                vec!["a", "a", "b", "z"],
                "invalid regular expression option: \"z\"",
            ),
        ] {
            let found = eval_postgres_function(PostgresFunction::ReplaceMatch, &texts(&given));
            assert_eq!(said(found), why, "{given:?}");
        }
    }

    fn mixed(given: &[&str], first: i64, flags: &[&str]) -> Vec<Value> {
        [texts(given), vec![Value::Int64(first)], texts(flags)].concat()
    }

    #[test]
    fn what_a_pattern_finds_is_counted() {
        let count = |given: &[Value]| eval_postgres_function(PostgresFunction::MatchCount, given);
        for (given, made) in [
            (texts(&["aab", "a*"]), 3),
            (mixed(&["abcabc", "b"], 3, &[]), 1),
            (mixed(&["ABab", "a"], 1, &["i"]), 2),
            (mixed(&["aab", "^a"], 2, &[]), 0),
            (mixed(&["\u{e9}a", "a"], 2, &[]), 1),
            (mixed(&["ab", ""], 3, &[]), 1),
            (mixed(&["ab", ""], 4, &[]), 0),
        ] {
            assert_eq!(count(&given), Ok(Value::Int32(made)), "{given:?}");
        }
        for given in [
            mixed(&["a", "a"], 0, &[]),
            vec![Value::Int64(1), Value::Int64(1)],
        ] {
            let refused = count(&given);
            assert_eq!(refused, Err(ExprEvaluationError::InvalidValue), "{given:?}");
        }
        for (given, is) in [(vec!["Ab", "a"], false), (vec!["Ab", "a", "i"], true)] {
            let found = eval_postgres_function(PostgresFunction::IsMatch, &texts(&given));
            assert_eq!(found, Ok(Value::Bool(is)), "{given:?}");
        }
    }

    #[test]
    fn each_match_has_its_parts() {
        for (given, made) in [
            (
                vec!["a1b22", "([a-z])(\\d+)", "g"],
                vec![vec!["a", "1"], vec!["b", "22"]],
            ),
            (vec!["a1b22", "\\d+"], vec![vec!["1"]]),
            (vec!["a1b22", "x"], vec![]),
        ] {
            let found = eval_postgres_function(PostgresFunction::EveryMatch, &texts(&given));
            let made = made.iter().map(|parts| Value::List(texts(parts)));
            assert_eq!(found, Ok(Value::List(made.collect())), "{given:?}");
        }
    }

    #[test]
    fn a_pattern_of_sql_is_all_of_a_text() {
        for (given, is) in [
            (vec!["abc", "a%"], true),
            (vec!["abc", "_b_"], true),
            (vec!["abc", "b"], false),
            (vec!["abc", "(a|x)bc"], true),
            (vec!["a.c", "a.c"], true),
            (vec!["abc", "a.c"], false),
            (vec!["a%", "a\\%"], true),
            (vec!["ab", "a\\%"], false),
            (vec!["a%", "a#%", "#"], true),
            (vec!["a\\", "a\\", ""], true),
            (vec!["a1", "a\\d"], true),
            (vec!["b", "[a-c]"], true),
            (vec!["%", "[%_]"], true),
            (vec!["x", "[%_]"], false),
            (vec!["$x", "[$]_"], true),
            (vec!["abab", "(ab)+"], true),
            (vec!["a", "a|b"], true),
            (vec!["a", "a\\"], true),
            (vec!["ab", "a|b"], false),
        ] {
            let found = eval_postgres_function(PostgresFunction::Similar, &texts(&given));
            assert_eq!(found, Ok(Value::Bool(is)), "{given:?}");
        }
        for (given, why) in [
            (vec!["a", "a", "##"], "invalid escape string"),
            (vec!["a", "("], UNCLOSED),
        ] {
            let refused = eval_postgres_function(PostgresFunction::Similar, &texts(&given));
            assert_eq!(said(refused), why, "{given:?}");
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
            let refused = eval_postgres_function(function, &texts(&["a", "("]));
            assert_eq!(said(refused), UNCLOSED);
        }
    }

    #[test]
    fn what_finds_one_is_not_asked_for_every_match() {
        for (function, name) in [
            (PostgresFunction::Match, "regexp_match"),
            (PostgresFunction::SplitByMatch, "regexp_split_to_array"),
            (PostgresFunction::IsMatch, "regexp_like"),
        ] {
            let refused = eval_postgres_function(function, &texts(&["a", "a", "g"]));
            let why = format!("{name}() does not support the \"global\" option");
            assert_eq!(said(refused), why);
        }
        let one = || Value::Int64(1);
        for (function, places, name) in [
            (PostgresFunction::MatchCount, 1, "regexp_count"),
            (PostgresFunction::MatchedPart, 2, "regexp_substr"),
            (PostgresFunction::MatchedPlace, 3, "regexp_instr"),
        ] {
            let mut given = texts(&["a", "a"]);
            given.extend((0..places).map(|_| one()));
            given.extend(texts(&["g"]));
            let why = format!("{name}() does not support the \"global\" option");
            assert_eq!(said(eval_postgres_function(function, &given)), why);
        }
    }

    /// What `spelt` has, of which each is an integer or, in quotes, a text.
    fn given(spelt: &[&str]) -> Vec<Value> {
        let value = |spelt: &&str| {
            let number = spelt.parse().map(Value::Int32);
            number.unwrap_or_else(|_| Value::Text(spelt.trim_matches('\'').to_owned()))
        };
        spelt.iter().map(value).collect()
    }

    #[test]
    fn a_part_that_a_pattern_finds_is_there_or_null() {
        // The answers are those of PostgreSQL 16.
        for (spelt, part) in [
            (&["foo123bar", "[0-9]+"][..], Some("123")),
            (&["abcabd", "b.", "1", "2"], Some("bd")),
            (&["abcabd", "b.", "1", "3"], None),
            (&["abcabd", "b.", "3"], Some("bd")),
            (&["abc", "(b)(c)", "1", "1", "''", "2"], Some("c")),
            (&["abc", "(b)(c)", "1", "1", "''", "0"], Some("bc")),
            (&["abc", "(b)(c)", "1", "1", "''", "3"], None),
            (&["ABC", "b", "1", "1", "i"], Some("B")),
            (&["abc", "x"], None),
            (&["abc", "b", "5"], None),
        ] {
            let found = eval_postgres_function(PostgresFunction::MatchedPart, &given(spelt));
            let part = part.map_or(Value::Null, |part| Value::Text(part.to_owned()));
            assert_eq!(found, Ok(part), "{spelt:?}");
        }
        for spelt in [
            &["abc", "b", "0"][..],
            &["abc", "b", "1", "0"],
            &["abc", "b", "1", "1", "''", "-1"],
            &["abc", "b", "x"],
            &["abc", "b", "1", "x"],
        ] {
            let found = eval_postgres_function(PostgresFunction::MatchedPart, &given(spelt));
            assert_eq!(found, Err(ExprEvaluationError::InvalidValue), "{spelt:?}");
        }
    }

    #[test]
    fn the_place_of_what_a_pattern_finds_is_that_of_a_letter() {
        // The answers are those of PostgreSQL 16.
        for (spelt, place) in [
            (&["abcabc", "b."][..], 2),
            (&["abcabc", "b.", "1", "2"], 5),
            (&["abcabc", "b.", "3", "1"], 5),
            (&["abcabc", "b.", "1", "2", "0"], 5),
            (&["abcabc", "b.", "1", "2", "1"], 7),
            (&["ABC", "(b)(c)", "1", "1", "0", "i", "2"], 3),
            (&["abc", "(b)(c)", "1", "1", "1", "''", "1"], 3),
            (&["abc", "x"], 0),
            (&["abc", "(b)", "1", "1", "0", "''", "2"], 0),
            (&["ab", "(x)?b", "1", "1", "0", "''", "1"], 0),
            (&["\u{e9}ab", "b"], 3),
        ] {
            let found = eval_postgres_function(PostgresFunction::MatchedPlace, &given(spelt));
            assert_eq!(found, Ok(Value::Int32(place)), "{spelt:?}");
        }
        for side in ["2", "-1"] {
            let spelt = given(&["abc", "b", "1", "1", side]);
            let found = eval_postgres_function(PostgresFunction::MatchedPlace, &spelt);
            assert_eq!(found, Err(ExprEvaluationError::InvalidValue), "{side}");
        }
    }
}
