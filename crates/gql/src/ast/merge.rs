//! `MERGE` (Cypher extension): match a pattern, or insert it when nothing matches.

use crate::token::Span;
use crate::types::LabelExpr;

use super::catalog::{InsertElement, InsertPathPattern, SetItem};
use super::pattern::{
    EdgePattern, GraphPattern, MatchMode, MatchModeEdgeKeyword, NodePattern, PathFactor,
    PathPattern, PathPatternExpr, PathPrimary, PathTerm,
};

/// `MERGE <insert path pattern> [ON MATCH SET …] [ON CREATE SET …]` (Cypher extension).
///
/// For each incoming row, binds every match of the pattern, or inserts the pattern's unbound
/// elements when nothing matches. Variables already bound on the row stay as they are. The
/// `ON MATCH` items apply to each match, the `ON CREATE` items to the inserted elements.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct MergeStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// The one path pattern to match or insert.
    pub pattern: InsertPathPattern,
    /// Items set on each match, in the order written.
    pub on_match: Vec<SetItem>,
    /// Items set on the inserted elements, in the order written.
    pub on_create: Vec<SetItem>,
}

impl MergeStatement {
    /// The pattern as a `MATCH` pattern: each element keeps its variable, labels (as a label
    /// conjunction) and property map. Like a Cypher `MATCH`, it never binds one edge twice.
    #[must_use]
    pub fn match_pattern(&self) -> GraphPattern {
        let span = self.pattern.span;
        let factors = self
            .pattern
            .elements
            .iter()
            .map(|element| PathFactor {
                span: element_span(element),
                primary: match element {
                    InsertElement::Node(node) => PathPrimary::Node(NodePattern {
                        span: node.span,
                        variable: node.variable.clone(),
                        is_or_colon: node.is_or_colon,
                        label: label_conjunction(&node.labels),
                        properties: node.properties.clone(),
                        where_clause: None,
                    }),
                    InsertElement::Edge(edge) => PathPrimary::Edge(EdgePattern {
                        span: edge.span,
                        direction: edge.direction,
                        variable: edge.variable.clone(),
                        is_or_colon: edge.is_or_colon,
                        label: label_conjunction(&edge.labels),
                        properties: edge.properties.clone(),
                        where_clause: None,
                    }),
                },
                quantifier: None,
            })
            .collect();
        GraphPattern {
            span,
            match_mode: Some(MatchMode::DifferentEdges {
                keyword: MatchModeEdgeKeyword::Relationships,
            }),
            paths: vec![PathPattern {
                span,
                variable: None,
                prefix: None,
                expr: PathPatternExpr::Term(PathTerm { span, factors }),
                extensions: Vec::new(),
            }],
            keep: None,
            where_clause: None,
        }
    }
}

fn element_span(element: &InsertElement) -> Span {
    match element {
        InsertElement::Node(node) => node.span,
        InsertElement::Edge(edge) => edge.span,
    }
}

/// `A & B & …` for the labels an element is inserted with; `None` when it has none.
fn label_conjunction(labels: &[String]) -> Option<LabelExpr> {
    labels
        .iter()
        .map(|label| LabelExpr::Name(label.clone()))
        .reduce(|left, right| LabelExpr::And(Box::new(left), Box::new(right)))
}
