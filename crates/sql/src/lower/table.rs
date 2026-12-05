//! The table a `SELECT` reads: one vertex label seen as a table, or one `GRAPH_TABLE`.

use leaph_gql::ast::{
    Expr, ExprKind, GraphPattern, GraphTable, InsertElement, InsertNodePattern, InsertPathPattern,
    InsertStatement, IsOrColon, MatchStatement, NodePattern, ObjectName, PathFactor, PathPattern,
    PathPatternExpr, PathPrimary, PathTerm, PropertySetting, SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::types::LabelExpr;
use sqlparser::ast::{ObjectName as SqlObjectName, ObjectNamePart, TableFactor};

use super::name;
use crate::error::{Construct, SqlError};
use crate::graph_table::GraphTables;

/// A `FROM` item: a vertex label or a graph table, read by one name.
pub(crate) struct Table {
    /// The name the query reads it by: its alias, or else the label (`graph_table` for an
    /// unaliased graph table).
    name: String,
    /// Where its rows come from.
    source: Source,
}

/// Whether a table's rows must match for a result row to exist.
#[derive(Clone, Copy)]
pub(crate) enum Presence {
    /// Every result row has one of this table's rows (`FROM`, inner and cross joins).
    Required,
    /// A result row without a matching row of this table has nulls for it (`LEFT JOIN`).
    Optional,
}

/// Where a table's rows come from.
enum Source {
    /// One row per vertex with the label.
    Label {
        /// The vertex label.
        label: String,
        /// The graph that holds the label, when the query names one (`graph.label`).
        graph: Option<ObjectName>,
        /// The columns the label declares.
        columns: Columns,
    },
    /// One row per match of a `GRAPH_TABLE` pattern.
    Graph {
        /// The graph the pattern matches against, when named.
        graph: Option<ObjectName>,
        /// The pattern, with its own `WHERE`.
        pattern: GraphPattern,
        /// The `COLUMNS`, each with its name and the expression over the pattern's variables
        /// that computes it.
        columns: Vec<(String, Expr)>,
    },
}

/// The columns of a label, as the schema knows them.
enum Columns {
    /// The schema declares these properties, in its order.
    Declared(Vec<String>),
    /// The schema declares none: any column name reads a property of that name.
    Open,
}

impl Table {
    /// The table that `relation` names.
    pub(crate) fn from_sql(
        relation: &TableFactor,
        schema: &dyn PropertySchema,
        graph_tables: &GraphTables,
    ) -> Result<Self, SqlError> {
        if let TableFactor::Table {
            name: object,
            alias,
            args,
            ..
        } = relation
            && let Some(table) = graph_tables.named(object, args.as_ref())
        {
            let name = match alias {
                None => String::from("graph_table"),
                Some(alias) if alias.columns.is_empty() => name(&alias.name),
                Some(_) => {
                    return Err(SqlError::unsupported(Construct::TableFactor, relation));
                }
            };
            return Ok(Self {
                name,
                source: graph_source(table)?,
            });
        }
        let TableFactor::Table {
            name: object,
            alias,
            args: None,
            with_hints,
            version: None,
            with_ordinality: false,
            partitions,
            json_path: None,
            sample: None,
            index_directives,
            ..
        } = relation
        else {
            return Err(SqlError::unsupported(Construct::TableFactor, relation));
        };
        if !with_hints.is_empty() || !partitions.is_empty() || !index_directives.is_empty() {
            return Err(SqlError::unsupported(Construct::TableFactor, relation));
        }
        let alias = match alias {
            None => None,
            Some(alias) if alias.columns.is_empty() => Some(name(&alias.name)),
            Some(_) => {
                return Err(SqlError::unsupported(Construct::TableFactor, relation));
            }
        };
        Self::label(object, alias, schema)
    }

    /// The vertex label that `object` (`label` or `graph.label`) names, read by `alias` or else
    /// by the label.
    pub(crate) fn label(
        object: &SqlObjectName,
        alias: Option<String>,
        schema: &dyn PropertySchema,
    ) -> Result<Self, SqlError> {
        let (graph, label) = graph_and_label(object)?;
        let name = alias.unwrap_or_else(|| label.clone());
        let declared: Vec<String> = schema
            .node_property_types(std::slice::from_ref(&label))
            .into_iter()
            .map(|(property, _, _)| property)
            .collect();
        let columns = if declared.is_empty() {
            Columns::Open
        } else {
            Columns::Declared(declared)
        };
        Ok(Self {
            name,
            source: Source::Label {
                label,
                graph: graph.map(|graph| ObjectName { parts: vec![graph] }),
                columns,
            },
        })
    }

    /// The `INSERT` that adds one vertex per row, each row the properties to give it, inside
    /// `USE graph` when the statement names the graph.
    pub(crate) fn into_insert(
        self,
        rows: Vec<Vec<PropertySetting>>,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let Source::Label { label, graph, .. } = self.source else {
            return Err(SqlError::NotLabel(self.name));
        };
        let insert = SimpleQueryStatement::Insert(InsertStatement {
            span: Span::DUMMY,
            graph_name: None,
            patterns: rows
                .into_iter()
                .map(|properties| InsertPathPattern {
                    span: Span::DUMMY,
                    elements: vec![InsertElement::Node(InsertNodePattern {
                        span: Span::DUMMY,
                        variable: None,
                        is_or_colon: Some(IsOrColon::Colon),
                        labels: vec![label.clone()],
                        properties,
                    })],
                })
                .collect(),
        });
        Ok(vec![in_graph(graph, insert)])
    }

    /// The `MATCH` that binds the rows a vertex `UPDATE` or `DELETE` changes, followed by
    /// `change`, which reads them by this table's name.
    pub(crate) fn into_change(
        self,
        filter: Option<Expr>,
        change: impl FnOnce(String) -> Vec<SimpleQueryStatement>,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        if self.is_graph_table() {
            return Err(SqlError::NotLabel(self.name));
        }
        let changes = change(self.name.clone());
        let mut parts = vec![self.into_match(filter, Presence::Required)];
        parts.extend(changes);
        Ok(parts)
    }

    /// The name the query reads this table by.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Whether this table can have a column named `column`: a label whose schema declares
    /// nothing can have any.
    pub(crate) fn may_have(&self, column: &str) -> bool {
        match &self.source {
            Source::Label {
                columns: Columns::Declared(declared),
                ..
            } => declared.iter().any(|declared| declared == column),
            Source::Label {
                columns: Columns::Open,
                ..
            } => true,
            Source::Graph { columns, .. } => columns.iter().any(|(name, _)| name == column),
        }
    }

    /// Whether this is a graph table, whose pattern binds variables of its own.
    pub(crate) fn is_graph_table(&self) -> bool {
        matches!(self.source, Source::Graph { .. })
    }

    /// The column `column` of this table.
    ///
    /// A graph table's column is its `COLUMNS` expression itself, so the pattern's variables
    /// stay hidden from the query and the planner sees the properties the column reads.
    pub(crate) fn column(&self, column: String) -> Result<Expr, SqlError> {
        let unknown = || SqlError::UnknownColumn {
            table: self.name.clone(),
            column: column.clone(),
        };
        match &self.source {
            Source::Label {
                columns: Columns::Declared(declared),
                ..
            } if !declared.contains(&column) => Err(unknown()),
            Source::Label { .. } => Ok(Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::new(ExprKind::Variable(self.name.clone()))),
                property: column,
            })),
            Source::Graph { columns, .. } => columns
                .iter()
                .find(|(name, _)| *name == column)
                .map(|(_, expr)| expr.clone())
                .ok_or_else(unknown),
        }
    }

    /// Every column of this table with its name, in the schema's or the `COLUMNS` order
    /// (`table.*`).
    pub(crate) fn all_columns(&self) -> Result<Vec<(Expr, String)>, SqlError> {
        match &self.source {
            Source::Label {
                columns: Columns::Declared(declared),
                ..
            } => declared
                .iter()
                .map(|column| Ok((self.column(column.clone())?, column.clone())))
                .collect(),
            Source::Label {
                columns: Columns::Open,
                ..
            } => Err(SqlError::NoColumns {
                table: self.name.clone(),
            }),
            Source::Graph { columns, .. } => Ok(columns
                .iter()
                .map(|(name, expr)| (expr.clone(), name.clone()))
                .collect()),
        }
    }

    /// The `MATCH` that binds this table's rows, filtered by `filter`, inside `USE graph` when
    /// the query names the graph; `OPTIONAL MATCH` when the rows are [`Presence::Optional`].
    pub(crate) fn into_match(
        self,
        filter: Option<Expr>,
        presence: Presence,
    ) -> SimpleQueryStatement {
        let (graph, pattern) = match self.source {
            Source::Label { label, graph, .. } => (graph, label_pattern(self.name, label, filter)),
            Source::Graph {
                graph, mut pattern, ..
            } => {
                pattern.where_clause = both(pattern.where_clause, filter);
                (graph, pattern)
            }
        };
        let matched = SimpleQueryStatement::Match(MatchStatement {
            span: Span::DUMMY,
            optional: matches!(presence, Presence::Optional),
            graph_name: None,
            pattern,
            yield_items: None,
        });
        in_graph(graph, matched)
    }
}

/// `statement`, inside `USE graph` when there is a graph.
fn in_graph(graph: Option<ObjectName>, statement: SimpleQueryStatement) -> SimpleQueryStatement {
    match graph {
        None => statement,
        Some(graph) => SimpleQueryStatement::Focused {
            graph,
            body: Some(Box::new(statement)),
        },
    }
}

/// The pattern `(name:label) WHERE filter`.
fn label_pattern(name: String, label: String, filter: Option<Expr>) -> GraphPattern {
    let node = NodePattern {
        span: Span::DUMMY,
        variable: Some(name),
        is_or_colon: Some(IsOrColon::Colon),
        label: Some(LabelExpr::Name(label)),
        properties: Vec::new(),
        where_clause: None,
    };
    let path = PathPattern {
        span: Span::DUMMY,
        variable: None,
        prefix: None,
        expr: PathPatternExpr::Term(PathTerm {
            span: Span::DUMMY,
            factors: vec![PathFactor {
                span: Span::DUMMY,
                primary: PathPrimary::Node(node),
                quantifier: None,
            }],
        }),
        extensions: Vec::new(),
    };
    GraphPattern {
        span: Span::DUMMY,
        match_mode: None,
        paths: vec![path],
        keep: None,
        where_clause: filter,
    }
}

/// `inner AND outer`, each parenthesised, or whichever of them there is.
fn both(inner: Option<Expr>, outer: Option<Expr>) -> Option<Expr> {
    match (inner, outer) {
        (Some(inner), Some(outer)) => Some(Expr::new(ExprKind::And(
            Box::new(Expr::new(ExprKind::Paren(Box::new(inner)))),
            Box::new(Expr::new(ExprKind::Paren(Box::new(outer)))),
        ))),
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    }
}

/// The source of a graph table: its columns named as SQL/PGQ names them.
fn graph_source(table: &GraphTable) -> Result<Source, SqlError> {
    let mut columns: Vec<(String, Expr)> = Vec::with_capacity(table.columns.len());
    for (position, item) in (1_usize..).zip(&table.columns) {
        let name = match (&item.alias, &item.expr.kind) {
            (Some(alias), _) => alias.clone(),
            (None, ExprKind::PropertyAccess { property, .. }) => property.clone(),
            (None, ExprKind::Variable(variable)) => variable.clone(),
            (None, _) => return Err(SqlError::UnnamedColumn(position)),
        };
        if columns.iter().any(|(seen, _)| *seen == name) {
            return Err(SqlError::DuplicateColumn(name));
        }
        columns.push((name, item.expr.clone()));
    }
    Ok(Source::Graph {
        graph: table.graph.clone(),
        pattern: table.pattern.clone(),
        columns,
    })
}

/// The graph and label that `label` or `graph.label` names.
fn graph_and_label(object: &SqlObjectName) -> Result<(Option<String>, String), SqlError> {
    let parts = object
        .0
        .iter()
        .map(|part| match part {
            ObjectNamePart::Identifier(ident) => Ok(name(ident)),
            ObjectNamePart::Function(_) => {
                Err(SqlError::unsupported(Construct::TableFactor, object))
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    match <[String; 2]>::try_from(parts) {
        Ok([graph, label]) => Ok((Some(graph), label)),
        Err(parts) => match <[String; 1]>::try_from(parts) {
            Ok([label]) => Ok((None, label)),
            Err(_) => Err(SqlError::unsupported(Construct::TableFactor, object)),
        },
    }
}
