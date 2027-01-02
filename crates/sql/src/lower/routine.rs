//! Functions of the host's: what declares one, and what a call of one is.

use std::cmp::{Ordering, Reverse};
use std::iter;

use leaph_gql::Value;
use leaph_gql::ast::{
    Expr, ExprKind, LetBinding, LetStatement, SimpleQueryStatement, ValueType, WhenClause,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::type_check::types::is_string_vt;

use super::ddl::fit_kept;
use super::derived::{Bound, of_one};
use super::expr::{Scope, nullable};
use super::fitting::{fit_quoted, is_kept_as};
use super::function::{gives_rows, is_there};
use super::shown::Look;
use super::subquery::{Given, Subqueries, is_aggregated};
use super::table::{Column, Presence, Table};
use super::tally::Tally;
use super::type_name::type_name;
use super::window::reads;
use super::{Around, Naming, Nest, filter_statement, linear, return_item, returning_items, staged};
use crate::Source;
use crate::catalog::ColumnType;
use crate::error::{
    Construct, Location, Miscall, Misroutine, Misrow, Mistrigger, Position, SqlError, Unreadable,
};
use crate::routine::{NUMBERED, OnNull, Returns, Routine, RoutineKind, Row, Rows};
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
pub(super) fn is_read(value: &Expr) -> bool {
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
pub(super) fn tables(routine: &Routine, reads: &[Expr]) -> [Table; 2] {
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
pub(crate) fn spelt(value_type: &ValueType) -> String {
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
    if *declared.routine.returns().row() == Row::Trigger {
        // What it reads is told when a trigger calls it.
        return Ok(declared.clone());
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
    let read = (0..params.len()).map(|place| variable(0, place));
    let tables = tables(routine, &read.collect::<Vec<_>>());
    if let Some(program) = sql::Way::does(query).filter(|program| program.changes()) {
        return staged::check((program, query.at), &tables, schema);
    }
    let asking = Subqueries::new(nest);
    let scope = Scope::new(&tables).lowering(&asking);
    let returns = match (routine.returns().row(), routine.returns().rows()) {
        (Row::Value(_), _) if routine.kind() == RoutineKind::Procedure => None,
        (Row::Value(_) | Row::Void, Rows::First) => routine.returns().value_type(),
        _ => None,
    };
    let Some(returns) = returns else {
        return check_rows(create, scope, nest);
    };
    let why = |of| SqlError::Routine {
        at: create.at,
        why: Misroutine::Returned {
            declared: spelt(returns),
            of,
        },
    };
    let [item] = query.items.as_slice() else {
        return Err(why(None));
    };
    let Some(expr) = item.expr() else {
        return Err(SqlError::unsupported(Construct::Function, query.at));
    };
    if query.value().is_some()
        && expr.any(&|one| {
            is_aggregated(one) || gives_rows(one) || matches!(one.kind, sql::ExprKind::Over(_))
        })
    {
        return Err(SqlError::unsupported(Construct::Function, expr.at));
    }
    let _value = asking.scalar(query, scope, Given::Values)?;
    let own = asking.look(query, scope).value_type;
    let own = own.or_else(|| query.value().and_then(of_literal));
    match own.filter(|own| !is_kept_as(own, returns)) {
        Some(own) => Err(why(Some(spelt(&own)))),
        None => Ok(()),
    }
}

/// The type of `value` if it is a literal that says none, which is a text then.
pub(super) fn of_literal(value: &sql::Expr) -> Option<ValueType> {
    let value = &value.bare().kind;
    matches!(value, sql::ExprKind::Literal(Value::Text(_) | Value::Null)).then_some(
        ValueType::String {
            min_length: None,
            max_length: None,
        },
    )
}

/// The same of one that gives rows, which reads what it is given in `scope`.
fn check_rows(
    create: &sql::CreateFunction,
    scope: Scope<'_>,
    nest: Nest<'_>,
) -> Result<(), SqlError> {
    let routine = &create.declared.routine;
    let returns = routine.returns();
    let n = nest.tally.take();
    let inside = Nest {
        outer: Some(&scope),
        naming: Naming::Fresh(n),
        ..nest
    };
    let columns = columns_of(returns, nest, create.at)?;
    let (_, given, _) = of_one(&create.query, inside, n)?;
    let declared = || match returns.row() {
        Row::Value(_) | Row::Columns(_) if routine.kind() == RoutineKind::Procedure => {
            "record".to_owned()
        }
        Row::Value(value_type) => spelt(value_type),
        Row::Columns(_) => returns
            .value_type()
            .map_or_else(|| "record".to_owned(), spelt),
        Row::Table(table) => Placed::name(table).to_owned(),
        Row::Void => "void".to_owned(),
        Row::Trigger => "trigger".to_owned(),
    };
    // What a procedure gives is a row, also where that is of one value.
    let is_value = routine.kind() == RoutineKind::Function && returns.value_type().is_some();
    let refused = |why| SqlError::Routine {
        at: create.at,
        why: Misroutine::Row {
            declared: declared(),
            why,
        },
    };
    let returned = |of| SqlError::Routine {
        at: create.at,
        why: Misroutine::Returned {
            declared: declared(),
            of,
        },
    };
    match given.len().cmp(&columns.len()) {
        Ordering::Equal => {}
        Ordering::Less | Ordering::Greater if is_value => return Err(returned(None)),
        Ordering::Less => return Err(refused(Misrow::Few)),
        Ordering::Greater => return Err(refused(Misrow::Many)),
    }
    let items = create.query.items.iter().map(sql::SelectItem::expr);
    let literals = items.map(|item| item.and_then(of_literal));
    let literals = literals.chain(iter::repeat(None));
    for (place, ((own, (_, wanted)), literal)) in
        (1..).zip(given.iter().zip(&columns).zip(literals))
    {
        let own = own.look.value_type.clone().or(literal);
        if let Some(own) = own.filter(|own| !is_kept_as(own, wanted)) {
            return Err(if is_value {
                returned(Some(spelt(&own)))
            } else {
                refused(Misrow::Column {
                    place,
                    declared: spelt(wanted),
                    of: spelt(&own),
                })
            });
        }
    }
    Ok(())
}

/// The columns of what `returns` says, by their names where they have one. The function is called
/// or declared `at` this place.
fn columns_of(
    returns: &Returns,
    nest: Nest<'_>,
    at: Location,
) -> Result<Vec<(Option<String>, ValueType)>, SqlError> {
    let named = |(name, value_type): &(String, ValueType)| (Some(name.clone()), value_type.clone());
    match returns.row() {
        Row::Value(value_type) => Ok(vec![(None, value_type.clone())]),
        Row::Void => Ok(vec![(None, ColumnType::Text.value_type())]),
        Row::Columns(columns) => Ok(columns.iter().map(named).collect()),
        Row::Trigger => Err(SqlError::Trigger {
            at,
            why: Mistrigger::Called,
        }),
        Row::Table(label) => {
            let name = sql::Name::quoted(label);
            let schema = nest.schema;
            let known = schema.node_labels().into_iter().chain(schema.edge_labels());
            if !known.into_iter().any(|known| name.names(&known)) {
                let name = Placed::name(label).to_owned();
                return Err(SqlError::NoType { name, at });
            }
            let source = sql::TableSource::Named {
                graph: None,
                label: name,
                known: None,
            };
            let alias = None;
            let table = sql::TableRef { at, source, alias };
            let table = Table::from_sql(&table, schema, nest.naming)?;
            let columns = table.all_columns()?.into_iter().map(|column| {
                let value_type = column
                    .look
                    .value_type
                    .unwrap_or(ColumnType::Int8.value_type());
                (Some(column.name), value_type)
            });
            Ok(columns.collect())
        }
    }
}

/// What reads each of the values that are `given` to the function that is number `n` of the
/// subqueries, and what has those that are computed.
fn read_once(given: Vec<(Expr, Option<Location>)>, n: usize) -> (Vec<Expr>, Vec<LetBinding>) {
    let mut bindings = Vec::new();
    let reads = given.into_iter().enumerate().map(|(place, (value, _))| {
        if is_read(&value) {
            return value;
        }
        let name = format!("__d{n}_f{place}");
        bindings.push(LetBinding {
            span: Span::DUMMY,
            variable: name.clone(),
            value,
        });
        Expr::new(ExprKind::Variable(name))
    });
    (reads.collect(), bindings)
}

/// The statement that binds the rows that `call` gives, number `n` of the subqueries, and their
/// columns. The only value of each is called by the `alias` of the table, if it has no name.
pub(super) fn rows(
    call: &sql::Called,
    (nest, alias): (Nest<'_>, Option<&String>),
    n: usize,
) -> Result<Bound, SqlError> {
    let asking = Subqueries::new(nest);
    let scope = Scope::nested(&[], nest.outer).lowering(&asking);
    let way = scope.way(call)?;
    if way.writes() {
        let at = call.function.at;
        return Err(SqlError::unsupported(Construct::Function, at));
    }
    let returns = way.routine.returns();
    let (reads, bindings) = read_once(scope.given(call, way)?, n);
    let tables = tables(&way.routine, &reads);
    let inside = Scope::new(&tables);
    let inside = Nest {
        outer: Some(&inside),
        ..nest
    };
    let (mut bound, given, _) = of_one(&way.query, inside, n)?;
    let declared = columns_of(returns, nest, call.function.at)?;
    if declared.len() != given.len() {
        return Err(SqlError::Routine {
            at: call.function.at,
            why: Misroutine::Row {
                declared: Placed::name(way.routine.name()).to_owned(),
                why: if given.len() > declared.len() {
                    Misrow::Many
                } else {
                    Misrow::Few
                },
            },
        });
    }
    let names: Vec<_> = given.iter().map(|column| column.read.clone()).collect();
    let within = |parts, presence| {
        let items = names.iter().filter_map(|read| {
            let ExprKind::Variable(name) = &read.kind else {
                return None;
            };
            Some(return_item(read.clone(), name.clone()))
        });
        super::call(
            linear(parts, Some(returning_items(items.collect()))),
            presence,
        )
    };
    if way.routine.on_null() == OnNull::Null && !reads.is_empty() {
        let given = reads.iter().map(|read| {
            let missing = Expr::new(ExprKind::IsNull(Box::new(read.clone())));
            Expr::new(ExprKind::Not(Box::new(missing)))
        });
        let all_given = super::all(given.collect());
        let filter = all_given.map(filter_statement);
        bound = within(
            filter.into_iter().chain([bound]).collect(),
            Presence::Required,
        );
    }
    if returns.rows() == Rows::First {
        // It gives a row where its query has none.
        bound = within(vec![bound], Presence::Optional);
    }
    let mut parts = asking.into_calls();
    if !bindings.is_empty() {
        parts.push(SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings,
        }));
    }
    if !parts.is_empty() {
        parts.push(bound);
        bound = within(parts, Presence::Required);
    }
    let columns = given.into_iter().zip(declared);
    let columns = columns.map(|(own, (name, wanted))| {
        let name = name
            .or_else(|| alias.cloned())
            .unwrap_or_else(|| call.function.name.clone());
        let wanted = nullable(&wanted);
        if own.look.value_type.as_ref().map(nullable).as_ref() == Some(&wanted) {
            return Column { name, ..own };
        }
        Column {
            name,
            read: made(own.read, wanted.clone()),
            look: Look {
                value_type: Some(wanted),
                ..Look::PLAIN
            },
        }
    });
    Ok((bound, columns.collect()))
}

/// `value` as one of the type `target`.
fn made(value: Expr, target: ValueType) -> Expr {
    Expr::new(ExprKind::Cast {
        expr: Box::new(value),
        target,
    })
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
    /// What is wrong with `call`, which is one of nothing that there is.
    fn uncalled(self, call: &sql::Called) -> SqlError {
        let why = match (call.kind, call.other) {
            (RoutineKind::Function, None) => return self.misapplied(&call.function),
            (RoutineKind::Function, Some(_)) => Miscall::Procedure,
            (RoutineKind::Procedure, None) => Miscall::NoProcedure,
            (RoutineKind::Procedure, Some(_)) => Miscall::Function,
        };
        let SqlError::Misapplied { name, of, at } = self.misapplied(&call.function) else {
            return SqlError::unsupported(Construct::Function, call.function.at);
        };
        SqlError::Miscalled { name, of, at, why }
    }

    /// The function that `call` is one of: the nearest to what it gives.
    pub(super) fn way(self, call: &sql::Called) -> Result<&sql::Way, SqlError> {
        if let [way] = call.ways.as_slice() {
            return if self.nearness(call, way).is_some() {
                Ok(way)
            } else {
                Err(self.uncalled(call))
            };
        }
        let near = call.ways.iter();
        let near = near.filter_map(|way| Some((self.nearness(call, way)?, way)));
        let mut near: Vec<_> = near.collect();
        near.sort_by_key(|(nearness, _)| *nearness);
        match near.as_slice() {
            [] => Err(self.uncalled(call)),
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
        let returns = way.routine.returns();
        let refused = || SqlError::unsupported(Construct::Function, call.function.at);
        if way.writes() {
            // It is not where a step could do it.
            return Err(refused());
        }
        let of = returns.value_type().ok_or_else(refused)?;
        let Values { reads, bindings } = self.routine_values(call, way)?;
        let tables = tables(&way.routine, &reads);
        let inside = Scope::new(&tables);
        let inside = match self.asking() {
            Some(asking) => inside.lowering(asking),
            None => inside,
        };
        let value = if let Some(value) = alone {
            inside.expr(value)?
        } else if returns.rows() == Rows::All {
            let asking = self.subqueries(sql)?;
            Expr::new(asking.array(&way.query, inside, Given::Values)?)
        } else {
            let asking = self.subqueries(sql)?;
            Expr::new(asking.scalar(&way.query, inside, Given::Values)?)
        };
        let value = match way.routine.on_null() {
            OnNull::Null if !reads.is_empty() => unless_null(reads, value),
            OnNull::Null | OnNull::Called => value,
        };
        if returns.rows() == Rows::All {
            let row = self.subqueries(sql)?.row(value, sql.at)?;
            let mut items = way.query.items.iter();
            if items.all(|item| item.expr().is_some()) {
                return Ok(row);
            }
            return Ok(made(Expr::new(row), nullable(of)).kind);
        }
        if bindings.is_empty() {
            return Ok(value.kind);
        }
        Ok(ExprKind::LetIn {
            bindings,
            expr: Box::new(value),
        })
    }

    /// The values that `call` gives to `way`, and where those stand that are written in the call.
    pub(super) fn given(
        self,
        call: &sql::Called,
        way: &sql::Way,
    ) -> Result<Vec<(Expr, Option<Location>)>, SqlError> {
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
                    Ok((value, Some(arg.at)))
                }
                sql::Giving::Default(value) => {
                    let apart = Scope::new(&[]);
                    let apart = match self.asking() {
                        Some(asking) => apart.lowering(asking),
                        None => apart,
                    };
                    let value = apart.cast(value, &wanted, value.at)?;
                    Ok((Expr::new(value), None))
                }
            }
        });
        given.collect()
    }

    /// The values that `call` gives to `way`. Each is computed once, unless something of that is
    /// asked before the row is there that they are of.
    fn routine_values(self, call: &sql::Called, way: &sql::Way) -> Result<Values, SqlError> {
        let is_asked = way.value().is_none_or(sql::Expr::has_call);
        let given = self.given(call, way)?.into_iter();
        let given = given.map(|(value, at)| match at.filter(|_| is_asked) {
            Some(at) => self.carried(value, at),
            None => Ok(value),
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
