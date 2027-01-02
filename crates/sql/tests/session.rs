//! Statements about a session, and texts of several statements.

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::{PropertySchema, Type};
use leaph_sql::{
    Access, Construct, Discarded, Effect, Heeded, Held, Hold, LockAct, Motion, Next, Owned, Parsed,
    Passed, Session, SetFor, SetOf, SetTo, SqlError, Tending, Term, Turn, count, split,
};

/// Declares nothing.
struct Nothing;

impl PropertySchema for Nothing {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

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
        assert_eq!(read(sql), Session::Commit(Next::Nothing), "{sql}");
    }
    for sql in ["COMMIT AND CHAIN", "END WORK AND CHAIN"] {
        assert_eq!(read(sql), Session::Commit(Next::Alike), "{sql}");
    }
    assert_eq!(read("ABORT AND CHAIN"), Session::Rollback(Next::Alike));
    for sql in ["ROLLBACK", "ABORT", "ROLLBACK TRANSACTION"] {
        assert_eq!(read(sql), Session::Rollback(Next::Nothing), "{sql}");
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
        term: Term::Connection,
    };
    for (sql, expected) in [
        ("SET a.B TO 'It''s'", set("a.b", "It's")),
        ("SET SESSION x = 1", set("x", "1")),
        (
            "SET LOCAL x = -1.5",
            Session::Set {
                name: "x".to_owned(),
                value: Some("-1.5".to_owned()),
                term: Term::Transaction,
            },
        ),
        (
            "SET search_path = \"$user\", public",
            set("search_path", "$user, public"),
        ),
        ("SET NAMES 'UTF8'", set("client_encoding", "UTF8")),
        ("SET TIME ZONE 'UTC'", set("timezone", "UTC")),
        (
            "SET TIME ZONE INTERVAL '+00:00' HOUR TO MINUTE",
            set("timezone", "<+00>-00"),
        ),
        (
            "SET TIME ZONE INTERVAL '-09:30'",
            set("timezone", "<-09:30>+09:30"),
        ),
        ("SET TIME ZONE INTERVAL '05'", set("timezone", "<+05>-05")),
        ("SET x = on", set("x", "on")),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
    let name = || "x".to_owned();
    let unset = Session::Set {
        name: name(),
        value: None,
        term: Term::Connection,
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
    for (word, what) in [
        ("ALL", Discarded::All),
        ("PLANS", Discarded::Plans),
        ("SEQUENCES", Discarded::Sequences),
        ("TEMP", Discarded::Temporary),
        ("TEMPORARY", Discarded::Temporary),
    ] {
        assert_eq!(read(&format!("DISCARD {word}")), Session::Discard(what));
    }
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
        "COMMIT AND NO",
        "ROLLBACK TO a AND CHAIN",
        "SHOW TRANSACTION ISOLATION",
        "SET TIME 'UTC'",
        "DISCARD x",
    ] {
        let error = refused(sql);
        assert!(matches!(error, SqlError::Syntax { .. }), "{sql}: {error}");
    }
    for sql in ["ROLLBACK PREPARED 'a'", "COMMIT PREPARED 'a'"] {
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
    assert_eq!(statements.first(), Some(&"BEGIN ;"));
    assert!(
        statements
            .iter()
            .any(|one| one.starts_with("SELECT ';' AS"))
    );
    assert_eq!(statements.last(), Some(&"COMMIT ;"));
    assert_eq!(split("BEGIN; COMMIT \n").unwrap(), ["BEGIN;", "COMMIT"]);
    assert!(split("").unwrap().is_empty());
    // What ends one of the statements of a function does not end the function.
    for whole in [
        "CREATE PROCEDURE p() BEGIN ATOMIC SELECT 1; SELECT CASE WHEN a THEN 1 END; END;",
        "CREATE OR REPLACE FUNCTION f() RETURNS INT LANGUAGE sql BEGIN ATOMIC SELECT 1; END;",
        "CREATE FUNCTION begin() RETURNS INT RETURN 1;",
        "CREATE TABLE begin (atomic INT);",
    ] {
        let both = format!("{whole} SELECT 2;");
        assert_eq!(split(&both).unwrap(), [whole, "SELECT 2;"]);
    }
    assert!(split("SELECT 'a").is_err());
}

#[test]
fn the_tokens_of_a_text_are_counted_as_far_as_it_is_sql() {
    for (sql, tokens) in [
        ("", 0),
        ("-- nothing", 0),
        ("SELECT 'a b', 1; ;", 6),
        ("SELECT 1, 'a", 3),
    ] {
        assert_eq!(count(sql), tokens, "{sql}");
    }
}

#[test]
fn an_interval_of_a_zone_is_of_hours_and_minutes() {
    for sql in [
        "SET TIME ZONE INTERVAL 'an hour'",
        "SET TIME ZONE INTERVAL '1:00'",
        "SET TIME ZONE INTERVAL '01:00:00'",
        "SET TIME ZONE INTERVAL '01:00' HOUR",
        "SET TIME ZONE INTERVAL 1",
    ] {
        assert!(
            matches!(Session::of(sql), Err(SqlError::Syntax { .. })),
            "{sql}"
        );
    }
}

/// What `sql` sets, each as `name=value`.
fn sets(sql: &str) -> Result<Vec<String>, SqlError> {
    let parsed = Parsed::of(sql)?;
    let said = parsed.sets().iter().map(|set| match &set.to {
        SetTo::Text(text) if set.of == SetOf::Known => format!("{}?={text}", set.name),
        SetTo::Text(text) => format!("{}={text}", set.name),
        SetTo::Parameter(name) => format!("{}=${name}", set.name),
        SetTo::First => set.name.clone(),
        other => panic!("{other:?}"),
    });
    Ok(said.collect())
}

#[test]
fn a_query_says_how_long_it_sets_something() {
    let for_all = SetFor::Said(Term::Connection);
    let for_one = SetFor::Said(Term::Transaction);
    let as_said = SetFor::Parameter("1".to_owned());
    for (last, expected) in [
        ("false", Some(&for_all)),
        ("NULL", Some(&for_all)),
        ("'off'", Some(&for_all)),
        ("true", Some(&for_one)),
        ("'t'", Some(&for_one)),
        ("$1", Some(&as_said)),
        ("$1::bool", Some(&as_said)),
        ("'perhaps'", None),
        ("1 = 1", None),
    ] {
        for sql in [
            format!("SELECT set_config('a.b', 'c', {last})"),
            format!("SELECT set_config(name, 'c', {last}) FROM pg_settings WHERE name = 'jit'"),
        ] {
            let parsed = Parsed::of(&sql).ok();
            let set = parsed.as_ref().and_then(|parsed| parsed.sets().first());
            assert_eq!(set.map(|set| &set.term), expected, "{sql}");
        }
    }
}

#[test]
fn a_client_is_told_to_say_how_long_as_a_truth_value() {
    let parsed = Parsed::of("SELECT set_config('a.b', $1, $2)").unwrap();
    let shape = parsed.shape(&Nothing).unwrap();
    let told: Vec<_> = shape.parameters.values().collect();
    assert!(
        matches!(told[..], [_, Type::Scalar(ValueType::Bool { .. })]),
        "{told:?}"
    );
}

#[test]
fn a_query_may_set_what_the_connection_is_set_to() {
    for (sql, expected) in [
        ("SELECT 1", &[][..]),
        (
            "SELECT current_setting('jit') AS cur, set_config('jit', 'off', false) AS new",
            &["jit=off"],
        ),
        (
            "SELECT pg_catalog.set_config('search_path', $1, false), SET_CONFIG('a.b', NULL, true)",
            &["search_path=$1", "a.b"],
        ),
        (
            "SELECT set_config(name, 'view', false) FROM pg_settings WHERE name = 'jit'",
            &["jit?=view"],
        ),
        (
            "SELECT set_config('a.b', $1::text, true), set_config('a.c', 'd'::text, true)",
            &["a.b=$1", "a.c=d"],
        ),
    ] {
        assert_eq!(sets(sql).unwrap(), expected, "{sql}");
    }
    for sql in [
        "SELECT set_config('jit', 'off')",
        "SELECT set_config('jit', upper('off'), false)",
        "SELECT set_config($1, 'off', false)",
        "SELECT set_config('jit', 'off'::varchar(2), false)",
        "SELECT upper(set_config('jit', 'off', false))",
        "SELECT set_config('jit', 'off', false) FROM person",
        "SELECT set_config('jit', 'off', false) WHERE false",
        "SELECT set_config('jit', 'off', false) LIMIT 0",
        "SELECT set_config(name, 'off', false) FROM pg_settings",
        "SELECT set_config(name, 'off', false) FROM pg_settings WHERE setting = 'jit'",
        "SELECT set_config(name, 'off', false) FROM pg_settings WHERE name = $1",
        "SELECT set_config(name, 'off', false) FROM pg_settings WHERE name > 'jit'",
        "SELECT set_config(name, 'off', false) FROM pg_settings WHERE name = 'jit' LIMIT 0",
        "SELECT set_config(name, setting, false) FROM pg_settings WHERE name = 'jit'",
        "SELECT set_config(setting, 'off', false) FROM pg_settings WHERE name = 'jit'",
        "SELECT set_config(name, 'off', false) FROM pg_class WHERE name = 'jit'",
        "SELECT set_config(p.name, 'off', false) FROM pg_settings p, person WHERE p.name = 'jit'",
        "SELECT 1 WHERE set_config('jit', 'off', false) = 'off'",
        "SELECT set_config('jit', 'off', false), (SELECT set_config('jit', 'on', false))",
        "UPDATE person SET name = set_config('jit', 'off', false)",
    ] {
        let error = sets(sql).unwrap_err();
        let is_function = matches!(
            error,
            SqlError::Unsupported {
                construct: Construct::Function,
                ..
            }
        );
        assert!(is_function, "{sql}: {error}");
    }
}

/// What `sql` does with locks, each with the query that names it.
fn locks(sql: &str) -> Vec<(LockAct, String)> {
    let parsed = Parsed::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
    let locks = parsed.locks().iter().zip(1..);
    let locks = locks.map(|(lock, number)| {
        assert_eq!(lock.parameter, format!("session.lock.{number}"));
        (lock.act, lock.keys.clone())
    });
    locks.collect()
}

#[test]
fn a_query_may_take_a_lock() {
    let take = |hold, term, turn| LockAct::Take { hold, term, turn };
    let (exclusive, shared) = (Hold::Exclusive, Hold::Shared);
    let (connection, transaction) = (Term::Connection, Term::Transaction);
    for (name, act) in [
        ("pg_advisory_lock", take(exclusive, connection, Turn::Waits)),
        (
            "pg_advisory_lock_shared",
            take(shared, connection, Turn::Waits),
        ),
        (
            "pg_try_advisory_lock",
            take(exclusive, connection, Turn::Tries),
        ),
        (
            "pg_try_advisory_lock_shared",
            take(shared, connection, Turn::Tries),
        ),
        (
            "pg_advisory_xact_lock",
            take(exclusive, transaction, Turn::Waits),
        ),
        (
            "pg_advisory_xact_lock_shared",
            take(shared, transaction, Turn::Waits),
        ),
        (
            "pg_try_advisory_xact_lock",
            take(exclusive, transaction, Turn::Tries),
        ),
        (
            "pg_try_advisory_xact_lock_shared",
            take(shared, transaction, Turn::Tries),
        ),
        ("pg_advisory_unlock", LockAct::Release(exclusive)),
        ("pg_advisory_unlock_shared", LockAct::Release(shared)),
    ] {
        assert_eq!(
            locks(&format!("SELECT pg_catalog.{name}(72707369)")),
            [(act, "SELECT CAST((72707369) AS BIGINT)".to_owned())],
            "{name}"
        );
        assert_eq!(
            locks(&format!(
                "SELECT 1 AS one, {name}( hashtext('a, b'), $1 ) AS done"
            )),
            [(
                act,
                "SELECT CAST((hashtext('a, b')) AS INTEGER), CAST(($1) AS INTEGER)".to_owned()
            )],
            "{name}"
        );
    }
    assert_eq!(
        locks("SELECT pg_advisory_unlock_all()"),
        [(LockAct::ReleaseAll, String::new())]
    );
    assert_eq!(
        locks("SELECT pg_advisory_unlock(1), pg_advisory_unlock(2)").len(),
        2
    );
}

#[test]
fn what_a_lock_comes_to_has_a_type() {
    let sql = "SELECT pg_try_advisory_lock($1, $2), pg_advisory_lock($3)";
    let shape = Parsed::of(sql).unwrap().shape(&Nothing).unwrap();
    let parameters: Vec<_> = shape.parameters.iter().collect();
    assert!(
        matches!(
            parameters.as_slice(),
            [
                (_, Type::Scalar(ValueType::Int32 { .. })),
                (_, Type::Scalar(ValueType::Int32 { .. })),
                (_, Type::Scalar(ValueType::Int64 { .. })),
            ]
        ),
        "{parameters:?}"
    );
    let columns: Vec<_> = shape.columns.iter().collect();
    let [done, taken] = columns.as_slice() else {
        panic!("{columns:?}");
    };
    assert_eq!(
        (done.name.as_str(), taken.name.as_str()),
        ("pg_try_advisory_lock", "pg_advisory_lock")
    );
    assert!(
        matches!(done.value_type, Type::Scalar(ValueType::Bool { .. })),
        "{done:?}"
    );
    assert!(
        matches!(taken.value_type, Type::Scalar(ValueType::String { .. })),
        "{taken:?}"
    );
}

#[test]
fn a_lock_is_taken_once_or_not_at_all() {
    for sql in [
        "SELECT pg_advisory_lock(id) FROM person",
        "SELECT pg_advisory_lock(1) WHERE false",
        "SELECT pg_advisory_lock(1) LIMIT 0",
        "SELECT 1 WHERE pg_try_advisory_lock(1)",
        "SELECT CASE WHEN true THEN pg_try_advisory_lock(1) END",
        "SELECT (SELECT pg_try_advisory_lock(1))",
        "SELECT pg_advisory_lock(pg_advisory_unlock(1)::int)",
        "DELETE FROM person WHERE pg_try_advisory_lock(1)",
    ] {
        let error = Parsed::of(sql).map(|_| ()).unwrap_err();
        let is_function = matches!(
            error,
            SqlError::Unsupported {
                construct: Construct::Function,
                ..
            }
        );
        assert!(is_function, "{sql}: {error}");
    }
    for sql in [
        "SELECT pg_advisory_lock()",
        "SELECT pg_advisory_lock(1, 2, 3)",
        "SELECT pg_advisory_unlock_all(1)",
    ] {
        let error = Parsed::of(sql).map(|_| ()).unwrap_err();
        assert!(matches!(error, SqlError::Syntax { .. }), "{sql}: {error}");
    }
}

#[test]
fn whoever_listens_is_notified() {
    let notify = |channel: &str, payload: &str| Session::Notify {
        channel: channel.to_owned(),
        payload: payload.to_owned(),
    };
    for (sql, expected) in [
        ("NOTIFY jobs", notify("jobs", "")),
        (
            "notify \"Jobs\", 'it''s done';",
            notify("Jobs", "it's done"),
        ),
        ("NOTIFY Jobs, ''", notify("jobs", "")),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
    for sql in [
        "NOTIFY",
        "NOTIFY jobs,",
        "NOTIFY jobs, 1",
        "NOTIFY 'jobs'",
        "LISTEN *",
    ] {
        assert!(Parsed::of(sql).is_err(), "{sql}");
    }
}

#[test]
fn what_is_kept_open_is_closed() {
    for (sql, expected) in [
        ("CLOSE ALL", Session::Close(None)),
        ("close c;", Session::Close(Some("c".to_owned()))),
        ("LISTEN jobs", Session::Listen("jobs".to_owned())),
        ("UNLISTEN *", Session::Unlisten(None)),
        ("UNLISTEN jobs", Session::Unlisten(Some("jobs".to_owned()))),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
}

#[test]
fn a_query_may_ask_for_the_numbers_that_sequences_gave_before() {
    let parsed = Parsed::of(
        "SELECT currval('s'), lastval() + 1, currval('public.t_id_seq'::regclass),
                currval(pg_get_serial_sequence('t', 'id'))",
    );
    let parsed = parsed.unwrap();
    let recalls = parsed.recalls().iter().zip(1..);
    let recalls = recalls.map(|(recall, number)| {
        assert_eq!(recall.parameter, format!("session.number.{number}"));
        recall.names.iter().map(String::as_str).collect::<Vec<_>>()
    });
    let wanted: [&[&str]; 4] = [&["s"], &[], &["public.t_id_seq"], &["t", "id"]];
    assert_eq!(recalls.collect::<Vec<_>>(), wanted);
    assert_eq!(parsed.effect(), Effect::Reads);
    let shape = parsed.shape(&Nothing).unwrap();
    assert!(shape.parameters.is_empty(), "{:?}", shape.parameters);
    for column in &shape.columns {
        let is_long = matches!(column.value_type, Type::Scalar(ValueType::Int64 { .. }));
        assert!(is_long, "{column:?}");
    }
    assert_eq!(shape.columns[0].name, "currval");
}

#[test]
fn a_statement_that_takes_numbers_does_not_ask_for_those_from_before() {
    for (sql, at) in [
        ("SELECT nextval('s'), currval('s')", 22),
        ("SELECT currval('s') + setval('s', 3)", 8),
        ("INSERT INTO t (a) VALUES (1) RETURNING currval('s')", 40),
        (
            "WITH n AS (INSERT INTO t (a) VALUES (1) RETURNING a) SELECT lastval() FROM n",
            61,
        ),
    ] {
        let Err(SqlError::Unsupported { at: found, .. }) = Parsed::of(sql) else {
            panic!("{sql} is read");
        };
        assert_eq!(found.column(), at, "{sql}");
    }
    for sql in [
        "INSERT INTO t (a) VALUES (currval('s'))",
        "UPDATE t SET a = 1 WHERE id = lastval() RETURNING a",
    ] {
        assert_eq!(Parsed::of(sql).unwrap().recalls().len(), 1, "{sql}");
    }
}

#[test]
fn a_query_that_takes_a_number_writes() {
    for (sql, effect) in [
        ("SELECT nextval('s')", Effect::Writes),
        ("SELECT pg_notify('jobs', 'done')", Effect::Writes),
        ("SELECT setval('s', 5)", Effect::Writes),
        (
            "WITH n AS (SELECT nextval('s') AS a) SELECT a FROM n",
            Effect::Writes,
        ),
        ("SELECT random()", Effect::Reads),
        (
            "CREATE TABLE t (a int DEFAULT nextval('s'))",
            Effect::Defines,
        ),
    ] {
        assert_eq!(Parsed::of(sql).unwrap().effect(), effect, "{sql}");
    }
}

#[test]
fn a_statement_is_prepared_in_sql() {
    let prepare = |name: &str, types: Option<&str>, statement: &str| Session::Prepare {
        name: name.to_owned(),
        types: types.map(str::to_owned),
        statement: statement.to_owned(),
    };
    for (sql, expected) in [
        (
            "PREPARE One AS SELECT $1 ;",
            prepare("one", None, "SELECT $1"),
        ),
        (
            "PREPARE \"One\"(int, pg_catalog.oid, varchar(3)[], \"My\") AS\n INSERT INTO t VALUES ($1)",
            prepare(
                "One",
                Some(
                    "SELECT 'int'::regtype::oid, 'pg_catalog.oid'::regtype::oid, \
                     'varchar(3)[]'::regtype::oid, '\"My\"'::regtype::oid",
                ),
                "INSERT INTO t VALUES ($1)",
            ),
        ),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
    let execute = |values: Option<&str>| Session::Execute {
        name: String::from("one"),
        values: values.map(str::to_owned),
    };
    assert_eq!(read("EXECUTE one"), execute(None));
    assert_eq!(
        read("EXECUTE one(1 + 2, 'a')"),
        execute(Some("SELECT 1 + 2, 'a'"))
    );
    for sql in [
        "PREPARE TRANSACTION 'a'",
        "PREPARE one AS",
        "PREPARE one SELECT 1",
        "PREPARE one() AS SELECT 1",
        "PREPARE one(int,) AS SELECT 1",
        "PREPARE one(varchar(3) AS SELECT 1",
        "EXECUTE one()",
        "EXECUTE one(1",
        "EXECUTE one(1) x",
    ] {
        let _error = Session::of(sql).unwrap_err();
    }
}

#[test]
fn what_a_statement_is_of_is_asked_for() {
    for sql in [
        "LOCK TABLE public.a, ONLY \"It's\" IN ACCESS SHARE MODE",
        "LOCK public.a, \"It's\" IN ACCESS SHARE MODE NOWAIT",
    ] {
        let tables = "SELECT 'public.a'::regclass, '\"It''s\"'::regclass".to_owned();
        assert_eq!(read(sql), Session::Lock { tables }, "{sql}");
    }
    let own = |kind, of: Option<&str>, owner: Option<&str>| Session::Own {
        kind,
        of: of.map(str::to_owned),
        owner: owner.map(str::to_owned),
    };
    for (sql, expected) in [
        (
            "ALTER TABLE ONLY public.a OWNER TO Me",
            own(
                Owned::Table,
                Some("SELECT 'public.a'::regclass"),
                Some("me"),
            ),
        ),
        (
            "ALTER MATERIALIZED VIEW a OWNER TO current_user",
            own(Owned::MaterializedView, Some("SELECT 'a'::regclass"), None),
        ),
        (
            "ALTER SEQUENCE a OWNER TO \"Me\"",
            own(Owned::Sequence, Some("SELECT 'a'::regclass"), Some("Me")),
        ),
        (
            "ALTER TYPE public.a OWNER TO SESSION_USER",
            own(Owned::Type, Some("SELECT 'public.a'::regtype"), None),
        ),
        (
            "ALTER SCHEMA public OWNER TO me",
            own(
                Owned::Schema,
                Some("SELECT 'public'::regnamespace"),
                Some("me"),
            ),
        ),
        (
            "ALTER DATABASE d OWNER TO me",
            own(Owned::Database, None, Some("me")),
        ),
    ] {
        assert_eq!(read(sql), expected, "{sql}");
    }
    let said = [Owned::Table, Owned::MaterializedView].map(|kind| kind.to_string());
    assert_eq!(said, ["TABLE", "MATERIALIZED VIEW"]);
    for sql in [
        "ALTER MATERIALIZED TABLE a OWNER TO me",
        "LOCK TABLE a",
        "LOCK TABLE a IN SHARE MODE",
        "LOCK TABLE a IN ACCESS EXCLUSIVE MODE",
        "LOCK TABLE a IN ACCESS SHARE MODE WAIT",
        "ALTER FUNCTION a OWNER TO me",
        "ALTER TABLE IF EXISTS a OWNER TO me",
        "ALTER TABLE a OWNER TO me, b",
    ] {
        let _error = Session::of(sql).unwrap_err();
    }
    assert_eq!(
        Session::of("ALTER TABLE a ADD COLUMN owner text").unwrap(),
        None
    );
}

#[test]
fn a_statement_is_explained() {
    use leaph_sql::{Outcome, PlanFormat};
    let (expected, actual) = (Outcome::Expected, Outcome::Actual);
    let (text, json) = (PlanFormat::Text, PlanFormat::Json);
    let one = "SELECT 1";
    for (options, statement, outcome, format) in [
        ("", one, expected, text),
        ("", "(SELECT 1) UNION (SELECT 2)", expected, text),
        ("", "((SELECT 1))", expected, text),
        ("", "(VALUES (1))", expected, text),
        ("ANALYZE", one, actual, text),
        ("ANALYZE VERBOSE", one, actual, text),
        ("VERBOSE", one, expected, text),
        ("(ANALYZE, FORMAT json)", one, actual, json),
        (
            "(FORMAT 'JSON', COSTS off, ANALYZE false)",
            one,
            expected,
            json,
        ),
        (
            "(ANALYZE 1, BUFFERS, TIMING 'on', SERIALIZE none)",
            "(SELECT 1)",
            actual,
            text,
        ),
        ("(ANALYZE on, ANALYZE 'OFF')", one, expected, text),
        (
            "(FORMAT TEXT, ANALYZE true)",
            "INSERT INTO a VALUES (1)",
            actual,
            text,
        ),
    ] {
        let whole = Session::Explain {
            outcome,
            format,
            statement: statement.to_owned(),
        };
        let read = Session::of(&format!("EXPLAIN {options} {statement};"));
        assert_eq!(read.unwrap(), Some(whole), "{options}");
    }
    for refused in [
        "",
        "ANALYZE",
        "(FOO) SELECT 1",
        "(FORMAT yaml) SELECT 1",
        "(FORMAT) SELECT 1",
        "(ANALYZE maybe) SELECT 1",
        "(ANALYZE -) SELECT 1",
        "(ANALYZE SELECT 1",
        "() SELECT 1",
    ] {
        assert!(
            Session::of(&format!("EXPLAIN {refused}")).is_err(),
            "{refused}"
        );
    }
}

#[test]
fn a_cursor_is_declared_and_goes_both_ways() {
    let query = "SELECT 1 AS a FROM only".to_owned();
    for (says, held) in [
        ("c CURSOR", Held::Within),
        ("c BINARY CURSOR", Held::Within),
        ("c NO SCROLL CURSOR WITHOUT HOLD", Held::Within),
        ("c INSENSITIVE SCROLL CURSOR WITH HOLD", Held::Beyond),
        ("\"c\" ASENSITIVE CURSOR", Held::Within),
    ] {
        let declared = Session::of(&format!("DECLARE {says} FOR {query};"));
        if says.contains("BINARY") {
            assert!(
                matches!(declared, Err(SqlError::Unsupported { .. })),
                "{says}"
            );
            continue;
        }
        let (name, query) = ("c".to_owned(), query.clone());
        let whole = Session::Declare { name, held, query };
        assert_eq!(declared.unwrap(), Some(whole), "{says}");
    }
    for (says, motion) in [
        ("c", Motion::Rows(1)),
        ("FROM c", Motion::Rows(1)),
        ("IN c", Motion::Rows(1)),
        ("NEXT FROM c", Motion::Rows(1)),
        ("PRIOR c", Motion::Rows(-1)),
        ("FIRST IN c", Motion::To(1)),
        ("LAST FROM c", Motion::To(-1)),
        ("ABSOLUTE -3 FROM c", Motion::To(-3)),
        ("RELATIVE 0 FROM c", Motion::By(0)),
        ("100 FROM c", Motion::Rows(100)),
        ("-2 c", Motion::Rows(-2)),
        ("ALL FROM c", Motion::End),
        ("FORWARD FROM c", Motion::Rows(1)),
        ("FORWARD 5 c", Motion::Rows(5)),
        ("FORWARD ALL FROM c", Motion::End),
        ("BACKWARD c", Motion::Rows(-1)),
        ("BACKWARD 5 IN c", Motion::Rows(-5)),
        ("BACKWARD ALL c", Motion::Beginning),
    ] {
        for (verb, passed) in [("FETCH", Passed::Sent), ("MOVE", Passed::Counted)] {
            let whole = Session::Fetch {
                name: "c".to_owned(),
                motion,
                passed,
            };
            assert_eq!(read(&format!("{verb} {says}")), whole, "{verb} {says}");
        }
    }
    for wrong in [
        "DECLARE c",
        "DECLARE c NO CURSOR FOR SELECT 1",
        "DECLARE c CURSOR FOR",
        "DECLARE c CURSOR WITH FOR SELECT 1",
        "FETCH",
        "FETCH ABSOLUTE FROM c",
        "FETCH 1 FROM",
        "MOVE 1.5 FROM c",
    ] {
        assert!(Session::of(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_transaction_says_when_constraints_are_checked() {
    let named = |schema: Option<&str>, name: &str| (schema.map(str::to_owned), name.to_owned());
    for (sql, named, checked) in [
        ("SET CONSTRAINTS ALL DEFERRED", None, Heeded::Commit),
        ("set constraints all immediate", None, Heeded::Each),
        (
            "SET CONSTRAINTS a, s.\"B\" DEFERRED",
            Some(vec![named(None, "a"), named(Some("s"), "B")]),
            Heeded::Commit,
        ),
    ] {
        assert_eq!(read(sql), Session::Constraints { named, checked }, "{sql}");
    }
    for sql in [
        "SET CONSTRAINTS DEFERRED",
        "SET CONSTRAINTS ALL",
        "SET CONSTRAINTS a. DEFERRED",
        "SET CONSTRAINTS ALL DEFERRED now",
    ] {
        let _error = Session::of(sql).unwrap_err();
    }
    for sql in ["SET constraints = 1", "SET constraints TO 1"] {
        assert!(matches!(read(sql), Session::Set { name, .. } if name == "constraints"));
    }
}

#[test]
fn what_is_stored_is_looked_after() {
    let of = "SELECT 'a'::regclass, 's.b'::regclass";
    let one = "SELECT 'a'::regclass";
    for (sql, kind, tables) in [
        ("ANALYZE", Tending::Analyze, None),
        ("ANALYSE VERBOSE a (x, y), s.b", Tending::Analyze, Some(of)),
        (
            "ANALYZE (VERBOSE, SKIP_LOCKED false, BUFFER_USAGE_LIMIT '1 MB') a, s.b;",
            Tending::Analyze,
            Some(of),
        ),
        ("VACUUM", Tending::Vacuum, None),
        (
            "VACUUM FULL FREEZE VERBOSE ANALYZE a, s.b",
            Tending::Vacuum,
            Some(of),
        ),
        (
            "VACUUM (FULL, INDEX_CLEANUP auto, PARALLEL 2) a, s.b (z)",
            Tending::Vacuum,
            Some(of),
        ),
        ("REINDEX DATABASE", Tending::Reindex, None),
        ("REINDEX SCHEMA CONCURRENTLY s;", Tending::Reindex, None),
        (
            "REINDEX (VERBOSE, CONCURRENTLY off) TABLE a",
            Tending::Reindex,
            Some(one),
        ),
        ("REINDEX INDEX CONCURRENTLY a", Tending::Reindex, Some(one)),
    ] {
        let tables = tables.map(str::to_owned);
        assert_eq!(read(sql), Session::Tend { kind, tables }, "{sql}");
    }
    for sql in [
        "ANALYZE FULL a",
        "VACUUM a b",
        "VACUUM ()",
        "VACUUM (FULL",
        "VACUUM (quickly) a",
        "VACUUM (PARALLEL -) a",
        "ANALYZE a ()",
        "REINDEX a",
        "REINDEX TABLE",
        "REINDEX (quickly) TABLE a",
        "REINDEX TABLE a, b",
    ] {
        let _error = Session::of(sql).unwrap_err();
    }
}
