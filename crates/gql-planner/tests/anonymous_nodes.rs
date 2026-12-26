//! Nodes that a pattern leaves anonymous are each a variable of their own.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::parser::parse;
use leaph_gql_planner::build_block_plan;

fn ops(gql: &str) -> String {
    let block = parse(gql)
        .unwrap()
        .transaction_activity
        .unwrap()
        .body
        .unwrap();
    format!("{:?}", build_block_plan(&block, None).unwrap().ops())
}

#[test]
fn an_anonymous_node_is_planned_as_one_with_a_name_of_its_own() {
    for (named, first, second) in [
        ("MATCH (p), (q) RETURN 1 AS one", "0", "0_1"),
        ("MATCH (p:A), (q:B) RETURN 1 AS one", "0", "0_1"),
        // The second is walked from `x`, which is there.
        ("MATCH (p)-[:K]->(x), (q)-[:K]->(x) RETURN x", "0", "2"),
        ("MATCH (p)-[:K]->(x) MATCH (q)-[:K]->(x) RETURN x", "0", "2"),
        (
            "MATCH (x)-[:K]->(p:A), (x)-[:K]->(q:B) RETURN x",
            "2",
            "2_1",
        ),
        (
            "MATCH (p)-[:K]->(x) OPTIONAL MATCH (q)-[:K]->(x) RETURN x",
            "0",
            "2",
        ),
    ] {
        // A space for the name keeps the places of the rest.
        let anonymous = named.replace("(p", "( ").replace("(q", "( ");
        let first = format!("\"__anon_n{first}\"");
        let second = format!("\"__anon_n{second}\"");
        let planned = ops(&anonymous)
            .replace(&second, "\"q\"")
            .replace(&first, "\"p\"");
        assert_eq!(planned, ops(named), "{anonymous}");
    }
}
