//! Searches among the paths of a pattern of several parts.
//!
//! `ANY SHORTEST (a)-[:R]->*(b)-[:S]->*(c)` chooses among the whole paths from each `a` to each
//! `c` (ISO/IEC 39075:2024 16.6). Its parts are one operator, as one search finds them.

use std::collections::BTreeSet;

use leaph_gql::ast::{EdgePattern, Expr, NodePattern};

use super::super::super::super::match_plan::{PlanInputs, PlanOutput, PlanVars};
use super::super::super::result::flatten_conjunction;
use super::super::filters::{
    EdgeFilterFusion, HopNames, NodeScanInput, collect_node_inline_predicates,
    emit_bound_node_pattern_checks, emit_hop_filter, emit_scan_for_node, quantifier_to_var_len,
};
use super::PathBuild;
use super::lower::{
    PathElement, PathSearch, node_conditions, plan_edge_expand_labels, quantified_hop_subpath,
};
use crate::anchor::extract_simple_label;
use crate::plan::*;
use crate::planner::PlannerError;
use crate::pushdown::collect_variables_ref;

/// What the planner calls a part that has no name in the pattern begins so.
const UNWRITTEN: &str = "__anon_";

fn unsupported(what: &str) -> PlannerError {
    PlannerError::UnsupportedPattern(what.into())
}

/// `name`, as a search binds it before it is known what reads it.
fn searched(name: &str) -> SearchedName {
    let used = if name.starts_with(UNWRITTEN) {
        NameUse::Unwritten
    } else {
        NameUse::Read
    };
    SearchedName {
        name: name.into(),
        used,
    }
}

/// Whether the path of `elements` is not one hop between two nodes that ask only of each other
/// and of what the rows have.
pub(super) fn is_of_parts(
    elements: &[PathElement],
    path_var: Option<&str>,
) -> Result<bool, PlannerError> {
    let [
        PathElement::Node {
            var: src,
            node: from,
        },
        way,
        PathElement::Node { var: dst, node: to },
    ] = elements
    else {
        return Ok(true);
    };
    let part = part(way, dst, 1)?;
    let is_of_path =
        |name: &str| path_var == Some(name) || part.groups().any(|group| &*group.name == name);
    let mut asked = collect_node_inline_predicates(src, from);
    asked.extend(collect_node_inline_predicates(dst, to));
    Ok(asked.iter().any(|condition| reads(condition, is_of_path)))
}

/// Adds the search `chosen` among the paths of `elements`, which are nodes and what is between
/// each two by turns.
pub(super) fn plan(
    elements: &[PathElement],
    PathSearch { chosen, mode, .. }: PathSearch,
    path_var: Option<&str>,
    inputs: PlanInputs<'_>,
    build: PathBuild<'_>,
) -> Result<(), PlannerError> {
    let PathBuild {
        where_conjuncts,
        vars: PlanVars { bound, optional },
        output: PlanOutput { ops, annotations },
    } = build;
    let [PathElement::Node { var: src, node }, rest @ ..] = elements else {
        return Err(unsupported("a searched path that begins with no node"));
    };
    let hops = rest
        .chunks(2)
        .enumerate()
        .map(|(nth, between)| match between {
            [way, PathElement::Node { var, node }] => {
                let position = nth.saturating_mul(2).saturating_add(1);
                Ok((part(way, var, position)?, node))
            }
            _ => Err(unsupported("a searched path with two parts side by side")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some((dst, last)) = hops
        .last()
        .map(|(part, node)| (part.node.name.clone(), *node))
    else {
        return Err(unsupported("a searched path of one node"));
    };

    let mut asked = Vec::new();
    for (var, node) in [(src.as_str(), node), (&dst, last)] {
        if bound.contains(var) || optional.contains(var) {
            emit_bound_node_pattern_checks(var, node, optional.contains(var), ops);
        } else {
            emit_scan_for_node(
                var,
                &extract_simple_label(&node.label),
                NodeScanInput {
                    node,
                    where_conjuncts,
                },
                inputs.stats,
                inputs.conditional_candidates,
                ops,
                annotations,
            );
            bound.insert(var.to_owned());
        }
        asked.extend(collect_node_inline_predicates(var, node));
    }

    let mut path = Path::between(src, &dst, path_var, hops)?;
    if let Some(name) = path.inner().find(|name| {
        bound.contains(*name) && *name != src && *name != &*dst || optional.contains(*name)
    }) {
        return Err(unsupported(&format!(
            "`{name}`, which is found before, within a path that is searched for is not \
             implemented"
        )));
    }
    let of_ends = path.place(asked)?;
    if !of_ends.is_empty() {
        ops.push(PlanOp::PropertyFilter {
            predicates: of_ends,
            stage: 0,
        });
    }
    let parts = path.parts;
    let names = parts.iter().map(|part| part.node.name.to_string());
    bound.extend(names);
    ops.push(PlanOp::SearchPaths {
        src: src.as_str().into(),
        dst,
        parts,
        path_var: path_var.map(Into::into),
        emit_path_binding: path_var.is_some(),
        mode: chosen,
        path_mode: mode,
    });
    Ok(())
}

/// The part along `way`, which is at `position` in the pattern, to the node `to`.
fn part(way: &PathElement, to: &str, position: usize) -> Result<SearchedPart, PlannerError> {
    let of = |edge: &EdgePattern, name: &str, var_len, hop_filter| {
        let (label, label_expr) = plan_edge_expand_labels(edge);
        SearchedPart {
            edge: searched(name),
            direction: edge.direction,
            label,
            label_expr,
            var_len,
            near_group_var: None,
            far_group_var: None,
            hop_filter,
            node: searched(to),
            node_filter: Vec::new(),
        }
    };
    match way {
        PathElement::Edge {
            var,
            edge,
            quantifier,
        } => {
            let names = HopNames {
                edge: var,
                near: None,
                far: None,
            };
            let var_len = quantifier.as_ref().and_then(quantifier_to_var_len);
            Ok(of(edge, var, var_len, hop_filter(names, edge, Vec::new())))
        }
        PathElement::Sub {
            expr,
            quantifier,
            condition,
        } => {
            let hop = quantified_hop_subpath(expr, quantifier.as_ref(), position)?;
            let names = HopNames {
                edge: &hop.edge_var,
                near: Some(&hop.near_var),
                far: Some(&hop.far_var),
            };
            let condition = condition.iter().flat_map(flatten_conjunction);
            let others = hop.asked.iter().cloned().chain(condition).collect();
            let filter = hop_filter(names, &hop.edge, others);
            Ok(SearchedPart {
                near_group_var: Some(searched(&hop.near_var)),
                far_group_var: Some(searched(&hop.far_var)),
                ..of(&hop.edge, &hop.edge_var, Some(hop.var_len), filter)
            })
        }
        PathElement::Node { .. } => Err(unsupported("a searched path with two nodes side by side")),
    }
}

/// What each hop of a part meets.
fn hop_filter(names: HopNames<'_>, edge: &EdgePattern, others: Vec<Expr>) -> Vec<Expr> {
    let mut asked = Vec::new();
    emit_hop_filter(
        names,
        edge,
        &EdgeFilterFusion::default(),
        others,
        &mut asked,
    );
    let asked = asked.into_iter().flat_map(|op| match op {
        PlanOp::HopFilter { predicates, .. } => predicates,
        _ => Vec::new(),
    });
    asked.collect()
}

/// A path that is searched for, each condition of which is asked at the first node by which all
/// that it reads is known.
struct Path {
    parts: Vec<SearchedPart>,
    /// The first and the last node, which are known before the search.
    ends: [Str; 2],
    /// What is known only after the search.
    late: BTreeSet<Str>,
}

impl Path {
    fn between(
        src: &str,
        dst: &Str,
        path_var: Option<&str>,
        hops: Vec<(SearchedPart, &NodePattern)>,
    ) -> Result<Self, PlannerError> {
        let last = hops.len().saturating_sub(1);
        // The ends are asked before the search.
        let asked = hops.iter().take(last);
        let asked: Vec<_> = asked
            .flat_map(|(part, node)| node_conditions(&part.node.name, node))
            .collect();
        let parts: Vec<_> = hops.into_iter().map(|(part, _)| part).collect();
        let groups = parts.iter().flat_map(SearchedPart::groups);
        let groups = groups.map(|group| group.name.clone());
        let mut path = Self {
            late: groups.chain(path_var.map(Into::into)).collect(),
            ends: [src.into(), dst.clone()],
            parts,
        };
        for (nth, part) in path.parts.iter().enumerate() {
            let own: Vec<_> = part.groups().map(|group| &group.name).collect();
            for expr in &part.hop_filter {
                let is_early = |name: &str| {
                    let is_own = own.iter().any(|own| &***own == name);
                    !is_own && path.is_late(name) || path.known_at(name) >= Some(nth)
                };
                if reads(expr, is_early) {
                    return Err(unsupported(
                        "a condition within a searched path that reads what comes after it is not \
                         implemented",
                    ));
                }
            }
        }
        // What an inner node asks may read the ends alone, and is asked there all the same.
        let of_ends = path.place(asked)?;
        if let Some(first) = path.parts.first_mut() {
            first.node_filter.extend(of_ends);
        }
        Ok(path)
    }

    /// The nodes between the ends.
    fn inner(&self) -> impl Iterator<Item = &str> {
        let last = self.parts.len().saturating_sub(1);
        self.parts.iter().take(last).map(|part| &*part.node.name)
    }

    /// The first of the parts that comes to the inner node `name`.
    fn known_at(&self, name: &str) -> Option<usize> {
        if self.ends.iter().any(|end| &**end == name) {
            return None;
        }
        self.inner().position(|inner| inner == name)
    }

    fn is_late(&self, name: &str) -> bool {
        self.late.iter().any(|late| &**late == name)
    }

    /// Asks each of `conditions` where all that it reads is known. Gives back those that read
    /// none of the inner nodes.
    fn place(&mut self, conditions: Vec<Expr>) -> Result<Vec<Expr>, PlannerError> {
        let mut of_ends = Vec::new();
        for condition in conditions {
            if reads(&condition, |name| self.is_late(name)) {
                return Err(unsupported(
                    "a condition within a searched path that reads its edges or all of it is not \
                     implemented",
                ));
            }
            let mut at = None;
            collect_variables_ref(&condition, &mut |name| at = at.max(self.known_at(name)));
            match at.and_then(|at| self.parts.get_mut(at)) {
                Some(part) => part.node_filter.push(condition),
                None => of_ends.push(condition),
            }
        }
        Ok(of_ends)
    }
}

/// Whether `expr` reads a variable that `is_so`.
fn reads(expr: &Expr, is_so: impl Fn(&str) -> bool) -> bool {
    let mut does = false;
    collect_variables_ref(expr, &mut |name| does |= is_so(name));
    does
}
