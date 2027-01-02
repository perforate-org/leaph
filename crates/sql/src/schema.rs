//! Changes to a graph's schema, as SQL DDL states them.
//!
//! A vertex table is a vertex label and an edge table an edge label: `CREATE TABLE person (…)`
//! declares the label `person` with typed columns, and `CREATE EDGE TABLE follows (FROM person
//! TO person, …)` declares the edge label `follows` between them. A label no table declares
//! stays an open table, read with whatever properties its vertices have.
//!
//! The host keeps one schema per graph, which SQL DDL and GQL graph types both describe:
//! [`Table::graph_type_elements`] gives a table as the node or edge types of a GQL graph type,
//! so the planner and the type checker read either the same way. What GQL graph types do not
//! say (a primary key, `UNIQUE`, a generated default, `STRICT`, `ON DELETE`) the host keeps
//! beside them.

mod alter;
mod comment;
mod constraint;
mod domain;
mod dropped;
mod enumeration;
mod filled;
mod formula;
mod index;
mod like;
mod namespace;
mod rename;
mod routine;
mod sequence;
mod trigger;
mod truncate;
mod view;

use leaph_gql::ast::{
    AlterGraphTypeStatement, AlteredType, EdgeEndpoint, EdgeTypeDef, ElementKind, ElementTypeRef,
    Expr, GqlProgram, GraphTypeAlteration, GraphTypeDefinition, GraphTypeElement, KeyLabelSet,
    Keyword, NodeTypeDef, ObjectName, PropertyChange, PropertyDef, Statement, ValueType,
};
use leaph_gql::token::Span;
use leaph_gql::types::EdgeDirection;

pub use self::alter::{
    AddColumn, AdoptIndex, Adopted, AlterColumn, AlterTable, ColumnChange, DropColumn,
    DropConstraint, Giving, TableChange,
};
pub use self::comment::{Comment, Commented};
pub use self::constraint::{Action, Binding, Checked, Constraint, Reference, Rule};
pub use self::domain::{AlterDomain, CreateDomain, DomainChange, DomainCheck};
pub use self::dropped::{Dependents, Dropped, OnMissing};
pub use self::enumeration::{AlterType, CreateType, LabelPlace, TypeChange};
pub use self::filled::{FillTable, Filling};
pub use self::formula::Formula;
pub use self::index::{Contents, CreateIndex, Direction, IndexColumn, IndexKey, Method};
pub use self::like::{Included, Like, LikeTable};
pub use self::namespace::CreateSchema;
pub use self::rename::{Part, Relation, Rename, recalled};
pub use self::routine::{CreateFunction, DropFunction, Signature, Volatility};
pub use self::sequence::{AlterSequence, CreateSequence, Owner, Recount, SequenceChange, Steps};
pub(crate) use self::sequence::{Anew, End, Options};
pub use self::trigger::{
    Act, Ask, BEFORE_INSERT, BEFORE_INSERT_ROW, CreateTrigger, Does, DropTrigger, Firing, Level,
    Reaction, Reckoning, Series, Stage, TRIGGERED_ROW, TRIGGERED_ROWS, TRIGGERED_TABLES, Timing,
    TriggerEvent, Turns, Version,
};
pub use self::truncate::{Numbering, Truncate};
pub use self::view::{CreateView, OnView, RefreshView};
use crate::{Sought, SqlError};

/// One change to a graph's schema.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SchemaChange {
    /// `CREATE [EDGE] TABLE`: declare a label.
    CreateTable(Table),
    /// `CREATE TABLE … AS`: declare a label for the rows of a query. `CREATE MATERIALIZED VIEW` does,
    /// and keeps the query.
    FillTable(FillTable),
    /// A table some of whose columns are those of others.
    LikeTable(LikeTable),
    /// `ALTER TABLE`: declare something else of a label.
    AlterTable(AlterTable),
    /// `DROP TABLE`: stop declaring a label, which the host refuses while any element has it.
    DropTable(Dropped),
    /// `CREATE INDEX`: keep the elements of a label in an order.
    CreateIndex(CreateIndex),
    /// `DROP INDEX`: stop keeping them so.
    DropIndex(Dropped),
    /// `CREATE SEQUENCE`: count for whoever asks.
    CreateSequence(CreateSequence),
    /// `ALTER SEQUENCE`: count from elsewhere, or belong to another column.
    AlterSequence(AlterSequence),
    /// `DROP SEQUENCE`: count no more.
    DropSequence(Dropped),
    /// `CREATE VIEW`: give a query a name.
    CreateView(CreateView),
    /// `DROP VIEW`: take it away.
    DropView(Dropped),
    /// `REFRESH MATERIALIZED VIEW`: ask the query of one again.
    RefreshView(RefreshView),
    /// `DROP MATERIALIZED VIEW`: take it away with its rows.
    DropMaterializedView(Dropped),
    /// `CREATE TYPE … AS ENUM`: declare a type by its labels.
    CreateType(CreateType),
    /// `ALTER TYPE`: give it another label or another name.
    AlterType(AlterType),
    /// `DROP TYPE`: stop declaring it.
    DropType(Dropped),
    /// `CREATE DOMAIN`: declare a type by another and the rules that its values keep to.
    CreateDomain(CreateDomain),
    /// `ALTER DOMAIN`: give it other rules.
    AlterDomain(AlterDomain),
    /// `DROP DOMAIN`: stop declaring it.
    DropDomain(Dropped),
    /// `CREATE FUNCTION`: give what a query makes of values a name.
    CreateFunction(CreateFunction),
    /// `DROP FUNCTION`: take it away.
    DropFunction(DropFunction),
    /// `CREATE TRIGGER`
    CreateTrigger(Box<CreateTrigger>),
    /// `DROP TRIGGER`
    DropTrigger(DropTrigger),
    /// `CREATE SCHEMA`: give names a place of their own.
    CreateSchema(CreateSchema),
    /// `DROP SCHEMA`: take it away.
    DropSchema(Dropped),
    /// `COMMENT ON`: say something of what is declared.
    Comment(Comment),
    /// `ALTER … RENAME`: call something else what is declared, or a part of it.
    Rename(Rename),
    /// `TRUNCATE`: take every row out of tables. It changes nothing that is declared, but is for
    /// the host to do as such a change is: whoever declares the tables does it, and it may start
    /// their sequences again.
    Truncate(Truncate),
}

impl SchemaChange {
    /// The `ALTER GRAPH TYPE` changes that make `definition` declare what this statement does.
    /// They have no word for another name: of a [`Self::Rename`] they say nothing.
    ///
    /// A table is the node or edge types whose only key label is its name, matched without
    /// regard to case as SQL reads unquoted names; a column is a declared property, matched the
    /// same way. `IF NOT EXISTS` and `IF EXISTS` give no changes when there is nothing to do. The
    /// host applies the result with [`leaph_gql::validate::alter_graph_type`], which also checks
    /// that the graph type stays valid, and checks its data against the changes.
    ///
    /// # Errors
    ///
    /// [`SqlError::UnknownTable`], [`SqlError::UnknownColumn`] or [`SqlError::TableExists`] when
    /// the statement names what `definition` does not declare, or declares already;
    /// [`SqlError::AmbiguousName`] when a node type and an edge type both have the label.
    pub fn alterations(
        &self,
        definition: &GraphTypeDefinition,
    ) -> Result<Vec<GraphTypeAlteration>, SqlError> {
        match self {
            Self::CreateTable(table) => match declared(definition, &table.name)? {
                None => Ok(table
                    .graph_type_elements()
                    .into_iter()
                    .map(GraphTypeAlteration::AddElement)
                    .collect()),
                Some(_) if table.existing == OnExisting::Keep => Ok(Vec::new()),
                Some(element) => Err(SqlError::TableExists(element.name)),
            },
            Self::AlterTable(alter) => {
                let element = table(definition, &alter.table)?;
                let mut alterations = Vec::new();
                for change in &alter.changes {
                    let of = (definition, alter.table.as_str(), &element);
                    altered(change, of, &mut alterations)?;
                }
                Ok(alterations)
            }
            Self::DropTable(dropped) => {
                let mut alterations = Vec::new();
                for name in dropped.names() {
                    match declared(definition, name)? {
                        Some(element) => {
                            alterations.push(GraphTypeAlteration::DropElement(element));
                        }
                        None if dropped.missing() == OnMissing::Ignore => {}
                        None => return Err(SqlError::UnknownTable(name.clone())),
                    }
                }
                Ok(alterations)
            }
            // A graph type says nothing of the others, nor how to give another name.
            Self::FillTable(_)
            | Self::LikeTable(_)
            | Self::CreateIndex(_)
            | Self::DropIndex(_)
            | Self::CreateSequence(_)
            | Self::AlterSequence(_)
            | Self::DropSequence(_)
            | Self::CreateView(_)
            | Self::DropView(_)
            | Self::RefreshView(_)
            | Self::DropMaterializedView(_)
            | Self::CreateType(_)
            | Self::AlterType(_)
            | Self::DropType(_)
            | Self::CreateDomain(_)
            | Self::AlterDomain(_)
            | Self::DropDomain(_)
            | Self::CreateFunction(_)
            | Self::DropFunction(_)
            | Self::CreateTrigger(_)
            | Self::DropTrigger(_)
            | Self::CreateSchema(_)
            | Self::DropSchema(_)
            | Self::Comment(_)
            | Self::Rename(_)
            | Self::Truncate(_) => Ok(Vec::new()),
        }
    }
}

impl SchemaChange {
    /// This change as the GQL program `ALTER GRAPH <graph> …`, which changes the type `graph`
    /// has of its own; `definition` is that type as it is now (empty for a graph without one).
    /// A statement with nothing to do (`IF NOT EXISTS` of a declared table) gives an `ALTER`
    /// with no changes.
    ///
    /// # Errors
    ///
    /// Every error of [`Self::alterations`].
    pub fn to_program(
        &self,
        graph: ObjectName,
        definition: &GraphTypeDefinition,
    ) -> Result<GqlProgram, SqlError> {
        Ok(crate::program(Statement::AlterGraphType(
            AlterGraphTypeStatement {
                span: Span::DUMMY,
                target: AlteredType::OfGraph(graph),
                alterations: self.alterations(definition)?,
            },
        )))
    }
}

/// Adds to `alterations` those that `change` makes to a table: `definition` declares it, `name`
/// is what the statement calls it, and `element` is it. A constraint is nothing that a graph type
/// says.
fn altered(
    change: &TableChange,
    (definition, name, element): (&GraphTypeDefinition, &str, &ElementTypeRef),
    alterations: &mut Vec<GraphTypeAlteration>,
) -> Result<(), SqlError> {
    let there = |column: &str| declared_column(definition, element, column);
    let unknown = |column: &str| SqlError::UnknownColumn {
        table: Some(name.to_owned()),
        column: column.to_owned(),
        sought: Sought::Within,
        at: None,
    };
    let drop = |property: String| GraphTypeAlteration::DropProperty {
        element: element.clone(),
        property,
    };
    let add = |property: PropertyDef| GraphTypeAlteration::AddProperty {
        element: element.clone(),
        property,
    };
    match change {
        TableChange::AddColumn(added) => {
            let keeps = added.existing == OnExisting::Keep;
            if !(keeps && there(&added.column.name).is_some()) {
                alterations.push(add(added.column.property()));
            }
        }
        TableChange::DropColumn(dropped) => match there(&dropped.column) {
            Some(property) => alterations.push(drop(property.name.clone())),
            None if dropped.missing == OnMissing::Ignore => {}
            None => return Err(unknown(&dropped.column)),
        },
        TableChange::AlterColumn(alter) => {
            let property = there(&alter.column).ok_or_else(|| unknown(&alter.column))?;
            alterations.extend(alter.said.property().map(|change| {
                GraphTypeAlteration::AlterProperty {
                    element: element.clone(),
                    property: property.name.clone(),
                    change,
                }
            }));
        }
        TableChange::AddConstraint(_)
        | TableChange::DropConstraint(_)
        | TableChange::ValidateConstraint(_)
        | TableChange::AdoptIndex(_) => {}
    }
    Ok(())
}

impl ColumnChange {
    /// What a graph type says from then on of the column, if that is another thing.
    fn property(&self) -> Option<PropertyChange> {
        Some(match self {
            Self::Type(value_type)
            | Self::Domain { value_type, .. }
            | Self::Work { value_type, .. } => PropertyChange::SetType(value_type.clone()),
            Self::Nullability(Nullability::NotNull) => PropertyChange::SetNotNull,
            Self::Nullability(Nullability::Nullable) => PropertyChange::DropNotNull,
            Self::Default(default) => stated(default.as_ref())
                .map_or(PropertyChange::DropDefault, |value| {
                    PropertyChange::SetDefault(value)
                }),
            Self::Identity(..) => PropertyChange::DropDefault,
            Self::NoIdentity(_) | Self::Giving(_) | Self::Restart(_) | Self::Count(_) => {
                return None;
            }
        })
    }
}

/// The declared table named `name`, if any.
fn table(definition: &GraphTypeDefinition, name: &str) -> Result<ElementTypeRef, SqlError> {
    declared(definition, name)?.ok_or_else(|| SqlError::UnknownTable(name.to_owned()))
}

/// The node or edge types whose only key label is `name` without regard to case, named by the
/// label as the graph type spells it.
fn declared(
    definition: &GraphTypeDefinition,
    name: &str,
) -> Result<Option<ElementTypeRef>, SqlError> {
    let mut found: Option<ElementTypeRef> = None;
    for element in &definition.elements {
        let (kind, label_set) = match element {
            GraphTypeElement::Node(node) => (ElementKind::Node, node.label_set.as_ref()),
            GraphTypeElement::Edge(edge) => (ElementKind::Edge, edge.label_set.as_ref()),
        };
        let Some([label]) = label_set.map(|set| set.labels.as_slice()) else {
            continue;
        };
        if !label.eq_ignore_ascii_case(name) {
            continue;
        }
        match &found {
            Some(seen) if seen.kind != kind || &seen.name != label => {
                return Err(SqlError::AmbiguousName(name.to_owned()));
            }
            Some(_) => {}
            None => {
                found = Some(ElementTypeRef {
                    span: Span::DUMMY,
                    kind,
                    name: label.clone(),
                });
            }
        }
    }
    Ok(found)
}

/// The property of `element` named `column` without regard to case.
fn declared_column<'d>(
    definition: &'d GraphTypeDefinition,
    element: &ElementTypeRef,
    column: &str,
) -> Option<&'d PropertyDef> {
    definition
        .elements
        .iter()
        .filter_map(|candidate| match (candidate, element.kind) {
            (GraphTypeElement::Node(node), ElementKind::Node) => {
                Some((node.label_set.as_ref(), &node.properties))
            }
            (GraphTypeElement::Edge(edge), ElementKind::Edge) => {
                Some((edge.label_set.as_ref(), &edge.properties))
            }
            (GraphTypeElement::Node(_), ElementKind::Edge)
            | (GraphTypeElement::Edge(_), ElementKind::Node) => None,
        })
        .filter(|(label_set, _)| {
            matches!(label_set.map(|set| set.labels.as_slice()), Some([label]) if *label == element.name)
        })
        .flat_map(|(_, properties)| properties.iter())
        .find(|property| property.name.eq_ignore_ascii_case(column))
}

/// A table: a vertex or edge label with its declared columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub(crate) name: String,
    pub(crate) existing: OnExisting,
    pub(crate) shape: Shape,
    pub(crate) columns: Vec<Column>,
    pub(crate) constraints: Vec<Constraint>,
    pub(crate) mode: Mode,
}

impl Table {
    /// The label.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when the label is already declared.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }

    /// A vertex label, or an edge label with its endpoints.
    #[must_use]
    pub const fn shape(&self) -> &Shape {
        &self.shape
    }

    /// The declared columns, in order.
    #[must_use]
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// What the rows keep to beside their types, whether a column or the table states it.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    /// The columns whose values identify a vertex, if any: unique together and not null, apart
    /// from the vertex's own `id`.
    #[must_use]
    pub fn primary_key(&self) -> Option<&[String]> {
        self.constraints
            .iter()
            .find_map(|constraint| match &constraint.rule {
                Rule::Primary(columns) => Some(columns.as_slice()),
                Rule::Unique(..) | Rule::References(_) | Rule::Check(_) => None,
            })
    }

    /// Whether a property the table does not declare is refused.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.mode
    }

    /// The table as the elements of a GQL graph type: one node type for a vertex table, one
    /// edge type per `FROM … TO …` pair for an edge table, each with the table's columns as
    /// its properties.
    ///
    /// A generated default (`serial`, `gen_random_uuid()`) has no GQL spelling, so its
    /// property carries no default; the host generates the value.
    #[must_use]
    pub fn graph_type_elements(&self) -> Vec<GraphTypeElement> {
        let properties: Vec<PropertyDef> = self.columns.iter().map(Column::property).collect();
        let labels = || KeyLabelSet {
            span: Span::DUMMY,
            label_keyword_plural: false,
            labels: vec![self.name.clone()],
        };
        match &self.shape {
            Shape::Vertex => vec![GraphTypeElement::Node(NodeTypeDef {
                span: Span::DUMMY,
                keyword: Keyword::new("NODE"),
                name: None,
                alias: None,
                label_set: Some(labels()),
                properties,
            })],
            Shape::Edge(edge) => edge
                .connections
                .iter()
                .map(|connection| {
                    GraphTypeElement::Edge(EdgeTypeDef {
                        span: Span::DUMMY,
                        keyword: Keyword::new("EDGE"),
                        name: None,
                        direction: EdgeDirection::PointingRight,
                        source: endpoint(&connection.from),
                        destination: endpoint(&connection.to),
                        label_set: Some(labels()),
                        properties: properties.clone(),
                    })
                })
                .collect(),
        }
    }
}

/// An endpoint of an edge type: vertices with the label `label`.
fn endpoint(label: &str) -> EdgeEndpoint {
    EdgeEndpoint {
        span: Span::DUMMY,
        label: Some(label.to_owned()),
        type_name: None,
    }
}

/// What a `CREATE TABLE` does when its label is already declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnExisting {
    /// Refuse the statement.
    Refuse,
    /// Do nothing (`IF NOT EXISTS`).
    Keep,
}

/// Whether a table holds vertices or edges.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Shape {
    /// A vertex label.
    Vertex,
    /// An edge label.
    Edge(EdgeShape),
}

/// The endpoints of an edge table and what deleting one does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeShape {
    pub(crate) connections: Vec<Connection>,
    pub(crate) on_delete: OnDelete,
}

impl EdgeShape {
    /// The `FROM … TO …` pairs: an edge goes from a vertex with the first label to one with the
    /// second, for one of the pairs.
    #[must_use]
    pub fn connections(&self) -> &[Connection] {
        &self.connections
    }

    /// What happens to an edge when its endpoint leaves the endpoint's table.
    #[must_use]
    pub const fn on_delete(&self) -> OnDelete {
        self.on_delete
    }
}

/// One `FROM a TO b` pair of an edge table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub(crate) from: String,
    pub(crate) to: String,
}

impl Connection {
    /// The label of the source vertex.
    #[must_use]
    pub fn from(&self) -> &str {
        &self.from
    }

    /// The label of the destination vertex.
    #[must_use]
    pub fn to(&self) -> &str {
        &self.to
    }
}

/// What happens to an edge when its endpoint is deleted or loses the endpoint's label.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnDelete {
    /// The deletion is refused while the edge remains (the default).
    #[default]
    NoAction,
    /// The edge is deleted too.
    Cascade,
}

/// Whether a table refuses properties it does not declare.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mode {
    /// Undeclared properties are read and written like declared ones (the default).
    #[default]
    Open,
    /// Writing an undeclared property is refused (`STRICT`).
    Strict,
}

/// A declared column: a property of the table's label.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub(crate) name: String,
    pub(crate) value_type: ValueType,
    pub(crate) domain: Option<String>,
    pub(crate) nullability: Nullability,
    pub(crate) default: Option<ColumnDefault>,
    pub(crate) sequence: Option<String>,
    pub(crate) storage: Storage,
}

impl Column {
    /// The property.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The property's type.
    #[must_use]
    pub const fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// The domain that it is declared of, if it is of one: [`Self::value_type`] is the type below
    /// that. What the column does not say of its own the domain says for it.
    #[must_use]
    pub fn domain(&self) -> Option<&str> {
        self.domain.as_deref()
    }

    /// Whether the property may be null.
    #[must_use]
    pub const fn nullability(&self) -> Nullability {
        self.nullability
    }

    /// The value a row that leaves the column out takes, if any.
    #[must_use]
    pub const fn default(&self) -> Option<&ColumnDefault> {
        self.default.as_ref()
    }

    /// What `SEQUENCE NAME` says that the sequence of its own is called.
    #[must_use]
    pub fn sequence(&self) -> Option<&str> {
        self.sequence.as_deref()
    }

    /// Where the values are stored.
    #[must_use]
    pub const fn storage(&self) -> Storage {
        self.storage
    }

    /// The column as a GQL property type.
    fn property(&self) -> PropertyDef {
        PropertyDef {
            span: Span::DUMMY,
            name: self.name.clone(),
            value_type: self.value_type.clone(),
            not_null: matches!(self.nullability, Nullability::NotNull),
            inline: matches!(self.storage, Storage::Inline),
            default_value: stated(self.default.as_ref()),
        }
    }
}

/// What a graph type says of `default`: nothing of a value that the host generates or works out.
fn stated(default: Option<&ColumnDefault>) -> Option<Expr> {
    match default? {
        ColumnDefault::Value(preset) => Some(preset.value().clone()),
        ColumnDefault::Generated(_) | ColumnDefault::Next(_) | ColumnDefault::Computed(_) => None,
    }
}

/// Whether a column may be null.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Nullability {
    /// It may (the default).
    #[default]
    Nullable,
    /// `NOT NULL`, or the primary key.
    NotNull,
}

/// Whether two rows may have the same in all columns of an index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uniqueness {
    /// They may (the default).
    #[default]
    Shared,
    /// `UNIQUE`: they may not.
    Unique(Nulls),
}

/// Whether two rows with a null have the same there, to `UNIQUE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Nulls {
    /// They have not (the default).
    #[default]
    Distinct,
    /// `NULLS NOT DISTINCT`: they have.
    Alike,
}

/// The value a column takes when a row leaves it out.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ColumnDefault {
    /// `DEFAULT expr`, evaluated when the row is written.
    Value(Preset),
    /// A value the host generates.
    Generated(Generated),
    /// The next number of the sequence of this name: `DEFAULT nextval('name')`.
    Next(String),
    /// What the row's other columns come to whenever it is written, and no row may give another:
    /// `GENERATED ALWAYS AS (expr) STORED`.
    Computed(Formula),
}

/// An expression that is the default of a column.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    value: Expr,
    written: String,
}

impl Preset {
    /// The default `value`, `written` so in SQL.
    pub(crate) const fn new(value: Expr, written: String) -> Self {
        Self { value, written }
    }

    /// What the column takes.
    #[must_use]
    pub const fn value(&self) -> &Expr {
        &self.value
    }

    /// It as the statement writes it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }
}

/// A default value the host generates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Generated {
    /// The next number of the column's own sequence, which counts so: `smallserial`, `serial` or
    /// `bigserial`.
    Serial(Steps),
    /// The same, of a column that is an identity: `GENERATED BY DEFAULT AS IDENTITY`.
    Identity(Steps),
    /// The same, and no row may give another: `GENERATED ALWAYS AS IDENTITY`.
    Always(Steps),
    /// A random (version 4) UUID: `DEFAULT gen_random_uuid()` or
    /// `uuidv4()`.
    RandomUuid,
    /// A UUID of version 7, which sorts by when it was made: `DEFAULT uuidv7()`.
    TimelyUuid,
}

/// Where a column's values are stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Storage {
    /// With the element's other properties (the default).
    #[default]
    Record,
    /// In the graph's own storage, beside the vertex or edge: `STORAGE INLINE`, for a
    /// fixed-width column.
    Inline,
}
