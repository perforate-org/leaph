//! `Aside`, which no text of GQL is read as: a host that builds the statement plans it.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{AsideStatement, GqlProgram, SimpleQueryStatement, Statement};
use leaph_gql::token::Span;
use leaph_gql::type_check::NoSchema;
use leaph_gql::{parser, validate};
use leaph_gql_planner::{
    PhysicalPlan, PlanOp, build_block_plan_with_schema, derive_binding_layout, explain_plan,
};

/// `text` with each `CALL { body }` made a change beside others, whose rows are `rows0`, `rows1`
/// and so on.
fn asides(text: &str) -> GqlProgram {
    let mut program = parser::parse(text).unwrap();
    let activity = program.transaction_activity.as_mut().unwrap();
    let Statement::Query(query) = &mut activity.body.as_mut().unwrap().first else {
        panic!("a query");
    };
    let mut count = 0..;
    for part in &mut query.left.parts {
        if let SimpleQueryStatement::InlineProcedureCall(call) = part {
            *part = SimpleQueryStatement::Aside(AsideStatement {
                span: Span::DUMMY,
                variable: format!("rows{}", count.next().unwrap()),
                body: call.body.clone(),
            });
        }
    }
    program
}

#[test]
fn the_graph_is_current_from_where_it_is_said() {
    let mut program = asides(CUT);
    let activity = program.transaction_activity.as_mut().unwrap();
    let Statement::Query(query) = &mut activity.body.as_mut().unwrap().first else {
        panic!("a query");
    };
    query
        .left
        .parts
        .insert(3, SimpleQueryStatement::Current(Span::DUMMY));
    validate::validate(&program).unwrap();
    let said = explain_plan(&plan(program));
    let current = said.find("Current").unwrap();
    assert!(said.find("Aside rows1").unwrap() < current, "{said}");
    assert!(current < said.find("For(two)").unwrap(), "{said}");
}

const CUT: &str = "MATCH (p:Person) \
     CALL { MATCH (p)-[k:KNOWS]->(q:Friend) DELETE k RETURN q.name AS name } \
     CALL { FOR one IN rows0 INSERT (:Other {title: one.name}) } \
     FOR two IN rows0 RETURN p.age AS age, two.name AS name";

/// The plan of `program`.
fn plan(program: GqlProgram) -> PhysicalPlan {
    let block = program.transaction_activity.unwrap().body.unwrap();
    build_block_plan_with_schema(&block, None, &NoSchema).unwrap()
}

#[test]
fn the_change_is_a_part_of_the_plan() {
    let program = asides(CUT);
    validate::validate(&program).unwrap();
    let plan = plan(program);
    let bodies: Vec<_> = plan
        .ops()
        .iter()
        .filter_map(|op| {
            let PlanOp::Aside { variable, body } = op else {
                return None;
            };
            Some((variable.to_string(), body))
        })
        .collect();
    let [(rows0, first), (rows1, second)] = bodies.as_slice() else {
        panic!("{}", explain_plan(&plan));
    };
    assert_eq!((rows0.as_str(), rows1.as_str()), ("rows0", "rows1"));
    // The first sets out from the vertex in sight, and scans for none.
    let scans = |op: &PlanOp| matches!(op, PlanOp::NodeScan { .. });
    assert!(!first.ops().iter().any(scans), "{}", explain_plan(first));
    assert!(matches!(second.ops().first(), Some(PlanOp::For { .. })));
    assert!(plan.has_dml());
    let labels = format!("{:?}", plan.label_uses());
    for label in ["Person", "KNOWS", "Friend", "Other"] {
        assert!(labels.contains(label), "{label}: {labels}");
    }
    let properties = format!("{:?}", plan.property_uses());
    for property in ["name", "title", "age"] {
        assert!(properties.contains(property), "{property}: {properties}");
    }
    let layout = derive_binding_layout(plan.ops());
    for name in ["p", "k", "q", "rows0", "one", "rows1", "two"] {
        assert!(layout.index_of(name).is_some(), "{name}: {layout:?}");
    }
    let said = explain_plan(&plan);
    assert!(said.contains("Aside rows0 ["), "{said}");
    assert!(said.contains("Aside rows1 [For(one) -> "), "{said}");
}

#[test]
fn what_follows_sees_the_rows_and_nothing_else_of_it() {
    let refused = |text: &str| {
        let refused = validate::validate(&asides(text));
        refused.expect_err(text).to_string()
    };
    for unbound in [
        "CALL { INSERT (n:Other) RETURN n.title AS title } RETURN title",
        "CALL { INSERT (n:Other) RETURN n.title AS title } RETURN n",
        "CALL { FOR one IN rows0 INSERT (:Other) } RETURN 1 AS n",
        "CALL { FOR one IN rows1 INSERT (:Other) } CALL { INSERT (:Other) } RETURN 1 AS n",
        "FOR rows0 IN [1] CALL { INSERT (:Other) } RETURN 1 AS n",
    ] {
        let _: String = refused(unbound);
    }
}

#[cfg(feature = "plan-wire")]
#[test]
fn a_plan_of_it_is_carried_whole() {
    use leaph_gql_planner::wire::{decode_plan_bundle, encode_block_plans};

    let plan = plan(asides(CUT));
    let sent = encode_block_plans(std::slice::from_ref(&plan), false).unwrap();
    let (_, carried) = decode_plan_bundle(&sent).unwrap();
    let ops = |plan: &PhysicalPlan| {
        let said = explain_plan(plan);
        said.split("\n\n").next().unwrap().to_owned()
    };
    assert_eq!(ops(&carried[0]), ops(&plan));
}
