//! The table a `SELECT` reads: one vertex label, seen as a table.

use leaph_gql::ast::{
    Expr, ExprKind, GraphPattern, IsOrColon, MatchStatement, NodePattern, ObjectName, PathFactor,
    PathPattern, PathPatternExpr, PathPrimary, PathTerm, SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::types::LabelExpr;
use sqlparser::ast::{ObjectName as SqlObjectName, ObjectNamePart, TableFactor, TableWithJoins};

use super::name;
use crate::error::{Construct, SqlError};

/// A vertex label read as a table.
pub(crate) struct Table {
    /// The name the query reads it by: its alias, or else the label.
    name: String,
    /// The vertex label.
    label: String,
    /// The graph that holds the label, when the query names one (`graph.label`).
    graph: Option<String>,
    /// The columns the label declares.
    columns: Columns,
}

/// The columns of a label, as the schema knows them.
enum Columns {
    /// The schema declares these properties, in its order.
    Declared(Vec<String>),
    /// The schema declares none: any column name reads a property of that name.
    Open,
}

impl Table {
    /// The table that `from` names.
    pub(crate) fn from_sql(
        from: &TableWithJoins,
        schema: &dyn PropertySchema,
    ) -> Result<Self, SqlError> {
        if !from.joins.is_empty() {
            return Err(SqlError::unsupported(Construct::Join, from));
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
        } = &from.relation
        else {
            return Err(SqlError::unsupported(
                Construct::TableFactor,
                &from.relation,
            ));
        };
        if !with_hints.is_empty() || !partitions.is_empty() || !index_directives.is_empty() {
            return Err(SqlError::unsupported(
                Construct::TableFactor,
                &from.relation,
            ));
        }
        let (graph, label) = graph_and_label(object)?;
        let name = match alias {
            None => label.clone(),
            Some(alias) if alias.columns.is_empty() => name(&alias.name),
            Some(_) => {
                return Err(SqlError::unsupported(
                    Construct::TableFactor,
                    &from.relation,
                ));
            }
        };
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
            label,
            graph,
            columns,
        })
    }

    /// The name the query reads this table by.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The column `column` of this table.
    pub(crate) fn column(&self, column: String) -> Result<Expr, SqlError> {
        match &self.columns {
            Columns::Declared(declared) if !declared.contains(&column) => {
                Err(SqlError::UnknownColumn {
                    table: self.name.clone(),
                    column,
                })
            }
            Columns::Declared(_) | Columns::Open => Ok(Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::new(ExprKind::Variable(self.name.clone()))),
                property: column,
            })),
        }
    }

    /// Every column of this table with its name, in the schema's order (`table.*`).
    pub(crate) fn all_columns(&self) -> Result<Vec<(Expr, String)>, SqlError> {
        let Columns::Declared(declared) = &self.columns else {
            return Err(SqlError::NoColumns {
                table: self.name.clone(),
            });
        };
        declared
            .iter()
            .map(|column| Ok((self.column(column.clone())?, column.clone())))
            .collect()
    }

    /// The `MATCH` that binds this table's rows, filtered by `filter`, inside `USE graph` when
    /// the query names the graph.
    pub(crate) fn into_match(self, filter: Option<Expr>) -> SimpleQueryStatement {
        let node = NodePattern {
            span: Span::DUMMY,
            variable: Some(self.name),
            is_or_colon: Some(IsOrColon::Colon),
            label: Some(LabelExpr::Name(self.label)),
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
        let matched = SimpleQueryStatement::Match(MatchStatement {
            span: Span::DUMMY,
            optional: false,
            graph_name: None,
            pattern: GraphPattern {
                span: Span::DUMMY,
                match_mode: None,
                paths: vec![path],
                keep: None,
                where_clause: filter,
            },
            yield_items: None,
        });
        match self.graph {
            None => matched,
            Some(graph) => SimpleQueryStatement::Focused {
                graph: ObjectName { parts: vec![graph] },
                body: Some(Box::new(matched)),
            },
        }
    }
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
