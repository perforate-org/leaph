//! What a function does about errors: `EXCEPTION`, and what it asks of the one that it caught.

use super::{Host, TWICE};

/// `f(a int)`, which does what `body` says and returns an `int`.
fn of(body: &str) -> String {
    format!("CREATE FUNCTION f(a int) RETURNS int LANGUAGE plpgsql AS $${body}$$")
}

/// What `f(id)` is where `f` does what `body` says.
fn value(body: &str) -> String {
    Host::of(&[TWICE, &of(body)]).value("f(id)")
}

/// What is wrong with `f` where it does what `body` says.
fn refused(body: &str) -> String {
    Host::of(&[TWICE]).refused(&of(body))
}

/// Has each of `said` be in `told`.
fn says(told: &str, said: &[&str]) {
    for said in said {
        assert!(told.contains(said), "{said}: {told}");
    }
}

#[test]
fn a_value_that_may_fail_is_tried() {
    let told = value("BEGIN RETURN 1 / a; EXCEPTION WHEN division_by_zero THEN RETURN 0; END");
    says(
        &told,
        &[
            "__f0_s4 = attempt(CAST(int8div(1, t.id) AS INT32))",
            "__f0_s5 = CASE WHEN __f0_s4.state IS NOT NULL THEN TRUE ELSE FALSE END",
            "__f0_s7 = CASE WHEN __f0_s5 THEN __f0_s4 ELSE NULL END",
            "__f0_s7.state = '22012'",
            "raise_exception(__f0_s7.state, __f0_s7.message, __f0_s7.detail, __f0_s7.hint)",
        ],
    );
}

#[test]
fn a_value_that_cannot_fail_is_not_tried() {
    for body in [
        "DECLARE x int := 1; BEGIN x := 2; x := a; RETURN x; EXCEPTION WHEN others THEN RETURN 0; END",
        "BEGIN IF a IS NULL OR NOT a > 1 THEN RETURN NULL; END IF; RETURN a; \
         EXCEPTION WHEN others THEN RETURN 0; END",
        // What the block does after that is no part of it, nor is what it declares.
        "DECLARE x int := 1 / a; BEGIN RETURN x; EXCEPTION WHEN others THEN RETURN 1 / a; END",
        "BEGIN BEGIN NULL; EXCEPTION WHEN others THEN NULL; END; RETURN 1 / a; END",
    ] {
        let told = value(body);
        assert!(!told.contains("attempt("), "{body}: {told}");
    }
}

#[test]
fn errors_go_by_their_names_their_classes_and_their_states() {
    let handled = |caught: &str| {
        let body = format!("BEGIN RETURN 1 / a; EXCEPTION WHEN {caught} THEN RETURN 0; END");
        value(&body)
    };
    says(
        &handled("data_exception OR SQLSTATE 'AB123'"),
        &["text_left(__f0_s7.state, 2) = '22' OR __f0_s7.state = 'AB123'"],
    );
    says(
        &handled("others"),
        &["__f0_s7.state NOT IN ('57014', 'P0004')"],
    );
    says(
        &refused("BEGIN RETURN a; EXCEPTION WHEN nonsense THEN RETURN 0; END"),
        &["nonsense"],
    );
    says(
        &refused("BEGIN RETURN a; EXCEPTION WHEN SQLSTATE '2201' THEN RETURN 0; END"),
        &["syntax error"],
    );
}

#[test]
fn what_is_raised_is_caught_where_it_is_raised() {
    let told = value(
        "BEGIN IF a > 1 THEN RAISE EXCEPTION 'no %', a USING HINT = 'less'; END IF; RETURN a; \
         EXCEPTION WHEN raise_exception THEN RETURN length(SQLERRM || SQLSTATE); END",
    );
    says(
        &told,
        &[
            "attempt(raise_exception('P0001', ",
            "CAST('less' AS STRING)))",
            ".message AS STRING)",
            ".state AS STRING)",
        ],
    );
    // What nobody asks is not computed.
    let told = value("BEGIN RETURN 1 / a; EXCEPTION WHEN others THEN RETURN 0; END");
    assert!(!told.contains("AS STRING"), "{told}");
}

#[test]
fn an_error_is_asked_what_it_says() {
    let told = value(
        "DECLARE s text; m text; d text; h text; BEGIN RETURN 1 / a; EXCEPTION WHEN others THEN \
         GET STACKED DIAGNOSTICS s = RETURNED_SQLSTATE, m := MESSAGE_TEXT, \
         d = PG_EXCEPTION_DETAIL, h = PG_EXCEPTION_HINT; RETURN length(s || m || d || h); END",
    );
    says(
        &told,
        &[".state, '')", ".message, '')", ".detail, '')", ".hint, '')"],
    );
    for body in [
        "DECLARE s text; BEGIN RETURN 1; EXCEPTION WHEN others THEN \
         GET STACKED DIAGNOSTICS s = PG_EXCEPTION_CONTEXT; RETURN 1; END",
        "DECLARE s text; BEGIN GET DIAGNOSTICS s = PG_CONTEXT; RETURN 1; END",
    ] {
        let _why = refused(body);
    }
}

#[test]
fn an_error_may_be_raised_again() {
    // By its handler, in a block whose own does something about it.
    let told = value(
        "BEGIN BEGIN RETURN 1 / a; EXCEPTION WHEN others THEN RAISE; END; \
         EXCEPTION WHEN division_by_zero THEN RETURN 0; END",
    );
    assert_eq!(told.matches("raise_exception").count(), 1, "{told}");
    // Nothing is left to raise anywhere else, nor to ask.
    says(
        &value("BEGIN RAISE; END"),
        &["'0Z002', 'RAISE without parameters cannot"],
    );
    says(
        &value("DECLARE s text; BEGIN GET STACKED DIAGNOSTICS s = MESSAGE_TEXT; RETURN 1; END"),
        &["'0Z002', 'GET STACKED DIAGNOSTICS cannot"],
    );
    // One without a message says what it is called.
    for (raise, said) in [
        ("USING ERRCODE = '22012'", "'22012', '22012'"),
        (
            "USING ERRCODE = 'check_violation'",
            "'23514', 'check_violation'",
        ),
        (
            "unique_violation USING HINT = 'x'",
            "'23505', 'unique_violation'",
        ),
        ("USING HINT = 'x'", "'P0001', 'P0001'"),
    ] {
        says(
            &value(&format!("BEGIN RAISE EXCEPTION {raise}; END")),
            &[said],
        );
    }
}

#[test]
fn a_loop_ends_where_something_in_it_fails() {
    let told = value(
        "DECLARE x int := 0; BEGIN FOR i IN 1..3 LOOP x := x + 1 / (a - i); END LOOP; RETURN x; \
         EXCEPTION WHEN others THEN RETURN x; END",
    );
    // What came and whether it failed go on from turn to turn.
    let (before, turns) = told.split_once(" | ").unwrap_or_default();
    assert!(
        before.contains("iterate(") && turns.contains("attempt("),
        "{told}"
    );
    // One that fails in a turn and is done with there does not end it.
    let told = value(
        "DECLARE x int := 0; BEGIN FOR i IN 1..3 LOOP BEGIN x := x + 1 / (a - i); \
         EXCEPTION WHEN others THEN CONTINUE; END; END LOOP; RETURN x; END",
    );
    let (before, _) = told.split_once(" | ").unwrap_or_default();
    assert!(!before.contains(": NULL"), "{told}");
}

#[test]
fn what_is_not_found_may_be_done_something_about() {
    let host = Host::of(&[
        TWICE,
        &of(
            "DECLARE n int; BEGIN SELECT id INTO STRICT n FROM t WHERE id = a; RETURN n; \
             EXCEPTION WHEN no_data_found THEN RETURN 0; WHEN too_many_rows THEN RETURN -1; END",
        ),
    ]);
    says(
        &host.gql("SELECT f(id) FROM t"),
        &[
            "attempt(raise_exception('P0002', 'query returned no rows', NULL, NULL))",
            ".state = 'P0002'",
            ".state = 'P0003'",
        ],
    );
}

#[test]
fn a_query_of_no_table_is_computed_where_it_is() {
    let told = value(
        "DECLARE n int; BEGIN SELECT 1 / a INTO n WHERE a > 0; IF FOUND THEN RETURN n; END IF; \
         RETURN 2; EXCEPTION WHEN others THEN RETURN 0; END",
    );
    says(&told, &["attempt(CASE WHEN ", "int8div(1, t.id)"]);
}

#[test]
fn a_function_is_told_how_many_rows_there_were() {
    let told = |body: &str| Host::of(&[TWICE, &of(body)]).gql("SELECT f(id) FROM t");
    // All of them are asked for where the number is.
    let all = told(
        "DECLARE n int; BEGIN PERFORM id FROM t; GET DIAGNOSTICS n = ROW_COUNT; RETURN n; END",
    );
    assert!(
        all.contains("array_cardinality") && !all.contains("LIMIT 1"),
        "{all}"
    );
    let first = told(
        "DECLARE n int; BEGIN SELECT id INTO n FROM t; GET CURRENT DIAGNOSTICS n := ROW_COUNT; RETURN n; END",
    );
    says(&first, &["IS NOT NULL THEN 1 ELSE 0 END"]);
}

#[test]
fn a_trigger_changes_nothing_that_would_have_to_be_undone() {
    let host = Host::of(&[]);
    let change = "CREATE FUNCTION g() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN \
                  INSERT INTO log VALUES (1); RETURN NULL; EXCEPTION WHEN others THEN RETURN NULL; \
                  END$$";
    let _why = host.refused(change);
}

#[test]
fn a_name_is_for_the_steps_of_its_block() {
    for (body, name) in [
        (
            "BEGIN DECLARE b int := 1; BEGIN NULL; END; RETURN b; END",
            "b",
        ),
        (
            "BEGIN BEGIN NULL; EXCEPTION WHEN others THEN NULL; END; RETURN length(SQLERRM); END",
            "SQLERRM",
        ),
        (
            "BEGIN FOR i IN 1..2 LOOP NULL; END LOOP; RETURN i; END",
            "i",
        ),
    ] {
        says(
            &refused(body),
            &[&format!("column \"{name}\" does not exist")],
        );
    }
    // One of an outer block is what it was.
    says(
        &value("DECLARE b int := 4; BEGIN DECLARE b int := 7; BEGIN NULL; END; RETURN b; END"),
        &["CAST(4 AS INT32)"],
    );
}
