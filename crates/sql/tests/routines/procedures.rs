//! Procedures, what is done once (`DO`), functions of values that are `OUT`, and those of several
//! statements of SQL.

use leaph_gql::ast::{Enumeration, ValueType};
use leaph_sql::schema::SchemaChange;
use leaph_sql::{
    Calls, Effect, Knowledge, Language, Lowered, OnNull, Param, Parsed, Passing, Returns, Routine,
    RoutineKind, Row, Rows, SqlError, Verb, View, Views,
};

use super::after::told;
use super::{Host, Tables, int};

const SAY: &str = "CREATE PROCEDURE say(what text) LANGUAGE plpgsql AS $$
    BEGIN INSERT INTO log VALUES (1, what); END $$";

const MOVE: &str = "CREATE PROCEDURE move(a int, n int, OUT rest int, INOUT note text)
    LANGUAGE plpgsql AS $$ BEGIN
      UPDATE t SET id = id - n WHERE id = a RETURNING id INTO rest; note := note || '!';
    END $$";

const ADD: &str = "CREATE PROCEDURE add(n int, INOUT s int) LANGUAGE plpgsql AS $$
    BEGIN s := s + n; END $$";

const TWO: &str = "CREATE PROCEDURE two(n int, OUT a int, OUT b int) LANGUAGE plpgsql AS $$
    BEGIN a := n; b := n * 2; END $$";

const PLAIN: &str = "CREATE FUNCTION plain(a int) RETURNS int LANGUAGE sql AS 'SELECT a'";

const BOTH: &str = "CREATE FUNCTION half(a int, OUT b int) LANGUAGE sql AS 'SELECT a'";

fn host() -> Host {
    Host::of(&[SAY, MOVE, ADD, TWO, PLAIN, BOTH])
}

fn calls(host: &Host, sql: &str) -> Calls {
    match host.lowered(sql) {
        Ok(Lowered::Calls(calls)) => *calls,
        other => panic!("{sql}: {other:?}"),
    }
}

/// What each step of `sql` does to what, and the columns of its answer.
fn outline(host: &Host, sql: &str) -> (Vec<String>, Vec<String>) {
    let calls = calls(host, sql);
    let stages = calls.stages().iter().map(told).map(|step| {
        let does = step.split('[').next().unwrap_or_default().trim();
        let does = does.split(" where").next().unwrap_or_default();
        if does.is_empty() { "reckon" } else { does }.to_owned()
    });
    (stages.collect(), calls.columns().to_vec())
}

/// The names of the columns of what `sql` reads, which does nothing.
fn columns(host: &Host, sql: &str) -> Vec<String> {
    match host.lowered(sql) {
        Ok(Lowered::Gql { columns, .. }) => columns,
        other => panic!("{sql}: {other:?}"),
    }
}

/// The routine that `sql` declares.
fn declared(sql: &str) -> Routine {
    Host::default().declared(sql).routine().clone()
}

/// The place of each value of `of`.
fn places(of: &Routine) -> Vec<(Passing, Option<&str>, ValueType)> {
    let places = of.places().into_iter();
    let places = places.map(|one| (one.passing, one.name, one.value_type.clone()));
    places.collect()
}

#[test]
fn a_procedure_is_declared() {
    let of = declared(MOVE);
    assert_eq!(of.kind(), RoutineKind::Procedure);
    assert_eq!(of.language(), Language::Plpgsql);
    let text = of.params()[2].value_type().clone();
    let named = |name: &str, value_type| Param::new(Some(name.to_owned()), value_type);
    assert_eq!(
        of.params(),
        [
            named("a", int()),
            named("n", int()),
            named("note", text.clone())
        ]
    );
    let gives = vec![
        ("rest".to_owned(), int()),
        ("note".to_owned(), text.clone()),
    ];
    assert_eq!(
        *of.returns(),
        Returns::new(Row::Columns(gives), Rows::First)
    );
    assert_eq!(
        of.ways(),
        [Passing::In, Passing::In, Passing::Out, Passing::InOut]
    );
    assert_eq!(
        places(&of),
        [
            (Passing::In, Some("a"), int()),
            (Passing::In, Some("n"), int()),
            (Passing::Out, Some("rest"), int()),
            (Passing::InOut, Some("note"), text.clone()),
        ]
    );
    // One that gives nothing says nothing of how its values are passed.
    let of = declared(SAY);
    assert_eq!(*of.returns(), Returns::new(Row::Void, Rows::First));
    assert_eq!(of.ways(), []);
    assert_eq!(places(&of), [(Passing::In, Some("what"), text)]);
}

#[test]
fn what_is_given_back_may_have_no_name() {
    let of = declared("CREATE FUNCTION f(OUT int) LANGUAGE sql AS 'SELECT 1'");
    assert_eq!(*of.returns(), Returns::from(int()));
    assert_eq!(of.kind(), RoutineKind::Function);
    let of = declared("CREATE FUNCTION f(INOUT a int, OUT int) LANGUAGE sql AS 'SELECT a, 1'");
    let gives = vec![("a".to_owned(), int()), ("column2".to_owned(), int())];
    assert_eq!(
        *of.returns(),
        Returns::new(Row::Columns(gives), Rows::First)
    );
    assert_eq!(
        places(&of),
        [
            (Passing::InOut, Some("a"), int()),
            (Passing::Out, None, int())
        ]
    );
}

#[test]
fn a_call_does_what_the_procedure_does() {
    let host = host();
    for sql in [
        "CALL say('a')",
        "call say(what => 'a');",
        "CALL public.say('a')",
    ] {
        let (stages, columns) = outline(&host, sql);
        assert_eq!(stages, ["add log", "reckon"], "{sql}");
        assert!(columns.is_empty(), "{sql}");
    }
    // What is in the place of a value that is `OUT` is not asked for.
    for sql in [
        "CALL move(1, 2, NULL, 'x')",
        "CALL move(1, 2, 1 / 0, 'x')",
        "CALL move(1, 2, note => 'x', rest => NULL)",
    ] {
        let (stages, columns) = outline(&host, sql);
        assert_eq!(stages[0], "change", "{sql}");
        assert_eq!(columns, ["rest", "note"], "{sql}");
        let all: Vec<_> = calls(&host, sql).stages().iter().map(told).collect();
        assert!(!all.concat().contains("/ 0"), "{all:?}");
    }
    assert_eq!(columns(&host, "CALL add(1, 2)"), ["s"]);
    assert_eq!(columns(&host, "CALL two(1, NULL, NULL)"), ["a", "b"]);
}

#[test]
fn a_procedure_is_no_function() {
    let host = host();
    for (sql, why) in [
        ("SELECT say('a')", "say(unknown) is a procedure"),
        (
            "SELECT * FROM add(1, 2)",
            "add(integer, integer) is a procedure",
        ),
        // A query never says what has the values that are `OUT`, and a `CALL` always does.
        ("SELECT two(1)", "two(integer) is a procedure"),
        (
            "SELECT two(1, NULL, NULL)",
            "function two(integer, unknown, unknown) does not exist",
        ),
        ("CALL plain(1)", "plain(integer) is not a procedure"),
        ("CALL half(1)", "procedure half(integer) does not exist"),
        (
            "CALL half(1, NULL)",
            "half(integer, unknown) is not a procedure",
        ),
        ("CALL abs(1)", "procedure abs(integer) does not exist"),
        ("CALL nope()", "procedure nope() does not exist"),
        ("CALL s.nope()", "procedure s.nope() does not exist"),
        // A value that is `OUT` has a place of its own.
        ("CALL two(1)", "procedure two(integer) does not exist"),
        (
            "CALL add(1, (SELECT 1))",
            "cannot use subquery in CALL argument",
        ),
        ("CALL add", "syntax error at end of input"),
        ("CALL add(1, 2) + 1", "syntax error at or near \"+\""),
        (
            "EXPLAIN CALL add(1, 2)",
            "this statement is not supported yet (at line 1, column 1)",
        ),
    ] {
        assert_eq!(host.refused(sql), why, "{sql}");
    }
}

#[test]
fn what_no_procedure_can_be_is_refused() {
    let host = host();
    for (sql, why) in [
        (
            "p() RETURNS int LANGUAGE plpgsql AS 'BEGIN END'",
            "invalid attribute in procedure definition",
        ),
        (
            "p() STRICT LANGUAGE sql AS ''",
            "invalid attribute in procedure definition",
        ),
        (
            "p() LANGUAGE sql IMMUTABLE AS ''",
            "invalid attribute in procedure definition",
        ),
        (
            "p() LANGUAGE plpgsql AS 'BEGIN RETURN 1; END'",
            "RETURN cannot have a parameter in a procedure",
        ),
        (
            "p(OUT a int) LANGUAGE plpgsql AS 'BEGIN RETURN 1; END'",
            "RETURN cannot have a parameter in function with OUT parameters",
        ),
        (
            "p(OUT a int, OUT b int) LANGUAGE plpgsql AS 'BEGIN RETURN 1; END'",
            "RETURN cannot have a parameter in function with OUT parameters",
        ),
        (
            "p(INOUT a int) LANGUAGE sql AS 'DELETE FROM log'",
            "return type mismatch in function declared to return record",
        ),
        (
            "p(OUT a int) LANGUAGE sql AS 'SELECT 1, 2'",
            "return type mismatch in function declared to return record",
        ),
        (
            "p(OUT int) LANGUAGE sql AS 'SELECT 1, 2'",
            "return type mismatch in function declared to return record",
        ),
        (
            "p(OUT a int) LANGUAGE sql AS 'DELETE FROM log; SELECT 1, 2'",
            "return type mismatch in function declared to return record",
        ),
        (
            "p() LANGUAGE plpgsql AS 'BEGIN COMMIT; END'",
            "this statement is not supported yet (at line 1, column 49)",
        ),
        // What `s` stands for where it returns is not what the procedure gives.
        (
            "p(INOUT s int) LANGUAGE plpgsql AS 'BEGIN DECLARE s int; BEGIN RETURN; END; END'",
            "this function is not supported yet (at line 1, column 81)",
        ),
        (
            "p(OUT a int, OUT a int) LANGUAGE sql AS 'SELECT 1, 1'",
            "parameter name \"a\" used more than once",
        ),
        (
            "p() LANGUAGE plpgsql AS 'BEGIN CALL add(1, 2); END'",
            "procedure parameter \"s\" is an output parameter but corresponding argument is not \
             writable",
        ),
        (
            "p(a int) LANGUAGE plpgsql AS 'BEGIN CALL add(1, (a + 1)); END'",
            "procedure parameter \"s\" is an output parameter but corresponding argument is not \
             writable",
        ),
        (
            "p() LANGUAGE plpgsql AS 'DECLARE c CONSTANT int := 1; BEGIN CALL add(1, c); END'",
            "variable \"c\" is declared CONSTANT",
        ),
        (
            "p() LANGUAGE plpgsql AS 'BEGIN CALL nope(1); END'",
            "procedure nope(integer) does not exist",
        ),
    ] {
        assert_eq!(
            host.refused(&format!("CREATE PROCEDURE {sql}")),
            why,
            "{sql}"
        );
    }
    for (sql, why) in [
        (
            "f(a int, OUT b int) RETURNS text LANGUAGE sql AS 'SELECT 1'",
            "function result type must be integer because of OUT parameters",
        ),
        (
            "f(a int, OUT b int) RETURNS int LANGUAGE plpgsql AS 'BEGIN RETURN 3; END'",
            "RETURN cannot have a parameter in function with OUT parameters",
        ),
        (
            "f(a int) RETURNS TABLE (a int) LANGUAGE sql AS 'SELECT 1'",
            "parameter name \"a\" used more than once",
        ),
    ] {
        assert_eq!(
            host.refused(&format!("CREATE FUNCTION {sql}")),
            why,
            "{sql}"
        );
    }
}

#[test]
fn a_procedure_calls_another() {
    let mut host = host();
    for sql in [
        "CREATE PROCEDURE variables(a int) LANGUAGE plpgsql AS $$ DECLARE l int; t text := 'z';
         BEGIN CALL move(1, a, l, t); INSERT INTO log VALUES (l, t); END $$",
        "CREATE PROCEDURE fields(a int) LANGUAGE plpgsql AS $$ DECLARE r record; x int;
         BEGIN SELECT id, name INTO r FROM t; CALL two(a, r.id, x);
         INSERT INTO log VALUES (r.id + x, r.name); END $$",
        "CREATE PROCEDURE early(a int) LANGUAGE plpgsql AS $$
         BEGIN IF a > 1 THEN CALL say('b'); RETURN; END IF; CALL add(1, a); CALL say(a::text);
         END $$",
    ] {
        let routine = host.declared(sql).routine().clone();
        host.routines.push(routine);
    }
    let (stages, _) = outline(&host, "CALL variables(5)");
    let acts = stages.iter().filter(|one| *one != "reckon");
    assert_eq!(acts.collect::<Vec<_>>(), ["change", "look", "add log"]);
    let (stages, _) = outline(&host, "CALL fields(5)");
    let acts = stages.iter().filter(|one| *one != "reckon");
    assert_eq!(acts.collect::<Vec<_>>(), ["look", "add log"]);
    let (stages, _) = outline(&host, "CALL early(5)");
    let acts = stages.iter().filter(|one| *one != "reckon");
    assert_eq!(acts.collect::<Vec<_>>(), ["add log", "add log"]);
}

#[test]
fn a_call_leaves_whether_something_was_found() {
    let mut host = host();
    let sql = "CREATE FUNCTION f() RETURNS bool LANGUAGE plpgsql AS $$ DECLARE x int := 1;
        BEGIN CALL add(1, x); RETURN FOUND; END $$";
    let routine = host.declared(sql).routine().clone();
    host.routines.push(routine);
    // What it is at first.
    assert!(host.gql("SELECT f()").contains("CAST(FALSE AS BOOL)"));
}

#[test]
fn a_block_is_done_once() {
    let host = host();
    let read = |body: &str| format!("DO $do$ {body} $do$");
    for (body, stages) in [
        (
            "DECLARE x int := 1; BEGIN FOR i IN 1..3 LOOP x := x * 2; END LOOP;
             INSERT INTO log VALUES (x, 'do'); END",
            &["reckon", "add log", "reckon"][..],
        ),
        (
            "DECLARE a int; BEGIN CALL say('a'); END",
            &["reckon", "add log", "reckon", "reckon"],
        ),
    ] {
        let (done, columns) = outline(&host, &read(body));
        assert_eq!(done, stages, "{body}");
        assert!(columns.is_empty(), "{body}");
    }
    assert!(columns(&host, &read("BEGIN RETURN; END")).is_empty());
    for (sql, why) in [
        (
            "DO 'BEGIN RETURN 1; END'",
            "RETURN cannot have a parameter in function returning void",
        ),
        (
            "DO LANGUAGE plpython3u 'pass'",
            "this clause is not supported yet (at line 1, column 13)",
        ),
        ("DO 5", "syntax error at or near \"5\""),
        (
            "DO 'DECLARE a int; BEGIN CREATE TABLE q (b int); END'",
            "this statement is not supported yet (at line 1, column 26)",
        ),
    ] {
        assert_eq!(host.refused(sql), why, "{sql}");
    }
}

#[test]
fn a_function_gives_what_is_out() {
    let host = Host::of(&[
        "CREATE FUNCTION one(a int, OUT b int) LANGUAGE plpgsql AS 'BEGIN b := a + 1; END'",
        "CREATE FUNCTION same(INOUT a int) LANGUAGE plpgsql AS 'BEGIN a := a + 1; END'",
        "CREATE FUNCTION two(a int, OUT b int, OUT c int) LANGUAGE plpgsql
         AS 'BEGIN b := a; IF a > 1 THEN RETURN; END IF; c := 2; END'",
        "CREATE FUNCTION each(n int, OUT i int, OUT sq int) RETURNS SETOF record LANGUAGE plpgsql
         AS 'BEGIN FOR k IN 1..n LOOP i := k; sq := k * k; RETURN NEXT; END LOOP; END'",
        "CREATE FUNCTION query(OUT a int, OUT b int) LANGUAGE sql AS 'SELECT 1, 2'",
    ]);
    let hidden = "CREATE FUNCTION f(OUT i int, OUT n int) RETURNS SETOF record LANGUAGE plpgsql
        AS 'BEGIN FOR i IN 1..2 LOOP RETURN NEXT; END LOOP; END'";
    let why = "this function is not supported yet (at line 2, column 49)";
    assert_eq!(host.refused(hidden), why);
    // One value is that, and its name is that of a column of the function that is read as a table.
    assert_eq!(columns(&host, "SELECT one(1)"), ["one"]);
    assert_eq!(columns(&host, "SELECT * FROM one(1)"), ["b"]);
    assert_eq!(columns(&host, "SELECT * FROM same(1)"), ["a"]);
    assert_eq!(columns(&host, "SELECT * FROM two(1)"), ["b", "c"]);
    assert_eq!(columns(&host, "SELECT * FROM each(3)"), ["i", "sq"]);
    assert_eq!(columns(&host, "SELECT b FROM query()"), ["b"]);
    assert_eq!(
        host.value("same(1)"),
        "CAST(LET __f0_s2 = CAST(CAST(1 AS INT32) + 1 AS INT32) IN __f0_s2 END AS INT32)"
    );
}

#[test]
fn statements_are_done_one_after_another() {
    let mut host = host();
    for (name, rest, stages, gives) in [
        (
            "a",
            "RETURNS int LANGUAGE sql AS $$ INSERT INTO log VALUES (1, 'x'); SELECT 2; $$",
            &["add log", "reckon"][..],
            &["a"][..],
        ),
        (
            "b",
            "RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; UPDATE log SET id = 1 RETURNING id;
             END",
            &["reckon", "change", "reckon"],
            &["b"],
        ),
        (
            "c",
            "RETURNS void LANGUAGE sql AS 'DELETE FROM log; SELECT 1'",
            &["change", "reckon"],
            &["c"],
        ),
        (
            "d",
            "RETURNS SETOF int LANGUAGE sql AS 'DELETE FROM log; SELECT id FROM t'",
            &["change", "look", "reckon"],
            &["d"],
        ),
        (
            "e",
            "RETURNS TABLE (x int, y text) LANGUAGE sql AS 'DELETE FROM log; SELECT id, name FROM t'",
            &["change", "look", "reckon"],
            &["x", "y"],
        ),
    ] {
        let routine = host.declared(&format!("CREATE FUNCTION {name}() {rest}"));
        host.routines.push(routine.routine().clone());
        let (done, columns) = outline(&host, &format!("SELECT * FROM {name}()"));
        assert_eq!(done, stages, "{rest}");
        assert_eq!(columns, gives, "{rest}");
    }
    let mut procedure = |sql: &str| {
        let routine = host.declared(&format!("CREATE PROCEDURE {sql}"));
        host.routines.push(routine.routine().clone());
    };
    procedure("none() LANGUAGE sql AS ''");
    procedure("counted(OUT n int) LANGUAGE sql AS 'SELECT count(*)'");
    procedure("times(a int, OUT n int) LANGUAGE sql AS 'SELECT id + $1 FROM log'");
    procedure("twice() LANGUAGE sql AS $$ CALL say('a'); CALL say('b') $$");
    procedure(
        "pair(OUT a int, OUT b text) LANGUAGE sql AS 'INSERT INTO log VALUES (1) RETURNING *'",
    );
    assert!(columns(&host, "CALL none()").is_empty());
    assert_eq!(columns(&host, "CALL counted(NULL)"), ["n"]);
    assert_eq!(columns(&host, "CALL times(1, NULL)"), ["n"]);
    let (stages, _) = outline(&host, "CALL twice()");
    assert_eq!(stages.iter().filter(|stage| *stage == "add log").count(), 2);
    let (stages, columns) = outline(&host, "CALL pair(NULL, NULL)");
    assert_eq!(stages, ["reckon", "add log", "reckon", "reckon"]);
    assert_eq!(columns, ["a", "b"]);
}

#[test]
fn statements_that_give_something_else_are_refused() {
    let host = host();
    for (rest, why) in [
        (
            "RETURNS int LANGUAGE sql AS 'INSERT INTO log VALUES (1)'",
            "return type mismatch in function declared to return integer",
        ),
        (
            "RETURNS int LANGUAGE sql AS 'DELETE FROM log; SELECT 1, 2'",
            "return type mismatch in function declared to return integer",
        ),
        (
            "RETURNS SETOF int LANGUAGE sql AS 'DELETE FROM log RETURNING id'",
            "this function is not supported yet (at line 1, column 56)",
        ),
        (
            "RETURNS int LANGUAGE sql AS 'CREATE TABLE q (a int); SELECT 1'",
            "this function is not supported yet (at line 1, column 50)",
        ),
        (
            "RETURNS int LANGUAGE sql AS 'SELEC 1; SELECT 1'",
            "syntax error at or near \"SELEC\"",
        ),
        (
            "RETURNS void LANGUAGE sql AS 'CALL two(1, NULL, NULL)'",
            "this function is not supported yet (at line 1, column 51)",
        ),
        (
            "RETURNS void LANGUAGE sql AS 'CALL nope()'",
            "procedure nope() does not exist",
        ),
        (
            "RETURNS void LANGUAGE sql AS 'CALL plain(1)'",
            "plain(integer) is not a procedure",
        ),
        (
            "RETURNS int LANGUAGE sql AS 'DELETE FROM log SELECT 1; SELECT 1'",
            "syntax error at or near \"SELECT\"",
        ),
    ] {
        let sql = format!("CREATE FUNCTION f() {rest}");
        assert_eq!(host.refused(&sql), why, "{sql}");
    }
}

#[test]
fn a_routine_is_dropped_and_commented_by_its_kind() {
    let host = Host::default();
    for (word, kind, verb) in [
        ("FUNCTION", Some(RoutineKind::Function), Verb::DropFunction),
        (
            "PROCEDURE",
            Some(RoutineKind::Procedure),
            Verb::DropProcedure,
        ),
        ("ROUTINE", None, Verb::DropRoutine),
    ] {
        let sql = format!("DROP {word} f(a int, OUT b int), g");
        let Ok(Lowered::Schema(SchemaChange::DropFunction(drop))) = host.lowered(&sql) else {
            panic!("{sql}");
        };
        assert_eq!(drop.kind(), kind, "{sql}");
        let all: Vec<_> = drop
            .functions()
            .iter()
            .map(|one| (one.kind(), one.name(), one.takes().map(<[_]>::len)))
            .collect();
        assert_eq!(all, [(kind, "f", Some(1)), (kind, "g", None)], "{sql}");
        assert_eq!(Parsed::of(&sql).expect("read").verb(), verb, "{sql}");
        let sql = format!("COMMENT ON {word} f() IS 'x'");
        assert!(host.lowered(&sql).is_ok(), "{sql}");
    }
}

/// A host that knows of nothing yet.
struct Blind;

impl Views for Blind {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, _: &str) -> Option<Enumeration> {
        None
    }

    fn knowledge(&self) -> Knowledge {
        Knowledge::Nothing
    }
}

#[test]
fn a_statement_says_what_it_is_before_anything_is_known() {
    let called = |sql: &str| -> Result<(Verb, Effect, Vec<String>), SqlError> {
        let parsed = Parsed::with_views(sql, &Blind)?;
        let routines = parsed.mentions().routines().map(str::to_owned).collect();
        Ok((parsed.verb(), parsed.effect(), routines))
    };
    let names = |all: &[&str]| all.iter().map(|one| (*one).to_owned()).collect::<Vec<_>>();
    for (sql, verb, routines) in [
        ("CALL f(1)", Verb::Call, names(&["f"])),
        (
            "DO 'DECLARE a int; BEGIN CALL f(a, a.b); PERFORM g(); END'",
            Verb::Do,
            names(&["f", "g"]),
        ),
        (
            "CREATE PROCEDURE p() LANGUAGE plpgsql AS 'BEGIN CALL f(1); END'",
            Verb::CreateProcedure,
            names(&["f"]),
        ),
    ] {
        let (is, _, mentioned) = called(sql).unwrap_or_else(|why| panic!("{sql}: {why}"));
        assert_eq!(is, verb, "{sql}");
        for routine in routines {
            assert!(mentioned.contains(&routine), "{sql}: {mentioned:?}");
        }
    }
    let (_, effect, _) = called("DO 'DECLARE a int; BEGIN DELETE FROM t; END'").expect("read");
    assert_eq!(effect, Effect::Writes);
    for (verb, name) in [
        (Verb::Call, "CALL"),
        (Verb::Do, "DO"),
        (Verb::CreateProcedure, "CREATE PROCEDURE"),
        (Verb::DropProcedure, "DROP PROCEDURE"),
        (Verb::DropRoutine, "DROP ROUTINE"),
    ] {
        assert_eq!(verb.to_string(), name);
        assert_eq!(verb.is_query(), matches!(name, "CALL" | "DO"), "{name}");
    }
}

#[test]
fn whether_rows_are_given_is_known() {
    let host = host();
    for (sql, gives) in [
        ("CALL say('a')", false),
        ("CALL add(1, 2)", true),
        ("DO 'DECLARE a int; BEGIN END'", false),
    ] {
        let parsed = Parsed::with_views(sql, &host).expect("read");
        assert_eq!(parsed.returns(), gives, "{sql}");
        let _lowered = parsed.lower(&Tables).expect("lowered");
    }
    let kinds = [RoutineKind::Function, RoutineKind::Procedure];
    assert_eq!(
        kinds.map(|kind| kind.to_string()),
        ["function", "procedure"]
    );
    let called = Routine::new(
        "p".to_owned(),
        Vec::new(),
        Returns::new(Row::Void, Rows::First),
        OnNull::Called,
        String::new(),
    );
    assert_eq!(called.kind(), RoutineKind::Function);
    assert_eq!(
        called.of_kind(RoutineKind::Procedure).kind(),
        RoutineKind::Procedure
    );
}
