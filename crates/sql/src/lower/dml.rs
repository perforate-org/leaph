//! `INSERT`, `UPDATE` and `DELETE` on a vertex or edge label; `MERGE` is in [`super::merge`].
//!
//! `INSERT INTO label (…) VALUES (…), …`, or with a query in place of `VALUES`, inserts one vertex per row; when the columns include
//! `id`, each row instead adds the label to the existing vertex with that `id`, which must not
//! have it yet. `UPDATE label SET … WHERE …` matches the rows and sets their properties; with
//! more than one assignment every value is first bound with `LET`, so each reads the row as it
//! was, as SQL requires. `DELETE FROM label WHERE …` takes the label and the values of its
//! columns off the rows' vertices, and deletes, with `NODETACH`, those left with no label, so a
//! vertex that still has edges is refused rather than taking its edges with it. What a change
//! gives back is in [`super::returning`].
//!
//! On an edge table, `INSERT` names each edge's endpoints in `src` and `dst`, by the key of
//! their label or by their `id`; `UPDATE` sets the edges' properties; and `DELETE` deletes the
//! edges.

use std::collections::BTreeSet;
use std::iter;
use std::slice::from_ref;

use leaph_gql::ast::{
    DeleteDetach, DeleteStatement, Expr, ExprKind, FilterStatement, IsOrColon, LetBinding,
    LetStatement, PropertySetting, RemoveItem, RemoveStatement, SetItem, SetStatement,
    SimpleQueryStatement, WhenClause,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::types::LabelExpr;

use super::aim::Aim;
use super::derived::returned_at;
use super::expr::Scope;
use super::fitting::fit_column;
use super::from::From;
use super::merge::merge;
use super::returning::{Ended, Fate, Returning, Rows};
use super::several;
use super::subquery::Subqueries;
use super::table::{EdgeRow, LabelRow, Sight, Table, Written};
#[cfg(feature = "cypher")]
use super::upsert;
use super::{Nest, Selected, derived};
use crate::error::{Location, Position, SqlError};
use crate::syntax::ast as sql;

/// The statements that make a change, and what it returns.
pub(super) struct Changed {
    /// What is done before.
    pub(super) before: Vec<SimpleQueryStatement>,
    /// What makes it.
    pub(super) parts: Vec<SimpleQueryStatement>,
    /// What it returns.
    pub(super) returning: Returning,
}

impl Changed {
    /// By `parts`, returning `returning`.
    const fn by(parts: Vec<SimpleQueryStatement>, returning: Returning) -> Self {
        Self {
            before: Vec::new(),
            parts,
            returning,
        }
    }

    /// It, ended in what it returns once that is `called` as it is to be.
    pub(super) fn ending(self, called: impl FnOnce(&mut Selected)) -> Ended {
        let mut ended = self.returning.ending(self.parts, called);
        ended.before.splice(..0, self.before);
        ended
    }
}

/// The statements that make `change`, and what it returns, which is `returned`; they end in
/// `rows`.
pub(super) fn change(
    change: &sql::Change,
    returned: &sql::Returned,
    nest: Nest<'_>,
    rows: Rows,
) -> Result<Changed, SqlError> {
    match change {
        sql::Change::Insert(change) => insert(change, returned, nest, rows),
        sql::Change::Update(change) => update(change, returned, nest, rows),
        sql::Change::Delete(change) => delete(change, returned, nest, rows),
        sql::Change::Merge(change) => merge(change, returned, nest, rows),
    }
}

/// The statements of `INSERT INTO label [(columns)] VALUES (…), …`.
fn insert(
    insert: &sql::Insert,
    returned: &sql::Returned,
    nest: Nest<'_>,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let table = Table::changed(&insert.table, nest.schema)?;
    if table.is_edge() {
        #[cfg(feature = "cypher")]
        if let Some(conflict) = insert.conflict.as_deref() {
            upsert::never(&table, conflict)?;
        }
        return edge_insert(insert, (table, returned), nest, rows);
    }
    let columns: Vec<Written> = if insert.columns.is_empty() {
        table
            .properties(Some(insert.table.at))?
            .into_iter()
            .map(Written::Property)
            .collect()
    } else {
        insert
            .columns
            .iter()
            .map(|column| table.written(column))
            .collect::<Result<_, SqlError>>()?
    };
    unique(&column_names(&columns), &insert.columns)?;
    let mut values = given(insert, (&table, &columns), nest)?;
    let beside = std::mem::take(&mut values.beside);
    let tables: Vec<Table> = iter::once(table.clone()).chain(beside).collect();
    #[cfg(feature = "cypher")]
    let fate = upsert::fate(&table, insert.conflict.as_deref());
    #[cfg(not(feature = "cypher"))]
    let fate = Fate::Added;
    let given_back = (&insert.table, &fate, tables.as_slice());
    let returning = Returning::of(returned, rows, given_back, nest)?;
    #[cfg(feature = "cypher")]
    let mut returning = returning;
    #[cfg(feature = "cypher")]
    if let Some(conflict) = insert.conflict.as_deref() {
        let conflict = (conflict, insert.overriding, returning.was());
        let Values {
            mut parts, rows, ..
        } = values;
        parts.extend(upsert::upsert(table, conflict, (&columns, rows), nest)?);
        return Ok(Changed::by(parts, returning));
    }
    let Values {
        mut parts,
        rows: given,
        ..
    } = values.into_one((&table, &columns), nest.schema)?;
    let labelling = columns.iter().any(|column| matches!(column, Written::Id));
    let mut vertices = Vec::with_capacity(given.len());
    let mut labelled = Vec::new();
    for row in given {
        let mut id = None;
        let mut properties = Vec::with_capacity(row.len());
        for (column, value) in columns.iter().zip(row) {
            let Some(value) = value else {
                has_default(&table, column)?;
                continue;
            };
            match column {
                Written::Id => id = Some(value),
                Written::Property(name) => properties.push(PropertySetting {
                    span: Span::DUMMY,
                    name: name.clone(),
                    value,
                }),
                Written::Src | Written::Dst => {
                    return Err(SqlError::NotLabel(table.name().to_owned()));
                }
            }
        }
        match id {
            Some(id) => labelled.push(LabelRow { id, properties }),
            None => vertices.push(properties),
        }
    }
    if labelling {
        parts.extend(nest.catching_up());
    }
    parts.extend(if labelling {
        table.into_label_insert(labelled, returning.rows())?
    } else {
        table.into_insert(vertices, insert.overriding, returning.rows())?
    });
    Ok(Changed::by(parts, returning))
}

impl Values {
    /// These, the values of `columns` of `table`, as those of one row that is bound to each, if
    /// they can be.
    ///
    /// Where they cannot, and each row finds vertices of its own, there may be only so many: they
    /// are all found side by side.
    fn into_one(
        mut self,
        (table, columns): (&Table, &[Written]),
        schema: &dyn PropertySchema,
    ) -> Result<Self, SqlError> {
        let (bound, rows) = several::as_one(table, &table.with_types(columns, schema), self.rows);
        self.parts.extend(bound);
        self.rows = rows;
        let found = columns
            .iter()
            .filter(|column| column.names_vertex())
            .count();
        if self.rows.len() > 1 && self.rows.len().saturating_mul(found) > From::MOST {
            return Err(SqlError::TooManyTables { most: From::MOST });
        }
        Ok(self)
    }
}

/// The names `columns` are written by, as SQL names them.
fn column_names(columns: &[Written]) -> Vec<String> {
    let names = columns.iter().map(Written::name);
    names.map(str::to_owned).collect()
}

/// The statements of `INSERT INTO edge_label [(columns)] VALUES (…), …`: without a column list,
/// the row gives `src`, `dst` and then the declared properties.
fn edge_insert(
    insert: &sql::Insert,
    (table, returned): (Table, &sql::Returned),
    nest: Nest<'_>,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let columns: Vec<Written> = if insert.columns.is_empty() {
        [Written::Src, Written::Dst]
            .into_iter()
            .chain(
                table
                    .properties(Some(insert.table.at))?
                    .into_iter()
                    .map(Written::Property),
            )
            .collect()
    } else {
        insert
            .columns
            .iter()
            .map(|column| table.written(column))
            .collect::<Result<_, SqlError>>()?
    };
    unique(&column_names(&columns), &insert.columns)?;
    let Values {
        mut parts,
        rows: given,
        beside,
    } = given(insert, (&table, &columns), nest)?.into_one((&table, &columns), nest.schema)?;
    let tables: Vec<Table> = iter::once(table.clone()).chain(beside).collect();
    let given_back = (&insert.table, &Fate::Added, tables.as_slice());
    let returning = Returning::of(returned, rows, given_back, nest)?;
    let rows = given
        .into_iter()
        .map(|row| {
            let (mut src, mut dst, mut properties) = (None, None, Vec::new());
            for (column, value) in columns.iter().zip(row) {
                let Some(value) = value else {
                    has_default(&table, column)?;
                    continue;
                };
                match column {
                    Written::Src => src = Some(value),
                    Written::Dst => dst = Some(value),
                    Written::Property(name) => properties.push(PropertySetting {
                        span: Span::DUMMY,
                        name: name.clone(),
                        value,
                    }),
                    Written::Id => {
                        return Err(SqlError::ImplicitColumnWrite {
                            table: table.name().to_owned(),
                            column: String::from("_id"),
                        });
                    }
                }
            }
            let (Some(src), Some(dst)) = (src, dst) else {
                return Err(SqlError::MissingEndpoint(table.name().to_owned()));
            };
            Ok(EdgeRow {
                src,
                dst,
                properties,
            })
        })
        .collect::<Result<_, SqlError>>()?;
    parts.extend(nest.catching_up());
    parts.extend(table.into_edge_insert(rows, insert.overriding, nest.schema, returning.rows())?);
    Ok(Changed::by(parts, returning))
}

/// The statements of `UPDATE label SET column = value, … [FROM …] [WHERE …]`.
fn update(
    update: &sql::Update,
    returned: &sql::Returned,
    nest: Nest<'_>,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let table = Table::changed(&update.table, nest.schema)?;
    let _label = table.changed_label()?;
    let variable = table.variable().to_owned();
    let aim = Aim::at(table.clone(), &update.from, update.filter.as_ref(), nest)?;
    let mut assignments = assigned(&table, &update.assignments, aim.scope(), nest.schema)?;
    let mut returning = Returning::of(
        returned,
        rows,
        (&update.table, &Fate::Changed, aim.tables()),
        nest,
    )?;
    let values = assignments.iter_mut().map(|(_, value)| value);
    let mut parts = aim.into_rows(&variable, values, returning.values())?;
    parts.extend(returning.was());
    parts.extend(set(&variable, assignments));
    Ok(Changed::by(parts, returning))
}

/// The properties of `table` that `assignments` set, each once, and their values in `scope`.
pub(super) fn assigned(
    table: &Table,
    assignments: &[sql::Assignment],
    scope: Scope<'_>,
    schema: &dyn PropertySchema,
) -> Result<Vec<(String, Expr)>, SqlError> {
    let mut assigned = Vec::with_capacity(assignments.len());
    let mut parts: Vec<(String, Expr)> = Vec::new();
    for assignment in assignments {
        match assignment {
            sql::Assignment::Part {
                column,
                places,
                value,
            } => {
                let property = table.property(column)?;
                let place = parts.iter().position(|(other, _)| *other == property);
                // Each goes on with what the one before has made of the column.
                let whole = match place.map(|place| parts.swap_remove(place)) {
                    Some((_, whole)) => whole,
                    None => table.column(column, Sight::Joined)?.0,
                };
                let whole = scope.with_part((table, &property, whole), places, value)?;
                parts.push((property, whole));
            }
            sql::Assignment::Values(values) => {
                for (column, value) in values {
                    let column = table.property(column)?;
                    let value = match value {
                        Some(value) => {
                            scope.fit_rows(value, Position::Update)?;
                            scope.fit_stored((table, &column), value)?;
                            table.stored(&column, scope.expr(value)?)
                        }
                        None => scope.default_value(table.default_of(&column, schema)),
                    };
                    assigned.push((column, value));
                }
            }
            sql::Assignment::Row(columns, query) => {
                let values = scope.only_row(query, columns.len())?;
                for (column, value) in columns.iter().zip(values) {
                    let column = table.property(column)?;
                    let value = table.stored(&column, value);
                    assigned.push((column, value));
                }
            }
        }
    }
    assigned.extend(parts);
    let columns: Vec<String> = assigned.iter().map(|(column, _)| column.clone()).collect();
    if let Some(twice) = repeated(&columns) {
        let column = columns.get(twice).cloned().unwrap_or_default();
        return Err(SqlError::AssignedTwice(column));
    }
    Ok(assigned)
}

/// The statements of `DELETE FROM label [USING …] [WHERE …]`.
///
/// A row leaves the table, not the graph: each vertex loses the label, and only a vertex left
/// with no label, which no table shows any more, is deleted, and that only when no edge touches
/// it (`NODETACH`). The values of the columns the label declares go with it, unless another
/// label the vertex keeps declares the same column; properties no label declares stay.
fn delete(
    delete: &sql::Delete,
    returned: &sql::Returned,
    nest: Nest<'_>,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let table = Table::changed(&delete.table, nest.schema)?;
    let label = table.changed_label()?.to_owned();
    let variable = table.variable().to_owned();
    let aim = Aim::at(table.clone(), &delete.using, delete.filter.as_ref(), nest)?;
    let mut returning = Returning::of(
        returned,
        rows,
        (&delete.table, &Fate::Gone, aim.tables()),
        nest,
    )?;
    let mut parts = aim.into_rows(&variable, returning.values(), iter::empty())?;
    parts.extend(returning.kept());
    if table.is_edge() {
        let gone = Expr::new(ExprKind::Variable(variable));
        parts.push(delete_of(gone, DeleteDetach::Unspecified));
    } else {
        parts.extend(leave(
            nest.schema,
            (&variable, label),
            table.declared_properties(),
        ));
        parts.extend(delete_unlabelled(variable, returning.rows()));
    }
    Ok(Changed::by(parts, returning))
}

/// The statements that take `label` off the vertex bound to `variable`, and the values of
/// `declared`, the columns it declares.
fn leave(
    schema: &dyn PropertySchema,
    (variable, label): (&str, String),
    declared: Vec<String>,
) -> Vec<SimpleQueryStatement> {
    let (kept, cleared) = owned_values(schema, variable, &label, declared);
    let mut removed: Vec<RemoveItem> = cleared
        .into_iter()
        .map(|property| RemoveItem::Property {
            span: Span::DUMMY,
            variable: variable.to_owned(),
            property,
        })
        .collect();
    removed.push(RemoveItem::Label {
        span: Span::DUMMY,
        variable: variable.to_owned(),
        label,
        is_or_colon: IsOrColon::Colon,
    });
    let mut parts = vec![SimpleQueryStatement::Remove(RemoveStatement {
        span: Span::DUMMY,
        items: removed,
    })];
    if !kept.is_empty() {
        parts.push(SimpleQueryStatement::Set(SetStatement {
            span: Span::DUMMY,
            items: kept,
        }));
    }
    parts
}

/// The statements that delete the vertex bound to `variable` if it has no label left: they drop
/// the row of one that has, or where [`Rows::Each`] is asked for delete null there.
fn delete_unlabelled(variable: String, rows: Rows) -> [SimpleQueryStatement; 2] {
    let vertex = Expr::new(ExprKind::Variable(variable));
    let unlabelled = Expr::new(ExprKind::IsLabeled {
        expr: Box::new(vertex.clone()),
        label: LabelExpr::Wildcard,
        negated: true,
    });
    match rows {
        Rows::Any => [
            SimpleQueryStatement::Filter(FilterStatement {
                span: Span::DUMMY,
                where_keyword: false,
                condition: unlabelled,
            }),
            delete_of(vertex, DeleteDetach::NoDetach),
        ],
        Rows::Each => {
            let gone = String::from("__gone");
            let bound = LetBinding {
                span: Span::DUMMY,
                variable: gone.clone(),
                value: Expr::new(ExprKind::CaseSearched {
                    when_clauses: vec![WhenClause {
                        span: Span::DUMMY,
                        condition: unlabelled,
                        result: vertex,
                    }],
                    else_clause: None,
                }),
            };
            [
                SimpleQueryStatement::Let(LetStatement {
                    span: Span::DUMMY,
                    bindings: vec![bound],
                }),
                delete_of(Expr::new(ExprKind::Variable(gone)), DeleteDetach::NoDetach),
            ]
        }
    }
}

/// `DELETE element`.
fn delete_of(element: Expr, detach: DeleteDetach) -> SimpleQueryStatement {
    SimpleQueryStatement::Delete(DeleteStatement {
        span: Span::DUMMY,
        detach,
        items: vec![element],
    })
}

/// What happens to the values of `declared`, the columns `label` declares, when the vertex
/// bound to `variable` loses the label: a column no other label declares is removed; one that
/// other labels declare too keeps its value only while the vertex has one of them, so once the
/// label is off it is set to itself or else to null (a `CASE` without `ELSE`).
fn owned_values(
    schema: &dyn PropertySchema,
    variable: &str,
    label: &str,
    declared: Vec<String>,
) -> (Vec<SetItem>, Vec<String>) {
    let others: Vec<(String, Vec<String>)> = schema
        .node_labels()
        .into_iter()
        .filter(|other| other != label)
        .map(|other| {
            let columns = schema
                .node_property_types(from_ref(&other))
                .into_iter()
                .map(|(column, _, _)| column)
                .collect();
            (other, columns)
        })
        .collect();
    let mut kept = Vec::new();
    let mut cleared = Vec::new();
    for column in declared {
        let sharing = others
            .iter()
            .filter(|(_, columns)| columns.contains(&column))
            .map(|(other, _)| LabelExpr::Name(other.clone()))
            .reduce(|all, next| LabelExpr::Or(Box::new(all), Box::new(next)));
        let Some(sharing) = sharing else {
            cleared.push(column);
            continue;
        };
        let read = || {
            Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::new(ExprKind::Variable(variable.to_owned()))),
                property: column.clone(),
            })
        };
        let still_shown = Expr::new(ExprKind::IsLabeled {
            expr: Box::new(Expr::new(ExprKind::Variable(variable.to_owned()))),
            label: sharing,
            negated: false,
        });
        let value = Expr::new(ExprKind::CaseSearched {
            when_clauses: vec![WhenClause {
                span: Span::DUMMY,
                condition: still_shown,
                result: read(),
            }],
            else_clause: None,
        });
        kept.push(SetItem::Property {
            span: Span::DUMMY,
            variable: variable.to_owned(),
            property: column.clone(),
            value,
        });
    }
    (kept, cleared)
}

/// `SET variable.column = value, …`; with more than one assignment, each value is bound with
/// `LET` (as `__set_<column>`) first so that none reads a property another has already set.
fn set(variable: &str, assignments: Vec<(String, Expr)>) -> Vec<SimpleQueryStatement> {
    let item = |property: String, value: Expr| SetItem::Property {
        span: Span::DUMMY,
        variable: variable.to_owned(),
        property,
        value,
    };
    if assignments.len() <= 1 {
        return vec![SimpleQueryStatement::Set(SetStatement {
            span: Span::DUMMY,
            items: assignments
                .into_iter()
                .map(|(column, value)| item(column, value))
                .collect(),
        })];
    }
    let (bindings, items) = assignments
        .into_iter()
        .map(|(column, value)| {
            let bound = format!("__set_{column}");
            let binding = LetBinding {
                span: Span::DUMMY,
                variable: bound.clone(),
                value,
            };
            (binding, item(column, Expr::new(ExprKind::Variable(bound))))
        })
        .unzip();
    vec![
        SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings,
        }),
        SimpleQueryStatement::Set(SetStatement {
            span: Span::DUMMY,
            items,
        }),
    ]
}

/// Refuses `columns` of which one is named again, which the statement calls as in `named`.
fn unique(columns: &[String], named: &[sql::Name]) -> Result<(), SqlError> {
    let Some(twice) = repeated(columns) else {
        return Ok(());
    };
    let column = columns.get(twice).cloned().unwrap_or_default();
    let at = named.get(twice).and_then(|name| name.at);
    Err(SqlError::RedeclaredColumn { column, at })
}

/// The place of the first of `columns` that is there before.
fn repeated(columns: &[String]) -> Option<usize> {
    let mut seen = BTreeSet::new();
    columns.iter().position(|column| !seen.insert(column))
}

/// Nothing, if a row may leave `column` of `table` to its default. What an edge goes between, or the
/// vertex that a label is added to, has none.
fn has_default(table: &Table, column: &Written) -> Result<(), SqlError> {
    match column {
        Written::Property(_) => Ok(()),
        Written::Src | Written::Dst => Err(SqlError::MissingEndpoint(table.name().to_owned())),
        Written::Id => Err(SqlError::ImplicitColumnWrite {
            table: table.name().to_owned(),
            column: String::from("_id"),
        }),
    }
}

/// The values of a row, `None` for one that is left to its default.
pub(super) type Given = Vec<Option<Expr>>;

/// The rows that an `INSERT` adds.
struct Values {
    /// The statements that bind what they read, for each row of which they are added.
    parts: Vec<SimpleQueryStatement>,
    /// The values of each.
    rows: Vec<Given>,
    /// The tables that they are read of, where what is returned may read those too.
    beside: Vec<Table>,
}

/// Where the first value of `insert` is that has none of its `wanted` columns, or the first of these
/// that has no value.
fn unmatched(insert: &sql::Insert, wanted: usize) -> Option<Location> {
    let excess = |row: &[Option<sql::Expr>]| row.get(wanted)?.as_ref().map(|value| value.at);
    let (excess, given) = match &insert.rows {
        sql::InsertRows::Values(rows) => {
            let row = rows.iter().find(|row| row.len() != wanted)?;
            (excess(row), row.len())
        }
        sql::InsertRows::Each(_, row) => (excess(row), row.len()),
        sql::InsertRows::Query(query) => match query.items.get(wanted) {
            Some(sql::SelectItem::Expr { expr, .. }) => (Some(expr.at), wanted),
            _ => (None, query.items.len()),
        },
    };
    excess.or_else(|| insert.columns.get(given)?.at)
}

/// Refuses `rows` of which one has not as many values as the one before it.
fn even(rows: &[Vec<Option<sql::Expr>>]) -> Result<(), SqlError> {
    let uneven = rows.windows(2).find_map(|pair| match pair {
        [one, next] if one.len() != next.len() => Some(next),
        _ => None,
    });
    uneven.map_or(Ok(()), |row| {
        let first = row.first().and_then(Option::as_ref);
        Err(SqlError::ValuesArity {
            at: first.map(|value| value.at),
        })
    })
}

/// The rows of values that `insert` gives `columns`.
///
/// Each row has a value for each of `columns`. Where `insert` names none, those of the table that
/// come last may have no value, the same ones in each row.
fn given(
    insert: &sql::Insert,
    (table, columns): (&Table, &[Written]),
    nest: Nest<'_>,
) -> Result<Values, SqlError> {
    let mut beside = Vec::new();
    let (parts, rows): (_, Vec<Given>) = match &insert.rows {
        sql::InsertRows::Values(rows) => {
            even(rows)?;
            if let Some(row) = rows.first().filter(|row| row.len() > columns.len()) {
                return Err(SqlError::InsertArity {
                    columns: columns.len(),
                    values: row.len(),
                    at: unmatched(insert, columns.len()),
                });
            }
            let asking = Subqueries::new(nest);
            let scope = Scope::nested(&[], nest.outer).lowering(&asking);
            let rows = rows.iter().map(|row| values(scope, (table, columns), row));
            let rows = rows.collect::<Result<_, SqlError>>()?;
            (asking.into_calls(), rows)
        }
        sql::InsertRows::Each(query, row) => {
            let from = From::lower(query, nest)?;
            beside.clone_from(&from.tables);
            let asking = Subqueries::new(nest);
            let scope = Scope::nested(&beside, nest.outer).lowering(&asking);
            let row = values(scope, (table, columns), row)?;
            (from.into_parts(nest, asking.into_calls(), None)?, vec![row])
        }
        sql::InsertRows::Query(query) => {
            let (called, given) = derived::of_insert(query, nest)?;
            for (index, (column, given)) in columns.iter().zip(&given).enumerate() {
                if let Written::Property(column) = column {
                    let look = &given.look;
                    let own = look.value_type.clone().filter(|_| !look.shown.is_other());
                    fit_column((table, column), own, returned_at(query, index))?;
                }
            }
            let row = given.into_iter().map(|column| Some(column.read));
            (vec![called], vec![row.collect()])
        }
    };
    let mut wanted = columns.len();
    if insert.columns.is_empty() {
        wanted = rows.first().map_or(0, Vec::len).min(wanted);
    }
    match rows.iter().find(|row| row.len() != wanted) {
        Some(row) => Err(SqlError::InsertArity {
            columns: wanted,
            values: row.len(),
            at: unmatched(insert, wanted),
        }),
        None => Ok(Values {
            parts,
            rows: stored(table, columns, rows),
            beside,
        }),
    }
}

/// `rows`, each value as the one of `columns` of `table` that it is for keeps it.
fn stored(table: &Table, columns: &[Written], mut rows: Vec<Given>) -> Vec<Given> {
    for row in &mut rows {
        for (column, value) in columns.iter().zip(row) {
            if let Written::Property(name) = column {
                *value = value.take().map(|value| table.stored(name, value));
            }
        }
    }
    rows
}

/// The values of `row` in `scope`.
fn values(
    scope: Scope<'_>,
    (table, columns): (&Table, &[Written]),
    row: &[Option<sql::Expr>],
) -> Result<Given, SqlError> {
    let values = row.iter().enumerate().map(|(index, value)| {
        let value = value.as_ref().map(|value| {
            scope.fit_rows(value, Position::Values)?;
            if let Some(Written::Property(column)) = columns.get(index) {
                scope.fit_stored((table, column), value)?;
            }
            scope.expr(value)
        });
        value.transpose()
    });
    values.collect()
}
