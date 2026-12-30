//! The full-text search: what of it goes by the types of what it is of, and the language that a
//! function goes by where it names none.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;

use super::expr::{Scope, is_quoted};
use super::function::{call, given, setting};
use super::known::value;
use crate::error::{Construct, SqlError};
use crate::literal;
use crate::session::Setting;
use crate::syntax::ast as sql;

/// Which arguments a function of the search is called with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Given {
    /// Those that it takes.
    All,
    /// All but the language, which is then that of the session.
    NoLanguage,
    /// All that it takes, of which the first is what each weight is worth.
    Weights,
}

/// A function of the search, as it is called.
#[derive(Clone, Copy)]
pub(super) struct Searched {
    function: PostgresFunction,
    given: Given,
}

impl Searched {
    /// The type of what it gives.
    pub(super) fn result(self) -> Option<ValueType> {
        given(self.function.result())
    }

    /// The type of its argument at `place` of `count`, where that is of one.
    fn wants(self, place: usize, count: usize) -> Option<ValueType> {
        let result = match self.given {
            Given::All | Given::NoLanguage => self.function.argument(place, count),
            // The others are where they are when it is told how to scale, too.
            Given::Weights => self.function.argument(place, 4),
        };
        given(result?)
    }
}

/// Whether `declared` is what of a text is searched.
const fn is_vector(declared: Option<&ValueType>) -> bool {
    matches!(declared, Some(ValueType::TsVector))
}

/// Whether `declared` is what is searched for.
const fn is_query(declared: Option<&ValueType>) -> bool {
    matches!(declared, Some(ValueType::TsQuery))
}

/// The function that puts two together which are `declared`, if it is one of the search.
pub(super) const fn joining(declared: Option<&ValueType>) -> Option<PostgresFunction> {
    if is_vector(declared) {
        Some(PostgresFunction::VectorsJoined)
    } else if is_query(declared) {
        Some(PostgresFunction::QueryEither)
    } else {
        None
    }
}

/// `value`, which is what each weight is worth, as the `reals` that it is.
fn worth(value: Expr, reals: ValueType) -> Expr {
    if matches!(value.kind, ExprKind::Literal(Value::Text(_))) {
        literal::beside(value, &reals)
    } else if matches!(&value.kind, ExprKind::Cast { target, .. } if *target == reals) {
        value
    } else {
        literal::cast(value, reals)
    }
}

/// `function` of `values`, of which a quoted literal is of the type that its place wants.
fn called(searched: Searched, values: Vec<Expr>) -> ExprKind {
    let count = values.len();
    let values = values.into_iter().enumerate().map(|(place, value)| {
        let wanted = searched.wants(place, count);
        match wanted {
            Some(reals) if (searched.given, place) == (Given::Weights, 0) => worth(value, reals),
            Some(wanted) => literal::beside(value, &wanted),
            None => value,
        }
    });
    call(searched.function.name(), values.collect())
}

/// `function` of `values` alone.
fn plainly(function: PostgresFunction, values: Vec<Expr>) -> Expr {
    let searched = Searched {
        function,
        given: Given::All,
    };
    Expr::new(called(searched, values))
}

/// What of `text` is searched, or what of it is searched for, in the language of the session.
fn read(function: PostgresFunction, text: Expr) -> Expr {
    let language = Expr::new(setting(Setting::Search));
    plainly(function, vec![language, text])
}

impl Scope<'_> {
    /// What `function` is, if it is one of the search that a call by its name alone is not.
    pub(super) fn of_search(self, function: &sql::Function) -> Option<Searched> {
        let args = function.args.iter().filter_map(value).collect::<Vec<_>>();
        let declared = |place: usize| self.type_of(args.get(place)?);
        let all = |function| Searched {
            function,
            given: Given::All,
        };
        match function.name.as_str() {
            "length" => {
                is_vector(declared(0).as_ref()).then(|| all(PostgresFunction::VectorLength))
            }
            "arrayoverlap" => [declared(0), declared(1)]
                .iter()
                .any(|own| is_query(own.as_ref()))
                .then(|| all(PostgresFunction::QueryBoth)),
            name => {
                let known = PostgresFunction::in_sql(name)?;
                if known.has_language() {
                    return Some(self.of_language(known, &args));
                }
                let is_ranked = matches!(
                    known,
                    PostgresFunction::VectorRanked | PostgresFunction::VectorRankedByCovers
                );
                let is_weighted = args.len() == 4
                    || args.len() == 3
                        && (is_vector(declared(1).as_ref())
                            || matches!(declared(0), Some(ValueType::List { .. })));
                (is_ranked && is_weighted).then_some(Searched {
                    function: known,
                    given: Given::Weights,
                })
            }
        }
    }

    /// The same of `known`, which reads `args` by the rules of a language.
    fn of_language(self, known: PostgresFunction, args: &[&sql::Expr]) -> Searched {
        let declared = |place: usize| self.type_of(args.get(place)?);
        let is_shown = known == PostgresFunction::Headline;
        // What it is shown for says whether the third are the options.
        let has_options = is_shown && args.len() == 3 && is_query(declared(1).as_ref());
        let count = if has_options {
            4
        } else if is_shown || known == PostgresFunction::VectorOfJson {
            3
        } else if known == PostgresFunction::Lexized {
            0
        } else {
            2
        };
        let is_unsaid = args.len() < count;
        let document = declared(usize::from(!is_unsaid));
        let function = match (known, document) {
            (PostgresFunction::Headline, Some(ValueType::Json)) => PostgresFunction::JsonHeadline,
            (known, _) => known,
        };
        Searched {
            function,
            given: if is_unsaid {
                Given::NoLanguage
            } else {
                Given::All
            },
        }
    }

    /// `function`, which is `searched`.
    pub(super) fn searched(
        self,
        function: &sql::Function,
        searched: Searched,
    ) -> Result<ExprKind, SqlError> {
        let language = searched.given == Given::NoLanguage;
        let language = language.then(|| Ok(Expr::new(setting(Setting::Search))));
        let values = function.args.iter().filter_map(value);
        let values = values.map(|value| self.expr(value));
        let values = language.into_iter().chain(values);
        let values = values.collect::<Result<Vec<_>, SqlError>>()?;
        if !searched.function.takes(values.len()) {
            return Err(SqlError::unsupported(Construct::Function, function.at));
        }
        Ok(called(searched, values))
    }

    /// `left op right`, if that is of the search rather than of documents or arrays.
    pub(super) fn of_texts(
        self,
        left: &sql::Expr,
        op: JsonFunction,
        right: &sql::Expr,
    ) -> Result<Option<ExprKind>, SqlError> {
        let (of_left, of_right) = (self.type_of(left), self.type_of(right));
        let has_query = is_query(of_left.as_ref()) || is_query(of_right.as_ref());
        let function = if op == JsonFunction::PathSays {
            return self.matched(left, right);
        } else if has_query && op == JsonFunction::Contains {
            PostgresFunction::QueryHas
        } else if has_query && op == JsonFunction::Contained {
            PostgresFunction::QueryWithin
        } else {
            return Ok(None);
        };
        let both = vec![self.expr(left)?, self.expr(right)?];
        Ok(Some(plainly(function, both).kind))
    }

    /// `left @@ right`, if a side is of the search or the left one is a text.
    fn matched(self, left: &sql::Expr, right: &sql::Expr) -> Result<Option<ExprKind>, SqlError> {
        let (of_left, of_right) = (self.type_of(left), self.type_of(right));
        let (of_left, of_right) = (of_left.as_ref(), of_right.as_ref());
        let is_text = self.is_text(left) || is_quoted(left);
        let is_open = of_left.is_none();
        let (vector, query) = if is_query(of_left) || is_vector(of_right) {
            (self.expr(right)?, self.expr(left)?)
        } else if is_vector(of_left) {
            (self.expr(left)?, self.expr(right)?)
        } else if is_query(of_right) && (is_text || is_open) {
            let vector = read(PostgresFunction::VectorOfText, self.expr(left)?);
            (vector, self.expr(right)?)
        } else if is_text {
            let vector = read(PostgresFunction::VectorOfText, self.expr(left)?);
            let query = read(PostgresFunction::QueryOfWords, self.expr(right)?);
            (vector, query)
        } else {
            return Ok(None);
        };
        Ok(Some(
            plainly(PostgresFunction::VectorQueried, vec![vector, query]).kind,
        ))
    }
}
