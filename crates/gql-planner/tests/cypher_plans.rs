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
         log(n.age) AS g, stDev(n.age) AS d",
        "MATCH (n:P)-[r]->(m) RETURN UPPER(n.name) AS u, LOWER(n.name) AS l, \
         LABEL(r) AS t, SOURCE(r) AS s, DESTINATION(r) AS e, COLLECT_LIST(m.name) AS names, \
         LN(n.age) AS g, STDDEV_SAMP(n.age) AS d",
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

/// What is new may be given a map, which is set once it is there.
#[test]
fn creates_what_a_map_says() {
    same_plan(
        "CREATE (n:P $map)-[e:K {w: 1}]->(:Q)",
        "INSERT (n:P)-[e:K {w: 1}]->(:Q) SET n += $map",
    );
    same_plan(
        "CREATE (a:P)-[e:K $map]->(a)",
        "INSERT (a:P)-[e:K]->(a) SET e += $map",
    );
    parse_cypher("CREATE (:P $map)").unwrap();
    refused("MERGE (n:P $map)", "written out");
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

/// Operators bind as tightly as Cypher has them: `NOT` above `AND`, comparisons in chains, `^`
/// from the left and below a sign.
#[test]
fn operators_bind_as_in_cypher() {
    let same = |cypher: &str, gql: &str| {
        same_plan(
            &format!("MATCH (n:P) RETURN {cypher} AS v"),
            &format!("MATCH (n:P) RETURN {gql} AS v"),
        );
    };
    same("1 < n.a < 3", "1 < n.a AND n.a < 3");
    same("n.a % 2", "MOD(n.a, 2)");
    same("n.a + n.b % 2", "n.a + MOD(n.b, 2)");
    same("n.a ^ 2", "POWER(n.a, 2)");
    same("n.a ^ 2 ^ 3", "POWER(POWER(n.a, 2), 3)");
    same("n.a * n.b ^ 2", "n.a * POWER(n.b, 2)");
    same("n.a<-2", "n.a < (-2)");
}

/// What a query calls something is no keyword because GQL has the word.
#[test]
fn a_text_is_as_a_regular_expression_says() {
    same_plan(
        "MATCH (n:P) WHERE n.a =~ $as AND n.b RETURN n.a",
        "MATCH (n:P) WHERE regexp_like(n.a, '^(?-s:' || $as || ')$') AND n.b RETURN n.a",
    );
}

#[test]
fn words_of_gql_are_names() {
    same_plan(
        "MATCH (second:P) WITH second.day AS day, second AS list RETURN day, list",
        "MATCH (`second`:P) RETURN `second`.`day` AS `day`, `second` AS `list` \
         NEXT RETURN `day`, `list`",
    );
    same_plan(
        "MATCH path = (a:P)-[:K*1..2]->(b) RETURN path",
        "MATCH DIFFERENT EDGES `path` = (a:P)-[:K]->{1,2}(b) RETURN `path`",
    );
}

#[test]
fn a_semicolon_may_end_it() {
    same_plan("MATCH (n:P) RETURN n;\n", "MATCH (n:P) RETURN n");
    refused("MATCH (n:P) RETURN n; MATCH (n:P) RETURN n", "");
}

#[test]
fn with_keeps_every_name_by_a_star() {
    same_plan(
        "MATCH (n:P) WITH *, n.a AS a RETURN a, n",
        "MATCH (n:P) LET a = n.a RETURN * NEXT RETURN a, n",
    );
    same_plan(
        "MATCH (n:P) RETURN *, n.a AS a",
        "MATCH (n:P) LET a = n.a RETURN *",
    );
}

/// `RETURN *` hands on what is no part of the graph too.
#[test]
fn a_star_keeps_all_that_is_bound() {
    let plan = block(parse("MATCH (n:P) LET a = 1 RETURN * NEXT RETURN n, a").unwrap());
    let told = explain(&plan);
    assert!(told.contains("3. Project(*)"), "{told}");
}

/// `WHERE` after `WITH` reads what the items leave out as well.
#[test]
fn with_filters_by_what_it_leaves_out() {
    same_plan(
        "MATCH (n:P) WITH n.a AS a WHERE n.b = 1 RETURN a",
        "MATCH (n:P) FILTER n.b = 1 RETURN n.a AS a NEXT RETURN a",
    );
}

/// Each side of a `UNION` may have parts of its own.
#[test]
fn unions_may_have_a_with() {
    let plan = block(
        parse_cypher(
            "MATCH (n:P) WITH n.a AS a RETURN a UNION ALL MATCH (n:Q) WITH n.b AS a RETURN a",
        )
        .unwrap(),
    );
    let told = explain(&plan);
    assert!(told.contains('P') && told.contains('Q'), "{told}");
}

/// A query that writes hands on what it says, not every variable.
#[test]
fn a_write_hands_on_what_with_names() {
    let plan = |query: &str| explain(&block(parse_cypher(query).unwrap()));
    plan("CREATE (n:P {a: 1}) WITH n.a AS a RETURN a");
    plan("MATCH (n:P) SET n.a = 1 WITH n RETURN n.a AS a");
    refused("MATCH (n:P) SET n.a = 1 WITH n.b AS b RETURN n MATCH", "");
}

#[test]
fn writes_what_is_no_variable() {
    let first = parse_cypher("MATCH (n:P) WITH collect(n) AS ns DELETE ns[0]").unwrap();
    let told = explain(&block(first));
    assert!(told.contains("Let(__anon_d0)"), "{told}");
    assert!(told.contains("DeleteVertex(__anon_d0)"), "{told}");
    same_plan("MATCH (n:P) SET (n).a = 1", "MATCH (n:P) SET n.a = 1");
    same_plan(
        "MATCH (n:P), (m:Q) SET n = properties(m)",
        "MATCH (n:P), (m:Q) SET n = properties(m)",
    );
}

#[test]
fn a_label_may_have_its_colon_again() {
    same_plan(
        "MATCH DIFFERENT EDGES (a:P)-[r:K|:L]->(b) RETURN r",
        "MATCH DIFFERENT EDGES (a:P)-[r:K|L]->(b) RETURN r",
    );
}

/// A pattern among expressions asks whether there is such a path; `-` between numbers does not.
#[test]
fn a_pattern_is_a_condition() {
    for (cypher, gql) in [
        ("(n)-->()", "(n)->()"),
        ("(n)<--()", "(n)<-()"),
        ("(n)--()", "(n)-()"),
        ("(n)-[:K]->(:Q)", "(n)-[:K]->(:Q)"),
    ] {
        same_plan(
            &format!("MATCH (n:P) WHERE {cypher} RETURN n"),
            &format!("MATCH (n:P) WHERE EXISTS {{ MATCH DIFFERENT EDGES {gql} }} RETURN n"),
        );
    }
    same_plan(
        "MATCH (n:P) WHERE (n.a)-(2) = 1 RETURN n",
        "MATCH (n:P) WHERE (n.a) - (2) = 1 RETURN n",
    );
}

#[test]
fn there_is_one_clock() {
    for clock in ["date()", "date.transaction()", "date.statement()"] {
        same_plan(
            &format!("MATCH (n:P) RETURN {clock} AS d"),
            "MATCH (n:P) RETURN DATE() AS d",
        );
    }
}

#[test]
fn a_path_that_is_made_has_a_name() {
    let plan = |query: &str| explain(&block(parse_cypher(query).unwrap()));
    same_plan(
        "CREATE p = (a:P)-[r:K]->(b:P) RETURN p",
        "INSERT (a:P)-[r:K]->(b:P) LET p = PATH[a, r, b] RETURN p",
    );
    plan("CREATE p = (:P)-[:K]->(:P) RETURN p");
    plan("MERGE p = (:P {a: 1}) RETURN p");
}

/// An edge that two patterns share is read by the second even where nothing after it is.
#[test]
fn a_shared_edge_stays() {
    let kept = |query: &str| {
        let plan = build_block_plan(&block(parse(query).unwrap()), None).unwrap();
        format!("{:?}", plan.ops())
            .matches("emit_edge_binding: true")
            .count()
    };
    let shared = "MATCH (a:P)-[r]->(b) MATCH (c)-[r]->(d) RETURN count(*) AS c";
    assert_eq!(kept(shared), 2);
    let apart = "MATCH (a:P)-[r]->(b) MATCH (c)-[s]->(d) RETURN count(*) AS c";
    assert_eq!(kept(apart), 0);
    let within = "MATCH (a:P)-[r]->(b) OPTIONAL MATCH (c)-[r]->(d) RETURN count(*) AS c";
    assert_eq!(kept(within), 2);
}

/// A node that came by another name is as bound to a `MERGE` as it was.
#[test]
fn a_merge_goes_from_a_node_by_its_new_name() {
    let plan = block(
        parse_cypher("MATCH (a:P) WITH a AS b MERGE (b)-[:K]->(c:Q {x: 1}) RETURN c").unwrap(),
    );
    let told = explain(&plan);
    assert!(told.contains("Merge"), "{told}");
    refused(
        "MATCH (a:P) WITH a AS b MERGE (b:P) RETURN b",
        "`b` is already bound",
    );
}
