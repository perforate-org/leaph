//! `CREATE`, `ALTER` and `DROP` of tables and indexes as changes to the graph's schema.
//!
//! A table's name and its columns' names are stored as SQL folds them (`CREATE TABLE Person`
//! declares `person`; a quoted name keeps its case). A name that refers to a label the catalog
//! knows (an edge table's endpoints, the table an `ALTER` or `DROP` names, or the table a
//! `CREATE` declares for vertices or edges that are there already) matches the catalog in any
//! case, like every other name SQL reads.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;

use super::expr::Scope;
use super::fitting::fit_default;
use super::function::gives_rows;
use super::subquery::is_aggregated;
use super::table::{Table as Read, one_of};
use crate::domain::VALUE;
use crate::error::{Construct, Location, Position, Sought, SqlError, Unreadable};
use crate::literal;
use crate::schema::{
    AddColumn, Adopted, AlterColumn, AlterSequence, AlterTable, Binding, Column, ColumnChange,
    ColumnDefault, Comment, Commented, Connection, Constraint, CreateIndex, CreateSequence,
    DropColumn, Dropped, EdgeShape, Formula, Generated, Giving, IndexColumn, IndexKey, Nullability,
    Options, Owner, Part, Preset, Reference, Relation, Rename, Rule, SchemaChange, SequenceChange,
    Shape, Steps, Table, TableChange, Truncate,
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
    let definitions = create.columns.iter();
    let own = Own {
        table: &name,
        columns: definitions.map(defined).collect(),
        retyped: Vec::new(),
        schema,
    };
    let mut columns: Vec<Column> = Vec::with_capacity(create.columns.len());
    for definition in &create.columns {
        let column_name = &definition.name.folded;
        declarable(&definition.name, implicit)?;
        if columns
            .iter()
            .any(|column| column.name.eq_ignore_ascii_case(column_name))
        {
            return Err(again(&definition.name));
        }
        columns.push(column(definition, &own)?);
    }
    let named = |name: &sql::Name| {
        let mut declared = columns.iter().map(|column| &column.name);
        let declared = declared.find(|declared| name.names(declared));
        declared.cloned().ok_or_else(|| SqlError::UnknownColumn {
            table: Some(create.name.written.clone()),
            column: name.written.clone(),
            sought: Sought::Within,
            at: name.at,
        })
    };
    let constraints = create.constraints.iter();
    // It has no rows that would be left out.
    let constraints: Vec<_> = constraints
        .map(|stated| {
            constraint(stated, &named, &own).map(|constraint| Constraint {
                binds: Binding::All,
                ..constraint
            })
        })
        .collect::<Result<_, _>>()?;
    let mut keys = create.constraints.iter();
    let mut keys = keys.by_ref().filter(|stated| stated.is_key());
    if let Some(key) = keys.next() {
        if matches!(shape, Shape::Edge(_)) {
            return Err(SqlError::unsupported(Construct::EdgeKey, key.at));
        }
        if let Some(other) = keys.next() {
            return Err(SqlError::ManyKeys {
                table: create.name.written.clone(),
                at: other.at,
            });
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

/// The table that a constraint is of.
pub(super) struct Own<'a> {
    /// Its label.
    table: &'a str,
    /// Its columns and their types, as far as the statement and the schema tell.
    columns: Vec<(String, ValueType)>,
    /// Those that the statement has be of another type.
    retyped: Vec<String>,
    /// Where the other tables are.
    schema: &'a dyn PropertySchema,
}

impl<'a> Own<'a> {
    /// Those of `table`, as `schema` has them.
    pub(super) fn of(table: &'a str, schema: &'a dyn PropertySchema) -> Self {
        Self {
            table,
            columns: declared_columns(table, schema).collect(),
            retyped: Vec::new(),
            schema,
        }
    }

    /// The values of the domain `name`, which are of `value_type`, as if they were rows.
    pub(super) fn of_domain(
        name: &'a str,
        value_type: &ValueType,
        schema: &'a dyn PropertySchema,
    ) -> Self {
        Self {
            table: name,
            columns: vec![(VALUE.to_owned(), value_type.clone())],
            retyped: Vec::new(),
            schema,
        }
    }

    /// The column that `name` refers to: the one that is declared in any case, or else the name
    /// as SQL folds it.
    fn named(&self, name: &sql::Name) -> Result<String, SqlError> {
        referred(self.columns.iter().map(|(column, _)| column.clone()), name)
    }

    /// The type of the column that `name` refers to, if it is declared.
    fn type_of(&self, name: &sql::Name) -> Option<&ValueType> {
        let mut columns = self.columns.iter();
        columns.find_map(|(column, value_type)| name.names(column).then_some(value_type))
    }

    /// What `stated`, the whole of which is `at`, says of each of its rows in the `place` of it.
    pub(super) fn formula(
        &self,
        stated: &sql::FormulaDef,
        (place, at): (Position, Location),
    ) -> Result<Formula, SqlError> {
        let scope = Scope::new(&[]);
        scope.fit_rows(&stated.value, place)?;
        fit_kept(&stated.value, (Unreadable::Subquery, place))?;
        let of_no_row = |expr: &sql::Expr| {
            matches!(
                expr.kind,
                sql::ExprKind::Parameter(_) | sql::ExprKind::Given(..)
            ) || is_aggregated(expr)
                || gives_rows(expr)
        };
        if stated.value.any(&of_no_row) {
            return Err(SqlError::unsupported(Construct::Constraint, at));
        }
        let row = Read::of_row(self.table.to_owned(), self.columns.clone());
        let value = Scope::new(&[row]).expr(&stated.value)?;
        fit_lasting(&stated.value, &value)?;
        let reads = |column: &String| {
            stated.value.any(&|expr: &sql::Expr| {
                matches!(&expr.kind, sql::ExprKind::Column { column: read, .. } if read.names(column))
            })
        };
        let columns = self.columns.iter().map(|(column, _)| column);
        Ok(Formula {
            value,
            columns: columns.filter(|column| reads(column)).cloned().collect(),
            written: stated.written.clone(),
        })
    }
}

/// Refuses a literal in `sql` that says a time by when it is read, where `value`, which it is, is
/// kept to be worked out later: to PostgreSQL it is the time when it was kept.
fn fit_lasting(sql: &sql::Expr, value: &Expr) -> Result<(), SqlError> {
    let is_word = |expr: &sql::Expr| matches!(&expr.kind, sql::ExprKind::Literal(Value::Text(spelt)) if literal::is_spoken(spelt));
    match sql.find(&is_word) {
        Some(found) if literal::is_by_the_clock(value) => {
            Err(SqlError::unsupported(Construct::Literal, found.at))
        }
        _ => Ok(()),
    }
}

/// Refuses `what` in `sql`, which is of `place`.
pub(super) fn fit_kept(
    sql: &sql::Expr,
    (what, place): (Unreadable, Position),
) -> Result<(), SqlError> {
    let found = sql.find(&|expr| match what {
        Unreadable::Subquery => matches!(
            expr.kind,
            sql::ExprKind::Exists(_) | sql::ExprKind::InQuery(..) | sql::ExprKind::Subquery(_)
        ),
        Unreadable::Column => matches!(expr.kind, sql::ExprKind::Column { .. }),
    });
    found.map_or(Ok(()), |found| {
        let at = found.at;
        Err(SqlError::Unreadable { what, place, at })
    })
}

/// The name and the type of the column that `definition` declares.
fn defined(definition: &sql::ColumnDef) -> (String, ValueType) {
    let name = definition.name.folded.clone();
    (name, definition.value_type.clone())
}

/// That the column `name` is named again.
pub(super) fn again(name: &sql::Name) -> SqlError {
    SqlError::RedeclaredColumn {
        column: name.written.clone(),
        at: name.at,
    }
}

/// The constraint that `stated` is of the table `own`, whose column of a name `named` gives.
fn constraint(
    stated: &sql::ConstraintDef,
    named: &dyn Fn(&sql::Name) -> Result<String, SqlError>,
    own: &Own<'_>,
) -> Result<Constraint, SqlError> {
    let all = |names: &[sql::Name]| {
        let mut all: Vec<String> = Vec::with_capacity(names.len());
        for name in names {
            let column = named(name)?;
            if all.contains(&column) {
                return Err(again(name));
            }
            all.push(column);
        }
        Ok(all)
    };
    let rule = match &stated.rule {
        sql::RuleDef::Primary(columns) => Rule::Primary(all(columns)?),
        sql::RuleDef::Unique(columns, nulls) => Rule::Unique(all(columns)?, *nulls),
        sql::RuleDef::References(reference) => {
            let columns = all(&reference.columns)?;
            if !reference.keys.is_empty() && reference.keys.len() != columns.len() {
                return Err(SqlError::ColumnNames {
                    columns: columns.len(),
                    names: reference.keys.len(),
                });
            }
            let table = if reference.table.names(own.table) {
                own.table.to_owned()
            } else {
                vertex_label(&reference.table, own.schema)?
            };
            let keys = reference.keys.iter();
            let keys = keys.map(|key| {
                if table == own.table {
                    named(key)
                } else {
                    declared(key, &table, own.schema)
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
        sql::RuleDef::Check(check) => {
            Rule::Check(own.formula(check, (Position::Check, stated.at))?)
        }
    };
    Ok(Constraint {
        name: stated.name.clone(),
        rule,
        included: all(&stated.included)?,
        checked: stated.checked,
        binds: stated.binds,
    })
}

/// The column of the table `table` that `name` refers to: the one that the catalog holds in any
/// case, or else the name as SQL folds it.
fn declared(
    name: &sql::Name,
    table: &str,
    schema: &dyn PropertySchema,
) -> Result<String, SqlError> {
    let declared = declared_columns(table, schema);
    referred(declared.map(|(column, _)| column), name)
}

/// The columns that `schema` declares of `table`, with their types.
fn declared_columns(
    table: &str,
    schema: &dyn PropertySchema,
) -> impl Iterator<Item = (String, ValueType)> {
    schema
        .node_property_types(&[table.to_owned()])
        .into_iter()
        .chain(schema.edge_property_types(table))
        .map(|(column, value_type, _)| (column, value_type))
}

/// The schema change `ALTER TABLE` makes.
pub(crate) fn alter_table(
    alter: &sql::AlterTable,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let table = label(&alter.name, schema)?;
    let mut own = Own::of(&table, schema);
    let changes = alter.actions.iter();
    let changes = changes.filter_map(|action| table_change(action, &mut own).transpose());
    Ok(SchemaChange::AlterTable(AlterTable {
        changes: changes.collect::<Result<_, _>>()?,
        missing: alter.missing,
        table,
    }))
}

/// The change that `action` makes to the table `own`, which has the columns that the actions
/// before it add; `None` when there is nothing to change.
fn table_change(
    action: &sql::AlterAction,
    own: &mut Own<'_>,
) -> Result<Option<TableChange>, SqlError> {
    let is_edge = is_edge(own.table, own.schema);
    Ok(Some(match action {
        sql::AlterAction::Stored => return Ok(None),
        sql::AlterAction::AddColumn(definition, constraints, existing) => {
            declarable(&definition.name, implicit(own.table, own.schema))?;
            if let Some(key) = constraints.iter().find(|stated| stated.is_key()) {
                return Err(SqlError::unsupported(Construct::Constraint, key.at));
            }
            let column = column(definition, own)?;
            if own.type_of(&definition.name).is_none() {
                own.columns.push(defined(definition));
            }
            let constraints = constraints.iter();
            let constraints = constraints
                .map(|stated| constraint(stated, &|name| own.named(name), own))
                .collect::<Result<_, _>>()?;
            TableChange::AddColumn(AddColumn {
                column,
                constraints,
                existing: *existing,
            })
        }
        sql::AlterAction::DropColumn(name, missing, dependents) => {
            TableChange::DropColumn(DropColumn {
                column: own.named(name)?,
                missing: *missing,
                dependents: *dependents,
            })
        }
        sql::AlterAction::AddConstraint(stated) => {
            if is_edge && stated.is_key() {
                return Err(SqlError::unsupported(Construct::EdgeKey, stated.at));
            }
            TableChange::AddConstraint(constraint(stated, &|name| own.named(name), own)?)
        }
        sql::AlterAction::DropConstraint(drop) => TableChange::DropConstraint(drop.clone()),
        sql::AlterAction::ValidateConstraint(name) => TableChange::ValidateConstraint(name.clone()),
        sql::AlterAction::AdoptIndex(at, adopt) => {
            if is_edge && adopt.key == Adopted::Primary {
                return Err(SqlError::unsupported(Construct::EdgeKey, *at));
            }
            TableChange::AdoptIndex(adopt.clone())
        }
        sql::AlterAction::AlterColumn(name, action) => {
            let column = own.named(name)?;
            let said = column_change(action, (&column, own.type_of(name)), own)?;
            if let ColumnChange::Work { by, .. } = &said
                && let sql::ColumnAction::Work(.., stated) = action
                && by.columns().iter().any(|read| own.retyped.contains(read))
            {
                // It is to read what the row had before all of the changes.
                return Err(SqlError::unsupported(Construct::Clause, stated.value.at));
            }
            if let sql::ColumnAction::Type(..) | sql::ColumnAction::Work(..) = action {
                own.retyped.push(column.clone());
            }
            TableChange::AlterColumn(AlterColumn { column, said })
        }
    }))
}

/// Whether `table` is a label of edges.
fn is_edge(table: &str, schema: &dyn PropertySchema) -> bool {
    schema.edge_labels().iter().any(|label| label == table)
}

/// The names that no column of `table` may have.
fn implicit(table: &str, schema: &dyn PropertySchema) -> &'static [&'static str] {
    if is_edge(table, schema) {
        EDGE_COLUMNS
    } else {
        VERTEX_COLUMNS
    }
}

/// What `action` declares of the column `name` of `own`, whose type is `value_type` as far as is
/// known.
fn column_change(
    action: &sql::ColumnAction,
    (name, value_type): (&str, Option<&ValueType>),
    own: &Own<'_>,
) -> Result<ColumnChange, SqlError> {
    Ok(match action {
        sql::ColumnAction::Type(value_type, None) => ColumnChange::Type(value_type.clone()),
        sql::ColumnAction::Type(value_type, Some(name)) => ColumnChange::Domain {
            name: name.clone(),
            value_type: value_type.clone(),
        },
        sql::ColumnAction::Work(value_type, domain, by) => ColumnChange::Work {
            value_type: value_type.clone(),
            domain: domain.clone(),
            by: Box::new(own.formula(by, (Position::Transform, by.value.at))?),
        },
        sql::ColumnAction::Nullability(nullability) => ColumnChange::Nullability(*nullability),
        sql::ColumnAction::Default(stated) => {
            let stated = stated.as_ref();
            let stated = stated.map(|stated| default(stated, (name, value_type), own));
            ColumnChange::Default(stated.transpose()?)
        }
        sql::ColumnAction::Identity(giving, options, called) => {
            ColumnChange::Identity(*giving, steps(*options, value_type)?, called.clone())
        }
        sql::ColumnAction::NoIdentity(missing) => ColumnChange::NoIdentity(*missing),
        sql::ColumnAction::Giving(giving) => ColumnChange::Giving(*giving),
        sql::ColumnAction::Restart(next) => ColumnChange::Restart(*next),
        sql::ColumnAction::Count(count) => ColumnChange::Count(count.clone()),
    })
}

/// The schema change `DROP TABLE` makes.
pub(crate) fn drop_tables(
    drop: &sql::Dropped,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let labels = drop.names.iter().map(|name| label(name, schema));
    Ok(SchemaChange::DropTable(Dropped {
        names: labels.collect::<Result<_, _>>()?,
        ..dropped(drop)
    }))
}

/// What a `DROP` of what goes by names of its own takes away.
pub(crate) fn dropped(drop: &sql::Dropped) -> Dropped {
    Dropped {
        names: drop.names.iter().map(|name| name.folded.clone()).collect(),
        missing: drop.missing,
        dependents: drop.dependents,
    }
}

/// The schema change `CREATE INDEX` makes.
pub(crate) fn create_index(
    create: &sql::CreateIndex,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let table = label(&create.table, schema)?;
    let own = Own::of(&table, schema);
    let formula = |stated: &sql::FormulaDef, place| own.formula(stated, (place, stated.value.at));
    let mut columns: Vec<IndexColumn> = Vec::with_capacity(create.columns.len());
    for column in &create.columns {
        columns.push(IndexColumn {
            key: match &column.key {
                sql::IndexKeyDef::Column(name) => IndexKey::Column(own.named(name)?),
                sql::IndexKeyDef::Computed(stated) => {
                    IndexKey::Computed(formula(stated, Position::IndexKey)?)
                }
            },
            direction: column.direction,
            nulls: column.nulls,
            contents: column.contents,
        });
    }
    let included = create.included.iter();
    let included = included.map(|name| own.named(name));
    let included = included.collect::<Result<_, _>>()?;
    let condition = create.condition.as_ref();
    let condition = condition.map(|stated| formula(stated, Position::IndexPredicate));
    let condition = condition.transpose()?;
    Ok(SchemaChange::CreateIndex(CreateIndex {
        name: create.name.clone(),
        method: create.method,
        columns,
        included,
        condition,
        table,
        uniqueness: create.uniqueness,
        existing: create.existing,
    }))
}

/// The column of `own` that a column definition declares.
fn column(definition: &sql::ColumnDef, own: &Own<'_>) -> Result<Column, SqlError> {
    let of = (
        definition.name.folded.as_str(),
        Some(&definition.value_type),
    );
    let stated = definition.default.as_ref();
    let default = stated.map(|stated| default(stated, of, own));
    Ok(Column {
        name: definition.name.folded.clone(),
        value_type: definition.value_type.clone(),
        domain: definition.domain.clone(),
        nullability: definition.nullability,
        default: default.transpose()?,
        sequence: match stated {
            Some(sql::DefaultDef::Numbered(_, _, called)) => called.clone(),
            Some(_) | None => None,
        },
        storage: definition.storage,
    })
}

/// The default that `stated` is of the column `name` of `own`, whose type is `value_type` as far as is
/// known.
pub(super) fn default(
    stated: &sql::DefaultDef,
    (name, value_type): (&str, Option<&ValueType>),
    own: &Own<'_>,
) -> Result<ColumnDefault, SqlError> {
    Ok(match stated {
        sql::DefaultDef::Value(value, written) => {
            let scope = Scope::new(&[]);
            scope.fit_rows(value, Position::Default)?;
            for what in [Unreadable::Subquery, Unreadable::Column] {
                fit_kept(value, (what, Position::Default))?;
            }
            let lowered = scope.expr(value)?;
            let kept = match value_type {
                Some(value_type) => {
                    fit_default(name, value, value_type)?;
                    literal::said(lowered, value_type)
                }
                None => lowered,
            };
            fit_lasting(value, &kept)?;
            ColumnDefault::Value(Preset::new(kept, written.clone()))
        }
        sql::DefaultDef::Generated(generated) => ColumnDefault::Generated(*generated),
        sql::DefaultDef::Numbered(by, options, _) => {
            let steps = steps(*options, value_type)?;
            ColumnDefault::Generated(match by {
                sql::Numbered::Serial => Generated::Serial(steps),
                sql::Numbered::Identity(Giving::ByDefault) => Generated::Identity(steps),
                sql::Numbered::Identity(Giving::Always) => Generated::Always(steps),
            })
        }
        sql::DefaultDef::Next(sequence) => ColumnDefault::Next(sequence.clone()),
        sql::DefaultDef::Computed(stated) => {
            ColumnDefault::Computed(own.formula(stated, (Position::Generation, stated.value.at))?)
        }
    })
}

/// How a sequence of numbers of `value_type`, which are of 64 bits where nothing is known of it,
/// counts by `options`.
fn steps(options: Options, value_type: Option<&ValueType>) -> Result<Steps, SqlError> {
    options.steps(value_type.unwrap_or(&ValueType::Int64 {
        keyword: Keyword::new("INT64"),
    }))
}

/// The schema change `CREATE SEQUENCE` makes.
pub(crate) fn create_sequence(
    create: &sql::CreateSequence,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    Ok(SchemaChange::CreateSequence(CreateSequence {
        name: create.name.clone(),
        existing: create.existing,
        value_type: create.value_type.clone(),
        steps: create.options.steps(&create.value_type)?,
        owner: owner(create.owner.as_ref(), schema)?,
    }))
}

/// The schema change `ALTER SEQUENCE` makes.
pub(crate) fn alter_sequence(
    alter: &sql::AlterSequence,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let changes = alter.actions.iter().map(|action| {
        Ok(match action {
            sql::SequenceAction::Restart(next) => SequenceChange::Restart(*next),
            sql::SequenceAction::Count(count) => SequenceChange::Count(count.clone()),
            sql::SequenceAction::Owner(of) => SequenceChange::Owner(owner(of.as_ref(), schema)?),
        })
    });
    Ok(SchemaChange::AlterSequence(AlterSequence {
        name: alter.name.clone(),
        missing: alter.missing,
        changes: changes.collect::<Result<_, SqlError>>()?,
    }))
}

/// The schema change `COMMENT ON` makes.
pub(crate) fn comment(
    comment: &sql::Comment,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let on = match &comment.on {
        sql::Commented::Table(table) => Commented::Table(label(table, schema)?),
        sql::Commented::Column(table, column) => {
            let table = label(table, schema)?;
            let column = declared(column, &table, schema)?;
            Commented::Column { table, column }
        }
        sql::Commented::Constraint { table, name } => Commented::Constraint {
            table: label(table, schema)?,
            name: name.folded.clone(),
        },
        sql::Commented::Index(name) => Commented::Index(name.folded.clone()),
        sql::Commented::Sequence(name) => Commented::Sequence(name.folded.clone()),
        sql::Commented::View(name) => Commented::View(name.folded.clone()),
        sql::Commented::MaterializedView(name) => Commented::MaterializedView(name.folded.clone()),
        sql::Commented::Type(name) => Commented::Type(name.folded.clone()),
        sql::Commented::Domain(name) => Commented::Domain(name.folded.clone()),
        sql::Commented::Schema(name) => Commented::Schema(name.clone()),
        sql::Commented::Function(named) => Commented::Function(named.clone()),
    };
    let text = comment.text.clone().filter(|text| !text.is_empty());
    Ok(SchemaChange::Comment(Comment { on, text }))
}

/// The schema change `ALTER … RENAME` makes.
pub(crate) fn rename(
    rename: &sql::Rename,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let name = match rename.of {
        Relation::Table | Relation::MaterializedView => label(&rename.name, schema)?,
        Relation::Index
        | Relation::Sequence
        | Relation::View
        | Relation::Domain
        | Relation::Schema => rename.name.folded.clone(),
    };
    let part = match &rename.part {
        sql::RenamedPart::Whole => Part::Whole,
        sql::RenamedPart::Schema => Part::Schema,
        sql::RenamedPart::Column(column) => {
            declarable(&rename.to, implicit(&name, schema))?;
            Part::Column(declared(column, &name, schema)?)
        }
        sql::RenamedPart::Constraint(constraint) => Part::Constraint(constraint.folded.clone()),
    };
    Ok(SchemaChange::Rename(Rename {
        of: rename.of,
        name,
        missing: rename.missing,
        part,
        to: rename.to.folded.clone(),
    }))
}

/// What `TRUNCATE` does.
pub(crate) fn truncate(
    truncate: &sql::Truncate,
    schema: &dyn PropertySchema,
) -> Result<SchemaChange, SqlError> {
    let tables = truncate.tables.iter().map(|name| label(name, schema));
    Ok(SchemaChange::Truncate(Truncate {
        tables: tables.collect::<Result<_, _>>()?,
        numbers: truncate.numbers,
        dependents: truncate.dependents,
    }))
}

/// The column that a sequence is said to belong to, if it is.
fn owner(
    stated: Option<&(sql::Name, sql::Name)>,
    schema: &dyn PropertySchema,
) -> Result<Option<Owner>, SqlError> {
    let owner = stated.map(|(table, column)| {
        let table = label(table, schema)?;
        let column = declared(column, &table, schema)?;
        Ok(Owner { table, column })
    });
    owner.transpose()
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
