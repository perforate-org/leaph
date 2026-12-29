//! `GPL` plan bundle roundtrip for representative queries.

use leaph_gql::parser;
use leaph_gql::type_check::NoSchema;
use leaph_gql_planner::NoStats;
use leaph_gql_planner::plan::{Delivery, InlineProcedureScope, KeyOrder, PlanOp, SearchFusion};
use leaph_gql_planner::wire::{PLAN_WIRE_MAGIC, PLAN_WIRE_VERSION, encode_block_plans};
use leaph_gql_planner::{
    PhysicalPlan, build_block_plan_with_schema, explain_plan, wire::decode_plan_bundle,
};

#[test]
fn index_scan_plan_roundtrips() {
    let gql = "MATCH (n:User) WHERE n.id = $id RETURN n";
    let program = parser::parse(gql).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx")
        .body
        .expect("body");
    let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    assert_eq!(&blob[0..3], &PLAN_WIRE_MAGIC);
    assert_eq!(blob[3], PLAN_WIRE_VERSION);
    let (write, decoded) = decode_plan_bundle(&blob).expect("decode");
    assert!(!write);
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].ops().len(), plan.ops().len());
}

#[test]
fn inlist_scan_value_roundtrips() {
    // A ScanValue::InList bound (vertex IN-list anchor) survives the GPL bundle
    // with its literal/parameter element list intact.
    use leaph_gql::ast::CmpOp;
    use leaph_gql_planner::plan::ScanValue;

    let plan = PhysicalPlan::from_ops(vec![PlanOp::IndexScan {
        variable: "n".into(),
        property: "uid".into(),
        value: ScanValue::InList(vec![
            ScanValue::Literal(leaph_gql::Value::Text("alice".into())),
            ScanValue::Parameter("$rest".into()),
        ]),
        cmp: CmpOp::Eq,
        property_projection: None,
        ordered_by_sort: None,
    }]);
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    assert_eq!(blob[3], PLAN_WIRE_VERSION);
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    let Some(PlanOp::IndexScan {
        property,
        value: ScanValue::InList(elements),
        ..
    }) = decoded[0].ops().first()
    else {
        panic!("expected IndexScan with InList bound after decode");
    };
    assert_eq!(property.as_ref(), "uid");
    assert_eq!(
        elements,
        &vec![
            ScanValue::Literal(leaph_gql::Value::Text("alice".into())),
            ScanValue::Parameter("$rest".into()),
        ]
    );
}

#[test]
fn ordered_by_sort_intent_roundtrips() {
    // The ordered-delivery intent on a vertex scan op survives the GPL
    // bundle without bumping the pre-stability wire version.
    use leaph_gql::ast::CmpOp;
    use leaph_gql_planner::plan::ScanValue;

    let plan = PhysicalPlan::from_ops(vec![PlanOp::IndexScan {
        variable: "v".into(),
        property: "p".into(),
        value: ScanValue::Literal(leaph_gql::Value::Int64(10)),
        cmp: CmpOp::Ge,
        property_projection: None,
        ordered_by_sort: Some(Delivery {
            property: "p".into(),
            order: KeyOrder::Descending,
        }),
    }]);
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    assert_eq!(blob[3], PLAN_WIRE_VERSION);
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    let Some(PlanOp::IndexScan {
        property,
        ordered_by_sort,
        ..
    }) = decoded[0].ops().first()
    else {
        panic!("expected IndexScan after decode");
    };
    assert_eq!(property.as_ref(), "p");
    assert_eq!(
        ordered_by_sort.as_ref(),
        Some(&Delivery {
            property: "p".into(),
            order: KeyOrder::Descending,
        })
    );
}

#[test]
fn expand_ordered_by_intent_roundtrips() {
    for gql in [
        "MATCH (u:User {id: $me})-[r:POSTED]->(p) RETURN p ORDER BY r.at DESC LIMIT 10",
        // Plans an `ExpandFilter`.
        "MATCH (u:User {id: $me})-[r:POSTED]->(p:Post) RETURN p ORDER BY r.at DESC LIMIT 10",
    ] {
        let program = parser::parse(gql).expect("parse");
        let block = program
            .transaction_activity
            .expect("tx")
            .body
            .expect("body");
        let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
        let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
        let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
        let ordered = |plan: &PhysicalPlan| {
            plan.ops().iter().find_map(|op| {
                if let PlanOp::Expand { ordered_by, .. } | PlanOp::ExpandFilter { ordered_by, .. } =
                    op
                {
                    ordered_by.clone()
                } else {
                    None
                }
            })
        };
        let want = Some(Delivery {
            property: "at".into(),
            order: KeyOrder::Descending,
        });
        assert_eq!(ordered(&plan), want);
        assert_eq!(ordered(&decoded[0]), want);
    }
}

#[test]
fn inline_call_scope_roundtrips() {
    let gql = "MATCH (n) CALL () { RETURN 1 AS x } RETURN n, x";
    let program = parser::parse(gql).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx")
        .body
        .expect("body");
    let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    let Some(PlanOp::InlineProcedureCall { scope, .. }) = decoded[0]
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::InlineProcedureCall { .. }))
    else {
        panic!("expected InlineProcedureCall");
    };
    assert!(matches!(scope, InlineProcedureScope::Explicit(vars) if vars.is_empty()));
}

#[test]
fn search_plan_roundtrips() {
    let gql = "MATCH (d:Document) \
         SEARCH d IN ( \
           VECTOR INDEX document_embedding \
           FOR $query \
           LIMIT 100 \
         ) SCORE AS similarity \
         RETURN d, similarity";
    let program = parser::parse(gql).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx")
        .body
        .expect("body");
    let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    let (write, decoded) = decode_plan_bundle(&blob).expect("decode");
    assert!(!write);
    assert_eq!(decoded.len(), 1);
    let Some(PlanOp::Search {
        binding,
        provider,
        output,
    }) = decoded[0]
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::Search { .. }))
    else {
        panic!("expected Search after decode");
    };
    assert_eq!(binding.as_ref(), "d");
    assert_eq!(output.alias.as_ref(), "similarity");
    match provider {
        leaph_gql_planner::plan::SearchProviderPlan::VectorIndex {
            index_name, limit, ..
        } => {
            assert_eq!(
                index_name.iter().map(AsRef::as_ref).collect::<Vec<_>>(),
                vec!["document_embedding"]
            );
            assert!(
                matches!(
                    &limit.kind,
                    leaph_gql::ast::ExprKind::Literal(leaph_gql::Value::Int64(100))
                ),
                "expected LIMIT 100, got {limit:?}"
            );
        }
    }
}

#[test]
fn hybrid_search_plan_roundtrips_its_text_index() {
    let gql = "MATCH (d:Document) \
         SEARCH d IN ( \
           VECTOR INDEX document_embedding FOR $vec, \
           TEXT INDEX document_body FOR $q \
           LIMIT 10 \
         ) SCORE AS score \
         RETURN d, score";
    let program = parser::parse(gql).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx")
        .body
        .expect("body");
    let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    assert_eq!(decoded.len(), 1);
    let Some(PlanOp::Search { provider, .. }) = decoded[0]
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::Search { .. }))
    else {
        panic!("expected Search after decode");
    };
    let text = provider.text().expect("hybrid search keeps its text index");
    assert_eq!(
        text.index_name
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<_>>(),
        vec!["document_body"]
    );
    assert!(matches!(
        &text.query.kind,
        leaph_gql::ast::ExprKind::Parameter(name) if name == "$q"
    ));
    assert_eq!(text.fusion, None, "no FUSE BY leaves the host's default");
}

#[test]
fn hybrid_search_plan_roundtrips_its_fusion() {
    for (clause, fusion) in [
        ("FUSE BY RANK", SearchFusion::Rank),
        ("FUSE BY SCORE", SearchFusion::Score),
    ] {
        let gql = format!(
            "MATCH (d:Document) SEARCH d IN (VECTOR INDEX e FOR $vec, \
             TEXT INDEX body FOR $q {clause} LIMIT 10) SCORE AS score RETURN d, score"
        );
        let program = parser::parse(&gql).expect("parse");
        let block = program
            .transaction_activity
            .expect("tx")
            .body
            .expect("body");
        let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
        let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
        let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
        let Some(PlanOp::Search { provider, .. }) = decoded[0]
            .ops()
            .iter()
            .find(|op| matches!(op, PlanOp::Search { .. }))
        else {
            panic!("expected Search after decode");
        };
        let text = provider.text().expect("hybrid search keeps its text index");
        assert_eq!(text.fusion, Some(fusion), "{clause}");
    }
}

#[test]
fn for_with_offset_roundtrips() {
    let gql = "FOR x IN [1, 2] WITH OFFSET o RETURN x, o";
    let program = parser::parse(gql).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx")
        .body
        .expect("body");
    let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
    let Some(PlanOp::For { offset_keyword, .. }) = plan
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::For { .. }))
    else {
        panic!("expected For");
    };
    assert!(*offset_keyword, "WITH OFFSET should set offset_keyword");
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    let Some(PlanOp::For { offset_keyword, .. }) = decoded[0]
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::For { .. }))
    else {
        panic!("expected For after decode");
    };
    assert!(*offset_keyword);
}

#[test]
fn property_map_merge_roundtrips() {
    use leaph_gql::ast::{Expr, PropertyMapWrite};
    use leaph_gql_planner::plan::SetPlanItem;

    let set = |write| PlanOp::SetProperties {
        items: vec![SetPlanItem::AllProperties {
            variable: "n".into(),
            value: Expr::var("m"),
            write,
        }],
    };
    let plan = PhysicalPlan::from_ops(vec![
        set(PropertyMapWrite::Merge),
        set(PropertyMapWrite::Replace),
    ]);
    let blob = encode_block_plans(std::slice::from_ref(&plan), true).expect("encode");
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    let writes = decoded[0]
        .ops()
        .iter()
        .filter_map(|op| {
            if let PlanOp::SetProperties { items } = op
                && let [SetPlanItem::AllProperties { write, .. }] = items.as_slice()
            {
                return Some(*write);
            }
            None
        })
        .collect::<Vec<_>>();
    assert_eq!(writes, [PropertyMapWrite::Merge, PropertyMapWrite::Replace]);
}

#[test]
fn search_expand_plan_roundtrips() {
    let roundtrip_search_expand = |hops: &str| -> leaph_gql_planner::plan::SearchExpandPlan {
        let gql = format!(
            "MATCH (n:Entity) SEARCH n IN (VECTOR INDEX e FOR $q LIMIT 20) \
         EXPAND TO (p:Paper) {hops} LIMIT 50 WEIGHTS $w SCORE AS s RETURN p.title, s"
        );
        let program = parser::parse(&gql).expect("parse");
        let block = program
            .transaction_activity
            .expect("tx")
            .body
            .expect("body");
        let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
        let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
        let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
        let Some(PlanOp::Search { provider, .. }) = decoded[0]
            .ops()
            .iter()
            .find(|op| matches!(op, PlanOp::Search { .. }))
        else {
            panic!("expected Search after decode");
        };
        provider.expand().expect("EXPAND survives the wire").clone()
    };
    let expand = roundtrip_search_expand("HOPS 2");
    assert_eq!(expand.binding.as_ref(), "p");
    assert_eq!(expand.label.as_ref(), "Paper");
    assert_eq!(
        expand.hops,
        Some(leaph_gql_planner::plan::SearchExpandHops::Two)
    );
    assert!(expand.weights.is_some());
    assert_eq!(roundtrip_search_expand("").hops, None);
}

#[test]
fn search_rerank_plan_roundtrips() {
    let gql = "MATCH (d:Doc) \
         SEARCH d IN (VECTOR INDEX e FOR $q LIMIT 50) \
         RERANK FOR $q ON d.body WEIGHT 0.5 \
         SCORE AS s \
         RETURN d, s";
    let program = parser::parse(gql).expect("parse");
    let block = program
        .transaction_activity
        .expect("tx")
        .body
        .expect("body");
    let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
    let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    let Some(PlanOp::Search { provider, .. }) = decoded[0]
        .ops()
        .iter()
        .find(|op| matches!(op, PlanOp::Search { .. }))
    else {
        panic!("expected Search after decode");
    };
    let rerank = provider.rerank().expect("RERANK survives the wire");
    assert_eq!(rerank.property.as_ref(), "body");
    assert!(rerank.weight.is_some());
}

#[test]
fn what_becomes_of_a_number_that_is_given_roundtrips() {
    use leaph_gql::types::EdgeDirection;
    use leaph_gql_planner::plan::Overriding;

    let ways = [Overriding::Unsaid, Overriding::System, Overriding::User];
    let added = ways.iter().flat_map(|&overriding| {
        let vertex = PlanOp::InsertVertex {
            variable: None,
            labels: Vec::new(),
            properties: Vec::new(),
            overriding,
        };
        let edge = PlanOp::InsertEdge {
            variable: None,
            src: "a".into(),
            dst: "b".into(),
            direction: EdgeDirection::PointingRight,
            labels: Vec::new(),
            properties: Vec::new(),
            overriding,
        };
        [vertex, edge]
    });
    let plan = PhysicalPlan::from_ops(added.collect());
    let blob = encode_block_plans(std::slice::from_ref(&plan), true).expect("encode");
    let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
    assert_eq!(
        format!("{:?}", decoded[0].ops()),
        format!("{:?}", plan.ops())
    );
}

#[test]
fn what_paths_must_be_roundtrips() {
    for gql in [
        "MATCH (a)-[k:K WHERE k.x = 1]->{1,3}(b) RETURN b",
        "MATCH (a)((u:Q)-[k:K]->(v) WHERE u.x < v.x)*(b) RETURN b",
        "MATCH ACYCLIC (a)-[]->(b)-[f]->(c) RETURN c",
        "MATCH SIMPLE (a)-[]->*(b) RETURN b",
        "MATCH ANY 2 TRAIL (a)-[k WHERE k.x = 1]->*(b) RETURN b",
        "MATCH ALL SHORTEST ACYCLIC (a)-[]->*(b) RETURN b",
        "MATCH ANY SHORTEST SIMPLE (a)-[]->*(b) RETURN b",
        "MATCH ANY SHORTEST (a)((u)-[]->(v) WHERE u.x < v.x)+(b) RETURN u, v",
    ] {
        let block = parser::parse(gql)
            .expect("parse")
            .transaction_activity
            .expect("tx")
            .body
            .expect("body");
        let plan = build_block_plan_with_schema(&block, Some(&NoStats), &NoSchema).expect("plan");
        let blob = encode_block_plans(std::slice::from_ref(&plan), false).expect("encode");
        let (_, decoded) = decode_plan_bundle(&blob).expect("decode");
        let of_ops =
            |plan: &PhysicalPlan| explain_plan(&PhysicalPlan::from_ops(plan.ops().to_vec()));
        assert_eq!(of_ops(&decoded[0]), of_ops(&plan), "{gql}");
        let again = encode_block_plans(&decoded, false).expect("encode");
        assert_eq!(again, blob, "{gql}");
    }
}
