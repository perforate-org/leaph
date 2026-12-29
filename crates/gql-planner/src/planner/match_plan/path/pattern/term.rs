use leaph_gql::ast::*;
use std::collections::BTreeSet;

use super::super::super::super::match_plan::{PlanInputs, PlanOutput, PlanVars};
use super::super::super::result::flatten_conjunction;
use super::super::filters::{EdgeFilterFusion, HopNames, emit_hop_filter, quantifier_to_var_len};
use super::PathBuild;
use super::lower::{
    PathElement, PathSearch, first_hop_supports_leading_edge_index,
    hop_aux_binding_for_edge_if_referenced, node_conditions, plan_edge_expand_labels,
    quantified_hop_subpath, var_len_path_var_fields,
};
use crate::anchor::extract_simple_label;
use crate::join_order;
use crate::plan::*;
use crate::planner::PlannerError;

/// Whether `term` is `(a)-[e]->(b)`, its edge quantified or not, or a repeated part between two
/// nodes.
///
/// A shortest-path prefix chooses among the paths of a whole pattern. A plan has one search for
/// each edge, which over several edges would choose the shortest of each part, for every node in
/// between.
fn is_one_hop_between_nodes(term: &PathTerm) -> bool {
    let [from, hop, to] = term.factors.as_slice() else {
        return false;
    };
    let is_node = |factor: &PathFactor| {
        matches!(factor.primary, PathPrimary::Node(_)) && factor.quantifier.is_none()
    };
    is_node(from) && !matches!(hop.primary, PathPrimary::Node(_)) && is_node(to)
}

/// The nodes that a path of a pattern has come to.
struct Reached<'a> {
    /// Those on the row before the path.
    before: [&'a BTreeSet<String>; 2],
    bound: &'a mut BTreeSet<String>,
    optional: &'a BTreeSet<String>,
    on_path: &'a mut BTreeSet<String>,
    /// Those whose pattern was checked, which had them already.
    checked: &'a mut BTreeSet<String>,
}

impl Reached<'_> {
    /// Has the row bind `var`, the end of a path that a search is for, as `node` says.
    fn bind_end(
        &mut self,
        var: &str,
        node: &NodePattern,
        where_conjuncts: &[Expr],
        inputs: PlanInputs<'_>,
        output: PlanOutput<'_>,
    ) {
        let sets = [&*self.bound, self.optional];
        let is_known = self.before.iter().chain(&sets).any(|set| set.contains(var));
        if !is_known {
            super::super::filters::emit_scan_for_node(
                var,
                &extract_simple_label(&node.label),
                super::super::filters::NodeScanInput {
                    node,
                    where_conjuncts,
                },
                inputs.stats,
                inputs.conditional_candidates,
                output.ops,
                output.annotations,
            );
            self.bound.insert(var.to_owned());
            self.on_path.insert(var.to_owned());
        } else if self.checked.insert(var.to_owned()) {
            super::super::filters::emit_bound_node_pattern_checks(
                var,
                node,
                self.optional.contains(var),
                output.ops,
            );
        }
    }
}

pub(super) fn plan_path_term(
    term: &PathTerm,
    search: Option<PathSearch>,
    shortest_path_cost: ShortestPathCost,
    path_var: Option<&str>,
    inputs: PlanInputs<'_>,
    build: PathBuild<'_>,
) -> Result<(), PlannerError> {
    let PlanInputs {
        stats,
        conditional_candidates,
        referenced_vars,
        ..
    } = inputs;
    let PathBuild {
        where_conjuncts,
        vars,
        output,
    } = build;
    let PlanOutput { ops, annotations } = output;
    let term = super::lower::normalize_path_term(term)?;
    if search.is_some() && !is_one_hop_between_nodes(&term) {
        return Err(PlannerError::UnsupportedPattern(
            "a shortest-path prefix on a pattern of several edges or parts is not \
             implemented"
                .into(),
        ));
    }
    // Compute join ordering and detect cyclic patterns.
    let hops = join_order::extract_hops(&term);
    if hops.len() > 1 {
        let order = join_order::greedy_join_order(&hops, stats);
        if order != (0..hops.len()).collect::<Vec<_>>() {
            annotations.optimizer.join_order = Some(order);
        }
    }
    if !hops.is_empty() {
        // Determine the first node variable for cycle detection.
        let first_node_var = term
            .factors
            .iter()
            .find_map(|f| match &f.primary {
                PathPrimary::Node(n) => n.variable.clone(),
                _ => None,
            })
            .unwrap_or_default();
        let cycles = join_order::detect_cyclic_patterns(&hops, &first_node_var);
        if !cycles.is_empty() {
            annotations.optimizer.cyclic_patterns = Some(cycles);
        }
    }

    // Pre-extract node/edge elements with their variables for lookahead.
    // A GQL path term alternates: Node, Edge, Node, Edge, Node, ...
    // We collect all elements first so edges can resolve their dst node.
    let elements: Vec<PathElement> = term
        .factors
        .iter()
        .enumerate()
        .map(|(i, factor)| match &factor.primary {
            PathPrimary::Node(node) => {
                let var = node
                    .variable
                    .clone()
                    .unwrap_or_else(|| unnamed_node(i, &vars));
                PathElement::Node {
                    var,
                    node: node.clone(),
                }
            }
            PathPrimary::Edge(edge) => {
                let var = edge
                    .variable
                    .clone()
                    .unwrap_or_else(|| format!("__anon_e{i}"));
                PathElement::Edge {
                    var,
                    edge: edge.clone(),
                    quantifier: factor.quantifier.clone(),
                }
            }
            PathPrimary::Parenthesized {
                expr, where_clause, ..
            } => PathElement::Sub {
                expr: expr.as_ref().clone(),
                quantifier: factor.quantifier.clone(),
                condition: where_clause.as_deref().cloned(),
            },
            PathPrimary::Simplified(_) => {
                unreachable!("normalize_path_term should remove simplified primaries")
            }
        })
        .collect();

    let PlanVars {
        bound: bound_node_vars,
        optional: optional_node_vars,
    } = vars;
    let leading_first_hop_eligible = first_hop_supports_leading_edge_index(
        &elements,
        where_conjuncts.as_slice(),
        stats,
        conditional_candidates,
        annotations,
        search.map(|search| search.chosen),
    );

    let entry_bound_node_vars = bound_node_vars.clone();
    let entry_optional_node_vars = optional_node_vars.clone();

    let mut prev_node_var: Option<String> = None;
    let mut pending_deferred_first_scan: Option<(String, Option<String>, NodePattern)> = None;
    // Track nodes whose inline filters were fused into ExpandFilter.
    let mut fused_nodes: BTreeSet<String> = BTreeSet::new();
    let mut enforced_reuse_nodes: BTreeSet<String> = BTreeSet::new();
    let mut seen_path_node_vars: BTreeSet<String> = BTreeSet::new();
    let mut path_bound_node_vars: BTreeSet<String> = BTreeSet::new();

    for (idx, elem) in elements.iter().enumerate() {
        match elem {
            PathElement::Node { var, node } => {
                let label = extract_simple_label(&node.label);

                let reuse_from_prior_match =
                    entry_bound_node_vars.contains(var) || entry_optional_node_vars.contains(var);
                let reuse_within_path = seen_path_node_vars.contains(var);
                seen_path_node_vars.insert(var.clone());

                if reuse_from_prior_match || reuse_within_path {
                    if !enforced_reuse_nodes.contains(var) {
                        super::super::filters::emit_bound_node_pattern_checks(
                            var,
                            node,
                            optional_node_vars.contains(var),
                            ops,
                        );
                        enforced_reuse_nodes.insert(var.clone());
                    }
                } else if prev_node_var.is_none() && !path_bound_node_vars.contains(var) {
                    if leading_first_hop_eligible {
                        pending_deferred_first_scan =
                            Some((var.clone(), label.clone(), node.clone()));
                    } else {
                        super::super::filters::emit_scan_for_node(
                            var,
                            &label,
                            super::super::filters::NodeScanInput {
                                node,
                                where_conjuncts: where_conjuncts.as_slice(),
                            },
                            stats,
                            conditional_candidates,
                            ops,
                            annotations,
                        );
                        bound_node_vars.insert(var.clone());
                        path_bound_node_vars.insert(var.clone());
                    }
                }

                if !fused_nodes.contains(var) {
                    let defer_near = leading_first_hop_eligible
                        && idx == 0
                        && pending_deferred_first_scan.is_some();
                    if !defer_near {
                        super::super::filters::emit_node_inline_filters(var, node, ops);
                    }
                }

                prev_node_var = Some(var.clone());
            }
            PathElement::Edge {
                var: edge_var,
                edge,
                quantifier,
            } => {
                let (label_str, label_expr) = plan_edge_expand_labels(edge);

                if let Some(src_var) = &prev_node_var {
                    // Lookahead: find the next node and its variable.
                    let (dst_var, dst_node) = elements[idx + 1..]
                        .iter()
                        .find_map(|e| match e {
                            PathElement::Node { var, node } => Some((var.clone(), Some(node))),
                            _ => None,
                        })
                        .unwrap_or_else(|| (format!("__anon_dst_{idx}"), None));

                    let var_len = quantifier.as_ref().and_then(quantifier_to_var_len);

                    // FilterIntoPattern: collect dst node's inline filters for fusion.
                    // Include the destination label so the check is evaluated before any
                    // property projection drops the vertex binding, and so the Router can
                    // prove the searched label for ADR 0034 non-leading SEARCH WHERE.
                    let mut dst_filters = dst_node
                        .map(|n| super::super::filters::collect_node_inline_predicates(&dst_var, n))
                        .unwrap_or_default();
                    if let Some(dst_node) = dst_node.as_ref()
                        && let Some(label) = &dst_node.label
                    {
                        dst_filters.insert(
                            0,
                            Expr::new(ExprKind::IsLabeled {
                                expr: Box::new(Expr::var(&dst_var)),
                                label: label.clone(),
                                negated: false,
                            }),
                        );
                    }

                    let src_str: Str = src_var.as_str().into();
                    let edge_str: Str = edge_var.as_str().into();
                    let dst_str: Str = dst_var.as_str().into();

                    let try_leading = idx == 1
                        && search.is_none()
                        && pending_deferred_first_scan
                            .as_ref()
                            .is_some_and(|p| p.0 == *src_var);
                    let mut wc_clone = where_conjuncts.clone();
                    let fusion_on_clone = super::super::filters::plan_edge_filter_fusion(
                        edge_var,
                        edge,
                        stats,
                        false,
                        &mut wc_clone,
                    );
                    // Equality fuses first; a one-sided indexed range bound is the fallback,
                    // then a non-negated STARTS WITH lowers into a TEXT prefix interval.
                    let leading_scan_bound = fusion_on_clone
                        .indexed_equality
                        .as_ref()
                        .map(|(prop, value)| (prop.clone(), value.clone(), CmpOp::Eq))
                        .or_else(|| {
                            fusion_on_clone
                                .indexed_range
                                .as_ref()
                                .map(|(prop, value, cmp)| (prop.clone(), value.clone(), *cmp))
                        })
                        .or_else(|| {
                            fusion_on_clone
                                .indexed_prefix
                                .as_ref()
                                .map(|(prop, pattern)| {
                                    (
                                        prop.clone(),
                                        ScanValue::TextPrefix(Box::new(pattern.clone())),
                                        CmpOp::Eq,
                                    )
                                })
                        });
                    let use_leading = try_leading
                        && leading_scan_bound.is_some()
                        && var_len.is_none()
                        && label_expr.is_none();

                    if use_leading {
                        *where_conjuncts = wc_clone;
                        let (_, _, near_node) = pending_deferred_first_scan.take().unwrap();
                        let (prop, scan_val, scan_cmp) = leading_scan_bound.unwrap();
                        ops.push(PlanOp::EdgeIndexScan {
                            variable: edge_str.clone(),
                            property: prop.clone(),
                            value: scan_val.clone(),
                            cmp: scan_cmp,
                            property_projection: None,
                        });
                        ops.push(PlanOp::EdgeBindEndpoints {
                            edge: edge_str.clone(),
                            near: src_str.clone(),
                            far: dst_str.clone(),
                            direction: edge.direction,
                            label: label_str.clone(),
                            near_property_projection: None,
                            far_property_projection: None,
                            hop_aux_binding: hop_aux_binding_for_edge_if_referenced(
                                edge_var,
                                referenced_vars,
                            ),
                        });
                        super::super::filters::emit_edge_inline_filters(
                            edge_var,
                            edge,
                            &fusion_on_clone,
                            ops,
                        );
                        bound_node_vars.insert(src_var.clone());
                        bound_node_vars.insert(dst_var.clone());
                        path_bound_node_vars.insert(src_var.clone());
                        path_bound_node_vars.insert(dst_var.clone());
                        if !dst_filters.is_empty() {
                            ops.push(PlanOp::PropertyFilter {
                                predicates: dst_filters,
                                stage: 0,
                            });
                            fused_nodes.insert(dst_var.clone());
                        }
                        super::super::filters::emit_node_inline_filters(src_var, &near_node, ops);
                        if let Some(label) = &near_node.label {
                            ops.push(PlanOp::PropertyFilter {
                                predicates: vec![Expr::new(ExprKind::IsLabeled {
                                    expr: Box::new(Expr::var(src_var)),
                                    label: label.clone(),
                                    negated: false,
                                })],
                                stage: 0,
                            });
                        }
                    } else {
                        if let Some((v, lbl, n)) = pending_deferred_first_scan.take() {
                            super::super::filters::emit_scan_for_node(
                                &v,
                                &lbl,
                                super::super::filters::NodeScanInput {
                                    node: &n,
                                    where_conjuncts: where_conjuncts.as_slice(),
                                },
                                stats,
                                conditional_candidates,
                                ops,
                                annotations,
                            );
                            bound_node_vars.insert(v.clone());
                            path_bound_node_vars.insert(v);
                        }

                        let edge_fusion = if search.is_some() {
                            EdgeFilterFusion::default()
                        } else {
                            super::super::filters::plan_edge_filter_fusion(
                                edge_var,
                                edge,
                                stats,
                                label_str.is_some() || label_expr.is_some(),
                                where_conjuncts,
                            )
                        };
                        // What is asked of the edge is asked of each of them.
                        let is_searched = search.is_some() || var_len.is_some();
                        let indexed_edge_equality = edge_fusion.indexed_equality.clone();
                        let edge_inline_property_predicate =
                            edge_fusion.edge_inline_property_predicate.clone();
                        let edge_inline_vector_predicate =
                            edge_fusion.edge_inline_vector_predicate.clone();

                        if let Some(PathSearch { chosen, mode }) = search {
                            if let Some(dst_node) = dst_node.as_ref() {
                                Reached {
                                    before: [&entry_bound_node_vars, &entry_optional_node_vars],
                                    bound: bound_node_vars,
                                    optional: optional_node_vars,
                                    on_path: &mut path_bound_node_vars,
                                    checked: &mut enforced_reuse_nodes,
                                }
                                .bind_end(
                                    &dst_var,
                                    dst_node,
                                    where_conjuncts,
                                    inputs,
                                    PlanOutput { ops, annotations },
                                );
                            }
                            ops.push(PlanOp::ShortestPath {
                                src: src_str,
                                dst: dst_str.clone(),
                                edge: edge_str,
                                path_var: path_var.map(Into::into),
                                emit_edge_binding: true,
                                emit_path_binding: true,
                                mode: chosen,
                                direction: edge.direction,
                                label: label_str.clone(),
                                label_expr,
                                var_len,
                                cost: shortest_path_cost.clone(),
                                path_mode: mode,
                                near_group_var: None,
                                far_group_var: None,
                            });
                            if !dst_filters.is_empty() {
                                ops.push(PlanOp::PropertyFilter {
                                    predicates: dst_filters,
                                    stage: 0,
                                });
                            }
                        } else if !dst_filters.is_empty() {
                            let (path_var_binding, emit_path_binding) =
                                var_len_path_var_fields(path_var, var_len.as_ref());
                            ops.push(PlanOp::ExpandFilter {
                                ordered_by: None,
                                src: src_str,
                                edge: edge_str,
                                dst: dst_str.clone(),
                                direction: edge.direction,
                                label: label_str,
                                label_expr,
                                var_len,
                                indexed_edge_equality,
                                edge_inline_property_predicate,
                                edge_inline_vector_predicate,
                                dst_filter: dst_filters,
                                edge_property_projection: None,
                                dst_property_projection: None,
                                hop_aux_binding: hop_aux_binding_for_edge_if_referenced(
                                    edge_var,
                                    referenced_vars,
                                ),
                                emit_edge_binding: true,
                                near_group_var: None,
                                far_group_var: None,
                                path_var: path_var_binding,
                                emit_path_binding,
                            });
                            bound_node_vars.insert(dst_var.clone());
                            path_bound_node_vars.insert(dst_var.clone());
                            fused_nodes.insert(dst_var.clone());
                        } else {
                            let (path_var_binding, emit_path_binding) =
                                var_len_path_var_fields(path_var, var_len.as_ref());
                            ops.push(PlanOp::Expand {
                                src: src_str,
                                edge: edge_str,
                                dst: dst_str,
                                direction: edge.direction,
                                label: label_str,
                                label_expr,
                                var_len,
                                indexed_edge_equality,
                                edge_inline_property_predicate,
                                edge_inline_vector_predicate,
                                edge_property_projection: None,
                                dst_property_projection: None,
                                hop_aux_binding: hop_aux_binding_for_edge_if_referenced(
                                    edge_var,
                                    referenced_vars,
                                ),
                                emit_edge_binding: true,
                                near_group_var: None,
                                far_group_var: None,
                                path_var: path_var_binding,
                                emit_path_binding,
                                ordered_by: None,
                            });
                            bound_node_vars.insert(dst_var.clone());
                            path_bound_node_vars.insert(dst_var.clone());
                        }

                        if is_searched {
                            let hops = HopNames {
                                edge: edge_var,
                                near: None,
                                far: None,
                            };
                            let others = Vec::new();
                            emit_hop_filter(hops, edge, &edge_fusion, others, ops);
                        } else {
                            super::super::filters::emit_edge_inline_filters(
                                edge_var,
                                edge,
                                &edge_fusion,
                                ops,
                            );
                        }
                    }
                }
                prev_node_var = None;
            }
            PathElement::Sub {
                expr,
                quantifier,
                condition,
            } => {
                let hop = quantified_hop_subpath(expr, quantifier.as_ref(), idx)?;
                let Some(src_var) = prev_node_var.clone() else {
                    return Err(PlannerError::UnsupportedPattern(
                        "quantified subpath requires a preceding node".into(),
                    ));
                };
                let (dst_var, dst_node) = elements[idx + 1..]
                    .iter()
                    .find_map(|e| match e {
                        PathElement::Node { var, node } => Some((var.clone(), Some(node))),
                        _ => None,
                    })
                    .unwrap_or_else(|| (format!("__anon_dst_{idx}"), None));

                let (label_str, label_expr) = plan_edge_expand_labels(&hop.edge);
                let dst_filters = dst_node
                    .map(|n| node_conditions(&dst_var, n))
                    .unwrap_or_default();

                let src_str: Str = src_var.as_str().into();
                let edge_str: Str = hop.edge_var.as_str().into();
                let dst_str: Str = dst_var.as_str().into();
                let near_group_var: Str = hop.near_var.as_str().into();
                let far_group_var: Str = hop.far_var.as_str().into();

                let edge_fusion = if search.is_some() {
                    EdgeFilterFusion::default()
                } else {
                    super::super::filters::plan_edge_filter_fusion(
                        &hop.edge_var,
                        &hop.edge,
                        stats,
                        label_str.is_some() || label_expr.is_some(),
                        where_conjuncts,
                    )
                };
                let indexed_edge_equality = edge_fusion.indexed_equality.clone();
                let edge_inline_property_predicate =
                    edge_fusion.edge_inline_property_predicate.clone();
                let edge_inline_vector_predicate = edge_fusion.edge_inline_vector_predicate.clone();
                let hop_var_len = Some(&hop.var_len);
                let (path_var_binding, emit_path_binding) =
                    var_len_path_var_fields(path_var, hop_var_len);

                if let Some(PathSearch { chosen, mode }) = search {
                    if let Some(dst_node) = dst_node {
                        Reached {
                            before: [&entry_bound_node_vars, &entry_optional_node_vars],
                            bound: bound_node_vars,
                            optional: optional_node_vars,
                            on_path: &mut path_bound_node_vars,
                            checked: &mut enforced_reuse_nodes,
                        }
                        .bind_end(
                            &dst_var,
                            dst_node,
                            where_conjuncts,
                            inputs,
                            PlanOutput { ops, annotations },
                        );
                    }
                    ops.push(PlanOp::ShortestPath {
                        src: src_str,
                        dst: dst_str,
                        edge: edge_str,
                        path_var: path_var.map(Into::into),
                        emit_edge_binding: true,
                        emit_path_binding: true,
                        mode: chosen,
                        direction: hop.edge.direction,
                        label: label_str,
                        label_expr,
                        var_len: Some(hop.var_len),
                        cost: shortest_path_cost.clone(),
                        path_mode: mode,
                        near_group_var: Some(near_group_var),
                        far_group_var: Some(far_group_var),
                    });
                    if !dst_filters.is_empty() {
                        ops.push(PlanOp::PropertyFilter {
                            predicates: dst_filters,
                            stage: 0,
                        });
                    }
                } else if dst_filters.is_empty() {
                    ops.push(PlanOp::Expand {
                        src: src_str,
                        edge: edge_str,
                        dst: dst_str.clone(),
                        direction: hop.edge.direction,
                        label: label_str,
                        label_expr,
                        var_len: Some(hop.var_len),
                        indexed_edge_equality,
                        edge_inline_property_predicate,
                        edge_inline_vector_predicate,
                        edge_property_projection: None,
                        dst_property_projection: None,
                        hop_aux_binding: hop_aux_binding_for_edge_if_referenced(
                            &hop.edge_var,
                            referenced_vars,
                        ),
                        emit_edge_binding: true,
                        near_group_var: Some(near_group_var),
                        far_group_var: Some(far_group_var),
                        path_var: path_var_binding,
                        emit_path_binding,
                        ordered_by: None,
                    });
                } else {
                    ops.push(PlanOp::ExpandFilter {
                        ordered_by: None,
                        src: src_str,
                        edge: edge_str,
                        dst: dst_str.clone(),
                        direction: hop.edge.direction,
                        label: label_str,
                        label_expr,
                        var_len: Some(hop.var_len),
                        indexed_edge_equality,
                        edge_inline_property_predicate,
                        edge_inline_vector_predicate,
                        dst_filter: dst_filters,
                        edge_property_projection: None,
                        dst_property_projection: None,
                        hop_aux_binding: hop_aux_binding_for_edge_if_referenced(
                            &hop.edge_var,
                            referenced_vars,
                        ),
                        emit_edge_binding: true,
                        near_group_var: Some(near_group_var),
                        far_group_var: Some(far_group_var),
                        path_var: path_var_binding.clone(),
                        emit_path_binding,
                    });
                    fused_nodes.insert(dst_var.clone());
                }
                bound_node_vars.insert(dst_var.clone());
                path_bound_node_vars.insert(dst_var.clone());
                let mut others = hop.asked;
                others.extend(condition.iter().flat_map(flatten_conjunction));
                let hops = HopNames {
                    edge: &hop.edge_var,
                    near: Some(&hop.near_var),
                    far: Some(&hop.far_var),
                };
                emit_hop_filter(hops, &hop.edge, &edge_fusion, others, ops);
                prev_node_var = Some(dst_var);
            }
        }
    }
    Ok(())
}

/// What the anonymous node at `position` goes by: a name that no node on the row has yet, as two
/// anonymous nodes are never one variable, neither within one `MATCH` nor in two.
fn unnamed_node(position: usize, vars: &PlanVars<'_>) -> String {
    let is_taken = |name: &String| vars.bound.contains(name) || vars.optional.contains(name);
    let name = format!("__anon_n{position}");
    let mut fresh = name.clone();
    let mut nth = 1_usize;
    while is_taken(&fresh) {
        fresh = format!("{name}_{nth}");
        nth = nth.saturating_add(1);
    }
    fresh
}
