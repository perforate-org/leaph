//! `Fixpoint`, which no text of GQL is read as: a host that builds the statement plans it.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{
    FixpointRows, FixpointStatement, GqlProgram, SimpleQueryStatement, Statement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::NoSchema;
use leaph_gql::{parser, validate};
use leaph_gql_planner::{
    PhysicalPlan, PlanOp, build_block_plan_with_schema, derive_binding_layout, explain_plan,
};

/// The parts of the first linear query of `program`.
fn parts(program: &mut GqlProgram) -> &mut Vec<SimpleQueryStatement> {
    let activity = program.transaction_activity.as_mut().unwrap();
    let Statement::Query(query) = &mut activity.body.as_mut().unwrap().first else {
        panic!("a query");
    };
    &mut query.left.parts
}

/// `text` with each `CALL { first } CALL { step }` made a fixpoint whose step reads `newest`.
fn fixpoint(text: &str) -> GqlProgram {
    let mut program = parser::parse(text).unwrap();
    let parts = parts(&mut program);
    let at = parts
        .iter()
        .position(|part| matches!(part, SimpleQueryStatement::InlineProcedureCall(_)))
        .unwrap();
    let mut calls = parts.drain(at..at + 2).map(|part| {
        let SimpleQueryStatement::InlineProcedureCall(call) = part else {
            panic!("a call");
        };
        call.body
    });
    let first = calls.next().unwrap();
    let step = calls.next().unwrap();
    drop(calls);
    let fixpoint = FixpointStatement {
        span: Span::DUMMY,
        first,
        newest: "newest".to_owned(),
        step,
        kept: FixpointRows::Distinct,
    };
    parts.insert(at, SimpleQueryStatement::Fixpoint(fixpoint));
    program
}

const REACHED: &str = "MATCH (p:Person) \
     CALL { MATCH (p)-[:KNOWS]->(q:Friend) RETURN q.name AS name } \
     CALL { FOR one IN newest MATCH (a {name: one.name})-[:LIKES]->(b:Other) \
            RETURN b.title AS name } \
     RETURN p.age AS age, name";

/// The plan of `program`.
fn plan(program: GqlProgram) -> PhysicalPlan {
    let block = program.transaction_activity.unwrap().body.unwrap();
    build_block_plan_with_schema(&block, None, &NoSchema).unwrap()
}

#[test]
fn both_queries_are_a_part_of_the_plan() {
    let program = fixpoint(REACHED);
    validate::validate(&program).unwrap();
    let plan = plan(program);
    let Some(PlanOp::Fixpoint {
        first, step, kept, ..
    }) = plan
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::Fixpoint { .. }))
    else {
        panic!("{}", explain_plan(&plan));
    };
    assert_eq!(*kept, FixpointRows::Distinct);
    // The first sets out from the vertex in sight, and scans for none.
    assert!(
        !first
            .ops()
            .iter()
            .any(|op| matches!(op, PlanOp::NodeScan { .. })),
        "{}",
        explain_plan(first)
    );
    assert!(matches!(step.ops().first(), Some(PlanOp::For { .. })));
    let labels = format!("{:?}", plan.label_uses());
    for label in ["Person", "KNOWS", "Friend", "LIKES", "Other"] {
        assert!(labels.contains(label), "{label}: {labels}");
    }
    let properties = format!("{:?}", plan.property_uses());
    for property in ["name", "title", "age"] {
        assert!(properties.contains(property), "{property}: {properties}");
    }
    let layout = derive_binding_layout(plan.ops());
    for name in ["p", "q", "newest", "one", "a", "b"] {
        assert!(layout.index_of(name).is_some(), "{name}: {layout:?}");
    }
    let said = explain_plan(&plan);
    assert!(said.contains("Fixpoint DISTINCT ["), "{said}");
    assert!(said.contains("] of newest [For(one) -> "), "{said}");
    assert!(!plan.has_dml());
}

#[test]
fn both_queries_see_what_is_in_sight_and_have_the_same_columns() {
    let refused = |text: &str| validate::validate(&fixpoint(text)).unwrap_err().to_string();
    let columns =
        refused("CALL { RETURN 1 AS n } CALL { FOR one IN newest RETURN one.n AS m } RETURN n");
    assert!(columns.contains("same columns"), "{columns}");
    for unbound in [
        "CALL { FOR one IN newest RETURN one.n AS n } CALL { RETURN 1 AS n } RETURN n",
        "CALL { RETURN 1 AS n } CALL { FOR one IN newest RETURN one.n AS n } RETURN newest",
        "CALL { RETURN 1 AS n } CALL { FOR one IN others RETURN one.n AS n } RETURN n",
    ] {
        let _: String = refused(unbound);
    }
}

#[cfg(feature = "plan-wire")]
#[test]
fn a_plan_of_it_is_carried_whole() {
    use leaph_gql_planner::wire::{decode_plan_bundle, encode_block_plans};

    let plan = plan(fixpoint(REACHED));
    let sent = encode_block_plans(std::slice::from_ref(&plan), false).unwrap();
    let (_, carried) = decode_plan_bundle(&sent).unwrap();
    let ops = |plan: &PhysicalPlan| {
        let said = explain_plan(plan);
        said.split("\n\n").next().unwrap().to_owned()
    };
    assert_eq!(ops(&carried[0]), ops(&plan));
}

#[test]
fn what_goes_on_is_bound_in_what_it_goes_on_by() {
    let text = "iterate(s = s.a WHILE s < k | s + j)";
    let iterate = parser::parse_expr(text).unwrap();
    let read = leaph_gql_planner::collect_expr_variables(&iterate);
    assert_eq!(read, ["j", "k", "s"]);
    for (query, is_fine) in [
        ("RETURN iterate(s = 1 WHILE s < 9 | s + 1) AS t", true),
        ("RETURN iterate(s = s WHILE s < 9 | s + 1) AS t", false),
        ("RETURN iterate(s = 1 WHILE r < 9 | s + 1) AS t", false),
        ("RETURN iterate(s = 1 WHILE s < 9 | r + 1) AS t", false),
        (
            "RETURN iterate(s = 1 WHILE s < 9 | s + 1) AS t, s AS u",
            false,
        ),
    ] {
        let program = parser::parse(query).unwrap();
        assert_eq!(validate::validate(&program).is_ok(), is_fine, "{query}");
    }
}
