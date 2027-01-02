//! SQL plans the same as the GQL it means.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

#[cfg(feature = "cypher")]
use leaph_gql::ast::Expr;
use leaph_gql::ast::{ExprKind, Keyword, SimpleQueryStatement, Statement, ValueType};
#[cfg(feature = "cypher")]
use leaph_gql::format::{FormatOptions, format_expr, format_program};
#[cfg(feature = "cypher")]
use leaph_gql::type_check::Arbiter;
use leaph_gql::type_check::{NoSchema, PropertySchema};
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema, explain_plan};
use leaph_sql::{Construct, Effect, Lowered, Parsed, Setting, SqlError};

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

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        let unique = [&["name"][..], &["email"], &["age", "city"]];
        let unique = unique.into_iter().filter(|_| label == "person");
        let owned = |key: &[&str]| key.iter().map(|name| (*name).to_owned()).collect();
        unique.map(owned).collect()
    }

    fn node_constraint(&self, label: &str, name: &str) -> Option<Vec<String>> {
        let owned = |key: [&str; 2]| key.map(str::to_owned).to_vec();
        (label == "person" && name == "person_age_city_key").then(|| owned(["age", "city"]))
    }

    fn node_unfilled_properties(&self, _label: &str) -> Vec<String> {
        vec!["city".to_owned()]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// `person(name)` keyed by `name`, `city(name)` without a key, and the edge label
/// `lives_in(since)` from person to city.
struct Places;

impl PropertySchema for Places {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        match labels {
            [label] if label == "person" || label == "city" => vec![(
                "name".to_owned(),
                ValueType::String {
                    min_length: None,
                    max_length: None,
                },
                false,
            )],
            _ => Vec::new(),
        }
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned(), "city".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["lives_in".to_owned()]
    }

    fn node_key(&self, label: &str) -> Option<String> {
        (label == "person").then(|| "name".to_owned())
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        if label == "lives_in" {
            vec![(
                "since".to_owned(),
                ValueType::Int64 {
                    keyword: Keyword::new("INT64"),
                },
                false,
            )]
        } else {
            Vec::new()
        }
    }

    fn edge_endpoint_types(&self, label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        if label == "lives_in" {
            vec![(vec!["person".to_owned()], vec!["city".to_owned()])]
        } else {
            Vec::new()
        }
    }
}

/// `Person(firstName)` and the labels `Tag` and `TAG`, which differ only in case.
struct Camel;

impl PropertySchema for Camel {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels == ["Person"] {
            let text = ValueType::String {
                min_length: None,
                max_length: None,
            };
            vec![("firstName".to_owned(), text, false)]
        } else {
            Vec::new()
        }
    }

    fn node_labels(&self) -> Vec<String> {
        ["Person", "Tag", "TAG"].map(str::to_owned).to_vec()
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
fn catalog_names_match_in_any_case() {
    same_plan(
        "SELECT NAME FROM Person",
        "MATCH (person:person) RETURN person.name AS name",
    );
    let camel = |sql: &str, gql: &str| {
        let from_sql = leaph_sql::plan(sql, &Camel, None).unwrap();
        assert_eq!(
            explain_plan(&from_sql),
            explain_plan(&gql_plan(gql, &Camel)),
            "{sql}"
        );
    };
    camel(
        "SELECT firstname, P.FIRSTNAME AS again FROM person AS p WHERE \"firstName\" = 'a'",
        "MATCH (p:Person) WHERE p.firstName = 'a' \
         RETURN p.firstName AS firstName, p.firstName AS again",
    );
    camel(
        "INSERT INTO PERSON (FirstName) VALUES ('a')",
        "INSERT (:Person {firstName: 'a'})",
    );
    // A label the catalog does not hold, and its undeclared properties, are read as written.
    camel(
        "SELECT nickName FROM Post",
        "MATCH (post:Post) RETURN post.nickName AS nickname",
    );
    let err = leaph_sql::plan("SELECT * FROM tag", &Camel, None).unwrap_err();
    assert!(matches!(err, SqlError::AmbiguousName(_)), "{err}");
}

#[test]
fn star_expands_to_declared_columns() {
    same_plan(
        "SELECT * FROM person",
        "MATCH (person:person) RETURN person.name AS name, person.age AS age, \
         person.email AS email, person.city AS city",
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
            "SELECT * FROM (WITH t AS (DELETE FROM person) SELECT 1) u",
            Construct::With,
        ),
        (
            "SELECT count(DISTINCT id) OVER () FROM person",
            Construct::Window,
        ),
        ("CREATE ROLE r", Construct::Statement),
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
fn rows_group_by_any_expression() {
    same_plan(
        "SELECT count(*) FROM person GROUP BY city",
        "MATCH (person:person) RETURN count(*) AS count GROUP BY person.city",
    );
    // An output column by its name or its position is what it computes.
    let decades = "MATCH (person:person) RETURN int8div(person.age, 10) AS decade, count(*) AS count \
                   GROUP BY int8div(person.age, 10)";
    for key in ["decade", "1", "age / 10"] {
        let sql = format!("SELECT age / 10 AS decade, count(*) FROM person GROUP BY {key}");
        same_plan(&sql, decades);
    }
    // A column of the table comes before an output column of the same name.
    same_plan(
        "SELECT age / 10 AS age, count(*) FROM person GROUP BY age",
        "MATCH (person:person) RETURN int8div(person.age, 10) AS age, count(*) AS count \
         GROUP BY person.age",
    );
    for key in ["0", "3"] {
        let sql = format!("SELECT city, count(*) FROM person GROUP BY {key}");
        let err = leaph_sql::plan(&sql, &People, None).unwrap_err();
        assert!(matches!(err, SqlError::Position { .. }), "{err}");
    }
}

#[test]
fn columns_may_be_called_the_same() {
    let sql = "SELECT a.name, b.name, a.age AS name FROM person a, person b ORDER BY 2";
    let lowered = leaph_sql::lower(sql, &People).unwrap();
    let Lowered::Gql {
        statement, columns, ..
    } = lowered
    else {
        panic!("it reads");
    };
    assert_eq!(columns, ["name"; 3], "as SQL calls them");
    let plan = build_statement_plan_with_schema(&statement, None, &People).unwrap();
    let apart = gql_plan(
        "MATCH (a:person) MATCH (b:person) \
         RETURN a.name AS name, b.name AS __c1, a.age AS __c2 ORDER BY __c1",
        &People,
    );
    assert_eq!(explain_plan(&plan), explain_plan(&apart), "told apart");
    let sorted = |key: &str| {
        let sql = format!("SELECT a.name, {key} FROM person a, person b ORDER BY name");
        leaph_sql::lower(&sql, &People)
    };
    assert!(sorted("a.name").is_ok(), "either is the same");
    assert!(
        matches!(sorted("b.name"), Err(SqlError::AmbiguousColumn { .. })),
        "it may be either"
    );
}

#[test]
fn one_statement_only() {
    let err = leaph_sql::plan("SELECT 1; SELECT 2", &People, None).unwrap_err();
    assert!(
        matches!(err, SqlError::StatementCount { found: 2 }),
        "{err}"
    );
}

#[test]
fn inner_join_checks_each_condition_as_early_as_it_can() {
    same_plan(
        "SELECT a.name, b.name AS friend FROM person a JOIN person b \
         ON a.city = b.city AND a.email = $1 WHERE a.age > 30 AND b.age < a.age",
        "MATCH (a:person) WHERE a.email = $1 AND a.age > 30 \
         MATCH (b:person) WHERE a.city = b.city AND b.age < a.age \
         RETURN a.name AS name, b.name AS friend",
    );
}

#[test]
fn comma_and_cross_join() {
    let gql = "MATCH (a:person) MATCH (b:person) RETURN a.name AS x, b.age AS y";
    same_plan(
        "SELECT a.name AS x, b.age AS y FROM person a, person b",
        gql,
    );
    same_plan(
        "SELECT a.name AS x, b.age AS y FROM person a CROSS JOIN person b",
        gql,
    );
}

#[test]
fn left_join_is_an_optional_match() {
    same_plan(
        "SELECT p.name, q.name AS older FROM person p LEFT JOIN person q ON q.age > p.age \
         WHERE p.city = 'Tokyo'",
        "MATCH (p:person) WHERE p.city = 'Tokyo' OPTIONAL MATCH (q:person) WHERE q.age > p.age \
         RETURN p.name AS name, q.name AS older",
    );
    same_plan(
        "SELECT p.name FROM person p LEFT JOIN person q ON q.age > p.age WHERE q.name IS NULL",
        "MATCH (p:person) OPTIONAL MATCH (q:person) WHERE q.age > p.age \
         FILTER WHERE q.name IS NULL RETURN p.name AS name",
    );
}

#[test]
fn join_names_must_be_unambiguous() {
    let refused = |sql| leaph_sql::plan(sql, &People, None).unwrap_err();
    let err = refused("SELECT name FROM person a, person b");
    assert!(
        matches!(err, SqlError::AmbiguousColumn { ref column, .. } if column == "name"),
        "{err}"
    );
    let err = refused("SELECT age FROM person, person");
    assert!(
        matches!(err, SqlError::DuplicateTable(ref table) if table == "person"),
        "{err}"
    );
    let err = refused("SELECT a.name, b.name FROM person a, person b");
    assert!(
        matches!(err, SqlError::DuplicateColumn(ref column) if column == "name"),
        "{err}"
    );
    let err = refused("SELECT a.age FROM person a JOIN person b ON a.age = c.age, person c");
    assert!(
        matches!(err, SqlError::NoTable { ref name, .. } if name == "c"),
        "{err}"
    );
}

#[test]
fn unlowered_joins_are_refused() {
    for sql in [
        "SELECT a.age FROM person a LEFT JOIN person b",
        "SELECT a.age FROM person a RIGHT JOIN person b",
        "SELECT a.age FROM person a FULL JOIN person b",
        "SELECT a.age FROM person a, GRAPH_TABLE (MATCH (n) COLUMNS (n.age AS x)) g",
    ] {
        let err = leaph_sql::plan(sql, &People, None).unwrap_err();
        assert!(
            matches!(
                err,
                SqlError::Unsupported {
                    construct: Construct::Join,
                    ..
                }
            ),
            "{sql}: {err}"
        );
    }
}

#[test]
fn having_filters_groups() {
    same_plan(
        "SELECT city, count(*) AS n FROM person GROUP BY city \
         HAVING count(*) > 1 AND max(age) < 60 AND city <> 'Osaka'",
        "MATCH (person:person) RETURN person.city AS city, count(*) AS n GROUP BY city \
         HAVING count(*) > 1 AND max(person.age) < 60 AND person.city <> 'Osaka'",
    );
}

#[test]
fn insert_rows_as_vertices() {
    same_plan(
        "INSERT INTO person (name, age) VALUES ('Ann', 31), ('Bo', $1)",
        "FOR __row IN [{name: 'Ann', age: 31}, {name: 'Bo', age: CAST($1 AS INT64)}] \
         INSERT (:person {name: __row.name, age: __row.age})",
    );
    same_plan(
        "INSERT INTO person VALUES ('Ann', 31, 'a@x', 'Tokyo')",
        "INSERT (:person {name: 'Ann', age: 31, email: 'a@x', city: 'Tokyo'})",
    );
    same_plan(
        "INSERT INTO social.person (name) VALUES ('Ann')",
        "USE social INSERT (:person {name: 'Ann'})",
    );
}

#[test]
fn a_value_left_to_its_default_is_not_written() {
    same_plan(
        "INSERT INTO person (name, age) VALUES ('Ann', DEFAULT), (DEFAULT, 31)",
        "INSERT (:person {name: 'Ann'}), (:person {age: 31})",
    );
    same_plan("INSERT INTO person DEFAULT VALUES", "INSERT (:person)");
    let refused: [(&str, &dyn PropertySchema); 4] = [
        (
            "INSERT INTO person (_id, name) VALUES (DEFAULT, 'Ann')",
            &People,
        ),
        (
            "INSERT INTO lives_in (src, dst) VALUES (DEFAULT, $b)",
            &Places,
        ),
        ("INSERT INTO person (name) DEFAULT VALUES", &People),
        ("SELECT DEFAULT FROM person", &People),
    ];
    for (sql, schema) in refused {
        assert!(leaph_sql::plan(sql, schema, None).is_err(), "{sql}");
    }
}

#[test]
fn update_sets_from_the_old_row() {
    same_plan(
        "UPDATE person SET age = age + 1 WHERE name = 'Ann'",
        "MATCH (person:person) WHERE person.name = 'Ann' SET person.age = person.age + 1",
    );
    same_plan(
        "UPDATE person AS p SET name = p.city, city = name",
        "MATCH (p:person) LET __set_name = p.city, __set_city = p.name \
         SET p.name = __set_name, p.city = __set_city",
    );
}

#[test]
fn delete_takes_the_label_off_and_deletes_unlabelled_vertices() {
    same_plan(
        "DELETE FROM person WHERE age < 18",
        "MATCH (person:person) WHERE person.age < 18 \
         REMOVE person.name, person.age, person.email, person.city, person:person \
         FILTER person IS NOT LABELED % NODETACH DELETE person",
    );
}

#[test]
fn insert_with_an_id_adds_the_label_to_that_vertex() {
    same_plan(
        "INSERT INTO person (id, name) VALUES ($a, 'Ann'), ($b, 'Bob')",
        "FOR __row IN [{_id: $a, name: 'Ann'}, {_id: $b, name: 'Bob'}] \
         OPTIONAL MATCH (__v0) WHERE ELEMENT_ID(__v0) = __row._id \
         AND __v0 IS NOT LABELED person SET __v0:person, __v0.name = __row.name",
    );
    // An edge's `id` is the database's own.
    let err = leaph_sql::plan(
        "INSERT INTO lives_in (id, src, dst) VALUES ($e, $a, $b)",
        &Places,
        None,
    )
    .unwrap_err();
    assert!(matches!(err, SqlError::ImplicitColumnWrite { .. }), "{err}");
    let err =
        leaph_sql::plan("INSERT INTO person (id, id) VALUES ($a, $a)", &People, None).unwrap_err();
    assert!(matches!(err, SqlError::RedeclaredColumn { .. }), "{err}");
}

#[test]
fn delete_keeps_a_column_another_label_still_shows() {
    // `name` is declared by `person` and by `city`: a vertex that keeps `city` keeps its name.
    same_plan_in_places(
        "DELETE FROM person",
        "MATCH (person:person) \
         REMOVE person:person \
         SET person.name = CASE WHEN person IS LABELED city THEN person.name END FILTER person IS NOT LABELED % NODETACH DELETE person",
    );
}

#[test]
fn a_row_may_leave_the_last_columns_out() {
    let plan = |sql: &str| format!("{:?}", leaph_sql::to_gql(sql, &People).unwrap());
    assert_eq!(
        plan("INSERT INTO person VALUES ('Ann', 31), ('Bob', 25)"),
        plan("INSERT INTO person (name, age) VALUES ('Ann', 31), ('Bob', 25)"),
    );
}

#[test]
fn malformed_changes_are_refused() {
    let refused = |sql: &str| leaph_sql::plan(sql, &People, None).unwrap_err();
    let err = refused("INSERT INTO person (name, age) VALUES ('Ann')");
    assert!(
        matches!(
            err,
            SqlError::InsertArity {
                columns: 2,
                values: 1,
                at: Some(_)
            }
        ),
        "{err}"
    );
    for rows in ["('Ann', 31), ('Bob')", "('Ann'), ('Bob', 25)"] {
        let err = refused(&format!("INSERT INTO person VALUES {rows}"));
        assert!(
            matches!(err, SqlError::ValuesArity { at: Some(_) }),
            "{err}"
        );
    }
    let err = refused("INSERT INTO person VALUES ('Ann', 31, 'a@x', 'Tokyo', 1)");
    assert!(
        matches!(
            err,
            SqlError::InsertArity {
                columns: 4,
                values: 5,
                ..
            }
        ),
        "{err}"
    );
    let err = refused("INSERT INTO person (height) VALUES (1)");
    assert!(matches!(err, SqlError::UnknownColumn { .. }), "{err}");
    let err = refused("INSERT INTO person (name, name) VALUES ('a', 'b')");
    assert!(matches!(err, SqlError::RedeclaredColumn { .. }), "{err}");
    let err = refused("INSERT INTO post VALUES (1)");
    assert!(matches!(err, SqlError::NoColumns { .. }), "{err}");
    let err = refused("UPDATE person SET age = 1, age = 2");
    assert!(matches!(err, SqlError::AssignedTwice(_)), "{err}");
    let err = refused("UPDATE GRAPH_TABLE (MATCH (n) COLUMNS (n.x AS x)) SET x = 1");
    assert!(matches!(err, SqlError::NotLabel(_)), "{err}");
    let err = refused("DELETE FROM GRAPH_TABLE (MATCH (n) COLUMNS (n.x AS x))");
    assert!(matches!(err, SqlError::NotLabel(_)), "{err}");
}

#[test]
fn program_holds_the_lowered_statement() {
    let sql = "SELECT name FROM person WHERE age > 30";
    let program = leaph_sql::to_program(sql, &People).unwrap();
    let block = program.transaction_activity.unwrap().body.unwrap();
    assert!(block.next.is_empty());
    assert_eq!(block.first, leaph_sql::to_gql(sql, &People).unwrap());
    assert!(program.session_activity.is_empty());
}

#[test]
fn exists_is_a_call_that_counts_one_row() {
    same_plan(
        "SELECT p.name FROM person AS p \
         WHERE EXISTS (SELECT 1 FROM person AS f WHERE f.city = p.city AND f.age > p.age)",
        "MATCH (p:person) \
         CALL { MATCH (__t0_f:person) WHERE __t0_f.city = p.city AND __t0_f.age > p.age \
                LIMIT 1 RETURN count(*) AS __q0 } \
         FILTER __q0 > 0 RETURN p.name AS name",
    );
}

#[test]
fn a_subquery_table_shadows_the_one_outside() {
    same_plan(
        "SELECT name FROM person WHERE NOT EXISTS (SELECT 1 FROM person WHERE person.age > 3)",
        "MATCH (person:person) \
         CALL { MATCH (__t0_person:person) WHERE __t0_person.age > 3 \
                LIMIT 1 RETURN count(*) AS __q0 } \
         FILTER NOT __q0 > 0 RETURN person.name AS name",
    );
}

#[test]
fn in_as_a_condition_is_a_semi_join() {
    same_plan(
        "SELECT name FROM person AS p \
         WHERE p.age > 30 AND p.city IN (SELECT c.name FROM city AS c WHERE c.big)",
        "MATCH (p:person) WHERE p.age > 30 \
         CALL { MATCH (__t0_c:city) WHERE __t0_c.big AND __t0_c.name = p.city \
                LIMIT 1 RETURN count(*) AS __q0 } \
         FILTER __q0 > 0 RETURN p.name AS name",
    );
}

#[test]
fn not_in_keeps_three_values() {
    same_plan(
        "SELECT name FROM person AS p WHERE p.city NOT IN (SELECT c.name FROM city AS c)",
        "MATCH (p:person) \
         CALL { MATCH (__t0_c:city) \
                RETURN count(CASE WHEN __t0_c.name = p.city THEN 1 END) AS __q0, \
                       count(CASE WHEN (__t0_c.name = p.city) IS NULL THEN 1 END) \
                           AS __q0_unknown } \
         FILTER NOT CASE WHEN __q0 > 0 THEN TRUE WHEN __q0_unknown > 0 THEN NULL \
                         ELSE FALSE END \
         RETURN p.name AS name",
    );
}

#[test]
fn scalar_subqueries_are_optional_calls() {
    same_plan(
        "SELECT p.name, (SELECT count(*) FROM person AS f WHERE f.city = p.city) AS neighbours \
         FROM person AS p WHERE p.age > 20",
        "MATCH (p:person) WHERE p.age > 20 \
         OPTIONAL CALL { MATCH (__t0_f:person) WHERE __t0_f.city = p.city \
                         RETURN count(*) AS __q0 } \
         RETURN p.name AS name, __q0 AS neighbours",
    );
    same_plan(
        "SELECT name, (SELECT f.name FROM person AS f WHERE f.age > p.age ORDER BY f.age LIMIT 1) \
         AS next \
         FROM person AS p",
        "MATCH (p:person) \
         OPTIONAL CALL { MATCH (__t0_f:person) WHERE __t0_f.age > p.age \
                         RETURN __t0_f.name AS __q0_0 ORDER BY __t0_f.age LIMIT 1 } \
         RETURN p.name AS name, __q0_0 AS next",
    );
}

#[test]
fn subqueries_this_front_end_does_not_lower_are_refused() {
    for sql in [
        // A graph table inside a subquery.
        "SELECT name FROM person WHERE EXISTS (SELECT 1 FROM GRAPH_TABLE (MATCH (n) COLUMNS (n.x)))",
        // It is asked of what another has said.
        "SELECT 1 FROM person HAVING (SELECT 1) IN (SELECT 1)",
    ] {
        let err = leaph_sql::plan(sql, &People, None).unwrap_err();
        assert!(
            matches!(
                err,
                SqlError::Unsupported {
                    construct: Construct::Subquery,
                    ..
                }
            ),
            "{sql}: {err}"
        );
    }
}

/// `sql` plans exactly as `gql` does over [`Places`].
fn same_plan_in_places(sql: &str, gql: &str) {
    let from_sql = leaph_sql::plan(sql, &Places, None).unwrap();
    let from_gql = gql_plan(gql, &Places);
    assert_eq!(explain_plan(&from_sql), explain_plan(&from_gql), "{sql}");
}

#[test]
fn an_edge_label_reads_as_a_table_of_its_edges() {
    same_plan_in_places(
        "SELECT * FROM lives_in WHERE since > 2020",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) WHERE lives_in.since > 2020 \
         RETURN __src_lives_in.name AS src, ELEMENT_ID(__dst_lives_in) AS dst, \
         lives_in.since AS since",
    );
    // The implicit columns join an edge table to its endpoints' tables.
    same_plan_in_places(
        "SELECT p.name, c.name AS city FROM lives_in l \
         JOIN person p ON p.name = l.src JOIN city c ON c.id = l.dst",
        "MATCH (p:person)-[l:lives_in]->(c:city) RETURN p.name AS name, c.name AS city",
    );
}

#[test]
fn joined_endpoints_bind_the_vertices_they_equal() {
    // The edge starts from the vertex bound before it.
    same_plan_in_places(
        "SELECT l.since FROM person p JOIN lives_in l ON l.src = p.name WHERE p.name = 'ann'",
        "MATCH (p:person) WHERE p.name = 'ann' \
         MATCH (p:person)-[l:lives_in]->(__dst_l) RETURN l.since AS since",
    );
    // A vertex table after the edge keeps its own conditions, checked on the vertex the edge
    // bound.
    same_plan_in_places(
        "SELECT l.since FROM lives_in l, person p WHERE p.name = l.src AND p.name = 'ann'",
        "MATCH (p:person)-[l:lives_in]->(__dst_l) FILTER WHERE p.name = 'ann' \
         RETURN l.since AS since",
    );
    // A `LEFT JOIN`ed edge table expands from the vertex before it.
    same_plan_in_places(
        "SELECT p.name, l.since FROM person p LEFT JOIN lives_in l ON l.src = p.name",
        "MATCH (p:person) OPTIONAL MATCH (p:person)-[l:lives_in]->(__dst_l) \
         RETURN p.name AS name, l.since AS since",
    );
    // Where there is no edge, there is no endpoint of it.
    same_plan_in_places(
        "SELECT l.src, l.dst FROM person p LEFT JOIN lives_in l ON l.src = p.name WHERE l.src IS NULL",
        "MATCH (p:person) OPTIONAL MATCH (p:person)-[l:lives_in]->(__dst_l) \
         FILTER WHERE CASE WHEN l IS NOT NULL THEN p.name END IS NULL \
         RETURN CASE WHEN l IS NOT NULL THEN p.name END AS src, ELEMENT_ID(__dst_l) AS dst",
    );
    // A `LEFT JOIN`ed vertex table may be missing, so the edge does not bind it.
    same_plan_in_places(
        "SELECT p.name FROM lives_in l LEFT JOIN person p ON p.name = l.src",
        "MATCH (__src_l)-[l:lives_in]->(__dst_l) \
         OPTIONAL MATCH (p:person) WHERE p.name = __src_l.name \
         RETURN p.name AS name",
    );
    // Endpoints equated with each other share a vertex, and move together when it joins a
    // vertex table.
    same_plan_in_places(
        "SELECT c.name, b.dst FROM lives_in a JOIN lives_in b ON b.dst = a.dst \
         JOIN city c ON c.id = a.dst",
        "MATCH (__src_a)-[a:lives_in]->(c:city) MATCH (__src_b)-[b:lives_in]->(c:city) \
         RETURN c.name AS name, ELEMENT_ID(c) AS dst",
    );
    // The database's ids join them too.
    same_plan_in_places(
        "SELECT l.since FROM person p JOIN lives_in l ON l._src = p._id",
        "MATCH (p:person) MATCH (p:person)-[l:lives_in]->(__dst_l) RETURN l.since AS since",
    );
    // Two vertex tables stay two tables compared by id, and an id is no key.
    same_plan_in_places(
        "SELECT p.name FROM person p JOIN person q ON q.id = p.id",
        "MATCH (p:person) MATCH (q:person) WHERE ELEMENT_ID(q) = ELEMENT_ID(p) \
         RETURN p.name AS name",
    );
}

#[test]
fn implicit_columns_are_kept_by_the_database() {
    // `INSERT` may name a vertex by its `id` (it adds the label to that vertex), but no
    // statement changes one.
    let err = leaph_sql::plan("UPDATE person SET id = 'x'", &Places, None).unwrap_err();
    assert!(matches!(err, SqlError::ImplicitColumnWrite { .. }), "{err}");
    // A vertex table without declared columns reads `id` as a property, as it always has.
    same_plan(
        "SELECT id FROM post",
        "MATCH (post:post) RETURN post.id AS id",
    );
    for sql in [
        "UPDATE lives_in SET src = 'x'",
        "INSERT INTO lives_in (id, src, dst) VALUES ('x', 'a', 'b')",
    ] {
        let err = leaph_sql::plan(sql, &Places, None).unwrap_err();
        assert!(
            matches!(err, SqlError::ImplicitColumnWrite { .. }),
            "{sql}: {err}"
        );
    }
}

#[test]
fn edge_rows_name_their_endpoints_by_key_or_id() {
    // A person is named by its key, a city (which has none) by its id; a row's endpoints bind in
    // an OPTIONAL MATCH, so a value that names no vertex fails the INSERT.
    same_plan_in_places(
        "INSERT INTO lives_in (src, dst, since) VALUES ('ann', $tokyo, 2020), ('bob', $nara, 2024)",
        "FOR __row IN [{src: 'ann', dst: $tokyo, since: 2020}, {src: 'bob', dst: $nara, since: 2024}] \
         OPTIONAL MATCH (__src0:person), (__dst0:city) \
         WHERE __src0.name = __row.src AND ELEMENT_ID(__dst0) = __row.dst \
         INSERT (__src0)-[:lives_in {since: __row.since}]->(__dst0)",
    );
    // Without a column list a row gives src, dst and the declared properties.
    same_plan_in_places(
        "INSERT INTO lives_in VALUES ('ann', $tokyo, 2020)",
        "OPTIONAL MATCH (__src0:person), (__dst0:city) \
         WHERE __src0.name = 'ann' AND ELEMENT_ID(__dst0) = $tokyo \
         INSERT (__src0)-[:lives_in {since: 2020}]->(__dst0)",
    );
    let err = leaph_sql::plan(
        "INSERT INTO lives_in (src, since) VALUES ('ann', 1)",
        &Places,
        None,
    )
    .unwrap_err();
    assert!(matches!(err, SqlError::MissingEndpoint(_)), "{err}");
}

#[test]
fn edge_rows_update_and_delete_the_edges() {
    same_plan_in_places(
        "UPDATE lives_in SET since = 2021 WHERE since = 2020",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         WHERE lives_in.since = 2020 SET lives_in.since = 2021",
    );
    same_plan_in_places(
        "DELETE FROM lives_in WHERE src = $ann",
        "MATCH (__src_lives_in:person)-[lives_in:lives_in]->(__dst_lives_in) \
         WHERE __src_lives_in.name = $ann DELETE lives_in",
    );
}

/// The vertex label `person` and the edge label `knows`, both of which are only in use.
struct Used;

impl PropertySchema for Used {
    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["knows".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

#[test]
fn an_edge_label_that_nothing_declares_has_any_column() {
    let sql = "SELECT k.dst, k.\"sinceWhen\" FROM KNOWS k WHERE k.strength > 2";
    let from_sql = leaph_sql::plan(sql, &Used, None).unwrap();
    let from_gql = gql_plan(
        "MATCH (__src_k)-[k:knows]->(__dst_k) WHERE k.strength > 2 \
         RETURN ELEMENT_ID(__dst_k) AS dst, k.sinceWhen AS sinceWhen",
        &Used,
    );
    assert_eq!(explain_plan(&from_sql), explain_plan(&from_gql), "{sql}");
    let all = leaph_sql::plan("SELECT * FROM knows", &Used, None).unwrap_err();
    assert!(matches!(all, SqlError::NoColumns { .. }), "{all}");
}

#[test]
fn a_statement_says_what_it_is_for_before_its_names_mean_anything() {
    let parsed = |sql: &str| Parsed::of(sql).unwrap();
    for (sql, effect) in [
        ("SELECT name FROM nobody", Effect::Reads),
        ("INSERT INTO nobody (name) VALUES ('ann')", Effect::Writes),
        ("UPDATE nobody SET name = 'ann'", Effect::Writes),
        ("DELETE FROM nobody", Effect::Writes),
        ("CREATE TABLE nobody (name text)", Effect::Defines),
        ("ALTER TABLE nobody ADD COLUMN age int", Effect::Defines),
        ("DROP TABLE nobody", Effect::Defines),
    ] {
        assert_eq!(parsed(sql).effect(), effect, "{sql}");
    }
    // One that parsed once is lowered by any schema.
    let select = parsed("SELECT NAME FROM Person");
    let schemas: [(&dyn PropertySchema, _); 2] = [(&People, "person"), (&NoSchema, "Person")];
    for (schema, label) in schemas {
        let Ok(Lowered::Gql { statement, .. }) = select.lower(schema) else {
            panic!("it reads");
        };
        assert!(
            format!("{statement:?}").contains(&format!("{label:?}")),
            "{label}"
        );
    }
}

#[test]
fn a_group_returns_only_what_its_rows_agree_on() {
    for (sql, column) in [
        ("SELECT name, count(*) FROM person", "person.name"),
        ("SELECT name FROM person HAVING count(*) > 1", "person.name"),
        ("SELECT name, city FROM person GROUP BY city", "person.name"),
        ("SELECT id FROM person GROUP BY city", "person._id"),
        (
            "SELECT city FROM person GROUP BY city ORDER BY age",
            "person.age",
        ),
        (
            "SELECT city FROM person GROUP BY city HAVING age > 1",
            "person.age",
        ),
        ("SELECT age * 2 FROM person GROUP BY age + 1", "person.age"),
    ] {
        let err = leaph_sql::plan(sql, &People, None).unwrap_err();
        assert!(
            matches!(&err, SqlError::UngroupedColumn { column: found, .. } if found == column),
            "{sql}: {err}"
        );
    }
    for sql in [
        "SELECT 1 AS one, count(*), max(age) + min(age) AS sum FROM person",
        "SELECT upper(city), age * 2 AS twice FROM person GROUP BY city, age ORDER BY max(name), city",
        "SELECT age + 1 FROM person GROUP BY age + 1 HAVING min(name) > 'b'",
        "SELECT name, (SELECT count(*) + p.age FROM person q) FROM person p",
    ] {
        let planned = leaph_sql::plan(sql, &People, None);
        assert!(planned.is_ok(), "{sql}: {:?}", planned.err());
    }
}

/// `person(id, name)` and `city(name, id)` keyed by `id` and `name`, `follows` from person to
/// person, `lives_in` from person to city, and `likes(id)` from either to a person.
struct Ids;

impl PropertySchema for Ids {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let int = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let columns: &[&str] = match labels {
            [label] if label == "person" => &["id", "name"],
            [label] if label == "city" => &["name", "id"],
            _ => &[],
        };
        let columns = columns.iter();
        columns
            .map(|column| ((*column).to_owned(), int.clone(), false))
            .collect()
    }

    fn node_labels(&self) -> Vec<String> {
        ["person", "city"].map(str::to_owned).to_vec()
    }

    fn edge_labels(&self) -> Vec<String> {
        ["follows", "lives_in", "likes"].map(str::to_owned).to_vec()
    }

    fn node_key(&self, label: &str) -> Option<String> {
        match label {
            "person" => Some("id".to_owned()),
            "city" => Some("name".to_owned()),
            _ => None,
        }
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        let int = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        if label == "likes" {
            vec![("id".to_owned(), int, false)]
        } else {
            Vec::new()
        }
    }

    fn edge_endpoint_types(&self, label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        let ends = |from: &str, to: &str| (vec![from.to_owned()], vec![to.to_owned()]);
        match label {
            "follows" => vec![ends("person", "person")],
            "lives_in" => vec![ends("person", "city")],
            "likes" => vec![ends("person", "person"), ends("city", "person")],
            _ => Vec::new(),
        }
    }
}

/// `sql` plans exactly as `gql` does, where tables declare a column called `id`.
fn same_plan_with_ids(sql: &str, gql: &str) {
    let from_sql = leaph_sql::plan(sql, &Ids, None).unwrap();
    let from_gql = gql_plan(gql, &Ids);
    // A warning says where it is about, which only the text of GQL has.
    let steps = |plan: &PhysicalPlan| {
        let explained = explain_plan(plan);
        let lines = explained
            .lines()
            .filter(|line| !line.starts_with("Type warning"));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(steps(&from_sql), steps(&from_gql), "{sql}");
}

#[test]
fn a_declared_id_is_a_column_and_the_element_id_is_read_beside_it() {
    // `*` is what the table declares; the element id is there for the asking.
    same_plan_with_ids(
        "SELECT * FROM person WHERE id = 7",
        "MATCH (person:person) WHERE person.id = 7 \
         RETURN person.id AS id, person.name AS name",
    );
    same_plan_with_ids(
        "SELECT _id, p.id FROM person p WHERE p._id = $v",
        "MATCH (p:person) WHERE ELEMENT_ID(p) = $v RETURN ELEMENT_ID(p) AS _id, p.id AS id",
    );
    same_plan_with_ids(
        "INSERT INTO person (id, name) VALUES (7, 8)",
        "INSERT (:person {id: 7, name: 8})",
    );
    same_plan_with_ids(
        "UPDATE person SET id = 9 WHERE id = 7",
        "MATCH (person:person) WHERE person.id = 7 SET person.id = 9",
    );
    // PostgreSQL's place of a row is another name of it, for the rows that a query finds.
    let plan = |sql: &str| explain_plan(&leaph_sql::plan(sql, &Ids, None).unwrap());
    assert_eq!(
        plan("DELETE FROM person WHERE CTID IN (SELECT p.ctid FROM person p LIMIT 1)"),
        plan("DELETE FROM person WHERE _id IN (SELECT p._id FROM person p LIMIT 1)")
    );
    let err = leaph_sql::plan("UPDATE person SET ctid = 1", &Ids, None).unwrap_err();
    assert!(
        matches!(&err, SqlError::ImplicitColumnWrite { column, .. } if column == "ctid"),
        "{err}"
    );
    // `_id` still names a vertex that is there already, and nothing changes it.
    same_plan_with_ids(
        "INSERT INTO person (_id, id) VALUES ($v, 7)",
        "OPTIONAL MATCH (__v0) WHERE ELEMENT_ID(__v0) = $v AND __v0 IS NOT LABELED person \
         SET __v0:person, __v0.id = 7",
    );
    let err = leaph_sql::plan("UPDATE person SET _id = 'x'", &Ids, None).unwrap_err();
    assert!(
        matches!(&err, SqlError::ImplicitColumnWrite { column, .. } if column == "_id"),
        "{err}"
    );
    // An edge table may declare one too.
    same_plan_with_ids(
        "SELECT id, _id FROM likes",
        "MATCH (__src_likes)-[likes:likes]->(__dst_likes) \
         RETURN likes.id AS id, ELEMENT_ID(likes) AS _id",
    );
    // A table that declares none has the element id by both names, and so has one that
    // declares nothing by the longer.
    same_plan(
        "SELECT id, _id FROM person",
        "MATCH (person:person) RETURN ELEMENT_ID(person) AS id, ELEMENT_ID(person) AS _id",
    );
    same_plan(
        "SELECT id, _id FROM post",
        "MATCH (post:post) RETURN post.id AS id, ELEMENT_ID(post) AS _id",
    );
}

#[test]
fn an_edges_ends_read_the_keys_of_its_tables() {
    same_plan_with_ids(
        "SELECT src, _src, dst FROM follows",
        "MATCH (__src_follows)-[follows:follows]->(__dst_follows) \
         RETURN __src_follows.id AS src, ELEMENT_ID(__src_follows) AS _src, \
         __dst_follows.id AS dst",
    );
    // Whatever the key is called, but not where the end may be of several labels.
    same_plan_with_ids(
        "SELECT src, dst FROM lives_in",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         RETURN __src_lives_in.id AS src, __dst_lives_in.name AS dst",
    );
    same_plan_with_ids(
        "SELECT src, dst FROM likes",
        "MATCH (__src_likes)-[likes:likes]->(__dst_likes) \
         RETURN ELEMENT_ID(__src_likes) AS src, __dst_likes.id AS dst",
    );
    for column in ["_src", "_dst"] {
        let sql = format!("INSERT INTO follows ({column}, dst) VALUES (1, 2)");
        let err = leaph_sql::plan(&sql, &Ids, None).unwrap_err();
        assert!(matches!(err, SqlError::ImplicitColumnWrite { .. }), "{err}");
    }
}

#[test]
fn a_join_by_a_declared_id_binds_the_edges_end() {
    let bound = "MATCH (p:person) MATCH (p:person)-[f:follows]->(q:person) \
                 RETURN p.name AS name, q.id AS id";
    for (one, two) in [("id", "src"), ("_id", "_src")] {
        let sql = format!(
            "SELECT p.name, f.dst AS id FROM person p JOIN follows f ON p.{one} = f.{two} \
             JOIN person q ON q.id = f.dst"
        );
        let from_sql = leaph_sql::plan(&sql, &Ids, None).unwrap();
        assert_eq!(
            explain_plan(&from_sql),
            explain_plan(&gql_plan(bound, &Ids)),
            "{sql}"
        );
    }
    // Two edges that end at one key end at one vertex.
    same_plan_with_ids(
        "SELECT a.dst FROM follows a JOIN follows b ON b.src = a.dst",
        "MATCH (__src_a)-[a:follows]->(__dst_a) MATCH (__dst_a)-[b:follows]->(__dst_b) \
         RETURN __dst_a.id AS dst",
    );
    // A key says nothing of an element id, of another column or of another table's key.
    for (sql, gql) in [
        (
            "SELECT p.name FROM person p JOIN follows f ON p.id = f._src",
            "MATCH (p:person) MATCH (__src_f)-[f:follows]->(__dst_f) \
             WHERE p.id = ELEMENT_ID(__src_f) RETURN p.name AS name",
        ),
        (
            "SELECT p.name FROM person p JOIN follows f ON p.name = f.src",
            "MATCH (p:person) MATCH (__src_f:person)-[f:follows]->(__dst_f) \
             WHERE p.name = __src_f.id RETURN p.name AS name",
        ),
        (
            "SELECT c.name FROM city c JOIN follows f ON c.id = f.src",
            "MATCH (c:city) MATCH (__src_f:person)-[f:follows]->(__dst_f) \
             WHERE c.id = __src_f.id RETURN c.name AS name",
        ),
    ] {
        same_plan_with_ids(sql, gql);
    }
    // A LEFT JOIN may add no edge, and WHERE then drops the row: it adds one, then.
    same_plan_with_ids(
        "SELECT p.id FROM person p LEFT JOIN follows f ON p.id = f.src WHERE f.dst = f.dst",
        "MATCH (p:person) MATCH (p:person)-[f:follows]->(__dst_f) \
         WHERE __dst_f.id = __dst_f.id RETURN p.id AS id",
    );
    // A column that is no key may be null, so comparing it with itself is a condition still.
    same_plan_with_ids(
        "SELECT p.id FROM person p WHERE p.name = p.name",
        "MATCH (p:person) WHERE p.name = p.name RETURN p.id AS id",
    );
}

#[test]
fn a_change_returns_the_rows_it_made() {
    same_plan(
        "INSERT INTO person (name, age) VALUES ('Ann', 31) RETURNING name, age + 1 AS next, id",
        "INSERT (person:person {name: 'Ann', age: 31}) \
         RETURN person.name AS name, person.age + 1 AS next, ELEMENT_ID(person) AS id",
    );
    same_plan(
        "INSERT INTO person AS p (name) VALUES ('Ann'), ('Bo') RETURNING p.name",
        "FOR __row IN [{name: 'Ann'}, {name: 'Bo'}] \
         INSERT (p:person {name: __row.name}) RETURN p.name AS name",
    );
    // Those that do not say the same columns are one INSERT, and told apart again after it.
    same_plan(
        "INSERT INTO person AS p (name) VALUES ('Ann'), (DEFAULT) RETURNING p.name",
        "INSERT (__row0:person {name: 'Ann'}), (__row1:person) \
         FOR p IN [__row0, __row1] RETURN p.name AS name",
    );
    same_plan(
        "INSERT INTO person (id, name) VALUES ($a, 'Ann') RETURNING name",
        "OPTIONAL MATCH (person) WHERE ELEMENT_ID(person) = $a \
         AND person IS NOT LABELED person \
         SET person:person, person.name = 'Ann' RETURN person.name AS name",
    );
    same_plan(
        "INSERT INTO person (id, name) VALUES ($a, 'Ann'), ($b, 'Bob') RETURNING name",
        "FOR __row IN [{_id: $a, name: 'Ann'}, {_id: $b, name: 'Bob'}] \
         OPTIONAL MATCH (person) WHERE ELEMENT_ID(person) = __row._id \
         AND person IS NOT LABELED person \
         SET person:person, person.name = __row.name RETURN person.name AS name",
    );
    same_plan(
        "UPDATE person SET age = age + 1 WHERE name = 'Ann' RETURNING age",
        "MATCH (person:person) WHERE person.name = 'Ann' SET person.age = person.age + 1 \
         RETURN person.age AS age",
    );
    let err = leaph_sql::plan("DELETE FROM person RETURNING count(*)", &People, None).unwrap_err();
    assert!(matches!(err, SqlError::EarlyAggregate { .. }), "{err}");
    let err = leaph_sql::plan("DELETE FROM person RETURNING height", &People, None).unwrap_err();
    assert!(matches!(err, SqlError::UnknownColumn { .. }), "{err}");
}

#[test]
fn a_delete_returns_what_the_rows_were() {
    // The columns are read before they go, and no row is lost where the vertex stays.
    same_plan(
        "DELETE FROM person WHERE age < 18 RETURNING name, age",
        "MATCH (person:person) WHERE person.age < 18 \
         LET __returned0 = person.name, __returned1 = person.age \
         REMOVE person.name, person.age, person.email, person.city, person:person \
         LET __gone = CASE WHEN person IS NOT LABELED % THEN person END \
         NODETACH DELETE __gone RETURN __returned0 AS name, __returned1 AS age",
    );
}

#[test]
fn edge_rows_are_returned_with_their_endpoints() {
    same_plan_in_places(
        "INSERT INTO lives_in (src, dst, since) VALUES ('ann', $tokyo, 2020) RETURNING since, dst",
        "OPTIONAL MATCH (__src_lives_in:person), (__dst_lives_in:city) \
         WHERE __src_lives_in.name = 'ann' AND ELEMENT_ID(__dst_lives_in) = $tokyo \
         INSERT (__src_lives_in)-[lives_in:lives_in {since: 2020}]->(__dst_lives_in) \
         RETURN lives_in.since AS since, ELEMENT_ID(__dst_lives_in) AS dst",
    );
    same_plan_in_places(
        "INSERT INTO lives_in (src, dst) VALUES ('ann', $tokyo), ('bob', $nara) RETURNING src",
        "FOR __row IN [{src: 'ann', dst: $tokyo}, {src: 'bob', dst: $nara}] \
         OPTIONAL MATCH (__src_lives_in:person), (__dst_lives_in:city) \
         WHERE __src_lives_in.name = __row.src AND ELEMENT_ID(__dst_lives_in) = __row.dst \
         INSERT (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         RETURN ELEMENT_ID(__src_lives_in) AS src",
    );
    // Those that do not say the same columns are one INSERT, and told apart again after it.
    same_plan_in_places(
        "INSERT INTO lives_in (src, dst, since) VALUES ('ann', $tokyo, 1), ('bob', $nara, DEFAULT) \
         RETURNING src",
        "OPTIONAL MATCH (__src0:person), (__dst0:city), (__src1:person), (__dst1:city) \
         WHERE __src0.name = 'ann' AND ELEMENT_ID(__dst0) = $tokyo \
         AND __src1.name = 'bob' AND ELEMENT_ID(__dst1) = $nara \
         INSERT (__src0)-[__row0:lives_in {since: 1}]->(__dst0), (__src1)-[__row1:lives_in]->(__dst1) \
         FOR __row IN [RECORD {edge: __row0, src: __src0, dst: __dst0}, \
         RECORD {edge: __row1, src: __src1, dst: __dst1}] \
         LET lives_in = __row.edge, __src_lives_in = __row.src, __dst_lives_in = __row.dst \
         RETURN ELEMENT_ID(__src_lives_in) AS src",
    );
    same_plan_in_places(
        "DELETE FROM lives_in RETURNING since",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         LET __returned0 = lives_in.since DELETE lives_in RETURN __returned0 AS since",
    );
}

#[test]
fn a_change_by_row_ends_in_a_row_for_each() {
    let by_row = |sql: &str, gql: &str| {
        let parsed = Parsed::of(sql).unwrap().by_row();
        let Lowered::Gql {
            statement, columns, ..
        } = parsed.lower(&People).unwrap()
        else {
            panic!("{sql} declares something");
        };
        let from_sql = build_statement_plan_with_schema(&statement, None, &People).unwrap();
        assert_eq!(
            explain_plan(&from_sql),
            explain_plan(&gql_plan(gql, &People)),
            "{sql}"
        );
        assert!(columns.is_empty(), "{sql}: {columns:?}");
    };
    by_row(
        "INSERT INTO person (name) VALUES ('Ann'), ('Bo')",
        "FOR __row IN [{name: 'Ann'}, {name: 'Bo'}] INSERT (person:person {name: __row.name})",
    );
    by_row(
        "DELETE FROM person",
        "MATCH (person:person) \
         REMOVE person.name, person.age, person.email, person.city, person:person \
         LET __gone = CASE WHEN person IS NOT LABELED % THEN person END NODETACH DELETE __gone",
    );
    by_row(
        "UPDATE person SET age = 1",
        "MATCH (person:person) SET person.age = 1",
    );
}

#[test]
fn a_statement_says_what_it_does_and_whether_it_answers_with_rows() {
    for (sql, verb, returns) in [
        ("SELECT 1 AS one", "SELECT", true),
        ("INSERT INTO t (a) VALUES (1)", "INSERT", false),
        ("INSERT INTO t (a) VALUES (1) RETURNING a", "INSERT", true),
        ("UPDATE t SET a = 1", "UPDATE", false),
        ("UPDATE t SET a = 1 RETURNING a", "UPDATE", true),
        ("DELETE FROM t", "DELETE", false),
        ("DELETE FROM t RETURNING a", "DELETE", true),
        ("CREATE TABLE t (a TEXT)", "CREATE TABLE", false),
        ("CREATE EDGE TABLE e (FROM t TO t)", "CREATE TABLE", false),
        ("ALTER TABLE t ADD COLUMN b TEXT", "ALTER TABLE", false),
        ("DROP TABLE t", "DROP TABLE", false),
    ] {
        let parsed = Parsed::of(sql).unwrap();
        assert_eq!(parsed.verb().to_string(), verb, "{sql}");
        assert_eq!(parsed.returns(), returns, "{sql}");
    }
}

/// `task(name, took)` and the edge label `next(after)`, whose second columns are intervals.
struct Tasks;

impl PropertySchema for Tasks {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["task"] {
            return Vec::new();
        }
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        vec![
            ("name".to_owned(), text, false),
            ("took".to_owned(), ValueType::Duration, false),
        ]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["task".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        vec![("after".to_owned(), ValueType::Duration, false)]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["next".to_owned()]
    }
}

#[test]
fn an_interval_is_written_in_words_of_postgresql() {
    for (sql, cast) in [
        (
            "INSERT INTO task VALUES ('1 day', '1 day')",
            "INSERT INTO task VALUES ('1 day', '1 day'::interval)",
        ),
        (
            "UPDATE task SET name = '1 day', took = '02:00'",
            "UPDATE task SET name = '1 day', took = INTERVAL '2 hours'",
        ),
        (
            "INSERT INTO next (src, dst, after) VALUES (1, 2, '1 day')",
            "INSERT INTO next (src, dst, after) VALUES (1, 2, INTERVAL '24:00')",
        ),
    ] {
        let plan = |sql| format!("{:?}", leaph_sql::to_gql(sql, &Tasks).unwrap());
        assert_eq!(plan(sql), plan(cast));
        assert_eq!(plan(sql).matches("Duration(").count(), 1, "{sql}");
    }
    // What GQL has a spelling of is for the host to read.
    let kept = leaph_sql::to_gql("INSERT INTO task VALUES ('a', 'P1Y')", &Tasks).unwrap();
    assert!(format!("{kept:?}").contains("P1Y"), "{kept:?}");
}

/// `event(day, at, cost, tags, name, raw)`, of a type each.
struct Events;

impl PropertySchema for Events {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["event"] {
            return Vec::new();
        }
        let columns = [
            ("day", "DATE"),
            ("at", "TIMESTAMP WITH TIME ZONE NOT NULL"),
            ("cost", "DECIMAL(5, 1)"),
            ("tags", "LIST<INT32>"),
            ("name", "VARCHAR(3)"),
            ("raw", "BYTES"),
            ("doc", "JSON"),
        ];
        let columns = columns.map(|(name, declared)| {
            let declared = leaph_gql::parser::parse_value_type(declared).unwrap();
            (name.to_owned(), declared, false)
        });
        columns.into()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["event".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_labels(&self) -> Vec<String> {
        Vec::new()
    }
}

#[test]
fn the_operators_of_documents_are_their_functions() {
    for (operator, function) in [
        ("doc -> 'a'", "jsonb_object_field(doc, 'a')"),
        ("doc -> 0", "json_array_element(doc, 0)"),
        ("doc ->> 'a'", "jsonb_object_field_text(doc, 'a')"),
        ("doc ?| '{a,b}'", "jsonb_exists_any(doc, '{a,b}')"),
        ("doc #> $1", "jsonb_extract_path(doc, $1::text[])"),
        ("doc #>> $1", "jsonb_extract_path_text(doc, $1::text[])"),
        ("doc @> $1", "jsonb_contains(doc, $1)"),
        ("$1 <@ doc", "jsonb_contained($1, doc)"),
        ("doc @? '$.a'", "jsonb_path_exists_opr(doc, '$.a')"),
        ("doc @@ '$.a == 1'", "jsonb_path_match_opr(doc, '$.a == 1')"),
        ("doc ? 'a'", "jsonb_exists(doc, 'a')"),
        ("doc ?& '{a}'", "jsonb_exists_all(doc, '{a}')"),
        ("doc #- '{a}'", "jsonb_delete_path(doc, '{a}')"),
        ("doc || '[1]'", "doc || '[1]'::jsonb"),
        (
            "ARRAY[name] || '{x}'",
            "array_cat(ARRAY[name], '{x}'::text[])",
        ),
        (
            "('{x}') || ARRAY[name]",
            "array_cat(('{x}'::text[]), ARRAY[name])",
        ),
        ("'[1]' || (doc -> 'a')", "'[1]'::json || (doc -> 'a')"),
        (
            "doc -> 'a' -> 'b' ->> 'c'",
            "jsonb_object_field_text(jsonb_object_field(doc -> 'a', 'b'), 'c')",
        ),
        ("doc -> 'a' = '1'", "doc -> 'a' = '1'::jsonb"),
        (
            "doc ->> 'a' = '1' AND doc ? 'b'",
            "jsonb_object_field_text(doc, 'a') = '1' AND jsonb_exists(doc, 'b')",
        ),
        (
            "jsonb_array_length(doc) IN ('1')",
            "jsonb_array_length(doc) IN ('1'::int4)",
        ),
        ("doc - 'a' = '{}'", "doc - 'a' = '{}'::jsonb"),
        ("doc = jsonb '{\"a\": 1}'", "doc = '{\"a\": 1}'::jsonb"),
    ] {
        let plan = |value: &str| {
            let sql = format!("SELECT {value} AS value FROM event");
            let gql = leaph_sql::to_gql(&sql, &Events).unwrap();
            format!("{gql:?}")
        };
        assert_eq!(plan(operator), plan(function), "{operator}");
    }
    for path in [
        "doc #> '{a,0}'",
        "doc #>> '{a,0}'",
        "doc #- '{a,0}'",
        "doc ?| '{a,0}'",
        "doc ?& '{a,0}'",
        "jsonb_set(doc, '{a,0}', '1')",
    ] {
        let sql = format!("SELECT {path} AS value FROM event");
        let gql = leaph_sql::to_gql(&sql, &Events).unwrap();
        assert!(format!("{gql:?}").contains("List(len=2)"), "{path}");
    }
}

#[test]
fn a_parameter_that_is_only_good_as_an_array_is_one() {
    for (left, op) in [
        ("doc #> ", ""),
        ("doc #>> ", ""),
        ("doc #- ", ""),
        ("doc ?| ", ""),
        ("doc ?& ", ""),
        ("jsonb_set(doc, ", ", '1')"),
        ("jsonb_insert(doc, ", ", '1')"),
        ("jsonb_object(", ")"),
        ("ARRAY[name] || ", ""),
        ("ARRAY[name] @> ", ""),
        ("ARRAY[name] = ", ""),
        ("array_cat(ARRAY[name], ", ")"),
    ] {
        let plan = |given: &str| {
            let sql = format!("SELECT {left}{given}{op} AS value FROM event");
            format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap())
        };
        assert_eq!(plan("$1"), plan("$1::text[]"), "{left}$1{op}");
    }
}

#[test]
fn a_parameter_may_have_rows_of_any_type() {
    let sql = "SELECT n FROM unnest($1) AS q(n)";
    let gql = format!("{:?}", leaph_sql::to_gql(sql, &Events).unwrap());
    assert!(!gql.contains("Cast"), "{gql}");
}

#[test]
fn documents_are_made_of_many_rows() {
    let sql = "SELECT name, jsonb_agg(DISTINCT day) AS days, json_object_agg(name, cost)
        FILTER (WHERE cost > 1) AS costs FROM event GROUP BY name";
    let gql = format!("{:?}", leaph_sql::to_gql(sql, &Events).unwrap());
    for written in [
        "jsonb_agg_finalfn",
        "jsonb_agg_transfn",
        "jsonb_object_agg_finalfn",
        "jsonb_build_array",
        "Collect",
        "distinct: true",
    ] {
        assert!(gql.contains(written), "{written} in {gql}");
    }
    for sql in [
        "SELECT jsonb_agg(*) FROM event",
        "SELECT jsonb_agg(name, day) FROM event",
        "SELECT jsonb_object_agg(name) FROM event",
        "SELECT jsonb_typeof(DISTINCT doc) FROM event",
        "SELECT jsonb_none(doc) FROM event",
    ] {
        assert!(leaph_sql::to_gql(sql, &Events).is_err(), "{sql}");
    }
}

#[test]
fn a_quoted_literal_is_of_the_type_that_it_is_compared_with() {
    for (condition, cast) in [
        ("day = '2026-01-02'", "day = '2026-01-02'::date"),
        ("'2026-01-02' < e.day", "'2026-01-02'::date < e.day"),
        (
            "at > '2026-01-02'",
            "at > '2026-01-02 00:00:00'::timestamptz",
        ),
        (
            "day IN ('2026-01-02', DATE '2026-01-03')",
            "day IN ('2026-01-02'::date, '2026-01-03'::date)",
        ),
        (
            "day BETWEEN '2026-01-02' AND '2026-01-03'",
            "day BETWEEN '2026-01-02'::date AND '2026-01-03'::date",
        ),
        ("cost = '1.25'", "cost = '1.25'::decimal"),
        ("cost::int4 = '1'", "cost::int4 = '1'::int4"),
        ("(day) = '2026-01-02'", "(day) = '2026-01-02'::date"),
        (
            "EXISTS (SELECT 1 FROM event f WHERE f.cost = 1 AND day = '2026-01-02')",
            "EXISTS (SELECT 1 FROM event f WHERE f.cost = 1 AND day = '2026-01-02'::date)",
        ),
    ] {
        let plan = |condition: &str| {
            let sql = format!("SELECT name FROM event e WHERE {condition}");
            let gql = leaph_sql::to_gql(&sql, &Events).unwrap();
            format!("{gql:?}")
        };
        assert_eq!(plan(condition), plan(cast));
        assert!(plan(condition).contains("Cast"), "{condition}");
    }
    // A text is compared whole, and what has no declared type as it is.
    for condition in ["name = 'abcd'", "name || 'x' = 'abcx'", "_id = '5'"] {
        let sql = format!("SELECT name FROM event WHERE {condition}");
        let gql = leaph_sql::to_gql(&sql, &Events).unwrap();
        assert!(!format!("{gql:?}").contains("Cast"), "{condition}");
    }
}

#[test]
fn a_column_of_a_query_is_of_the_type_of_what_computes_it() {
    for (sql, cast) in [
        (
            "SELECT q.d FROM (SELECT day AS d FROM event) q WHERE q.d = '2026-01-02'",
            "SELECT q.d FROM (SELECT day AS d FROM event) q WHERE q.d = '2026-01-02'::date",
        ),
        (
            "WITH q AS (SELECT * FROM event) SELECT 1 FROM q WHERE day IN ('2026-01-02')",
            "WITH q AS (SELECT * FROM event) SELECT 1 FROM q WHERE day IN ('2026-01-02'::date)",
        ),
        (
            "SELECT 1 FROM (SELECT max(day) AS d FROM event) q WHERE d < '2026-01-02'",
            "SELECT 1 FROM (SELECT max(day) AS d FROM event) q WHERE d < '2026-01-02'::date",
        ),
        (
            "SELECT 1 FROM unnest(ARRAY[1]::int[]) AS q(n) WHERE n = '1'",
            "SELECT 1 FROM unnest(ARRAY[1]::int[]) AS q(n) WHERE n = '1'::int",
        ),
        (
            "SELECT 1 FROM event WHERE CASE WHEN cost > 1 THEN day END = '2026-01-02'",
            "SELECT 1 FROM event WHERE CASE WHEN cost > 1 THEN day END = '2026-01-02'::date",
        ),
        (
            "SELECT CASE day WHEN '2026-01-02' THEN 1 END FROM event",
            "SELECT CASE day WHEN '2026-01-02'::date THEN 1 END FROM event",
        ),
    ] {
        let plan = |sql: &str| format!("{:?}", leaph_sql::to_gql(sql, &Events).unwrap());
        assert_eq!(plan(sql), plan(cast), "{sql}");
    }
}

#[test]
fn what_is_put_to_a_text_is_written_as_one() {
    for (sql, cast) in [
        ("'(' || cost || ')'", "'(' || cost::text || ')'"),
        ("day || name", "day::text || name"),
        ("name || (cost::int)", "name || (cost::int)::text"),
    ] {
        let plan = |expr: &str| {
            let sql = format!("SELECT {expr} AS x FROM event");
            format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap())
        };
        assert_eq!(plan(sql), plan(cast), "{sql}");
    }
    for (sql, written) in [
        ("at::text", "text_written(at)"),
        ("cost::varchar(9)", "text_written(cost, 1)::varchar(9)"),
        ("(cost * 1.25)::text", "text_written((cost * 1.25), 3)"),
        ("(cost - 1)::text", "text_written((cost - 1), 1)"),
        ("(cost / 2)::text", "text_written((cost / 2))"),
        ("round(cost, 2)::text", "text_written(round(cost, 2), 2)"),
        ("trunc(-cost)::text", "text_written(trunc(-cost))"),
        ("abs(cost)::text", "text_written(abs(cost), 1)"),
        (
            "ARRAY[cost, 1.5]::text",
            "text_written(ARRAY[cost, 1.5], 1)",
        ),
        ("ARRAY[cost, 1.25]::text", "text_written(ARRAY[cost, 1.25])"),
        ("concat(cost, day)", "concat(text_written(cost, 1), day)"),
        ("(at - at) || ''", "text_written((at - at)) || ''"),
        ("true || ''", "true::text || ''"),
        ("raw || (name || 'x')", "text_written(raw) || (name || 'x')"),
        ("doc || name", "doc::text || name"),
        // What is a text, or cast to one alike, is not.
        ("name::text", "CAST(name AS text)"),
        ("raw || 'x'", "raw || 'x'::bytea"),
        ("tags || '{2}'", "tags || '{2}'::int4[]"),
        ("ARRAY[1] || '{2}'", "ARRAY[1] || '{2}'::int4[]"),
        (
            "ARRAY[day] || '{2026-01-02}'",
            "ARRAY[day] || '{2026-01-02}'::date[]",
        ),
        (
            "(doc || '[1]') || '[2]'",
            "(doc || '[1]'::jsonb) || '[2]'::jsonb",
        ),
        ("(doc || name) || '[2]'", "(doc::text || name) || '[2]'"),
    ] {
        let plan = |expr: &str| {
            let sql = format!("SELECT {expr} AS x FROM event");
            format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap())
        };
        assert_eq!(plan(sql), plan(written), "{sql}");
    }
    // An array takes another, and a document its like.
    for expr in ["tags || tags", "name || name", "doc || doc"] {
        let sql = format!("SELECT {expr} AS x FROM event");
        let gql = leaph_sql::to_gql(&sql, &Events).unwrap();
        assert!(!format!("{gql:?}").contains("Cast"), "{expr}");
    }
}

#[test]
fn a_cast_of_what_has_no_name_is_named_after_its_type() {
    for (value, name) in [
        ("1::int", "int4"),
        ("(1 + 1)::bigint", "int8"),
        ("'{1}'::int[]", "int4"),
        ("CASE WHEN true THEN 1 END::smallint", "int2"),
        ("(1.5)::numeric(3, 1)::text", "text"),
        ("interval '1 day'::text", "text"),
        ("ARRAY[1]::text", "array"),
        ("'a'::char(1)", "bpchar"),
        ("'a'::varchar", "varchar"),
        ("1::real", "float4"),
        ("1::float8", "float8"),
        ("true::text", "text"),
        ("1::bool", "bool"),
        ("'x'::bytea", "bytea"),
        ("'2026-01-02'::date", "date"),
        ("'10:00'::time", "time"),
        ("'2026-01-02'::timestamp", "timestamp"),
        ("'2026-01-02'::timestamptz", "timestamptz"),
        ("'1 day'::interval", "interval"),
        ("'1 day'::interval (6)", "interval"),
        ("'{}'::jsonb", "jsonb"),
        ("name::text", "name"),
        ("lower(name)::text", "lower"),
        ("(name)", "name"),
        ("1 + 1", "?column?"),
    ] {
        let sql = format!("SELECT {value} FROM event");
        let gql = format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap());
        let alias = format!("alias: Some({name:?})");
        assert!(gql.contains(&alias), "{value} is {name}: {gql}");
    }
}

#[test]
fn a_quoted_literal_is_written_as_its_column_reads_it() {
    let sql = r"INSERT INTO event (day, at, tags, raw)
        VALUES ('2026-01-02 03:04', '2026-01-02', '{1,NULL}', '\x01ff')";
    let gql = format!("{:?}", leaph_sql::to_gql(sql, &Events).unwrap());
    for written in [
        r#"Text("2026-01-02")"#,
        r#"Text("2026-01-02 00:00:00")"#,
        "List(len=2)",
        "Bytes(len=2)",
    ] {
        assert!(gql.contains(written), "{written} in {gql}");
    }
}

#[test]
fn what_is_written_to_a_timestamptz_is_cast_to_one() {
    let written = |sql: &str| {
        let gql = leaph_sql::to_gql(sql, &Events).unwrap_or_else(|why| panic!("{sql}: {why}"));
        format!("{gql:?}")
    };
    for (value, cast) in [
        ("'2026-01-02 03:04'", "'2026-01-02 03:04'::timestamptz"),
        ("DATE '2026-01-02'", "'2026-01-02'::date::timestamptz"),
        ("$1", "$1::timestamptz"),
    ] {
        for sql in [
            "INSERT INTO event (at) VALUES (?)",
            "UPDATE event SET at = ?",
        ] {
            let of = |value| written(&sql.replace('?', value));
            assert_eq!(of(value), of(cast), "{sql}: {value}");
        }
    }
    assert_eq!(
        written("UPDATE event SET at = day"),
        written("UPDATE event SET at = day::timestamptz")
    );
    assert_eq!(
        written("UPDATE event SET day = at"),
        written("UPDATE event SET day = at::date")
    );
    for (sql, casts) in [
        ("INSERT INTO event (at) VALUES (now())", 1),
        ("INSERT INTO event (at) VALUES (NULL)", 0),
        ("INSERT INTO event (day, name) VALUES ($1, 'a')", 0),
        ("INSERT INTO event (day) VALUES ('2026-01-02')", 0),
        ("UPDATE event SET day = NULL, name = name", 0),
    ] {
        assert_eq!(written(sql).matches("Cast").count(), casts, "{sql}");
    }
}

#[test]
fn a_date_beside_a_time_is_one() {
    for (condition, cast) in [
        ("day < at", "day::timestamptz < at"),
        ("at >= day", "at >= day::timestamptz"),
        (
            "at = timestamp '2026-01-02 10:00'",
            "at = timestamp '2026-01-02 10:00'::timestamptz",
        ),
        (
            "at::timestamp BETWEEN day AND '2026-01-03'",
            "at::timestamp BETWEEN day::timestamp AND '2026-01-03 00:00:00'::timestamp",
        ),
        ("at IN (day, now())", "at IN (day::timestamptz, now())"),
    ] {
        let plan = |condition: &str| {
            let sql = format!("SELECT name FROM event e WHERE {condition}");
            let plan =
                leaph_sql::to_gql(&sql, &Events).unwrap_or_else(|why| panic!("{sql}: {why}"));
            format!("{plan:?}")
        };
        assert_eq!(plan(condition), plan(cast));
    }
    for condition in ["at = at", "day = day", "at::timestamp = at::timestamp"] {
        let sql = format!("SELECT name FROM event e WHERE {condition}");
        let plan = format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap());
        assert_eq!(
            plan.matches("Cast").count(),
            condition.matches("::").count()
        );
    }
}

#[test]
fn a_quoted_literal_is_what_its_place_has() {
    for (quoted, cast) in [
        (
            "SELECT left(name, '2') AS x",
            "SELECT left(name, '2'::int) AS x",
        ),
        ("SELECT name LIMIT '1'", "SELECT name LIMIT '1'::bigint"),
        ("SELECT ln('3') AS x", "SELECT ln('3'::float8) AS x"),
        ("SELECT log('3') AS x", "SELECT log('3'::float8) AS x"),
        ("SELECT gcd(6, '3') AS x", "SELECT gcd(6, '3'::int) AS x"),
        ("SELECT name WHERE 'f'", "SELECT name WHERE 'f'::bool"),
        (
            "SELECT NOT 'f' OR name = 'x' AS x",
            "SELECT NOT 'f'::bool OR name = 'x' AS x",
        ),
        (
            "SELECT ntile('2') OVER (ORDER BY name) AS x",
            "SELECT ntile('2'::int) OVER (ORDER BY name) AS x",
        ),
        (
            "SELECT lag(name, '2', 'none') OVER (ORDER BY name) AS x",
            "SELECT lag(name, '2'::int, 'none') OVER (ORDER BY name) AS x",
        ),
        (
            "SELECT percentile_cont('0.5') WITHIN GROUP (ORDER BY 1) AS x",
            "SELECT percentile_cont('0.5'::float8) WITHIN GROUP (ORDER BY 1) AS x",
        ),
    ] {
        let plan = |sql: &str| {
            let place = ["WHERE", "LIMIT"].iter().find_map(|word| sql.find(word));
            let (columns, rest) = sql.split_at(place.unwrap_or(sql.len()));
            let sql = format!("{columns} FROM event {rest}");
            let plan = leaph_sql::to_gql(&sql, &Events);
            format!("{:?}", plan.unwrap_or_else(|why| panic!("{sql}: {why}")))
        };
        assert_eq!(plan(quoted), plan(cast), "{quoted}");
    }
}

#[test]
fn a_date_with_an_interval_is_a_timestamp() {
    for (condition, cast) in [
        (
            "day + interval '1 day' > '2026-01-02'",
            "day::timestamp + interval '1 day' > '2026-01-02 00:00:00'::timestamp",
        ),
        (
            "interval '1 day' + e.day = '2026-01-02'",
            "interval '1 day' + e.day::timestamp = '2026-01-02 00:00:00'::timestamp",
        ),
        (
            "day - '1 day'::interval - '1 h'::interval = '2026-01-02'",
            "day::timestamp - '1 day'::interval - '1 h'::interval = '2026-01-02 00:00:00'::timestamp",
        ),
        (
            "at - interval '1 day' < '2026-01-02'",
            "at - interval '1 day' < '2026-01-02 00:00:00'::timestamptz",
        ),
        (
            "at - (interval '1 day' + interval '1 h') < '2026-01-02'",
            "at - (interval '1 day' + interval '1 h') < '2026-01-02 00:00:00'::timestamptz",
        ),
        ("at - at = '1 day'", "at - at = interval '1 day'::interval"),
        ("day + (at - at) = at", "day::timestamp + (at - at) = at"),
        (
            "day - 2 * interval '1 h' = at",
            "day::timestamp - 2 * interval '1 h' = at",
        ),
        (
            "day + interval '1 h' / 2 = at",
            "day::timestamp + interval '1 h' / 2 = at",
        ),
        (
            "day + (- interval '1 h') = at",
            "day::timestamp + (- interval '1 h') = at",
        ),
        (
            "day + CASE WHEN cost > 1 THEN NULL ELSE interval '1 h' END = at",
            "day::timestamp + CASE WHEN cost > 1 THEN NULL ELSE interval '1 h' END = at",
        ),
        (
            "at + '1 day' - at > at - '2026-01-02'",
            "at + interval '1 day'::interval - at > at - '2026-01-02 00:00:00'::timestamptz",
        ),
        (
            "interval '1 day' + '2 days' > at - at",
            "interval '1 day' + interval '2 days'::interval > at - at",
        ),
        (
            "nullif(day, day) = '2026-01-02'",
            "nullif(day, day) = '2026-01-02'::date",
        ),
        ("(day = day) = 't'", "(day = day) = 't'::bool"),
        ("(NOT cost > 1) = 't'", "(NOT cost > 1) = 't'::bool"),
        ("true = 't'", "true = 't'::bool"),
        (
            "date_trunc('month', at::timestamp) = '2026-01-02'",
            "date_trunc('month', at::timestamp) = '2026-01-02 00:00:00'::timestamp",
        ),
        (
            "date_trunc('month', day) = '2026-01-02'",
            "date_trunc('month', day) = '2026-01-02 00:00:00'::timestamptz",
        ),
        (
            "at::timestamptz AT TIME ZONE 'UTC' = '2026-01-02'",
            "at::timestamptz AT TIME ZONE 'UTC' = '2026-01-02 00:00:00'::timestamp",
        ),
        (
            "at::timestamp AT TIME ZONE 'UTC' = '2026-01-02'",
            "at::timestamp AT TIME ZONE 'UTC' = '2026-01-02 00:00:00'::timestamptz",
        ),
        (
            "(day IS NULL OR true) = 't'",
            "(day IS NULL OR true) = 't'::bool",
        ),
    ] {
        let plan = |condition: &str| {
            let sql = format!("SELECT name FROM event e WHERE {condition}");
            format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap())
        };
        assert_eq!(plan(condition), plan(cast));
    }
}

#[test]
fn a_quoted_literal_is_the_number_that_it_is_used_with() {
    for (value, target) in [
        ("1 = '7'", "Int32"),
        ("'7' < 3000000000", "Int64"),
        ("1 + '7'", "Int32"),
        ("1 + '2' = '7'", "Int32"),
        ("1 % 3 IN ('7')", "Int32"),
        ("abs(1) = '7'", "Int32"),
        ("mod(1, 3) = '7'", "Int32"),
        ("length(name) = '7'", "Int32"),
        ("coalesce(1, '7')", "Int32"),
        ("count(*) > '7'", "Int64"),
        ("sum(1) > '7'", "Int64"),
        ("1.5 = '7'", "Decimal"),
        ("1.5 * 2 = '7'", "Decimal"),
        ("round(1.55, 1) = '7'", "Decimal"),
        ("floor(1.5) = '7'", "Decimal"),
        ("avg(1) = '7'", "Decimal"),
        ("sum(1.5) = '7'", "Decimal"),
        ("1.5 * 1::float8 = '7'", "Float64"),
        ("sum(1::float8) = '7'", "Float64"),
        ("avg(1::float8) = '7'", "Float64"),
        ("sum(at - at) = '7'", "Duration"),
        ("avg(at - at) = '7'", "Duration"),
        ("bool_or(cost > 1) = 't'", "Bool"),
    ] {
        let sql = format!("SELECT {value} FROM event");
        let plan = format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap());
        let is_so = plan.contains(&format!("target: {target}"));
        assert!(is_so, "{value} is {target}: {plan}");
    }
}

/// `((SELECT 1) + 2)` begins as a query in two parentheses does.
#[test]
fn a_subquery_may_begin_what_is_in_parentheses() {
    for value in [
        "((SELECT 1) + 2)",
        "(((SELECT 1) + 2) * 3)",
        "(((SELECT 1)) + 2)",
        "((SELECT 1) UNION (SELECT 1))",
        "(((SELECT 1) UNION (SELECT 1)) + 2)",
        "((SELECT 1))",
        "((SELECT 1) ORDER BY 1 LIMIT 1)",
    ] {
        let _gql = leaph_sql::to_gql(&format!("SELECT {value} AS n"), &Events).unwrap();
    }
}

#[test]
fn a_truth_value_counts_as_one_or_none() {
    for (counted, truth) in [
        ("(cost > 1)::int", "cost > 1"),
        (
            "(cost > 1 AND NOT day IS NULL)::int",
            "cost > 1 AND NOT day IS NULL",
        ),
        ("(name ~ 'a')::int", "name ~ 'a'"),
        ("(cost IN (1, 2) IS TRUE)::int", "cost IN (1, 2) IS TRUE"),
        ("nullif(true, false)::int", "nullif(true, false)"),
    ] {
        let plan = |value: &str| {
            let sql = format!("SELECT {value} AS n FROM event");
            format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap())
        };
        let case = format!("(CASE {truth} WHEN true THEN 1 WHEN false THEN 0 END)::int");
        assert_eq!(plan(counted), plan(&case));
    }
}

#[test]
fn a_subquery_is_of_the_type_of_its_column() {
    let max = "(SELECT max(q.day) FROM event q)";
    let min = "(SELECT min(r.day) FROM event r)";
    let nested = "(SELECT (SELECT q.day) FROM event q LIMIT 1)";
    let day = "kind: Literal(Text(\"2026-01-02\")) }, target: Date }";
    for (condition, known) in [
        (format!("day > {max} + 1"), "date_pli"),
        (format!("{max} - {min} > 3"), "date_mi"),
        (format!("{max} > '2026-01-02'"), day),
        (format!("'2026-01-02' < {max}"), day),
        (format!("{nested} = '2026-01-02'"), day),
        (
            "ARRAY(SELECT q.day FROM event q) = '{2026-01-02}'".to_owned(),
            "target: List",
        ),
    ] {
        let sql = format!("SELECT name FROM event e WHERE {condition}");
        let plan = format!("{:?}", leaph_sql::to_gql(&sql, &Events).unwrap());
        assert!(plan.contains(known), "{condition}: {plan}");
    }
}

#[test]
fn a_subquery_of_each_row_is_looked_at_as_one() {
    let sql = "SELECT count(*) + (SELECT 1), sum((SELECT max(q.cost) FROM event q WHERE q.day = e.day)) \
               FROM event e";
    let _gql = leaph_sql::to_gql(sql, &Events).unwrap();
}

/// Were a type looked for twice in each of what a value is made of, this would take for ever.
#[test]
fn a_type_is_looked_for_once() {
    let nested = |(before, after): (&str, &str), depth| {
        format!("{}cost{}", before.repeat(depth), after.repeat(depth))
    };
    for around in [
        ("1 + -(", ")"),
        ("1 + coalesce(1, ", ")"),
        ("1 + CASE WHEN true THEN ", " END"),
        ("1 + abs(", ")"),
    ] {
        let sql = format!("SELECT {} AS n FROM event", nested(around, 14));
        let _gql = leaph_sql::to_gql(&sql, &Events).unwrap();
    }
    let sql = format!(
        "SELECT {} AS n",
        nested(("1 + (SELECT ", ")"), 10).replace("cost", "2")
    );
    let _gql = leaph_sql::to_gql(&sql, &Events).unwrap();
}

#[test]
fn the_session_and_the_clock_are_asked() {
    let shape = |sql: &str| {
        let shape = Parsed::of(sql).unwrap().shape(&NoSchema).unwrap();
        assert!(shape.parameters.is_empty(), "{sql}");
        shape.columns
    };
    let typed = |sql: &str| {
        let columns = shape(sql);
        let shown = columns.iter().map(|column| {
            let one = format!("{:?}", column.value_type);
            let end = one.find([' ', ')']).unwrap_or(one.len());
            format!("{}: {}", column.name, &one[..end])
        });
        shown.collect::<Vec<_>>().join(", ")
    };
    assert_eq!(
        typed("SELECT pg_catalog.version(), current_database(), current_catalog, current_schema"),
        "version: Scalar(String, current_database: Scalar(String, \
         current_catalog: Scalar(String, current_schema: Scalar(String",
    );
    assert_eq!(
        typed("SELECT current_schema(), current_user, session_user, current_role, user"),
        "current_schema: Scalar(String, current_user: Scalar(String, \
         session_user: Scalar(String, current_role: Scalar(String, user: Scalar(String",
    );
    assert_eq!(
        typed("SELECT now(), current_timestamp, localtimestamp, current_date"),
        "now: Scalar(ZonedDateTime, current_timestamp: Scalar(ZonedDateTime, \
         localtimestamp: Scalar(Timestamp, current_date: Scalar(Date",
    );
    assert_eq!(
        typed("SELECT current_time, localtime"),
        "current_time: Scalar(ZonedTime, localtime: Scalar(LocalTime",
    );
    assert_eq!(
        typed("SELECT pg_backend_pid(), inet_client_addr(), inet_server_port()"),
        "pg_backend_pid: Scalar(Int32, inet_client_addr: Scalar(Inet, \
         inet_server_port: Scalar(Int32",
    );
    let plan = |sql: &str| format!("{:?}", leaph_sql::to_gql(sql, &NoSchema).unwrap());
    for setting in Setting::ALL {
        let all = plan(
            "SELECT version(), current_database(), current_schema(), current_schemas(true), \
             pg_backend_pid(), inet_client_addr(), inet_client_port(), inet_server_addr(), \
             inet_server_port(), get_current_ts_config()",
        );
        assert!(all.contains(setting.parameter()), "{setting:?}");
    }
    let since = |day: &str| plan(&format!("SELECT x FROM t WHERE now() > {day}"));
    assert_eq!(
        since("'2026-01-02'"),
        since("'2026-01-02 00:00:00'::timestamptz")
    );
    // A column of such a name is quoted, or is of a table.
    for column in ["\"user\"", "t.user"] {
        let sql = format!("SELECT {column} FROM t");
        assert!(!plan(&sql).contains("SessionUser"), "{column}");
    }
    for refused in ["SELECT now(1)", "SELECT other.version()"] {
        assert!(leaph_sql::to_gql(refused, &NoSchema).is_err(), "{refused}");
    }
}

#[test]
fn a_from_item_may_be_rows_of_its_own() {
    same_plan(
        "SELECT t.who, t.n FROM (SELECT name, count(*) AS n FROM person GROUP BY name \
         ORDER BY n LIMIT 3) AS t (who) WHERE t.n > 1",
        "CALL { MATCH (__t0_person:person) RETURN __t0_person.name AS __d0_0, count(*) AS __d0_1 \
         GROUP BY __t0_person.name ORDER BY __d0_1 LIMIT 3 } FILTER WHERE __d0_1 > 1 \
         RETURN __d0_0 AS who, __d0_1 AS n",
    );
    same_plan(
        "SELECT * FROM (VALUES (1, 'a'), (2, 'b')) AS v (n)",
        "FOR __d0 IN [{column1: 1, column2: 'a'}, {column1: 2, column2: 'b'}] \
         RETURN __d0.column1 AS n, __d0.column2 AS column2",
    );
    // It joins others, and what is in it may be derived too.
    same_plan(
        "SELECT p.name, x FROM person p JOIN (SELECT n AS x FROM (VALUES (1)) v (n)) t \
         ON p.age = t.x",
        "CALL { FOR __d1 IN [{column1: 1}] RETURN __d1.column1 AS __d0_0 } \
         MATCH (p:person) WHERE p.age = __d0_0 RETURN p.name AS name, __d0_0 AS x",
    );
    same_plan(
        "SELECT p.name, t.n FROM person p LEFT JOIN (VALUES (1, 2)) t (n, m) \
         ON p.age = t.n AND t.m > 1",
        "MATCH (p:person) OPTIONAL CALL { FOR __d0 IN [{column1: 1, column2: 2}] \
         FILTER WHERE p.age = __d0.column1 AND __d0.column2 > 1 RETURN __d0 AS __d0, true AS __p0 } \
         RETURN p.name AS name, __d0.column1 AS n",
    );
    for (sql, why) in [
        (
            "SELECT * FROM (VALUES (1)) v (a, b)",
            "has 1 columns but 2 are named",
        ),
        ("SELECT * FROM (VALUES (1), (2, 3)) v", "same length"),
        ("SELECT a FROM (VALUES (1, 2)) v (a, a)", "more than one"),
        ("SELECT b FROM (VALUES (1)) v (a)", "does not exist"),
        ("SELECT * FROM person p, (SELECT p.name FROM person) v", "p"),
    ] {
        let error = leaph_sql::to_gql(sql, &People).unwrap_err().to_string();
        assert!(error.contains(why), "{sql}: {error}");
    }
}

#[test]
fn insert_adds_the_rows_of_a_query() {
    same_plan(
        "INSERT INTO person (name, age) SELECT q.name, 1 FROM person q ORDER BY q.age",
        "CALL { MATCH (__t0_q:person) RETURN __t0_q.name AS __d0_0, 1 AS __d0_1 \
         ORDER BY __t0_q.age } INSERT (:person {name: __d0_0, age: __d0_1})",
    );
    same_plan(
        "INSERT INTO person (name) (SELECT p0 FROM (VALUES ('a', 0), ('b', 1)) AS s (p0, n) \
         ORDER BY n) RETURNING name",
        "CALL { FOR __d1 IN [{column1: 'a', column2: 0}, {column1: 'b', column2: 1}] \
         RETURN __d1.column1 AS __d0_0 ORDER BY __d1.column2 } \
         INSERT (person:person {name: __d0_0}) RETURN person.name AS name",
    );
    same_plan_in_places(
        "INSERT INTO lives_in (src, dst, since) SELECT a.name, b._id, 5 FROM person a, city b",
        "CALL { MATCH (__t0_a:person) MATCH (__t0_b:city) \
         RETURN __t0_a.name AS __d0_0, ELEMENT_ID(__t0_b) AS __d0_1, 5 AS __d0_2 } \
         OPTIONAL MATCH (__src0:person), (__dst0:city) \
         WHERE __src0.name = __d0_0 AND ELEMENT_ID(__dst0) = __d0_1 \
         INSERT (__src0)-[:lives_in {since: __d0_2}]->(__dst0)",
    );
    let few = leaph_sql::to_gql("INSERT INTO person (name, age) SELECT 1", &People);
    assert!(matches!(few, Err(SqlError::InsertArity { .. })), "{few:?}");
}

#[cfg(feature = "cypher")]
#[test]
fn a_row_that_may_be_there_is_gone_by_a_unique_column() {
    same_plan(
        "INSERT INTO person (email, name) VALUES ('a@x', 'Ann') ON CONFLICT (email) DO NOTHING",
        "INSERT (person:person {email: 'a@x', name: 'Ann'}) ON CONFLICT (email) DO NOTHING",
    );
    // All rows are told apart, so those of the condition are.
    same_plan(
        "INSERT INTO person (name) VALUES ('Ann') ON CONFLICT (name) WHERE age > 1 DO NOTHING",
        "INSERT (person:person {name: 'Ann'}) ON CONFLICT (name) DO NOTHING",
    );
    same_plan(
        "INSERT INTO person (age, city) VALUES (1, 'Oslo') ON CONFLICT (city, age) DO NOTHING",
        "INSERT (person:person {age: 1, city: 'Oslo'}) ON CONFLICT (age, city) DO NOTHING",
    );
    same_plan(
        "INSERT INTO person (age, city) VALUES (1, 'Oslo') \
         ON CONFLICT ON CONSTRAINT Person_age_city_key DO NOTHING",
        "INSERT (person:person {age: 1, city: 'Oslo'}) ON CONFLICT (age, city) DO NOTHING",
    );
    same_plan(
        "INSERT INTO person (email) VALUES ('a@x') ON CONFLICT DO NOTHING RETURNING email",
        "INSERT (person:person {email: 'a@x'}) ON CONFLICT DO NOTHING \
         RETURN person.email AS email",
    );
    same_plan(
        "INSERT INTO person AS p (name, age) VALUES ('Ann', 31) ON CONFLICT (name) \
         DO UPDATE SET age = excluded.age + p.age, city = 'Oslo' WHERE p.age < EXCLUDED.age \
         RETURNING age",
        "INSERT (p:person {name: 'Ann', age: 31}) ON CONFLICT (name) \
         DO UPDATE SET p.age = 31 + p.age, p.city = 'Oslo' WHERE p.age < 31 RETURN p.age AS age",
    );
    same_plan(
        "INSERT INTO person (name, age) VALUES ($1, 1), ('Bob', $2) ON CONFLICT (name) \
         DO UPDATE SET age = excluded.age",
        "FOR __row IN [{name: CAST($1 AS STRING), age: 1}, {name: 'Bob', age: CAST($2 AS INT64)}] \
         INSERT (person:person {name: __row.name, age: __row.age}) ON CONFLICT (name) \
         DO UPDATE SET person.age = __row.age",
    );
    // What nothing fills would have been NULL.
    same_plan(
        "INSERT INTO person AS p (name) VALUES ('Ann') ON CONFLICT (name) \
         DO UPDATE SET city = excluded.city",
        "INSERT (p:person {name: 'Ann'}) ON CONFLICT (name) DO UPDATE SET p.city = NULL",
    );
    same_plan(
        "INSERT INTO person (name) SELECT q.city FROM person q ON CONFLICT (name) DO NOTHING",
        "CALL { MATCH (__t0_q:person) RETURN __t0_q.city AS __d0_0 } \
         INSERT (person:person {name: __d0_0}) ON CONFLICT (name) DO NOTHING",
    );
}

/// [`People`], which triggers see before they are there. What one says nothing of has an `age` of 1.
#[cfg(feature = "cypher")]
struct Watched;

#[cfg(feature = "cypher")]
impl PropertySchema for Watched {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        People.node_property_types(labels)
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        People.node_unique_keys(label)
    }

    fn node_steady_defaults(&self, _labels: &[String]) -> Vec<(String, Expr)> {
        let one = ExprKind::Literal(leaph_gql::Value::Int64(1));
        vec![("age".to_owned(), Expr::new(one))]
    }

    fn node_unfilled_properties(&self, _label: &str) -> Vec<String> {
        ["name", "email", "city"].map(str::to_owned).to_vec()
    }

    fn node_reacts_to_insert(&self, label: &str) -> bool {
        label == "person"
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

#[cfg(feature = "cypher")]
#[test]
fn a_row_is_there_already_by_what_triggers_make_of_it() {
    let sql = "INSERT INTO person (name, email) VALUES ($1, 'A'), ('Bob', 'B') \
               ON CONFLICT (email) DO UPDATE SET city = excluded.city, age = excluded.age";
    let gql = "FOR __row IN [{name: CAST($1 AS STRING), email: 'A'}, {name: 'Bob', email: 'B'}] \
               CALL before_insert('person', \
                   {name: __row.name, email: __row.email, age: 1, city: NULL}) \
                   YIELD made AS __made \
               INSERT (person:person {name: __made.name, email: __made.email, \
                                      age: __made.age, city: __made.city}) \
               ON CONFLICT (email) \
               DO UPDATE SET person.city = __made.city, person.age = __made.age";
    let from_sql = leaph_sql::plan(sql, &Watched, None).unwrap();
    assert_eq!(
        explain_plan(&from_sql),
        explain_plan(&gql_plan(gql, &Watched))
    );
}

#[cfg(feature = "cypher")]
#[test]
fn what_is_asked_of_a_row_that_is_there_is_asked_before_it_is_changed() {
    same_plan(
        "INSERT INTO person AS p (city, age) VALUES ('Oslo', 31) ON CONFLICT (city, age) \
         DO UPDATE SET email = (SELECT max(q.name) FROM person q WHERE q.age = p.age) \
         WHERE p.name > excluded.city",
        "OPTIONAL MATCH (__there:person) WHERE __there.age = 31 AND __there.city = 'Oslo' \
         OPTIONAL CALL { MATCH (__t1_q:person) WHERE __t1_q.age = __there.age \
                RETURN max(__t1_q.name) AS __q1 } \
         INSERT (p:person {city: 'Oslo', age: 31}) ON CONFLICT (age, city) \
         DO UPDATE SET p.email = __q1 WHERE __there.name > 'Oslo'",
    );
    let left = "INSERT INTO person (city) VALUES ('Oslo') ON CONFLICT (city, age) \
                DO UPDATE SET email = (SELECT 'a')";
    let err = leaph_sql::plan(left, &People, None).unwrap_err();
    assert!(matches!(err, SqlError::Unsupported { .. }), "{err}");
}

/// `member(id, email, gone, low)`, whose `low` is `lower(email)`, with `id` as the key and the
/// unique indexes `low_key` of `low`, `here` of `lower(email)` among those that are not gone, and
/// `pair` of `id % 10` and `gone`.
#[cfg(feature = "cypher")]
struct Members;

#[cfg(feature = "cypher")]
impl Members {
    /// The expressions of `index`, `(key, …) [WHERE condition]`.
    fn index(name: &str, index: &str) -> Arbiter {
        use leaph_sql::schema::{IndexKey, SchemaChange};
        let index = format!("CREATE UNIQUE INDEX {name} ON member {index}");
        let lowered = leaph_sql::lower(&index, &Typed).unwrap();
        let Lowered::Schema(SchemaChange::CreateIndex(index)) = lowered else {
            panic!("an index");
        };
        let parts = index.columns().iter().map(|column| match column.key() {
            IndexKey::Column(name) => Expr::new(ExprKind::Variable(name.clone())),
            IndexKey::Computed(formula) => formula.value().clone(),
            other => panic!("{other:?}"),
        });
        Arbiter {
            name: name.to_owned(),
            parts: parts.collect(),
            among: index.condition().map(|among| among.value().clone()),
        }
    }
}

/// The types of [`Members`] alone.
#[cfg(feature = "cypher")]
struct Typed;

#[cfg(feature = "cypher")]
impl PropertySchema for Typed {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let int = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let gone = ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        };
        let columns = [
            ("id", int),
            ("email", text.clone()),
            ("gone", gone),
            ("low", text),
        ];
        let is_member = labels.iter().any(|label| label == "member");
        let columns = columns.into_iter().filter(|_| is_member);
        columns
            .map(|(name, declared)| (name.to_owned(), declared, false))
            .collect()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["member".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

#[cfg(feature = "cypher")]
impl PropertySchema for Members {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        Typed.node_property_types(labels)
    }

    fn node_labels(&self) -> Vec<String> {
        Typed.node_labels()
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        Typed.edge_property_types(label)
    }

    fn node_unique_keys(&self, _label: &str) -> Vec<Vec<String>> {
        vec![vec!["id".to_owned()], vec!["low".to_owned()]]
    }

    fn node_arbiters(&self, _label: &str) -> Vec<Arbiter> {
        vec![
            Self::index("here", "(lower(email)) WHERE NOT gone"),
            Self::index("pair", "((id % 10), gone)"),
        ]
    }

    fn node_property_formulas(&self, _label: &str) -> Vec<(String, Expr)> {
        let mut low = Self::index("low", "(lower(email))").parts;
        vec![("low".to_owned(), low.remove(0))]
    }
}

/// The unique keys that the insert `plan` goes by.
#[cfg(feature = "cypher")]
fn keys_of(plan: &PhysicalPlan) -> String {
    use leaph_gql_planner::plan::{KeyPart, MergeBy, PlanOp};
    let written = |value: &Expr| format_expr(value, &FormatOptions::default()).unwrap();
    let keys = plan.ops().iter().find_map(|op| {
        let PlanOp::Merge { by, .. } = op else {
            return None;
        };
        let MergeBy::Keys { keys, .. } = by else {
            return None;
        };
        Some(keys)
    });
    let keys = keys.unwrap().iter().map(|key| {
        let parts = key.parts.iter().map(|part| match part {
            KeyPart::Property(name) => name.to_string(),
            KeyPart::Computed(value) => written(value),
        });
        let parts = parts.collect::<Vec<_>>().join(", ");
        let among = key.among.as_ref();
        let among = among.map_or_else(String::new, |among| format!(" where {}", written(among)));
        format!("({parts}){among}")
    });
    keys.collect::<Vec<_>>().join(", ")
}

#[cfg(feature = "cypher")]
#[test]
fn a_row_may_be_told_from_some_others_by_what_its_columns_come_to() {
    let insert = "INSERT INTO member (id, email) VALUES (1, 'A')";
    let lower = "LOWER(CAST('A' AS STRING))";
    let here = format!("({lower}) where NOT CAST(NULL AS BOOL)");
    let pair = "(MOD(CAST(1 AS INT64), 10), CAST(NULL AS BOOL))";
    for (rest, keys) in [
        (
            "(lower(email)) WHERE NOT gone DO UPDATE SET id = excluded.id",
            here.clone(),
        ),
        (
            "ON CONSTRAINT HERE DO UPDATE SET id = excluded.id",
            here.clone(),
        ),
        // Whichever way round.
        (
            "(gone, (id % 10)) DO UPDATE SET email = excluded.low",
            pair.to_owned(),
        ),
        ("(low) DO NOTHING", format!("({lower})")),
        // Any of them.
        ("DO NOTHING", format!("(id), ({lower}), {here}, {pair}")),
    ] {
        let sql = format!("{insert} ON CONFLICT {rest}");
        let plan = leaph_sql::plan(&sql, &Members, None).unwrap();
        assert_eq!(keys_of(&plan), keys, "{rest}");
    }

    // What is asked of the row that is there finds it by the same.
    let asked = leaph_sql::to_gql(
        &format!(
            "{insert} ON CONFLICT (lower(email)) WHERE NOT gone \
             DO UPDATE SET id = (SELECT max(m.id) FROM member m WHERE m.email = member.email)"
        ),
        &Members,
    );
    let mut program = leaph_gql::parser::parse("RETURN 1").unwrap();
    if let Some(body) = &mut program.transaction_activity.as_mut().unwrap().body {
        body.first = asked.unwrap();
    }
    let asked = format_program(&program, &FormatOptions::default()).unwrap();
    let asked = asked.split_whitespace().collect::<Vec<_>>().join(" ");
    let there = "LOWER(__there.email) = LOWER(CAST('A' AS STRING)) AND NOT __there.gone \
                 AND NOT CAST(NULL AS BOOL)";
    assert!(asked.contains(there), "{asked}");

    for (rest, why) in [
        (
            "(lower(email)) DO NOTHING",
            "\"member\" has none on (lower(email))",
        ),
        (
            "(lower(email)) WHERE gone DO NOTHING",
            "none on (lower(email))",
        ),
        ("(upper(email)) DO NOTHING", "none on (upper(email))"),
        (
            "((id % 10)) DO NOTHING",
            "\"member\" has none on ((id % 10))",
        ),
        ("ON CONSTRAINT gone DO NOTHING", "constraint \"gone\""),
        ("(lower($1)) DO NOTHING", "support"),
    ] {
        let refused = leaph_sql::plan(&format!("{insert} ON CONFLICT {rest}"), &Members, None);
        let refused = told(&refused.unwrap_err());
        assert!(refused.contains(why), "{rest}: {refused}");
    }
}

/// All that `error` says.
#[cfg(feature = "cypher")]
fn told(error: &SqlError) -> String {
    format!("{error}\n{}", error.more().unwrap_or_default())
}

#[cfg(feature = "cypher")]
#[test]
fn a_new_edge_never_conflicts() {
    let plan = |rest: &str| {
        let edge = "INSERT INTO lives_in (src, dst) VALUES ('Ann', 'Oslo')";
        leaph_sql::plan(&format!("{edge} {rest}"), &Places, None)
    };
    let told = |rest| explain_plan(&plan(rest).unwrap());
    assert_eq!(told("ON CONFLICT DO NOTHING"), told(""));
    for key in ["src, dst", "since", "lower(since)"] {
        for action in ["NOTHING", "UPDATE SET since = 1"] {
            let err = plan(&format!("ON CONFLICT ({key}) DO {action}")).unwrap_err();
            let why = format!("The table \"lives_in\" has none on ({key}).");
            assert_eq!(err.more(), Some(why), "{err}");
        }
    }
    let err = plan("ON CONFLICT ON CONSTRAINT c DO NOTHING").unwrap_err();
    assert!(
        matches!(&err, SqlError::NoConstraint { table, name } if table == "lives_in" && name == "c"),
        "{err}"
    );
    let err = plan("ON CONFLICT DO UPDATE SET since = 1").unwrap_err();
    assert!(matches!(err, SqlError::Unsupported { .. }), "{err}");
}

#[cfg(feature = "cypher")]
#[test]
fn conflicts_that_no_column_tells_of_are_refused() {
    let refused = |sql: &str| leaph_sql::plan(sql, &People, None).unwrap_err();
    let insert = "INSERT INTO person (name, age) VALUES ('Ann', 1) ON CONFLICT";
    for rest in ["DO UPDATE SET age = 2", "(name) DO UPDATE SET (age) = (2)"] {
        let err = refused(&format!("{insert} {rest}"));
        let is_clause = matches!(&err, SqlError::Unsupported { construct, .. }
            if *construct == Construct::Clause);
        assert!(is_clause, "{rest}: {err}");
    }
    for sql in [
        "INSERT INTO person (_id, name) VALUES ($a, 'Ann') ON CONFLICT (name) DO NOTHING",
        "INSERT INTO person (name, age) VALUES ('Ann', DEFAULT), ('Bob', 1) \
         ON CONFLICT (name) DO NOTHING",
    ] {
        let err = refused(sql);
        assert!(matches!(err, SqlError::Unsupported { .. }), "{sql}: {err}");
    }
    for (rest, why) in [
        (
            "ON CONSTRAINT Person_pkey DO NOTHING",
            "constraint \"Person_pkey\" for table \"person\" does not exist",
        ),
        ("(age) DO NOTHING", "\"person\" has none on (age)"),
        ("(name, age) DO NOTHING", "none on (name, age)"),
        ("(age, size) DO NOTHING", "does not exist"),
        ("(size) DO NOTHING", "does not exist"),
        ("(name) DO UPDATE SET age = 1, age = 2", "age"),
        ("(name) DO UPDATE SET age = excluded.email", "email"),
        ("(name) DO UPDATE SET age = age + 1", "ambiguous"),
        (
            "(name) DO UPDATE SET age = 1 RETURNING excluded.age",
            "excluded",
        ),
    ] {
        let err = told(&refused(&format!("{insert} {rest}")));
        assert!(err.contains(why), "{rest}: {err}");
    }
}

#[test]
fn a_type_may_be_called_as_postgresql_keeps_it() {
    let read = |target: &str| {
        let sql = format!("SELECT CAST($1 AS {target}) AS a, $2::{target} AS b FROM person");
        leaph_sql::to_gql(&sql, &People)
            .map(|gql| format!("{gql:?}"))
            .map_err(|why| why.to_string())
    };
    for (kept, plain) in [
        ("\"int4\"", "int"),
        ("pg_catalog.int4", "int"),
        ("\"pg_catalog\".\"int4\"", "int"),
        ("\"pg_catalog\".\"int4\"[]", "int[]"),
        ("\"pg_catalog\".\"_int8\"", "bigint[]"),
        ("_text", "text[]"),
        ("\"varchar\"(3)", "varchar(3)"),
        ("pg_catalog.\"numeric\"(9, 2)", "numeric(9, 2)"),
        ("\"timestamptz\"", "timestamp with time zone"),
        ("\"char\"", "text"),
    ] {
        assert_eq!(read(kept).unwrap(), read(plain).unwrap(), "{kept}");
    }
    // PostgreSQL has no types of these names.
    for unknown in ["\"integer\"", "\"INT4\"", "_integer", "_", "public.int4"] {
        assert!(read(unknown).is_err(), "{unknown}");
    }
}
