//! Paths walked from a node that the rows have already.
//!
//! `(p)-[:R]->(c)` after `MATCH (c)` is the walk from `c` back to `p`. As it is written it would
//! scan for every `p` first.

use std::borrow::Cow;
use std::collections::BTreeSet;

use leaph_gql::ast::{
    EdgePattern, NodePattern, PathFactor, PathPattern, PathPatternExpr, PathPrimary, PathTerm,
};
use leaph_gql::types::EdgeDirection;

use crate::pushdown::collect_variables_ref;

/// The walks that `path` is, each from a node that `is_known`: itself, unless it is a plain walk
/// that comes to one only later. It is then the walk from there back to where it began and, if it
/// goes on past that node, the one from there on.
pub(super) fn from_known<'a>(
    path: &'a PathPattern,
    is_known: &dyn Fn(&str) -> bool,
) -> Vec<Cow<'a, PathPattern>> {
    let as_written = || vec![Cow::Borrowed(path)];
    let PathPatternExpr::Term(term) = &path.expr else {
        return as_written();
    };
    let is_plain = path.prefix.is_none() && path.variable.is_none() && path.extensions.is_empty();
    if !is_plain || !is_alternating(&term.factors) {
        return as_written();
    }
    let is_node_known = |factor: &PathFactor| {
        node(factor)
            .and_then(|node| node.variable.as_deref())
            .is_some_and(is_known)
    };
    let Some(at) = term.factors.iter().position(is_node_known) else {
        return as_written();
    };
    let Some((before, [known, after @ ..])) = term.factors.split_at_checked(at) else {
        return as_written();
    };
    if before.is_empty() || !before.iter().all(|factor| may_turn(factor, is_known)) {
        return as_written();
    }
    let walk = |factors: Vec<PathFactor>| {
        Cow::Owned(PathPattern {
            expr: PathPatternExpr::Term(PathTerm {
                span: term.span,
                factors,
            }),
            ..path.clone()
        })
    };
    let back = before.iter().rev().cloned().map(turned);
    let mut walks = vec![walk([known.clone()].into_iter().chain(back).collect())];
    if !after.is_empty() {
        // The first walk has checked the node.
        let same = checked(known.clone());
        walks.push(walk(
            [same].into_iter().chain(after.iter().cloned()).collect(),
        ));
    }
    walks
}

/// Whether `factors` are nodes and, between each two, an edge.
fn is_alternating(factors: &[PathFactor]) -> bool {
    let is_edge = |factor: &PathFactor| edge(factor).is_some();
    let is_node = |factor: &PathFactor| node(factor).is_some() && factor.quantifier.is_none();
    let mut factors = factors.iter();
    factors.next().is_some_and(is_node)
        && std::iter::from_fn(|| factors.next().map(|edge| (edge, factors.next())))
            .all(|(edge, node)| is_edge(edge) && node.is_some_and(is_node))
}

/// Whether `factor` may be walked the other way. The edges that a quantified one binds are a list
/// in the order of the walk, and an edge may be asked for by what the walk passed before it.
fn may_turn(factor: &PathFactor, is_known: &dyn Fn(&str) -> bool) -> bool {
    let Some(edge) = edge(factor) else {
        return true;
    };
    let mut read = BTreeSet::new();
    let given = edge.properties.iter().map(|property| &property.value);
    for expr in given
        .chain(edge.where_clause.as_deref())
        .chain(edge.cost.as_deref())
    {
        collect_variables_ref(expr, &mut |name| {
            let _is_new = read.insert(name.to_owned());
        });
    }
    let own = edge.variable.as_deref();
    let reads_on_the_way = |name: &String| own != Some(name) && !is_known(name);
    (factor.quantifier.is_none() || own.is_none()) && !read.iter().any(reads_on_the_way)
}

/// The node that `factor` is, if it is one.
fn node(factor: &PathFactor) -> Option<&NodePattern> {
    if let PathPrimary::Node(node) = &factor.primary {
        Some(node)
    } else {
        None
    }
}

/// The edge that `factor` is, if it is one.
fn edge(factor: &PathFactor) -> Option<&EdgePattern> {
    if let PathPrimary::Edge(edge) = &factor.primary {
        Some(edge)
    } else {
        None
    }
}

/// `factor` as it is walked from its other end.
fn turned(mut factor: PathFactor) -> PathFactor {
    if let PathPrimary::Edge(edge) = &mut factor.primary {
        edge.direction = match edge.direction {
            EdgeDirection::PointingRight => EdgeDirection::PointingLeft,
            EdgeDirection::PointingLeft => EdgeDirection::PointingRight,
            EdgeDirection::LeftOrUndirected => EdgeDirection::UndirectedOrRight,
            EdgeDirection::UndirectedOrRight => EdgeDirection::LeftOrUndirected,
            EdgeDirection::LeftOrRight
            | EdgeDirection::Undirected
            | EdgeDirection::AnyDirection => edge.direction,
        };
    }
    factor
}

/// `factor` without what it asks of its node.
fn checked(mut factor: PathFactor) -> PathFactor {
    if let PathPrimary::Node(node) = &mut factor.primary {
        node.is_or_colon = None;
        node.label = None;
        node.properties.clear();
        node.where_clause = None;
    }
    factor
}
