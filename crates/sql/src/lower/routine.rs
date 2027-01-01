//! Functions of the host's: what declares one, and what a call of one is.

use std::cmp::Reverse;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, LetBinding, ValueType, WhenClause};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::type_check::types::is_string_vt;

use super::ddl::fit_kept;
use super::expr::{Scope, nullable};
use super::fitting::{fit_quoted, is_kept_as};
use super::function::{gives_rows, is_there};
use super::subquery::{Given, Subqueries, is_aggregated};
use super::table::Table;
use super::tally::Tally;
use super::type_name::type_name;
use super::window::reads;
use super::{Around, Naming, Nest};
use crate::Source;
use crate::error::{Construct, Misroutine, Position, SqlError, Unreadable};
use crate::routine::{NUMBERED, OnNull, Routine};
use crate::schema::CreateFunction;
use crate::syntax::ast as sql;
use crate::views::Placed;

/// The types each value of which is one of any that comes after it, without being told to be.
const LADDERS: [&[&str]; 3] = [
    &[
        "smallint",
        "integer",
        "bigint",
        "numeric",
        "real",
        "double precision",
    ],
    &[
        "date",
        "timestamp without time zone",
        "timestamp with time zone",
    ],
    &["time without time zone", "interval"],
];

/// How many calls may be around each other whose values are told apart: more than an expression
/// has levels.
const MOST_AROUND: usize = 1 << 12;

/// How far a value of the type `own` is from one of the type `wanted`, which it is taken for
/// without being told to be, if it is.
fn distance(own: &ValueType, wanted: &ValueType) -> Option<usize> {
    if is_string_vt(own) && is_string_vt(wanted) {
        return Some(0);
    }
    let [own, wanted] = [type_name(own)?, type_name(wanted)?];
    if own == wanted {
        return Some(0);
    }
    LADDERS.iter().find_map(|ladder| {
        let place = |name: &str| ladder.iter().position(|one| *one == name);
        let (own, wanted) = (place(&own)?, place(&wanted)?);
        wanted.checked_sub(own)
    })
}

/// Whether what `value` computes may be read as often as it is asked for, as there is next to
/// nothing to compute.
fn is_read(value: &Expr) -> bool {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "of any other something is computed"
    )]
    match &value.kind {
        ExprKind::Variable(_) | ExprKind::Literal(_) | ExprKind::Parameter(_) => true,
        ExprKind::PropertyAccess { expr, .. } | ExprKind::Cast { expr, .. } => is_read(expr),
        _ => false,
    }
}

/// What reads each of the values of a function.
struct Values {
    reads: Vec<Expr>,
    /// What those are bound to that are computed once.
    bindings: Vec<LetBinding>,
}

/// The tables that have the values of `routine`, which `reads` read: by their names, and by their
/// numbers.
fn tables(routine: &Routine, reads: &[Expr]) -> [Table; 2] {
    let params = routine.params().iter().zip(reads);
    let named = params.clone().filter_map(|(param, read)| {
        let name = param.name()?.to_owned();
        Some((name, nullable(param.value_type()), read.clone()))
    });
    let numbered = (1_usize..).zip(params).map(|(number, (param, read))| {
        let name = format!("{NUMBERED}{number}");
        (name, nullable(param.value_type()), read.clone())
    });
    let name = Placed::name(routine.name()).to_owned();
    [
        Table::of_values(name, named.collect()),
        Table::of_values(NUMBERED.to_owned(), numbered.collect()).at_place(1),
    ]
}

/// The type `value_type` as PostgreSQL calls it.
fn spelt(value_type: &ValueType) -> String {
    type_name(&nullable(value_type)).unwrap_or_else(|| "unknown".to_owned())
}

/// The schema change that `CREATE FUNCTION` makes.
pub(crate) fn create(
    create: &sql::CreateFunction,
    schema: &dyn PropertySchema,
) -> Result<CreateFunction, SqlError> {
    let declared = &create.declared;
    if is_there(Placed::name(declared.routine.name())) {
        // A call by that name is one of the function that there is of it already.
        return Err(SqlError::unsupported(Construct::Function, create.at));
    }
    match check(create, (schema, None)) {
        Err(SqlError::MixedSources) => check(create, (schema, Some(Source::Both(Vec::new())))),
        checked => checked,
    }?;
    Ok(declared.clone())
}

/// Refuses what `create` declares if a call of it could come to nothing.
fn check(
    create: &sql::CreateFunction,
    (schema, source): (&dyn PropertySchema, Option<Source>),
) -> Result<(), SqlError> {
    let routine = &create.declared.routine;
    let query = &create.query;
    let tally = Tally::of(
        source,
        &std::collections::BTreeSet::new(),
        routine.query().len(),
    );
    let nest = Nest {
        schema,
        tally: &tally,
        outer: None,
        naming: Naming::AsWritten,
        around: &Around::Nothing,
        asides: &[],
        merged: None,
    };
    let params = routine.params();
    for (param, default) in params.iter().zip(&create.defaults) {
        if let Some(default) = default {
            let asking = Subqueries::new(nest);
            let scope = Scope::new(&[]).lowering(&asking);
            scope.fit_rows(default, Position::Default)?;
            fit_kept(default, (Unreadable::Subquery, Position::Default))?;
            let wanted = sql::Type::Value(param.value_type().clone());
            let _value = scope.cast(default, &wanted, default.at)?;
            if let Some(own) = scope.said_type(default)
                && !is_kept_as(&own, param.value_type())
            {
                return Err(SqlError::Routine {
                    at: default.at,
                    why: Misroutine::Defaulted {
                        declared: spelt(param.value_type()),
                        of: spelt(&own),
                    },
                });
            }
        }
    }
    let why = |of| SqlError::Routine {
        at: create.at,
        why: Misroutine::Returned {
            declared: spelt(routine.returns()),
            of,
        },
    };
    let [item] = query.items.as_slice() else {
        return Err(why(None));
    };
    if let Some(expr) = item.expr().filter(|_| query.value().is_some())
        && expr.any(&|one| {
            is_aggregated(one) || gives_rows(one) || matches!(one.kind, sql::ExprKind::Over(_))
        })
    {
        return Err(SqlError::unsupported(Construct::Function, expr.at));
    }
    let read = (0..params.len()).map(|place| variable(0, place));
    let tables = tables(routine, &read.collect::<Vec<_>>());
    let asking = Subqueries::new(nest);
    let scope = Scope::new(&tables).lowering(&asking);
    let _value = asking.scalar(query, scope, Given::Values)?;
    let of_literal = || {
        let value = &query.value()?.bare().kind;
        matches!(value, sql::ExprKind::Literal(Value::Text(_) | Value::Null)).then_some(
            ValueType::String {
                min_length: None,
                max_length: None,
            },
        )
    };
    let own = asking.look(query, scope).value_type;
    let own = own.or_else(of_literal);
    match own.filter(|own| !is_kept_as(own, routine.returns())) {
        Some(own) => Err(why(Some(spelt(&own)))),
        None => Ok(()),
    }
}

/// What the value at `place` of the function is bound to that is the `nth` of those around it.
fn named(nth: usize, place: usize) -> String {
    format!("__f{nth}_{place}")
}

/// What reads that.
fn variable(nth: usize, place: usize) -> Expr {
    Expr::new(ExprKind::Variable(named(nth, place)))
}

impl Scope<'_> {
    /// The function that `call` is one of: the nearest to what it gives.
    pub(super) fn way(self, call: &sql::Called) -> Result<&sql::Way, SqlError> {
        if let [way] = call.ways.as_slice() {
            return if self.nearness(call, way).is_some() {
                Ok(way)
            } else {
                Err(self.misapplied(&call.function))
            };
        }
        let near = call.ways.iter();
        let near = near.filter_map(|way| Some((self.nearness(call, way)?, way)));
        let mut near: Vec<_> = near.collect();
        near.sort_by_key(|(nearness, _)| *nearness);
        match near.as_slice() {
            [] => Err(self.misapplied(&call.function)),
            [(one, _), (other, _), ..] if one == other => {
                let SqlError::Misapplied { name, of, at } = self.misapplied(&call.function) else {
                    return Err(SqlError::unsupported(Construct::Function, call.function.at));
                };
                Err(SqlError::Overloaded { name, of, at })
            }
            [(_, way), ..] => Ok(way),
        }
    }

    /// How far what `call` gives is from what `way` takes, the less the nearer, if it can be a
    /// call of that: how many values are of another type, then how far those are.
    fn nearness(
        self,
        call: &sql::Called,
        way: &sql::Way,
    ) -> Option<(usize, usize, Reverse<usize>)> {
        let args: Vec<_> = call.function.exprs().collect();
        let (mut other, mut far, mut texts) = (0_usize, 0_usize, 0_usize);
        for (given, param) in way.given.iter().zip(way.routine.params()) {
            let sql::Giving::Argument(place) = given else {
                continue;
            };
            let own = self.said_type(args.get(*place)?);
            match own {
                Some(own) => {
                    let distance = distance(&own, &nullable(param.value_type()))?;
                    other = other.saturating_add(distance.min(1));
                    far = far.saturating_add(distance);
                }
                // A literal is a text before it is anything else.
                None if is_string_vt(param.value_type()) => texts = texts.saturating_add(1),
                None => {}
            }
        }
        Some((other, far, Reverse(texts)))
    }

    /// What `call` gives.
    pub(super) fn called(self, call: &sql::Called, sql: &sql::Expr) -> Result<ExprKind, SqlError> {
        let way = self.way(call)?;
        let alone = way.value();
        let Values { reads, bindings } = self.routine_values(call, way)?;
        let tables = tables(&way.routine, &reads);
        let inside = Scope::new(&tables);
        let inside = match self.asking() {
            Some(asking) => inside.lowering(asking),
            None => inside,
        };
        let value = if let Some(value) = alone {
            inside.expr(value)?
        } else {
            let asking = self.subqueries(sql)?;
            Expr::new(asking.scalar(&way.query, inside, Given::Values)?)
        };
        let value = match way.routine.on_null() {
            OnNull::Null if !reads.is_empty() => unless_null(reads, value),
            OnNull::Null | OnNull::Called => value,
        };
        if bindings.is_empty() {
            return Ok(value.kind);
        }
        Ok(ExprKind::LetIn {
            bindings,
            expr: Box::new(value),
        })
    }

    /// The values that `call` gives to `way`. Each is computed once, unless something of that is
    /// asked before the row is there that they are of.
    fn routine_values(self, call: &sql::Called, way: &sql::Way) -> Result<Values, SqlError> {
        let is_asked = way.value().is_none_or(sql::Expr::has_call);
        let args: Vec<_> = call.function.exprs().collect();
        let given = way.given.iter().zip(way.routine.params());
        let given = given.map(|(given, param)| {
            let wanted = sql::Type::Value(param.value_type().clone());
            match given {
                sql::Giving::Argument(place) => {
                    let missing = || SqlError::unsupported(Construct::Function, call.function.at);
                    let arg = args.get(*place).ok_or_else(missing)?;
                    fit_quoted(arg, &nullable(param.value_type()))?;
                    // A column has what it says that it has.
                    let is_so = matches!(arg.bare().kind, sql::ExprKind::Column { .. })
                        && self.said_type(arg) == Some(nullable(param.value_type()));
                    let value = if is_so {
                        self.expr(arg)?
                    } else {
                        Expr::new(self.cast(arg, &wanted, arg.at)?)
                    };
                    if is_asked {
                        self.carried(value, arg.at)
                    } else {
                        Ok(value)
                    }
                }
                sql::Giving::Default(value) => {
                    let apart = Scope::new(&[]);
                    let apart = match self.asking() {
                        Some(asking) => apart.lowering(asking),
                        None => apart,
                    };
                    apart.cast(value, &wanted, value.at).map(Expr::new)
                }
            }
        });
        let given: Vec<_> = given.collect::<Result<_, _>>()?;
        // What is bound is read in this function alone, but for what is given to those that it
        // calls.
        let nth = (0..MOST_AROUND).find(|nth| {
            let prefix = format!("__f{nth}_");
            let is_it = |name: &str| name.starts_with(&prefix);
            !given.iter().any(|value| reads(value, &is_it))
        });
        let nth = nth.unwrap_or(MOST_AROUND);
        let mut bindings = Vec::new();
        let values = given.into_iter().enumerate().map(|(place, value)| {
            if is_asked || is_read(&value) {
                return value;
            }
            bindings.push(LetBinding {
                span: Span::DUMMY,
                variable: named(nth, place),
                value,
            });
            variable(nth, place)
        });
        Ok(Values {
            reads: values.collect(),
            bindings,
        })
    }
}

/// `value` unless one of `all` is null, and null then.
fn unless_null(all: Vec<Expr>, value: Expr) -> Expr {
    let null = || Expr::new(ExprKind::Literal(Value::Null));
    let whens = all.into_iter().map(|one| WhenClause {
        span: Span::DUMMY,
        condition: Expr::new(ExprKind::IsNull(Box::new(one))),
        result: null(),
    });
    Expr::new(ExprKind::CaseSearched {
        when_clauses: whens.collect(),
        else_clause: Some(Box::new(value)),
    })
}
