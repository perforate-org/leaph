//! A Cypher query plans exactly as the GQL that means the same.

#![cfg(feature = "opencypher")]
#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{PropertyMapWrite, StatementBlock};
use leaph_gql::parser::{parse, parse_cypher};
use leaph_gql_planner::plan::{PlanOp, SetPlanItem};
use leaph_gql_planner::{PropertyNameUse, build_block_plan, explain_plan};

fn block(program: leaph_gql::ast::GqlProgram) -> StatementBlock {
    program.transaction_activity.unwrap().body.unwrap()
}

fn explain(block: &StatementBlock) -> String {
    explain_plan(&build_block_plan(block, None).unwrap())
}

/// `cypher` plans exactly as `gql` does.
fn same_plan(cypher: &str, gql: &str) {
    let from_cypher = block(parse_cypher(cypher).unwrap());
    let from_gql = block(parse(gql).unwrap());
    assert_eq!(explain(&from_cypher), explain(&from_gql), "{cypher}");
}

/// `cypher` is refused with an error that says `why`.
fn refused(cypher: &str, why: &str) {
    let error = parse_cypher(cypher).unwrap_err().to_string();
    assert!(error.contains(why), "{cypher}: {error}");
}

#[test]
fn reads_the_landing_page_query() {
    same_plan(
        "MATCH (t:Team {name: 'Platform'})<-[:BELONGS_TO]-(p:Person)-[:OWNS]->(d:Document)
         WHERE d.is_public = true
         SEARCH d IN (VECTOR INDEX document_embedding FOR $query LIMIT 5) SCORE AS similarity
         RETURN elementId(d) AS document_id, d.title AS title, similarity
         ORDER BY similarity DESC",
        "MATCH (t:Team {name: 'Platform'})<-[:BELONGS_TO]-(p:Person)-[:OWNS]->(d:Document)
         WHERE d.is_public = TRUE
         SEARCH d IN (VECTOR INDEX document_embedding FOR $query LIMIT 5) SCORE AS similarity
         RETURN ELEMENT_ID(d) AS document_id, d.title AS title, similarity
         ORDER BY similarity DESC",
    );
}

#[test]
fn spells_edges_the_cypher_way() {
    same_plan(
        "MATCH (a:P)-->(b)<--(c)--(d) RETURN d",
        "MATCH DIFFERENT EDGES (a:P)->(b)<-(c)-(d) RETURN d",
    );
    same_plan("MATCH (a:P)<-->(b) RETURN b", "MATCH (a:P)<->(b) RETURN b");
    same_plan(
        "MATCH (a:P)-[r:K|L]-(b) RETURN r",
        "MATCH (a:P)-[r:K|L]-(b) RETURN r",
    );
}

#[test]
fn reads_variable_length_ranges() {
    same_plan(
        "MATCH (a:P)-[:K*1..3]->(b) RETURN b",
        "MATCH DIFFERENT EDGES (a:P)-[:K]->{1,3}(b) RETURN b",
    );
    same_plan(
        "MATCH (a:P)-[:K*]->(b) RETURN b",
        "MATCH DIFFERENT EDGES (a:P)-[:K]->{1,}(b) RETURN b",
    );
    same_plan(
        "MATCH (a:P)-[:K*2]->(b) RETURN b",
        "MATCH DIFFERENT EDGES (a:P)-[:K]->{2}(b) RETURN b",
    );
    same_plan(
        "MATCH (a:P)-[:K*..4]->(b) RETURN b",
        "MATCH DIFFERENT EDGES (a:P)-[:K]->{1,4}(b) RETURN b",
    );
    same_plan(
        "MATCH (a:P)-[:K*0..]->(b) RETURN b",
        "MATCH DIFFERENT EDGES (a:P)-[:K]->{0,}(b) RETURN b",
    );
}

#[test]
fn never_binds_one_relationship_twice() {
    same_plan(
        "MATCH (a:P)-[r]->(b)-[s]->(c) RETURN c",
        "MATCH DIFFERENT EDGES (a:P)-[r]->(b)-[s]->(c) RETURN c",
    );
    // A query may still ask for repeatable elements.
    same_plan(
        "MATCH REPEATABLE ELEMENTS (a:P)-[r]->(b)-[s]->(c) RETURN c",
        "MATCH (a:P)-[r]->(b)-[s]->(c) RETURN c",
    );
    let plan = block(parse_cypher("MATCH (a:P)-[r]->(b)-[s]->(c) RETURN c").unwrap());
    assert!(explain(&plan).contains("DistinctEdges(r, s)"));
}

#[test]
fn reads_shortest_paths() {
    same_plan(
        "MATCH p = shortestPath((a:P {name: 'a'})-[:K*]->(b:P {name: 'b'})) RETURN p",
        "MATCH p = ANY SHORTEST (a:P {name: 'a'})-[:K]->{1,}(b:P {name: 'b'}) RETURN p",
    );
}

#[test]
fn joins_labels_with_colons() {
    same_plan("MATCH (n:A:B) RETURN n", "MATCH (n:A&B) RETURN n");
    same_plan(
        "MATCH (n:A) WHERE n:B:C RETURN n",
        "MATCH (n:A) WHERE n:B&C RETURN n",
    );
}

#[test]
fn reads_double_quoted_strings() {
    same_plan(
        r#"MATCH (n:P {name: "it's"}) RETURN n"#,
        "MATCH (n:P {name: 'it''s'}) RETURN n",
    );
}

#[test]
fn chains_with_as_next() {
    same_plan(
        "MATCH (n:P) WITH n.city AS city, count(*) AS c WHERE c > 1
         RETURN city, c ORDER BY c DESC SKIP 1 LIMIT 10",
        "MATCH (n:P) RETURN n.city AS city, count(*) AS c
         NEXT FILTER c > 1 RETURN city, c ORDER BY c DESC OFFSET 1 LIMIT 10",
    );
    same_plan(
        "MATCH (n:P) WITH n MATCH (n)-[:K]->(m) RETURN m",
        "MATCH (n:P) RETURN n NEXT MATCH (n)-[:K]->(m) RETURN m",
    );
}

#[test]
fn unwinds_as_for() {
    same_plan(
        "UNWIND [1, 2, 3] AS x RETURN x",
        "FOR x IN [1, 2, 3] RETURN x",
    );
}

#[test]
fn joins_unions() {
    same_plan(
        "MATCH (n:P) RETURN n.a AS a UNION ALL MATCH (n:Q) RETURN n.a AS a",
        "MATCH (n:P) RETURN n.a AS a UNION ALL MATCH (n:Q) RETURN n.a AS a",
    );
    same_plan(
        "MATCH (n:P) RETURN n.a AS a UNION MATCH (n:Q) RETURN n.a AS a",
        "MATCH (n:P) RETURN n.a AS a UNION MATCH (n:Q) RETURN n.a AS a",
    );
}

#[test]
fn renames_functions() {
    same_plan(
        "MATCH (n:P)-[r]->(m) RETURN toUpper(n.name) AS u, toLower(n.name) AS l, \
         type(r) AS t, startNode(r) AS s, endNode(r) AS e, collect(m.name) AS names, \
         toInteger(n.age) AS i, toString(n.age) AS s2, toFloat(n.age) AS f",
        "MATCH (n:P)-[r]->(m) RETURN UPPER(n.name) AS u, LOWER(n.name) AS l, \
         LABEL(r) AS t, SOURCE(r) AS s, DESTINATION(r) AS e, COLLECT_LIST(m.name) AS names, \
         CAST(n.age AS INT) AS i, CAST(n.age AS STRING) AS s2, CAST(n.age AS FLOAT) AS f",
    );
}

#[test]
fn creates_as_insert() {
    same_plan(
        "MATCH (a:P {name: 'a'}), (b:P {name: 'b'}) CREATE (a)-[:K {w: 1}]->(b)",
        "MATCH (a:P {name: 'a'}), (b:P {name: 'b'}) INSERT (a)-[:K {w: 1}]->(b)",
    );
    same_plan("CREATE (n:P:Q {name: 'a'})", "INSERT (n:P&Q {name: 'a'})");
}

#[test]
fn sets_removes_and_deletes() {
    same_plan(
        "MATCH (n:P) SET n.a = 1, n += {b: 2, c: 'x'}, n:Q:R",
        "MATCH (n:P) SET n.a = 1, n.b = 2, n.c = 'x', n:Q, n:R",
    );
    same_plan("MATCH (n:P) SET n = {a: 1}", "MATCH (n:P) SET n = {a: 1}");
    same_plan("MATCH (n:P) SET n += $map", "MATCH (n:P) SET n += $map");
    same_plan("MATCH (n:P) SET n += {b: 2}", "MATCH (n:P) SET n += {b: 2}");
    same_plan(
        "MATCH (n:P) REMOVE n.a, n:Q:R",
        "MATCH (n:P) REMOVE n.a, n:Q, n:R",
    );
    same_plan("MATCH (n:P) DETACH DELETE n", "MATCH (n:P) DETACH DELETE n");
    same_plan("MATCH (n:P) DELETE n", "MATCH (n:P) DELETE n");
}

#[test]
fn refuses_what_it_does_not_read() {
    refused("CALL db.labels()", "CALL");
    refused("MATCH (n) FOREACH (x IN [1] | SET n.a = x)", "FOREACH");
    refused("MATCH (n) RETURN id(n)", "elementId");
    refused("MATCH (n:P)", "must end with RETURN");
    refused(
        "MATCH (n:P) WITH n RETURN n UNION MATCH (n:Q) RETURN n",
        "WITH inside a UNION",
    );
    refused("MATCH (n:P*2) RETURN n", "not a node");
}

#[test]
fn plans_a_create_that_returns() {
    let program = parse_cypher("CREATE (n:P {name: 'a'}) RETURN n.name AS name").unwrap();
    explain(&block(program));
}

#[test]
fn keeps_line_and_block_comments() {
    same_plan(
        "// people\nMATCH (n:P) /* all of them */ RETURN n",
        "MATCH (n:P) RETURN n",
    );
}

/// `SET v += map` merges a map value into the properties: a map literal sets each property it
/// names, any other map value stays one item that keeps the properties it does not name.
#[test]
fn merging_properties_keeps_the_others() {
    let ops = |query: &str| {
        let plan = build_block_plan(&block(parse(query).unwrap()), None).unwrap();
        plan.ops()
            .iter()
            .find_map(|op| {
                if let PlanOp::SetProperties { items } = op {
                    return Some(items.clone());
                }
                None
            })
            .unwrap()
    };
    assert!(matches!(
        ops("MATCH (n:P) SET n += $map").as_slice(),
        [SetPlanItem::AllProperties {
            write: PropertyMapWrite::Merge,
            ..
        }]
    ));
    assert!(matches!(
        ops("MATCH (n:P) SET n = {a: 1}").as_slice(),
        [SetPlanItem::AllProperties {
            write: PropertyMapWrite::Replace,
            ..
        }]
    ));
    assert!(matches!(
        ops("MATCH (n:P) SET n += {a: 1, b: 2}").as_slice(),
        [SetPlanItem::Property { .. }, SetPlanItem::Property { .. }]
    ));
}

/// A list comprehension or list predicate binds its element variable in its body only: the
/// variable is not a row variable the plan must bind, and Cypher reads them as GQL does.
#[test]
fn list_comprehensions_bind_their_element_variable() {
    same_plan(
        "MATCH (n:P) WHERE any(x IN n.l WHERE x > 1) RETURN [x IN n.l WHERE x > 1 | x * 2] AS d",
        "MATCH (n:P) WHERE any(x IN n.l WHERE x > 1) RETURN [x IN n.l WHERE x > 1 | x * 2] AS d",
    );
    let comprehension = leaph_gql::parser::parse_expr("[x IN $l WHERE x > y | x + z]").unwrap();
    assert_eq!(
        leaph_gql_planner::collect_expr_variables(&comprehension),
        ["y", "z"]
    );
    let predicate = leaph_gql::parser::parse_expr("all(x IN x.l WHERE x > 1)").unwrap();
    assert_eq!(leaph_gql_planner::collect_expr_variables(&predicate), ["x"]);
    let validate = |query: &str| leaph_gql::validate::validate(&parse(query).unwrap());
    assert!(validate("MATCH (n:P) RETURN [x IN n.l WHERE x > n.k | x] AS v").is_ok());
    assert!(validate("MATCH (n:P) RETURN [x IN n.l | y] AS v").is_err());
    assert!(validate("MATCH (n:P) RETURN all(x IN n.l WHERE x > 1) AS v, x AS w").is_err());
}

/// `reduce` binds its accumulator and element in its step only; its initial value and list are
/// read in the enclosing scope.
#[test]
fn reduce_binds_its_accumulator_and_element() {
    same_plan(
        "MATCH (n:P) RETURN reduce(acc = 0, x IN n.l | acc + x) AS t",
        "MATCH (n:P) RETURN reduce(acc = 0, x IN n.l | acc + x) AS t",
    );
    let reduce =
        leaph_gql::parser::parse_expr("reduce(acc = a, x IN acc.l | acc + x * k)").unwrap();
    assert_eq!(
        leaph_gql_planner::collect_expr_variables(&reduce),
        ["a", "acc", "k"]
    );
    let validate = |query: &str| leaph_gql::validate::validate(&parse(query).unwrap());
    assert!(validate("MATCH (n:P) RETURN reduce(s = 0, x IN n.l | s + x) AS t").is_ok());
    assert!(validate("MATCH (n:P) RETURN reduce(s = x, x IN n.l | s + x) AS t").is_err());
}

/// Cypher's string and list functions keep their names, so a Cypher call plans as the GQL one.
#[test]
fn reads_string_and_list_functions() {
    same_plan(
        "MATCH (n:P) RETURN replace(n.s, 'a', 'b') AS r, split(n.s, ',') AS s,
         substring(n.s, 1, 2) AS u, reverse(n.l) AS v, keys(n) AS k, properties(n) AS p,
         range(0, 10, 2) AS g, head(n.l) AS h, last(n.l) AS l, tail(n.l) AS t",
        "MATCH (n:P) RETURN replace(n.s, 'a', 'b') AS r, split(n.s, ',') AS s,
         substring(n.s, 1, 2) AS u, reverse(n.l) AS v, keys(n) AS k, properties(n) AS p,
         range(0, 10, 2) AS g, head(n.l) AS h, last(n.l) AS l, tail(n.l) AS t",
    );
    let names = |query: &str| {
        build_block_plan(&block(parse(query).unwrap()), None)
            .unwrap()
            .property_uses()
            .names
    };
    assert_eq!(
        names("MATCH (n:P) RETURN keys(n) AS k"),
        PropertyNameUse::Every
    );
    assert_eq!(
        names("MATCH (n:P) FILTER size(properties(n)) > 0 RETURN n.a AS a"),
        PropertyNameUse::Every
    );
    assert_eq!(
        names("MATCH (n:P) RETURN head(n.l) AS h"),
        PropertyNameUse::Listed
    );
    let wrong = parse_cypher("MATCH (n:P) RETURN head(n.l, 1) AS h").unwrap();
    let error = leaph_gql::validate::validate(&wrong)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("head() takes 1 argument(s), got 2"),
        "{error}"
    );
}
