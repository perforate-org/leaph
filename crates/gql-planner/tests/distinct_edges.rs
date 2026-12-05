//! `DIFFERENT EDGES` and `TRAIL` lower to `DistinctEdges` over the edges that could repeat.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::parser::parse;
use leaph_gql_planner::{PlanOp, build_block_plan};

fn ops(gql: &str) -> Vec<PlanOp> {
    let block = parse(gql)
        .unwrap()
        .transaction_activity
        .unwrap()
        .body
        .unwrap();
    build_block_plan(&block, None).unwrap().ops().to_vec()
}

/// The edge lists of the plan's `DistinctEdges` operators, nested ones included.
fn distinct_edges(gql: &str) -> Vec<Vec<String>> {
    fn walk(ops: &[PlanOp], out: &mut Vec<Vec<String>>) {
        for op in ops {
            if let PlanOp::DistinctEdges { edges } = op {
                out.push(edges.iter().map(ToString::to_string).collect());
            }
            if let PlanOp::OptionalMatch { sub_plan } = op {
                walk(sub_plan, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&ops(gql), &mut out);
    out
}

fn refused(gql: &str) -> String {
    let block = parse(gql)
        .unwrap()
        .transaction_activity
        .unwrap()
        .body
        .unwrap();
    build_block_plan(&block, None).unwrap_err().to_string()
}

#[test]
fn different_edges_checks_every_edge_that_could_repeat() {
    assert_eq!(
        distinct_edges("MATCH DIFFERENT EDGES (a:P)-[r]->(b)-[s]->(c) RETURN c"),
        [["r", "s"]]
    );
    assert_eq!(
        distinct_edges("MATCH DIFFERENT EDGES (a:P)-[]->(b)-[s]->(c) RETURN c"),
        [["__anon_de0", "s"]]
    );
}

#[test]
fn edges_whose_labels_cannot_meet_need_no_check() {
    assert!(distinct_edges("MATCH DIFFERENT EDGES (a:P)-[:K]->(b)-[:L]->(c) RETURN c").is_empty());
    assert_eq!(
        distinct_edges("MATCH DIFFERENT EDGES (a:P)-[r:K]->(b)-[s:L|K]->(c)-[t:M]->(d) RETURN d"),
        [["r", "s"]]
    );
}

#[test]
fn a_quantified_edge_checks_its_own_group() {
    assert_eq!(
        distinct_edges("MATCH DIFFERENT EDGES (a:P)-[e:K]->{1,3}(b) RETURN b"),
        [["e"]]
    );
    assert!(distinct_edges("MATCH DIFFERENT EDGES (a:P)-[e:K]->{1}(b) RETURN b").is_empty());
}

#[test]
fn one_variable_bound_twice_is_listed_twice() {
    assert_eq!(
        distinct_edges("MATCH DIFFERENT EDGES (a:P)-[r]->(b)-[r]->(c) RETURN c"),
        [["r", "r"]]
    );
}

#[test]
fn trail_checks_each_path_on_its_own() {
    assert_eq!(
        distinct_edges("MATCH TRAIL (a:P)-[e:K]->{1,3}(b), (b)-[f:K]->(c) RETURN c"),
        [["e"]]
    );
}

#[test]
fn optional_match_checks_inside_its_sub_plan() {
    assert_eq!(
        distinct_edges("MATCH (a:P) OPTIONAL MATCH DIFFERENT EDGES (a)-[r]->(b)-[s]->(c) RETURN c"),
        [["r", "s"]]
    );
}

#[test]
fn shapes_it_cannot_check_are_refused() {
    assert!(
        refused("MATCH DIFFERENT EDGES (a:P) ((x)-[e]->(y)){1,3} (b) RETURN b")
            .contains("quantified parenthesized path")
    );
}

/// The edges the operator compares stay bound: the expands that bind them emit their edge
/// even when nothing after the match reads it.
#[test]
fn compared_edges_stay_bound() {
    let emitted: Vec<bool> = ops("MATCH DIFFERENT EDGES (a:P)-[r:K]->(b)-[s:K]->(c) RETURN a")
        .iter()
        .filter_map(|op| {
            if let PlanOp::Expand {
                emit_edge_binding, ..
            }
            | PlanOp::ExpandFilter {
                emit_edge_binding, ..
            } = op
            {
                Some(*emit_edge_binding)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(emitted, [true, true]);
}
