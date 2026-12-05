//! `INSERT`, `UPDATE` and `DELETE` on a vertex label.
//!
//! `INSERT INTO label (…) VALUES (…), …` inserts one vertex per row. `UPDATE label SET … WHERE …`
//! matches the rows and sets their properties; with more than one assignment every value is
//! first bound with `LET`, so each reads the row as it was, as SQL requires. `DELETE FROM label
//! WHERE …` matches the rows and deletes them with `NODETACH`, so a vertex that still has edges
//! is refused rather than taking its edges with it.

use leaph_gql::ast::{
    DeleteDetach, DeleteStatement, Expr, ExprKind, LetBinding, LetStatement, PropertySetting,
    SetItem, SetStatement, SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;

use super::expr::Scope;
use super::table::{Naming, Table};
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// The statements of `INSERT INTO label [(columns)] VALUES (…), …`.
pub(crate) fn insert(
    insert: &sql::Insert,
    schema: &dyn PropertySchema,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let table = Table::from_sql(&insert.table, schema, Naming::AsWritten)?;
    let columns = if insert.columns.is_empty() {
        table
            .all_columns()?
            .into_iter()
            .map(|(_, column)| column)
            .collect()
    } else {
        for column in &insert.columns {
            table.column(column.clone())?;
        }
        insert.columns.clone()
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
            table.column(column.clone())?;
            Ok((column.clone(), scope.expr(value)?))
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
    table.into_change(filter, |variable| set(&variable, assignments))
}

/// The statements of `DELETE FROM label [WHERE …]`.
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
    table.into_change(filter, |variable| {
        vec![SimpleQueryStatement::Delete(DeleteStatement {
            span: Span::DUMMY,
            detach: DeleteDetach::NoDetach,
            items: vec![Expr::new(ExprKind::Variable(variable))],
        })]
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
