//! `ROLLUP`, `CUBE`, `GROUPING SETS` and `GROUPING`: several groupings of the same rows.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::{NoSchema, PropertySchema};
use leaph_gql_planner::{PlanOp, explain_plan};
use leaph_sql::SqlError;

/// `u(id, name, mail, city)`, of whom no two have the same `id` or `mail` or `city`, of which the
/// last may be NULL, `p(a, b, u)` by `a` and `b`, and the edges `likes(since)` from one to another.
struct Shop;

impl PropertySchema for Shop {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let keyword = Keyword::new("INT64");
        let column = |name: &str, required| {
            let of = ValueType::Int64 {
                keyword: keyword.clone(),
            };
            (name.to_owned(), of, required)
        };
        match labels {
            [label] if label == "u" => vec![
                column("id", false),
                column("name", false),
                column("mail", true),
                column("city", false),
            ],
            [label] if label == "p" => {
                vec![column("a", true), column("b", true), column("u", false)]
            }
            _ => Vec::new(),
        }
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["u".to_owned(), "p".to_owned()]
    }

    fn node_key(&self, label: &str) -> Option<String> {
        (label == "u").then(|| "id".to_owned())
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        let keys: &[&[&str]] = if label == "u" {
            &[&["id"], &["mail"], &["city"]]
        } else {
            &[&["a", "b"]]
        };
        let keys = keys.iter();
        keys.map(|key| key.iter().map(|name| (*name).to_owned()).collect())
            .collect()
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["likes".to_owned()]
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        let keyword = Keyword::new("INT64");
        vec![("since".to_owned(), ValueType::Int64 { keyword }, true)]
    }
}

/// What the groupings of `sql` are of, or the column that it is refused for.
fn grouped(sql: &str) -> Result<String, String> {
    match leaph_sql::plan(sql, &Shop, None) {
        Ok(plan) => {
            let done = explain_plan(&plan);
            let of = done.split_once("GROUP BY [").map(|(_, of)| of);
            let of = of.unwrap_or_else(|| panic!("{sql}: {done}"));
            // The aggregates come after.
            Ok(of.split_once("], [").map_or(of, |(of, _)| of).to_owned())
        }
        Err(SqlError::UngroupedColumn { column, .. }) => Err(column),
        Err(why) => panic!("{sql}: {why}"),
    }
}

#[test]
fn a_row_that_the_keys_tell_is_the_same_in_all_of_a_group() {
    for (sql, wanted) in [
        ("SELECT name, count(*) FROM u GROUP BY id", "u.id, u.name"),
        ("SELECT name FROM u GROUP BY mail", "u.mail, u.name"),
        ("SELECT name FROM u GROUP BY _id", "..., u.name"),
        ("SELECT p.u FROM p GROUP BY b, a", "p.b, p.a, p.u"),
        // Each once, wherever it is read and whatever is made of it.
        (
            "SELECT name + 1, name FROM u GROUP BY id HAVING max(city) > mail ORDER BY name, city",
            "u.id, u.name, u.city, u.mail",
        ),
        (
            "SELECT id, name + 1 FROM u GROUP BY id, name + 1",
            "u.id, u.name + Int64(1)",
        ),
        (
            "SELECT u.name, count(p.a) FROM u LEFT JOIN p ON p.u = u.id GROUP BY u.id",
            "u.id, u.name",
        ),
        ("SELECT since FROM likes GROUP BY _id", "..., likes.since"),
        ("SELECT id, count(*) FROM u GROUP BY id", "u.id"),
    ] {
        assert_eq!(grouped(sql).as_deref(), Ok(wanted), "{sql}");
    }
    for (sql, wanted) in [
        // Any number of rows have no city, or have an `a` alone.
        ("SELECT name FROM u GROUP BY city", "u.name"),
        ("SELECT p.u FROM p GROUP BY a", "p.u"),
        // The row of one table says nothing of that of another.
        (
            "SELECT p.a FROM u JOIN p ON p.u = u.id GROUP BY u.id",
            "p.a",
        ),
        (
            "SELECT name FROM (SELECT id, name FROM u) AS d GROUP BY id",
            "__d0_1",
        ),
        ("SELECT name FROM u GROUP BY id + 1", "u.name"),
    ] {
        assert_eq!(
            grouped(sql).as_ref().err().map(String::as_str),
            Some(wanted),
            "{sql}"
        );
    }
}

#[test]
fn windows_and_subqueries_over_groups_read_the_row_too() {
    for (sql, wanted) in [
        (
            "SELECT rank() OVER (PARTITION BY city ORDER BY name) FROM u GROUP BY id",
            "u.id, u.city, u.name",
        ),
        (
            "SELECT sum(name) OVER () FROM u GROUP BY id",
            "u.id, u.name",
        ),
        (
            "SELECT (SELECT count(*) FROM p WHERE p.u = u.name) FROM u GROUP BY u.id",
            "u.id, u.name",
        ),
        (
            "SELECT DISTINCT ON (name) id FROM u GROUP BY id",
            "u.id, u.name",
        ),
    ] {
        assert_eq!(grouped(sql).as_deref(), Ok(wanted), "{sql}");
    }
}

#[test]
fn each_of_several_groupings_has_to_tell_the_row() {
    assert_eq!(
        grouped("SELECT name FROM u GROUP BY GROUPING SETS ((id, city), (id))").as_deref(),
        Ok("SETS (__s0_0, __s0_1, __s0_2), (__s0_0, __s0_2)")
    );
    let refused = grouped("SELECT name FROM u GROUP BY ROLLUP (id)");
    assert_eq!(refused, Err("u.name".to_owned()));
}

/// What the query with `group_by` does.
fn does(select: &str, group_by: &str) -> String {
    let sql = format!("SELECT {select} FROM t GROUP BY {group_by}");
    let plan = leaph_sql::plan(&sql, &NoSchema, None);
    explain_plan(&plan.unwrap_or_else(|why| panic!("{sql}: {why}")))
}

/// The groupings that `group_by` makes, a letter for each key.
fn sets(group_by: &str) -> Vec<String> {
    let sql = format!("SELECT count(*) FROM t GROUP BY {group_by}");
    let plan = leaph_sql::plan(&sql, &NoSchema, None);
    let plan = plan.unwrap_or_else(|why| panic!("{sql}: {why}"));
    let sets = plan.ops().iter().find_map(|op| {
        if let PlanOp::Aggregate { sets, .. } = op {
            return Some(sets);
        }
        None
    });
    let sets = sets.unwrap_or_else(|| panic!("{sql}: no groups"));
    let letter = |place: &u32| char::from_digit(place.saturating_add(10), 36).unwrap();
    let name = |items: &Vec<u32>| items.iter().map(letter).collect();
    sets.iter().map(|set| name(&set.items)).collect()
}

/// What the query that ends with `group_by` is refused for.
fn refused(select: &str, group_by: &str) -> SqlError {
    let sql = format!("SELECT {select} FROM t GROUP BY {group_by}");
    leaph_sql::plan(&sql, &NoSchema, None).unwrap_err()
}

#[test]
fn a_list_says_which_keys_each_grouping_has() {
    let cases: [(&str, &[&str]); 19] = [
        ("ROLLUP (a, b, c)", &["abc", "ab", "a", ""]),
        ("ROLLUP ((a, b), c)", &["abc", "ab", ""]),
        ("CUBE (a, b)", &["ab", "a", "b", ""]),
        ("CUBE (a, (b, c))", &["abc", "a", "bc", ""]),
        ("GROUPING SETS (a, (a, b), ())", &["a", "ab", ""]),
        ("GROUPING SETS ((a), ((b)))", &["a", "b"]),
        ("GROUPING SETS (a, ROLLUP (b, c))", &["a", "bc", "b", ""]),
        ("GROUPING SETS (a, GROUPING SETS (b, ()))", &["a", "b", ""]),
        // Each with each.
        ("a, ROLLUP (b, c)", &["abc", "ab", "a"]),
        ("ROLLUP (a), ROLLUP (b)", &["ab", "a", "b", ""]),
        // A key told twice is one, and so is a grouping if it says so.
        ("ROLLUP (a, a)", &["a", "a", ""]),
        ("GROUPING SETS ((a, (b + 1)), (((b) + 1)))", &["ab", "b"]),
        ("DISTINCT ROLLUP (a, a)", &["a", ""]),
        ("ALL ROLLUP (a, a)", &["a", "a", ""]),
        (
            "DISTINCT ROLLUP (a, b), ROLLUP (a, c)",
            &["abc", "ab", "ac", "a", ""],
        ),
        ("()", &[""]),
        ("(), a", &[]),
        ("(a, b), c", &[]),
        ("a, b", &[]),
    ];
    for (group_by, wanted) in cases {
        assert_eq!(sets(group_by), wanted, "{group_by}");
    }
}

#[test]
fn keys_are_variables_that_a_group_may_lack() {
    let done = does("a, b + 1, sum(c)", "ROLLUP (a, b + 1) ORDER BY a, b + 1");
    assert!(
        done.contains("GROUP BY [SETS (__s0_0, __s0_1), (__s0_0), ()], [Sum()]"),
        "{done}"
    );
    assert!(!done.contains("__s0_m"), "{done}");
    // Only what is asked of is marked.
    let done = does("grouping(b)", "CUBE (a, b)");
    assert!(
        done.contains("SETS (__s0_0, __s0_1, __s0_m1), (__s0_0), (__s0_1, __s0_m1), ()"),
        "{done}"
    );
}

#[test]
fn a_window_over_groups_may_go_by_which_they_are_of() {
    let done = does(
        "rank() OVER (PARTITION BY grouping(a) ORDER BY a)",
        "ROLLUP (a)",
    );
    let place = |of: &str| done.find(of).unwrap_or_else(|| panic!("no {of}: {done}"));
    assert!(place("SETS (") < place("Window("), "{done}");
    let done = does("upper(a) || abs(b)", "ROLLUP (a, b)");
    assert!(
        done.contains("SETS (__s0_0, __s0_1), (__s0_0), ()"),
        "{done}"
    );
}

#[test]
fn grouping_is_asked_of_groups_alone() {
    for sql in [
        "SELECT grouping(a) FROM t",
        "SELECT rank() OVER (ORDER BY grouping(a)) FROM t",
        "SELECT count(*) FROM t WHERE grouping(a) = 0 GROUP BY a",
        "SELECT sum(grouping(a)) FROM t GROUP BY a",
        "SELECT a FROM t GROUP BY a, grouping(a)",
    ] {
        let why = leaph_sql::plan(sql, &NoSchema, None).unwrap_err();
        assert!(matches!(why, SqlError::Grouping), "{sql}: {why}");
    }
}

#[test]
fn a_single_grouping_lacks_no_key() {
    let done = does("a, b", "(a), ((b))");
    assert!(done.contains("GROUP BY [t.a, t.b]"), "{done}");
    let done = does("a, grouping(a, b)", "a, b");
    assert!(
        done.contains("Aggregate(GROUP BY [t.a, t.b], [])"),
        "{done}"
    );
}

#[test]
fn grouping_is_asked_of_keys_alone() {
    for (select, group_by) in [
        ("grouping(b)", "a"),
        ("grouping(b)", "ROLLUP (a)"),
        ("grouping(a, b)", "ROLLUP (a)"),
    ] {
        let why = refused(select, group_by);
        assert!(matches!(why, SqlError::Grouping), "{select}: {why}");
    }
    // 31 are asked of at once, no more.
    let keys = |most| {
        (0..most)
            .map(|key| format!("a{key}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _is_read = does(&format!("grouping({})", keys(31)), &keys(31));
    let why = refused(&format!("grouping({})", keys(32)), &keys(32));
    assert!(matches!(why, SqlError::Grouping), "{why}");
}

#[test]
fn what_is_no_key_is_refused_of_several_groupings_too() {
    for select in ["b", "a + b", "sum(c) + b"] {
        let why = refused(select, "ROLLUP (a)");
        assert!(
            matches!(&why, SqlError::UngroupedColumn { column: b, .. } if b == "t.b"),
            "{select}: {why}"
        );
    }
}

#[test]
fn groupings_are_no_more_than_may_be() {
    let keys = |most| {
        (0..most)
            .map(|key| format!("a{key}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    assert_eq!(sets(&format!("CUBE ({})", keys(12))).len(), 4096);
    for group_by in [
        format!("CUBE ({})", keys(13)),
        format!("CUBE ({}), ROLLUP (b)", keys(12)),
    ] {
        let why = refused("1", &group_by);
        assert!(matches!(why, SqlError::Unsupported { .. }), "{why}");
    }
    let deep = format!("{}a{}", "GROUPING SETS (".repeat(9999), ")".repeat(9999));
    let _why = refused("1", &deep);
}

#[test]
fn the_words_are_names_where_nothing_follows_them() {
    assert_eq!(sets("rollup, cube"), Vec::<String>::new());
    assert_eq!(sets("grouping"), Vec::<String>::new());
}
