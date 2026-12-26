//! `UPDATE`, `DELETE` and `INSERT` whose values and rows come of other tables.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Expr, ExprKind, Keyword, Statement, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::build_statement_plan_with_schema;
use leaph_sql::SqlError;

/// `person(id, name, age, city)`, by default 18, and `city(name, size)`, each keyed by its first
/// column, and the edges `lives_in(since)` from one to the other, by default 2000.
struct Towns;

impl PropertySchema for Towns {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let text = |name: &str| {
            let text = ValueType::String {
                min_length: None,
                max_length: None,
            };
            (name.to_owned(), text, false)
        };
        let int = |name: &str| {
            let keyword = Keyword::new("INT64");
            (name.to_owned(), ValueType::Int64 { keyword }, false)
        };
        match labels {
            [label] if label == "person" => {
                vec![int("id"), text("name"), int("age"), text("city")]
            }
            [label] if label == "city" => vec![text("name"), int("size")],
            _ => Vec::new(),
        }
    }

    fn node_property_defaults(&self, labels: &[String]) -> Vec<(String, Expr)> {
        let is_person = labels == ["person"];
        is_person
            .then(|| ("age".to_owned(), number(18)))
            .into_iter()
            .collect()
    }

    fn edge_property_defaults(&self, _label: &str) -> Vec<(String, Expr)> {
        vec![("since".to_owned(), number(2000))]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned(), "city".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["lives_in".to_owned()]
    }

    fn node_key(&self, label: &str) -> Option<String> {
        Some(if label == "person" { "id" } else { "name" }.to_owned())
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        let keyword = Keyword::new("INT64");
        vec![("since".to_owned(), ValueType::Int64 { keyword }, false)]
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["city".to_owned()])]
    }
}

fn number(value: i64) -> Expr {
    Expr::new(ExprKind::Literal(value.into()))
}

/// The steps of the plan of `statement`, but for where they stand in the text.
fn planned(statement: &Statement) -> String {
    let plan = build_statement_plan_with_schema(statement, None, &Towns).unwrap();
    let said = format!("{:?}", plan.ops());
    let mut parts = said.split("Span { start: ");
    let mut told = parts.next().unwrap().to_owned();
    for part in parts {
        told.push_str(part.split_once('}').unwrap().1);
    }
    // What slot of a row a name is in is kept in no order.
    let mut parts = told.split("{\"");
    let mut settled = parts.next().unwrap().to_owned();
    for part in parts {
        settled.push_str(part.split_once('}').unwrap().1);
    }
    settled
}

/// `sql` does what `gql` does.
fn same(sql: &str, gql: &str) {
    let program = leaph_gql::parser::parse(gql).unwrap();
    let wanted = program.transaction_activity.unwrap().body.unwrap().first;
    let is = planned(&leaph_sql::to_gql(sql, &Towns).unwrap());
    let wanted = planned(&wanted);
    let alike = is
        .bytes()
        .zip(wanted.bytes())
        .take_while(|(is, wanted)| is == wanted);
    let from = alike.count();
    assert!(
        is == wanted,
        "{sql}\n is: {}\n not: {}",
        &is[from..],
        &wanted[from..]
    );
}

/// Why `sql` is refused.
fn refused(sql: &str) -> String {
    let error: SqlError = leaph_sql::plan(sql, &Towns, None).unwrap_err();
    error.to_string()
}

#[test]
fn a_row_is_set_once_by_the_first_beside_it() {
    same(
        "UPDATE person SET age = c.size FROM city c WHERE c.name = person.city \
         RETURNING id, c.size, age + c.size AS sum",
        "CALL { MATCH (c:city) MATCH (person:person) WHERE c.name = person.city \
         RETURN person AS person, array_subscript(collect_list(\
         {f0: c.size, f1: c.size, f2: c.size}), 1) AS __f0 GROUP BY person } \
         SET person.age = __f0.f0 \
         RETURN person.id AS id, __f0.f1 AS size, person.age + __f0.f2 AS sum",
    );
    // What `WHERE` tells is looked for first.
    same(
        "UPDATE person p SET age = c.size FROM city c WHERE p.id = 1 AND c.name = p.city",
        "CALL { MATCH (p:person) WHERE p.id = 1 MATCH (c:city) WHERE c.name = p.city \
         RETURN p AS p, array_subscript(collect_list({f0: c.size}), 1) AS __f0 GROUP BY p } \
         SET p.age = __f0.f0",
    );
    same(
        "UPDATE person p SET age = c.size FROM city c WHERE p.id = c.size",
        "CALL { MATCH (c:city) MATCH (p:person) WHERE p.id = c.size \
         RETURN p AS p, array_subscript(collect_list({f0: c.size}), 1) AS __f0 GROUP BY p } \
         SET p.age = __f0.f0",
    );
    same(
        "UPDATE person SET age = v.n FROM (VALUES (1, 5), (2, 6)) v(id, n) WHERE person.id = v.id",
        "CALL { FOR __d0 IN [{column1: 1, column2: 5}, {column1: 2, column2: 6}] \
         MATCH (person:person) WHERE person.id = __d0.column1 \
         RETURN person AS person, array_subscript(collect_list({f0: __d0.column2}), 1) AS __f1 \
         GROUP BY person } SET person.age = __f1.f0",
    );
}

#[test]
fn all_columns_are_those_of_the_table_first() {
    let columns = |sql: &str| {
        let lowered = leaph_sql::lower(sql, &Towns).unwrap();
        let leaph_sql::Lowered::Gql { columns, .. } = lowered else {
            panic!("{lowered:?}");
        };
        columns.join(" ")
    };
    assert_eq!(
        columns("UPDATE person p SET age = 1 FROM city c WHERE c.name = p.city RETURNING *"),
        "id name age city name size"
    );
    assert_eq!(
        columns("DELETE FROM person USING city c RETURNING c.*, id"),
        "name size id"
    );
}

#[test]
fn rows_go_once_by_those_beside_them() {
    same(
        "DELETE FROM lives_in l USING person p, city c \
         WHERE l.src = p.id AND l.dst = c.id AND c.size < 5 RETURNING p.name, since",
        "CALL { MATCH (p:person) \
         MATCH (c:city) WHERE c.size < 5 \
         MATCH (p:person)-[l:lives_in]->(c:city) \
         RETURN l AS l, array_subscript(collect_list({f0: p.name, f1: l.since}), 1) AS __f0 \
         GROUP BY l } LET __returned0 = __f0.f0, __returned1 = __f0.f1 DELETE l \
         RETURN __returned0 AS name, __returned1 AS since",
    );
    same(
        "WITH old AS (SELECT size FROM city WHERE size > 9) \
         DELETE FROM lives_in USING old WHERE since = old.size",
        "CALL { CALL { MATCH (__t0_city:city) WHERE __t0_city.size > 9 \
         RETURN __t0_city.size AS __d0_0 } \
         MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         WHERE lives_in.since = __d0_0 \
         RETURN lives_in AS lives_in GROUP BY lives_in } DELETE lives_in",
    );
}

#[test]
fn subqueries_say_which_rows_are_changed() {
    same(
        "DELETE FROM lives_in WHERE dst IN (SELECT id FROM city WHERE size = 0)",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         CALL { MATCH (__t0_city:city) WHERE __t0_city.size = 0 \
         AND ELEMENT_ID(__t0_city) = ELEMENT_ID(__dst_lives_in) LIMIT 1 RETURN count(*) AS __q0 } \
         FILTER WHERE __q0 > 0 DELETE lives_in",
    );
    same(
        "UPDATE person SET age = (SELECT max(size) FROM city) WHERE id = 1 RETURNING age",
        "MATCH (person:person) WHERE person.id = 1 \
         OPTIONAL CALL { MATCH (__t0_city:city) RETURN max(__t0_city.size) AS __q0_0 } \
         SET person.age = __q0_0 RETURN person.age AS age",
    );
    same(
        "INSERT INTO city VALUES ('Oslo', (SELECT count(*) FROM person))",
        "OPTIONAL CALL { MATCH (__t0_person:person) RETURN count(*) AS __q0_0 } \
         INSERT (:city {name: 'Oslo', size: __q0_0})",
    );
}

#[test]
fn several_columns_are_set_by_one_row() {
    let by_two = "MATCH (person:person) LET __set_name = 'Ann', __set_age = person.age + 1 \
                  SET person.name = __set_name, person.age = __set_age";
    same("UPDATE person SET (name, age) = ('Ann', age + 1)", by_two);
    same(
        "UPDATE person SET (name, age) = ROW('Ann', age + 1)",
        by_two,
    );
    same(
        "UPDATE person SET (age) = ROW(1)",
        "MATCH (person:person) SET person.age = 1",
    );
    same(
        "UPDATE person SET (city, age) = (SELECT max(name), max(size) FROM city)",
        "MATCH (person:person) OPTIONAL CALL { MATCH (__t0_city:city) \
         RETURN max(__t0_city.name) AS __q0_0, max(__t0_city.size) AS __q0_1 } \
         LET __set_city = __q0_0, __set_age = __q0_1 \
         SET person.city = __set_city, person.age = __set_age",
    );
    same(
        "UPDATE person SET (city, age) = (SELECT name, size FROM city WHERE size = id)",
        "MATCH (person:person) CALL { CALL { MATCH (__t0_city:city) \
         WHERE __t0_city.size = person.id \
         RETURN __t0_city.name AS __q0_0, __t0_city.size AS __q0_1 } LIMIT 2 \
         RETURN array_agg_finalfn(collect_list([{__q0_0: __q0_0, __q0_1: __q0_1}])) AS __q0 } \
         LET __set_city = array_only(__q0).__q0_0, __set_age = array_only(__q0).__q0_1 \
         SET person.city = __set_city, person.age = __set_age",
    );
}

#[test]
fn a_column_is_set_to_its_default() {
    same(
        "UPDATE person SET age = DEFAULT, name = DEFAULT",
        "MATCH (person:person) LET __set_age = 18, __set_name = NULL \
         SET person.age = __set_age, person.name = __set_name",
    );
    same(
        "UPDATE lives_in SET since = DEFAULT",
        "MATCH (__src_lives_in)-[lives_in:lives_in]->(__dst_lives_in) \
         SET lives_in.since = 2000",
    );
}

#[test]
fn what_sets_no_row_is_refused() {
    for (sql, why) in [
        ("UPDATE person SET (name, age) = ('Ann')", "not supported"),
        ("UPDATE person SET (age) = (1)", "not supported"),
        ("UPDATE person SET (name, age) = ('Ann', 1, 2)", "2"),
        ("UPDATE person SET (name, age) = (SELECT 1)", "2"),
        ("UPDATE person SET (age, age) = (1, 2)", "age"),
        ("UPDATE person SET age = 1 FROM person", "person"),
        ("DELETE FROM person USING city, person", "person"),
        ("UPDATE person SET age = size FROM city, city c", "size"),
        ("UPDATE person SET height = 1 FROM city", "height"),
        (
            "UPDATE person SET age = 1 RETURNING (SELECT 1)",
            "a subquery",
        ),
        // A table that is changed is not there for those that it is joined with.
        (
            "UPDATE person SET age = 1 FROM LATERAL (SELECT person.age) x",
            "person",
        ),
    ] {
        let error = refused(sql);
        assert!(error.contains(why), "{sql}: {error}");
    }
}
