//! The full-text search of PostgreSQL.

#[cfg(feature = "languages")]
mod read;

use leaph_gql::Value;
use leaph_gql::postgres::{PostgresFunction, PostgresResult};
use leaph_tsearch::{
    Factors, Malformed, Scaling, TsQuery, TsVector, Weight, Weights, rank, rank_by_covers,
};

use super::INVALID;
use crate::json::integer;
use crate::scalar::ExprEvaluationError;

/// Why a text is not searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a host says each of them by a code of its own"
)]
pub enum NotSearched {
    /// Nothing is known of a language by that name.
    Configuration,
    /// A vector has too many words, or a query too many operators.
    TooLong,
    /// An array has a word that is NULL or empty.
    Word,
    /// A letter is of no weight.
    Letter,
    /// What the weights are worth is not said by four numbers up to 1.
    Weights,
    /// There is no such option, or it cannot be so.
    Option,
}

impl std::fmt::Display for NotSearched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Configuration => "text search configuration does not exist",
            Self::TooLong => "string is too long for tsvector or tsquery",
            Self::Word => "lexeme array may not contain nulls or empty strings",
            Self::Letter => "unrecognized weight",
            Self::Weights => "array of weight must have four numbers of at most 1",
            Self::Option => "unrecognized option of a text search",
        })
    }
}

/// Why it is `of` what `spelt` was to be that it is none.
const fn malformed(why: &Malformed, of: NotSearched) -> ExprEvaluationError {
    ExprEvaluationError::Search(match why {
        Malformed::TooLong(_) | Malformed::TooDeep(_) => NotSearched::TooLong,
        _ => of,
    })
}

const TOO_LONG: ExprEvaluationError = ExprEvaluationError::Search(NotSearched::TooLong);

type Made = Result<Value, ExprEvaluationError>;

/// What `function` makes of `arguments`, if it is one of these.
pub(super) fn made(function: PostgresFunction, arguments: &[Value]) -> Option<Made> {
    let of = function.argument(0, arguments.len());
    Some(match (function, arguments) {
        (PostgresFunction::VectorOfWords, [Value::List(words)]) => vector_of(words),
        (PostgresFunction::VectorQueried, [Value::TsVector(vector), Value::TsQuery(query)]) => {
            Ok(Value::Bool(vector.matches(query)))
        }
        (PostgresFunction::VectorRanked | PostgresFunction::VectorRankedByCovers, arguments) => {
            ranked(function, arguments)
        }
        (function, [Value::TsVector(vector), rest @ ..])
            if of == Some(PostgresResult::TsVector) =>
        {
            of_vector(function, vector, rest)
        }
        (function, [Value::TsQuery(query), rest @ ..]) if of == Some(PostgresResult::TsQuery) => {
            of_query(function, query, rest)
        }
        (function, [Value::Text(language), rest @ ..]) if function.has_language() => {
            of_language(function, language, rest)
        }
        _ => return None,
    })
}

/// What `function` makes of `rest` as the language called `name` has it.
#[cfg(feature = "languages")]
fn of_language(function: PostgresFunction, name: &str, rest: &[Value]) -> Made {
    read::made(function, name, rest)
}

/// Nothing is known of any language.
#[cfg(not(feature = "languages"))]
const fn of_language(_: PostgresFunction, _: &str, _: &[Value]) -> Made {
    Err(ExprEvaluationError::Search(NotSearched::Configuration))
}

/// What `function` makes of `vector` and `rest`.
fn of_vector(function: PostgresFunction, vector: &TsVector, rest: &[Value]) -> Made {
    let kept = |vector| Ok(Value::TsVector(vector));
    match (function, rest) {
        (PostgresFunction::VectorLength, []) => i32::try_from(vector.len())
            .map(Value::Int32)
            .map_err(|_| TOO_LONG),
        (PostgresFunction::VectorStripped, []) => kept(vector.stripped()),
        (PostgresFunction::VectorWords, []) => {
            let words = vector.words();
            let words = words.map(|lexeme| Value::Text(lexeme.word().to_owned()));
            Ok(Value::List(words.collect()))
        }
        (PostgresFunction::VectorWeighted, [weight]) => {
            kept(vector.weighted(letter(weight)?, |_| true))
        }
        (PostgresFunction::VectorWeighted, [weight, Value::List(words)]) => {
            kept(vector.weighted(letter(weight)?, |word| is_among(words, word)))
        }
        (PostgresFunction::VectorWithout, [Value::Text(word)]) => {
            kept(vector.without(|own| own == word))
        }
        (PostgresFunction::VectorWithout, [Value::List(words)]) => {
            kept(vector.without(|word| is_among(words, word)))
        }
        (PostgresFunction::VectorFiltered, [Value::List(letters)]) => {
            let weights = letters.iter().map(letter);
            kept(vector.filtered(weights.collect::<Result<Weights, _>>()?))
        }
        (PostgresFunction::VectorsJoined, [Value::TsVector(next)]) => {
            kept(vector.followed_by(next).map_err(|_| TOO_LONG)?)
        }
        _ => Err(INVALID),
    }
}

/// What `function` makes of `query` and `rest`.
fn of_query(function: PostgresFunction, query: &TsQuery, rest: &[Value]) -> Made {
    let made = match (function, rest) {
        (PostgresFunction::QueryNodes, []) => {
            let count = i32::try_from(query.count());
            return count.map(Value::Int32).map_err(|_| TOO_LONG);
        }
        (PostgresFunction::QueryNeeded, []) => return Ok(Value::Text(query.needed_text())),
        (PostgresFunction::QueryHas, [Value::TsQuery(other)]) => {
            return Ok(Value::Bool(query.names_all_of(other)));
        }
        (PostgresFunction::QueryWithin, [Value::TsQuery(other)]) => {
            return Ok(Value::Bool(other.names_all_of(query)));
        }
        (PostgresFunction::QueryNegated, []) => query.negated(),
        (PostgresFunction::QueryBoth, [Value::TsQuery(other)]) => query.and(other),
        (PostgresFunction::QueryEither, [Value::TsQuery(other)]) => query.or(other),
        (PostgresFunction::QueryThen, [Value::TsQuery(next), distance @ ..]) => {
            let distance = match distance {
                [] => Some(1),
                [distance] => integer(distance).and_then(|distance| i32::try_from(distance).ok()),
                _ => None,
            };
            let made = query.then(distance.ok_or(INVALID)?, next);
            let made = made.map_err(|why| malformed(&why, NotSearched::Option));
            return made.map(Value::TsQuery);
        }
        _ => return Err(INVALID),
    };
    made.map(Value::TsQuery).map_err(|_| TOO_LONG)
}

/// Whether `word` is one of `words`.
fn is_among(words: &[Value], word: &str) -> bool {
    words
        .iter()
        .any(|one| matches!(one, Value::Text(one) if one == word))
}

/// The weight that `value` is the letter of. PostgreSQL has it as one byte, and leaves out the rest.
fn letter(value: &Value) -> Result<Weight, ExprEvaluationError> {
    let Value::Text(letter) = value else {
        return Err(ExprEvaluationError::Search(NotSearched::Letter));
    };
    let weight = letter.chars().next().and_then(Weight::of);
    weight.ok_or(ExprEvaluationError::Search(NotSearched::Letter))
}

/// The vector of `words`, which stood nowhere.
fn vector_of(words: &[Value]) -> Made {
    let words = words.iter().map(|word| match word {
        Value::Text(word) if !word.is_empty() => Ok((word.as_str().into(), Vec::new())),
        _ => Err(ExprEvaluationError::Search(NotSearched::Word)),
    });
    let vector = TsVector::collect(words.collect::<Result<Vec<_>, _>>()?);
    vector.map(Value::TsVector).map_err(|_| TOO_LONG)
}

/// How well a vector goes with a query: `[weights,] vector, query [, how it is scaled]`.
fn ranked(function: PostgresFunction, arguments: &[Value]) -> Made {
    let (factors, rest) = match arguments {
        [Value::List(factors), rest @ ..] => (worth(factors)?, rest),
        rest => (Factors::default(), rest),
    };
    let [Value::TsVector(vector), Value::TsQuery(query), scaling @ ..] = rest else {
        return Err(INVALID);
    };
    let scaling = match scaling {
        [] => 0,
        [scaling] => integer(scaling)
            .and_then(|scaling| i32::try_from(scaling).ok())
            .ok_or(INVALID)?,
        _ => return Err(INVALID),
    };
    let rank = if function == PostgresFunction::VectorRanked {
        rank
    } else {
        rank_by_covers
    };
    let rank = rank(factors, vector, query, Scaling::new(scaling));
    Ok(Value::Float32(rank))
}

/// What each weight is worth, by `factors`, of which the first four count.
fn worth(factors: &[Value]) -> Result<Factors, ExprEvaluationError> {
    let mut all = [0.0; 4];
    let mut said = factors.iter();
    for factor in &mut all {
        let Some(Value::Float32(said)) = said.next() else {
            return Err(ExprEvaluationError::Search(NotSearched::Weights));
        };
        *factor = *said;
    }
    Factors::new(all).map_err(|_| ExprEvaluationError::Search(NotSearched::Weights))
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    #[cfg(feature = "languages")]
    use leaph_gql::ast::ValueType;
    use leaph_gql::postgres::PostgresFunction as F;

    use super::{INVALID, NotSearched, made};
    use crate::scalar::ExprEvaluationError::{self, Search};
    #[cfg(feature = "languages")]
    use crate::wrong::Misspelt;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn vector(spelt: &str) -> Value {
        Value::TsVector(spelt.parse().unwrap())
    }

    fn query(spelt: &str) -> Value {
        Value::TsQuery(spelt.parse().unwrap())
    }

    fn texts(all: &[&str]) -> Value {
        Value::List(all.iter().map(|one| text(one)).collect())
    }

    fn check(all: Vec<(F, Vec<Value>, Result<Value, ExprEvaluationError>)>) {
        for (function, arguments, expected) in all {
            let found = made(function, &arguments);
            assert_eq!(found, Some(expected), "{function:?} of {arguments:?}");
        }
    }

    #[test]
    fn a_vector_is_changed_and_asked() {
        let own = || vector("a:1,2B b:3");
        check(vec![
            (
                F::VectorQueried,
                vec![own(), query("a & b")],
                Ok(Value::Bool(true)),
            ),
            (
                F::VectorQueried,
                vec![own(), query("c")],
                Ok(Value::Bool(false)),
            ),
            (F::VectorLength, vec![own()], Ok(Value::Int32(2))),
            (F::VectorStripped, vec![own()], Ok(vector("a b"))),
            (F::VectorWords, vec![own()], Ok(texts(&["a", "b"]))),
            (
                F::VectorOfWords,
                vec![texts(&["b", "a", "b"])],
                Ok(vector("a b")),
            ),
            (
                F::VectorOfWords,
                vec![texts(&["a", ""])],
                Err(Search(NotSearched::Word)),
            ),
            (
                F::VectorOfWords,
                vec![Value::List(vec![Value::Null])],
                Err(Search(NotSearched::Word)),
            ),
            (
                F::VectorWeighted,
                vec![own(), text("A")],
                Ok(vector("a:1A,2A b:3A")),
            ),
            (
                F::VectorWeighted,
                vec![own(), text("c"), texts(&["b"])],
                Ok(vector("a:1,2B b:3C")),
            ),
            (
                F::VectorWeighted,
                vec![own(), text("e")],
                Err(Search(NotSearched::Letter)),
            ),
            (F::VectorWithout, vec![own(), text("a")], Ok(vector("b:3"))),
            (
                F::VectorWithout,
                vec![own(), texts(&["a", "b"])],
                Ok(vector("")),
            ),
            (
                F::VectorFiltered,
                vec![own(), texts(&["b"])],
                Ok(vector("a:2B")),
            ),
            (
                F::VectorFiltered,
                vec![own(), texts(&["x"])],
                Err(Search(NotSearched::Letter)),
            ),
            (
                F::VectorsJoined,
                vec![own(), vector("a:1")],
                Ok(vector("a:1,2B,4 b:3")),
            ),
            (F::VectorsJoined, vec![own(), text("a")], Err(INVALID)),
        ]);
    }

    #[test]
    fn a_query_is_changed_and_asked() {
        let own = || query("a & !b");
        check(vec![
            (F::QueryNodes, vec![own()], Ok(Value::Int32(4))),
            (F::QueryNeeded, vec![own()], Ok(text("'a'"))),
            (F::QueryNegated, vec![query("a")], Ok(query("!a"))),
            (
                F::QueryBoth,
                vec![own(), query("c")],
                Ok(query("a & !b & c")),
            ),
            (
                F::QueryEither,
                vec![own(), query("c")],
                Ok(query("a & !b | c")),
            ),
            (
                F::QueryThen,
                vec![query("a"), query("b")],
                Ok(query("a <-> b")),
            ),
            (
                F::QueryThen,
                vec![query("a"), query("b"), Value::Int32(3)],
                Ok(query("a <3> b")),
            ),
            (
                F::QueryThen,
                vec![query("a"), query("b"), Value::Int32(-1)],
                Err(Search(NotSearched::Option)),
            ),
            (F::QueryHas, vec![own(), query("b")], Ok(Value::Bool(true))),
            (
                F::QueryWithin,
                vec![own(), query("b")],
                Ok(Value::Bool(false)),
            ),
            (F::QueryBoth, vec![own(), text("a")], Err(INVALID)),
        ]);
        // Another function that takes either is not one of these.
        assert_eq!(made(F::Written, &[own(), Value::Int32(0)]), None);
        assert_eq!(made(F::Written, &[vector("a"), Value::Int32(0)]), None);
    }

    #[test]
    fn a_vector_goes_so_well_with_a_query() {
        let own = || vec![vector("a:1A b:2"), query("a | b")];
        let weighted = |weights: &[f32]| {
            let weights = weights.iter().copied().map(Value::Float32).collect();
            [vec![Value::List(weights)], own()].concat()
        };
        let scaled = [own(), vec![Value::Int32(2)]].concat();
        // As PostgreSQL 18 has them.
        check(vec![
            (F::VectorRanked, own(), Ok(Value::Float32(0.334_359_88))),
            (F::VectorRanked, scaled, Ok(Value::Float32(0.167_179_94))),
            (F::VectorRankedByCovers, own(), Ok(Value::Float32(1.1))),
            (
                F::VectorRanked,
                weighted(&[0.5, 0.0, 0.0, 0.5]),
                Ok(Value::Float32(0.303_963_54)),
            ),
            (
                F::VectorRanked,
                weighted(&[0.5]),
                Err(Search(NotSearched::Weights)),
            ),
            (
                F::VectorRanked,
                weighted(&[0.5, 0.0, 0.0, 1.5]),
                Err(Search(NotSearched::Weights)),
            ),
            (F::VectorRanked, vec![vector("a")], Err(INVALID)),
        ]);
    }

    /// `rest` after the name of `language`.
    #[cfg(feature = "languages")]
    fn of(language: &str, rest: Vec<Value>) -> Vec<Value> {
        [vec![text(language)], rest].concat()
    }

    #[cfg(feature = "languages")]
    fn english(rest: Vec<Value>) -> Vec<Value> {
        of("english", rest)
    }

    #[cfg(feature = "languages")]
    fn json(spelt: &str) -> Value {
        Value::Json(spelt.parse::<leaph_gql::value::json::Json>().unwrap())
    }

    #[cfg(feature = "languages")]
    #[test]
    fn a_text_is_read_in_a_language() {
        let document = || json(r#"{"cats": "Dogs", "n": [12, true, "runs"]}"#);
        let words = |all: &str| Ok(vector(all));
        check(vec![
            (
                F::VectorOfText,
                english(vec![text("The cats")]),
                words("cat:2"),
            ),
            (
                F::VectorOfText,
                of("pg_catalog.Simple", vec![text("The cats")]),
                words("the:1 cats:2"),
            ),
            (
                F::VectorOfText,
                english(vec![document()]),
                words("dog:3 run:1"),
            ),
            (
                F::VectorOfText,
                english(vec![Value::Int32(1)]),
                Err(INVALID),
            ),
            (
                F::VectorOfText,
                of("klingon", vec![text("a")]),
                Err(Search(NotSearched::Configuration)),
            ),
            (
                F::VectorOfJson,
                english(vec![document(), json(r#"["key", "numeric"]"#)]),
                words("cat:5 n:1 12:3"),
            ),
            (
                F::VectorOfJson,
                english(vec![document(), json(r#""nothing""#)]),
                Err(Search(NotSearched::Option)),
            ),
            (
                F::QueryRead,
                english(vec![text("cats & !dogs")]),
                Ok(query("cat & !dog")),
            ),
            (
                F::QueryRead,
                english(vec![text("a b")]),
                Err(ExprEvaluationError::Misspelt(Box::new(
                    Misspelt::malformed("a b".to_owned(), &ValueType::TsQuery),
                ))),
            ),
            (
                F::QueryOfWords,
                english(vec![text("the cats ran")]),
                Ok(query("cat & ran")),
            ),
            (
                F::QueryOfPhrase,
                english(vec![text("cats ran")]),
                Ok(query("cat <-> ran")),
            ),
            (
                F::QueryOfWeb,
                english(vec![text("cats -dogs")]),
                Ok(query("cat & !dog")),
            ),
        ]);
    }

    #[cfg(feature = "languages")]
    #[test]
    fn what_is_found_is_shown_and_words_are_cut_to_their_stems() {
        check(vec![
            (
                F::Headline,
                english(vec![text("fat cats"), query("cat")]),
                Ok(text("fat <b>cats</b>")),
            ),
            (
                F::Headline,
                english(vec![
                    text("fat cats"),
                    query("cat"),
                    text("StartSel=[,StopSel=]"),
                ]),
                Ok(text("fat [cats]")),
            ),
            (
                F::Headline,
                english(vec![text("fat cats"), query("cat"), text("Size=1")]),
                Err(Search(NotSearched::Option)),
            ),
            (
                F::JsonHeadline,
                english(vec![json(r#"{"a": ["cats", 1]}"#), query("cat")]),
                Ok(json(r#"{"a": ["<b>cats</b>", 1]}"#)),
            ),
            (
                F::Lexized,
                of("english_stem", vec![text("Cats")]),
                Ok(texts(&["cat"])),
            ),
            (
                F::Lexized,
                of("english_stem", vec![text("the")]),
                Ok(texts(&[])),
            ),
            (
                F::Lexized,
                of("simple", vec![text("The")]),
                Ok(texts(&["the"])),
            ),
        ]);
    }

    #[cfg(not(feature = "languages"))]
    #[test]
    fn no_language_is_known() {
        let arguments = [text("english"), text("cats")];
        let unknown = Err(Search(NotSearched::Configuration));
        check(vec![(F::VectorOfText, arguments.to_vec(), unknown)]);
    }
}
