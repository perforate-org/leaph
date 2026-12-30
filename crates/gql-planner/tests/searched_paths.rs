//! A search chooses among the whole paths of a pattern, however many parts it has.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::parser::parse;
use leaph_gql_planner::plan::{NameUse, SearchedPart};
use leaph_gql_planner::wire::{decode_plan_bundle, encode_block_plans};
use leaph_gql_planner::{PhysicalPlan, PlanOp, build_block_plan, explain_plan};

fn planned(gql: &str) -> Result<PhysicalPlan, String> {
    let block = parse(gql)
        .unwrap()
        .transaction_activity
        .unwrap()
        .body
        .unwrap();
    build_block_plan(&block, None).map_err(|error| error.to_string())
}

/// The lines of the plan that say what is found before the search, and the search.
fn told(gql: &str) -> Vec<String> {
    let plan = explain_plan(&planned(gql).unwrap());
    let starts = ["NodeScan", "PropertyFilter", "Filter", "SearchPaths"];
    let lines = plan.lines().filter_map(|line| {
        let at = starts.iter().filter_map(|start| line.find(start)).min()?;
        line.get(at..).map(str::to_owned)
    });
    lines.collect()
}

/// The search alone.
fn searched(gql: &str) -> String {
    let told = told(gql);
    let mut searches = told.iter().filter(|line| line.starts_with("SearchPaths"));
    searches.next().unwrap().clone()
}

#[test]
fn one_search_has_all_parts_of_a_path() {
    assert_eq!(
        told("MATCH ANY SHORTEST (a:P)-[:R]->*(b:Q)-[:S]->*(c {x: 1}) RETURN c"),
        [
            "NodeScan(a, label=P)",
            "NodeScan(c)",
            "PropertyFilter(stage=0, 1 predicate)",
            "SearchPaths((a)-[__anon_e1:R]->{0, }(b WHERE b IS LABELED Q)-[__anon_e3:S]->{0, }(c), \
             ANY SHORTEST)",
        ]
    );
    assert_eq!(
        searched("MATCH (a), (c) MATCH ANY SHORTEST (a)-[:R]->*()-[:S]->*(c) RETURN a, c"),
        "SearchPaths((a)-[__anon_e1:R]->{0, }(__anon_n2)-[__anon_e3:S]->{0, }(c), ANY SHORTEST)"
    );
    assert_eq!(
        searched(
            "MATCH SHORTEST 2 (a) ((x)-[e:R]->(y) WHERE x.v < y.v){2,}(b)-[:S]->+(a) RETURN x"
        ),
        "SearchPaths((a)-[e:R WHERE x.v < y.v]->{2, }(b)-[__anon_e3:S]->{1, }(a), SHORTEST 2)"
    );
}

#[test]
fn what_the_pattern_asks_is_asked_before_a_path_is_chosen() {
    assert_eq!(
        told(
            "MATCH ALL SHORTEST TRAIL (a)-[e:R]-(b WHERE b.x > a.x)\
             <-[f:S WHERE f.w > b.x]-{1,3}(c) WHERE b.y = 1 RETURN f"
        ),
        [
            "NodeScan(a)",
            "NodeScan(c)",
            "SearchPaths((a)-[e:R]-(b WHERE b.x > a.x)<-[f:S WHERE f.w > b.x]-{1, 3}(c), \
             ALL SHORTEST, TRAIL)",
            "PropertyFilter(stage=0, 1 predicate)",
        ]
    );
    assert_eq!(
        told(
            "MATCH SHORTEST 2 GROUP ((a)-[:R]->*(b WHERE b.y < d.y)-[:R]->*(d)-[:R]->*(c) \
             WHERE d.x = b.x AND a.y = c.y) RETURN d"
        ),
        [
            "NodeScan(a)",
            "NodeScan(c)",
            "PropertyFilter(stage=0, 1 predicate)",
            "SearchPaths((a)-[__anon_e1:R]->{0, }(b)-[__anon_e3:R]->{0, }\
             (d WHERE b.y < d.y AND d.x = b.x)-[__anon_e5:R]->{0, }(c), SHORTEST 2 GROUP)",
        ]
    );
    // The ends of one edge are known before the search.
    let told = told("MATCH ANY SHORTEST ((a)-[e:R]->*(b) WHERE a.x = b.x) RETURN a");
    let filter = "PropertyFilter(stage=0, 1 predicate)";
    assert!(told.iter().any(|line| line == filter), "{told:?}");
}

#[test]
fn what_cannot_be_asked_on_the_way_is_refused() {
    for (gql, why) in [
        (
            "MATCH ANY SHORTEST ((a)-[e]->*(b)-[f]->*(c) WHERE e IS NOT NULL) RETURN a",
            "reads its edges",
        ),
        (
            "MATCH ANY SHORTEST (a)-[e WHERE e.x = b.x]->*(b)-[f]->*(c) RETURN a",
            "reads what comes after it",
        ),
        (
            "MATCH (b) MATCH ANY SHORTEST (a)-[e]->*(b)-[f]->*(c) RETURN a",
            "`b`, which is found before",
        ),
        ("MATCH ANY SHORTEST (a) RETURN a", "of one node"),
        (
            "MATCH ANY SHORTEST (a) ((x)-[e]->(y)-[f]->(z)){1,3} (b)-[g]->(c) RETURN a",
            "a repeated part of a path that is not one edge",
        ),
    ] {
        let refused = planned(gql).unwrap_err();
        assert!(refused.contains(why), "{gql}: {refused}");
    }
}

/// The search in `plan`: its parts, and whether it keeps the path.
fn search(plan: &PhysicalPlan) -> (&[SearchedPart], bool) {
    let mut searches = plan.ops().iter().filter_map(|op| {
        let PlanOp::SearchPaths {
            parts,
            emit_path_binding,
            ..
        } = op
        else {
            return None;
        };
        Some((parts.as_slice(), *emit_path_binding))
    });
    searches.next().unwrap()
}

#[test]
fn a_name_says_what_it_is_for() {
    let gql = "MATCH p = ANY SHORTEST (a)-[e]->*(b)-[]->*()-[f]->*(c) RETURN f";
    let plan = planned(gql).unwrap();
    let (parts, is_path_kept) = search(&plan);
    let used = parts
        .iter()
        .flat_map(SearchedPart::names)
        .map(|name| (name.name.as_ref(), name.used));
    assert_eq!(
        used.collect::<Vec<_>>(),
        [
            ("e", NameUse::Written),
            ("b", NameUse::Written),
            ("__anon_e3", NameUse::Unwritten),
            ("__anon_n4", NameUse::Unwritten),
            ("f", NameUse::Read),
            ("c", NameUse::Written),
        ]
    );
    assert!(!is_path_kept);
}

#[test]
fn a_search_is_the_same_once_it_is_sent() {
    let gql = "MATCH p = SHORTEST 3 ACYCLIC (a)-[e:R|S]->*(b:B) \
               ((x)-[f:S]->(y) WHERE x.v < y.v){2,}(c) RETURN p, x, y";
    let plan = planned(gql).unwrap();
    let sent = encode_block_plans(std::slice::from_ref(&plan), false).unwrap();
    let (_, plans) = decode_plan_bundle(&sent).unwrap();
    let [same] = plans.as_slice() else {
        panic!("one plan was sent, and {} came", plans.len());
    };
    // Where in the text something stands is not sent.
    let again = encode_block_plans(std::slice::from_ref(same), false).unwrap();
    assert_eq!(again, sent);
    let names = |plan| -> Vec<_> {
        let (parts, _) = search(plan);
        let names = parts.iter().flat_map(SearchedPart::names);
        names.cloned().collect()
    };
    assert_eq!(names(same), names(&plan));
}
