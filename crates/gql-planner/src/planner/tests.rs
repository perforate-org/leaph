use leaph_gql::parser;

use super::{
    PlanOp, PlannerError, build_block_plan, build_block_plan_with_schema_and_options,
    build_statement_plan,
};
use crate::path_extensions::{PlanBuildOptions, REJECTING_PATH_EXTENSION_HANDLER};
use crate::stats::TableStats;

fn parse_block(input: &str) -> leaph_gql::ast::StatementBlock {
    let program = parser::parse(input).expect("query should parse");
    program
        .transaction_activity
        .expect("transaction activity")
        .body
        .expect("statement block")
}

#[test]
fn plans_delete_edge_when_binding_was_introduced_by_expand() {
    let block = parse_block("MATCH (a)-[e]->(b) DELETE e");
    let plan = build_block_plan(&block, None).expect("plan should build");
    assert!(
        plan.ops
            .iter()
            .any(|op| matches!(op, PlanOp::DeleteEdge { variable } if variable.as_ref() == "e"))
    );
}

#[test]
fn keeps_delete_vertex_for_node_binding() {
    let block = parse_block("MATCH (a:User) DELETE a");
    let plan = build_block_plan(&block, None).expect("plan should build");
    assert!(
        plan.ops
            .iter()
            .any(|op| matches!(op, PlanOp::DeleteVertex { variable } if variable.as_ref() == "a"))
    );
}

#[test]
fn block_plan_with_options_uses_stats_for_next_chain_cost_estimates() {
    let mut stats = TableStats::default();
    stats.label_cardinality.insert("A".to_string(), 100);
    stats.label_cardinality.insert("B".to_string(), 200);
    let block = parse_block("MATCH (a:A) RETURN a NEXT MATCH (b:B) RETURN b");

    let with_stats = build_block_plan_with_schema_and_options(
        &block,
        &leaph_gql::type_check::NoSchema,
        PlanBuildOptions {
            stats: Some(&stats),
            path_extensions: &REJECTING_PATH_EXTENSION_HANDLER,
        },
    )
    .expect("plan should build");

    let no_stats = build_block_plan_with_schema_and_options(
        &block,
        &leaph_gql::type_check::NoSchema,
        PlanBuildOptions {
            stats: None,
            path_extensions: &REJECTING_PATH_EXTENSION_HANDLER,
        },
    )
    .expect("plan should build without stats");

    // If options.stats is ignored, the two plans would have identical estimates.
    assert_ne!(
        with_stats.annotations.optimizer.estimated_cost,
        no_stats.annotations.optimizer.estimated_cost,
        "NEXT-chain cost estimate must differ when label cardinalities are supplied"
    );
    assert_ne!(
        with_stats.annotations.optimizer.estimated_rows,
        no_stats.annotations.optimizer.estimated_rows,
        "NEXT-chain row estimate must differ when label cardinalities are supplied"
    );

    // Concrete sanity checks against the supplied cardinalities.
    assert_eq!(
        with_stats.annotations.optimizer.estimated_rows,
        Some(200.0),
        "final row estimate should come from the second scan label B (cardinality 200)"
    );
}

#[test]
fn next_insert_edge_reuses_matched_vertices() {
    let block = parse_block(
        "MATCH (a:BindNextUser {id: 'alice'}), (b:BindNextUser {id: 'bob'}) RETURN a NEXT INSERT (a)-[:BIND_NEXT_FOLLOWS]->(b)",
    );
    let plan = build_block_plan(&block, None).expect("plan should build");

    // The edge must reference the matched vertices directly.
    assert!(
        plan.ops.iter().any(|op| matches!(
            op,
            PlanOp::InsertEdge { src, dst, .. } if src.as_ref() == "a" && dst.as_ref() == "b"
        )),
        "plan must insert an edge between the matched vertices"
    );

    // Neither endpoint should be recreated as a new vertex.
    assert!(
        !plan.ops.iter().any(|op| matches!(
            op,
            PlanOp::InsertVertex { variable: Some(v), .. } if v.as_ref() == "a" || v.as_ref() == "b"
        )),
        "matched vertex endpoints must not be re-inserted"
    );

    // The boundary projection must retain the non-returned destination binding.
    let project = plan
        .ops
        .iter()
        .find_map(|op| match op {
            PlanOp::Project { columns, .. } => Some(columns),
            _ => None,
        })
        .expect("prior statement should end with a Project");
    assert!(
        project.iter().any(|col| matches!(
            &col.expr.kind,
            leaph_gql::ast::ExprKind::Variable(v) if v.as_str() == "b"
        )),
        "boundary projection must preserve the hidden vertex binding for b"
    );
}

#[test]
fn disconnected_match_paths_use_cartesian_product() {
    // Two independent paths in one MATCH must be combined with a CartesianProduct,
    // not emitted as sequential leading scans, so federated execution can run the plan
    // without requiring a multi-variable seed relation.
    let block = parse_block(
        "MATCH (a:Post {id: 'a'}), (b:Topic {id: 'b'}) RETURN a NEXT INSERT (a)-[:TAGGED]->(b)",
    );
    let plan = build_block_plan(&block, None).expect("plan should build");

    // The very first op must be a CartesianProduct wrapping the two independent scans.
    assert!(
        matches!(plan.ops.first(), Some(PlanOp::CartesianProduct { .. })),
        "disconnected MATCH paths must start with a CartesianProduct, got {:?}",
        plan.ops.first()
    );

    // Both scans must still exist inside the product arms.
    let mut found_a = false;
    let mut found_b = false;
    for op in &plan.ops {
        if let PlanOp::CartesianProduct { left, right } = op {
            for child in left.iter().chain(right.iter()) {
                if let PlanOp::NodeScan {
                    variable, label, ..
                } = child
                {
                    if variable.as_ref() == "a"
                        && label.as_ref().is_some_and(|l| l.name.as_ref() == "Post")
                    {
                        found_a = true;
                    }
                    if variable.as_ref() == "b"
                        && label.as_ref().is_some_and(|l| l.name.as_ref() == "Topic")
                    {
                        found_b = true;
                    }
                }
            }
        }
    }
    assert!(found_a, "CartesianProduct must contain NodeScan for a");
    assert!(found_b, "CartesianProduct must contain NodeScan for b");

    // The insert still references both matched vertices.
    assert!(
        plan.ops.iter().any(|op| matches!(
            op,
            PlanOp::InsertEdge { src, dst, .. } if src.as_ref() == "a" && dst.as_ref() == "b"
        )),
        "InsertEdge must reference the matched endpoints"
    );
}

#[test]
fn next_call_before_insert_reuses_matched_vertex() {
    let block = parse_block(
        "MATCH (a:BindNextUser {id: 'alice'}) RETURN a NEXT CALL GLEAPH.FINALIZE_FORWARD_EDGE_SPAN(a) RETURN a NEXT INSERT (a)-[:BIND_NEXT_FOLLOWS]->(a)",
    );
    let plan = build_block_plan(&block, None).expect("plan should build");

    let call_index = plan
        .ops
        .iter()
        .position(|op| matches!(
            op,
            PlanOp::CallProcedure { name, args, .. }
                if name.iter().map(AsRef::as_ref).eq(["GLEAPH", "FINALIZE_FORWARD_EDGE_SPAN"])
                    && matches!(args.as_slice(), [leaph_gql::ast::Expr { kind: leaph_gql::ast::ExprKind::Variable(variable), .. }] if variable == "a")
        ))
        .expect("plan must finalize the matched vertex");
    let insert_index = plan
        .ops
        .iter()
        .position(|op| matches!(op, PlanOp::InsertEdge { src, .. } if src.as_ref() == "a"))
        .expect("plan must insert the edge");
    assert!(
        call_index < insert_index,
        "finalize must precede the edge insert"
    );
}

#[test]
fn next_insert_edge_without_yield_preserves_all_typed_bindings() {
    // Two non-returned matched vertices must both survive as typed bindings so two
    // separate NEXT INSERT edges can reuse them against a shared source.
    let block = parse_block(
        "MATCH (a:BindNextUser {id: 'alice'}), (b:BindNextUser {id: 'bob'}), (c:BindNextUser {id: 'carol'}) RETURN a NEXT INSERT (a)-[:BIND_NEXT_FOLLOWS]->(b)",
    );
    let plan = build_block_plan(&block, None).expect("plan should build");

    let project = plan
        .ops
        .iter()
        .find_map(|op| match op {
            PlanOp::Project { columns, .. } => Some(columns),
            _ => None,
        })
        .expect("prior statement should end with a Project");
    let hidden_names: std::collections::BTreeSet<&str> = project
        .iter()
        .filter_map(|col| match &col.expr.kind {
            leaph_gql::ast::ExprKind::Variable(v) => Some(v.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        hidden_names.contains("a") && hidden_names.contains("b") && hidden_names.contains("c"),
        "boundary projection must keep all matched typed bindings, not only RETURN items"
    );
}

/// The names of the columns of the first projection of `input`'s plan.
fn first_projection(input: &str) -> Vec<String> {
    let plan = build_block_plan(&parse_block(input), None).expect("plan should build");
    plan.ops
        .iter()
        .find_map(|op| match op {
            PlanOp::Project { columns, .. } => Some(columns),
            _ => None,
        })
        .expect("the first statement should project its result")
        .iter()
        .map(|column| match (&column.alias, &column.expr.kind) {
            (Some(alias), _) => alias.to_string(),
            (None, leaph_gql::ast::ExprKind::Variable(name)) => name.clone(),
            (None, other) => panic!("unnamed column {other:?}"),
        })
        .collect()
}

#[test]
fn a_read_after_next_sees_the_result_alone() {
    for input in [
        "MATCH (x)<-[:CALLS]-(z) RETURN DISTINCT z NEXT RETURN count(*) AS n",
        "MATCH (x)<-[:CALLS]-(z) RETURN z NEXT RETURN count(*) AS n",
        "MATCH (x)<-[:CALLS]-(z) RETURN z NEXT MATCH (z)<-[:CALLS]-(x) RETURN x",
    ] {
        assert_eq!(first_projection(input), ["z"], "{input}");
    }
    assert_eq!(
        first_projection("MATCH (x)<-[:CALLS]-(z) RETURN z AS x NEXT RETURN count(*) AS n"),
        ["x"]
    );
}

#[test]
fn a_binding_that_did_not_pass_next_is_matched_anew() {
    let plan = build_block_plan(
        &parse_block("MATCH (x:A)-[:E]->(z) RETURN z NEXT MATCH (x:A) RETURN x"),
        None,
    )
    .expect("plan should build");
    let scans = plan
        .ops
        .iter()
        .filter(|op| matches!(op, PlanOp::NodeScan { .. }))
        .count();
    assert_eq!(scans, 2, "{:?}", plan.ops);
}

#[test]
fn a_write_after_a_distinct_result_does_not_widen_it() {
    assert_eq!(
        first_projection("MATCH (a:A)-[:E]->(b) RETURN DISTINCT b NEXT INSERT (b)-[:F]->(:C)"),
        ["b"]
    );
}

#[test]
fn a_write_after_a_sorted_result_reuses_matched_vertices() {
    assert_eq!(
        first_projection(
            "MATCH (a:A)-[:E]->(b) RETURN a ORDER BY a.x LIMIT 2 NEXT INSERT (a)-[:F]->(b)"
        ),
        ["a", "b"]
    );
}

#[test]
fn an_alias_takes_the_name_of_an_unreturned_binding() {
    assert_eq!(
        first_projection("MATCH (a:A)-[:E]->(b) RETURN b AS a NEXT INSERT (a)-[:F]->(:C)"),
        ["a", "b"]
    );
}

#[test]
fn disconnected_three_match_paths_use_cartesian_product() {
    let block = parse_block(
        "MATCH (a:Post {id: 'a'}), (b:Topic {id: 'b'}), (c:Tag {id: 'c'}) RETURN a NEXT INSERT (a)-[:TAGGED]->(b)",
    );
    let plan = build_block_plan(&block, None).expect("plan should build");
    assert!(
        matches!(plan.ops.first(), Some(PlanOp::CartesianProduct { .. })),
        "disconnected MATCH paths must start with a CartesianProduct, got {:?}",
        plan.ops.first()
    );

    fn collect_nodes(ops: &[PlanOp], out: &mut std::collections::HashSet<(String, String)>) {
        for op in ops {
            match op {
                PlanOp::CartesianProduct { left, right } => {
                    collect_nodes(left, out);
                    collect_nodes(right, out);
                }
                PlanOp::NodeScan {
                    variable,
                    label: Some(l),
                    ..
                } => {
                    out.insert((variable.to_string(), l.name.to_string()));
                }
                _ => {}
            }
        }
    }

    let mut found = std::collections::HashSet::new();
    collect_nodes(&plan.ops, &mut found);
    assert!(
        found.contains(&("a".to_string(), "Post".to_string()))
            && found.contains(&("b".to_string(), "Topic".to_string()))
            && found.contains(&("c".to_string(), "Tag".to_string())),
        "CartesianProduct must contain NodeScan for a:Post, b:Topic, c:Tag: {found:?}"
    );
}

#[test]
fn session_statement_is_rejected_instead_of_planned_as_empty() {
    let stmt = leaph_gql::ast::Statement::Session(leaph_gql::ast::SessionCommand::Close);
    let err = build_statement_plan(&stmt, None)
        .expect_err("a session statement has no plan and must not succeed as an empty one");
    assert!(matches!(err, PlannerError::UnsupportedStatement(_)));
}

/// Statements after the leading `MATCH`/`FOR` run on the joined rows: a write that follows
/// independent groups is planned after their product, never inside one of its branches,
/// where the other group's variables are unbound.
#[test]
fn statements_after_independent_groups_follow_the_join() {
    for query in [
        "FOR x IN [1, 2] MATCH (a:P {n: 'a'}), (b:P {n: 'b'}) INSERT (a)-[:K {x: x}]->(b)",
        "MATCH (a:P) MATCH (b:Q) INSERT (a)-[:K]->(b)",
        "MATCH (a:P) MATCH (b:Q) SET a.v = b.v",
        "MATCH (a:P) MATCH (b:Q) FOR y IN a.list FILTER y = b.v RETURN y",
    ] {
        let plan = build_block_plan(&parse_block(query), None).expect("plan should build");
        let Some(PlanOp::CartesianProduct { left, right }) = plan.ops.first() else {
            panic!(
                "{query}: independent groups must start with a product: {:?}",
                plan.ops
            );
        };
        for branch in [left, right] {
            assert!(
                branch.iter().all(|op| matches!(
                    op,
                    PlanOp::NodeScan { .. }
                        | PlanOp::PropertyFilter { .. }
                        | PlanOp::For { .. }
                        | PlanOp::CartesianProduct { .. }
                )),
                "{query}: a branch holds only its group's reads: {branch:?}"
            );
        }
        assert!(plan.ops.len() > 1, "{query}: the rest follows the product");
    }
}

/// What the inserts and scans of `query` make or look for, in order.
fn elements_made(query: &str) -> Vec<String> {
    let plan = build_block_plan(&parse_block(query), None).expect("plan should build");
    let made = plan.ops.iter().filter_map(|op| match op {
        PlanOp::NodeScan { variable, .. } => Some(format!("scan {variable}")),
        PlanOp::InsertVertex { variable, .. } => {
            variable.as_ref().map(|name| format!("new {name}"))
        }
        PlanOp::InsertEdge { src, dst, .. } => Some(format!("{src}-{dst}")),
        PlanOp::DeleteEdge { variable } => Some(format!("delete edge {variable}")),
        _ => None,
    });
    made.collect()
}

#[test]
fn an_insert_makes_each_element_once() {
    for (query, made) in [
        ("INSERT (a:P), (a)-[:K]->(a)", &["new a", "a-a"][..]),
        (
            "MATCH (a) INSERT (a)-[:K]->(b), (b)-[:K]->(a)",
            &["scan a", "new b", "a-b", "b-a"],
        ),
        (
            "INSERT (a:P) INSERT (a)-[:K]->(b) MATCH (b) RETURN b",
            &["new a", "new b", "a-b"],
        ),
        ("INSERT (a) NEXT INSERT (a)-[:K]->(a)", &["new a", "a-a"]),
        (
            "MATCH (a) LET c = a INSERT (c)-[:K]->(b) RETURN b",
            &["scan a", "new b", "c-b"],
        ),
        (
            "MATCH (a) RETURN a AS c NEXT INSERT (c)-[:K]->(b) RETURN b",
            &["scan a", "new b", "c-b"],
        ),
        (
            "INSERT (:A)-[:K]->(b), (:A)-[:K]->(b)",
            &[
                "new __insert_n0",
                "new b",
                "__insert_n0-b",
                "new __insert_n0",
                "__insert_n0-b",
            ],
        ),
        (
            "INSERT (a)-[e:K]->(a) DELETE e",
            &["new a", "a-a", "delete edge e"],
        ),
    ] {
        assert_eq!(elements_made(query), made, "{query}");
    }
}

#[test]
fn an_insert_in_a_call_joins_what_the_call_sees() {
    let block = parse_block("MATCH (a) CALL { INSERT (b)-[:K]->(a) RETURN b } RETURN b");
    let plan = build_block_plan(&block, None).expect("plan should build");
    let within = plan.ops.iter().find_map(|op| match op {
        PlanOp::InlineProcedureCall { sub_plan, .. } => Some(&sub_plan.ops),
        _ => None,
    });
    let made = within.expect("a call").iter().filter_map(|op| match op {
        PlanOp::InsertVertex { variable, .. } => variable.as_deref(),
        _ => None,
    });
    assert_eq!(made.collect::<Vec<_>>(), ["b"]);
}
