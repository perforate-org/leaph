//! Index-ordered ORDER BY delivery.
//!
//! When a query sorts by the exact property its driving index anchor scans
//! (`MATCH (v:X) WHERE v.p >= 10 RETURN v ORDER BY v.p`), the posting stream already
//! yields rows in ascending encoded-key order, or, read from its far end, descending
//! (`ORDER BY v.p DESC`), and no `Sort` work is needed. This module
//! owns the single eligibility proof for that delivery contract:
//!
//! - [`index_ordered_delivery_candidate`] is the planner-side shape proof run once at
//!   each Sort emission site; on success the planner records the intent on the leading
//!   [`PlanOp::IndexScan`] (and elides or keeps the `Sort` op).
//! - [`index_ordered_delivery_active`] is the executor-side gate: the same proof plus a
//!   check that the recorded intent actually survived planning and wire round-trip.
//! - [`op_preserves_leading_row_order`] classifies operators that cannot reorder rows
//!   bound before them; both proofs share this one classification.
//!
//! Eligibility contract: exactly one sort item whose expression
//! is a bare `PropertyAccess(var, p)`, ASC or DESC; a driving vertex anchor on the
//! same `var`+`p` among equality | IN | range | prefix bounds; `var` bound by the leading
//! scan; and only order-preserving operators between that scan and the sort site.
//! `null_order` annotations are accepted and vacuous: the sparse-posting invariant means
//! every delivered row carries `p`. A DESC delivery reverses the ascending one whole, so an
//! `IN`-list union's blocks and each tie group come out in reverse too. Multi-key sorts are out
//! of scope and keep their `Sort`/`TopK`.
//!
//! An edge-side sort under a limit (`ORDER BY e.p DESC LIMIT n`, `e` bound by a one-hop
//! fixed-label `Expand`) gets a weaker, per-source contract instead:
//! [`expand_ordered_delivery_candidate`] proves it and the intent goes on that `Expand`. Rows of
//! different sources interleave, so the `Sort`/`TopK` always stays; an executor holding a
//! per-vertex edge index for the label, direction and property reads each source's edges in
//! order and stops once the `TopK` cannot keep more of them, and one without such an index
//! expands as usual.

use leaph_gql::ast::{CmpOp, OrderByClause, SortDirection};
use leaph_gql::types::EdgeDirection;

use crate::anchor::extract_property_access;
use crate::plan::{Delivery, KeyOrder, PlanOp, ScanValue, Str};

/// True when executing `op` cannot reorder rows bound by the operators before it:
/// row-local reshaping only. Any operator not classified here must fail the ordered-
/// delivery proof, so newly added variants are conservatively excluded.
#[must_use]
pub fn op_preserves_leading_row_order(op: &PlanOp) -> bool {
    matches!(
        op,
        PlanOp::PropertyFilter { .. }
            | PlanOp::Filter { .. }
            | PlanOp::Let { .. }
            | PlanOp::Project {
                distinct: false,
                ..
            }
    )
}

/// The single bare-property key of `order_by` and its direction, if the clause has exactly
/// one item shaped `(var).(property)`. `null_order` is accepted as vacuous.
fn single_property_key(order_by: &OrderByClause) -> Option<(String, String, KeyOrder)> {
    let [item] = order_by.items.as_slice() else {
        return None;
    };
    let order = match item.direction {
        None | Some(SortDirection::Asc | SortDirection::Ascending) => KeyOrder::Ascending,
        Some(SortDirection::Desc | SortDirection::Descending) => KeyOrder::Descending,
    };
    let (var, prop) = extract_property_access(&item.expr)?;
    Some((var, prop, order))
}

/// Whether an `IndexScan` bound delivers rows in ascending encoded-key order of the
/// scanned property. Equality probes deliver one tie group; IN-list unions concatenate
/// per-element blocks in encoded payload byte order (executor contract);
/// prefix anchors lower into contiguous encoded intervals like ranges.
fn scan_bound_is_ordered(cmp: CmpOp, value: &ScanValue) -> bool {
    match cmp {
        CmpOp::Eq => true,
        CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => {
            matches!(value, ScanValue::Literal(_) | ScanValue::Parameter(_))
        }
        CmpOp::Ne => false,
    }
}

/// Planner-side proof that the pipeline prefix `ops` (everything before the sort site)
/// can deliver rows globally ordered by `order_by`'s single key. Returns the proven variable
/// and delivery so the caller can record the intent on the leading scan.
pub fn index_ordered_delivery_candidate(
    ops: &[PlanOp],
    order_by: &OrderByClause,
) -> Option<(Str, Delivery)> {
    let (var, prop, order) = single_property_key(order_by)?;
    let (first, rest) = ops.split_first()?;
    let PlanOp::IndexScan {
        variable,
        property,
        value,
        cmp,
        ..
    } = first
    else {
        return None;
    };
    if variable.as_ref() != var.as_str() || property.as_ref() != prop.as_str() {
        return None;
    }
    if !scan_bound_is_ordered(*cmp, value) {
        return None;
    }
    if !rest.iter().all(op_preserves_leading_row_order) {
        return None;
    }
    Some((
        variable.clone(),
        Delivery {
            property: property.clone(),
            order,
        },
    ))
}

/// Executor-side gate for consuming ordered delivery from `ops` (the executed slice up
/// to a `Sort`/`TopK` site): the candidate proof plus the recorded intent on the leading
/// scan. Router-seeded executions skip the annotated anchor op entirely, so this gate
/// fails closed there and consumers fall back to full sorting regardless of seed order.
#[must_use]
pub fn index_ordered_delivery_active(
    ops: &[PlanOp],
    order_by: &OrderByClause,
) -> Option<(Str, Delivery)> {
    let (var, delivery) = index_ordered_delivery_candidate(ops, order_by)?;
    match ops.first() {
        Some(PlanOp::IndexScan {
            ordered_by_sort: Some(delivered),
            ..
        }) if *delivered == delivery => Some((var, delivery)),
        _ => None,
    }
}

/// Record ordered-delivery intent on the leading [`PlanOp::IndexScan`] after
/// [`index_ordered_delivery_candidate`] proved it. Returns false when the leading op is
/// not an `IndexScan` (caller must then treat the plan as ineligible).
pub fn mark_leading_index_scan_ordered(ops: &mut [PlanOp], delivery: Delivery) -> bool {
    let Some(PlanOp::IndexScan {
        ordered_by_sort, ..
    }) = ops.first_mut()
    else {
        return false;
    };
    *ordered_by_sort = Some(delivery);
    true
}

/// Whether an `Expand` (or an `ExpandFilter`, whose destination filter keeps or drops each edge's
/// row on its own) can deliver each source's edges in the order of one edge property: a single
/// fixed label, one hop, one direction, and no other edge-side probe choosing the edges.
fn expand_can_deliver_ordered(op: &PlanOp) -> bool {
    matches!(
        op,
        PlanOp::Expand {
            label: Some(_),
            label_expr: None,
            var_len: None,
            indexed_edge_equality: None,
            direction: EdgeDirection::PointingRight
                | EdgeDirection::PointingLeft
                | EdgeDirection::Undirected,
            ..
        } | PlanOp::ExpandFilter {
            label: Some(_),
            label_expr: None,
            var_len: None,
            indexed_edge_equality: None,
            direction: EdgeDirection::PointingRight
                | EdgeDirection::PointingLeft
                | EdgeDirection::Undirected,
            ..
        }
    )
}

/// The edge variable an `Expand` or `ExpandFilter` binds, and its ordered-delivery intent.
fn expansion_delivery(op: &PlanOp) -> Option<(&Str, &Option<Delivery>)> {
    match op {
        PlanOp::Expand {
            edge, ordered_by, ..
        }
        | PlanOp::ExpandFilter {
            edge, ordered_by, ..
        } => Some((edge, ordered_by)),
        _ => None,
    }
}

/// Planner-side proof that the `Expand` (or `ExpandFilter`) binding the sort key's edge variable
/// can deliver each source row's edges in that key's order: `ORDER BY e.p` with one key, `e` bound
/// by a one-hop fixed-label expansion, and only row-local operators after it. Rows of different
/// sources still interleave, so the `Sort`/`TopK` stays; the gain is that an executor with a
/// per-vertex edge index stops reading each source after the rows the `TopK` can keep.
/// Returns the expansion's position and the delivery.
#[must_use]
pub fn expand_ordered_delivery_candidate(
    ops: &[PlanOp],
    order_by: &OrderByClause,
) -> Option<(usize, Delivery)> {
    let (var, prop, order) = single_property_key(order_by)?;
    let at = ops.iter().rposition(|op| {
        expansion_delivery(op).is_some_and(|(edge, _)| edge.as_ref() == var.as_str())
    })?;
    let (expand, rest) = ops[at..].split_first()?;
    if !expand_can_deliver_ordered(expand) || !rest.iter().all(op_preserves_leading_row_order) {
        return None;
    }
    Some((
        at,
        Delivery {
            property: prop.into(),
            order,
        },
    ))
}

/// Executor-side gate for per-source ordered delivery from `ops` (the executed slice up to a
/// `TopK` site): the candidate proof plus the recorded intent on that expansion. Returns the
/// expansion's position and the delivery.
#[must_use]
pub fn expand_ordered_delivery_active(
    ops: &[PlanOp],
    order_by: &OrderByClause,
) -> Option<(usize, Delivery)> {
    let (at, delivery) = expand_ordered_delivery_candidate(ops, order_by)?;
    match ops.get(at).and_then(expansion_delivery) {
        Some((_, Some(delivered))) if *delivered == delivery => Some((at, delivery)),
        _ => None,
    }
}

/// Record per-source ordered-delivery intent on the expansion at `at` after
/// [`expand_ordered_delivery_candidate`] proved it.
fn mark_expand_ordered(ops: &mut [PlanOp], at: usize, delivery: Delivery) {
    if let Some(PlanOp::Expand { ordered_by, .. } | PlanOp::ExpandFilter { ordered_by, .. }) =
        ops.get_mut(at)
    {
        *ordered_by = Some(delivery);
    }
}

/// Emit the ORDER BY site for a pipeline whose prefix `ops` may already deliver rows in
/// key order, either way.
///
/// Eligible pipelines record the intent on the leading scan. When a `LIMIT`/`OFFSET`
/// follows (`limited`), the `Sort` op is still pushed so the existing Sort+Limit → `TopK`
/// fusion forms and execution can stop at its tie-group boundary; without a limit the
/// `Sort` op is elided outright because the rows already arrive sorted. Ineligible
/// pipelines keep the unconditional `Sort` and no intent is recorded, so they compile
/// exactly as before.
///
/// Standalone `ORDER BY` statements pass `limited = false`: a following `LIMIT`
/// statement truncates the ordered stream directly, which yields the same row set as
/// `TopK` under GQL's unspecified tie order.
pub fn emit_sort_or_mark_ordered_delivery(
    ops: &mut Vec<PlanOp>,
    order_by: OrderByClause,
    limited: bool,
) {
    if let Some((_, delivery)) = index_ordered_delivery_candidate(ops, &order_by)
        && mark_leading_index_scan_ordered(ops, delivery)
    {
        if limited {
            ops.push(PlanOp::Sort { order_by });
        }
        return;
    }
    // Only a limit gains from per-source order: it lets each source stop early.
    if limited && let Some((at, delivery)) = expand_ordered_delivery_candidate(ops, &order_by) {
        mark_expand_ordered(ops, at, delivery);
    }
    ops.push(PlanOp::Sort { order_by });
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::Value;
    use leaph_gql::ast::ExprKind;
    use leaph_gql::token::Span;

    fn order_by(expr: leaph_gql::ast::Expr, direction: Option<SortDirection>) -> OrderByClause {
        OrderByClause {
            span: Span::DUMMY,
            items: vec![leaph_gql::ast::SortItem {
                span: Span::DUMMY,
                expr,
                direction,
                null_order: None,
            }],
        }
    }

    fn prop_access(var: &str, property: &str) -> leaph_gql::ast::Expr {
        leaph_gql::ast::Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(leaph_gql::ast::Expr::var(var)),
            property: property.into(),
        })
    }

    fn index_scan(var: &str, property: &str, cmp: CmpOp) -> PlanOp {
        PlanOp::IndexScan {
            variable: Str::from(var),
            property: Str::from(property),
            value: ScanValue::Literal(Value::Int64(5)),
            cmp,
            property_projection: None,
            ordered_by_sort: None,
        }
    }

    fn filter() -> PlanOp {
        PlanOp::Filter {
            condition: leaph_gql::ast::Expr::var("v"),
        }
    }

    #[test]
    fn candidate_accepts_ascending_range_anchor_with_residual_filter() {
        let ops = vec![index_scan("v", "p", CmpOp::Ge), filter()];
        assert_eq!(
            index_ordered_delivery_candidate(&ops, &order_by(prop_access("v", "p"), None)),
            Some((Str::from("v"), ascending("p")))
        );
    }

    fn ascending(property: &str) -> Delivery {
        Delivery {
            property: Str::from(property),
            order: KeyOrder::Ascending,
        }
    }

    #[test]
    fn candidate_accepts_desc_direction_as_a_descending_delivery() {
        let ops = vec![index_scan("v", "p", CmpOp::Ge)];
        assert_eq!(
            index_ordered_delivery_candidate(
                &ops,
                &order_by(prop_access("v", "p"), Some(SortDirection::Desc))
            ),
            Some((
                Str::from("v"),
                Delivery {
                    property: Str::from("p"),
                    order: KeyOrder::Descending,
                }
            ))
        );
    }

    #[test]
    fn active_requires_the_recorded_direction() {
        let mut ops = vec![index_scan("v", "p", CmpOp::Ge)];
        assert!(mark_leading_index_scan_ordered(&mut ops, ascending("p")));
        assert_eq!(
            index_ordered_delivery_active(
                &ops,
                &order_by(prop_access("v", "p"), Some(SortDirection::Desc))
            ),
            None
        );
    }

    #[test]
    fn candidate_rejects_multiple_sort_items() {
        let mut ob = order_by(prop_access("v", "p"), None);
        ob.items.push(leaph_gql::ast::SortItem {
            span: Span::DUMMY,
            expr: prop_access("v", "q"),
            direction: None,
            null_order: None,
        });
        let ops = vec![index_scan("v", "p", CmpOp::Ge)];
        assert_eq!(index_ordered_delivery_candidate(&ops, &ob), None);
    }

    #[test]
    fn candidate_rejects_expression_sort_and_other_property_sort() {
        let ops = vec![index_scan("v", "p", CmpOp::Ge)];
        let expr_sort = order_by(
            leaph_gql::ast::Expr::new(ExprKind::BinaryOp {
                left: Box::new(prop_access("v", "p")),
                op: leaph_gql::ast::BinaryOp::Add,
                right: Box::new(leaph_gql::ast::Expr::new(ExprKind::Literal(Value::Int64(
                    1,
                )))),
            }),
            None,
        );
        assert_eq!(index_ordered_delivery_candidate(&ops, &expr_sort), None);
        assert_eq!(
            index_ordered_delivery_candidate(&ops, &order_by(prop_access("v", "q"), None)),
            None
        );
    }

    #[test]
    fn candidate_rejects_non_index_leading_op_and_distinct_project() {
        let node_first = vec![
            PlanOp::NodeScan {
                variable: Str::from("v"),
                label: None,
                property_projection: None,
            },
            filter(),
        ];
        assert_eq!(
            index_ordered_delivery_candidate(&node_first, &order_by(prop_access("v", "p"), None)),
            None
        );
        let distinct_project = vec![
            index_scan("v", "p", CmpOp::Ge),
            PlanOp::Project {
                columns: vec![],
                distinct: true,
            },
        ];
        assert_eq!(
            index_ordered_delivery_candidate(
                &distinct_project,
                &order_by(prop_access("v", "p"), None)
            ),
            None
        );
    }

    #[test]
    fn candidate_rejects_ne_bound_and_inlist_range_bound() {
        let ne = vec![index_scan("v", "p", CmpOp::Ne)];
        assert_eq!(
            index_ordered_delivery_candidate(&ne, &order_by(prop_access("v", "p"), None)),
            None
        );
        let inlist_range = vec![PlanOp::IndexScan {
            variable: Str::from("v"),
            property: Str::from("p"),
            value: ScanValue::InList(vec![ScanValue::Literal(Value::Int64(1))]),
            cmp: CmpOp::Lt,
            property_projection: None,
            ordered_by_sort: None,
        }];
        assert_eq!(
            index_ordered_delivery_candidate(&inlist_range, &order_by(prop_access("v", "p"), None)),
            None
        );
    }

    #[test]
    fn active_requires_recorded_intent_on_leading_scan() {
        let mut ops = vec![index_scan("v", "p", CmpOp::Ge), filter()];
        assert_eq!(
            index_ordered_delivery_active(&ops, &order_by(prop_access("v", "p"), None)),
            None
        );
        assert!(mark_leading_index_scan_ordered(&mut ops, ascending("p")));
        assert_eq!(
            index_ordered_delivery_active(&ops, &order_by(prop_access("v", "p"), None)),
            Some((Str::from("v"), ascending("p")))
        );
    }

    fn expand(edge: &str, label: Option<&str>) -> PlanOp {
        PlanOp::Expand {
            src: "u".into(),
            edge: edge.into(),
            dst: "p".into(),
            direction: EdgeDirection::PointingRight,
            label: label.map(Into::into),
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
        }
    }

    #[test]
    fn expand_candidate_needs_the_keyed_edge_last_and_active_needs_the_mark() {
        let desc = order_by(prop_access("r", "at"), Some(SortDirection::Desc));
        let at_desc = Delivery {
            property: "at".into(),
            order: KeyOrder::Descending,
        };
        let mut ops = vec![
            index_scan("u", "id", CmpOp::Eq),
            expand("r", Some("POSTED")),
            filter(),
        ];
        assert_eq!(
            expand_ordered_delivery_candidate(&ops, &desc),
            Some((1, at_desc.clone()))
        );
        assert_eq!(expand_ordered_delivery_active(&ops, &desc), None);
        mark_expand_ordered(&mut ops, 1, at_desc.clone());
        assert_eq!(
            expand_ordered_delivery_active(&ops, &desc),
            Some((1, at_desc))
        );

        let after = vec![
            index_scan("u", "id", CmpOp::Eq),
            expand("r", Some("POSTED")),
            expand("t", Some("TAGGED")),
        ];
        assert_eq!(expand_ordered_delivery_candidate(&after, &desc), None);
        let unlabelled = vec![index_scan("u", "id", CmpOp::Eq), expand("r", None)];
        assert_eq!(expand_ordered_delivery_candidate(&unlabelled, &desc), None);
    }

    #[test]
    fn mark_fails_closed_without_leading_index_scan() {
        let mut ops = vec![filter()];
        assert!(!mark_leading_index_scan_ordered(&mut ops, ascending("p")));
    }
}
