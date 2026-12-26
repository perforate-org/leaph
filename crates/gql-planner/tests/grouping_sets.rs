//! Several groupings of the same rows, which no text of GQL is read as: a host that builds the
//! statement plans it.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{
    GqlProgram, GroupByClause, GroupingSet, ResultStatement, ReturnBody, Statement,
};
use leaph_gql::type_check::NoSchema;
use leaph_gql::{parser, validate};
use leaph_gql_planner::{PhysicalPlan, PlanOp, build_block_plan_with_schema, explain_plan};

/// `RETURN count(*)` of the groupings `sets` of `text`'s variables.
fn grouped(keys: &str, sets: &[&[u32]]) -> GqlProgram {
    let text =
        format!("MATCH (p:Person) LET a = p.a, b = p.b RETURN count(*) AS n GROUP BY {keys}");
    let mut program = parser::parse(&text).unwrap();
    let sets = sets.iter().map(|items| GroupingSet {
        items: items.to_vec(),
    });
    clause(&mut program).sets = sets.collect();
    program
}

/// What the rows of `program` are grouped by.
fn clause(program: &mut GqlProgram) -> &mut GroupByClause {
    let activity = program.transaction_activity.as_mut().unwrap();
    let Statement::Query(query) = &mut activity.body.as_mut().unwrap().first else {
        panic!("a query");
    };
    let Some(ResultStatement::Return(returned)) = &mut query.left.result else {
        panic!("a result");
    };
    let ReturnBody::Items { group_by, .. } = &mut returned.body else {
        panic!("items");
    };
    group_by.as_mut().unwrap()
}

/// The plan of `program`.
fn planned(program: &GqlProgram) -> PhysicalPlan {
    let block = program
        .transaction_activity
        .as_ref()
        .unwrap()
        .body
        .as_ref()
        .unwrap();
    build_block_plan_with_schema(block, None, &NoSchema).unwrap()
}

/// The groupings of `plan`.
fn sets(plan: &PhysicalPlan) -> &[GroupingSet] {
    let mut ops = plan.ops().iter();
    let sets = ops.find_map(|op| {
        if let PlanOp::Aggregate { sets, .. } = op {
            return Some(sets.as_slice());
        }
        None
    });
    sets.unwrap()
}

#[test]
fn the_plan_has_each_grouping() {
    let program = grouped("a, b", &[&[0, 1], &[1], &[]]);
    validate::validate(&program).unwrap();
    let plan = planned(&program);
    let items: Vec<_> = sets(&plan).iter().map(|set| set.items.as_slice()).collect();
    assert_eq!(items, [&[0, 1][..], &[1], &[]]);
    let said = explain_plan(&plan);
    assert!(
        said.contains("GROUP BY [SETS (a, b), (b), ()], [CountStar()]"),
        "{said}"
    );
    let one = planned(&grouped("a, b", &[]));
    let said = explain_plan(&one);
    assert!(said.contains("GROUP BY [a, b]"), "{said}");
    // The groups of three come to more than those of one.
    let cost = |plan: &PhysicalPlan| plan.annotations().optimizer.estimated_cost;
    assert!(cost(&plan) > cost(&one));
}

#[test]
fn groupings_are_of_variables_that_are_there() {
    let refused = |program: &GqlProgram| validate::validate(program).unwrap_err().to_string();
    let why = refused(&grouped("a, b", &[&[2]]));
    assert!(why.contains("not there"), "{why}");
    let why = refused(&grouped("p.a", &[&[0]]));
    assert!(why.contains("variables"), "{why}");
}

#[cfg(feature = "plan-wire")]
#[test]
fn a_plan_is_carried_with_its_groupings() {
    use leaph_gql_planner::wire::{decode_plan_bundle, encode_block_plans};

    let plan = planned(&grouped("a, b", &[&[0, 1], &[1], &[]]));
    let sent = encode_block_plans(std::slice::from_ref(&plan), false).unwrap();
    let (_, carried) = decode_plan_bundle(&sent).unwrap();
    assert_eq!(sets(&plan).len(), 3);
    assert_eq!(sets(&carried[0]), sets(&plan));
}
