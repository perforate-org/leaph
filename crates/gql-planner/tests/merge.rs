//! `MERGE` (Cypher extension) plans to a `Merge` operator: a matcher, the match actions, and the
//! inserts with the create actions.

#![cfg(feature = "opencypher")]
#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::StatementBlock;
use leaph_gql::parser::{parse, parse_cypher};
use leaph_gql_planner::{build_block_plan, explain_plan};

fn block(program: leaph_gql::ast::GqlProgram) -> StatementBlock {
    program.transaction_activity.unwrap().body.unwrap()
}

fn explain(block: &StatementBlock) -> String {
    explain_plan(&build_block_plan(block, None).unwrap())
}

fn cypher(query: &str) -> String {
    explain(&block(parse_cypher(query).unwrap()))
}

#[test]
fn a_node_merge_matches_or_inserts_it() {
    let plan = cypher("MERGE (n:P {name: 'a'}) ON CREATE SET n.new = TRUE RETURN n");
    assert!(
        plan.contains(
            "Merge [NodeScan(n, label=P) -> PropertyFilter(stage=0, 1 predicate)] OnMatch [] \
             OnCreate [InsertVertex(n, labels=[P], 1 prop) -> SetProperties(1 item)]"
        ),
        "{plan}"
    );
}

#[test]
fn bound_endpoints_are_matched_not_inserted() {
    let plan = cypher(
        "MATCH (a:P {name: 'a'}), (b:P {name: 'b'}) \
         MERGE (a)-[r:K]->(b) ON CREATE SET r.since = 1 ON MATCH SET r.seen = TRUE RETURN r",
    );
    assert!(
        plan.contains(
            "Merge [Expand(a -[r:K] b)] OnMatch [SetProperties(1 item)] \
             OnCreate [InsertEdge(a -[r:K]-> b, 0 props) -> SetProperties(1 item)]"
        ),
        "{plan}"
    );
}

#[test]
fn gql_reads_merge_as_the_cypher_extension() {
    let query = "MATCH (a:P) MERGE (a)-[:K]->(b:Q {id: 1}) ON MATCH SET b.hits = 1 RETURN b";
    assert_eq!(explain(&block(parse(query).unwrap())), cypher(query));
}

#[test]
fn a_bound_edge_cannot_be_merged() {
    let error = build_block_plan(
        &block(parse_cypher("MATCH (a)-[r:K]->(b) MERGE (a)-[r:K]->(b)").unwrap()),
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("already bound edge variable `r`"), "{error}");
}
