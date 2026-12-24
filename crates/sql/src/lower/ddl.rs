//! `CREATE TABLE`, `ALTER TABLE` and `DROP TABLE` as changes to the graph's schema.
//!
//! A table's name and its columns' names are stored as SQL folds them (`CREATE TABLE Person`
//! declares `person`; a quoted name keeps its case). A name that refers to a label the catalog
//! knows (an edge table's endpoints, the table an `ALTER` or `DROP` names, or the table a
//! `CREATE` declares for vertices or edges that are there already) matches the catalog in any
//! case, like every other name SQL reads.

use leaph_gql::type_check::PropertySchema;

use super::expr::Scope;
use super::table::one_of;
use crate::error::{Construct, SqlError};
use crate::interval;
use crate::schema::{
    AddColumn, Column, ColumnDefault, Connection, DropColumn, DropTable, EdgeShape, Nullability,
    SchemaChange, Shape, Table, Uniqueness,
};
use crate::syntax::ast as sql;

/// The names no vertex table may declare: that of the element id, which `id` reads too unless
/// the table declares a column of that name.
const VERTEX_COLUMNS: &[&str] = &["_id"];

/// The names no edge table may declare: those of its endpoints too.
const EDGE_COLUMNS: &[&str] = &["_id", "_src", "_dst", "src", "dst"];

/// Refuses the column `name` when it is one of `implicit`.
fn declarable(name: &sql::Name, implicit: &[&str]) -> Result<(), SqlError> {
    let mut implicit = implicit.iter();
    if implicit.any(|implicit| implicit.eq_ignore_ascii_case(&name.folded)) {
        Err(SqlError::ImplicitColumn(name.written.clone()))
    } else {
        Ok(())
    }
}

/// The schema change `CREATE [EDGE] TABLE` makes.
pub(crate) fn create_table(
    create: &sql::CreateTable,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let name = label(&create.name, schema)?;
    let (shape, implicit) = match &create.shape {
        sql::TableShape::Vertex => (Shape::Vertex, VERTEX_COLUMNS),
        sql::TableShape::Edge {
            connections,
            on_delete,
        } => {
            let connections = connections
                .iter()
                .map(|(from, to)| {
                    Ok(Connection {
                        from: vertex_label(from, schema)?,
                        to: vertex_label(to, schema)?,
                    })
                })
                .collect::<Result<_, SqlError>>()?;
            let shape = Shape::Edge(EdgeShape {
                connections,
                on_delete: *on_delete,
            });
            (shape, EDGE_COLUMNS)
        }
    };
    let mut keys = create
        .columns
        .iter()
        .filter(|column| matches!(column.key, sql::ColumnKey::Primary))
        .map(|column| (&column.name, column.at))
        .chain(create.primary_key.iter().map(|(name, at)| (name, *at)));
    let primary_key = match (keys.next(), keys.next()) {
        (None, _) => None,
        (Some((key, at)), None) => {
            if matches!(shape, Shape::Edge(_)) {
                return Err(SqlError::unsupported(Construct::EdgeKey, at));
            }
            let column = create
                .columns
                .iter()
                .find(|column| column.name.folded == key.folded)
                .ok_or_else(|| SqlError::UnknownColumn {
                    table: create.name.written.clone(),
                    column: key.written.clone(),
                })?;
            Some(column.name.folded.clone())
        }
        (Some(_), Some((_, at))) => return Err(SqlError::unsupported(Construct::Constraint, at)),
    };
    let mut columns: Vec<Column> = Vec::with_capacity(create.columns.len());
    for definition in &create.columns {
        let column_name = &definition.name.folded;
        declarable(&definition.name, implicit)?;
        if columns
            .iter()
            .any(|column| column.name.eq_ignore_ascii_case(column_name))
        {
            return Err(SqlError::RedeclaredColumn(definition.name.written.clone()));
        }
        let mut column = column(definition)?;
        // The primary key identifies a vertex, so it is never null and never shared.
        if primary_key.as_deref() == Some(column_name.as_str()) {
            column.nullability = Nullability::NotNull;
            column.uniqueness = Uniqueness::Unique;
        }
        columns.push(column);
    }
    Ok(SchemaChange::CreateTable(Table {
        name,
        existing: create.existing,
        shape,
        columns,
        primary_key,
        mode: create.mode,
    }))
}

/// The schema change `ALTER TABLE` makes.
pub(crate) fn alter_table(
    alter: &sql::AlterTable,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let table = label(&alter.name, schema)?;
    match &alter.action {
        sql::AlterAction::AddColumn(definition) => {
            if matches!(definition.key, sql::ColumnKey::Primary) {
                return Err(SqlError::unsupported(Construct::Constraint, definition.at));
            }
            let is_edge = schema.edge_labels().contains(&table);
            let implicit = if is_edge {
                EDGE_COLUMNS
            } else {
                VERTEX_COLUMNS
            };
            declarable(&definition.name, implicit)?;
            Ok(SchemaChange::AddColumn(AddColumn {
                table,
                column: column(definition)?,
            }))
        }
        sql::AlterAction::DropColumn(name, missing) => {
            let declared = schema
                .node_property_types(std::slice::from_ref(&table))
                .into_iter()
                .chain(schema.edge_property_types(&table))
                .map(|(property, _, _)| property)
                .filter(|property| name.names(property));
            let column = one_of(declared, name)?.unwrap_or_else(|| name.folded.clone());
            Ok(SchemaChange::DropColumn(DropColumn {
                table,
                column,
                missing: *missing,
            }))
        }
    }
}

/// The schema change `DROP TABLE` makes.
pub(crate) fn drop_table(
    drop: &sql::DropTable,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    Ok(SchemaChange::DropTable(DropTable {
        table: label(&drop.name, schema)?,
        missing: drop.missing,
    }))
}

/// The column a column definition declares.
fn column(definition: &sql::ColumnDef) -> Result<Column, SqlError> {
    let default = match &definition.default {
        None => None,
        Some(sql::DefaultDef::Value(value)) => {
            let value = Scope::new(&[]).expr(value)?;
            let value = interval::said(value, &definition.value_type);
            Some(ColumnDefault::Value(value))
        }
        Some(sql::DefaultDef::Generated(generated)) => Some(ColumnDefault::Generated(*generated)),
    };
    Ok(Column {
        name: definition.name.folded.clone(),
        value_type: definition.value_type.clone(),
        nullability: definition.nullability,
        uniqueness: definition.uniqueness,
        default,
        storage: definition.storage,
    })
}

/// The label of vertices or edges `name` refers to, as [`vertex_label`].
fn label(name: &sql::Name, schema: &dyn PropertySchema) -> Result<String, SqlError> {
    let known = schema.node_labels().into_iter().chain(schema.edge_labels());
    referred(known, name)
}

/// The label of vertices `name` refers to: the one the catalog holds in any case, or else the
/// name as SQL folds it.
fn vertex_label(name: &sql::Name, schema: &dyn PropertySchema) -> Result<String, SqlError> {
    referred(schema.node_labels().into_iter(), name)
}

/// The one of `known` that `name` refers to, or else the name as SQL folds it.
fn referred(known: impl Iterator<Item = String>, name: &sql::Name) -> Result<String, SqlError> {
    let known = known.filter(|known| name.names(known));
    Ok(one_of(known, name)?.unwrap_or_else(|| name.folded.clone()))
}
