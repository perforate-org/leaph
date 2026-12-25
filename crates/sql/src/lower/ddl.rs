//! `CREATE`, `ALTER` and `DROP` of tables and indexes as changes to the graph's schema.
//!
//! A table's name and its columns' names are stored as SQL folds them (`CREATE TABLE Person`
//! declares `person`; a quoted name keeps its case). A name that refers to a label the catalog
//! knows (an edge table's endpoints, the table an `ALTER` or `DROP` names, or the table a
//! `CREATE` declares for vertices or edges that are there already) matches the catalog in any
//! case, like every other name SQL reads.

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::PropertySchema;

use super::expr::Scope;
use super::table::one_of;
use crate::error::{Construct, SqlError};
use crate::literal;
use crate::schema::{
    AddColumn, AlterColumn, AlterTable, Column, ColumnChange, ColumnDefault, Connection,
    Constraint, CreateIndex, DropColumn, DropTable, EdgeShape, IndexColumn, Nullability, Reference,
    Rule, SchemaChange, Shape, Table, TableChange,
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
        columns.push(column(definition)?);
    }
    let named = |name: &sql::Name| {
        let mut declared = columns.iter().map(|column| &column.name);
        let declared = declared.find(|declared| name.names(declared));
        declared.cloned().ok_or_else(|| SqlError::UnknownColumn {
            table: create.name.written.clone(),
            column: name.written.clone(),
        })
    };
    let constraints = create.constraints.iter();
    let constraints: Vec<_> = constraints
        .map(|stated| constraint(stated, &named, (schema, &name)))
        .collect::<Result<_, _>>()?;
    let mut keys = create.constraints.iter();
    let mut keys = keys.by_ref().filter(|stated| stated.is_key());
    if let Some(key) = keys.next() {
        if matches!(shape, Shape::Edge(_)) {
            return Err(SqlError::unsupported(Construct::EdgeKey, key.at));
        }
        if let Some(other) = keys.next() {
            return Err(SqlError::unsupported(Construct::Constraint, other.at));
        }
    }
    for constraint in &constraints {
        have_keys(&mut columns, constraint);
    }
    Ok(SchemaChange::CreateTable(Table {
        name,
        existing: create.existing,
        shape,
        columns,
        constraints,
        mode: create.mode,
    }))
}

/// Has those of `columns` be never null that are the primary key which `constraint` states: it
/// identifies a vertex.
fn have_keys(columns: &mut [Column], constraint: &Constraint) {
    if let Rule::Primary(keys) = &constraint.rule {
        for column in columns {
            if keys.contains(&column.name) {
                column.nullability = Nullability::NotNull;
            }
        }
    }
}

/// The constraint that `stated` is of the table called `of`, whose column of a name `named`
/// gives; what it refers to is in `schema`, or that table itself.
fn constraint(
    stated: &sql::ConstraintDef,
    named: &dyn Fn(&sql::Name) -> Result<String, SqlError>,
    (schema, of): (&dyn PropertySchema, &str),
) -> Result<Constraint, SqlError> {
    let all = |names: &[sql::Name]| {
        let mut all: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            let column = named(name)?;
            if all.contains(&column) {
                return Err(SqlError::RedeclaredColumn(name.written.clone()));
            }
            all.push(column);
        }
        Ok(all)
    };
    let rule = match &stated.rule {
        sql::RuleDef::Primary(columns) => Rule::Primary(all(columns)?),
        sql::RuleDef::Unique(columns) => Rule::Unique(all(columns)?),
        sql::RuleDef::References(reference) => {
            let columns = all(&reference.columns)?;
            if !reference.keys.is_empty() && reference.keys.len() != columns.len() {
                return Err(SqlError::ColumnNames {
                    columns: columns.len(),
                    names: reference.keys.len(),
                });
            }
            let table = if reference.table.names(of) {
                of.to_owned()
            } else {
                vertex_label(&reference.table, schema)?
            };
            let keys = reference.keys.iter();
            let keys = keys.map(|key| {
                if table == of {
                    named(key)
                } else {
                    declared(key, &table, schema)
                }
            });
            Rule::References(Reference {
                columns,
                keys: keys.collect::<Result<_, _>>()?,
                table,
                on_delete: reference.on_delete,
                on_update: reference.on_update,
            })
        }
    };
    Ok(Constraint {
        name: stated.name.clone(),
        rule,
        checked: stated.checked,
    })
}

/// The column of the table `table` that `name` refers to: the one that the catalog holds in any
/// case, or else the name as SQL folds it.
fn declared(
    name: &sql::Name,
    table: &str,
    schema: &dyn PropertySchema,
) -> Result<String, SqlError> {
    let declared = schema
        .node_property_types(&[table.to_owned()])
        .into_iter()
        .chain(schema.edge_property_types(table))
        .map(|(property, _, _)| property);
    referred(declared, name)
}

/// The schema change `ALTER TABLE` makes.
pub(crate) fn alter_table(
    alter: &sql::AlterTable,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let table = label(&alter.name, schema)?;
    let changes = alter.actions.iter();
    let changes = changes.map(|action| table_change(action, &table, schema));
    Ok(SchemaChange::AlterTable(AlterTable {
        changes: changes.collect::<Result<_, _>>()?,
        table,
    }))
}

/// The change that `action` makes to `table`.
fn table_change(
    action: &sql::AlterAction,
    table: &str,
    schema: &dyn PropertySchema,
) -> Result<TableChange, SqlError> {
    let named = |name: &sql::Name| declared(name, table, schema);
    let is_edge = schema.edge_labels().iter().any(|label| label == table);
    Ok(match action {
        sql::AlterAction::AddColumn(definition, constraints, existing) => {
            let implicit = if is_edge {
                EDGE_COLUMNS
            } else {
                VERTEX_COLUMNS
            };
            declarable(&definition.name, implicit)?;
            if let Some(key) = constraints.iter().find(|stated| stated.is_key()) {
                return Err(SqlError::unsupported(Construct::Constraint, key.at));
            }
            let column = column(definition)?;
            // It may refer to the table that it is added to.
            let either = |name: &sql::Name| {
                if name.folded == column.name {
                    Ok(column.name.clone())
                } else {
                    named(name)
                }
            };
            let constraints = constraints.iter();
            let constraints = constraints
                .map(|stated| constraint(stated, &either, (schema, table)))
                .collect::<Result<_, _>>()?;
            TableChange::AddColumn(AddColumn {
                column,
                constraints,
                existing: *existing,
            })
        }
        sql::AlterAction::DropColumn(name, missing, dependents) => {
            TableChange::DropColumn(DropColumn {
                column: named(name)?,
                missing: *missing,
                dependents: *dependents,
            })
        }
        sql::AlterAction::AddConstraint(stated) => {
            if is_edge && stated.is_key() {
                return Err(SqlError::unsupported(Construct::EdgeKey, stated.at));
            }
            TableChange::AddConstraint(constraint(stated, &named, (schema, table))?)
        }
        sql::AlterAction::DropConstraint(drop) => TableChange::DropConstraint(drop.clone()),
        sql::AlterAction::AlterColumn(name, action) => TableChange::AlterColumn(AlterColumn {
            column: named(name)?,
            said: column_change(action, declared_type(name, table, schema).as_ref())?,
        }),
    })
}

/// The type that `schema` has of the column of `table` that `name` refers to.
fn declared_type(name: &sql::Name, table: &str, schema: &dyn PropertySchema) -> Option<ValueType> {
    schema
        .node_property_types(&[table.to_owned()])
        .into_iter()
        .chain(schema.edge_property_types(table))
        .find_map(|(property, value_type, _)| name.names(&property).then_some(value_type))
}

/// What `action` declares of a column, whose type is `value_type` as far as is known.
fn column_change(
    action: &sql::ColumnAction,
    value_type: Option<&ValueType>,
) -> Result<ColumnChange, SqlError> {
    Ok(match action {
        sql::ColumnAction::Type(value_type) => ColumnChange::Type(value_type.clone()),
        sql::ColumnAction::Nullability(nullability) => ColumnChange::Nullability(*nullability),
        sql::ColumnAction::Default(stated) => {
            let stated = stated.as_ref();
            let stated = stated.map(|stated| default(stated, value_type));
            ColumnChange::Default(stated.transpose()?)
        }
    })
}

/// The schema change `DROP TABLE` makes.
pub(crate) fn drop_table(
    drop: &sql::DropTable,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    Ok(SchemaChange::DropTable(DropTable {
        table: label(&drop.name, schema)?,
        missing: drop.missing,
        dependents: drop.dependents,
    }))
}

/// The schema change `CREATE INDEX` makes.
pub(crate) fn create_index(
    create: &sql::CreateIndex,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let table = label(&create.table, schema)?;
    let mut columns: Vec<IndexColumn> = Vec::with_capacity(create.columns.len());
    for (name, direction, nulls) in &create.columns {
        columns.push(IndexColumn {
            name: declared(name, &table, schema)?,
            direction: *direction,
            nulls: *nulls,
        });
    }
    Ok(SchemaChange::CreateIndex(CreateIndex {
        name: create.name.clone(),
        table,
        columns,
        uniqueness: create.uniqueness,
        existing: create.existing,
    }))
}

/// The column a column definition declares.
fn column(definition: &sql::ColumnDef) -> Result<Column, SqlError> {
    let value_type = Some(&definition.value_type);
    let stated = definition.default.as_ref();
    let default = stated.map(|stated| default(stated, value_type));
    Ok(Column {
        name: definition.name.folded.clone(),
        value_type: definition.value_type.clone(),
        nullability: definition.nullability,
        default: default.transpose()?,
        storage: definition.storage,
    })
}

/// The default that `stated` is of a column, whose type is `value_type` as far as is known.
fn default(
    stated: &sql::DefaultDef,
    value_type: Option<&ValueType>,
) -> Result<ColumnDefault, SqlError> {
    Ok(match stated {
        sql::DefaultDef::Value(value) => {
            let value = Scope::new(&[]).expr(value)?;
            ColumnDefault::Value(match value_type {
                Some(value_type) => literal::said(value, value_type),
                None => value,
            })
        }
        sql::DefaultDef::Generated(generated) => ColumnDefault::Generated(*generated),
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
