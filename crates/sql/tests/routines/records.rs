//! Records, what is asked for with `INTO`, and what has to be true.

use leaph_gql::ast::Enumeration;
use leaph_sql::{Knowledge, Parsed, View, Views};

use super::{Host, TWICE};

/// `f(a int)`, which does what `body` says and returns an `int`.
fn of(body: &str) -> String {
    format!("CREATE FUNCTION f(a int) RETURNS int LANGUAGE plpgsql AS $${body}$$")
}

/// What `SELECT f(id) FROM t` is where `f` does what `body` says.
fn asked(body: &str) -> String {
    Host::of(&[TWICE, &of(body)]).gql("SELECT f(id) FROM t")
}

/// What is wrong with `f` where it does what `body` says.
fn refused(body: &str) -> String {
    Host::of(&[TWICE]).refused(&of(body))
}

#[test]
fn a_record_is_the_first_row_of_a_query() {
    for body in [
        "DECLARE r record; BEGIN SELECT id, name INTO r FROM t WHERE id = a; RETURN r.id; END",
        "DECLARE r record; BEGIN SELECT * INTO r FROM t WHERE id = a; RETURN r.id; END",
        "DECLARE r t; BEGIN SELECT * FROM t WHERE id = a INTO r; RETURN r.id; END",
        "DECLARE r t; x int; BEGIN SELECT * INTO r FROM t WHERE id = a; x := r.id; RETURN x; END",
    ] {
        let told = asked(body);
        assert!(
            told.contains(
                "WHERE __t1_t.id = t.id RETURN __t1_t.id AS __q1_0, __t1_t.name AS __q1_1 LIMIT 1"
            ),
            "{body}: {told}"
        );
        assert!(told.contains(".c0 AS INT32) AS f"), "{body}: {told}");
    }
}

#[test]
fn a_query_that_is_strict_has_one_row() {
    let told = asked("DECLARE x int; BEGIN SELECT id INTO STRICT x FROM t; RETURN x; END");
    for said in [
        "LIMIT 2",
        "__q0_s4 = 0 THEN",
        "'P0002', 'query returned no rows', NULL, NULL",
        "__q0_s4 > 1 THEN",
        "'P0003', 'query returned more than one row', NULL, 'Make sure the query returns a \
         single row, or use LIMIT 1.'",
    ] {
        assert!(told.contains(said), "{said}: {told}");
    }
    // No more are asked for than the query says.
    let told = asked("DECLARE x int; BEGIN SELECT id INTO STRICT x FROM t LIMIT 1; RETURN x; END");
    assert!(
        told.contains("LIMIT 1") && !told.contains("LIMIT 2"),
        "{told}"
    );
}

#[test]
fn what_is_asserted_is_true_or_nothing_goes_on() {
    let told = asked("BEGIN ASSERT a > 0; ASSERT a > 1, 'no ' || a; RETURN a; END");
    for said in [
        // Neither is what nobody knows.
        "CASE WHEN t.id > 0 THEN FALSE ELSE TRUE END",
        "raise_exception('P0004', 'assertion failed', NULL, NULL)",
        "raise_exception('P0004', COALESCE(CAST('no ' || CAST(t.id AS STRING) AS STRING), \
         'assertion failed'), NULL, NULL)",
    ] {
        assert!(told.contains(said), "{said}: {told}");
    }
}

#[test]
fn what_is_performed_says_whether_it_found_a_row() {
    let told = asked(
        "BEGIN PERFORM id FROM t WHERE id > a; IF FOUND THEN RETURN 1; END IF; RETURN a; END",
    );
    assert!(told.contains("OPTIONAL CALL { MATCH (__t1_t:t)"), "{told}");
    assert!(told.contains("__q1_1 IS NOT NULL"), "{told}");
}

#[test]
fn what_is_performed_is_done_for_every_row() {
    for (body, first) in [
        ("PERFORM twice(id) FROM t", false),
        ("PERFORM 1 / id FROM t LIMIT 5", false),
        ("PERFORM id, 'x' FROM t", true),
        ("PERFORM * FROM t", true),
        ("PERFORM 1 FROM t LIMIT 5", true),
    ] {
        let told = asked(&format!(
            "BEGIN {body}; IF FOUND THEN RETURN 1; END IF; RETURN 2; END"
        ));
        assert_eq!(told.contains("LIMIT 1 }"), first, "{body}: {told}");
    }
}

#[test]
fn what_reads_no_table_is_computed_in_place() {
    for (body, told) in [
        ("SELECT a + 1 INTO x; RETURN x;", "t.id + 1"),
        ("SELECT a + 1, a + 2 INTO x, y; RETURN x * y;", "t.id + 2"),
        ("PERFORM a / 0; RETURN a;", "int8div(t.id, 0)"),
        (
            "SELECT a + 1 INTO x WHERE a > 5; RETURN x;",
            "CASE WHEN __f0_s",
        ),
    ] {
        let gql = asked(&format!("DECLARE x int; y int; BEGIN {body} END"));
        assert!(!gql.contains("CALL"), "{body}: {gql}");
        assert!(gql.contains(told), "{body}: {gql}");
    }
    // What is made of several rows asks for them.
    for body in ["SELECT count(*) INTO a", "PERFORM generate_series(1, a)"] {
        let gql = asked(&format!("BEGIN {body}; RETURN a; END"));
        assert!(gql.contains("CALL"), "{body}: {gql}");
    }
}

/// One that says nothing of what there is.
struct Silent;

impl Views for Silent {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        Some(Enumeration::new(name.to_owned(), Vec::new()))
    }

    fn knowledge(&self) -> Knowledge {
        Knowledge::Nothing
    }
}

#[test]
fn any_table_may_be_there_where_nothing_is_told() {
    for body in [
        "DECLARE x made.id%TYPE; BEGIN RETURN x; END",
        "DECLARE x made%ROWTYPE; BEGIN x.one := 1; RETURN x.one; END",
        "DECLARE x made; BEGIN SELECT * INTO x FROM other; x.one := x.two; RETURN x.one; END",
    ] {
        let parsed = Parsed::with_views(&of(body), &Silent);
        let parsed = parsed.unwrap_or_else(|why| panic!("{body}: {why}"));
        let types: Vec<_> = parsed.mentions().types().collect();
        assert_eq!(types, ["made"], "{body}");
        assert!(
            parsed.mentions().tables().all(|name| name == "other"),
            "{body}"
        );
    }
    for (returns, body) in [
        ("made", "DECLARE x made; BEGIN RETURN x; END"),
        ("SETOF made", "DECLARE x made; BEGIN RETURN NEXT x; END"),
    ] {
        let text = format!("CREATE FUNCTION f() RETURNS {returns} LANGUAGE plpgsql AS $${body}$$");
        let parsed = Parsed::with_views(&text, &Silent);
        assert!(parsed.is_ok(), "{body}: {:?}", parsed.err());
    }
}

#[test]
fn a_type_is_said_by_what_has_it() {
    for body in [
        "DECLARE x t.id%TYPE := a; BEGIN RETURN x; END",
        "DECLARE x public.t.id%TYPE := a; BEGIN RETURN x; END",
        "DECLARE x a%TYPE := a; y x%TYPE := x; BEGIN RETURN y; END",
        "DECLARE r t; x r.id%TYPE; BEGIN x := a; RETURN x; END",
        "DECLARE r t%ROWTYPE; BEGIN r.id := a; RETURN r.id; END",
        "DECLARE r public.t%ROWTYPE; BEGIN r.id := a; RETURN r.id; END",
        "DECLARE r t; BEGIN r.id := a; RETURN r.id; END",
    ] {
        assert_eq!(
            asked(body),
            "MATCH (t:t) RETURN CAST(t.id AS INT32) AS f",
            "{body}"
        );
    }
    let host = Host::of(&[
        "CREATE FUNCTION g(a t.id%TYPE) RETURNS t.name%TYPE LANGUAGE sql AS 'SELECT ''x'''",
    ]);
    assert_eq!(host.value("g(id)"), "CAST('x' AS STRING)");
}

#[test]
fn a_record_goes_on_from_turn_to_turn() {
    let told = asked(
        "DECLARE r t; BEGIN WHILE a < 5 LOOP r.id := a; a := a + 1; END LOOP; RETURN r.id; END",
    );
    assert!(told.contains("_v1: CAST(NULL AS INT32)"), "{told}");
    // What only a turn reads goes no further.
    let turn = "DECLARE r record; BEGIN FOR r IN SELECT id FROM t LOOP a := a + r.id; END LOOP; \
                RETURN a; END";
    assert!(!asked(turn).contains(": NULL}"), "{}", asked(turn));
    for body in [
        "DECLARE r record; BEGIN WHILE a < 5 LOOP SELECT id INTO r FROM t WHERE id = a; \
         a := a + 1; END LOOP; RETURN r.id; END",
        // It is read before it is given another, and has other columns then.
        "DECLARE r record; BEGIN SELECT 1 AS id INTO r; WHILE a < 5 LOOP a := a + r.id; \
         SELECT id, name INTO r FROM t WHERE id = a; END LOOP; RETURN r.id; END",
        "DECLARE r record; BEGIN WHILE a < 5 LOOP LOOP SELECT id INTO r FROM t WHERE id = a; \
         EXIT; END LOOP; a := a + r.id; END LOOP; RETURN r.id; END",
    ] {
        let host = Host::of(&[&of(body)]);
        let told = format!("{:?}", host.lowered("SELECT f(id) FROM t"));
        assert!(told.contains("Fixpoint"), "{body}: {told}");
    }
}

#[test]
fn what_no_record_has_is_refused() {
    for (body, why) in [
        (
            "DECLARE r t; BEGIN r.x := 1; RETURN 1; END",
            "record \"r\" has no field \"x\"",
        ),
        (
            "DECLARE r t; BEGIN RETURN r.x; END",
            "record \"r\" has no field \"x\"",
        ),
        (
            "DECLARE r record; x int; BEGIN SELECT 1 AS y INTO r; x := r.x; RETURN 1; END",
            "record \"r\" has no field \"x\"",
        ),
        (
            "DECLARE r nope%ROWTYPE; BEGIN RETURN 1; END",
            "relation \"nope\" does not exist",
        ),
        (
            "DECLARE r nope; BEGIN RETURN 1; END",
            "type \"nope\" does not exist",
        ),
        (
            "DECLARE r nope.id%TYPE; BEGIN RETURN 1; END",
            "relation \"nope\" does not exist",
        ),
        (
            "DECLARE r s.nope.id%TYPE; BEGIN RETURN 1; END",
            "relation \"s.nope\" does not exist",
        ),
        (
            "DECLARE r t.nope%TYPE; BEGIN RETURN 1; END",
            "column \"nope\" of relation \"t\" does not exist",
        ),
        (
            "DECLARE r nope%TYPE; BEGIN RETURN 1; END",
            "variable \"nope\" does not exist",
        ),
    ] {
        assert_eq!(refused(body), why, "{body}");
    }
    for body in [
        "DECLARE r t; BEGIN r := NULL; RETURN 1; END",
        "DECLARE r t := NULL; BEGIN RETURN 1; END",
        "DECLARE r record := NULL; BEGIN RETURN 1; END",
        "DECLARE r t; BEGIN DECLARE r t; BEGIN NULL; END; RETURN 1; END",
    ] {
        let why = refused(body);
        assert!(why.contains("not supported yet"), "{body}: {why}");
    }
}

/// A function that gives rows has its columns be called as those of the tables are that it reads.
#[test]
fn a_field_is_no_variable_of_its_name() {
    let told = asked(
        "DECLARE id int := 7; r record; BEGIN FOR r IN SELECT id, name FROM t LOOP \
         id := id + r.id; END LOOP; RETURN id; END",
    );
    assert!(told.contains("_v0 + __q0_s9_s0.c0"), "{told}");
    let given = "CREATE FUNCTION g() RETURNS TABLE (id int, name text) LANGUAGE plpgsql AS $$ \
                 DECLARE r record; BEGIN FOR r IN SELECT * FROM t LOOP id := r.id; \
                 name := r.name; RETURN NEXT; END LOOP; END $$";
    let _told = Host::of(&[given]).gql("SELECT * FROM g()");
    let told =
        refused("DECLARE r record; BEGIN SELECT name INTO r FROM t; RETURN length(name); END");
    assert_eq!(told, "column \"name\" does not exist");
}
