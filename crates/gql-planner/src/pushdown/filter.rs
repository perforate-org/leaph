use rapidhash::{RapidHashMap, RapidHashSet};

use crate::plan::{PlanAnnotations, PlanOp, SearchedPart};

use super::vars::collect_variables_ref;

/// Moves each `PropertyFilter` to just after the op that binds the last variable it reads,
/// but never above a `Materialize` boundary, a `Window` or a `Search`, and records the target stages in
/// `annotations.optimizer.filter_pushdown_stages`.
pub fn apply_filter_pushdown(ops: &mut Vec<PlanOp>, annotations: &mut PlanAnnotations) {
    // Build variable availability by position: which variables are produced
    // by ops[0..=i].
    let produced = ProducedVars::of(ops);

    // Collect PropertyFilter indices and check if they can be moved earlier.
    let mut moves: Vec<(usize, usize)> = Vec::new(); // (from, to)

    for (idx, op) in ops.iter().enumerate() {
        if let PlanOp::PropertyFilter { predicates, .. } = op {
            // Collect all variables referenced by all predicates (zero-copy).
            let mut referenced = RapidHashSet::default();
            for pred in predicates {
                collect_variables_ref(pred, &mut |v| {
                    referenced.insert(v.to_string());
                });
            }

            // Find the earliest position where all referenced vars are available.
            let earliest = produced.earliest(&referenced).unwrap_or(idx);

            // +1 because we want to place after the op that produces the last var.
            let mut target = earliest + 1;

            // Don't push past a Materialize barrier, nor past a Window, whose values are made of
            // the rows that the filter leaves out too, nor past a Search, whose nearest are of them.
            let last_barrier = ops[..idx].iter().rposition(|op| {
                matches!(
                    op,
                    PlanOp::Materialize { .. } | PlanOp::Window { .. } | PlanOp::Search { .. }
                )
            });
            if let Some(barrier) = last_barrier {
                target = target.max(barrier + 1);
            }

            if target < idx {
                moves.push((idx, target));
            }
        }
    }

    if moves.is_empty() {
        return;
    }

    // Rebuild in one pass against original positions. Applying `(from, to)` pairs
    // sequentially shifts every later index, so a second move can drag an unrelated
    // filter across its producer op (filters have been observed landing before the
    // `EdgeBindEndpoints` that binds their variable). Anchors (`to - 1`) are scan /
    // bind ops, which are never moved themselves, so queueing each move after its
    // anchor keeps every target stable.
    let mut taken = vec![false; ops.len()];
    for (from, _) in &moves {
        taken[*from] = true;
    }
    let mut queues: Vec<Vec<(usize, PlanOp)>> = vec![Vec::new(); ops.len()];
    for (from, to) in &moves {
        queues[*to - 1].push((*from, ops[*from].clone()));
    }
    let mut out = Vec::with_capacity(ops.len());
    for i in 0..ops.len() {
        if !taken[i] {
            out.push(ops[i].clone());
        }
        let mut slot = std::mem::take(&mut queues[i]);
        slot.sort_by_key(|(from, _)| *from);
        out.extend(slot.into_iter().map(|(_, op)| op));
    }
    *ops = out;

    annotations.optimizer.filter_pushdown_stages = moves.iter().map(|(_, to)| *to).collect();
}

/// Adds the variables `op` binds to `current`, the ones bound before it.
pub(crate) fn add_produced_vars(op: &PlanOp, current: &mut RapidHashSet<String>) {
    match op {
        PlanOp::NodeScan { variable, .. } | PlanOp::IndexScan { variable, .. } => {
            current.insert(variable.to_string());
        }
        PlanOp::EdgeIndexScan { variable, .. } => {
            current.insert(variable.to_string());
        }
        PlanOp::ConditionalIndexScan {
            fallback_variable, ..
        } => {
            current.insert(fallback_variable.to_string());
        }
        PlanOp::IndexIntersection { variable, .. } | PlanOp::IndexUnion { variable, .. } => {
            current.insert(variable.to_string());
        }
        PlanOp::Expand {
            src,
            edge,
            dst,
            hop_aux_binding,
            ..
        }
        | PlanOp::ExpandFilter {
            src,
            edge,
            dst,
            hop_aux_binding,
            ..
        } => {
            current.insert(src.to_string());
            current.insert(edge.to_string());
            current.insert(dst.to_string());
            if let Some(h) = hop_aux_binding {
                current.insert(h.to_string());
            }
        }
        PlanOp::EdgeBindEndpoints {
            edge,
            near,
            far,
            hop_aux_binding,
            ..
        } => {
            current.insert(edge.to_string());
            current.insert(near.to_string());
            current.insert(far.to_string());
            if let Some(h) = hop_aux_binding {
                current.insert(h.to_string());
            }
        }
        PlanOp::ShortestPath {
            src,
            dst,
            edge,
            path_var,
            near_group_var,
            far_group_var,
            ..
        } => {
            current.insert(src.to_string());
            current.insert(dst.to_string());
            current.insert(edge.to_string());
            let others = path_var.iter().chain(near_group_var).chain(far_group_var);
            current.extend(others.map(ToString::to_string));
        }
        PlanOp::SearchPaths {
            src,
            dst,
            parts,
            path_var,
            ..
        } => {
            let names = parts.iter().flat_map(SearchedPart::names);
            let names = names.map(|name| &name.name);
            let names = names.chain([src, dst]).chain(path_var);
            current.extend(names.map(ToString::to_string));
        }
        PlanOp::Let { bindings } => {
            for b in bindings {
                current.insert(b.variable.clone());
            }
        }
        PlanOp::For {
            variable,
            ordinality,
            ..
        } => {
            current.insert(variable.to_string());
            if let Some(ord) = ordinality {
                current.insert(ord.to_string());
            }
        }
        PlanOp::Search {
            provider, output, ..
        } => {
            if let Some(expand) = provider.expand() {
                current.insert(expand.binding.to_string());
            }
            current.insert(output.alias.to_string());
        }
        PlanOp::InsertVertex {
            variable: Some(v), ..
        }
        | PlanOp::InsertEdge {
            variable: Some(v), ..
        } => {
            current.insert(v.to_string());
        }
        PlanOp::CallProcedure {
            yield_columns: Some(cols),
            ..
        } => {
            for col in cols {
                current.insert(col.alias.as_deref().unwrap_or(&col.name).to_string());
            }
        }
        PlanOp::InlineProcedureCall { scope, .. } => {
            if let Some(vars) = scope.explicit_vars() {
                for v in vars {
                    current.insert(v.to_string());
                }
            }
        }
        PlanOp::Window { window, .. } => {
            current.extend(window.items.iter().map(|item| item.variable.clone()));
        }
        PlanOp::Aside { variable, .. } => {
            current.insert(variable.to_string());
        }
        PlanOp::Fixpoint { first, .. } => {
            let columns = first.output.columns.iter();
            current.extend(columns.map(|column| column.name.to_string()));
        }
        PlanOp::UseGraph {
            sub_plan: Some(sub_ops),
            ..
        } => {
            current.extend(ProducedVars::of(sub_ops).into_last());
        }
        PlanOp::HashJoin { left, right, .. } | PlanOp::CartesianProduct { left, right } => {
            current.extend(ProducedVars::of(left).into_last());
            current.extend(ProducedVars::of(right).into_last());
        }
        PlanOp::WorstCaseOptimalJoin { variables, edges } => {
            for v in variables {
                current.insert(v.to_string());
            }
            for e in edges {
                current.insert(e.variable.to_string());
                if let Some(h) = &e.hop_aux_binding {
                    current.insert(h.to_string());
                }
            }
        }
        PlanOp::Materialize { columns, .. } => {
            current.clear();
            for col in columns {
                if let Some(alias) = &col.alias {
                    current.insert(alias.to_string());
                } else {
                    collect_variables_ref(&col.expr, &mut |v| {
                        current.insert(v.to_string());
                    });
                }
            }
        }
        _ => {}
    }
}

/// Where each variable of a plan becomes available, in space linear in the plan.
struct ProducedVars {
    /// The stretches that a `Materialize` begins, and the one before the first. A variable stays
    /// available up to the end of its stretch.
    stretches: Vec<Stretch>,
}

/// Ops between two `Materialize`, the first of which is one unless the plan begins here.
#[derive(Default)]
struct Stretch {
    /// The position of the first op.
    start: usize,
    /// The position of the op that first binds each variable.
    bound_at: RapidHashMap<String, usize>,
}

impl ProducedVars {
    fn of(ops: &[PlanOp]) -> Self {
        let mut stretches = Vec::new();
        let mut stretch = Stretch::default();
        for (position, op) in ops.iter().enumerate() {
            if position > 0 && matches!(op, PlanOp::Materialize { .. }) {
                let next = Stretch {
                    start: position,
                    ..Stretch::default()
                };
                stretches.push(std::mem::replace(&mut stretch, next));
            }
            let mut bound = RapidHashSet::default();
            add_produced_vars(op, &mut bound);
            for variable in bound {
                stretch.bound_at.entry(variable).or_insert(position);
            }
        }
        if !ops.is_empty() {
            stretches.push(stretch);
        }
        Self { stretches }
    }

    /// The first position after whose op all of `vars` are available.
    fn earliest(&self, vars: &RapidHashSet<String>) -> Option<usize> {
        self.stretches.iter().find_map(|stretch| {
            vars.iter().try_fold(stretch.start, |latest, variable| {
                let at = stretch.bound_at.get(variable)?;
                Some(latest.max(*at))
            })
        })
    }

    /// The variables available after the last op.
    fn into_last(self) -> impl Iterator<Item = String> {
        let last = self.stretches.into_iter().next_back();
        last.into_iter()
            .flat_map(|stretch| stretch.bound_at.into_keys())
    }
}

/// Check if a filter predicate references only variables available at a given
/// stage. This enables filter pushdown to earlier stages.
#[must_use]
pub fn can_push_filter_to_stage(
    predicate: &leaph_gql::ast::Expr,
    available_vars: &[String],
) -> bool {
    let mut result = true;
    collect_variables_ref(predicate, &mut |v| {
        if !available_vars.contains(&v.to_string()) {
            result = false;
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::ast::{CmpOp, Expr, ExprKind};
    use leaph_gql::types::{EdgeDirection, LabelExpr};
    use std::sync::Arc;

    fn labeled_pred(var: &str, label: &str) -> Expr {
        Expr::new(ExprKind::IsLabeled {
            expr: Box::new(Expr::var(var)),
            label: LabelExpr::Name(label.to_string()),
            negated: false,
        })
    }

    fn edge_range_pred(var: &str, property: &str, value: i64) -> Expr {
        Expr::new(ExprKind::Compare {
            left: Box::new(Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::var(var)),
                property: property.to_string(),
            })),
            op: CmpOp::Ge,
            right: Box::new(Expr::new(ExprKind::Literal(leaph_gql::Value::Int64(value)))),
        })
    }

    /// Regression: with a residual one-sided range predicate present, two moves in
    /// one pass applied sequentially used stale indices and dragged `IsLabeled(b)`
    /// ahead of the `EdgeBindEndpoints` that binds `b`. Every `PropertyFilter` must
    /// sit after every op that produces each variable it references.
    #[test]
    fn filter_pushdown_never_moves_filters_before_their_producer() {
        let ops = vec![
            PlanOp::EdgeIndexScan {
                variable: Arc::from("e"),
                property: Arc::from("weight"),
                value: crate::plan::ScanValue::Literal(leaph_gql::Value::Int64(7)),
                cmp: CmpOp::Ge,
                property_projection: None,
            },
            PlanOp::EdgeBindEndpoints {
                edge: Arc::from("e"),
                near: Arc::from("a"),
                far: Arc::from("b"),
                direction: EdgeDirection::PointingRight,
                label: None,
                near_property_projection: None,
                far_property_projection: None,
                hop_aux_binding: None,
            },
            PlanOp::PropertyFilter {
                predicates: vec![labeled_pred("b", "B")],
                stage: 0,
            },
            PlanOp::PropertyFilter {
                predicates: vec![labeled_pred("a", "A")],
                stage: 0,
            },
            PlanOp::PropertyFilter {
                predicates: vec![edge_range_pred("e", "weight", 7)],
                stage: 0,
            },
        ];
        let mut ops = ops;
        let mut annotations = PlanAnnotations::default();
        apply_filter_pushdown(&mut ops, &mut annotations);

        // The residual range predicate moves next to the scan; both endpoint label
        // checks stay after the bind that introduces their variables.
        let bind_pos = ops
            .iter()
            .position(|op| matches!(op, PlanOp::EdgeBindEndpoints { .. }))
            .expect("bind endpoints retained");
        for (i, op) in ops.iter().enumerate() {
            let PlanOp::PropertyFilter { predicates, .. } = op else {
                continue;
            };
            let referenced: std::collections::BTreeSet<String> = predicates
                .iter()
                .flat_map(|pred| {
                    let mut vars = Vec::new();
                    collect_variables_ref(pred, &mut |v| vars.push(v.to_string()));
                    vars
                })
                .collect();
            let produced: std::collections::BTreeSet<String> = ops[..i]
                .iter()
                .flat_map(|op| -> Vec<String> {
                    match op {
                        PlanOp::EdgeIndexScan { variable, .. } => vec![variable.to_string()],
                        PlanOp::EdgeBindEndpoints {
                            edge,
                            near,
                            far,
                            hop_aux_binding,
                            ..
                        } => {
                            let mut vars =
                                vec![edge.to_string(), near.to_string(), far.to_string()];
                            if let Some(h) = hop_aux_binding {
                                vars.push(h.to_string());
                            }
                            vars
                        }
                        _ => Vec::new(),
                    }
                })
                .collect();
            assert!(
                referenced.is_subset(&produced),
                "filter at {i} references {referenced:?} before its producer; ops={ops:?}"
            );
        }
        assert!(
            bind_pos < ops.len(),
            "bind endpoints must remain in the plan"
        );
    }
}
