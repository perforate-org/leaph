//! Tables that are made of the rows of a query.

#![expect(clippy::unwrap_used, reason = "a test fails by it")]

use leaph_gql::type_check::NoSchema;
use leaph_sql::schema::{FillTable, Filling, Included, OnExisting, SchemaChange};
use leaph_sql::{Effect, Lowered, Parsed, SqlError, Verb};

/// The table that `sql` makes.
fn made(sql: &str) -> FillTable {
    let parsed = Parsed::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
    assert_eq!(parsed.effect(), Effect::Defines);
    assert!(!parsed.returns(), "{sql}");
    let lowered = parsed.lower(&NoSchema).unwrap();
    let Lowered::Schema(SchemaChange::FillTable(made)) = lowered else {
        panic!("{sql} makes no table of rows");
    };
    made
}

/// The statements that do the same as `sql`.
fn steps(sql: &str) -> (Result<String, SqlError>, Option<String>) {
    let made = made(sql);
    let shape = Parsed::of(made.query()).unwrap().shape(&NoSchema);
    let columns = shape.unwrap().columns;
    (made.declaring(&columns), made.filling(&columns))
}

#[test]
fn a_table_has_the_columns_of_its_query() {
    for (sql, declaring, filling) in [
        (
            "CREATE TABLE t AS SELECT 1 AS a, 'x' AS \"B\"",
            "CREATE TABLE t (\"a\" integer, \"B\" text)",
            "INSERT INTO t (\"a\", \"B\") SELECT 1 AS a, 'x' AS \"B\"",
        ),
        (
            "CREATE TABLE \"T\" (one, two) AS VALUES (1::numeric(9, 2), ARRAY[1, 2]) WITH DATA",
            "CREATE TABLE \"T\" (\"one\" numeric(9, 2), \"two\" integer[])",
            "INSERT INTO \"T\" (\"one\", \"two\") VALUES (1::numeric(9, 2), ARRAY[1, 2])",
        ),
        (
            "CREATE TABLE t (one) AS SELECT now(), true AS yes, 2::bigint AS n",
            "CREATE TABLE t (\"one\" timestamp with time zone, \"yes\" boolean, \"n\" bigint)",
            "INSERT INTO t (\"one\", \"yes\", \"n\") SELECT now(), true AS yes, 2::bigint AS n",
        ),
        (
            "CREATE TABLE t AS SELECT NULL AS a, now()::timestamp(3) AS b, CURRENT_TIME(0) AS c, \
             now()::timestamptz(9) AS d",
            "CREATE TABLE t (\"a\" text, \"b\" timestamp(3) without time zone, \
             \"c\" time(0) with time zone, \"d\" timestamp(6) with time zone)",
            "INSERT INTO t (\"a\", \"b\", \"c\", \"d\") SELECT NULL AS a, \
             now()::timestamp(3) AS b, CURRENT_TIME(0) AS c, now()::timestamptz(9) AS d",
        ),
        (
            "CREATE TABLE t AS SELECT 'ab'::char(3) AS a, 'ab'::varchar(4) AS b, \
             '{ab}'::char(3)[] AS c",
            "CREATE TABLE t (\"a\" character(3), \"b\" character varying(4), \
             \"c\" character(3)[])",
            "INSERT INTO t (\"a\", \"b\", \"c\") SELECT 'ab'::char(3) AS a, \
             'ab'::varchar(4) AS b, '{ab}'::char(3)[] AS c",
        ),
        (
            "SELECT 1 AS a INTO t WHERE 1 < 2",
            "CREATE TABLE t (\"a\" integer)",
            "INSERT INTO t (\"a\") SELECT 1 AS a WHERE 1 < 2",
        ),
        (
            "WITH x AS (SELECT 1 AS a) SELECT a INTO TABLE t FROM x UNION ALL SELECT 2",
            "CREATE TABLE t (\"a\" integer)",
            "INSERT INTO t (\"a\") WITH x AS (SELECT 1 AS a) SELECT a FROM x UNION ALL SELECT 2",
        ),
    ] {
        let (declared, filled) = steps(sql);
        assert_eq!(declared.unwrap(), declaring, "{sql}");
        assert_eq!(filled.as_deref(), Some(filling), "{sql}");
        for step in [declaring, filling] {
            assert!(Parsed::of(step).is_ok(), "{step}");
        }
    }
}

#[test]
fn a_table_says_what_it_is_to_begin_with() {
    let empty = "CREATE TABLE IF NOT EXISTS t AS SELECT 1 AS a WITH NO DATA";
    let made_empty = made(empty);
    assert_eq!(made_empty.name(), "t");
    assert_eq!(made_empty.existing(), OnExisting::Keep);
    assert_eq!(made_empty.query(), "SELECT 1 AS a");
    assert_eq!(steps(empty).1, None);
    assert_eq!(
        made("CREATE TABLE t AS SELECT 1").existing(),
        OnExisting::Refuse
    );
    for (sql, rows) in [
        (empty, Filling::Nothing),
        ("SELECT 1 INTO t", Filling::Queried),
    ] {
        let verb = Parsed::of(sql).unwrap().verb();
        assert_eq!(verb, Verb::CreateTableAs(rows), "{sql}");
        assert_eq!(verb.to_string(), "CREATE TABLE AS");
    }
}

#[test]
fn a_table_is_made_of_a_whole_query_alone() {
    for sql in [
        "SELECT a FROM (SELECT 1 AS a INTO t) x",
        "SELECT 1 UNION SELECT 2 INTO t",
        "SELECT 1 INTO t UNION SELECT 2 INTO u",
        "WITH x AS (SELECT 1 AS a INTO t) SELECT a FROM x",
        "CREATE TABLE t AS SELECT 1 AS a INTO u",
        "CREATE VIEW v AS SELECT 1 AS a INTO u",
        "CREATE TABLE t AS SELECT set_config('a.b', 'c', false)",
        "SELECT set_config('a.b', 'c', false) INTO t",
        "CREATE TABLE t AS SELECT pg_advisory_lock(1)",
    ] {
        let error = Parsed::of(sql).err();
        let is_refused = matches!(error, Some(SqlError::Unsupported { .. }));
        assert!(is_refused, "{sql}: {error:?}");
    }
    for sql in [
        "CREATE TABLE t (a, b)",
        "CREATE TABLE t (a, b integer)",
        "CREATE TABLE t AS",
        "CREATE TABLE t AS SELECT 1 WITH NO",
    ] {
        let error = Parsed::of(sql).err();
        assert!(
            matches!(error, Some(SqlError::Syntax { .. })),
            "{sql}: {error:?}"
        );
    }
    let (declared, _) = steps("CREATE TABLE t (a, b) AS SELECT 1");
    assert!(matches!(declared, Err(SqlError::Unsupported { .. })));
}

#[test]
fn a_view_says_its_query_before_anything_is_known() {
    let parsed = Parsed::of("CREATE VIEW v AS SELECT nope FROM none;").unwrap();
    assert_eq!(parsed.fills(), None);
    assert_eq!(parsed.shows().unwrap().query(), "SELECT nope FROM none");
}

#[test]
fn a_table_is_made_like_others() {
    let sql = "CREATE TABLE IF NOT EXISTS \"Big\" (id INT PRIMARY KEY, LIKE public.t INCLUDING ALL \
               EXCLUDING Indexes EXCLUDING storage, CHECK (id > 0), LIKE u) STRICT";
    let parsed = Parsed::of(sql).unwrap();
    assert_eq!(parsed.verb(), Verb::CreateTable);
    assert_eq!(parsed.effect(), Effect::Defines);
    assert_eq!(parsed.fills(), None);
    assert_eq!(parsed.shows(), None);
    let like = parsed.likens().unwrap();
    assert_eq!(
        (like.name(), like.written(), like.existing()),
        ("Big", "\"Big\"", OnExisting::Keep)
    );
    let [first, second] = like.likes().collect::<Vec<_>>()[..] else {
        panic!("{like:?}");
    };
    assert_eq!((first.written(), second.written()), ("public.t", "u"));
    assert!(first.includes(Included::Comments) && first.includes(Included::Defaults));
    assert!(!first.includes(Included::Indexes) && !first.includes(Included::Storage));
    assert!(!second.includes(Included::Comments));
    let columns = ["a int, b text".to_owned(), "c int".to_owned()];
    let declaring = like.declaring(&columns);
    assert_eq!(
        declaring,
        "CREATE TABLE IF NOT EXISTS \"Big\" (id INT PRIMARY KEY, a int, b text , CHECK (id > 0), \
         c int ) STRICT "
    );
    assert!(Parsed::of(&declaring).unwrap().likens().is_none());
    for refused in [
        "CREATE TABLE t (LIKE u INCLUDING nothing)",
        "CREATE TABLE t (LIKE u INCLUDING)",
        "CREATE TABLE t (LIKE)",
    ] {
        assert!(Parsed::of(refused).is_err(), "{refused}");
    }
}
