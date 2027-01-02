//! Property projection for partial record hydration at scan, expand, and edge-bind operators.

mod uses;

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::ast::{Expr, ExprKind};

use self::uses::Uses;
use crate::expr_children::for_each_immediate_child_expr;
use crate::plan::{PlanOp, Str};

/// Walks the plan tree and fills projection fields on scan/expand/bind operators when safe.
pub fn apply_node_property_projections(ops: &mut [PlanOp]) {
    project(ops, &mut Uses::default());
}

#[derive(Clone)]
enum ScanProjectionPatch {
    Unchanged,
    FullProperties,
    Projected(Arc<[Str]>),
}

#[derive(Clone)]
struct OpProjectionPatch {
    vertex_scan: ScanProjectionPatch,
    edge_scan: ScanProjectionPatch,
    expand_edge: ScanProjectionPatch,
    expand_dst: ScanProjectionPatch,
    bind_near: ScanProjectionPatch,
    bind_far: ScanProjectionPatch,
}

impl OpProjectionPatch {
    fn noop() -> Self {
        Self {
            vertex_scan: ScanProjectionPatch::Unchanged,
            edge_scan: ScanProjectionPatch::Unchanged,
            expand_edge: ScanProjectionPatch::Unchanged,
            expand_dst: ScanProjectionPatch::Unchanged,
            bind_near: ScanProjectionPatch::Unchanged,
            bind_far: ScanProjectionPatch::Unchanged,
        }
    }

    /// All scan/expand/bind slots should use empty projected maps.
    fn all_empty() -> Self {
        Self {
            vertex_scan: ScanProjectionPatch::Projected(Arc::from(
                Vec::<Str>::new().into_boxed_slice(),
            )),
            edge_scan: ScanProjectionPatch::Projected(Arc::from(
                Vec::<Str>::new().into_boxed_slice(),
            )),
            expand_edge: ScanProjectionPatch::Projected(Arc::from(
                Vec::<Str>::new().into_boxed_slice(),
            )),
            expand_dst: ScanProjectionPatch::Projected(Arc::from(
                Vec::<Str>::new().into_boxed_slice(),
            )),
            bind_near: ScanProjectionPatch::Projected(Arc::from(
                Vec::<Str>::new().into_boxed_slice(),
            )),
            bind_far: ScanProjectionPatch::Projected(Arc::from(
                Vec::<Str>::new().into_boxed_slice(),
            )),
        }
    }
}

/// Fills the projections of `ops`, after which their bindings have the `uses`: in the end, those
/// that they have from the first of `ops` on.
///
/// It goes from the last to the first, so that each operator is looked at once, however many there
/// are.
fn project(ops: &mut [PlanOp], uses: &mut Uses) {
    for op in ops.iter_mut().rev() {
        let patch = if uses.reads_any() || filters_by_itself(op) {
            op_projection_patch(op, uses)
        } else {
            OpProjectionPatch::all_empty()
        };
        apply_op_projection_patch(op, &patch);
        match op {
            // What is bound within these goes on to what follows them.
            PlanOp::HashJoin { left, right, .. } | PlanOp::CartesianProduct { left, right } => {
                project(right, uses);
                project(left, uses);
            }
            PlanOp::OptionalMatch { sub_plan } => project(sub_plan, uses),
            PlanOp::InlineProcedureCall { sub_plan, .. } | PlanOp::Aside { body: sub_plan, .. } => {
                project_apart(&mut sub_plan.ops, uses);
            }
            PlanOp::Fixpoint { first, step, .. } => {
                project_apart(&mut first.ops, uses);
                project_apart(&mut step.ops, uses);
            }
            PlanOp::SetOperation { right, .. } => project_apart(&mut right.ops, uses),
            PlanOp::UseGraph {
                sub_plan: Some(sub_plan),
                ..
            } => project_apart(sub_plan, uses),
            PlanOp::Merge {
                matcher,
                on_match,
                on_create,
                ..
            } => {
                for ops in [matcher, on_match, on_create] {
                    uses.add_all(ops);
                }
            }
            _ => {}
        }
        uses.add(op);
    }
}

/// The same of `ops` whose bindings nothing outside reads, which add to its `uses` what they read.
fn project_apart(ops: &mut [PlanOp], uses: &mut Uses) {
    project(ops, &mut Uses::default());
    uses.add_all(ops);
}

/// What is read of `var` by its `uses`, and the properties of it that are in `beside`.
fn scan_patch<'n>(
    uses: &Uses,
    var: &str,
    beside: impl IntoIterator<Item = &'n Str>,
) -> ScanProjectionPatch {
    let Some(mut names) = uses.read_of(var) else {
        return ScanProjectionPatch::FullProperties;
    };
    names.extend(beside.into_iter().map(ToString::to_string));
    ScanProjectionPatch::Projected(names_to_arc(names))
}

fn op_projection_patch(op: &PlanOp, uses: &Uses) -> OpProjectionPatch {
    let mut p = OpProjectionPatch::noop();
    match op {
        PlanOp::NodeScan { variable, .. } => p.vertex_scan = scan_patch(uses, variable, None),
        PlanOp::IndexScan {
            variable, property, ..
        } => p.vertex_scan = scan_patch(uses, variable, [property]),
        PlanOp::IndexIntersection {
            variable,
            scans: specs,
            ..
        }
        | PlanOp::IndexUnion {
            variable,
            arms: specs,
            ..
        } => {
            let properties = specs.iter().map(|spec| &spec.property);
            p.vertex_scan = scan_patch(uses, variable, properties);
        }
        PlanOp::ConditionalIndexScan {
            fallback_variable, ..
        } => p.vertex_scan = scan_patch(uses, fallback_variable, None),
        PlanOp::EdgeIndexScan {
            variable, property, ..
        } => p.edge_scan = scan_patch(uses, variable, [property]),
        PlanOp::Expand {
            edge,
            dst,
            indexed_edge_equality,
            ..
        } => {
            let indexed = indexed_edge_equality.iter().map(|(property, _)| property);
            p.expand_edge = scan_patch(uses, edge, indexed);
            p.expand_dst = scan_patch(uses, dst, None);
        }
        PlanOp::ExpandFilter {
            edge,
            dst,
            indexed_edge_equality,
            dst_filter,
            ..
        } => {
            let indexed = indexed_edge_equality.iter().map(|(property, _)| property);
            p.expand_edge = scan_patch(uses, edge, indexed);
            let dst_filter: Vec<_> = dst_filter.iter().collect();
            p.expand_dst = match (uses.read_of(dst), infer_projection_names(&dst_filter, dst)) {
                (Some(mut names), Some(filtered)) => {
                    names.extend(filtered);
                    ScanProjectionPatch::Projected(names_to_arc(names))
                }
                _ => ScanProjectionPatch::FullProperties,
            };
        }
        PlanOp::EdgeBindEndpoints { near, far, .. } => {
            p.bind_near = scan_patch(uses, near, None);
            p.bind_far = scan_patch(uses, far, None);
        }
        _ => {}
    }
    p
}

fn apply_projection_slot(slot: &mut Option<Arc<[Str]>>, patch: &ScanProjectionPatch) {
    match patch {
        ScanProjectionPatch::Unchanged => {}
        ScanProjectionPatch::FullProperties => *slot = None,
        ScanProjectionPatch::Projected(rc) => *slot = Some(rc.clone()),
    }
}

fn apply_op_projection_patch(op: &mut PlanOp, patch: &OpProjectionPatch) {
    match &patch.vertex_scan {
        ScanProjectionPatch::Unchanged => {}
        ScanProjectionPatch::FullProperties => {
            if let PlanOp::NodeScan {
                property_projection,
                ..
            }
            | PlanOp::IndexScan {
                property_projection,
                ..
            }
            | PlanOp::IndexIntersection {
                property_projection,
                ..
            }
            | PlanOp::IndexUnion {
                property_projection,
                ..
            }
            | PlanOp::ConditionalIndexScan {
                property_projection,
                ..
            } = op
            {
                *property_projection = None;
            }
        }
        ScanProjectionPatch::Projected(rc) => {
            if let PlanOp::NodeScan {
                property_projection,
                ..
            }
            | PlanOp::IndexScan {
                property_projection,
                ..
            }
            | PlanOp::IndexIntersection {
                property_projection,
                ..
            }
            | PlanOp::IndexUnion {
                property_projection,
                ..
            }
            | PlanOp::ConditionalIndexScan {
                property_projection,
                ..
            } = op
            {
                *property_projection = Some(rc.clone());
            }
        }
    }

    if let PlanOp::EdgeIndexScan {
        property_projection,
        ..
    } = op
    {
        apply_projection_slot(property_projection, &patch.edge_scan);
    }

    match op {
        PlanOp::Expand {
            edge_property_projection,
            dst_property_projection,
            ..
        }
        | PlanOp::ExpandFilter {
            edge_property_projection,
            dst_property_projection,
            ..
        } => {
            apply_projection_slot(edge_property_projection, &patch.expand_edge);
            apply_projection_slot(dst_property_projection, &patch.expand_dst);
        }
        PlanOp::EdgeBindEndpoints {
            near_property_projection,
            far_property_projection,
            ..
        } => {
            apply_projection_slot(near_property_projection, &patch.bind_near);
            apply_projection_slot(far_property_projection, &patch.bind_far);
        }
        _ => {}
    }
}

fn infer_projection_names(exprs: &[&Expr], var: &str) -> Option<BTreeSet<String>> {
    for e in exprs {
        if var_used_as_non_property_receiver(e, var) {
            return None;
        }
    }
    let mut out = BTreeSet::new();
    for e in exprs {
        collect_property_names_on_var(e, var, &mut out);
    }
    Some(out)
}

fn names_to_arc(names: BTreeSet<String>) -> Arc<[Str]> {
    let v: Vec<Str> = names.into_iter().map(Str::from).collect();
    Arc::from(v.into_boxed_slice())
}

fn var_used_as_non_property_receiver(expr: &Expr, var: &str) -> bool {
    match &expr.kind {
        ExprKind::PropertyAccess { expr: base, .. } => {
            if matches!(&base.kind, ExprKind::Variable(v) if v == var) {
                false
            } else {
                var_used_as_non_property_receiver(base, var)
            }
        }
        ExprKind::Variable(v) => v == var,
        ExprKind::IsLabeled { .. } => false,
        _ => {
            let mut any = false;
            for_each_immediate_child_expr(expr, |c| {
                any |= var_used_as_non_property_receiver(c, var);
            });
            any
        }
    }
}

fn collect_property_names_on_var(expr: &Expr, var: &str, out: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::PropertyAccess {
            expr: base,
            property,
        } => {
            if matches!(&base.kind, ExprKind::Variable(v) if v == var) {
                // Only the immediate property on the graph variable is a graph property.
                // Nested suffixes such as `e.stats.score` resolve against the returned record.
                out.insert(property.clone());
            } else {
                // The property chain is rooted somewhere else; keep walking in case a deeper
                // base still resolves to the target variable.
                collect_property_names_on_var(base, var, out);
            }
        }
        _ => {
            for_each_immediate_child_expr(expr, |c| {
                collect_property_names_on_var(c, var, out);
            });
        }
    }
}

/// Whether `op` itself says something of properties. Where it does not, and nothing that follows
/// has an expression, no property is read at all.
fn filters_by_itself(op: &PlanOp) -> bool {
    match op {
        PlanOp::Expand {
            indexed_edge_equality,
            ..
        } => indexed_edge_equality.is_some(),
        PlanOp::ExpandFilter {
            indexed_edge_equality,
            dst_filter,
            ..
        } => {
            indexed_edge_equality.is_some() || dst_filter.iter().any(expr_contains_property_access)
        }
        _ => false,
    }
}

fn expr_contains_property_access(expr: &Expr) -> bool {
    if matches!(expr.kind, ExprKind::PropertyAccess { .. }) {
        return true;
    }
    let mut any = false;
    for_each_immediate_child_expr(expr, |c| {
        any |= expr_contains_property_access(c);
    });
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::ast::Expr;
    use leaph_gql::types::EdgeDirection;

    #[test]
    fn projection_includes_property_access_only() {
        let q = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(Expr::new(ExprKind::Variable("n".into()))),
            property: "score".into(),
        });
        let names = infer_projection_names(&[&q], "n").expect("subset");
        assert!(names.contains("score"));
    }

    #[test]
    fn whole_node_disables_projection() {
        let q = Expr::new(ExprKind::Variable("n".into()));
        assert!(infer_projection_names(&[&q], "n").is_none());
    }

    #[test]
    fn nested_property_chain_collects_only_immediate_graph_property() {
        let q = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::new(ExprKind::Variable("e".into()))),
                property: "stats".into(),
            })),
            property: "score".into(),
        });
        let names = infer_projection_names(&[&q], "e").expect("subset");
        assert!(names.contains("stats"));
        assert!(
            !names.contains("score"),
            "record suffix must not be a graph property"
        );
    }

    #[test]
    fn ordinary_scalar_property_still_collected() {
        let q = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(Expr::new(ExprKind::Variable("e".into()))),
            property: "distance".into(),
        });
        let names = infer_projection_names(&[&q], "e").expect("subset");
        assert!(names.contains("distance"));
    }

    #[test]
    fn empty_collected_property_set_still_projects_empty_map() {
        assert!(matches!(
            scan_patch(&Uses::default(), "n", None),
            ScanProjectionPatch::Projected(rc) if rc.is_empty()
        ));
    }

    #[test]
    fn is_labeled_residual_keeps_bind_endpoint_slot_full() {
        // GAP-2026-08-24-004: IsLabeled(b) consumes vertex identity even when
        // RETURN b.name only reads a property; the far slot must stay hydrated.
        let labeled_b = Expr::new(ExprKind::IsLabeled {
            expr: Box::new(Expr::new(ExprKind::Variable("b".into()))),
            label: leaph_gql::types::LabelExpr::Name("Y".into()),
            negated: false,
        });
        let b_name = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(Expr::new(ExprKind::Variable("b".into()))),
            property: "name".into(),
        });
        let bind = |far_projection| PlanOp::EdgeBindEndpoints {
            edge: "e".into(),
            near: "__anon_near".into(),
            far: "b".into(),
            direction: EdgeDirection::PointingRight,
            label: None,
            near_property_projection: None,
            far_property_projection: far_projection,
            hop_aux_binding: None,
        };
        let mut ops = vec![
            bind(None),
            PlanOp::PropertyFilter {
                predicates: vec![labeled_b],
                stage: 0,
            },
            PlanOp::Project {
                columns: vec![crate::plan::ProjectColumn {
                    expr: b_name,
                    alias: Some("name".into()),
                }],
                distinct: false,
            },
        ];
        apply_node_property_projections(&mut ops);
        let PlanOp::EdgeBindEndpoints {
            far_property_projection,
            ..
        } = &ops[0]
        else {
            panic!("expected EdgeBindEndpoints")
        };
        assert!(
            far_property_projection.is_none(),
            "trailing IsLabeled(b) must veto the far projection"
        );

        // Positive control: without the label residual the projection stays on.
        let mut ops = vec![
            bind(None),
            PlanOp::Project {
                columns: vec![crate::plan::ProjectColumn {
                    expr: Expr::new(ExprKind::PropertyAccess {
                        expr: Box::new(Expr::new(ExprKind::Variable("b".into()))),
                        property: "name".into(),
                    }),
                    alias: Some("name".into()),
                }],
                distinct: false,
            },
        ];
        apply_node_property_projections(&mut ops);
        let PlanOp::EdgeBindEndpoints {
            far_property_projection,
            ..
        } = &ops[0]
        else {
            panic!("expected EdgeBindEndpoints")
        };
        assert!(
            matches!(far_property_projection, Some(rc) if rc.iter().any(|s| s.as_ref() == "name")),
            "property-only endpoint must still project name"
        );
    }

    #[test]
    fn no_downstream_expressions_project_empty_expand_maps() {
        let mut ops = vec![
            PlanOp::NodeScan {
                variable: "a".into(),
                label: Some("Person".into()),
                property_projection: None,
            },
            PlanOp::Expand {
                src: "a".into(),
                edge: "e".into(),
                dst: "b".into(),
                direction: EdgeDirection::PointingRight,
                label: Some("KNOWS".into()),
                label_expr: None,
                var_len: None,
                indexed_edge_equality: None,
                edge_inline_property_predicate: None,
                edge_inline_vector_predicate: None,
                edge_property_projection: None,
                dst_property_projection: None,
                hop_aux_binding: None,
                emit_edge_binding: true,
                near_group_var: None,
                far_group_var: None,
                path_var: None,
                emit_path_binding: false,
                ordered_by: None,
            },
        ];
        apply_node_property_projections(&mut ops);
        let PlanOp::Expand {
            edge_property_projection,
            dst_property_projection,
            ..
        } = &ops[1]
        else {
            panic!("expected Expand");
        };
        assert!(matches!(edge_property_projection, Some(rc) if rc.is_empty()));
        assert!(matches!(dst_property_projection, Some(rc) if rc.is_empty()));
    }

    #[test]
    fn downstream_expandfilter_source_keeps_destination_vertex_full() {
        use crate::plan::EdgeLabelRef;
        use leaph_gql::types::LabelExpr;

        let mut ops = vec![
            PlanOp::NodeScan {
                variable: "feed".into(),
                label: Some("Feed".into()),
                property_projection: None,
            },
            PlanOp::ExpandFilter {
                ordered_by: None,
                src: "feed".into(),
                edge: "e1".into(),
                dst: "p".into(),
                direction: EdgeDirection::PointingLeft,
                label: Some(EdgeLabelRef::new("IN_PUBLIC_FEED")),
                label_expr: None,
                var_len: None,
                indexed_edge_equality: None,
                edge_inline_property_predicate: None,
                edge_inline_vector_predicate: None,
                dst_filter: vec![Expr::new(ExprKind::IsLabeled {
                    expr: Box::new(Expr::new(ExprKind::Variable("p".into()))),
                    label: LabelExpr::Name("Post".into()),
                    negated: false,
                })],
                edge_property_projection: None,
                dst_property_projection: None,
                hop_aux_binding: None,
                emit_edge_binding: false,
                near_group_var: None,
                far_group_var: None,
                path_var: None,
                emit_path_binding: false,
            },
            PlanOp::ExpandFilter {
                ordered_by: None,
                src: "p".into(),
                edge: "e2".into(),
                dst: "author".into(),
                direction: EdgeDirection::PointingLeft,
                label: Some(EdgeLabelRef::new("POSTED")),
                label_expr: None,
                var_len: None,
                indexed_edge_equality: None,
                edge_inline_property_predicate: None,
                edge_inline_vector_predicate: None,
                dst_filter: vec![Expr::new(ExprKind::IsLabeled {
                    expr: Box::new(Expr::new(ExprKind::Variable("author".into()))),
                    label: LabelExpr::Name("User".into()),
                    negated: false,
                })],
                edge_property_projection: None,
                dst_property_projection: None,
                hop_aux_binding: None,
                emit_edge_binding: false,
                near_group_var: None,
                far_group_var: None,
                path_var: None,
                emit_path_binding: false,
            },
            PlanOp::Project {
                columns: vec![
                    crate::plan::ProjectColumn {
                        expr: Expr::new(ExprKind::PropertyAccess {
                            expr: Box::new(Expr::new(ExprKind::Variable("p".into()))),
                            property: "demo_id".into(),
                        }),
                        alias: Some("post_id".into()),
                    },
                    crate::plan::ProjectColumn {
                        expr: Expr::new(ExprKind::PropertyAccess {
                            expr: Box::new(Expr::new(ExprKind::Variable("author".into()))),
                            property: "name".into(),
                        }),
                        alias: Some("author_name".into()),
                    },
                ],
                distinct: false,
            },
        ];
        apply_node_property_projections(&mut ops);
        let PlanOp::ExpandFilter {
            dst_property_projection,
            ..
        } = &ops[1]
        else {
            panic!("expected first ExpandFilter");
        };
        assert!(
            dst_property_projection.is_none(),
            "dst 'p' must stay a full vertex because it is used as a later expand source, got {dst_property_projection:?}"
        );
    }

    #[test]
    fn downstream_expand_source_keeps_destination_vertex_full() {
        let mut ops = vec![
            PlanOp::NodeScan {
                variable: "a".into(),
                label: Some("Person".into()),
                property_projection: None,
            },
            PlanOp::Expand {
                src: "a".into(),
                edge: "e1".into(),
                dst: "b".into(),
                direction: EdgeDirection::PointingRight,
                label: Some("KNOWS".into()),
                label_expr: None,
                var_len: None,
                indexed_edge_equality: None,
                edge_inline_property_predicate: None,
                edge_inline_vector_predicate: None,
                edge_property_projection: None,
                dst_property_projection: None,
                hop_aux_binding: None,
                emit_edge_binding: true,
                near_group_var: None,
                far_group_var: None,
                path_var: None,
                emit_path_binding: false,
                ordered_by: None,
            },
            PlanOp::Expand {
                src: "b".into(),
                edge: "e2".into(),
                dst: "c".into(),
                direction: EdgeDirection::PointingRight,
                label: Some("KNOWS".into()),
                label_expr: None,
                var_len: None,
                indexed_edge_equality: None,
                edge_inline_property_predicate: None,
                edge_inline_vector_predicate: None,
                edge_property_projection: None,
                dst_property_projection: None,
                hop_aux_binding: None,
                emit_edge_binding: true,
                near_group_var: None,
                far_group_var: None,
                path_var: None,
                emit_path_binding: false,
                ordered_by: None,
            },
            PlanOp::Project {
                columns: vec![crate::plan::ProjectColumn {
                    expr: Expr::new(ExprKind::PropertyAccess {
                        expr: Box::new(Expr::new(ExprKind::Variable("c".into()))),
                        property: "name".into(),
                    }),
                    alias: Some("c_name".into()),
                }],
                distinct: false,
            },
        ];
        apply_node_property_projections(&mut ops);
        let PlanOp::Expand {
            dst_property_projection,
            ..
        } = &ops[1]
        else {
            panic!("expected first Expand");
        };
        assert!(
            dst_property_projection.is_none(),
            "dst 'b' must stay a full vertex because it is used as a later expand source"
        );
    }
}
