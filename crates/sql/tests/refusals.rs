//! What is said of a statement that is refused, and where in it that is: as PostgreSQL 18 has both.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_sql::SqlError;

/// `person(name, age)` and `city(name, size)`.
struct Towns;

impl PropertySchema for Towns {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let number = match labels {
            [label] if label == "person" => "age",
            [label] if label == "city" => "size",
            _ => return Vec::new(),
        };
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let int = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        vec![
            ("name".to_owned(), text, false),
            (number.to_owned(), int, false),
        ]
    }

    fn node_labels(&self) -> Vec<String> {
        ["person", "city"].map(str::to_owned).to_vec()
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &Towns, None).unwrap_err()
}

/// Checks that each statement, which has a `^` before what is wrong with it if anything tells where
/// that is, is refused with these words, there.
fn say(told: &[(&str, &str)]) {
    for (marked, words) in told {
        let error = refused(&marked.replace('^', ""));
        assert_eq!(error.to_string(), *words, "{marked}");
        let at = error.at().map(|at| (at.line(), at.column()));
        let wanted = marked.lines().zip(1..).find_map(|(line, number)| {
            let before = line.find('^')?;
            Some((number, u32::try_from(before).unwrap() + 1))
        });
        assert_eq!(at, wanted, "{marked}");
    }
}

#[test]
fn a_column_that_is_not_there_is_named_as_it_was() {
    let alone = "column \"nope\" does not exist";
    say(&[
        ("SELECT ^nope FROM person", alone),
        ("SELECT name\nFROM person\nWHERE ^nope = 1", alone),
        ("SELECT name FROM person ORDER BY ^nope", alone),
        ("SELECT count(*) OVER (ORDER BY ^nope) FROM person", alone),
        ("UPDATE person SET age = ^nope", alone),
        ("DELETE FROM person WHERE ^nope = 1", alone),
        (
            "INSERT INTO person (name) VALUES ('a') RETURNING ^nope",
            alone,
        ),
        (
            "SELECT name FROM person WHERE EXISTS (SELECT 1 FROM city WHERE ^nope = 1)",
            alone,
        ),
        ("SELECT ^nope FROM (SELECT age AS a FROM person) d", alone),
        (
            "SELECT ^d.b FROM (SELECT age AS a FROM person) d",
            "column d.b does not exist",
        ),
        (
            "SELECT ^person.nope FROM person",
            "column person.nope does not exist",
        ),
        (
            "SELECT ^p.nope FROM person AS p",
            "column p.nope does not exist",
        ),
        (
            "SELECT * FROM person p JOIN city c ON p.name = ^c.nope",
            "column c.nope does not exist",
        ),
        (
            "INSERT INTO person (name, ^nope) VALUES ('a', 1)",
            "column \"nope\" of relation \"person\" does not exist",
        ),
        (
            "UPDATE person SET ^nope = 1",
            "column \"nope\" of relation \"person\" does not exist",
        ),
    ]);
}

#[test]
fn a_table_that_is_not_there_is_named_as_it_was() {
    say(&[
        (
            "SELECT ^x.age FROM person",
            "missing FROM-clause entry for table \"x\"",
        ),
        (
            "SELECT age, ^nope.* FROM person",
            "missing FROM-clause entry for table \"nope\"",
        ),
        (
            "SELECT ^person.age FROM person AS a",
            "invalid reference to FROM-clause entry for table \"person\"",
        ),
        (
            "SELECT * FROM person, person",
            "table name \"person\" specified more than once",
        ),
        (
            "SELECT * FROM ^nope",
            "relation \"nope\" does not exist: no table of that name declares its columns",
        ),
        (
            "SELECT * FROM city JOIN (person CROSS JOIN ^nope) ON true",
            "relation \"nope\" does not exist: no table of that name declares its columns",
        ),
        (
            "INSERT INTO ^nope VALUES (1)",
            "relation \"nope\" does not exist: no table of that name declares its columns",
        ),
        ("SELECT *", "SELECT * with no tables specified is not valid"),
    ]);
    let error = refused("SELECT person.age FROM person AS a");
    assert!(
        matches!(&error, SqlError::NoTable { alias: Some(alias), .. } if alias == "a"),
        "{error}"
    );
}

#[test]
fn what_differs_within_a_group_is_shown() {
    let age = "column \"person.age\" must appear in the GROUP BY clause or be used in an \
               aggregate function";
    let name = "column \"person.name\" must appear in the GROUP BY clause or be used in an \
                aggregate function";
    say(&[
        ("SELECT ^age, count(*) FROM person", age),
        ("SELECT ^age FROM person GROUP BY name", age),
        (
            "SELECT sum(age), ^name FROM person HAVING sum(age) > 1",
            name,
        ),
        ("SELECT 1 FROM person HAVING ^age > 1", age),
        ("SELECT name FROM person GROUP BY name ORDER BY ^age", age),
        ("SELECT max(age) + ^person.age FROM person", age),
    ]);
}

#[test]
fn what_is_ambiguous_or_twice_there_is_shown() {
    say(&[
        (
            "SELECT ^name FROM person, city",
            "column reference \"name\" is ambiguous",
        ),
        (
            "WITH a AS (SELECT 1), ^a AS (SELECT 2) SELECT * FROM a",
            "WITH query name \"a\" specified more than once",
        ),
        (
            "INSERT INTO person (name, ^name) VALUES ('a', 'b')",
            "column \"name\" specified more than once",
        ),
        (
            "UPDATE person SET age = 1, age = 2",
            "multiple assignments to same column \"age\"",
        ),
    ]);
}

#[test]
fn a_position_past_the_select_list_is_shown() {
    say(&[
        (
            "SELECT name FROM person ORDER BY ^5",
            "ORDER BY position 5 is not in select list",
        ),
        (
            "SELECT name FROM person GROUP BY 1, ^3",
            "GROUP BY position 3 is not in select list",
        ),
        (
            "SELECT DISTINCT ON (^2) name FROM person",
            "DISTINCT ON position 2 is not in select list",
        ),
    ]);
}

#[test]
fn rows_of_other_lengths_are_shown() {
    let many = "INSERT has more expressions than target columns";
    let few = "INSERT has more target columns than expressions";
    say(&[
        ("INSERT INTO person (name) VALUES ('a', ^1)", many),
        ("INSERT INTO person VALUES ('a', 1, ^2)", many),
        ("INSERT INTO person (name, ^age) VALUES ('a')", few),
        (
            "INSERT INTO person (name, ^age) VALUES ('a', 1), ('b')",
            few,
        ),
        (
            "INSERT INTO person (name) SELECT name, ^size FROM city",
            many,
        ),
        ("INSERT INTO person (name, ^age) SELECT name FROM city", few),
        (
            "VALUES (1), (^2, 3)",
            "VALUES lists must all be the same length",
        ),
        (
            "UPDATE person SET (name, age) = ^('a', 1, 2)",
            "number of columns does not match number of values",
        ),
        (
            "UPDATE person SET (name, age) = (^SELECT 1)",
            "number of columns does not match number of values",
        ),
        (
            "SELECT 1 UNION SELECT ^1, 2",
            "each UNION query must have the same number of columns",
        ),
        (
            "SELECT 1, 2 INTERSECT SELECT ^1",
            "each INTERSECT query must have the same number of columns",
        ),
        (
            "SELECT 1 EXCEPT SELECT ^age, name FROM person",
            "each EXCEPT query must have the same number of columns",
        ),
        (
            "SELECT 1 UNION ^SELECT * FROM person",
            "each UNION query must have the same number of columns",
        ),
    ]);
}

#[test]
fn a_subquery_has_the_columns_that_its_place_takes() {
    let (many, few) = (
        "subquery has too many columns",
        "subquery has too few columns",
    );
    say(&[
        (
            "SELECT (^SELECT age, name FROM person)",
            "subquery must return only one column",
        ),
        (
            "SELECT 1 FROM person WHERE age IN (^SELECT age, name FROM person)",
            many,
        ),
        (
            "SELECT 1 FROM person WHERE (age, name) IN (^SELECT age FROM person)",
            few,
        ),
        (
            "SELECT 1 FROM person WHERE age IN (^SELECT * FROM person)",
            many,
        ),
        (
            "SELECT 1 FROM person WHERE (age, name) IN (^SELECT age FROM person LIMIT 1)",
            few,
        ),
        (
            "SELECT 1 FROM person WHERE age IN (^SELECT age, name FROM person LIMIT 1)",
            many,
        ),
    ]);
}

#[test]
fn one_row_of_each_is_the_first_by_what_they_are_told_apart_by() {
    let why = "SELECT DISTINCT ON expressions must match initial ORDER BY expressions";
    say(&[
        (
            "SELECT DISTINCT ON (^age) name FROM person ORDER BY name",
            why,
        ),
        (
            "SELECT DISTINCT ON (age, ^name) name FROM person ORDER BY age, age + 1, name",
            why,
        ),
    ]);
    for sql in [
        "SELECT DISTINCT ON (age) name FROM person ORDER BY age, name",
        "SELECT DISTINCT ON (age, name) name FROM person ORDER BY name, age",
        "SELECT DISTINCT ON (age, name) name FROM person ORDER BY age",
        "SELECT DISTINCT ON (age) name FROM person",
    ] {
        drop(leaph_sql::plan(sql, &Towns, None).unwrap());
    }
}

#[test]
fn a_sum_is_of_numbers() {
    say(&[
        (
            "SELECT ^sum(name) FROM person",
            "function sum(text) does not exist",
        ),
        (
            "SELECT ^avg(name) FROM person",
            "function avg(text) does not exist",
        ),
        (
            "SELECT 1 + ^sum(age > 1) FROM person",
            "function sum(boolean) does not exist",
        ),
        ("SELECT ^sum('a')", "function sum(unknown) does not exist"),
    ]);
    for sql in [
        "SELECT sum(age), avg(age), max(name) FROM person",
        "SELECT sum(name::int) FROM person",
        "SELECT sum($1) FROM person",
    ] {
        drop(leaph_sql::plan(sql, &Towns, None).unwrap());
    }
}

#[test]
fn what_is_no_sql_is_shown() {
    say(&[
        (
            "SELECT 1 +^",
            "syntax error at end of input: expected an expression (at line 1, column 11)",
        ),
        (
            "^SELEC 1",
            "syntax error at or near \"selec\": expected a statement (at line 1, column 1)",
        ),
    ]);
}
