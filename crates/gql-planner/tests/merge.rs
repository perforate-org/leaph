//! `MERGE` (Cypher extension) plans to a `Merge` operator: a matcher, the match actions, and the
//! inserts with the create actions.

#![cfg(feature = "opencypher")]
#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, Expr, ExprKind, StatementBlock, ValueType};
use leaph_gql::parser::{parse, parse_cypher};
use leaph_gql::type_check::{Arbiter, PropertySchema};
use leaph_gql_planner::plan::{KeyPart, MergeBy, PhysicalPlan, PlanOp, RowKey};
use leaph_gql_planner::stats::TableStats;
use leaph_gql_planner::wire::{physical_plan_from_wire, physical_plan_to_wire};
use leaph_gql_planner::{build_block_plan, build_block_plan_with_schema, explain_plan};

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

/// Property indexes may lag the writes of earlier rows, so the matcher scans the label even
/// where an index would serve a read.
#[test]
fn the_matcher_reads_without_indexes() {
    let mut stats = TableStats::default();
    stats.label_cardinality.insert("P".to_string(), 10_000);
    stats.indexed_vertex_properties.insert("name".to_string());
    let read = block(parse("MATCH (n:P {name: 'a'}) RETURN n").unwrap());
    let read = explain_plan(&build_block_plan(&read, Some(&stats)).unwrap());
    assert!(read.contains("IndexScan"), "{read}");
    let merge = block(parse_cypher("MERGE (n:P {name: 'a'}) RETURN n").unwrap());
    let merge = explain_plan(&build_block_plan(&merge, Some(&stats)).unwrap());
    assert!(!merge.contains("IndexScan"), "{merge}");
}

/// A plan runs over the graph that `USE` selects, so one of another graph would read or change the
/// wrong one.
#[test]
fn a_graph_named_by_a_clause_is_refused() {
    for (query, clause) in [
        ("MATCH ON g (n) RETURN n", "MATCH ON"),
        ("MATCH (n) OPTIONAL MATCH ON g (m) RETURN n, m", "MATCH ON"),
        ("INSERT INTO g (:P)", "INSERT INTO"),
        ("MATCH (n) INSERT INTO g (n)-[:K]->(:P)", "INSERT INTO"),
    ] {
        let error = build_block_plan(&block(parse(query).unwrap()), None).unwrap_err();
        assert!(error.to_string().contains(clause), "{query}: {error}");
    }
}

/// `RETURN *` plans to a projection of no columns: the same plan would return what is asked not to.
#[test]
fn a_result_without_bindings_is_refused() {
    let query = block(parse("MATCH (n) RETURN NO BINDINGS").unwrap());
    let error = build_block_plan(&query, None).unwrap_err().to_string();
    assert!(error.contains("RETURN NO BINDINGS"), "{error}");
}

/// Its labels have the unique properties `id` and `email`, and `id` is 7 unless it is given.
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn node_property_defaults(&self, labels: &[String]) -> Vec<(String, Expr)> {
        let seven = Expr::new(ExprKind::Literal(Value::Int64(7)));
        let is_kept = labels.iter().any(|label| label == "Kept");
        is_kept
            .then(|| ("id".to_owned(), seven))
            .into_iter()
            .collect()
    }

    fn node_unique_keys(&self, _label: &str) -> Vec<Vec<String>> {
        let keys = [&["id"][..], &["email"], &["first", "last"]];
        keys.map(|key| key.iter().map(|name| (*name).to_owned()).collect())
            .into()
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

fn of_people(query: &str) -> Result<Vec<String>, String> {
    let block = block(parse(query).unwrap());
    let plan = build_block_plan_with_schema(&block, None, &People);
    let plan = plan.map_err(|error| error.to_string())?;
    let wire = physical_plan_to_wire(&plan).unwrap();
    let back = physical_plan_from_wire(&wire).unwrap();
    assert_eq!(steps(&back), steps(&plan), "{query}");
    Ok(steps(&plan))
}

fn steps(plan: &PhysicalPlan) -> Vec<String> {
    let plan = explain_plan(plan);
    let steps = plan.lines().filter(|line| line.starts_with("  "));
    steps.map(|line| line.trim().to_owned()).collect()
}

#[test]
fn an_insert_on_conflict_goes_by_what_no_two_share() {
    let by_id = "NodeScan(p, label=P) -> PropertyFilter(stage=0, 1 predicate)";
    let steps = |query: &str| of_people(query).unwrap();
    let one = steps(
        "INSERT (p:P {id: 1, x: 2}) ON CONFLICT (id) DO UPDATE SET p.x = 3 WHERE p.x < 3 \
         RETURN p.x",
    );
    assert_eq!(
        one[0],
        format!(
            "1. Insert on conflict of (id) Update [{by_id}] \
             OnMatch [Filter(p.x < Int64(3)) -> SetProperties(1 item)] \
             OnCreate [InsertVertex(p, labels=[P], 2 props)]"
        )
    );
    // Each unique property that has a value is looked for.
    let all = steps("INSERT (p:P {x: 2, id: 1, email: 'a'}) ON CONFLICT DO NOTHING RETURN p");
    assert!(all[0].starts_with("1. OptionalMatch"), "{all:?}");
    assert!(
        all[1].starts_with("2. Filter(__conflict0_1 IS NULL"),
        "{all:?}"
    );
    assert!(
        all[2].starts_with("3. Insert on conflict of (id), (email) Skip"),
        "{all:?}"
    );
    assert_eq!(all.len(), 4, "{all:?}");
    // A default is a value, and without any there is nothing to look for.
    let kept = steps("INSERT (p:Kept) ON CONFLICT DO NOTHING RETURN p");
    assert!(
        kept[0].starts_with("1. Insert on conflict of (id) Skip"),
        "{kept:?}"
    );
    let plain = steps("INSERT (p:P {x: 1}) ON CONFLICT DO NOTHING RETURN p.x");
    assert_eq!(plain, steps("INSERT (p:P {x: 1}) RETURN p.x"));
    for (key, none) in [
        ("x", "`x` is none"),
        ("first", "`first` is none"),
        ("id, email", "`id, email` is none"),
        ("first, last, x", "`first, last, x` is none"),
    ] {
        let insert = format!("INSERT (p:P {{x: 1}}) ON CONFLICT ({key}) DO NOTHING");
        let error = of_people(&insert).unwrap_err();
        assert!(error.contains(none), "{error}");
    }
}

#[test]
fn a_key_of_several_properties_is_met_by_all_of_them() {
    let steps = |query: &str| of_people(query).unwrap();
    let insert = "INSERT (p:P {last: 'Lee', x: 2, first: 'Ann'}) ON CONFLICT";
    // Whichever way round they are named.
    for key in ["(first, last)", "(last, first)", ""] {
        let one = steps(&format!("{insert} {key} DO NOTHING RETURN p.x"));
        let begins = "1. Insert on conflict of (first, last) Skip \
                      [NodeScan(p, label=P) -> PropertyFilter(stage=0, 2 predicates)]";
        assert!(one[0].starts_with(begins), "{one:?}");
    }
    // One that is not given is a null, which is like no other.
    let half = steps("INSERT (p:P {first: 'Ann'}) ON CONFLICT (first, last) DO NOTHING RETURN p.x");
    assert_eq!(half, steps("INSERT (p:P {first: 'Ann'}) RETURN p.x"));
}

/// As [`People`], but no two that are `here` have the same `x + 1`, and `id` is worked out of `x`.
struct Told;

impl PropertySchema for Told {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        People.node_property_types(labels)
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        People.node_unique_keys(label)
    }

    fn node_arbiters(&self, _label: &str) -> Vec<Arbiter> {
        vec![Arbiter {
            name: "next".to_owned(),
            parts: vec![after("x")],
            among: Some(Expr::new(ExprKind::Variable("here".to_owned()))),
        }]
    }

    fn node_constraint(&self, _label: &str, name: &str) -> Option<Vec<String>> {
        (name == "email_key").then(|| vec!["email".to_owned()])
    }

    fn node_property_formulas(&self, _label: &str) -> Vec<(String, Expr)> {
        vec![("id".to_owned(), after("x"))]
    }

    fn node_steady_defaults(&self, _labels: &[String]) -> Vec<(String, Expr)> {
        let here = Expr::new(ExprKind::Literal(Value::Bool(true)));
        vec![("here".to_owned(), here)]
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        People.edge_property_types(label)
    }
}

/// One more than `property`.
fn after(property: &str) -> Expr {
    Expr::new(ExprKind::BinaryOp {
        left: Box::new(Expr::new(ExprKind::Variable(property.to_owned()))),
        op: BinaryOp::Add,
        right: Box::new(Expr::int(1)),
    })
}

/// The keys of `Insert on conflict` that `query` goes by, and the variables that they bind.
fn keys(query: &str) -> Result<(Vec<RowKey>, String), String> {
    let block = block(parse(query).unwrap());
    let plan = build_block_plan_with_schema(&block, None, &Told);
    let plan = plan.map_err(|error| error.to_string())?;
    let back = physical_plan_from_wire(&physical_plan_to_wire(&plan).unwrap()).unwrap();
    let keys = back.ops().iter().find_map(|op| {
        let PlanOp::Merge { by, .. } = op else {
            return None;
        };
        let MergeBy::Keys { keys, .. } = by else {
            return None;
        };
        Some(keys.clone())
    });
    Ok((keys.unwrap(), explain_plan(&back)))
}

#[test]
fn an_insert_on_conflict_goes_by_what_tells_some_apart() {
    let given = |property: &str, value: i64| {
        let ExprKind::BinaryOp { op, right, .. } = after(property).kind else {
            unreachable!("a sum");
        };
        Expr::new(ExprKind::BinaryOp {
            left: Box::new(Expr::int(value)),
            op,
            right,
        })
    };
    let next = RowKey {
        parts: vec![KeyPart::Computed(given("x", 4))],
        among: Some(Expr::new(ExprKind::Literal(Value::Bool(true)))),
    };
    let id = RowKey {
        parts: vec![KeyPart::Computed(given("x", 4))],
        among: None,
    };
    let email = RowKey {
        parts: vec![KeyPart::Property("email".into())],
        among: None,
    };
    let insert = "{x: 4, email: 'a'}) ON CONFLICT";
    let (named, plan) = keys(&format!(
        "INSERT (p:P {insert} ON CONSTRAINT next DO NOTHING"
    ))
    .unwrap();
    assert_eq!(named, std::slice::from_ref(&next));
    assert!(plan.contains("[NodeScan(p, label=P)"), "{plan}");
    // A node without a name is looked for by one.
    let (named, plan) = keys(&format!(
        "INSERT (:P {insert} ON CONSTRAINT next DO NOTHING"
    ))
    .unwrap();
    assert_eq!(named, std::slice::from_ref(&next));
    assert!(plan.contains("[NodeScan(__conflict0_0, label=P)"), "{plan}");
    let (named, _) = keys(&format!(
        "INSERT (p:P {insert} ON CONSTRAINT email_key DO NOTHING"
    ))
    .unwrap();
    assert_eq!(named, std::slice::from_ref(&email));
    // What is given goes before what the host would give.
    let apart = "INSERT (p:P {x: 4, here: FALSE, email: 'a'}) ON CONFLICT ON CONSTRAINT next";
    let (named, _) = keys(&format!("{apart} DO NOTHING")).unwrap();
    let given = named.first().and_then(|key| key.among.as_ref());
    let not = Expr::new(ExprKind::Literal(Value::Bool(false)));
    assert_eq!(given, Some(&not));
    let (any, plan) = keys(&format!("INSERT (p:P {insert} DO NOTHING")).unwrap();
    assert_eq!(any, [id, email, next]);
    for variable in ["(p, ", "(__conflict0_1, ", "(__conflict0_2, "] {
        assert!(plan.contains(variable), "{plan}");
    }
    let none = keys(&format!(
        "INSERT (p:P {insert} ON CONSTRAINT last DO NOTHING"
    ))
    .unwrap_err();
    assert!(none.contains("`last` is none"), "{none}");
}
