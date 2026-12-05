//! SQL plans the same as the GQL it means.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{ExprKind, Keyword, SimpleQueryStatement, Statement, ValueType};
use leaph_gql::type_check::{NoSchema, PropertySchema};
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema, explain_plan};
use leaph_sql::{Construct, SqlError};

/// `person(name, age, email, city)`; every other label is undeclared.
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels == ["person"] {
            let text = || ValueType::String {
                min_length: None,
                max_length: None,
            };
            let int = ValueType::Int64 {
                keyword: Keyword::new("INT64"),
            };
            vec![
                ("name".to_owned(), text(), false),
                ("age".to_owned(), int, false),
                ("email".to_owned(), text(), false),
                ("city".to_owned(), text(), false),
            ]
        } else {
            Vec::new()
        }
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

fn gql_plan(gql: &str, schema: &dyn PropertySchema) -> PhysicalPlan {
    let program = leaph_gql::parser::parse(gql).unwrap();
    let statement: Statement = program.transaction_activity.unwrap().body.unwrap().first;
    build_statement_plan_with_schema(&statement, None, schema).unwrap()
}

/// `sql` plans exactly as `gql` does.
fn same_plan(sql: &str, gql: &str) {
    let from_sql = leaph_sql::plan(sql, &People, None).unwrap();
    let from_gql = gql_plan(gql, &People);
    assert_eq!(explain_plan(&from_sql), explain_plan(&from_gql), "{sql}");
}

#[test]
fn columns_and_filter() {
    same_plan(
        "SELECT name, p.age AS years FROM person AS p WHERE p.age > 30 AND city = 'Tokyo'",
        "MATCH (p:person) WHERE p.age > 30 AND p.city = 'Tokyo' RETURN p.name AS name, p.age AS years",
    );
}

#[test]
fn unquoted_names_fold_to_lower_case() {
    same_plan(
        "SELECT NAME FROM Person",
        "MATCH (person:person) RETURN person.name AS name",
    );
}

#[test]
fn star_expands_to_declared_columns() {
    same_plan(
        "SELECT * FROM person",
        "MATCH (person:person) RETURN person.name AS name, person.age AS age, person.email AS email, person.city AS city",
    );
}

#[test]
fn order_by_reads_output_names_and_positions() {
    same_plan(
        "SELECT name AS n, age FROM person ORDER BY n DESC, 2 NULLS FIRST LIMIT 10 OFFSET 5",
        "MATCH (person:person) RETURN person.name AS n, person.age AS age ORDER BY n DESC, age NULLS FIRST OFFSET 5 LIMIT 10",
    );
}

#[test]
fn order_by_reads_input_columns() {
    same_plan(
        "SELECT name FROM person ORDER BY age",
        "MATCH (person:person) RETURN person.name AS name ORDER BY person.age",
    );
}

#[test]
fn group_by_with_aggregates() {
    same_plan(
        "SELECT city, count(*), avg(age) AS mean FROM person GROUP BY city",
        "MATCH (person:person) RETURN person.city AS city, count(*) AS count, avg(person.age) AS mean GROUP BY city",
    );
}

#[test]
fn predicates() {
    same_plan(
        "SELECT name FROM person WHERE age BETWEEN 20 AND 30 AND email IS NOT NULL",
        "MATCH (person:person) WHERE person.age >= 20 AND person.age <= 30 AND person.email IS NOT NULL RETURN person.name AS name",
    );
}

/// GQL writes `IN` lists only in its dialects, so this one is checked on the lowered statement.
#[test]
fn in_list() {
    let sql = "SELECT name FROM person WHERE city NOT IN ('Tokyo', 'Osaka')";
    let Statement::Query(query) = leaph_sql::to_gql(sql, &People).unwrap() else {
        panic!("a query lowers to a query");
    };
    let Some(SimpleQueryStatement::Match(matched)) = query.left.parts.first() else {
        panic!("a SELECT FROM a table lowers to a MATCH");
    };
    let filter = matched.pattern.where_clause.as_ref().unwrap();
    assert!(
        matches!(&filter.kind, ExprKind::InList { list, negated: true, .. } if list.len() == 2),
        "{filter:?}"
    );
    leaph_sql::plan(sql, &People, None).unwrap();
}

#[test]
fn parameters_and_distinct() {
    same_plan(
        "SELECT DISTINCT city FROM person WHERE email = $1",
        "MATCH (person:person) WHERE person.email = $1 RETURN DISTINCT person.city AS city",
    );
}

#[test]
fn graph_qualified_table() {
    same_plan(
        "SELECT name FROM social.person",
        "USE social MATCH (person:person) RETURN person.name AS name",
    );
}

#[test]
fn select_without_from() {
    same_plan("SELECT 1 + 2 AS three", "RETURN 1 + 2 AS three");
}

#[test]
fn undeclared_label_reads_any_column() {
    let plan = leaph_sql::plan("SELECT title FROM post", &People, None).unwrap();
    assert!(!plan.ops().is_empty());
}

#[test]
fn unknown_column_is_refused() {
    let err = leaph_sql::plan("SELECT height FROM person", &People, None).unwrap_err();
    assert!(
        matches!(err, SqlError::UnknownColumn { ref column, .. } if column == "height"),
        "{err}"
    );
}

#[test]
fn star_over_an_undeclared_label_is_refused() {
    let err = leaph_sql::plan("SELECT * FROM post", &NoSchema, None).unwrap_err();
    assert!(matches!(err, SqlError::NoColumns { .. }), "{err}");
}

#[test]
fn unsupported_constructs_are_refused() {
    let cases = [
        (
            "SELECT a.name FROM person a JOIN person b ON a.name = b.name",
            Construct::Join,
        ),
        (
            "SELECT name FROM person UNION SELECT name FROM person",
            Construct::QueryBody,
        ),
        ("WITH t AS (SELECT 1) SELECT * FROM t", Construct::With),
        (
            "SELECT name FROM person WHERE age IN (SELECT 1)",
            Construct::Subquery,
        ),
        ("SELECT row_number() OVER () FROM person", Construct::Window),
        ("SELECT md5(name) FROM person", Construct::Function),
        (
            "SELECT city FROM person GROUP BY city HAVING count(*) > 1",
            Construct::Having,
        ),
        ("DELETE FROM person", Construct::Statement),
    ];
    for (sql, construct) in cases {
        let err = leaph_sql::plan(sql, &People, None).unwrap_err();
        assert!(
            matches!(err, SqlError::Unsupported { construct: found, .. } if found == construct),
            "{sql}: {err}"
        );
    }
}

#[test]
fn group_by_key_must_be_selected() {
    let err =
        leaph_sql::plan("SELECT count(*) FROM person GROUP BY city", &People, None).unwrap_err();
    assert!(matches!(err, SqlError::UngroupedKey(_)), "{err}");
}

#[test]
fn one_statement_only() {
    let err = leaph_sql::plan("SELECT 1; SELECT 2", &People, None).unwrap_err();
    assert!(
        matches!(err, SqlError::StatementCount { found: 2 }),
        "{err}"
    );
}
