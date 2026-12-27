//! The first rows of each part of a window, which are all that is asked for.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::type_check::NoSchema;
use leaph_gql_planner::explain_plan;

/// The call of the plan that asks `condition` of people with `made` of windows.
fn asked(made: &str, condition: &str) -> String {
    let query = format!(
        "SELECT s.name FROM (SELECT p.name, p.team, {made} FROM person p) AS s WHERE {condition}"
    );
    let plan = explain_plan(&leaph_sql::plan(&query, &NoSchema, None).expect(&query));
    let call = plan.lines().find(|line| line.contains("Inline")).unwrap();
    call.to_owned()
}

/// What the window of that says of the first rows.
fn first(made: &str, condition: &str) -> Option<String> {
    let call = asked(made, condition);
    let (_, first) = call.split_once(" FIRST ")?;
    let (first, _) = first.split_once(") -> Filter(").expect(&call);
    Some(first.to_owned())
}

const BY_TEAM: &str = "(PARTITION BY p.team ORDER BY p.pay DESC)";

#[test]
fn a_number_that_is_bounded_asks_for_the_first_rows() {
    let numbered = |condition: &str| first(&format!("row_number() OVER {BY_TEAM} AS n"), condition);
    for (condition, most) in [
        ("s.n <= 3", "Int64(3)"),
        ("s.n = 3", "Int64(3)"),
        ("s.n < 3", "Int64(2)"),
        ("3 >= s.n", "Int64(3)"),
        ("3 = s.n", "Int64(3)"),
        ("3 > s.n", "Int64(2)"),
        ("s.n BETWEEN 2 AND 3", "Int64(3)"),
        ("s.name = 'x' AND s.n <= 3", "Int64(3)"),
        ("s.n <= $1", "$1"),
        ("s.n < $1", "$1"),
    ] {
        let wanted = format!("{most} BY ROW_NUMBER");
        assert_eq!(numbered(condition), Some(wanted), "{condition}");
    }
    for condition in [
        "s.n >= 3",
        "s.n <> 3",
        "3 < s.n",
        "s.n <= s.name",
        "s.n <= 3 OR s.n = 9",
    ] {
        assert_eq!(numbered(condition), None, "{condition}");
    }
}

#[test]
fn no_row_that_another_value_is_made_of_is_left_out() {
    let ranked = |other: &str| {
        let made = format!("rank() OVER {BY_TEAM} AS n, {other} OVER {BY_TEAM} AS o");
        first(&made, "s.n <= 3").is_some()
    };
    for back in [
        "dense_rank()",
        "row_number()",
        "lag(p.pay)",
        "lag(p.pay, 2)",
    ] {
        assert!(ranked(back), "{back}");
    }
    for ahead in [
        "lead(p.pay)",
        "lag(p.pay, p.pay)",
        "count(*)",
        "ntile(4)",
        "percent_rank()",
    ] {
        assert!(!ranked(ahead), "{ahead}");
    }
    let dense = format!("dense_rank() OVER {BY_TEAM} AS n");
    assert_eq!(first(&dense, "s.n <= 3").unwrap(), "Int64(3) BY DENSE_RANK");
    // The window that numbers comes after the one that sees all rows.
    let call = asked(
        &format!("rank() OVER {BY_TEAM} AS n, count(*) OVER () AS o"),
        "s.n <= 3",
    );
    let other = call.find("BY [] ORDER [])").expect(&call);
    assert!(other < call.find(" FIRST ").expect(&call), "{call}");
}

#[test]
fn the_first_of_all_rows_are_read_in_order() {
    let numbered = |made: &str, condition: &str| {
        let call = asked(made, condition);
        let (before, _) = call.split_once("Window(").expect(&call);
        before.rsplit_once(" -> ").map(|_| {
            let steps: Vec<_> = before.trim_end_matches(" -> ").split(" -> ").collect();
            (*steps.last().unwrap()).to_owned()
        })
    };
    let first = |made: &str, condition: &str| numbered(made, condition).unwrap();
    let by_pay = "row_number() OVER (ORDER BY p.pay) AS n";
    assert_eq!(
        first(by_pay, "s.n <= 3"),
        "TopK(1 key, k=Literal(Int64(3)))"
    );
    assert!(first(by_pay, "s.n <= $1").starts_with("TopK(1 key, k="));
    assert!(first(by_pay, "s.n <= 0").contains("Int64(0)"));
    assert!(first(by_pay, "s.n < 0").contains("Int64(0)"));
    assert!(first("row_number() OVER () AS n", "s.n <= 3").starts_with("Limit("));
    // A rank may have peers.
    assert!(!first("rank() OVER (ORDER BY p.pay) AS n", "s.n <= 3").starts_with("TopK"));
}
