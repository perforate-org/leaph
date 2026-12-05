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
use sqlparser::ast::{
    Assignment, AssignmentTarget, Delete, FromTable, Insert, ObjectName as SqlObjectName,
    ObjectNamePart, SetExpr, TableObject, TableWithJoins, Update,
};

use super::expr::Scope;
use super::name;
use super::table::Table;
use crate::error::{Construct, SqlError};
use crate::graph_table::GraphTables;

/// The statements of `INSERT INTO label [(columns)] VALUES (…), …`.
pub(crate) fn insert(
    insert: &Insert,
    schema: &dyn PropertySchema,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let refused = insert.or.is_some()
        || insert.ignore
        || insert.overwrite
        || !insert.assignments.is_empty()
        || insert.partitioned.is_some()
        || !insert.after_columns.is_empty()
        || insert.overriding.is_some()
        || insert.on.is_some()
        || insert.returning.is_some()
        || insert.output.is_some()
        || insert.replace_into
        || insert.priority.is_some()
        || insert.insert_alias.is_some()
        || insert.settings.is_some()
        || insert.by_name
        || insert.has_table_keyword
        || !insert.optimizer_hints.is_empty();
    if refused {
        return Err(SqlError::unsupported(Construct::Clause, insert));
    }
    let TableObject::TableName(object) = &insert.table else {
        return Err(SqlError::unsupported(Construct::TableFactor, &insert.table));
    };
    let alias = insert.table_alias.as_ref().map(|alias| name(&alias.alias));
    let table = Table::label(object, alias, schema)?;
    let Some(source) = &insert.source else {
        return Err(SqlError::unsupported(Construct::QueryBody, insert));
    };
    let SetExpr::Values(values) = source.body.as_ref() else {
        return Err(SqlError::unsupported(Construct::QueryBody, source));
    };
    if source.with.is_some() || source.order_by.is_some() || source.limit_clause.is_some() {
        return Err(SqlError::unsupported(Construct::QueryBody, source));
    }
    let columns = if insert.columns.is_empty() {
        table
            .all_columns()?
            .into_iter()
            .map(|(_, column)| column)
            .collect()
    } else {
        insert
            .columns
            .iter()
            .map(|column| {
                let column = column_name(column)?;
                table.column(column.clone())?;
                Ok(column)
            })
            .collect::<Result<Vec<_>, SqlError>>()?
    };
    unique(&columns)?;
    let scope = Scope::new(&[]);
    let rows = values
        .rows
        .iter()
        .map(|row| {
            if row.content.len() != columns.len() {
                return Err(SqlError::InsertArity {
                    columns: columns.len(),
                    values: row.content.len(),
                });
            }
            columns
                .iter()
                .zip(&row.content)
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
    update: &Update,
    schema: &dyn PropertySchema,
    graph_tables: &GraphTables,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let refused = !update.optimizer_hints.is_empty()
        || update.on_cluster.is_some()
        || update.from.is_some()
        || update.returning.is_some()
        || update.output.is_some()
        || update.or.is_some()
        || !update.order_by.is_empty()
        || update.limit.is_some()
        || update.settings.is_some();
    if refused {
        return Err(SqlError::unsupported(Construct::Clause, update));
    }
    let table = one_table(&update.table, schema, graph_tables)?;
    let tables = [table];
    let scope = Scope::new(&tables);
    let assignments = update
        .assignments
        .iter()
        .map(|assignment| assigned(assignment, scope))
        .collect::<Result<Vec<_>, _>>()?;
    let columns: Vec<String> = assignments
        .iter()
        .map(|(column, _)| column.clone())
        .collect();
    unique(&columns)?;
    let filter = update
        .selection
        .as_ref()
        .map(|filter| scope.expr(filter))
        .transpose()?;
    let [table] = tables;
    table.into_change(filter, |variable| set(&variable, assignments))
}

/// The statements of `DELETE FROM label [WHERE …]`.
pub(crate) fn delete(
    delete: &Delete,
    schema: &dyn PropertySchema,
    graph_tables: &GraphTables,
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    let refused = !delete.optimizer_hints.is_empty()
        || !delete.tables.is_empty()
        || delete.on_cluster.is_some()
        || delete.using.is_some()
        || delete.returning.is_some()
        || delete.output.is_some()
        || !delete.order_by.is_empty()
        || delete.limit.is_some()
        || delete.settings.is_some();
    if refused {
        return Err(SqlError::unsupported(Construct::Clause, delete));
    }
    let (FromTable::WithFromKeyword(from) | FromTable::WithoutKeyword(from)) = &delete.from;
    let [from] = from.as_slice() else {
        return Err(SqlError::unsupported(Construct::Join, delete));
    };
    let tables = [one_table(from, schema, graph_tables)?];
    let filter = delete
        .selection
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

/// The one table, without joins, that an `UPDATE` or `DELETE` changes.
fn one_table(
    from: &TableWithJoins,
    schema: &dyn PropertySchema,
    graph_tables: &GraphTables,
) -> Result<Table, SqlError> {
    if !from.joins.is_empty() {
        return Err(SqlError::unsupported(Construct::Join, from));
    }
    Table::from_sql(&from.relation, schema, graph_tables)
}

/// The column an assignment sets, checked against the table, and its lowered value.
fn assigned(assignment: &Assignment, scope: Scope<'_>) -> Result<(String, Expr), SqlError> {
    let AssignmentTarget::ColumnName(column) = &assignment.target else {
        return Err(SqlError::unsupported(Construct::Clause, assignment));
    };
    let column = column_name(column)?;
    let [table] = scope.tables() else {
        return Err(SqlError::unsupported(Construct::Join, assignment));
    };
    table.column(column.clone())?;
    Ok((column, scope.expr(&assignment.value)?))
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

/// The column that `object` names, unqualified.
fn column_name(object: &SqlObjectName) -> Result<String, SqlError> {
    match object.0.as_slice() {
        [ObjectNamePart::Identifier(ident)] => Ok(name(ident)),
        _ => Err(SqlError::unsupported(Construct::Expression, object)),
    }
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
