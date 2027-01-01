//! What is compared other than one value with another: tuples, what is the same as a NULL, any or
//! all rows of a query; and what is asked of each group.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, Statement, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema};
use leaph_sql::{Construct, Lowered, SqlError};

/// `person(name, age)`, `city(name, size)` and the edges `lives_in(since)` from the one to the
/// other.
struct Places;

impl PropertySchema for Places {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let of = |own: &str| {
            let text = ValueType::String {
                min_length: None,
                max_length: None,
            };
            vec![("name".to_owned(), text, false), number(own)]
        };
        match labels {
            [label] if label == "person" => of("age"),
            [label] if label == "city" => of("size"),
            _ => Vec::new(),
        }
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned(), "city".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["lives_in".to_owned()]
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        let is_known = label == "lives_in";
        is_known.then(|| number("since")).into_iter().collect()
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["city".to_owned()])]
    }
}

/// The column `name` of whole numbers.
fn number(name: &str) -> (String, ValueType, bool) {
    let keyword = Keyword::new("INT64");
    (name.to_owned(), ValueType::Int64 { keyword }, false)
}

/// What `plan` does, but for where in a text its parts stand and for the maps of names, which are
/// in no order.
fn said(plan: &PhysicalPlan) -> String {
    let mut said = format!("{:?}", plan.ops());
    for begins in ["Span { start: ", "index: {"] {
        let mut parts = said.split(begins);
        let mut told = parts.next().unwrap().to_owned();
        for part in parts {
            told.push_str(part.split_once('}').unwrap().1);
        }
        said = told;
    }
    // `SQL`'s tree does without parentheses, which that of GQL keeps.
    let kept = "Paren(Expr { span: , kind: ";
    while let Some((before, rest)) = said.split_once(kept) {
        let mut depth = 0_i32;
        let end = rest.find(|letter| {
            depth += match letter {
                '(' | '{' | '[' => 1,
                ')' | '}' | ']' => -1,
                _ => 0,
            };
            depth < 0
        });
        let (inner, after) = rest.split_at(end.unwrap());
        said = format!(
            "{before}{}{}",
            inner.trim_end(),
            after.strip_prefix("})").unwrap()
        );
    }
    said
}

/// The plan of `statement`, of which nothing is to be warned.
fn planned(statement: &Statement, of: &str) -> PhysicalPlan {
    let plan = build_statement_plan_with_schema(statement, None, &Places).unwrap();
    let warnings = &plan.diagnostics().type_warnings;
    assert!(warnings.is_empty(), "{of}: {warnings:?}");
    plan
}

/// `sql` does what `gql` does.
fn same(sql: &str, gql: &str) {
    let statement = match leaph_sql::lower(sql, &Places) {
        Ok(Lowered::Gql { statement, .. }) => statement,
        other => panic!("{sql}: {other:?}"),
    };
    let program = leaph_gql::parser::parse(gql).unwrap_or_else(|error| panic!("{gql}: {error}"));
    let parsed = program.transaction_activity.unwrap().body.unwrap().first;
    let (from_sql, from_gql) = (planned(&statement, sql), planned(&parsed, gql));
    let (from_sql, from_gql) = (said(&from_sql), said(&from_gql));
    if from_sql == from_gql {
        return;
    }
    // A plan is long: what comes from where they part is enough.
    let mut letters = from_sql.chars().zip(from_gql.chars());
    let agreed = letters.position(|(sql, gql)| sql != gql).unwrap_or(0);
    let from = |plan: &str| plan.chars().skip(agreed).take(300).collect::<String>();
    panic!("{sql}\nis {}\nnot {}", from(&from_sql), from(&from_gql));
}

/// Why `sql` is refused.
fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &Places, None).unwrap_err()
}

/// The columns that `sql` returns.
fn columns(sql: &str) -> Vec<String> {
    match leaph_sql::lower(sql, &Places) {
        Ok(Lowered::Gql { columns, .. }) => columns,
        other => panic!("{sql}: {other:?}"),
    }
}

/// `sql` does what `other` does, which is SQL too.
fn alike(sql: &str, other: &str) {
    let plan = |sql| leaph_sql::plan(sql, &Places, None).unwrap_or_else(|e| panic!("{sql}: {e}"));
    assert_eq!(said(&plan(sql)), said(&plan(other)), "{sql}");
}

#[test]
fn the_first_values_of_two_tuples_that_differ_decide() {
    for (tuples, values) in [
        ("(age, name) = (1, 'a')", "age = 1 AND name = 'a'"),
        ("ROW(age, name) = ROW(1, 'a')", "age = 1 AND name = 'a'"),
        ("ROW(age) < ROW(1)", "age < 1"),
        ("(age, name) <> (1, 'a')", "(age <> 1 OR name <> 'a')"),
        (
            "(age, name) < (1, 'a')",
            "age <= 1 AND (age < 1 OR name < 'a')",
        ),
        (
            "(age, name) <= (1, 'a')",
            "age <= 1 AND (age < 1 OR name <= 'a')",
        ),
        (
            "(age, name) > (1, 'a')",
            "age >= 1 AND (age > 1 OR name > 'a')",
        ),
        (
            "(age, name) >= (1, 'a')",
            "age >= 1 AND (age > 1 OR name >= 'a')",
        ),
        (
            "(age, name, 3) < (1, 'a', 4)",
            "age <= 1 AND (age < 1 OR name <= 'a' AND (name < 'a' OR 3 < 4))",
        ),
        ("(age, name) IN ((1, 'a'))", "age = 1 AND name = 'a'"),
        (
            "(age, name) IN ((1, 'a'), (2, 'b'))",
            "(age = 1 AND name = 'a' OR age = 2 AND name = 'b')",
        ),
        (
            "(age, name) NOT IN ((1, 'a'), (2, 'b'))",
            "NOT (age = 1 AND name = 'a' OR age = 2 AND name = 'b')",
        ),
    ] {
        alike(
            &format!("SELECT {tuples} FROM person"),
            &format!("SELECT {values} FROM person"),
        );
    }
    assert_eq!(
        columns("SELECT (age, 1) = (2, 1) FROM person"),
        ["?column?"]
    );
}

#[test]
fn a_tuple_is_compared_with_one_like_it() {
    let within = "(age BETWEEN 1 AND 2, 1)";
    for condition in [
        "(age, 1) = 1",
        "1 < (age, 1)",
        "(age, 1) = (1, 2, 3)",
        "(age, 1) IN (1, 2)",
        "(age, 1) IS DISTINCT FROM 1",
        // What is written twice, within what is.
        "((age, 1) < (1, 2), 1) < (true, 1)",
        "(true, 1) < ((age, 1) < (1, 2), 1)",
        &format!("{within} < (true, 1)"),
        &format!("{within} < ANY (SELECT true, 1)"),
        // What is computed, once for each of the list.
        "(age + 1, 1) IN ((1, 1), (2, 1))",
    ] {
        let error = refused(&format!("SELECT {condition} FROM person"));
        let is_so = matches!(
            error,
            SqlError::Unsupported {
                construct: Construct::Expression,
                ..
            }
        );
        assert!(is_so, "{condition}: {error}");
    }
    for condition in [
        &format!("{within} = (true, 1)"),
        &format!("{within} = ANY (SELECT true, 1)"),
        "(age + 1, 1) IN ((1, 1))",
    ] {
        let _names = columns(&format!("SELECT {condition} FROM person"));
    }
    let long = vec!["1"; 200].join(", ");
    let error = refused(&format!("SELECT ({long}) < ({long})"));
    assert!(matches!(error, SqlError::TooDeep { .. }), "{error}");
}

#[test]
fn nulls_are_the_same_where_it_is_asked_what_is_distinct() {
    for (sql, gql) in [
        ("age IS DISTINCT FROM 1", "is_distinct(p.age, 1)"),
        ("age IS NOT DISTINCT FROM 1", "NOT is_distinct(p.age, 1)"),
        (
            "(age, 1) IS DISTINCT FROM (NULL, 2)",
            "(is_distinct(p.age, NULL) OR is_distinct(1, 2))",
        ),
        (
            "(age, 1) IS NOT DISTINCT FROM (NULL, 2)",
            "NOT (is_distinct(p.age, NULL) OR is_distinct(1, 2))",
        ),
    ] {
        same(
            &format!("SELECT {sql} AS it FROM person p"),
            &format!("MATCH (p:person) RETURN {gql} AS it"),
        );
    }
    assert_eq!(columns("SELECT 1 IS DISTINCT FROM 2"), ["?column?"]);
}

#[test]
fn the_rows_of_two_tables_are_compared_by_their_columns() {
    let distinct = "(p.name, p.age) IS DISTINCT FROM (q.name, q.age)";
    for (rows, columns) in [
        ("p IS DISTINCT FROM q", distinct),
        ("p <> q", distinct),
        ("p.* = (q)", &format!("NOT ({distinct})")),
        ("p = (q.name, q.age)", &format!("NOT ({distinct})")),
        ("array_agg(p)", "array_agg(row(p.name, p.age))"),
        (
            "array_agg(p.age ORDER BY p DESC)",
            "array_agg(p.age ORDER BY p.name DESC, p.age DESC)",
        ),
        (
            "rank() OVER (ORDER BY (p.age, q.age))",
            "rank() OVER (ORDER BY p.age, q.age)",
        ),
        ("(p.age)::bool", "(p.age)::bool"),
        ("(p.age::int)::bool", "p.age::int <> 0"),
        ("1::bool", "1 <> 0"),
    ] {
        alike(
            &format!("SELECT {rows} AS it FROM person p, person q"),
            &format!("SELECT {columns} AS it FROM person p, person q"),
        );
    }
    // Nothing is known of a row that a join has not found.
    same(
        "SELECT p = q AS it FROM person p LEFT JOIN person q ON p.age = q.age",
        "MATCH (p:person) OPTIONAL MATCH (q:person) WHERE p.age = q.age \
         RETURN CASE WHEN q IS NOT NULL \
         THEN NOT (is_distinct(p.name, q.name) OR is_distinct(p.age, q.age)) END AS it",
    );
}

#[test]
fn any_or_all_rows_of_a_query_are_compared() {
    same(
        "SELECT p.age FROM person p WHERE p.age > ANY (SELECT c.size FROM city c)",
        "MATCH (p:person) CALL { MATCH (__t0_c:city) WHERE p.age > __t0_c.size \
         LIMIT 1 RETURN count(*) AS __q0 } FILTER __q0 > 0 RETURN p.age AS age",
    );
    same(
        "SELECT p.age FROM person p WHERE (p.age, p.name) IN (SELECT c.size, c.name FROM city c)",
        "MATCH (p:person) CALL { \
         MATCH (__t0_c:city) WHERE __t0_c.size = p.age AND __t0_c.name = p.name \
         LIMIT 1 RETURN count(*) AS __q0 } FILTER __q0 > 0 RETURN p.age AS age",
    );
    // It is so of all where the contrary is of none.
    for (op, contrary) in [
        ("=", "<>"),
        ("<>", "="),
        ("<", ">="),
        ("<=", ">"),
        (">", "<="),
        (">=", "<"),
    ] {
        alike(
            &format!("SELECT age {op} ALL (SELECT size FROM city) FROM person"),
            &format!("SELECT NOT (age {contrary} ANY (SELECT size FROM city)) FROM person"),
        );
    }
    alike(
        "SELECT age = SOME (SELECT size FROM city) FROM person",
        "SELECT age IN (SELECT size FROM city) FROM person",
    );
}

#[test]
fn what_is_asked_of_groups_is_asked_after_they_are_made() {
    same(
        "SELECT name FROM person p GROUP BY name HAVING max(age) > (SELECT max(size) FROM city)",
        "CALL { MATCH (p:person) RETURN max(p.age) AS __g1_0, p.name AS __g1_1 GROUP BY p.name } \
         OPTIONAL CALL { MATCH (__t0_city:city) RETURN max(__t0_city.size) AS __q0_0 } \
         FILTER __g1_0 > __q0_0 RETURN __g1_1 AS name",
    );
    // What is asked only of those that are left comes after, and reads what they are grouped by.
    same(
        "SELECT (SELECT max(c.size) FROM city c WHERE c.name = p.name) AS most FROM person p \
         GROUP BY name HAVING count(*) > 1",
        "CALL { MATCH (p:person) RETURN p.name AS __g1_0 GROUP BY p.name HAVING count(*) > 1 } \
         OPTIONAL CALL { MATCH (__t0_c:city) WHERE __t0_c.name = __g1_0 \
                         RETURN max(__t0_c.size) AS __q0_0 } \
         RETURN __q0_0 AS most",
    );
    // What is asked of each row comes before.
    same(
        "SELECT max((SELECT max(c.size) FROM city c WHERE c.name = p.name)) AS most FROM person p",
        "MATCH (p:person) OPTIONAL CALL { MATCH (__t0_c:city) WHERE __t0_c.name = p.name \
                         RETURN max(__t0_c.size) AS __q0_0 } \
         RETURN max(__q0_0) AS most",
    );
    for key in ["1", "most"] {
        same(
            &format!(
                "SELECT (SELECT max(c.size) FROM city c WHERE c.name = p.name) AS most \
                 FROM person p GROUP BY {key}"
            ),
            "MATCH (p:person) OPTIONAL CALL { MATCH (__t0_c:city) WHERE __t0_c.name = p.name \
                             RETURN max(__t0_c.size) AS __q0_0 } \
             RETURN __q0_0 AS most GROUP BY __q0_0",
        );
    }
    for sql in [
        "SELECT name FROM person p GROUP BY name HAVING EXISTS (SELECT 1 FROM city WHERE size = p.age)",
        "SELECT name, (SELECT max(size) FROM city WHERE size = p.age) FROM person p GROUP BY name",
    ] {
        let error = refused(sql);
        assert!(
            matches!(error, SqlError::UngroupedColumn { column: name, .. } if name == "p.age"),
            "{sql}"
        );
    }
}

#[test]
fn an_aggregate_is_of_the_nearest_query_whose_columns_it_reads() {
    same(
        "SELECT (SELECT max(p.age)) AS most FROM person p",
        "CALL { MATCH (p:person) RETURN max(p.age) AS __g2_0 } \
         OPTIONAL CALL { RETURN __g2_0 AS __q1_0 } RETURN __q1_0 AS most",
    );
}

#[test]
fn rows_are_sorted_by_what_is_asked_of_each() {
    same(
        "SELECT p.age FROM person p ORDER BY (SELECT max(c.size) FROM city c WHERE c.name = p.name)",
        "MATCH (p:person) OPTIONAL CALL { MATCH (__t0_c:city) WHERE __t0_c.name = p.name \
                         RETURN max(__t0_c.size) AS __q0_0 } \
         RETURN p.age AS age ORDER BY __q0_0",
    );
}

#[test]
fn a_query_says_in_several_ways_how_many_rows_it_gives() {
    for (own, usual) in [
        ("FETCH FIRST 2 ROWS ONLY", "LIMIT 2"),
        ("FETCH NEXT ROW ONLY", "LIMIT 1"),
        (
            "OFFSET 3 ROWS FETCH NEXT (1 + 1) ROWS ONLY",
            "LIMIT (1 + 1) OFFSET 3",
        ),
        ("FETCH FIRST $n ROW ONLY OFFSET 1", "LIMIT $n OFFSET 1"),
        // No row is locked.
        ("LIMIT 2 FOR UPDATE", "LIMIT 2"),
        ("FOR NO KEY UPDATE OF person NOWAIT LIMIT 2", "LIMIT 2"),
        (
            "LIMIT 2 FOR SHARE FOR KEY SHARE OF person SKIP LOCKED",
            "LIMIT 2",
        ),
    ] {
        let query = |ends| format!("SELECT name FROM person ORDER BY name {ends}");
        alike(&query(own), &query(usual));
    }
    alike("TABLE person", "SELECT * FROM person");
    alike("SELECT * FROM ONLY person", "SELECT * FROM person");
    alike(
        "TABLE person UNION ALL (TABLE city) ORDER BY 1",
        "SELECT * FROM person UNION ALL SELECT * FROM city ORDER BY 1",
    );
    for sql in [
        "SELECT 1 FETCH ROW ONLY",
        "SELECT 1 FETCH FIRST 1 ONLY",
        "SELECT 1 FETCH FIRST 1 ROWS",
        "SELECT 1 FOR DELETE",
        "SELECT 1 FOR NO UPDATE",
        "SELECT 1 FOR KEY UPDATE",
        "SELECT 1 FOR UPDATE SKIP",
    ] {
        let error = refused(sql);
        assert!(matches!(error, SqlError::Syntax { .. }), "{sql}: {error}");
    }
}

#[cfg(feature = "cypher")]
#[test]
fn rows_that_are_drawn_are_the_same_whatever_is_sought_of_them() {
    let does =
        |sql: &str| leaph_gql_planner::explain_plan(&leaph_sql::plan(sql, &Places, None).unwrap());
    let drawn = "SELECT name FROM person ORDER BY random() LIMIT 2";
    for (sought, instead) in [
        ("name IN", "name = ANY"),
        ("name <> ALL", "NOT name = ANY"),
        ("name NOT IN", "NOT name = ANY"),
    ] {
        let sought = does(&format!("SELECT age FROM person WHERE {sought} ({drawn})"));
        let array = format!("SELECT age FROM person WHERE {instead} (ARRAY({drawn}))");
        assert_eq!(sought, does(&array));
    }
}

// `= ANY (array)` is of the `cypher` dialect.
#[cfg(feature = "cypher")]
#[test]
fn an_operator_that_is_named_whole_may_be_asked_of_an_array() {
    alike(
        "SELECT name FROM person WHERE name OPERATOR(pg_catalog.=) ANY (ARRAY['a', 'b'])",
        "SELECT name FROM person WHERE name = ANY (ARRAY['a', 'b'])",
    );
}
