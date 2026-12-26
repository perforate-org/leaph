//! A path is walked from a node that the rows have already, whichever way it is written.

#![expect(
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::parser::parse;
use leaph_gql_planner::{PhysicalPlan, PlanOp, build_block_plan};

fn planned(query: &str) -> PhysicalPlan {
    let program = parse(query).expect("the query parses");
    let body = program
        .transaction_activity
        .and_then(|activity| activity.body);
    build_block_plan(&body.expect("a statement"), None).expect("the query is planned")
}

/// The nodes that `ops` scan for and the walks, each from where to where.
fn told(ops: &[PlanOp]) -> String {
    let mut walks = Vec::new();
    for op in ops {
        #[expect(clippy::wildcard_enum_match_arm, reason = "only these find rows here")]
        match op {
            PlanOp::NodeScan { variable, .. } => walks.push(format!("({variable})")),
            PlanOp::Expand {
                src,
                dst,
                direction,
                ..
            }
            | PlanOp::ExpandFilter {
                src,
                dst,
                direction,
                ..
            } => walks.push(format!("{src} {direction:?} {dst}")),
            PlanOp::OptionalMatch { sub_plan } => walks.push(format!("[{}]", told(sub_plan))),
            _ => {}
        }
    }
    walks.join(", ")
}

#[test]
fn a_walk_begins_with_the_node_that_is_there() {
    for (query, wanted) in [
        (
            "MATCH (c:C) MATCH (p:P)-[:K]->(c) RETURN p",
            "(c), c PointingLeft p",
        ),
        (
            "MATCH (c:C) MATCH (p)<-[:K]-(c) RETURN p",
            "(c), c PointingRight p",
        ),
        (
            "MATCH (c:C) MATCH (p)~[:K]~>(c) RETURN p",
            "(c), c LeftOrUndirected p",
        ),
        (
            "MATCH (c:C) MATCH (p)<~[:K]~(c) RETURN p",
            "(c), c UndirectedOrRight p",
        ),
        (
            "MATCH (c:C) MATCH (p)~[:K]~(q)-[:K]-(c) RETURN p",
            "(c), c AnyDirection q, q Undirected p",
        ),
        // It goes both ways from a node in the middle.
        (
            "MATCH (c:C) MATCH (p)-[:K]->(c)-[:K]->(q)-[:K]->(r) RETURN p, r",
            "(c), c PointingLeft p, c PointingRight q, q PointingRight r",
        ),
        // One that begins with such a node goes on as it is written.
        (
            "MATCH (a), (b) MATCH (a)-[:K]->(x)-[:K]->(b) RETURN x",
            "a PointingRight x, x PointingRight b",
        ),
        ("MATCH (p)-[:K]->(c) RETURN p", "(p), p PointingRight c"),
        (
            "MATCH (c) OPTIONAL MATCH (p)-[:K]->(c) RETURN p",
            "(c), [c PointingLeft p]",
        ),
        (
            "MATCH (c) MATCH (p)-[:K]->{1,3}(c) RETURN p",
            "(c), c PointingLeft p",
        ),
        // The edges of a walk are a list in its order.
        (
            "MATCH (c) MATCH (p)-[k:K]->{1,3}(c) RETURN k",
            "(c), (p), p PointingRight c",
        ),
        // What an edge is asked for by is found first.
        (
            "MATCH (c) MATCH (p)-[k:K WHERE k.n = p.n]->(c) RETURN p",
            "(c), (p), p PointingRight c",
        ),
        (
            "MATCH (c) MATCH (p)-[k:K WHERE k.n = c.n]->(c) RETURN p",
            "(c), c PointingLeft p",
        ),
        (
            "MATCH (c) MATCH ANY SHORTEST (p)-[:K]->{1,3}(c) RETURN p",
            "(c), (p)",
        ),
    ] {
        assert_eq!(told(planned(query).ops()), wanted, "{query}");
    }
}

#[test]
fn a_node_in_the_middle_is_checked_once() {
    let checks = |query: &str| {
        let plan = format!("{:?}", planned(query).ops());
        plan.matches("IsLabeled").count()
    };
    assert_eq!(
        checks("MATCH (c) MATCH (c:C)-[:K]->(p) RETURN p"),
        checks("MATCH (c) MATCH (p)-[:K]->(c:C)-[:K]->(q) RETURN p")
    );
}
