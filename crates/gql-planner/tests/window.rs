//! `Window`, which no text of GQL is read as: a host that builds the statement plans it.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{
    Expr, ExprKind, FrameBound, FrameExclusion, FrameUnit, GqlProgram, OrderByClause,
    SimpleQueryStatement, SortItem, Statement, WindowFrame, WindowFunction, WindowItem,
    WindowStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::NoSchema;
use leaph_gql::{Value, parser, validate};
use leaph_gql_planner::{
    PhysicalPlan, PlanOp, build_block_plan_with_schema, derive_binding_layout, explain_plan,
};

/// The value of `text`.
fn expr(text: &str) -> Expr {
    let program = parser::parse(&format!("RETURN {text}")).unwrap();
    let body = program.transaction_activity.unwrap().body.unwrap();
    let Statement::Query(query) = body.first else {
        panic!("a query");
    };
    let Some(leaph_gql::ast::ResultStatement::Return(returned)) = query.left.result else {
        panic!("a result");
    };
    let leaph_gql::ast::ReturnBody::Items { items, .. } = returned.body else {
        panic!("items");
    };
    items.into_iter().next().unwrap().expr
}

/// `text` with a window in the place of `LET window = 1`, of rows alike in `partition_by`.
fn windowed(text: &str, items: Vec<WindowItem>, partition_by: &str) -> GqlProgram {
    let mut program = parser::parse(text).unwrap();
    let activity = program.transaction_activity.as_mut().unwrap();
    let Statement::Query(query) = &mut activity.body.as_mut().unwrap().first else {
        panic!("a query");
    };
    let mut parts = query.left.parts.iter_mut();
    let place = parts.find(|part| matches!(part, SimpleQueryStatement::Let(_)));
    *place.unwrap() = SimpleQueryStatement::Window(WindowStatement {
        span: Span::DUMMY,
        partition_by: vec![expr(partition_by)],
        order_by: Some(OrderByClause {
            span: Span::DUMMY,
            items: vec![SortItem {
                span: Span::DUMMY,
                expr: expr("p.age"),
                direction: None,
                null_order: None,
            }],
        }),
        items,
    });
    program
}

/// The variable `n` as `function` of the frame `ROWS width PRECEDING`.
fn item(function: WindowFunction, width: Expr) -> WindowItem {
    WindowItem {
        variable: "n".to_owned(),
        function,
        frame: WindowFrame {
            unit: FrameUnit::Rows,
            start: FrameBound::Preceding(width),
            end: FrameBound::CurrentRow,
            exclusion: FrameExclusion::Ties,
        },
    }
}

/// Every function of windows.
fn functions() -> Vec<WindowFunction> {
    let value = || expr("p.name");
    vec![
        WindowFunction::RowNumber,
        WindowFunction::Rank,
        WindowFunction::DenseRank,
        WindowFunction::PercentRank,
        WindowFunction::CumeDist,
        WindowFunction::Ntile(expr("4")),
        WindowFunction::Lag {
            value: value(),
            offset: Some(expr("2")),
            default: None,
        },
        WindowFunction::Lead {
            value: value(),
            offset: None,
            default: Some(expr("p.title")),
        },
        WindowFunction::FirstValue(value()),
        WindowFunction::LastValue(value()),
        WindowFunction::NthValue {
            value: value(),
            nth: expr("3"),
        },
        WindowFunction::Aggregate(expr("sum(p.pay)")),
    ]
}

const NUMBERED: &str =
    "MATCH (p:Person) LET window = 1 FILTER WHERE n < 3 AND p.kind = 'a' RETURN p.city AS c, n";

/// The plan of `program`.
fn plan(program: GqlProgram) -> PhysicalPlan {
    let block = program.transaction_activity.unwrap().body.unwrap();
    build_block_plan_with_schema(&block, None, &NoSchema).unwrap()
}

#[test]
fn what_a_window_is_of_is_read_before_it_and_no_condition_passes_it() {
    let two = || Expr::new(ExprKind::Literal(Value::Int64(2)));
    let shift = WindowFunction::Lead {
        value: expr("p.name"),
        offset: None,
        default: Some(expr("p.title")),
    };
    let program = windowed(NUMBERED, vec![item(shift, two())], "p.boss");
    validate::validate(&program).unwrap();
    let plan = plan(program);
    let said = explain_plan(&plan);
    assert!(
        said.contains("Window(n BY [p.boss] ORDER [p.age])"),
        "{said}"
    );
    let place = |is_it: &dyn Fn(&PlanOp) -> bool| plan.ops().iter().position(is_it);
    let window = place(&|op| matches!(op, PlanOp::Window { .. })).unwrap();
    let scan = place(&|op| matches!(op, PlanOp::NodeScan { .. })).unwrap();
    assert!(scan < window, "{said}");
    let is_filter =
        |op: &PlanOp| matches!(op, PlanOp::Filter { .. } | PlanOp::PropertyFilter { .. });
    assert!(place(&is_filter).unwrap() > window, "{said}");
    let properties = format!("{:?}", plan.property_uses());
    for property in ["boss", "age", "name", "title", "kind", "city"] {
        assert!(properties.contains(property), "{property}: {properties}");
    }
    let layout = derive_binding_layout(plan.ops());
    for name in ["p", "n"] {
        assert!(layout.index_of(name).is_some(), "{name}: {layout:?}");
    }
    assert!(!plan.has_dml());
}

#[test]
fn a_window_reads_what_is_in_sight_and_binds_what_is_new() {
    let refused = |program: &GqlProgram| validate::validate(program).unwrap_err();
    let number = |width: Expr| vec![item(WindowFunction::RowNumber, width)];
    let _unbound = refused(&windowed(NUMBERED, number(expr("1")), "q.boss"));
    // How many rows a frame has is the same for all.
    let _width = refused(&windowed(NUMBERED, number(expr("p.age")), "p.boss"));
    let mut taken = number(expr("1"));
    taken[0].variable = "p".to_owned();
    let _taken = refused(&windowed(NUMBERED, taken, "p.boss"));
}

#[cfg(feature = "plan-wire")]
#[test]
fn a_plan_of_each_function_is_carried_whole() {
    use leaph_gql_planner::wire::{decode_plan_bundle, encode_block_plans};

    for function in functions() {
        let is_ranking = function.ranking().is_some();
        let plan = plan(windowed(
            NUMBERED,
            vec![item(function, expr("$k"))],
            "p.boss",
        ));
        let sent = encode_block_plans(std::slice::from_ref(&plan), false).unwrap();
        let (_, carried) = decode_plan_bundle(&sent).unwrap();
        let window = |plan: &PhysicalPlan| {
            let mut ops = plan.ops().iter();
            let window = ops.find_map(|op| {
                if let PlanOp::Window { window, first } = op {
                    return Some((window.items.clone(), first.clone()));
                }
                None
            });
            window.unwrap()
        };
        assert_eq!(window(&carried[0]), window(&plan));
        assert_eq!(window(&plan).1.is_some(), is_ranking);
    }
}
