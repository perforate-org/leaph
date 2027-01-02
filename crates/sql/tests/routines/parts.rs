//! What gives a value to an entry of an array, to a field of a document or to a column of a row
//! of any columns.

use super::Host;

fn of(body: &str) -> String {
    format!("CREATE FUNCTION f(a int) RETURNS text LANGUAGE plpgsql AS $$ {body} $$")
}

fn called(body: &str) -> String {
    Host::of(&[&of(body)]).value("f(id)")
}

#[test]
fn a_part_makes_another_of_the_whole() {
    for (body, made) in [
        (
            "DECLARE b int[]; BEGIN b[a] := 2.6; RETURN b::text; END",
            "= array_assigned(CAST(NULL AS LIST<INT32>), CAST(t.id AS INT32), \
             CAST(numeric_nearest(2.6) AS INT32)) IN",
        ),
        (
            "DECLARE b int[]; BEGIN b[1:2] := '{1,2}'; RETURN b::text; END",
            "= array_range_assigned(CAST(NULL AS LIST<INT32>), CAST(1 AS INT32), \
             CAST(2 AS INT32), CAST('{1,2}' AS LIST<INT32>)) IN",
        ),
        // An entry has no more letters than its type has.
        (
            "DECLARE b varchar(2)[]; BEGIN b[1] := a; RETURN b[1]; END",
            "raise_exception('22001', 'value too long for type character varying(2)', NULL, NULL)",
        ),
        // What is no document is one by its text.
        (
            "DECLARE j jsonb; BEGIN j[a]['q'] := 5; RETURN j::text; END",
            "= jsonb_assigned(CAST(NULL AS JSON), CAST(text_written(5) AS JSON), \
             CAST(t.id AS STRING), CAST('q' AS STRING)) IN",
        ),
        (
            "DECLARE b int[]; BEGIN IF a > 1 THEN b[1] := a; END IF; RETURN b::text; END",
            "CASE WHEN __f0_s3 THEN array_assigned(CAST(NULL AS LIST<INT32>), CAST(1 AS INT32), \
             CAST(t.id AS INT32)) ELSE CAST(NULL AS LIST<INT32>) END",
        ),
        (
            "DECLARE b int[]; BEGIN FOR i IN 1..a LOOP b[i] := i; END LOOP; RETURN b::text; END",
            "LET __f0_s11_s1 = array_assigned(__f0_s11_t.__f0_s11_v0, ",
        ),
    ] {
        let value = called(body);
        assert!(value.contains(made), "{body}: {value}");
    }
}

#[test]
fn a_column_of_a_record_stays_of_its_type() {
    for (body, made) in [
        (
            "DECLARE r record; BEGIN SELECT 1 AS x INTO r; r.x := 2.6; RETURN r.x; END",
            "LET __q0_s6 = CAST(numeric_nearest(2.6) AS INT32) RETURN CAST(__q0_s6 AS STRING)",
        ),
        (
            "DECLARE r record; BEGIN SELECT 1 AS x INTO r; IF a > 1 THEN r.x := '7'; END IF; \
             RETURN r.x; END",
            "CASE WHEN __q0_s6 THEN CAST('7' AS INT32) ELSE __q0_s5.c0 END",
        ),
        // It goes on from turn to turn, also where a loop around has it be another row.
        (
            "DECLARE r record; BEGIN SELECT 1 AS x INTO r; FOR i IN 1..a LOOP r.x := r.x * 2; \
             END LOOP; RETURN r.x; END",
            "{__q0_s14_v0: __q0_s5.c0, ",
        ),
        (
            "DECLARE r record; n int := 0; BEGIN FOR r IN SELECT id AS x FROM t LOOP \
             FOR i IN 1..a LOOP r.x := r.x * 2; END LOOP; n := n + r.x; END LOOP; RETURN n; END",
            "{__q0_s12_s12_v0: __q0_s12_s0.c0, ",
        ),
        (
            "DECLARE r record; BEGIN SELECT 1 AS x INTO r; BEGIN r.x := a / 0; \
             EXCEPTION WHEN OTHERS THEN r.x := 3; END; RETURN r.x; END",
            "= attempt(CAST(int8div(t.id, 0) AS INT32))",
        ),
    ] {
        let value = called(body);
        assert!(value.contains(made), "{body}: {value}");
    }
}

#[test]
fn a_record_that_is_another_row_each_turn_goes_on_once() {
    let body = "DECLARE r record; BEGIN SELECT 1 AS x INTO r; FOR i IN 1..a LOOP \
                SELECT r.x + i AS x INTO r; r.x := r.x * 2; END LOOP; RETURN r.x; END";
    let host = Host::of(&[&of(body)]);
    let statement = host.lowered("SELECT f(id) FROM t").unwrap();
    let statement = format!("{statement:?}");
    // Whether a row was found, whether there is another turn, `i` and `r.x`.
    assert!(statement.contains("_v3\""), "{statement}");
    assert!(!statement.contains("_v4\""), "{statement}");
}

#[test]
fn what_has_no_such_part_is_given_none() {
    let host = Host::of(&[]);
    for (body, why) in [
        (
            "DECLARE r record; BEGIN SELECT 1 AS x INTO r; r.y := 1; RETURN 1; END",
            "record \"r\" has no field \"y\"",
        ),
        (
            "DECLARE r record; BEGIN SELECT 1 AS x INTO r; r.x := now(); RETURN 1; END",
            "cannot cast type timestamp with time zone to integer",
        ),
        (
            "DECLARE b CONSTANT int[] := '{1}'; BEGIN b[1] := 1; RETURN 1; END",
            "variable \"b\" is declared CONSTANT",
        ),
        (
            "DECLARE b int[]; BEGIN b[1] := 'x'; RETURN 1; END",
            "invalid input syntax for type integer: \"x\"",
        ),
        (
            "DECLARE b int[]; BEGIN b['x'] := 1; RETURN 1; END",
            "invalid input syntax for type integer: \"x\"",
        ),
    ] {
        assert_eq!(host.refused(&of(body)), why, "{body}");
    }
    for body in [
        "DECLARE b int; BEGIN b[1] := 1; RETURN 1; END",
        "DECLARE b int[]; BEGIN b[1][2] := 1; RETURN 1; END",
        "DECLARE b jsonb; BEGIN b[1:2] := '1'; RETURN 1; END",
        "DECLARE b int[]; BEGIN b[1] 1; RETURN 1; END",
    ] {
        let why = host.refused(&of(body));
        assert!(why.contains("not supported yet"), "{body}: {why}");
    }
}

#[test]
fn what_is_added_to_an_array_is_all_that_is_brought_to_its_type() {
    for (added, made) in [
        ("b || a", "= array_append(_, CAST(t.id AS INT32)) IN"),
        (
            "array_append(b, a)",
            "= array_append(_, CAST(t.id AS INT32)) IN",
        ),
        (
            "b || '{1,2}'",
            "= array_cat(_, CAST(['1', '2'] AS LIST<INT32>)) IN",
        ),
        (
            "b || a || b",
            "= array_cat(array_append(_, CAST(t.id AS INT32)), CAST(_ AS LIST<INT32>)) IN",
        ),
        // What comes before it is not its end.
        ("a || b", "= CAST(array_prepend("),
        ("c || a", "= CAST(array_append("),
    ] {
        let body = format!(
            "DECLARE b int[] := ARRAY[a]; c bigint[] := ARRAY[a]; \
             BEGIN b := {added}; RETURN b::text; END"
        );
        let value = called(&body);
        let value = value.replace("__f0_s2", "_");
        assert!(value.contains(made), "{added}: {value}");
    }
}
