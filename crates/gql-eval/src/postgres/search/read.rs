//! What takes the words of a language.

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::value::json::{Json, JsonRef, Node};
use leaph_tsearch::{Headline, Language, Lexed, Malformed, Reading};

use super::{INVALID, Made, NotSearched, TOO_LONG};
use crate::scalar::ExprEvaluationError;
use crate::wrong::Misspelt;

const UNKNOWN: ExprEvaluationError = ExprEvaluationError::Search(NotSearched::Configuration);

/// The language that `name` is the configuration of.
fn configured(name: &str) -> Option<Language> {
    let name = name.trim().to_ascii_lowercase();
    Language::named(name.strip_prefix("pg_catalog.").unwrap_or(&name))
}

/// The language whose stems the dictionary called `name` has.
fn dictionary(name: &str) -> Option<Language> {
    let name = name.trim().to_ascii_lowercase();
    let name = name.strip_prefix("pg_catalog.").unwrap_or(&name);
    match name.strip_suffix("_stem") {
        Some(language) => Language::named(language).filter(|of| *of != Language::Simple),
        None => (name == Language::Simple.name()).then_some(Language::Simple),
    }
}

/// What `function` makes of `rest` as the language called `name` has it.
pub(super) fn made(function: PostgresFunction, name: &str, rest: &[Value]) -> Made {
    if function == PostgresFunction::Lexized {
        return lexized(name, rest);
    }
    of_language(function, configured(name).ok_or(UNKNOWN)?, rest)
}

fn of_language(function: PostgresFunction, language: Language, rest: &[Value]) -> Made {
    let query = match (function, rest) {
        (PostgresFunction::VectorOfText, [Value::Text(text)]) => {
            let vector = language.vector(text);
            return vector.map(Value::TsVector).map_err(|_| TOO_LONG);
        }
        (PostgresFunction::VectorOfText, [Value::Json(whole)]) => {
            return vector_of(language, whole, Parts::TEXTS);
        }
        (PostgresFunction::VectorOfJson, [Value::Json(whole), Value::Json(parts)]) => {
            let parts = Parts::named(parts.root());
            let parts = parts.ok_or(ExprEvaluationError::Search(NotSearched::Option))?;
            return vector_of(language, whole, parts);
        }
        (PostgresFunction::Headline, [Value::Text(text), Value::TsQuery(query), how @ ..]) => {
            let shown = headline(how)?.show(language, text, query);
            return Ok(Value::Text(shown));
        }
        (PostgresFunction::JsonHeadline, [Value::Json(whole), Value::TsQuery(query), how @ ..]) => {
            let headline = headline(how)?;
            let shown = |text: &str| headline.show(language, text, query);
            return each_text(whole.root(), &shown).map(Value::Json);
        }
        (PostgresFunction::QueryRead, [Value::Text(text)]) => {
            let query = language.query(text);
            let query = query.map_err(|why| match why {
                Malformed::TooLong(_) | Malformed::TooDeep(_) => TOO_LONG,
                _ => {
                    let why = Misspelt::malformed(text.clone(), &ValueType::TsQuery);
                    ExprEvaluationError::Misspelt(Box::new(why))
                }
            });
            return query.map(Value::TsQuery);
        }
        (PostgresFunction::QueryOfWords, [Value::Text(text)]) => language.query_of_words(text),
        (PostgresFunction::QueryOfPhrase, [Value::Text(text)]) => language.query_of_phrase(text),
        (PostgresFunction::QueryOfWeb, [Value::Text(text)]) => language.query_of_web(text),
        _ => return Err(INVALID),
    };
    query.map(Value::TsQuery).map_err(|_| TOO_LONG)
}

fn vector_of(language: Language, whole: &Json, parts: Parts) -> Made {
    let mut reading = Reading::new(language);
    parts.each(whole.root(), &mut |text| reading.read_apart(text));
    let vector = reading.finish();
    vector.map(Value::TsVector).map_err(|_| TOO_LONG)
}

fn headline(how: &[Value]) -> Result<Headline, ExprEvaluationError> {
    match how {
        [] => Ok(Headline::default()),
        [Value::Text(options)] => {
            Headline::new(options).map_err(|_| ExprEvaluationError::Search(NotSearched::Option))
        }
        _ => Err(INVALID),
    }
}

fn lexized(name: &str, rest: &[Value]) -> Made {
    let language = dictionary(name).ok_or(UNKNOWN)?;
    let [Value::Text(word)] = rest else {
        return Err(INVALID);
    };
    Ok(match language.lexize(word) {
        Lexed::Nothing => Value::Null,
        Lexed::Stop => Value::List(Vec::new()),
        Lexed::Word(word) => Value::List(vec![Value::Text(word.into())]),
    })
}

/// What of a document is searched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Parts(u8);

impl Parts {
    const TEXTS: Self = Self(1);
    const NUMBERS: Self = Self(2);
    const TRUTHS: Self = Self(4);
    const KEYS: Self = Self(8);
    const ALL: Self = Self(15);

    /// These and `other`.
    const fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Those that `named` names: a name, or an array of them.
    fn named(named: JsonRef<'_>) -> Option<Self> {
        match named.node() {
            Node::Text(name) => Some(match name.to_ascii_lowercase().as_str() {
                "string" => Self::TEXTS,
                "numeric" => Self::NUMBERS,
                "boolean" => Self::TRUTHS,
                "key" => Self::KEYS,
                "all" => Self::ALL,
                _ => return None,
            }),
            Node::Array(names) => {
                let mut parts = names.map(|name| match name.node() {
                    Node::Text(_) => Self::named(name),
                    _ => None,
                });
                parts.try_fold(Self::default(), |all, part| Some(all.and(part?)))
            }
            _ => None,
        }
    }

    /// Has `read` read each part of `whole` that is among these.
    fn each(self, whole: JsonRef<'_>, read: &mut impl FnMut(&str)) {
        match whole.node() {
            Node::Text(text) if self.has(Self::TEXTS) => read(text),
            Node::Number(_) if self.has(Self::NUMBERS) => read(&whole.to_json().to_string()),
            Node::Bool(truth) if self.has(Self::TRUTHS) => {
                read(if truth { "true" } else { "false" });
            }
            Node::Array(items) => items.for_each(|item| self.each(item, read)),
            Node::Object(fields) => {
                for (key, value) in fields {
                    if self.has(Self::KEYS) {
                        read(key);
                    }
                    self.each(value, read);
                }
            }
            Node::Null | Node::Text(_) | Node::Number(_) | Node::Bool(_) => {}
        }
    }
}

/// `whole` with what `shown` makes of each string in it that is no key.
fn each_text(
    whole: JsonRef<'_>,
    shown: &impl Fn(&str) -> String,
) -> Result<Json, ExprEvaluationError> {
    let made = match whole.node() {
        Node::Text(text) => return Ok(Json::text(&shown(text))),
        Node::Array(items) => {
            let items = items.map(|item| each_text(item, shown));
            let items = items.collect::<Result<Vec<_>, _>>()?;
            Json::array(items.iter().map(Json::root))
        }
        Node::Object(fields) => {
            let fields = fields.map(|(key, value)| Ok((key, each_text(value, shown)?)));
            let fields = fields.collect::<Result<Vec<_>, ExprEvaluationError>>()?;
            Json::object(fields.iter().map(|(key, value)| (*key, value.root())))
        }
        Node::Null | Node::Number(_) | Node::Bool(_) => return Ok(whole.to_json()),
    };
    made.map_err(|_| INVALID)
}
