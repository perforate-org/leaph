//! Edge-disjointness: `DIFFERENT EDGES` (ISO/IEC 39075:2024 4.11.9) and the `TRAIL` path mode.
//!
//! A match in `DIFFERENT EDGES` mode never binds one edge twice, and a `TRAIL` path never walks one
//! edge twice. Both lower to one [`PlanOp::DistinctEdges`] over the edges that could repeat, after
//! the paths that bind them. Anonymous edges in such a scope get a hidden name (`__anon_de<n>`) so
//! the operator can read them; edges whose label sets cannot meet are left out, and no operator is
//! emitted when no two bindings can be the same edge.

use std::borrow::Cow;
use std::collections::BTreeSet;

use leaph_gql::ast::{
    GraphPattern, MatchMode, PathFactor, PathMode, PathPattern, PathPatternExpr, PathPatternPrefix,
    PathPrimary, PathQuantifier, PathTerm,
};
use leaph_gql::types::LabelExpr;

use super::super::super::PlannerError;
use crate::plan::{PlanOp, Str};

/// The edge bindings each disjointness scope covers.
#[derive(Debug, Default)]
pub(super) struct DistinctScopes {
    scopes: Vec<Vec<Str>>,
}

impl DistinctScopes {
    /// The operators the scopes need.
    pub(super) fn ops(&self) -> Vec<PlanOp> {
        self.scopes
            .iter()
            .map(|edges| PlanOp::DistinctEdges {
                edges: edges.clone(),
            })
            .collect()
    }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repeats {
    Once,
    Many,
}

/// Prepares `pattern` for disjointness: takes the `TRAIL` mode off the paths (the operator
/// implements it), names the anonymous edges the operator reads, and returns the scopes.
pub(super) fn prepare(
    pattern: Cow<'_, GraphPattern>,
) -> Result<(Cow<'_, GraphPattern>, DistinctScopes), PlannerError> {
    let whole = matches!(pattern.match_mode, Some(MatchMode::DifferentEdges { .. }));
    let trail = pattern.paths.iter().any(is_trail);
    if !whole && !trail {
        return Ok((pattern, DistinctScopes::default()));
    }
    let mut pattern = pattern.into_owned();
    let mut position = 0_usize;
    let mut slot_scopes: Vec<Vec<EdgeSlot>> = Vec::new();
    let mut whole_scope = Vec::new();
    let mut searched = false;
    for path in &mut pattern.paths {
        // A shortest-path search never walks one edge twice, so its edges need no check of their
        // own; checking them against the other paths' is not implemented.
        if matches!(path.prefix, Some(PathPatternPrefix::Search(_))) {
            searched = true;
            continue;
        }
        let path_trail = is_trail(path);
        if path_trail {
            path.prefix = None;
        }
        let mut path_scope = Vec::new();
        visit_expr(&path.expr, &mut position, &mut |slot| path_scope.push(slot))?;
        if whole {
            whole_scope.extend(path_scope);
        } else if path_trail {
            slot_scopes.push(path_scope);
        }
    }
    if whole {
        if searched && !whole_scope.is_empty() {
            return Err(PlannerError::UnsupportedPattern(
                "DIFFERENT EDGES across a path search and other edge patterns is not implemented"
                    .into(),
            ));
        }
        slot_scopes.push(whole_scope);
    }

    // Keep the slots that could repeat an edge, and name the anonymous ones among them.
    let kept: Vec<Vec<&EdgeSlot>> = slot_scopes.iter().map(|scope| colliding(scope)).collect();
    let anonymous: BTreeSet<usize> = kept
        .iter()
        .flatten()
        .filter(|slot| slot.name.is_none())
        .map(|slot| slot.position)
        .collect();
    let scopes = DistinctScopes {
        scopes: kept
            .iter()
            .filter(|scope| !scope.is_empty())
            .map(|scope| {
                scope
                    .iter()
                    .map(|slot| {
                        Str::from(
                            slot.name
                                .clone()
                                .unwrap_or_else(|| anonymous_name(slot.position))
                                .as_str(),
                        )
                    })
                    .collect()
            })
            .collect(),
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

/// The hidden name an anonymous edge gets so the operator can read it.
fn anonymous_name(position: usize) -> String {
    format!("__anon_de{position}")
}

fn is_trail(path: &PathPattern) -> bool {
    matches!(
        path.prefix,
        Some(PathPatternPrefix::Mode {
            mode: PathMode::Trail,
            path_keyword: None,
        })
    )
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
                found(EdgeSlot {
                    position: *position,
                    name: edge.variable.clone(),
                    labels: edge.label.as_ref().and_then(label_names),
                    repeats,
                });
                *position = position.saturating_add(1);
            }
            PathPrimary::Parenthesized { expr, .. } if repeats == Repeats::Once => {
                visit_expr(expr, position, found)?;
            }
            PathPrimary::Parenthesized { .. } => {
                return Err(PlannerError::UnsupportedPattern(
                    "DIFFERENT EDGES or TRAIL over a quantified parenthesized path is not implemented"
                        .into(),
                ));
            }
            PathPrimary::Simplified(_) => {
                return Err(PlannerError::UnsupportedPattern(
                    "DIFFERENT EDGES or TRAIL over a simplified path pattern is not implemented"
                        .into(),
                ));
            }
        }
    }
    Ok(())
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
