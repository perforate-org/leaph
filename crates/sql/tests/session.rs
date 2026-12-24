//! Statements about a session, and texts of several statements.

use leaph_sql::{Access, Session, SqlError, split};

fn read(sql: &str) -> Session {
    let read = Session::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
    read.unwrap_or_else(|| panic!("{sql}: another statement"))
}

#[test]
fn a_transaction_begins_and_ends() {
    for sql in [
        "BEGIN",
        "begin work",
        "BEGIN TRANSACTION;",
        "START TRANSACTION",
        "BEGIN ISOLATION LEVEL READ COMMITTED",
        "BEGIN ISOLATION LEVEL REPEATABLE READ, NOT DEFERRABLE",
        "START TRANSACTION ISOLATION LEVEL SERIALIZABLE DEFERRABLE",
    ] {
        assert_eq!(read(sql), Session::Begin(Access::Unsaid), "{sql}");
    }
    let only = "BEGIN READ WRITE, ISOLATION LEVEL READ UNCOMMITTED, READ ONLY";
    assert_eq!(read(only), Session::Begin(Access::ReadOnly));
    assert_eq!(read("BEGIN READ WRITE"), Session::Begin(Access::ReadWrite));
    for sql in [
        "COMMIT",
        "END",
        "COMMIT WORK",
        "END TRANSACTION AND NO CHAIN",
    ] {
        assert_eq!(read(sql), Session::Commit, "{sql}");
    }
    for sql in ["ROLLBACK", "ABORT", "ROLLBACK TRANSACTION"] {
        assert_eq!(read(sql), Session::Rollback, "{sql}");
    }
}

#[test]
fn a_transaction_goes_back_to_a_savepoint() {
    let name = || "a".to_owned();
    assert_eq!(read("SAVEPOINT A"), Session::Savepoint(name()));
    for sql in ["ROLLBACK TO a", "ROLLBACK WORK TO SAVEPOINT a"] {
        assert_eq!(read(sql), Session::RollbackTo(name()), "{sql}");
    }
    for sql in ["RELEASE a", "RELEASE SAVEPOINT \"a\""] {
        assert_eq!(read(sql), Session::Release(name()), "{sql}");
    }
}

#[test]
fn a_session_is_set() {
    let set = |name: &str, value: &str| Session::Set {
        name: name.to_owned(),
        value: Some(value.to_owned()),
    };
    for (sql, expected) in [
        ("SET a.B TO 'It''s'", set("a.b", "It's")),
        ("SET SESSION x = 1", set("x", "1")),
        ("SET LOCAL x = -1.5", set("x", "-1.5")),
        (
            "SET search_path = \"$user\", public",
            set("search_path", "$user, public"),
        ),
        ("SET NAMES 'UTF8'", set("client_encoding", "UTF8")),
        ("SET TIME ZONE 'UTC'", set("timezone", "UTC")),
        ("SET x = on", set("x", "on")),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
    let name = || "x".to_owned();
    let unset = Session::Set {
        name: name(),
        value: None,
    };
    assert_eq!(read("SET x TO DEFAULT"), unset);
    assert_eq!(read("RESET x"), Session::Reset(Some(name())));
    assert_eq!(read("RESET ALL"), Session::Reset(None));
    assert_eq!(read("SHOW x"), Session::Show(name()));
    let level = Session::Show("transaction_isolation".to_owned());
    assert_eq!(read("SHOW TRANSACTION ISOLATION LEVEL"), level);
    assert_eq!(read("SHOW TIME ZONE"), Session::Show("timezone".to_owned()));
    let only = Access::ReadOnly;
    assert_eq!(
        read("SET TRANSACTION READ ONLY"),
        Session::Transaction(only)
    );
    let all = "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";
    assert_eq!(read(all), Session::Transactions(only));
    assert_eq!(read("DISCARD ALL"), Session::Discard);
    assert_eq!(read("DEALLOCATE ALL"), Session::Deallocate(None));
    let prepared = Session::Deallocate(Some(name()));
    assert_eq!(read("DEALLOCATE PREPARE x"), prepared);
}

#[test]
fn what_is_about_no_session_is_left_to_others() {
    for sql in ["SELECT 1", "INSERT INTO t VALUES (1)", "", "1", "\"begin\""] {
        assert!(Session::of(sql).unwrap().is_none(), "{sql}");
    }
}

#[test]
fn what_goes_on_otherwise_is_refused() {
    let refused = |sql: &str| Session::of(sql).unwrap_err();
    for sql in [
        "BEGIN SELECT",
        "BEGIN; COMMIT",
        "START",
        "COMMIT AND NO",
        "SAVEPOINT",
        "SET x",
        "SET x = ",
        "SET x = $1",
        "SET SESSION CHARACTERISTICS AS READ ONLY",
        "BEGIN ISOLATION LEVEL READ ONLY",
        "BEGIN READ",
        "BEGIN NOT",
        "SHOW TRANSACTION ISOLATION",
        "SET TIME 'UTC'",
        "DISCARD x",
    ] {
        let error = refused(sql);
        assert!(matches!(error, SqlError::Syntax { .. }), "{sql}: {error}");
    }
    for sql in [
        "COMMIT AND CHAIN",
        "ROLLBACK PREPARED 'a'",
        "COMMIT PREPARED 'a'",
    ] {
        let error = refused(sql);
        assert!(
            matches!(error, SqlError::Unsupported { .. }),
            "{sql}: {error}"
        );
    }
}

#[test]
fn a_text_of_several_statements_is_taken_apart() {
    let text = " ;BEGIN ; SELECT ';' AS \"a;b\" -- ;\n FROM t;\n/* ; */ COMMIT ; ";
    let statements = split(text).unwrap();
    assert_eq!(statements.len(), 3, "{statements:?}");
    assert_eq!(statements.first(), Some(&"BEGIN"));
    assert!(
        statements
            .iter()
            .any(|one| one.starts_with("SELECT ';' AS"))
    );
    assert_eq!(statements.last(), Some(&"COMMIT"));
    assert!(split("").unwrap().is_empty());
    assert!(split("SELECT 'a").is_err());
}
