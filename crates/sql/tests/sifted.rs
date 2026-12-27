//! What is asked of a query in `FROM` or `WITH`, as its tables are asked it.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::type_check::NoSchema;
use leaph_gql_planner::explain_plan;

/// The step of the plan of `query` that is its call, and whether what is asked of its rows is
/// asked within.
fn call_of(query: &str) -> (String, bool) {
    let plan = explain_plan(&leaph_sql::plan(query, &NoSchema, None).expect(query));
    let call = plan.lines().find(|line| line.contains("Inline")).unwrap();
    (call.to_owned(), !plan.contains(". Filter("))
}

/// Whether the match of the only table of `query` is asked for its rows.
fn is_asked(query: &str) -> bool {
    let (call, is_within) = call_of(query);
    let is_first = call.contains("] -> PropertyFilter(stage=0, 1 predicate)");
    assert_eq!(is_first, is_within, "{query}: {call}");
    is_first
}

#[test]
fn a_table_is_asked_what_a_query_of_it_is() {
    for query in [
        "SELECT s.name FROM (SELECT p.name, p.team FROM person p) AS s WHERE s.team = 'x'",
        "WITH s AS (SELECT p.name, p.team FROM person p) SELECT s.name FROM s WHERE s.team = 'x'",
        "SELECT s.n FROM (SELECT p.team, count(*) AS n FROM person p GROUP BY p.team) AS s \
         WHERE s.team = 'x'",
        "SELECT s.team FROM (SELECT p.team FROM person p UNION SELECT q.team FROM boss q) AS s \
         WHERE s.team = 'x'",
        "SELECT s.name, q.name AS boss FROM boss q \
         JOIN (SELECT p.name, p.team FROM person p) AS s ON q.team = s.team WHERE s.team = 'x'",
        "SELECT s.name FROM boss q LEFT JOIN (SELECT p.name, p.team FROM person p) AS s \
         ON q.team = s.team WHERE s.team = 'x'",
    ] {
        assert!(is_asked(query), "{query}");
    }
    for query in [
        "SELECT s.name FROM (SELECT p.name, p.team FROM person p ORDER BY p.name LIMIT 3) AS s \
         WHERE s.team = 'x'",
        "SELECT s.n FROM (SELECT p.team, count(*) AS n FROM person p GROUP BY p.team) AS s \
         WHERE s.n > 2",
        "SELECT s.name FROM boss q LEFT JOIN (SELECT p.name, p.team FROM person p) AS s \
         ON q.team = s.team WHERE s.team IS NULL",
    ] {
        assert!(!is_asked(query), "{query}");
    }
}

#[test]
fn a_window_sees_the_rows_that_it_is_of() {
    let ranked = |condition: &str| {
        call_of(&format!(
            "SELECT s.name FROM (SELECT p.name, p.team, row_number() \
             OVER (PARTITION BY p.team, p.town ORDER BY p.pay) AS n FROM person p) AS s \
             WHERE {condition}"
        ))
    };
    let place = |call: &str, step: &str| call.find(step).expect(call);
    // The rows of whole partitions go before the window looks at them.
    let (call, is_within) = ranked("s.team = 'x'");
    assert!(is_within, "{call}");
    assert!(
        place(&call, "PropertyFilter(") < place(&call, "Window("),
        "{call}"
    );
    // Any other are counted first.
    for condition in ["s.n <= 3", "s.name = 'x'", "s.team = s.name"] {
        let (call, is_within) = ranked(condition);
        assert!(is_within, "{call}");
        assert!(place(&call, "Window(") < place(&call, " Filter("), "{call}");
    }
}

#[test]
fn groupings_have_the_keys_that_all_of_them_have() {
    let grouped = |sets: &str| {
        let (_, is_within) = call_of(&format!(
            "SELECT s.n FROM (SELECT p.team, p.town, count(*) AS n FROM person p \
             GROUP BY GROUPING SETS ({sets})) AS s WHERE s.team = 'x'"
        ));
        is_within
    };
    assert!(grouped("(p.team), (p.team, p.town)"));
    assert!(!grouped("(p.team), (p.town)"));
    assert!(!grouped("(p.team, p.town), ()"));
}

#[test]
fn the_first_of_each_is_found_before_it_is_asked() {
    let firsts = |condition: &str| {
        let (call, is_within) = call_of(&format!(
            "SELECT s.name FROM (SELECT DISTINCT ON (p.team) p.team, p.name FROM person p \
             ORDER BY p.team, p.name) AS s WHERE {condition}"
        ));
        assert!(is_within, "{call}");
        let (before, after) = call.split_once("Window(").expect(&call);
        [before, after].map(|part| part.matches("Filter(").count())
    };
    assert_eq!(firsts("s.team = 'x'"), [1, 1]);
    assert_eq!(firsts("s.name = 'x'"), [0, 2]);
}
