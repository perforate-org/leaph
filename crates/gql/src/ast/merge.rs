//! `MERGE` (Cypher extension): match a pattern, or insert it when nothing matches. And
//! `INSERT … ON CONFLICT`, which goes by the unique properties of what it inserts.

use crate::token::Span;
use crate::types::LabelExpr;

use super::catalog::{InsertElement, InsertPathPattern, Overriding, SetItem};
use super::expr::Expr;
use super::pattern::{
    EdgePattern, GraphPattern, MatchMode, MatchModeEdgeKeyword, NodePattern, PathFactor,
    PathPattern, PathPatternExpr, PathPrimary, PathTerm,
};

/// `MERGE <insert path pattern> [ON MATCH SET …] [ON CREATE SET …]` (Cypher extension).
///
/// For each incoming row, binds every match of the pattern, or inserts the pattern's unbound
/// elements when nothing matches. Variables already bound on the row stay as they are. The
/// `ON MATCH` items apply to each match, the `ON CREATE` items to the inserted elements.
///
/// `INSERT <insert node pattern> ON CONFLICT …` is one too, which says so in [`Self::by`].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct MergeStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// What a match is.
    pub by: MergeBy,
    /// The one path pattern to match or insert.
    pub pattern: InsertPathPattern,
    /// Items set on each match, in the order written.
    pub on_match: Vec<SetItem>,
    /// Items set on the inserted elements, in the order written.
    pub on_create: Vec<SetItem>,
}

/// What of its pattern a [`MergeStatement`] looks for.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum MergeBy {
    /// All of it: `MERGE`.
    Pattern,
    /// Its one node by a unique property: `INSERT … ON CONFLICT`.
    Conflict(InsertConflict),
}

/// `ON CONFLICT [(<property name>, …) | ON CONSTRAINT <name>] DO {NOTHING | UPDATE SET … [WHERE …]}`, after an `INSERT` of
/// one node, as PostgreSQL has it.
///
/// A row conflicts whose node would share the values of a unique key with one that is there, or
/// with that of a row before it. One that has a null among them does not. The items of `SET` are those
/// for a match, [`MergeStatement::on_match`]; all read the node as it was.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct InsertConflict {
    /// The unique key to go by; each that the labels have without one.
    pub key: Option<ConflictKey>,
    /// What becomes of a row that conflicts.
    pub action: ConflictAction,
    /// What becomes of a value given to a property that the host numbers itself.
    pub overriding: Overriding,
}

/// Which unique key an `ON CONFLICT` goes by.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum ConflictKey {
    /// `(<property name>, …)`: that of these properties, in any order.
    Properties(Vec<String>),
    /// `ON CONSTRAINT <name>`: the [arbiter](crate::type_check::Arbiter) that the host calls so.
    Constraint(String),
}

/// What becomes of a row that conflicts.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum ConflictAction {
    /// `DO NOTHING`: the row is dropped.
    Nothing,
    /// `DO UPDATE`: the node that is there is updated, and the row goes on with it. No two rows
    /// may come to the same node.
    Update {
        /// `WHERE`: a row for which this is not true is dropped, and updates nothing.
        filter: Option<Expr>,
    },
}

impl MergeStatement {
    /// What becomes of a value given to a property that the host numbers itself, in what it
    /// inserts.
    #[must_use]
    pub const fn overriding(&self) -> Overriding {
        match &self.by {
            MergeBy::Conflict(conflict) => conflict.overriding,
            MergeBy::Pattern => Overriding::Unsaid,
        }
    }

    /// The condition on the rows that find a match, if there is one.
    #[must_use]
    pub const fn filter(&self) -> Option<&Expr> {
        match &self.by {
            MergeBy::Conflict(InsertConflict {
                action: ConflictAction::Update { filter },
                ..
            }) => filter.as_ref(),
            MergeBy::Conflict(_) | MergeBy::Pattern => None,
        }
    }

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
                        cost: None,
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
