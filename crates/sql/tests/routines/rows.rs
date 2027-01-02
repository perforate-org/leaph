//! Functions in PL/pgSQL that give rows: `RETURN QUERY`, `RETURN NEXT` and a row of a table.

use leaph_sql::Parsed;

use super::Host;

/// `f(x int)`, which does what `body` says and gives what `returns` says.
fn of(returns: &str, body: &str) -> String {
    format!("CREATE FUNCTION f(x int) RETURNS {returns} LANGUAGE plpgsql AS $${body}$$")
}

/// The rows of `f(2)` where it does what `body` says and gives what `returns` says.
fn rows(returns: &str, body: &str) -> String {
    let declared = of(returns, body);
    let host = Host::of(&[&declared]);
    let _ = host.declared(&declared);
    host.gql("SELECT * FROM f(2)")
}

/// What is wrong with it where it does.
fn refused(returns: &str, body: &str) -> String {
    Host::of(&[]).refused(&of(returns, body))
}

/// Has each of `said` be in `told`, in this order.
fn says(told: &str, said: &[&str]) {
    let mut left = told;
    for said in said {
        let Some((_, after)) = left.split_once(said) else {
            panic!("{said}: {told}");
        };
        left = after;
    }
}

#[test]
fn a_query_is_asked_as_it_is() {
    let told = rows("SETOF int", "BEGIN RETURN QUERY SELECT id FROM t; END");
    assert!(!told.contains("LET") && !told.contains("FOR"), "{told}");
    says(&told, &["MATCH (__t2_t:t)", "RETURN __d0_0 AS f"]);
}

#[test]
fn rows_follow_each_other_where_the_path_leads() {
    let told = rows(
        "TABLE(a int, b text)",
        "BEGIN IF x > 1 THEN RETURN QUERY SELECT id, name FROM t; \
         ELSE RETURN QUERY SELECT 1, 'x'; END IF; RETURN QUERY SELECT 3, 'y'; END",
    );
    says(
        &told,
        &[
            "FILTER WHERE __g1_s4 CALL { MATCH",
            "UNION ALL FILTER WHERE __g1_s5 CALL",
            "UNION ALL CALL",
            "AS a",
            "AS b",
        ],
    );
}

#[test]
fn an_error_comes_before_any_row() {
    let told = rows(
        "SETOF int",
        "BEGIN RETURN QUERY SELECT id FROM t; IF x > 1 THEN RAISE 'no'; END IF; END",
    );
    says(
        &told,
        &[
            "LET __g1_ok = CASE WHEN",
            "raise_exception('P0001', 'no'",
            "FILTER WHERE __g1_ok",
            "MATCH",
        ],
    );
}

#[test]
fn what_a_loop_gives_comes_to_a_list() {
    let told = rows(
        "SETOF int",
        "BEGIN FOR i IN 1..x LOOP FOR j IN 1..i LOOP RETURN NEXT j; END LOOP; \
         END LOOP; RETURN NEXT 7; END",
    );
    says(
        &told,
        &[
            "array_append(",
            "CALL { FOR __d1_r0 IN ",
            "RETURN CAST(__d1_r0.c0 AS INT32) AS __d1_0",
            "UNION ALL",
        ],
    );
    let body = "BEGIN FOR i IN 1..x LOOP RETURN QUERY SELECT id FROM t; END LOOP; END";
    let host = Host::of(&[&of("SETOF int", body)]);
    let told = format!("{:?}", host.lowered("SELECT * FROM f(2)"));
    says(&told, &["array_cat", "__d1_r0"]);
}

#[test]
fn a_row_is_a_record_or_the_variables_that_are_its_columns() {
    let told = rows(
        "SETOF t",
        "DECLARE r record; s t; BEGIN SELECT * INTO r FROM t; RETURN NEXT r; \
         SELECT * INTO s FROM t; RETURN NEXT s; RETURN NEXT NULL; END",
    );
    says(&told, &[".c0", "UNION ALL", ".c0", "UNION ALL", "NULL"]);
    let told = rows(
        "TABLE(a int, b text)",
        "BEGIN a := x; RETURN NEXT; b := 'x'; RETURN NEXT; END",
    );
    let first = "RETURN CAST(2 AS INT32) AS __d1_0, CAST(NULL AS STRING) AS __d1_1";
    says(&told, &[first, "UNION ALL", "'x'"]);
}

#[test]
fn a_function_that_returns_a_row_gives_one() {
    let told = rows(
        "t",
        "DECLARE r t; BEGIN IF x > 1 THEN RETURN NULL; END IF; \
         SELECT * INTO r FROM t; RETURN r; END",
    );
    says(&told, &["OPTIONAL CALL", "UNION ALL", "LIMIT 1"]);
    let host = Host::of(&[&of("t", "BEGIN RETURN NULL; END")]);
    let parsed = Parsed::with_views("SELECT * FROM f(2)", &host).expect("it is read");
    assert_eq!(parsed.mentions().types().collect::<Vec<_>>(), ["t"]);
    let told = rows("t", "BEGIN IF x > 1 THEN RETURN NULL; END IF; END");
    says(&told, &["control reached end of function without RETURN"]);
}

#[test]
fn nothing_is_given_past_the_end() {
    let told = rows("SETOF int", "BEGIN RETURN; RETURN NEXT 7; END");
    assert!(!told.contains('7'), "{told}");
    says(&told, &["FILTER WHERE FALSE"]);
    let told = rows(
        "SETOF int",
        "BEGIN RETURN; LOOP RETURN NEXT 7; END LOOP; RETURN NEXT 8; END",
    );
    assert!(!told.contains('7') && !told.contains('8'), "{told}");
}

#[test]
fn how_many_rows_a_query_gave_is_known() {
    let told = rows(
        "SETOF int",
        "BEGIN RETURN QUERY SELECT id FROM t; IF NOT FOUND THEN RETURN NEXT 0; END IF; END",
    );
    says(&told, &["array_cardinality(", "> 0", "FOR __d1_r0 IN "]);
}

#[test]
fn what_gives_no_rows_is_refused() {
    let table = "TABLE(a int, b text)";
    for (returns, body, why) in [
        (
            "int",
            "BEGIN RETURN NEXT 1; END",
            "cannot use RETURN NEXT in a non-SETOF function",
        ),
        (
            "int",
            "BEGIN RETURN QUERY SELECT 1; END",
            "cannot use RETURN QUERY in a non-SETOF function",
        ),
        (
            "t",
            "BEGIN RETURN QUERY SELECT 1; END",
            "cannot use RETURN QUERY in a non-SETOF function",
        ),
        (
            "SETOF int",
            "BEGIN RETURN 1; END",
            "RETURN cannot have a parameter in function returning set",
        ),
        (
            table,
            "BEGIN RETURN NEXT 1; END",
            "RETURN NEXT cannot have a parameter in function with OUT parameters",
        ),
        (
            "SETOF t",
            "BEGIN RETURN NEXT 1; END",
            "cannot return non-composite value from function returning composite type",
        ),
        (
            "SETOF t",
            "BEGIN RETURN NEXT x; END",
            "cannot return non-composite value from function returning composite type",
        ),
        (
            table,
            "BEGIN RETURN QUERY SELECT 1; END",
            "structure of query does not match function result type",
        ),
        (
            table,
            "BEGIN LOOP RETURN QUERY SELECT name, name FROM t; END LOOP; END",
            "structure of query does not match function result type",
        ),
        (
            "SETOF t",
            "DECLARE r record; BEGIN SELECT 1 INTO r; RETURN NEXT r; END",
            "wrong record type supplied in RETURN NEXT",
        ),
        (
            "t",
            "DECLARE r record; BEGIN SELECT 1 INTO r; RETURN r; END",
            "returned record type does not match expected record type",
        ),
    ] {
        assert_eq!(refused(returns, body), why, "{returns}: {body}");
    }
    for (returns, body) in [
        ("SETOF int", "BEGIN RETURN NEXT; END"),
        ("SETOF int", "BEGIN RETURN QUERY EXECUTE 'SELECT 1'; END"),
        ("SETOF t", "BEGIN RETURN NEXT (1, 'x'); END"),
    ] {
        let _why = refused(returns, body);
    }
}
