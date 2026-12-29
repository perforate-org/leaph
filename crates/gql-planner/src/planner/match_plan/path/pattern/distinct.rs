//! Paths and matches that take or come to nothing twice: `DIFFERENT EDGES` (ISO/IEC 39075:2024
//! 4.11.9) and the `TRAIL`, `SIMPLE` and `ACYCLIC` path modes.
//!
//! A match in `DIFFERENT EDGES` mode never binds one edge twice, and a `TRAIL` path never walks one
//! edge twice. Both lower to one [`PlanOp::DistinctEdges`] over the edges that could repeat, after
//! the paths that bind them; edges whose label sets cannot meet are left out, and no operator is
//! emitted when no two bindings can be the same edge. An `ACYCLIC` path comes to no node twice, and
//! a `SIMPLE` one only where it began: they lower to a [`PlanOp::DistinctNodes`] over their first
//! node and all their edges. Anonymous parts that an operator reads get a hidden name
//! (`__anon_de<n>`, `__anon_dn<n>`).

use std::borrow::Cow;
use std::collections::BTreeSet;

use leaph_gql::ast::{
    EdgePattern, GraphPattern, MatchMode, PathFactor, PathMode, PathPattern, PathPatternExpr,
    PathPatternPrefix, PathPrimary, PathQuantifier, PathTerm,
};
use leaph_gql::types::LabelExpr;

use super::super::super::PlannerError;
use crate::plan::{PathEnds, PlanOp, Str};

/// The operators that a pattern needs after its paths.
#[derive(Debug, Default)]
pub(super) struct DistinctScopes {
    ops: Vec<PlanOp>,
}

impl DistinctScopes {
    /// The operators the scopes need.
    pub(super) fn ops(&self) -> Vec<PlanOp> {
        self.ops.clone()
    }
}

/// What a path must not have twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Once {
    Edges,
    Nodes(PathEnds),
}

/// One edge pattern in a scope, by its position among the pattern's edges.
#[derive(Debug)]
struct EdgeSlot {
    /// The index of the edge pattern in a walk of the whole graph pattern.
    position: usize,
    /// The variable the pattern names, if any.
    name: Option<String>,
    /// The labels the edge may carry, when its label expression names them; `None` when any label
    /// may match.
    labels: Option<BTreeSet<String>>,
    /// Whether one binding can hold several edges (a quantified edge that may repeat).
    repeats: Repeats,
}

impl EdgeSlot {
    /// What an operator reads the edge by.
    fn read_as(&self) -> Str {
        let name = self.name.clone();
        let name = name.unwrap_or_else(|| anonymous_name(self.position));
        Str::from(name.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repeats {
    Once,
    Many,
}

/// Prepares `pattern` for disjointness: takes the path modes that operators implement off the
/// paths, names the anonymous parts that they read, and returns the operators.
pub(super) fn prepare(
    pattern: Cow<'_, GraphPattern>,
) -> Result<(Cow<'_, GraphPattern>, DistinctScopes), PlannerError> {
    let whole = matches!(pattern.match_mode, Some(MatchMode::DifferentEdges { .. }));
    if !whole && pattern.paths.iter().all(|path| once(path).is_none()) {
        return Ok((pattern, DistinctScopes::default()));
    }
    let mut pattern = pattern.into_owned();
    let mut position = 0_usize;
    let mut edges: Vec<Vec<EdgeSlot>> = Vec::new();
    let mut nodes: Vec<(Str, Vec<EdgeSlot>, PathEnds)> = Vec::new();
    let mut whole_scope = Vec::new();
    let mut searched = false;
    for (index, path) in pattern.paths.iter_mut().enumerate() {
        // Such a search has its own way to leave out paths; checking their edges against the other
        // paths' is not implemented.
        if matches!(path.prefix, Some(PathPatternPrefix::Search(_))) {
            searched = true;
            continue;
        }
        let mode = once(path);
        if mode.is_some() {
            path.prefix = None;
        }
        let first = position;
        let mut path_scope = Vec::new();
        visit_expr(&path.expr, &mut position, &mut |slot| path_scope.push(slot))?;
        if let Some(Once::Nodes(ends)) = mode {
            let start = name_start(&mut path.expr, index)?;
            let mut scope = Vec::new();
            let mut position = first;
            visit_expr(&path.expr, &mut position, &mut |slot| scope.push(slot))?;
            nodes.push((start, scope, ends));
        }
        if whole {
            whole_scope.extend(path_scope);
        } else if mode == Some(Once::Edges) {
            edges.push(path_scope);
        }
    }
    if whole {
        if searched && !whole_scope.is_empty() {
            return Err(PlannerError::UnsupportedPattern(
                "DIFFERENT EDGES across a path search and other edge patterns is not implemented"
                    .into(),
            ));
        }
        edges.push(whole_scope);
    }

    // Keep the slots that could repeat an edge, and name the anonymous ones among those read.
    let kept: Vec<Vec<&EdgeSlot>> = edges.iter().map(|scope| colliding(scope)).collect();
    let read = nodes.iter().flat_map(|(_, scope, _)| scope);
    let anonymous: BTreeSet<usize> = kept
        .iter()
        .flatten()
        .copied()
        .chain(read)
        .filter(|slot| slot.name.is_none())
        .map(|slot| slot.position)
        .collect();
    let of_edges = kept.iter().filter(|scope| !scope.is_empty());
    let of_edges = of_edges.map(|scope| PlanOp::DistinctEdges {
        edges: scope.iter().map(|slot| slot.read_as()).collect(),
    });
    let of_nodes = nodes
        .iter()
        .map(|(start, scope, ends)| PlanOp::DistinctNodes {
            start: start.clone(),
            edges: scope.iter().map(EdgeSlot::read_as).collect(),
            ends: *ends,
        });
    let scopes = DistinctScopes {
        ops: of_edges.chain(of_nodes).collect(),
    };
    if !anonymous.is_empty() {
        let mut position = 0_usize;
        for path in &mut pattern.paths {
            if !matches!(path.prefix, Some(PathPatternPrefix::Search(_))) {
                name_anonymous(&mut path.expr, &mut position, &anonymous);
            }
        }
    }
    Ok((Cow::Owned(pattern), scopes))
}

/// The name of the node that `expr`, the path at `index`, sets out from. It gets one if it has none.
fn name_start(expr: &mut PathPatternExpr, index: usize) -> Result<Str, PlannerError> {
    if let [term] = terms_mut(expr)
        && let Some(PathFactor {
            primary: PathPrimary::Node(node),
            ..
        }) = term.factors.first_mut()
    {
        let name = node
            .variable
            .get_or_insert_with(|| format!("__anon_dn{index}"));
        return Ok(Str::from(name.as_str()));
    }
    Err(PlannerError::UnsupportedPattern(
        "SIMPLE or ACYCLIC over alternatives is not implemented".into(),
    ))
}

/// The hidden name an anonymous edge gets so the operator can read it.
fn anonymous_name(position: usize) -> String {
    format!("__anon_de{position}")
}

/// What the mode of `path` lets it have but once.
fn once(path: &PathPattern) -> Option<Once> {
    let Some(PathPatternPrefix::Mode { mode, .. }) = path.prefix else {
        return None;
    };
    match mode {
        PathMode::Walk => None,
        PathMode::Trail => Some(Once::Edges),
        PathMode::Simple => Some(Once::Nodes(PathEnds::MayMeet)),
        PathMode::Acyclic => Some(Once::Nodes(PathEnds::Apart)),
    }
}

fn terms(expr: &PathPatternExpr) -> &[PathTerm] {
    match expr {
        PathPatternExpr::Term(term) => std::slice::from_ref(term),
        PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => terms,
    }
}

fn terms_mut(expr: &mut PathPatternExpr) -> &mut [PathTerm] {
    match expr {
        PathPatternExpr::Term(term) => std::slice::from_mut(term),
        PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => terms,
    }
}

fn repeats(factor: &PathFactor) -> Repeats {
    match &factor.quantifier {
        None | Some(PathQuantifier::Optional | PathQuantifier::Fixed(0 | 1)) => Repeats::Once,
        Some(PathQuantifier::Range {
            upper: Some(0 | 1), ..
        }) => Repeats::Once,
        Some(_) => Repeats::Many,
    }
}

/// Calls `found` for each edge pattern of `expr`, numbering them from `position`.
fn visit_expr(
    expr: &PathPatternExpr,
    position: &mut usize,
    found: &mut dyn FnMut(EdgeSlot),
) -> Result<(), PlannerError> {
    for factor in terms(expr).iter().flat_map(|term| &term.factors) {
        let repeats = repeats(factor);
        match &factor.primary {
            PathPrimary::Node(_) => {}
            PathPrimary::Edge(edge) => {
                found(slot(edge, *position, repeats));
                *position = position.saturating_add(1);
            }
            PathPrimary::Parenthesized { expr, .. } => {
                let edge = only_edge(expr).ok_or_else(|| {
                    PlannerError::UnsupportedPattern(
                        "DIFFERENT EDGES or a path mode over a repeated part of a path that is \
                         not one edge is not implemented"
                            .into(),
                    )
                })?;
                found(slot(edge, *position, repeats));
                *position = position.saturating_add(1);
            }
            PathPrimary::Simplified(_) => {
                return Err(PlannerError::UnsupportedPattern(
                    "DIFFERENT EDGES or a path mode over a simplified path pattern is not implemented"
                        .into(),
                ));
            }
        }
    }
    Ok(())
}

/// The edge pattern `edge` at `position`.
fn slot(edge: &EdgePattern, position: usize, repeats: Repeats) -> EdgeSlot {
    EdgeSlot {
        position,
        name: edge.variable.clone(),
        labels: edge.label.as_ref().and_then(label_names),
        repeats,
    }
}

/// The edge that `expr` is, between two nodes.
fn only_edge(expr: &PathPatternExpr) -> Option<&EdgePattern> {
    let PathPatternExpr::Term(term) = expr else {
        return None;
    };
    let [_, between, _] = term.factors.as_slice() else {
        return None;
    };
    match &between.primary {
        PathPrimary::Edge(edge) if between.quantifier.is_none() => Some(edge),
        _ => None,
    }
}

/// Names the anonymous edge patterns whose positions are in `anonymous`, walking as
/// [`visit_expr`] does.
fn name_anonymous(expr: &mut PathPatternExpr, position: &mut usize, anonymous: &BTreeSet<usize>) {
    for factor in terms_mut(expr)
        .iter_mut()
        .flat_map(|term| &mut term.factors)
    {
        match &mut factor.primary {
            PathPrimary::Edge(edge) => {
                if anonymous.contains(position) {
                    edge.variable = Some(anonymous_name(*position));
                }
                *position = position.saturating_add(1);
            }
            PathPrimary::Parenthesized { expr, .. } => name_anonymous(expr, position, anonymous),
            PathPrimary::Node(_) | PathPrimary::Simplified(_) => {}
        }
    }
}

/// The labels a label expression allows, when it is a name or a disjunction of names.
fn label_names(label: &LabelExpr) -> Option<BTreeSet<String>> {
    fn names(label: &LabelExpr, out: &mut BTreeSet<String>) -> bool {
        match label {
            LabelExpr::Name(name) => {
                out.insert(name.clone());
                true
            }
            LabelExpr::Or(left, right) => names(left, out) && names(right, out),
            _ => false,
        }
    }
    let mut out = BTreeSet::new();
    names(label, &mut out).then_some(out)
}

/// The slots that could bind the same edge as another binding of the scope, in pattern order.
fn colliding(scope: &[EdgeSlot]) -> Vec<&EdgeSlot> {
    scope
        .iter()
        .enumerate()
        .filter(|&(index, slot)| {
            slot.repeats == Repeats::Many
                || scope
                    .iter()
                    .enumerate()
                    .any(|(other, peer)| other != index && may_meet(slot, peer))
        })
        .map(|(_, slot)| slot)
        .collect()
}

/// Whether two edge patterns can bind one edge.
fn may_meet(a: &EdgeSlot, b: &EdgeSlot) -> bool {
    match (&a.labels, &b.labels) {
        (Some(a), Some(b)) => !a.is_disjoint(b),
        _ => true,
    }
}
