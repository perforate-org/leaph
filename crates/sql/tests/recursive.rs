//! `WITH RECURSIVE`: what a query that reads itself does, and how it may not.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::explain_plan;
use leaph_sql::{Construct, Misrecursion, Parsed, SqlError};

/// `person(name, boss, pay)`.
struct Firm;

impl PropertySchema for Firm {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["person"] {
            return Vec::new();
        }
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let pay = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let columns = [("name", text.clone()), ("boss", text), ("pay", pay)];
        let columns = columns.map(|(name, value_type)| (name.to_owned(), value_type, false));
        columns.to_vec()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// What `sql` does.
fn does(sql: &str) -> String {
    let plan = leaph_sql::plan(sql, &Firm, None);
    explain_plan(&plan.unwrap_or_else(|why| panic!("{sql}: {why}")))
}

/// What `sql` is refused for.
fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &Firm, None).unwrap_err()
}

#[test]
fn the_step_goes_by_the_newest_rows() {
    let done = does(
        "WITH RECURSIVE t(n) AS (VALUES (1) UNION ALL SELECT n + 1 FROM t WHERE n < 5) \
         SELECT n FROM t",
    );
    let fixpoint = "Fixpoint [For(__d1) -> Project(1 column)] of __r0 \
                    [For(__d3) -> Filter(__d3.__d0_0 < Int64(5)) -> Project(1 column)]";
    assert!(done.contains(fixpoint), "{done}");
}

#[test]
fn a_union_keeps_each_row_once_and_the_newest_come_before_what_joins_them() {
    let steps = |sql: &str| {
        let done = does(sql);
        let (_, step) = done.split_once(" of __r0 [").unwrap();
        assert!(done.contains("Fixpoint DISTINCT ["), "{done}");
        step.split_once("]\n").unwrap().0.to_owned()
    };
    let of = |from: &str| {
        steps(&format!(
            "WITH RECURSIVE u AS (SELECT name FROM person WHERE boss IS NULL \
             UNION SELECT p.name FROM {from}) SELECT * FROM u"
        ))
    };
    let joined = of("person p JOIN u ON p.boss = u.name");
    assert!(joined.starts_with("For("), "{joined}");
    assert_eq!(joined.matches("PropertyFilter").count(), 1, "{joined}");
    let other = "person p JOIN person o ON o.boss = p.name JOIN u ON p.boss = u.name";
    let other = of(other);
    assert!(other.starts_with("For("), "{other}");
    assert_eq!(other.matches("Filter(").count(), 2, "{other}");
    // A join that may find none stays where it is written.
    let left = of("person p LEFT JOIN person o ON o.boss = p.name JOIN u ON p.boss = u.name");
    assert!(!left.starts_with("For("), "{left}");
}

#[test]
fn columns_stay_as_they_are_written() {
    let sql = "WITH RECURSIVE u(who, deep) AS (SELECT name, 0 FROM person UNION ALL \
               SELECT x.name, x.deep + 1 FROM (SELECT * FROM person p JOIN u ON p.boss = u.who) x) \
               SELECT *, pay FROM person, u";
    let shape = Parsed::of(sql).unwrap().shape(&Firm).unwrap();
    let names: Vec<_> = shape.columns.iter().map(|column| &*column.name).collect();
    assert_eq!(names, ["name", "boss", "pay", "who", "deep", "pay"]);
}

#[test]
fn the_types_are_those_of_what_there_is_to_begin_with() {
    let shape = |sql: &str| Parsed::of(sql).unwrap().shape(&Firm).unwrap();
    let types = |sql: &str| {
        let columns = shape(sql).columns.into_iter();
        columns.map(|column| column.value_type).collect::<Vec<_>>()
    };
    let sql = "WITH RECURSIVE u AS (SELECT name, pay FROM person WHERE name = $1 UNION ALL \
               SELECT p.name, u.pay FROM person p JOIN u ON p.boss = u.name WHERE u.pay > $2) \
               SELECT * FROM u";
    assert_eq!(types(sql), types("SELECT name, pay FROM person"));
    let parameters: Vec<_> = shape(sql).parameters.into_iter().collect();
    let of_columns = shape("SELECT 1 FROM person WHERE name = $1 AND pay > $2").parameters;
    assert_eq!(parameters, of_columns.into_iter().collect::<Vec<_>>());
}

#[test]
fn a_query_reads_itself_once_in_its_step() {
    let whys = [
        ("SELECT name FROM u", Misrecursion::Form),
        (
            "SELECT name FROM person INTERSECT SELECT name FROM u",
            Misrecursion::Form,
        ),
        (
            "SELECT name FROM u UNION SELECT name FROM person",
            Misrecursion::First,
        ),
        (
            "SELECT name FROM person UNION ALL SELECT a.name FROM u a, u b",
            Misrecursion::Twice,
        ),
        (
            "SELECT name FROM person UNION ALL \
             SELECT name FROM person WHERE name IN (SELECT name FROM u)",
            Misrecursion::Subquery,
        ),
        (
            "SELECT name FROM person UNION ALL SELECT p.name FROM person p \
             JOIN person o ON EXISTS (SELECT 1 FROM u WHERE u.name = p.name)",
            Misrecursion::Subquery,
        ),
        (
            "SELECT name FROM person UNION ALL \
             SELECT p.name FROM person p LEFT JOIN u ON p.boss = u.name",
            Misrecursion::OuterJoin,
        ),
        (
            "SELECT name FROM person UNION ALL \
             (SELECT name FROM u INTERSECT SELECT boss FROM person)",
            Misrecursion::SetOperation,
        ),
        (
            "SELECT name FROM person UNION ALL \
             (SELECT boss FROM person EXCEPT SELECT name FROM u)",
            Misrecursion::SetOperation,
        ),
        (
            "SELECT name FROM person UNION ALL SELECT max(name) FROM u",
            Misrecursion::Aggregate,
        ),
    ];
    for (query, expected) in whys {
        let sql = format!("WITH RECURSIVE u AS ({query}) SELECT * FROM u");
        let why = refused(&sql);
        assert!(
            matches!(&why, SqlError::Recursion { name, why, .. } if name == "u" && *why == expected),
            "{sql}: {why}"
        );
    }
    let sorted = refused(
        "WITH RECURSIVE u AS (SELECT name FROM person UNION SELECT name FROM u ORDER BY name) \
         SELECT * FROM u",
    );
    assert!(
        matches!(
            &sorted,
            SqlError::Unsupported {
                construct: Construct::With,
                ..
            }
        ),
        "{sorted}"
    );
    let narrow = refused(
        "WITH RECURSIVE u AS (SELECT name, pay FROM person UNION SELECT name FROM u) \
         SELECT * FROM u",
    );
    assert!(
        matches!(
            narrow,
            SqlError::SetArity {
                operator: "UNION",
                at: Some(_)
            }
        ),
        "{narrow}"
    );
}

#[test]
fn what_a_query_may_do_beside_reading_itself() {
    for query in [
        // It does not read itself, and is as any other.
        "SELECT name FROM person ORDER BY name LIMIT 3",
        "SELECT name FROM person UNION SELECT boss FROM person EXCEPT SELECT 'a'",
        // What comes before the last UNION is all there to begin with.
        "SELECT name FROM person UNION SELECT boss FROM person UNION ALL SELECT name FROM u",
        "SELECT name FROM person UNION ALL (SELECT name FROM u EXCEPT SELECT boss FROM person)",
        "SELECT name FROM person UNION ALL (SELECT boss FROM person UNION SELECT name FROM u)",
        "SELECT name FROM person UNION SELECT name FROM u GROUP BY name",
        "SELECT name FROM person UNION SELECT name FROM u \
         WHERE EXISTS (SELECT 1 FROM person p WHERE p.boss = u.name)",
        "SELECT name FROM person UNION ALL SELECT u.name FROM u, (WITH RECURSIVE v AS \
         (SELECT 1 AS n UNION ALL SELECT n + 1 FROM v WHERE n < 3) SELECT n FROM v) w",
        "SELECT name FROM person UNION ALL (WITH v AS (SELECT 1 AS n) SELECT u.name FROM u, v)",
        "SELECT name FROM person UNION SELECT name FROM (SELECT DISTINCT name FROM u) x",
    ] {
        let sql = format!("WITH RECURSIVE u AS ({query}) SELECT count(*) FROM u, u AS again");
        does(&sql);
    }
}

#[test]
fn a_query_within_a_step_reads_the_one_around_it() {
    let done = does(
        "WITH RECURSIVE u(n) AS (SELECT 1 UNION ALL SELECT m FROM (WITH RECURSIVE v(m) AS \
         (SELECT n FROM u UNION ALL SELECT m + 1 FROM v WHERE m < 3) SELECT m FROM v) x) \
         SELECT n FROM u",
    );
    assert_eq!(done.matches("Fixpoint").count(), 2, "{done}");
    let outer = done.find("of __r0").unwrap();
    assert!(done.rfind("Fixpoint").unwrap() > outer, "{done}");
}
