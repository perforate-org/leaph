//! Index-ordered ORDER BY delivery.
//!
//! Pins the planner-side eligibility matrix, the wire-visible intent on the vertex
//! scan op, and the explain surface: eligible pipelines record
//! `IndexScan { ordered_by_sort }` and either elide `Sort` (no limit) or keep it for
//! `TopK` fusion (limit); ineligible pipelines compile exactly as before.

#![expect(
    clippy::expect_used,
    reason = "test helpers report a failure by panicking, as the test itself would"
)]
#![cfg_attr(
    test,
    expect(
        clippy::option_option,
        clippy::wildcard_enum_match_arm,
        reason = "existing violations; remove each lint as the crate becomes clean of it"
    )
)]

use leaph_gql::parser;
use leaph_gql::type_check::NoSchema;
use leaph_gql_planner::explain::explain_plan;
use leaph_gql_planner::plan::{KeyOrder, PhysicalPlan, PlanOp};
use leaph_gql_planner::stats::TableStats;
use leaph_gql_planner::{PlanBuildOptions, build_plan_with_schema_and_options};

fn parse_linear(input: &str) -> leaph_gql::ast::LinearQueryStatement {
    let program = parser::parse(input).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx activity")
        .body
        .expect("block");
    match &block.first {
        leaph_gql::ast::Statement::Query(composite) => composite.left.clone(),
        other => panic!("expected query statement, got {other:?}"),
    }
}

fn plan_with_stats(input: &str, stats: &TableStats) -> PhysicalPlan {
    build_plan_with_schema_and_options(
        &parse_linear(input),
        PlanBuildOptions {
            stats: Some(stats),
            path_extensions: &leaph_gql_planner::RejectingPathExtensionHandler,
        },
        &NoSchema,
    )
    .expect("plan should build")
}

fn indexed_stats() -> TableStats {
    let mut stats = TableStats::default();
    stats.label_cardinality.insert("User".to_string(), 100);
    stats.indexed_vertex_properties.insert("p".into());
    stats.range_indexed_vertex_properties.insert("p".into());
    stats.range_indexed_vertex_properties.insert("name".into());
    stats
}

/// The leading scan's recorded delivery: the property, with ` desc` after it for a descending one.
fn scan_intent(plan: &PhysicalPlan) -> Option<Option<String>> {
    match plan.ops().first() {
        Some(PlanOp::IndexScan {
            ordered_by_sort, ..
        }) => Some(
            ordered_by_sort
                .as_ref()
                .map(|delivery| match delivery.order {
                    KeyOrder::Ascending => delivery.property.to_string(),
                    KeyOrder::Descending => format!("{} desc", delivery.property),
                }),
        ),
        _ => None,
    }
}

fn has_unconditional_sort(plan: &PhysicalPlan) -> bool {
    plan.ops()
        .iter()
        .any(|op| matches!(op, PlanOp::Sort { .. }))
}

fn has_topk(plan: &PhysicalPlan) -> bool {
    plan.ops()
        .iter()
        .any(|op| matches!(op, PlanOp::TopK { .. }))
}

// ─── Eligible anchors ──────────────────────────────────────────────────────────

#[test]
fn equality_anchor_elides_sort_without_limit() {
    let input = "MATCH (v:User) WHERE v.p = 5 RETURN v ORDER BY v.p";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("p".into())));
    assert!(
        !has_unconditional_sort(&plan),
        "Sort must be elided: {plan:?}"
    );
    assert!(!has_topk(&plan));
}

#[test]
fn range_anchor_keeps_sort_for_topk_when_limit_present() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p LIMIT 3";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("p".into())));
    assert!(has_topk(&plan), "Sort+Limit must fuse into TopK: {plan:?}");
    assert!(!has_unconditional_sort(&plan));
}

#[cfg(feature = "cypher")]
#[test]
fn inlist_anchor_elides_sort() {
    let input = "MATCH (v:User) WHERE v.p IN [1, 2, 3] RETURN v ORDER BY v.p";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("p".into())));
    assert!(!has_unconditional_sort(&plan));
}

#[cfg(feature = "cypher")]
#[test]
fn prefix_anchor_elides_sort() {
    let input = "MATCH (v:User) WHERE v.name STARTS WITH 'A' RETURN v ORDER BY v.name";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("name".into())));
    assert!(!has_unconditional_sort(&plan));
}

// ─── Ineligible shapes keep an unconditional Sort and no intent ────────────────

#[test]
fn desc_direction_elides_sort_without_limit() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p DESC";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("p desc".into())));
    assert!(!has_unconditional_sort(&plan));
}

#[test]
fn desc_direction_keeps_sort_for_topk_when_limit_present() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p DESCENDING LIMIT 10";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("p desc".into())));
    assert!(has_topk(&plan));
}

#[test]
fn multiple_sort_items_stay_ineligible() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p, v.q";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(None));
    assert!(has_unconditional_sort(&plan));
}

#[test]
fn distinct_return_stays_ineligible() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN DISTINCT v ORDER BY v.p";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(None));
    assert!(has_unconditional_sort(&plan));
}

#[test]
fn expression_sort_stays_ineligible() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p + 1";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(None));
    assert!(has_unconditional_sort(&plan));
}

#[test]
fn different_property_sort_stays_ineligible() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.q";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(None));
    assert!(has_unconditional_sort(&plan));
}

#[test]
fn missing_anchor_stays_ineligible() {
    // Without index statistics there is no driving IndexScan: leading NodeScan plus
    // residual filter must keep the unconditional Sort.
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p";
    let plan = plan_with_stats(input, &TableStats::default());
    assert!(
        !matches!(plan.ops().first(), Some(PlanOp::IndexScan { .. })),
        "unexpected index anchor: {plan:?}"
    );
    assert_eq!(scan_intent(&plan), None);
    assert!(has_unconditional_sort(&plan));
}

// ─── Explain pins ───────────────────────────────────────────────────────────────

#[test]
fn explain_shows_ordered_intent_on_eligible_scan() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p LIMIT 20";
    let explained = explain_plan(&plan_with_stats(input, &indexed_stats()));
    assert!(
        explained.contains("[ordered asc by p]"),
        "explain must pin ordered delivery: {explained}"
    );
}

#[test]
fn explain_shows_descending_intent_on_eligible_scan() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p DESC LIMIT 20";
    let explained = explain_plan(&plan_with_stats(input, &indexed_stats()));
    assert!(
        explained.contains("[ordered desc by p]"),
        "explain must pin descending delivery: {explained}"
    );
}

#[test]
fn explain_shows_no_order_marker_for_ineligible_scan() {
    let input = "MATCH (v:User) WHERE v.p >= 10 RETURN v ORDER BY v.p DESC, v.name LIMIT 20";
    let explained = explain_plan(&plan_with_stats(input, &indexed_stats()));
    assert!(
        !explained.contains("[ordered"),
        "a two-key sort must not claim ordered delivery: {explained}"
    );
}

// ─── Robustness: parameter/range anchors and subplan boundaries ─────────────────

#[test]
fn parameter_bound_range_anchor_records_intent() {
    let input = "MATCH (v:User) WHERE v.p >= $min RETURN v.p AS p ORDER BY p LIMIT 3";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(
        scan_intent(&plan),
        Some(Some("p".to_string())),
        "a parameterized range anchor is still an eligible leading scan: {plan:?}"
    );
    assert!(!has_unconditional_sort(&plan));
}

#[test]
fn parameter_bound_equality_anchor_records_intent() {
    let input = "MATCH (v:User) WHERE v.p = $id RETURN v.p AS p ORDER BY p LIMIT 3";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_eq!(scan_intent(&plan), Some(Some("p".to_string())));
    assert!(!has_unconditional_sort(&plan));
}

fn plan_has_no_ordered_intent(plan: &PhysicalPlan) -> bool {
    fn walk(ops: &[PlanOp]) -> bool {
        ops.iter().all(|op| match op {
            PlanOp::IndexScan {
                ordered_by_sort, ..
            } => ordered_by_sort.is_none(),
            PlanOp::UseGraph {
                sub_plan: Some(inner),
                ..
            } => walk(inner),
            // Subplans that can host their own pipelines.
            PlanOp::InlineProcedureCall { sub_plan, .. } => walk(sub_plan.ops()),
            PlanOp::HashJoin { left, right, .. } => walk(left) && walk(right),
            _ => true,
        })
    }
    walk(plan.ops())
}

#[test]
fn use_graph_subplan_does_not_fire_eligibility() {
    let input = "USE otherGraph MATCH (v:User) WHERE v.p >= 1 RETURN v.p AS p ORDER BY p LIMIT 3";
    let plan = plan_with_stats(input, &indexed_stats());
    assert!(
        matches!(plan.ops().first(), Some(PlanOp::UseGraph { .. })),
        "focused statement must lead with UseGraph: {:?}",
        plan.ops()
    );
    assert!(
        plan_has_no_ordered_intent(&plan),
        "eligibility must not reach across the UseGraph subplan boundary: {plan:?}"
    );
}

#[test]
fn optional_match_between_scan_and_boundary_blocks_eligibility() {
    let input = "MATCH (v:User) WHERE v.p >= $min OPTIONAL MATCH (v)-[e]->(w) \
                 RETURN v.p AS p ORDER BY p LIMIT 3";
    let plan = plan_with_stats(input, &indexed_stats());
    assert_ne!(
        scan_intent(&plan),
        Some(Some("p".to_string())),
        "OptionalMatch between scan and boundary must veto eligibility: {plan:?}"
    );
}

/// The `Expand` or `ExpandFilter` binding `edge`, with its recorded per-source delivery: the
/// property, with ` desc` after it for a descending one.
fn expand_intent(plan: &PhysicalPlan, edge: &str) -> Option<Option<String>> {
    plan.ops().iter().find_map(|op| match op {
        PlanOp::Expand {
            edge: bound,
            ordered_by,
            ..
        }
        | PlanOp::ExpandFilter {
            edge: bound,
            ordered_by,
            ..
        } if bound.as_ref() == edge => {
            Some(ordered_by.as_ref().map(|delivery| match delivery.order {
                KeyOrder::Ascending => delivery.property.to_string(),
                KeyOrder::Descending => format!("{} desc", delivery.property),
            }))
        }
        _ => None,
    })
}

fn has_top_k(plan: &PhysicalPlan) -> bool {
    plan.ops()
        .iter()
        .any(|op| matches!(op, PlanOp::TopK { .. }))
}

#[test]
fn edge_property_top_k_marks_the_expand_and_keeps_top_k() {
    let plan = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->(p) RETURN p ORDER BY r.at DESC LIMIT 10",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&plan, "r"), Some(Some("at desc".into())));
    assert!(has_top_k(&plan), "sources interleave, so the TopK stays");
    assert!(explain_plan(&plan).contains("[ordered desc by at]"));

    let ascending = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->(p) RETURN p ORDER BY r.at LIMIT 10",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&ascending, "r"), Some(Some("at".into())));
}

#[test]
fn edge_property_order_reaches_through_a_further_hop_only_when_it_binds_the_key() {
    // A timeline: the sort key's edge is the last hop, after a FOLLOWS hop.
    let timeline = plan_with_stats(
        "MATCH (me:User {id: $me})-[:FOLLOWS]->(u)-[r:POSTED]->(p) \
         RETURN p ORDER BY r.at DESC LIMIT 20",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&timeline, "r"), Some(Some("at desc".into())));

    // A hop after the keyed edge multiplies its rows: per-source order no longer holds.
    let after = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->(p)-[:TAGGED]->(t) \
         RETURN t ORDER BY r.at DESC LIMIT 10",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&after, "r"), Some(None));
}

#[test]
fn edge_property_order_is_not_marked_without_a_limit_or_on_an_open_pattern() {
    let unlimited = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->(p) RETURN p ORDER BY r.at DESC",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&unlimited, "r"), Some(None));

    let any_label = plan_with_stats(
        "MATCH (u:User {id: $me})-[r]->(p) RETURN p ORDER BY r.at DESC LIMIT 10",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&any_label, "r"), Some(None));

    let var_len = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->{1,3}(p) RETURN p ORDER BY p.at DESC LIMIT 10",
        &TableStats::default(),
    );
    assert!(
        plan_with_stats(
            "MATCH (u:User {id: $me})-[r:POSTED]->(p) RETURN p ORDER BY r.at DESC, p.id LIMIT 10",
            &TableStats::default(),
        )
        .ops()
        .iter()
        .all(|op| !matches!(
            op,
            PlanOp::Expand {
                ordered_by: Some(_),
                ..
            }
        )),
        "two sort keys are out of scope"
    );
    assert!(var_len.ops().iter().all(|op| !matches!(
        op,
        PlanOp::Expand {
            ordered_by: Some(_),
            ..
        }
    )));
}

#[test]
fn edge_property_order_survives_a_filter_on_the_far_end() {
    // A label on the far end plans an `ExpandFilter`; its filter keeps or drops each edge's row
    // on its own, so the order holds.
    let labeled = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->(p:Post) RETURN p ORDER BY r.at DESC LIMIT 10",
        &TableStats::default(),
    );
    assert!(
        labeled
            .ops()
            .iter()
            .any(|op| matches!(op, PlanOp::ExpandFilter { .. })),
        "{labeled:?}"
    );
    assert_eq!(expand_intent(&labeled, "r"), Some(Some("at desc".into())));
    assert!(explain_plan(&labeled).contains("[ordered desc by at]"));

    let filtered = plan_with_stats(
        "MATCH (u:User {id: $me})-[r:POSTED]->(p) WHERE p.public = true \
         RETURN p ORDER BY r.at LIMIT 10",
        &TableStats::default(),
    );
    assert_eq!(expand_intent(&filtered, "r"), Some(Some("at".into())));
}
