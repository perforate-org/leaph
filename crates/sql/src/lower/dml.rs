//! `INSERT`, `UPDATE` and `DELETE` on a vertex or edge label.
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

use leaph_gql::ast::{
    DeleteDetach, DeleteStatement, Expr, ExprKind, FilterStatement, IsOrColon, LetBinding,
    LetStatement, PropertySetting, RemoveItem, RemoveStatement, SetItem, SetStatement,
    SimpleQueryStatement, WhenClause,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::types::LabelExpr;

use super::expr::Scope;
use super::recursive::Around;
use super::returning::{Returning, Rows};
use super::table::{EdgeRow, LabelRow, Naming, Table, Written};
use super::tally::Tally;
#[cfg(feature = "cypher")]
use super::upsert;
use super::{Nest, derived};
#[cfg(feature = "cypher")]
use crate::error::Construct;
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// The statements that make a change, and what it returns.
type Changed = (Vec<SimpleQueryStatement>, Returning);

/// The statements of `INSERT INTO label [(columns)] VALUES (…), …`.
pub(crate) fn insert(
    insert: &sql::Insert,
    (schema, tally): (&dyn PropertySchema, &Tally),
    rows: Rows,
) -> Result<Changed, SqlError> {
    let table = Table::changed(&insert.table, schema)?;
    if table.is_edge() {
        #[cfg(feature = "cypher")]
        if let Some(conflict) = &insert.conflict {
            // No property of an edge is unique.
            return Err(SqlError::unsupported(Construct::Clause, conflict.at));
        }
        return edge_insert(insert, table, (schema, tally), rows);
    }
    let returning = Returning::of(&insert.returning, rows, (&insert.table, &table))?;
    let columns: Vec<Written> = if insert.columns.is_empty() {
        table
            .properties()?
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
    unique(&column_names(&columns))?;
    let (mut parts, given) = given(insert, &columns, (schema, tally))?;
    #[cfg(feature = "cypher")]
    if let Some(conflict) = &insert.conflict {
        parts.extend(upsert::upsert(table, conflict, (&columns, given), schema)?);
        return Ok((parts, returning));
    }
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
                    value: table.stored(name, value),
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
    parts.extend(if labelling {
        table.into_label_insert(labelled, returning.rows())?
    } else {
        table.into_insert(vertices, returning.rows())?
    });
    Ok((parts, returning))
}

/// The names `columns` are written by, as SQL names them.
fn column_names(columns: &[Written]) -> Vec<String> {
    columns
        .iter()
        .map(|column| match column {
            Written::Id => String::from("_id"),
            Written::Src => String::from("src"),
            Written::Dst => String::from("dst"),
            Written::Property(property) => property.clone(),
        })
        .collect()
}

/// The statements of `INSERT INTO edge_label [(columns)] VALUES (…), …`: without a column list,
/// the row gives `src`, `dst` and then the declared properties.
fn edge_insert(
    insert: &sql::Insert,
    table: Table,
    (schema, tally): (&dyn PropertySchema, &Tally),
    rows: Rows,
) -> Result<Changed, SqlError> {
    let columns: Vec<Written> = if insert.columns.is_empty() {
        [Written::Src, Written::Dst]
            .into_iter()
            .chain(table.properties()?.into_iter().map(Written::Property))
            .collect()
    } else {
        insert
            .columns
            .iter()
            .map(|column| table.written(column))
            .collect::<Result<_, SqlError>>()?
    };
    unique(&column_names(&columns))?;
    let (mut parts, given) = given(insert, &columns, (schema, tally))?;
    let returning = Returning::of(&insert.returning, rows, (&insert.table, &table))?;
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
                        value: table.stored(name, value),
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
    parts.extend(table.into_edge_insert(rows, schema, returning.rows())?);
    Ok((parts, returning))
}

/// The statements of `UPDATE label SET column = value, … [WHERE …]`.
pub(crate) fn update(
    update: &sql::Update,
    schema: &dyn PropertySchema,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let tables = [Table::changed(&update.table, schema)?];
    let scope = Scope::new(&tables);
    let [table] = &tables;
    let assignments = assigned(table, &update.assignments, &scope)?;
    let filter = update
        .filter
        .as_ref()
        .map(|filter| scope.expr(filter))
        .transpose()?;
    let [table] = tables;
    let returning = Returning::of(&update.returning, rows, (&update.table, &table))?;
    let parts = table.into_change(filter, |variable, _| set(&variable, assignments))?;
    Ok((parts, returning))
}

/// The properties of `table` that `assignments` set, each once, and their values in `scope`.
pub(super) fn assigned(
    table: &Table,
    assignments: &[(sql::Name, sql::Expr)],
    scope: &Scope<'_>,
) -> Result<Vec<(String, Expr)>, SqlError> {
    let assigned = assignments.iter().map(|(column, value)| {
        let column = table.property(column)?;
        let value = table.stored(&column, scope.expr(value)?);
        Ok((column, value))
    });
    let assigned = assigned.collect::<Result<Vec<_>, SqlError>>()?;
    let columns: Vec<String> = assigned.iter().map(|(column, _)| column.clone()).collect();
    unique(&columns)?;
    Ok(assigned)
}

/// The statements of `DELETE FROM label [WHERE …]`.
///
/// A row leaves the table, not the graph: each vertex loses the label, and only a vertex left
/// with no label, which no table shows any more, is deleted, and that only when no edge touches
/// it (`NODETACH`). The values of the columns the label declares go with it, unless another
/// label the vertex keeps declares the same column; properties no label declares stay.
pub(crate) fn delete(
    delete: &sql::Delete,
    schema: &dyn PropertySchema,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let tables = [Table::changed(&delete.table, schema)?];
    let filter = delete
        .filter
        .as_ref()
        .map(|filter| Scope::new(&tables).expr(filter))
        .transpose()?;
    let [table] = tables;
    let mut returning = Returning::of(&delete.returning, rows, (&delete.table, &table))?;
    let kept = returning.kept();
    let rows = returning.rows();
    let parts = if table.is_edge() {
        table.into_change(filter, |variable, _| {
            let gone = Expr::new(ExprKind::Variable(variable));
            kept.into_iter()
                .chain([delete_of(gone, DeleteDetach::Unspecified)])
                .collect()
        })
    } else {
        let declared = table.declared_properties();
        table.into_change(filter, |variable, label| {
            let mut parts: Vec<_> = kept.into_iter().collect();
            parts.extend(leave(schema, (&variable, label), declared));
            parts.extend(delete_unlabelled(variable, rows));
            parts
        })
    };
    Ok((parts?, returning))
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
                .node_property_types(std::slice::from_ref(&other))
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

/// Refuses a column named twice.
fn unique(columns: &[String]) -> Result<(), SqlError> {
    for (index, column) in columns.iter().enumerate() {
        if columns
            .get(..index)
            .is_some_and(|earlier| earlier.contains(column))
        {
            return Err(SqlError::DuplicateColumn(column.clone()));
        }
    }
    Ok(())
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

/// The rows of values that `insert` gives `columns`, and the statement that binds what they read,
/// for each row of which they are added, when a query gives them.
///
/// Each row has a value for each of `columns`. Where `insert` names none, those of the table that
/// come last may have no value, the same ones in each row.
fn given(
    insert: &sql::Insert,
    columns: &[Written],
    (schema, tally): (&dyn PropertySchema, &Tally),
) -> Result<(Vec<SimpleQueryStatement>, Vec<Given>), SqlError> {
    let (parts, rows): (_, Vec<Given>) = match &insert.rows {
        sql::InsertRows::Values(rows) => {
            let scope = Scope::new(&[]);
            let value = |value: &Option<sql::Expr>| {
                let value = value.as_ref();
                value.map(|value| scope.expr(value)).transpose()
            };
            let rows = rows.iter().map(|row| row.iter().map(value).collect());
            (Vec::new(), rows.collect::<Result<_, SqlError>>()?)
        }
        sql::InsertRows::Query(query) => {
            let nest = Nest {
                schema,
                tally,
                outer: None,
                naming: Naming::AsWritten,
                around: &Around::Nothing,
            };
            let (called, columns) = derived::of_insert(query, nest)?;
            let row = columns.into_iter().map(|column| Some(column.read));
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
        }),
        None => Ok((parts, rows)),
    }
}
