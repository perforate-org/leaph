//! `INSERT`, `UPDATE` and `DELETE` on a vertex or edge label.
//!
//! `INSERT INTO label (…) VALUES (…), …` inserts one vertex per row. `UPDATE label SET … WHERE …`
//! matches the rows and sets their properties; with more than one assignment every value is
//! first bound with `LET`, so each reads the row as it was, as SQL requires. `DELETE FROM label
//! WHERE …` takes the label off the rows' vertices, and deletes, with `NODETACH`, those left
//! with no label, so a vertex that still has edges is refused rather than taking its edges with
//! it.
//!
//! On an edge table, `INSERT` names each edge's endpoints in `src` and `dst`, by the key of
//! their label or by their `id`; `UPDATE` sets the edges' properties; and `DELETE` deletes the
//! edges.

use leaph_gql::ast::{
    DeleteDetach, DeleteStatement, Expr, ExprKind, FilterStatement, IsOrColon, LetBinding,
    LetStatement, PropertySetting, RemoveItem, RemoveStatement, SetItem, SetStatement,
    SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::types::LabelExpr;

use super::expr::Scope;
use super::table::{EdgeRow, Naming, Table, Written};
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// The statements of `INSERT INTO label [(columns)] VALUES (…), …`.
pub(crate) fn insert(
    insert: &sql::Insert,
    schema: &dyn PropertySchema,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let table = Table::from_sql(&insert.table, schema, Naming::AsWritten)?;
    if table.is_edge() {
        return edge_insert(insert, table, schema);
    }
    let columns: Vec<String> = if insert.columns.is_empty() {
        table.properties()?
    } else {
        insert
            .columns
            .iter()
            .map(|column| table.property(column))
            .collect::<Result<_, SqlError>>()?
    };
    unique(&columns)?;
    let scope = Scope::new(&[]);
    let rows = insert
        .rows
        .iter()
        .map(|row| {
            if row.len() != columns.len() {
                return Err(SqlError::InsertArity {
                    columns: columns.len(),
                    values: row.len(),
                });
            }
            columns
                .iter()
                .zip(row)
                .map(|(column, value)| {
                    Ok(PropertySetting {
                        span: Span::DUMMY,
                        name: column.clone(),
                        value: scope.expr(value)?,
                    })
                })
                .collect()
        })
        .collect::<Result<_, SqlError>>()?;
    table.into_insert(rows)
}

/// The statements of `INSERT INTO edge_label [(columns)] VALUES (…), …`: without a column list,
/// the row gives `src`, `dst` and then the declared properties.
fn edge_insert(
    insert: &sql::Insert,
    table: Table,
    schema: &dyn PropertySchema,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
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
    let names: Vec<String> = columns
        .iter()
        .map(|column| match column {
            Written::Src => String::from("src"),
            Written::Dst => String::from("dst"),
            Written::Property(property) => property.clone(),
        })
        .collect();
    unique(&names)?;
    let scope = Scope::new(&[]);
    let rows = insert
        .rows
        .iter()
        .map(|row| {
            if row.len() != columns.len() {
                return Err(SqlError::InsertArity {
                    columns: columns.len(),
                    values: row.len(),
                });
            }
            let (mut src, mut dst, mut properties) = (None, None, Vec::new());
            for (column, value) in columns.iter().zip(row) {
                let value = scope.expr(value)?;
                match column {
                    Written::Src => src = Some(value),
                    Written::Dst => dst = Some(value),
                    Written::Property(name) => properties.push(PropertySetting {
                        span: Span::DUMMY,
                        name: name.clone(),
                        value,
                    }),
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
    table.into_edge_insert(rows, schema)
}

/// The statements of `UPDATE label SET column = value, … [WHERE …]`.
pub(crate) fn update(
    update: &sql::Update,
    schema: &dyn PropertySchema,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let tables = [Table::from_sql(&update.table, schema, Naming::AsWritten)?];
    let scope = Scope::new(&tables);
    let assignments = update
        .assignments
        .iter()
        .map(|(column, value)| {
            let [table] = &tables;
            Ok((table.property(column)?, scope.expr(value)?))
        })
        .collect::<Result<Vec<_>, SqlError>>()?;
    let columns: Vec<String> = assignments
        .iter()
        .map(|(column, _)| column.clone())
        .collect();
    unique(&columns)?;
    let filter = update
        .filter
        .as_ref()
        .map(|filter| scope.expr(filter))
        .transpose()?;
    let [table] = tables;
    table.into_change(filter, |variable, _| set(&variable, assignments))
}

/// The statements of `DELETE FROM label [WHERE …]`.
///
/// A row leaves the table, not the graph: each vertex loses the label, and only a vertex left
/// with no label, which no table shows any more, is deleted, and that only when no edge touches
/// it (`NODETACH`). The vertex keeps its properties while another label shows it.
pub(crate) fn delete(
    delete: &sql::Delete,
    schema: &dyn PropertySchema,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let tables = [Table::from_sql(&delete.table, schema, Naming::AsWritten)?];
    let filter = delete
        .filter
        .as_ref()
        .map(|filter| Scope::new(&tables).expr(filter))
        .transpose()?;
    let [table] = tables;
    if table.is_edge() {
        return table.into_change(filter, |variable, _| {
            vec![SimpleQueryStatement::Delete(DeleteStatement {
                span: Span::DUMMY,
                detach: DeleteDetach::Unspecified,
                items: vec![Expr::new(ExprKind::Variable(variable))],
            })]
        });
    }
    table.into_change(filter, |variable, label| {
        let vertex = || Expr::new(ExprKind::Variable(variable.clone()));
        let unlabelled = Expr::new(ExprKind::IsLabeled {
            expr: Box::new(vertex()),
            label: LabelExpr::Wildcard,
            negated: true,
        });
        vec![
            SimpleQueryStatement::Remove(RemoveStatement {
                span: Span::DUMMY,
                items: vec![RemoveItem::Label {
                    span: Span::DUMMY,
                    variable: variable.clone(),
                    label,
                    is_or_colon: IsOrColon::Colon,
                }],
            }),
            SimpleQueryStatement::Filter(FilterStatement {
                span: Span::DUMMY,
                where_keyword: false,
                condition: unlabelled,
            }),
            SimpleQueryStatement::Delete(DeleteStatement {
                span: Span::DUMMY,
                detach: DeleteDetach::NoDetach,
                items: vec![vertex()],
            }),
        ]
    })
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
