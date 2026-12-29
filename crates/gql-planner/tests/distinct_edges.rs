//! `DIFFERENT EDGES` and `TRAIL` lower to `DistinctEdges` over the edges that could repeat.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::parser::parse;
use leaph_gql_planner::{PlanOp, build_block_plan, explain_plan};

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
        refused("MATCH DIFFERENT EDGES (a:P) ((x)-[e]->(y)-[f]->(z)){1,3} (b) RETURN b")
            .contains("that is not one edge")
    );
}

#[test]
fn a_repeated_part_of_one_edge_checks_that() {
    assert_eq!(
        distinct_edges("MATCH TRAIL (a:P) ((x)-[]->(y)){1,3} (b)-[f]->(c) RETURN b"),
        [["__anon_de0", "f"]]
    );
}

/// The lines of the plan that tell of what a path must be, and of filters.
fn explained(gql: &str) -> Vec<String> {
    let block = parse(gql)
        .unwrap()
        .transaction_activity
        .unwrap()
        .body
        .unwrap();
    let plan = explain_plan(&build_block_plan(&block, None).unwrap());
    let lines = plan.lines().filter_map(|line| line.trim().split_once(". "));
    let is_told = |line: &&str| {
        ["Distinct", "HopFilter", "PropertyFilter", "ShortestPath"]
            .iter()
            .any(|op| line.contains(op))
    };
    lines
        .map(|(_, op)| op)
        .filter(is_told)
        .map(ToOwned::to_owned)
        .collect()
}

#[test]
fn a_path_that_comes_to_no_node_twice_is_told_by_its_edges() {
    for (gql, meant) in [
        (
            "MATCH ACYCLIC (a:P)-[]->{1,3}(b)<-[f]-(c) RETURN b",
            "DistinctNodes(a, __anon_de0, f)",
        ),
        (
            "MATCH SIMPLE PATHS (:P)((x)-[e]->(y)){2}(b) RETURN b",
            "DistinctNodes(__anon_dn0, e, ends may meet)",
        ),
    ] {
        assert_eq!(explained(gql), [meant]);
    }
}

#[test]
fn what_is_asked_of_what_is_repeated_is_asked_each_time() {
    for (gql, meant) in [
        (
            "MATCH (a:P)-[k:K WHERE k.x = 1 AND k.y > a.y]->{1,3}(b) RETURN b",
            "HopFilter(k: ()-[k]-(), k.x = Int64(1) AND k.y > a.y)",
        ),
        (
            "MATCH (a:P)-[k:K {x: 1}]->{1,3}(b) RETURN b",
            "HopFilter(k: ()-[k]-(), k.x = Int64(1))",
        ),
        (
            "MATCH (a:P)((u:Q)-[k:K]->(v {x: 2}) WHERE u.y < v.y)*(b) RETURN b",
            "HopFilter(k: (u)-[k]-(v), u IS LABELED Q AND v.x = Int64(2) AND u.y < v.y)",
        ),
        (
            "MATCH (a:P)(-[:K]->(:Q))?(b) RETURN b",
            "HopFilter(__anon_e1: (__anon_near1)-[__anon_e1]-(__anon_far1), __anon_far1 IS LABELED Q)",
        ),
    ] {
        assert_eq!(explained(gql), [meant]);
    }
}

#[test]
fn a_search_asks_it_of_what_it_searches() {
    let told = explained("MATCH ANY 2 TRAIL (a:P)-[k:K WHERE k.x = 1]->*(b) RETURN b");
    let [search, asked] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert!(search.contains("SHORTEST 2, TRAIL"), "{search}");
    assert_eq!(asked, "HopFilter(k: ()-[k]-(), k.x = Int64(1))");
}

#[test]
fn a_search_goes_over_a_part_that_repeats() {
    let gql = "MATCH ALL SHORTEST (a:P)((u)-[k:K]->(v) WHERE u.x < v.x)+(b) RETURN u, b";
    let told = explained(gql);
    let [search, asked] = told.as_slice() else {
        panic!("{told:?}");
    };
    assert!(
        search.contains("(a -[k:K]{1, } ->b, ALL SHORTEST"),
        "{search}"
    );
    assert_eq!(asked, "HopFilter(k: (u)-[k]-(v), u.x < v.x)");
    let groups = ops(gql).into_iter().find_map(|op| {
        if let PlanOp::ShortestPath {
            near_group_var,
            far_group_var,
            ..
        } = op
        {
            Some((near_group_var, far_group_var))
        } else {
            None
        }
    });
    assert_eq!(groups, Some((Some("u".into()), Some("v".into()))));
}

#[test]
fn a_part_that_is_not_repeated_is_as_it_is_without_its_parentheses() {
    let plain = "MATCH (a:P)-[e]->(b WHERE b.x = 1)-[f]->(c) WHERE a.x = b.x RETURN c";
    let parted = "MATCH ((a:P)-[e]->(b))((b WHERE b.x = 1)-[f]->(c)) WHERE a.x = b.x RETURN c";
    let asked = "MATCH ((a:P)-[e]->(b WHERE b.x = 1) WHERE a.x = b.x)-[f]->(c) RETURN c";
    for gql in [parted, asked] {
        assert_eq!(explained(gql), explained(plain));
        assert_eq!(ops(gql).len(), ops(plain).len());
    }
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
