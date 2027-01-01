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
        ("SELECT * FROM ^nope", "relation \"nope\" does not exist"),
        (
            "SELECT * FROM city JOIN (person CROSS JOIN ^nope) ON true",
            "relation \"nope\" does not exist",
        ),
        (
            "INSERT INTO ^nope VALUES (1)",
            "relation \"nope\" does not exist",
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
        // How many there are is before what they are.
        ("INSERT INTO person (age) VALUES (TRUE, ^1)", many),
        ("INSERT INTO person VALUES ('a', 1, ^2)", many),
        ("INSERT INTO person (name, ^age) VALUES ('a')", few),
        (
            "INSERT INTO person (name, age) VALUES ('a', 1), (^'b')",
            "VALUES lists must all be the same length",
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
            "UPDATE person SET (name, age) = ^(SELECT 1)",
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
            "SELECT ^(SELECT age, name FROM person)",
            "subquery must return only one column",
        ),
        (
            "SELECT 1 FROM person WHERE age ^IN (SELECT age, name FROM person)",
            many,
        ),
        (
            "SELECT 1 FROM person WHERE (age, name) ^IN (SELECT age FROM person)",
            few,
        ),
        (
            "SELECT 1 FROM person WHERE age ^IN (SELECT * FROM person)",
            many,
        ),
        (
            "SELECT 1 FROM person WHERE (age, name) ^IN (SELECT age FROM person LIMIT 1)",
            few,
        ),
        (
            "SELECT 1 FROM person WHERE age ^IN (SELECT age, name FROM person LIMIT 1)",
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
        ("SELECT 1 +^", "syntax error at end of input"),
        ("^SELEC 1", "syntax error at or near \"SELEC\""),
    ]);
}

#[test]
fn what_is_missing_is_told_beside_what_is_said() {
    for (sql, more) in [
        ("SELECT 1 +", "SQL has an expression here."),
        (
            "SELECT * FROM nope",
            "No table of that name declares its columns.",
        ),
    ] {
        assert_eq!(refused(sql).more().as_deref(), Some(more), "{sql}");
    }
    assert_eq!(refused("SELECT nope FROM person").more(), None);
}

#[test]
fn a_statement_that_stops_short_does_at_its_semicolon() {
    say(&[
        ("SELECT 1 +^;", "syntax error at or near \";\""),
        (
            "SELECT age FROM person WHERE^;",
            "syntax error at or near \";\"",
        ),
    ]);
}

#[test]
fn what_cannot_be_one_of_the_others_is_told_of() {
    say(&[
        (
            "SELECT CASE WHEN true THEN ^ARRAY[1] ELSE ARRAY['a'::text] END",
            "CASE/WHEN could not convert type integer[] to text[]",
        ),
        (
            "SELECT COALESCE(ARRAY[1], ^ARRAY['a'::text])",
            "COALESCE could not convert type text[] to integer[]",
        ),
        (
            "SELECT COALESCE('2020-01-01'::date, ^'10:00'::time)",
            "COALESCE could not convert type time without time zone to date",
        ),
        (
            "SELECT CASE age ^WHEN 'a'::text THEN 1 END FROM person",
            "operator does not exist: bigint = text",
        ),
    ]);
}

#[test]
fn how_many_rows_is_the_same_for_all_of_them() {
    let varies = "argument of LIMIT must not contain variables";
    say(&[
        ("SELECT age FROM person LIMIT ^age", varies),
        ("SELECT age FROM person LIMIT 1 + ^age", varies),
        (
            "SELECT age FROM person OFFSET ^age",
            "argument of OFFSET must not contain variables",
        ),
        (
            "SELECT age FROM person LIMIT ^count(*)",
            "aggregate functions are not allowed in LIMIT",
        ),
        (
            "SELECT age FROM person LIMIT ^name",
            "argument of LIMIT must be type bigint, not type text",
        ),
    ]);
}

#[test]
fn a_table_has_one_primary_key_and_defaults_of_its_types() {
    let twice = "multiple primary keys for table \"t\" are not allowed";
    say(&[
        (
            "CREATE TABLE t (a int PRIMARY KEY, b int ^PRIMARY KEY)",
            twice,
        ),
        (
            "CREATE TABLE t (a int PRIMARY KEY, ^PRIMARY KEY (a))",
            twice,
        ),
        (
            "CREATE TABLE t (a int DEFAULT ^sum(1))",
            "aggregate functions are not allowed in DEFAULT expressions",
        ),
        (
            "CREATE TABLE t (a int DEFAULT ^(SELECT 1))",
            "cannot use subquery in DEFAULT expression",
        ),
        (
            "CREATE TABLE t (a int DEFAULT ^nope)",
            "cannot use column reference in DEFAULT expression",
        ),
        (
            "CREATE TABLE t (a int DEFAULT now())",
            "column \"a\" is of type integer but default expression is of type timestamp with \
             time zone",
        ),
        (
            "CREATE TABLE t (a date DEFAULT 1)",
            "column \"a\" is of type date but default expression is of type integer",
        ),
    ]);
    drop(leaph_sql::lower("CREATE TABLE t (a int DEFAULT '5')", &Towns).unwrap());
}

#[test]
fn what_is_kept_with_a_table_is_read_of_one_row_of_it() {
    say(&[
        (
            "CREATE TABLE t (a int, CHECK (^sum(a) > 0))",
            "aggregate functions are not allowed in check constraints",
        ),
        (
            "CREATE TABLE t (a int CHECK (a > ^(SELECT 1)))",
            "cannot use subquery in check constraint",
        ),
        (
            "CREATE DOMAIN d AS int CHECK (VALUE ^IN (SELECT 1))",
            "cannot use subquery in check constraint",
        ),
        (
            "CREATE TABLE t (a int, b int GENERATED ALWAYS AS (^rank() OVER ()) STORED)",
            "window functions are not allowed in column generation expressions",
        ),
        (
            "CREATE TABLE t (a int, b int GENERATED ALWAYS AS (^(SELECT 1)) STORED)",
            "cannot use subquery in column generation expression",
        ),
        (
            "ALTER TABLE person ALTER COLUMN age TYPE int USING ^sum(age)",
            "aggregate functions are not allowed in transform expressions",
        ),
        (
            "CREATE INDEX ON person (^sum(age))",
            "aggregate functions are not allowed in index expressions",
        ),
        (
            "CREATE INDEX ON person (age) WHERE ^sum(age) > 1",
            "aggregate functions are not allowed in index predicates",
        ),
        (
            "CREATE INDEX ON person (age) WHERE age > ^(SELECT 1)",
            "cannot use subquery in index predicate",
        ),
    ]);
}

#[test]
fn a_type_that_is_not_there_is_named_where_it_is_said() {
    say(&[
        ("SELECT 'x'::^nope", "type \"nope\" does not exist"),
        ("SELECT CAST('x' AS ^nope)", "type \"nope\" does not exist"),
        ("SELECT 'x'::^nope(3)", "type \"nope\" does not exist"),
        ("SELECT NULL::^nope[]", "type \"nope[]\" does not exist"),
        ("CREATE TABLE t (a ^nope)", "type \"nope\" does not exist"),
        ("CREATE DOMAIN d AS ^nope;", "type \"nope\" does not exist"),
    ]);
}

#[test]
fn a_query_that_names_itself_is_told_of_where_it_does() {
    say(&[
        (
            "WITH RECURSIVE ^r AS (SELECT 1 FROM r) SELECT * FROM r",
            "recursive query \"r\" does not have the form non-recursive-term UNION [ALL] \
             recursive-term",
        ),
        (
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT a.n FROM r a, ^r b) SELECT * FROM r",
            "recursive reference to query \"r\" must not appear more than once",
        ),
        (
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT ^max(n) FROM r) SELECT * FROM r",
            "aggregate functions are not allowed in a recursive query's recursive term",
        ),
    ]);
}

#[test]
fn a_window_is_refused_where_it_goes_wrong() {
    say(&[
        (
            "SELECT 1 FROM person WHERE ^rank() OVER () > 1",
            "window functions are not allowed in WHERE",
        ),
        (
            "SELECT sum(^rank() OVER ()) FROM person",
            "aggregate function calls cannot contain window function calls",
        ),
        (
            "SELECT sum(age) OVER (ROWS ^1 FOLLOWING) FROM person",
            "frame starting from following row cannot end with current row",
        ),
        (
            "SELECT sum(age) OVER (ROWS BETWEEN CURRENT ROW AND ^1 PRECEDING) FROM person",
            "frame starting from current row cannot have preceding rows",
        ),
        (
            "SELECT sum(age) OVER ^w FROM person",
            "window \"w\" does not exist",
        ),
    ]);
}

#[test]
fn an_integer_may_be_wider_than_one_of_eight_bytes() {
    let types = |sql: &str| {
        let plan = leaph_sql::plan(sql, &Towns, None);
        drop(plan.unwrap());
    };
    types("SELECT 9223372036854775808 AS a, 99999999999999999999999999999 AS b");
    let least = |sql: &str| leaph_sql::to_gql(sql, &Towns).unwrap();
    assert_eq!(
        least("SELECT -9223372036854775808 AS n"),
        least("SELECT (-9223372036854775808) AS n")
    );
}
