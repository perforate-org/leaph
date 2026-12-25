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

use leaph_gql::ast::{
    AlterGraphTypeStatement, AlteredType, EdgeEndpoint, EdgeTypeDef, ElementKind, ElementTypeRef,
    Expr, GqlProgram, GraphTypeAlteration, GraphTypeDefinition, GraphTypeElement, KeyLabelSet,
    Keyword, NodeTypeDef, ObjectName, PropertyDef, Statement, ValueType,
};
use leaph_gql::token::Span;
use leaph_gql::types::EdgeDirection;

use crate::SqlError;

/// One change to a graph's schema.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SchemaChange {
    /// `CREATE [EDGE] TABLE`: declare a label.
    CreateTable(Table),
    /// `ALTER TABLE … ADD COLUMN`: declare one more column of a label.
    AddColumn(AddColumn),
    /// `ALTER TABLE … DROP COLUMN`: stop declaring a column of a label.
    DropColumn(DropColumn),
    /// `DROP TABLE`: stop declaring a label, which the host refuses while any element has it.
    DropTable(DropTable),
}

impl SchemaChange {
    /// The `ALTER GRAPH TYPE` changes that make `definition` declare what this statement does.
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
            Self::AddColumn(add) => Ok(vec![GraphTypeAlteration::AddProperty {
                element: table(definition, &add.table)?,
                property: add.column.property(),
            }]),
            Self::DropColumn(drop) => {
                let element = table(definition, &drop.table)?;
                match declared_column(definition, &element, &drop.column) {
                    Some(property) => Ok(vec![GraphTypeAlteration::DropProperty {
                        element,
                        property,
                    }]),
                    None if drop.missing == OnMissing::Ignore => Ok(Vec::new()),
                    None => Err(SqlError::UnknownColumn {
                        table: drop.table.clone(),
                        column: drop.column.clone(),
                    }),
                }
            }
            Self::DropTable(drop) => match declared(definition, &drop.table)? {
                Some(element) => Ok(vec![GraphTypeAlteration::DropElement(element)]),
                None if drop.missing == OnMissing::Ignore => Ok(Vec::new()),
                None => Err(SqlError::UnknownTable(drop.table.clone())),
            },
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

/// The property of `element` named `column` without regard to case, as the graph type spells it.
fn declared_column(
    definition: &GraphTypeDefinition,
    element: &ElementTypeRef,
    column: &str,
) -> Option<String> {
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
        .map(|property| property.name.clone())
}

/// A table: a vertex or edge label with its declared columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub(crate) name: String,
    pub(crate) existing: OnExisting,
    pub(crate) shape: Shape,
    pub(crate) columns: Vec<Column>,
    pub(crate) primary_key: Option<String>,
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

    /// The column whose values identify a vertex, if any: unique and not null, apart from the
    /// vertex's own `id`.
    #[must_use]
    pub fn primary_key(&self) -> Option<&str> {
        self.primary_key.as_deref()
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

/// What a `DROP` does when what it names is not declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnMissing {
    /// Refuse the statement.
    Refuse,
    /// Do nothing (`IF EXISTS`).
    Ignore,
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
    pub(crate) nullability: Nullability,
    pub(crate) uniqueness: Uniqueness,
    pub(crate) default: Option<ColumnDefault>,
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

    /// Whether the property may be null.
    #[must_use]
    pub const fn nullability(&self) -> Nullability {
        self.nullability
    }

    /// Whether two elements may share a value.
    #[must_use]
    pub const fn uniqueness(&self) -> Uniqueness {
        self.uniqueness
    }

    /// The value a row that leaves the column out takes, if any.
    #[must_use]
    pub const fn default(&self) -> Option<&ColumnDefault> {
        self.default.as_ref()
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
            default_value: match &self.default {
                Some(ColumnDefault::Value(value)) => Some(value.clone()),
                Some(ColumnDefault::Generated(_)) | None => None,
            },
        }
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

/// Whether two elements of a table may share a column's value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uniqueness {
    /// They may (the default).
    #[default]
    Shared,
    /// `UNIQUE`, or the primary key.
    Unique,
}

/// The value a column takes when a row leaves it out.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ColumnDefault {
    /// `DEFAULT expr`, evaluated when the row is written.
    Value(Expr),
    /// A value the host generates.
    Generated(Generated),
}

/// A default value the host generates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Generated {
    /// The next number of the column's own sequence: `smallserial`, `serial` or `bigserial`.
    Serial,
    /// The same, of a column that is an identity: `GENERATED BY DEFAULT AS IDENTITY`.
    Identity,
    /// The same, and no row may give another: `GENERATED ALWAYS AS IDENTITY`.
    Always,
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

/// `ALTER TABLE table ADD COLUMN column`.
#[derive(Clone, Debug, PartialEq)]
pub struct AddColumn {
    pub(crate) table: String,
    pub(crate) column: Column,
}

impl AddColumn {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The column declared.
    #[must_use]
    pub const fn column(&self) -> &Column {
        &self.column
    }
}

/// `ALTER TABLE table DROP COLUMN column`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropColumn {
    pub(crate) table: String,
    pub(crate) column: String,
    pub(crate) missing: OnMissing,
}

impl DropColumn {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The column no longer declared.
    #[must_use]
    pub fn column(&self) -> &str {
        &self.column
    }

    /// What to do when the table declares no such column.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }
}

/// `DROP TABLE table`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTable {
    pub(crate) table: String,
    pub(crate) missing: OnMissing,
}

impl DropTable {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// What to do when no table has that label.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }
}
