//! Tables that are for one connection only, and what a host learns of the rest of a statement.

use leaph_gql::ast::Enumeration;
use leaph_sql::{Naming, OnCommit, Parsed, Place, Placed, SqlError, View, Views};

/// A connection that has `mine`, before any other table of that name.
struct Mine;

impl Views for Mine {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, _: &str) -> Option<Enumeration> {
        None
    }

    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        let is_mine = match schema {
            Some(schema) => schema == "pg_temp",
            None => naming == Naming::Temporary || name == "mine",
        };
        Place::Host(if is_mine {
            Placed::within("pg_temp", name)
        } else {
            Placed::own(name)
        })
    }
}

/// What `sql` changes, and what becomes of the table that it makes.
fn aims(sql: &str) -> (Vec<String>, Option<OnCommit>) {
    let parsed = Parsed::with_views(sql, &Mine).unwrap_or_else(|error| panic!("{sql}: {error}"));
    let aims = parsed.aims();
    (aims.names().map(str::to_owned).collect(), aims.temporary())
}

#[test]
fn a_table_is_for_one_connection_where_it_says_so() {
    for (sql, name, then) in [
        (
            "CREATE TEMP TABLE t (a INT)",
            "pg_temp.t",
            OnCommit::Preserve,
        ),
        (
            "CREATE LOCAL TEMPORARY TABLE t (a INT) ON COMMIT DELETE ROWS",
            "pg_temp.t",
            OnCommit::Delete,
        ),
        (
            "CREATE GLOBAL TEMP TABLE IF NOT EXISTS t (a INT) ON COMMIT DROP",
            "pg_temp.t",
            OnCommit::Drop,
        ),
        (
            "CREATE TEMP TABLE t (LIKE o INCLUDING ALL) ON COMMIT PRESERVE ROWS",
            "pg_temp.t",
            OnCommit::Preserve,
        ),
        (
            "CREATE TEMP TABLE t (x, y) ON COMMIT DROP AS SELECT 1, 2",
            "pg_temp.t",
            OnCommit::Drop,
        ),
        (
            "CREATE TEMP TABLE t ON COMMIT DROP AS SELECT 1",
            "pg_temp.t",
            OnCommit::Drop,
        ),
        ("SELECT 1 AS a INTO TEMP t", "pg_temp.t", OnCommit::Preserve),
        (
            "SELECT a INTO TEMPORARY TABLE t FROM o",
            "pg_temp.t",
            OnCommit::Preserve,
        ),
        ("SELECT 1 INTO TEMP \"T\"", "pg_temp.T", OnCommit::Preserve),
    ] {
        assert_eq!(aims(sql), (vec![name.to_owned()], Some(then)), "{sql}");
    }
}

#[test]
fn a_table_may_be_called_temp() {
    for sql in [
        "SELECT a INTO temp FROM o",
        "SELECT 1 INTO temp",
        "CREATE TABLE temp (a INT)",
    ] {
        assert_eq!(aims(sql), (vec!["temp".to_owned()], None), "{sql}");
    }
}

#[test]
fn a_statement_says_what_it_changes() {
    for (sql, names) in [
        ("SELECT * FROM mine, o", &[][..]),
        ("INSERT INTO mine SELECT * FROM o", &["pg_temp.mine"]),
        ("INSERT INTO public.mine SELECT * FROM mine", &["mine"]),
        ("UPDATE o SET a = 1 FROM mine", &["o"]),
        ("DELETE FROM pg_temp.x USING o", &["pg_temp.x"]),
        (
            "MERGE INTO mine m USING o ON o.a = m.a WHEN MATCHED THEN DELETE",
            &["pg_temp.mine"],
        ),
        (
            "WITH gone AS (DELETE FROM o RETURNING a) INSERT INTO mine SELECT a FROM gone",
            &["o", "pg_temp.mine"],
        ),
        ("TRUNCATE mine, o", &["o", "pg_temp.mine"]),
        ("DROP TABLE mine", &["pg_temp.mine"]),
        ("ALTER TABLE mine ADD COLUMN b INT", &["pg_temp.mine"]),
        ("CREATE INDEX i ON mine (a)", &["pg_temp.mine"]),
        ("CREATE TABLE pg_temp.x (a INT)", &["pg_temp.x"]),
        (
            "CREATE TABLE x (a INT REFERENCES mine)",
            &["pg_temp.mine", "x"],
        ),
        ("CREATE TABLE x (LIKE mine)", &["x"]),
    ] {
        let names = names.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(aims(sql), (names, None), "{sql}");
    }
}

/// The query whose rows `sql` adds, and it with those of `t` instead.
fn fed(sql: &str) -> Option<[String; 2]> {
    let parsed = Parsed::with_views(sql, &Mine).unwrap_or_else(|error| panic!("{sql}: {error}"));
    let fed = parsed.aims().fed()?;
    let once = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some([once(fed.query()), once(&fed.by("TABLE t"))])
}

#[test]
fn an_insert_is_taken_apart() {
    for (sql, query, by) in [
        (
            "INSERT INTO mine SELECT a FROM o",
            "SELECT a FROM o",
            "INSERT INTO mine TABLE t",
        ),
        (
            "INSERT INTO mine (a, b) OVERRIDING USER VALUE VALUES (1, 2), (3, 4) RETURNING a;",
            "VALUES (1, 2), (3, 4)",
            "INSERT INTO mine (a, b) OVERRIDING USER VALUE TABLE t RETURNING a",
        ),
        (
            "WITH x AS (SELECT 1 AS a) INSERT INTO mine AS m (SELECT a FROM x)",
            "WITH x AS (SELECT 1 AS a) (SELECT a FROM x)",
            "INSERT INTO mine AS m TABLE t",
        ),
    ] {
        assert_eq!(fed(sql), Some([query, by].map(str::to_owned)), "{sql}");
    }
    #[cfg(feature = "cypher")]
    {
        let sql = "INSERT INTO mine SELECT 1 ON CONFLICT DO NOTHING";
        let by = "INSERT INTO mine TABLE t ON CONFLICT DO NOTHING";
        assert_eq!(fed(sql), Some(["SELECT 1", by].map(str::to_owned)));
    }
    for sql in [
        "INSERT INTO mine VALUES (1, DEFAULT)",
        "INSERT INTO mine DEFAULT VALUES",
        "SELECT 1",
        "WITH a AS (INSERT INTO mine SELECT 1 RETURNING a) SELECT * FROM a",
        "WITH a AS (DELETE FROM o RETURNING a) INSERT INTO mine SELECT a FROM a",
    ] {
        assert_eq!(fed(sql), None, "{sql}");
    }
}

#[test]
fn a_host_without_such_tables_makes_none() {
    for sql in [
        "CREATE TEMP TABLE t (a INT)",
        "CREATE TEMP TABLE t AS SELECT 1",
        "SELECT 1 INTO TEMP t",
        "CREATE TEMP TABLE public.t (a INT)",
    ] {
        let refused = Parsed::of(sql);
        assert!(
            matches!(refused, Err(SqlError::Unsupported { .. })),
            "{sql}: {refused:?}"
        );
    }
}

#[test]
fn what_is_not_for_one_connection_has_no_end() {
    for sql in [
        "CREATE TABLE t (a INT) ON COMMIT DROP",
        "CREATE TABLE t ON COMMIT DROP AS SELECT 1",
        "CREATE TEMP SEQUENCE s",
        "CREATE TEMP TABLE t (a INT) ON COMMIT KEEP ROWS",
        "CREATE TEMP TABLE t (a INT) ON COMMIT DELETE",
    ] {
        assert!(Parsed::with_views(sql, &Mine).is_err(), "{sql}");
    }
}
