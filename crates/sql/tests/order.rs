//! The order in which the tables of a `FROM` are bound.

#![expect(
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::format::{FormatOptions, format_program};
use leaph_gql::parser::parse;
use leaph_gql::type_check::PropertySchema;
use leaph_sql::Lowered;

/// `person(id, name, city)` and `city(id, name)`, each keyed by `id` and a person unique by
/// `name`, and the edges `lives_in(since)` from one to the other.
struct Homes;

impl PropertySchema for Homes {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let columns: &[&str] = match labels {
            [label] if label == "person" => &["id", "name", "city"],
            [label] if label == "city" => &["id", "name"],
            _ => &[],
        };
        let int = |name: &&str| {
            let keyword = Keyword::new("INT64");
            ((*name).to_owned(), ValueType::Int64 { keyword }, false)
        };
        columns.iter().map(int).collect()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned(), "city".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["lives_in".to_owned()]
    }

    fn node_key(&self, _label: &str) -> Option<String> {
        Some("id".to_owned())
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        let keys: &[&str] = if label == "person" {
            &["id", "name"]
        } else {
            &["id"]
        };
        keys.iter().map(|key| vec![(*key).to_owned()]).collect()
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        let keyword = Keyword::new("INT64");
        vec![("since".to_owned(), ValueType::Int64 { keyword }, false)]
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["city".to_owned()])]
    }
}

/// What binds the rows of `sql`, in order: its patterns without their labels, and its lists.
fn bound(sql: &str) -> String {
    let lowered = leaph_sql::lower(sql, &Homes).expect("the query is lowered");
    let Lowered::Gql { statement, .. } = lowered else {
        unreachable!("{sql} reads rows");
    };
    let mut program = parse("RETURN 1").expect("a program");
    if let Some(body) = &mut program.transaction_activity.as_mut().expect("one").body {
        body.first = statement;
    }
    let told = format_program(&program, &FormatOptions::default()).expect("GQL has it");
    let binding = told.lines().filter_map(|line| {
        let binds = line
            .strip_prefix("MATCH ")
            .or_else(|| line.starts_with("OPTIONAL MATCH ").then_some(line))
            .or_else(|| line.strip_prefix("FOR "))?;
        let ends = binds.find(" WHERE ").or_else(|| binds.find(" IN "));
        binds.get(..ends.unwrap_or(binds.len()))
    });
    binding.collect::<Vec<_>>().join(", ")
}

#[test]
fn tables_are_bound_from_the_one_that_is_told() {
    for (sql, wanted) in [
        // Nothing tells of either.
        ("SELECT 1 FROM person p, city c", "(p:person), (c:city)"),
        (
            "SELECT 1 FROM person p JOIN city c ON c.name = p.city",
            "(p:person), (c:city)",
        ),
        // An edge leads on from the first to the last, however late it is written.
        (
            "SELECT 1 FROM person p, city c, lives_in l WHERE l.src = p.id AND l.dst = c.id",
            "(p:person)-[l:lives_in]->(c:city)",
        ),
        (
            "SELECT 1 FROM person p JOIN lives_in l ON l.src = p.id JOIN city c ON c.id = l.dst \
             WHERE c.id = 7",
            "(p:person)-[l:lives_in]->(c:city)",
        ),
        (
            "SELECT c.name FROM city c JOIN lives_in l ON c.id = l.dst WHERE l.src = 7",
            "(__src_l:person)-[l:lives_in]->(c:city)",
        ),
        (
            "SELECT c.name FROM city c JOIN lives_in l ON c.id = l.dst WHERE l.src IN (7, 8)",
            "(__src_l:person)-[l:lives_in]->(c:city)",
        ),
        (
            "SELECT c.name FROM city c JOIN lives_in l ON c.id = l.dst WHERE l.src NOT IN (7, 8)",
            "(c:city), (__src_l:person)-[l:lives_in]->(c:city)",
        ),
        // Both ends are told: it leads on from one of them.
        (
            "SELECT 1 FROM person p, lives_in l, city c \
             WHERE l.src = p.id AND l.dst = c.id AND c.id = 7 AND p.id = 1",
            "(p:person), (p:person)-[l:lives_in]->(c:city)",
        ),
        // A person is told by a name, which is unique, and a city is not.
        (
            "SELECT 1 FROM city c, person p WHERE p.city = c.name AND p.name = 4",
            "(p:person), (c:city)",
        ),
        (
            "SELECT 1 FROM person p, city c WHERE p.name = c.name",
            "(c:city), (p:person)",
        ),
        // Those of a list are looked for by their keys.
        (
            "SELECT 1 FROM person p JOIN (VALUES (1), (2)) v (n) ON v.n = p.id",
            "__d0, (p:person)",
        ),
        // One that costs a little less is no reason.
        (
            "SELECT 1 FROM person p, (VALUES (1), (2)) v (n)",
            "(p:person), __d0",
        ),
    ] {
        assert_eq!(bound(sql), wanted, "{sql}");
    }
}

#[test]
fn a_table_that_may_be_missing_stays_where_it_is() {
    for (sql, wanted) in [
        (
            "SELECT 1 FROM person p LEFT JOIN city c ON c.name = p.city JOIN person q \
             ON q.city = p.city WHERE q.id = 7",
            "(p:person), OPTIONAL MATCH (c:city), (q:person)",
        ),
        (
            "SELECT 1 FROM person p JOIN person q ON q.city = p.city LEFT JOIN city c \
             ON c.name = p.city WHERE q.id = 7",
            "(q:person), (p:person), OPTIONAL MATCH (c:city)",
        ),
        // A lateral query comes after what it may read, and that is all of those before it.
        (
            "SELECT 1 FROM person p, LATERAL (VALUES (p.id)) v (n), city c WHERE c.id = v.n",
            "(p:person), __d0, (c:city)",
        ),
        (
            "SELECT 1 FROM city c, person p, LATERAL (VALUES (p.id)) v (n) WHERE c.id = v.n",
            "(c:city), (p:person), __d0",
        ),
    ] {
        assert_eq!(bound(sql), wanted, "{sql}");
    }
}

#[test]
fn a_column_is_of_the_tables_that_its_condition_joins() {
    // `since` is of the edge, and `city` of `p` alone among those before `q`.
    let sql = "SELECT * FROM person p JOIN lives_in l ON l.src = p.id AND city = since \
               JOIN person q ON q.id = l.dst WHERE q.id = 7";
    let lowered = leaph_sql::lower(sql, &Homes).expect("the query is lowered");
    let Lowered::Gql { columns, .. } = lowered else {
        unreachable!("{sql} reads rows");
    };
    assert_eq!(
        bound(sql),
        "(q:person), (p:person)-[l:lives_in]->(__dst_l:city)"
    );
    // `*` has them as they are written.
    assert_eq!(columns.join(" "), "id name city src dst since id name city");
}
