//! The tables that a statement makes for itself: queries, `VALUES` and functions in its `FROM`.

use std::iter;

use leaph_gql::Value;
use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, ForOrdinality, ForStatement, LetBinding, LetStatement,
    LinearQueryStatement, ResultStatement, ReturnBody, ReturnItem, SetOp, SetQuantifier,
    SimpleQueryStatement, ValueType,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::expr::Scope;
use super::fitting::{fit_together, unread};
use super::function::{call, named_columns};
use super::known::common_type;
use super::parted::Field;
use super::placing::selected;
use super::recursive::Around;
use super::shown::Look;
use super::subquery::Subqueries;
use super::table::{Column, Naming, Presence, Row, Table};
use super::{
    Called, Heading, Nest, Queried, linear, merge, query_in, recursive, return_item, returning,
    returning_items, routine, row, steps, variable,
};
use crate::error::{Among, Construct, Location, Misrecursion, SqlError};
use crate::literal::{self, unbounded};
use crate::syntax::ast as sql;

/// The rows of a table, by the statement that binds each, and what reads its columns.
pub(super) type Bound = (SimpleQueryStatement, Vec<Column>);

/// The table of the `rows` that `table` derives, the first of whose columns are called `columns`.
/// They are made of the tables `before` it as far as `reach` says.
pub(super) fn table(
    table: &sql::TableRef,
    (rows, reach, columns): (&sql::DerivedRows, sql::Reach, &[sql::Name]),
    nest: Nest<'_>,
    before: &[Table],
) -> Result<Table, SqlError> {
    let mut rows = rows;
    let mut named = Vec::new();
    while let Some((inner, columns)) = only_table(rows) {
        rows = inner;
        named.push(columns);
    }
    named.reverse();
    named.push(columns);
    let n = nest.tally.take();
    let beside = Scope::nested(before, nest.outer);
    let nest = Nest {
        outer: match reach {
            sql::Reach::Alone => nest.outer,
            sql::Reach::Lateral | sql::Reach::Listed => Some(&beside),
        },
        naming: Naming::Fresh(n),
        ..nest
    };
    let mut name = table.alias.clone();
    let mut hidden = Vec::new();
    let mut fields = Vec::new();
    let (bound, mut reads) = match rows {
        sql::DerivedRows::Query(query) => {
            let (bound, columns, read) = of_one(query, nest, n)?;
            fields = read;
            (bound, columns)
        }
        sql::DerivedRows::Combined(first, rest) => of_query(first, rest, nest, n)?,
        sql::DerivedRows::Recursive(recursive) => recursive::rows(recursive, nest, n)?,
        sql::DerivedRows::Newest(itself) => nest.around.newest(itself, n)?,
        sql::DerivedRows::Returned(place) => {
            let returned = nest.asides.get(*place);
            returned
                .ok_or_else(|| SqlError::unsupported(Construct::With, table.at))?
                .rows(n)
        }
        sql::DerivedRows::Merged(action) => {
            let merged = nest.merged;
            let merged = merged.ok_or_else(|| SqlError::unsupported(Construct::With, table.at))?;
            let (each, columns, own) = merge::rows(merged, *action, n);
            hidden = own;
            (each, columns)
        }
        sql::DerivedRows::Values(rows) => of_values(rows, nest, n)?,
        sql::DerivedRows::Functions(functions, ordinality) => {
            let rows = of_functions(functions, *ordinality, (nest, name.as_ref()), n)?;
            let called = functions.first().map(|function| function.name.clone());
            name = name.or(called);
            rows
        }
        sql::DerivedRows::Routine(call) => {
            let rows = routine::rows(call, (nest, name.as_ref()), n)?;
            name = name.or_else(|| Some(call.function.name.clone()));
            rows
        }
        sql::DerivedRows::Given(program) => steps::given_rows(program, (nest, table.at), n)?,
        sql::DerivedRows::Listed(list, columns) => steps::listed_rows((list, columns), nest, n)?,
        sql::DerivedRows::Records(function, columns) => {
            name = name.or_else(|| Some(function.name.clone()));
            of_records(function, columns, nest, n)?
        }
    };
    for columns in named {
        if columns.len() > reads.len() {
            return Err(SqlError::ColumnNames {
                columns: reads.len(),
                names: columns.len(),
            });
        }
        for (column, name) in reads.iter_mut().zip(columns) {
            column.name.clone_from(&name.folded);
        }
    }
    let fields = fields.into_iter();
    hidden.extend(fields.filter_map(|(name, field)| field.bound(name, &reads)));
    let name = name.unwrap_or_else(|| format!("__d{n}"));
    let gives_values = matches!(rows, sql::DerivedRows::Functions(..))
        || matches!(rows, sql::DerivedRows::Routine(call) if call.gives_values());
    let is_value = gives_values && matches!(reads.as_slice(), [_]);
    let row = match reach {
        sql::Reach::Listed => Row::Listed,
        sql::Reach::Alone | sql::Reach::Lateral if is_value => Row::Itself,
        sql::Reach::Alone | sql::Reach::Lateral => Row::Whole,
    };
    Ok(Table::derived(name, (bound, reads), row, n).hiding(hidden))
}

/// The rows that `rows` are, and what the first of their columns are called, where they are
/// `SELECT * FROM (…)` and no more, as `VALUES` and `UNION` are read. The column of a function is
/// called what its table is, and so is left there.
fn only_table(rows: &sql::DerivedRows) -> Option<(&sql::DerivedRows, &[sql::Name])> {
    let sql::DerivedRows::Query(query) = rows else {
        return None;
    };
    let ([sql::SelectItem::Star], [from]) = (query.items.as_slice(), query.from.as_slice()) else {
        return None;
    };
    let is_whole = from.joins.is_empty()
        && query.filter.is_none()
        && query.order_by.is_empty()
        && query.limit.is_none()
        && query.offset.is_none()
        && query.group_by.is_none()
        && query.having.is_none()
        && query.distinct_on.is_empty()
        && !matches!(query.quantifier, SetQuantifier::Distinct);
    let sql::TableSource::Derived { rows, columns, .. } = &from.first.source else {
        return None;
    };
    let is_function = matches!(
        rows,
        sql::DerivedRows::Functions(..)
            | sql::DerivedRows::Routine(_)
            | sql::DerivedRows::Records(..)
    );
    (is_whole && !is_function).then_some((rows, columns.as_slice()))
}

/// The call that binds the rows of `query`, which an `INSERT` adds, and its columns.
pub(super) fn of_insert(query: &sql::Query, nest: Nest<'_>) -> Result<Bound, SqlError> {
    let n = nest.tally.take();
    let naming = Naming::Fresh(n);
    of_query(query, &[], Nest { naming, ..nest }, n)
}

/// The call that binds the rows of `query`, number `n` of the subqueries, its columns, and the fields
/// that are read of those of them that are rows.
pub(super) fn of_one(
    query: &sql::Query,
    nest: Nest<'_>,
    n: usize,
) -> Result<(SimpleQueryStatement, Vec<Column>, Vec<(String, Field)>), SqlError> {
    let prefix = format!("__d{n}_");
    let called = match nest.tally.fields() {
        Some(fields) => Called::Parted(prefix.clone(), fields),
        None => Called::Numbered(prefix.clone()),
    };
    let Queried {
        body,
        headings,
        fields,
        ..
    } = query_in(query, nest, called)?;
    let columns = bound_to(&prefix, headings);
    Ok((super::call(body, Presence::Required), columns, fields))
}

/// The columns that `headings` are of, which are bound to `prefix` and the number of each.
fn bound_to(prefix: &str, headings: Vec<Heading>) -> Vec<Column> {
    let columns = headings.into_iter().enumerate();
    let columns = columns.map(|(index, Heading { name, look, .. })| Column {
        name,
        read: variable(format!("{prefix}{index}")),
        look,
    });
    columns.collect()
}

/// The call that binds the rows of `first` and of each query that is put to it, number `n` of the
/// subqueries, and its columns.
fn of_query(
    first: &sql::Query,
    rest: &[(SetOp, sql::Query)],
    nest: Nest<'_>,
    n: usize,
) -> Result<Bound, SqlError> {
    let prefix = format!("__d{n}_");
    let common = Around::Past(Misrecursion::Intersect, nest.around);
    let rest_of = Around::Past(Misrecursion::Except, nest.around);
    let beside = |op: SetOp| match op {
        SetOp::Union | SetOp::UnionAll | SetOp::UnionDistinct => nest,
        SetOp::Intersect | SetOp::IntersectAll | SetOp::IntersectDistinct => Nest {
            around: &common,
            ..nest
        },
        SetOp::Except | SetOp::ExceptAll | SetOp::ExceptDistinct | SetOp::Otherwise => Nest {
            around: &rest_of,
            ..nest
        },
    };
    let of_first = match rest.first() {
        Some((op @ (SetOp::Intersect | SetOp::IntersectAll | SetOp::IntersectDistinct), _)) => {
            beside(*op)
        }
        _ => nest,
    };
    let Queried {
        body, mut headings, ..
    } = query_in(first, of_first, Called::Numbered(prefix.clone()))?;
    let mut all = CompositeQueryExpr {
        span: Span::DUMMY,
        left: body.left,
        rest: Vec::with_capacity(rest.len()),
    };
    let mut looks = Vec::with_capacity(rest.len());
    for (operator, query) in rest {
        let at = Some(selected(query));
        let nest = beside(*operator);
        let Queried {
            body,
            headings: others,
            ..
        } = query_in(query, nest, Called::Numbered(prefix.clone()))?;
        if others.len() != headings.len() {
            return Err(SqlError::SetArity {
                operator: shown(*operator),
                at,
            });
        }
        all.rest.push((*operator, body.left));
        for (index, (own, other)) in headings.iter().zip(&others).enumerate() {
            let types = [(own, at), (other, returned_at(query, index))];
            let types = types.map(|(heading, at)| {
                let look = &heading.look;
                let is_told = !look.shown.is_other();
                (look.value_type.clone().filter(|_| is_told), at)
            });
            fit_together(Among::Queries(shown(*operator)), types)?;
        }
        looks.push(others);
    }
    if !looks.is_empty() {
        let queries: Vec<_> = iter::once(first)
            .chain(rest.iter().map(|(_, other)| other))
            .collect();
        alike(&mut all, &mut headings, (&looks, &queries))?;
    }
    let columns = bound_to(&prefix, headings);
    Ok((super::call(all, Presence::Required), columns))
}

/// Has each column of the queries of `all` be of one type: that which those of them that say one
/// have in common, which the quoted literals and the other numbers in it are of too. The columns of the first are
/// `headings`, those of the others `rest`, and the queries are written as `written`.
fn alike(
    all: &mut CompositeQueryExpr,
    headings: &mut [Heading],
    (rest, written): (&[Vec<Heading>], &[&sql::Query]),
) -> Result<(), SqlError> {
    let others = all.rest.iter_mut().map(|(_, query)| query);
    let queries = iter::once(&mut all.left).chain(others);
    let mut returned: Vec<_> = queries.map(returned).collect();
    for (index, heading) in headings.iter_mut().enumerate() {
        let others = rest.iter().map(|others| others.get(index));
        let looks = others.map(|other| other.and_then(|other| other.look.value_type.clone()));
        let types = iter::once(heading.look.value_type.clone()).chain(looks);
        let values = returned.iter_mut().map(|items| items.get_mut(index));
        let mut items = Vec::new();
        let mut said = Vec::new();
        for ((value, own), query) in values.zip(types).zip(written) {
            match value {
                Some(item) => {
                    if !is_open(&item.expr) {
                        said.push(own.clone());
                    }
                    items.push((&mut item.expr, own, *query));
                }
                None => said.push(own),
            }
        }
        heading.look.value_type = common_type(said);
        let Some(common) = &heading.look.value_type else {
            continue;
        };
        for (item, own, query) in items {
            if let ExprKind::Literal(Value::Text(spelt)) = &item.kind
                && let Some(why) = unread(spelt, &unbounded(common))
                && let Some(at) = returned_at(query, index)
            {
                return Err(SqlError::Unread { why, at });
            }
            let value = std::mem::replace(item, Expr::new(ExprKind::Literal(Value::Null)));
            *item = literal::alike(value, own.as_ref(), common);
        }
    }
    Ok(())
}

/// Where `query` says what its column `index` is.
pub(super) fn returned_at(query: &sql::Query, index: usize) -> Option<Location> {
    let expressions = query.items.iter().map(sql::SelectItem::expr);
    let mut expressions = expressions.map(|expr| expr.map(sql::Expr::start));
    let is_told = expressions.clone().all(|at| at.is_some());
    let at = expressions.nth(index).filter(|_| is_told).flatten();
    at.or_else(|| Some(selected(query)))
}

/// What `query` returns.
fn returned(query: &mut LinearQueryStatement) -> &mut [ReturnItem] {
    if let Some(ResultStatement::Return(returned)) = &mut query.result
        && let ReturnBody::Items { items, .. } = &mut returned.body
    {
        return items;
    }
    &mut []
}

/// Whether `value` is of the type of what it is used with.
const fn is_open(value: &Expr) -> bool {
    matches!(value.kind, ExprKind::Literal(Value::Text(_) | Value::Null))
}

/// The statement that binds each of `rows` of `VALUES`, number `n` of the subqueries, and their
/// columns.
fn of_values(rows: &[Vec<sql::Expr>], nest: Nest<'_>, n: usize) -> Result<Bound, SqlError> {
    let asking = Subqueries::new(nest);
    let scope = Scope::nested(&[], nest.outer).lowering(&asking);
    let width = rows.first().map_or(0, Vec::len);
    let row = format!("__d{n}");
    let field = |index: usize| format!("column{}", index.saturating_add(1));
    let looks = (0..width).map(|index| {
        let column = || rows.iter().filter_map(|row| row.get(index));
        scope.fit_all(Among::Values, column())?;
        Ok(Look {
            shown: scope.shown_of_rows(column()),
            value_type: scope.common_of(column()),
        })
    });
    let looks: Vec<_> = looks.collect::<Result<_, SqlError>>()?;
    let mut entries = Vec::with_capacity(rows.len());
    for values in rows {
        if values.len() != width {
            return Err(SqlError::ValuesArity {
                at: values.first().map(|value| value.at),
            });
        }
        let values = values.iter().zip(&looks).enumerate();
        let fields = values.map(|(index, (value, look))| {
            let value = scope.of_common(value, look.value_type.as_ref())?;
            Ok((field(index), value))
        });
        let fields = fields.collect::<Result<_, SqlError>>()?;
        entries.push(Expr::new(ExprKind::RecordLiteral(fields)));
    }
    let columns = looks.into_iter().enumerate().map(|(index, look)| Column {
        name: field(index),
        read: Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(variable(row.clone())),
            property: field(index),
        }),
        look,
    });
    let columns = columns.collect();
    let each = returning::each(row.clone(), entries);
    let mut parts = asking.into_calls();
    if parts.is_empty() {
        return Ok((each, columns));
    }
    parts.push(each);
    let row = return_item(variable(row.clone()), row);
    let body = linear(parts, Some(returning_items(vec![row])));
    Ok((super::call(body, Presence::Required), columns))
}

/// The statement that binds what `functions` give side by side, number `n` of the subqueries, and
/// its columns: one for each, by the `alias` of the table where there is but one, and then that
/// of `WITH ORDINALITY`.
fn of_functions(
    functions: &[sql::Function],
    ordinality: sql::Ordinality,
    (nest, alias): (Nest<'_>, Option<&String>),
    n: usize,
) -> Result<Bound, SqlError> {
    let scope = Scope::nested(&[], nest.outer);
    let mut arrays = Vec::with_capacity(functions.len());
    let mut looks = Vec::with_capacity(functions.len());
    let mut columns = Vec::with_capacity(functions.len().saturating_add(1));
    for function in functions {
        let (array, look) = if let Some(array) = scope.several(function, function.at)? {
            (array, scope.look_of(function, scope.shown_of(function)))
        } else {
            let (value, shown) = scope.alone(function)?;
            let look = scope.look_of(function, shown);
            (Expr::new(ExprKind::ListLiteral(vec![value])), look)
        };
        arrays.push(array);
        looks.push(look);
    }
    let (mut rows, reads) = side_by_side(n, arrays);
    for ((function, look), read) in functions.iter().zip(looks).zip(reads) {
        let named = named_columns(&function.name);
        if named.is_empty() {
            let alias = alias.filter(|_| functions.len() == 1);
            let name = alias.unwrap_or(&function.name).clone();
            columns.push(Column { name, read, look });
            continue;
        }
        let is_value = named.len() == 1;
        columns.extend(named.into_iter().map(|(name, value_type)| Column {
            name: name.to_owned(),
            read: if is_value {
                read.clone()
            } else {
                Expr::new(ExprKind::PropertyAccess {
                    expr: Box::new(read.clone()),
                    property: name.to_owned(),
                })
            },
            look: Look {
                value_type: Some(value_type),
                ..Look::PLAIN
            },
        }));
    }
    if matches!(ordinality, sql::Ordinality::Numbered) {
        let number = format!("__o{n}");
        columns.push(Column {
            name: String::from("ordinality"),
            read: variable(number.clone()),
            look: Look::PLAIN,
        });
        rows.ordinality = Some(ForOrdinality {
            span: Span::DUMMY,
            offset_keyword: false,
            variable: number,
        });
    }
    Ok((SimpleQueryStatement::For(rows), columns))
}

/// The statement that binds each object of the document that `function` is of, number `n` of the
/// subqueries, and its `columns`.
fn of_records(
    function: &sql::Function,
    columns: &[(sql::Name, ValueType)],
    nest: Nest<'_>,
    n: usize,
) -> Result<Bound, SqlError> {
    let refused = || SqlError::unsupported(Construct::Function, function.at);
    let scope = Scope::nested(&[], nest.outer);
    let records = scope.several(function, function.at)?.ok_or_else(refused)?;
    let row = format!("__d{n}");
    let read = columns
        .iter()
        .map(|(name, value_type)| row::field(variable(row.clone()), name, value_type));
    let read = read.collect();
    let rows = ForStatement {
        span: Span::DUMMY,
        variable: row,
        list: records,
        ordinality: None,
    };
    Ok((SimpleQueryStatement::For(rows), read))
}

/// The statement that gives a row for each entry of `arrays`, which are side by side, by number
/// `n` of the subqueries; and what reads the entry of each.
fn side_by_side(n: usize, arrays: Vec<Expr>) -> (ForStatement, Vec<Expr>) {
    let row = format!("__d{n}");
    let (list, reads) = match <[Expr; 1]>::try_from(arrays) {
        Ok([array]) => (array, vec![variable(row.clone())]),
        Err(arrays) => {
            let places = (1_i64..).take(arrays.len()).map(|place| {
                let place = Expr::new(ExprKind::Literal(place.into()));
                let entry = PostgresFunction::Element.name();
                Expr::new(call(entry, vec![variable(row.clone()), place]))
            });
            let reads = places.collect();
            let zipped = call(PostgresFunction::Zipped.name(), arrays);
            (Expr::new(zipped), reads)
        }
    };
    let rows = ForStatement {
        span: Span::DUMMY,
        variable: row,
        list,
        ordinality: None,
    };
    (rows, reads)
}

/// The statements that give a row for each entry of `arrays` and bind each of them to what
/// [`bound_as`] says.
pub(super) fn bound(n: usize, arrays: Vec<Expr>) -> [SimpleQueryStatement; 2] {
    let (rows, reads) = side_by_side(n, arrays);
    let bindings = reads.into_iter().enumerate();
    let bindings = bindings.map(|(place, value)| LetBinding {
        span: Span::DUMMY,
        variable: bound_as(n, place),
        value,
    });
    let entries = LetStatement {
        span: Span::DUMMY,
        bindings: bindings.collect(),
    };
    [
        SimpleQueryStatement::For(rows),
        SimpleQueryStatement::Let(entries),
    ]
}

/// The variable of the entry of the array at `place`, from 0, in a row of number `n`.
pub(super) fn bound_as(n: usize, place: usize) -> String {
    format!("__d{n}_{place}")
}

/// How PostgreSQL calls `operator`.
const fn shown(operator: SetOp) -> &'static str {
    match operator {
        SetOp::Union | SetOp::UnionAll | SetOp::UnionDistinct => "UNION",
        SetOp::Except | SetOp::ExceptAll | SetOp::ExceptDistinct => "EXCEPT",
        SetOp::Intersect | SetOp::IntersectAll | SetOp::IntersectDistinct => "INTERSECT",
        SetOp::Otherwise => "OTHERWISE",
    }
}
