//! Conditions after a call, which are asked within it where that says the same.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::parser;
use leaph_gql_planner::{build_block_plan, explain_plan};

/// The steps of the plan of `query`, without their numbers.
fn steps(query: &str) -> Vec<String> {
    let program = parser::parse(query).unwrap();
    let block = program.transaction_activity.unwrap().body.unwrap();
    let plan = explain_plan(&build_block_plan(&block, None).expect(query));
    let lines = plan.lines().map(str::trim_start);
    let steps = lines.filter_map(|line| line.split_once(". "));
    let steps = steps.filter(|(number, _)| number.chars().all(|digit| digit.is_ascii_digit()));
    steps.map(|(_, step)| step.to_owned()).collect()
}

/// Whether the plan of `query` has a filter outside of its calls, and how many are within them.
fn filters(query: &str) -> (bool, usize) {
    let steps = steps(query);
    let is_filter =
        |step: &String| step.starts_with("Filter") || step.starts_with("PropertyFilter");
    let calls = steps.iter().filter(|step| step.starts_with("Inline"));
    let within = calls.map(|step| step.matches("Filter(").count()).sum();
    (steps.iter().any(is_filter), within)
}

const PEOPLE: &str = "CALL { MATCH (p:Person) RETURN p.name AS name, p.team AS team }";

/// The plan of a query that asks `condition` of [`PEOPLE`].
fn of_people(condition: &str) -> (bool, usize) {
    filters(&format!("{PEOPLE} FILTER {condition} RETURN name"))
}

#[test]
fn what_is_asked_of_a_call_is_asked_of_the_match_within_it() {
    let query = format!("{PEOPLE} FILTER team = 'x' AND name = 'y' RETURN name");
    let steps = steps(&query);
    let call = steps.first().unwrap();
    assert!(
        call.contains("-> PropertyFilter(stage=0, 2 predicates) ->"),
        "{call}"
    );
    assert_eq!(steps.len(), 2, "{steps:?}");
}

#[test]
fn it_goes_into_calls_within_calls() {
    let query = format!("CALL {{ {PEOPLE} RETURN team AS t }} FILTER t = 'x' RETURN t");
    let steps = steps(&query);
    let call = steps.first().unwrap();
    assert!(
        call.contains("PropertyFilter(stage=0, 1 predicate) -> Project"),
        "{call}"
    );
    assert_eq!(filters(&query), (false, 1));
}

#[test]
fn what_a_select_asks_is_asked_of_what_it_selects_from() {
    let query = |condition: &str| {
        filters(&format!(
            "SELECT name FROM {{ MATCH (p:Person) RETURN p.name AS name, p.team AS team }} \
             WHERE {condition}"
        ))
    };
    assert_eq!(query("team = 'x'"), (false, 1));
    assert_eq!(query("team = 'x' AND 1 = 1"), (true, 1));
}

#[test]
fn only_what_reads_the_columns_of_the_call_goes_in() {
    assert_eq!(of_people("team = 'x' AND 1 = 1"), (true, 1));
    assert_eq!(
        of_people("EXISTS { MATCH (q:Person) WHERE q.name = name }"),
        (true, 0)
    );
    // What the function of a host gives may be another each time.
    assert_eq!(of_people("team = host.next()"), (true, 0));
    assert_eq!(of_people("team = quote_ident(name)"), (false, 1));
    let of_both = "MATCH (q:Person) CALL { MATCH (p:Person) RETURN p.team AS team } \
                   FILTER team = q.team RETURN team";
    assert_eq!(filters(of_both), (true, 0));
}

#[test]
fn what_can_fail_waits_for_what_is_asked_before_it() {
    // Within the call it comes after the other.
    let steps_of = |condition: &str| {
        let query = format!("{PEOPLE} FILTER {condition} RETURN name");
        steps(&query).first().unwrap().clone()
    };
    let call = steps_of("name <> 0 AND 1 / name = 1");
    let guard = call.find("PropertyFilter(").unwrap();
    assert!(guard < call.find(" Filter(").unwrap(), "{call}");
    // The first of them stays, as it reads the function of a host, and so does the second.
    assert_eq!(of_people("name <> host.next() AND 1 / name = 1"), (true, 0));
    assert_eq!(of_people("name <> host.next() AND team = 'x'"), (true, 1));
    // The match between them lets go of rows.
    let after = "MATCH (q:Person) WHERE q.name = name";
    let query = |condition: &str| filters(&format!("{PEOPLE} {after} FILTER {condition} RETURN q"));
    assert_eq!(query("team = 'x'"), (true, 1));
    let steps = steps(&format!("{PEOPLE} {after} FILTER 1 / team = 1 RETURN q"));
    assert!(
        steps.iter().any(|step| step.starts_with("Filter(")),
        "{steps:?}"
    );
}

#[test]
fn it_goes_past_statements_that_do_not_bind_what_it_reads() {
    let past =
        |between: &str| filters(&format!("{PEOPLE} {between} FILTER team = 'x' RETURN name"));
    for free in [
        "ORDER BY name",
        "LET other = name",
        "FOR other IN [1, 2]",
        "FOR other IN [1, 2] WITH ORDINALITY nth",
        "OPTIONAL MATCH (q:Person)",
        "CALL { MATCH (q:Person) RETURN q.name AS other }",
        "OPTIONAL CALL { MATCH (q:Person) RETURN q.name AS other }",
    ] {
        assert_eq!(past(free), (false, 1), "{free}");
    }
    for shut in ["LIMIT 3", "OFFSET 3", "INSERT (:Seen {name: name})"] {
        assert_eq!(past(shut), (true, 0), "{shut}");
    }
}

#[test]
fn a_value_bound_after_the_call_is_read_in_its_place() {
    let query = |bound: &str| filters(&format!("{PEOPLE} LET {bound} FILTER t = 'x' RETURN name"));
    assert_eq!(query("t = team"), (false, 1));
    assert_eq!(query("t = host.next()"), (true, 0));
    let of_two = format!("{PEOPLE} LET a = team LET t = a FILTER t = 'x' RETURN name");
    assert_eq!(filters(&of_two), (false, 1));
}

/// Whether what is asked of `team` goes into a call of `body`.
fn goes_into(body: &str) -> bool {
    let query = format!("CALL {{ {body} }} FILTER team = 'x' RETURN team");
    match filters(&query) {
        (true, 0) => false,
        (false, _) => true,
        both => unreachable!("{query}: {both:?}"),
    }
}

#[test]
fn a_call_that_counts_its_rows_keeps_them() {
    assert!(goes_into("MATCH (p:Person) RETURN DISTINCT p.team AS team"));
    assert!(goes_into(
        "MATCH (p:Person) RETURN p.team AS team ORDER BY team"
    ));
    assert!(!goes_into("MATCH (p:Person) RETURN p.team AS team LIMIT 2"));
    assert!(!goes_into(
        "MATCH (p:Person) RETURN p.team AS team OFFSET 2"
    ));
    let optional = format!("OPTIONAL {PEOPLE} FILTER team = 'x' RETURN team");
    assert_eq!(filters(&optional), (true, 0));
}

#[test]
fn a_group_is_kept_or_let_go_whole() {
    assert!(goes_into(
        "MATCH (p:Person) RETURN p.team AS team, COUNT(*) AS n GROUP BY team"
    ));
    assert!(!goes_into(
        "MATCH (p:Person) RETURN MAX(p.team) AS team, p.name AS name GROUP BY name"
    ));
    assert!(!goes_into("MATCH (p:Person) RETURN MAX(p.team) AS team"));
}

#[test]
fn every_query_of_a_union_is_asked() {
    let two = |op: &str, other: &str| {
        goes_into(&format!(
            "MATCH (p:Person) RETURN p.team AS team {op} MATCH (q:Boss) RETURN {other}"
        ))
    };
    for op in ["UNION", "UNION ALL", "EXCEPT", "INTERSECT ALL"] {
        assert!(two(op, "q.team AS team"), "{op}");
    }
    assert!(!two("OTHERWISE", "q.team AS team"));
    assert!(!two("UNION ALL", "MAX(q.team) AS team"));
    // A row of the second that fails is not one of those returned.
    let failing = |op: &str| {
        filters(&format!(
            "CALL {{ MATCH (p:Person) RETURN p.team AS team {op} \
             MATCH (q:Boss) RETURN q.team AS team }} FILTER 1 / team = 1 RETURN team"
        ))
    };
    assert_eq!(failing("UNION ALL"), (false, 2));
    assert_eq!(failing("EXCEPT"), (true, 0));
}

#[test]
fn it_stands_after_what_binds_it_where_a_match_cannot_ask_it() {
    let call = |body: &str| {
        let query =
            format!("CALL {{ {body} RETURN p.team AS team }} FILTER team = 'x' RETURN team");
        let steps = steps(&query);
        assert_eq!(steps.len(), 2, "{steps:?}");
        steps.first().unwrap().clone()
    };
    let last = call("OPTIONAL MATCH (p:Person)");
    assert!(
        last.contains("Filter(p.team = Text(\"x\")) -> Project"),
        "{last}"
    );
    // It is asked of the first match, not after the second.
    let first = call("MATCH (p:Person) MATCH (p)-[:KNOWS]->(q:Person) OPTIONAL MATCH (r:Boss)");
    let asked = first.find("PropertyFilter(stage=0").expect(&first);
    let next = first.find("Expand").expect(&first);
    assert!(asked < next, "{first}");
    let limited = call("MATCH (p:Person) LIMIT 3 MATCH (q:Person)");
    let limit = limited.find("Limit(").unwrap();
    assert!(limit < limited.find("Filter(").unwrap(), "{limited}");
}
