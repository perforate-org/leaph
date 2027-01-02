//! Functions in PL/pgSQL.

use leaph_sql::Language;

use super::{Host, TWICE};

/// `f(a int)`, which does what `body` says and returns an `int`.
fn of(body: &str) -> String {
    format!("CREATE FUNCTION f(a int) RETURNS int LANGUAGE plpgsql AS $${body}$$")
}

/// What `SELECT f(id)` is where `f` does what `body` says.
fn called(body: &str) -> String {
    Host::of(&[TWICE, &of(body)]).value("f(id)")
}

/// What is wrong with `f` where it does what `body` says.
fn refused(body: &str) -> String {
    Host::of(&[TWICE]).refused(&of(body))
}

#[test]
fn what_is_assigned_is_read_by_what_comes_after() {
    for (body, told) in [
        ("BEGIN RETURN a + 1; END", "CAST(t.id + 1 AS INT32)"),
        (
            "DECLARE b int := a * 2; c text = 'x'; BEGIN b := b + 1; RETURN b; END;",
            "CAST(LET __f0_s2 = CAST(t.id * 2 AS INT32), __f0_s4 = CAST(__f0_s2 + 1 AS \
             INT32) IN CAST(__f0_s4 AS INT32) END AS INT32)",
        ),
        (
            "BEGIN a = twice(a + 1); RETURN f.a; END",
            "CAST(LET __f0_s2 = CAST(LET __f0_0 = CAST(t.id + 1 AS INT32) IN CAST(__f0_0 + \
             __f0_0 AS INT32) END AS INT32) IN CAST(__f0_s2 AS INT32) END AS INT32)",
        ),
        ("BEGIN RETURN $1 + 1; END", "CAST(t.id + 1 AS INT32)"),
    ] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_block_hides_what_it_has_a_name_for() {
    for (body, told) in [(
        "BEGIN a := a + 1; DECLARE a int DEFAULT a * 2; BEGIN a := a + 5; END; RETURN \
             a; END",
        "CAST(LET __f0_s2 = CAST(t.id + 1 AS INT32), __f0_s4 = CAST(__f0_s2 * 2 AS \
             INT32), __f0_s5 = CAST(__f0_s4 + 5 AS INT32) IN CAST(__f0_s2 AS INT32) END AS \
             INT32)",
    )] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn what_a_block_gives_is_of_its_own_variables() {
    for (body, told) in [
        (
            "DECLARE a int := 7; BEGIN RETURN a; END",
            "CAST(7 AS INT32)",
        ),
        (
            "BEGIN DECLARE a int := 7; BEGIN RETURN a; END; RETURN 1; END",
            "CAST(7 AS INT32)",
        ),
        (
            "BEGIN IF a > 1 THEN DECLARE a int := 7; BEGIN RETURN a; END; END IF; RETURN a; END",
            "CAST(LET __f0_s2 = CASE WHEN t.id > 1 THEN TRUE ELSE FALSE END, __f0_s3 = (NOT \
             __f0_s2), __f0_s5 = CASE WHEN __f0_s2 THEN CAST(7 AS INT32) ELSE CAST(NULL AS \
             INT32) END, __f0_s6 = CASE WHEN __f0_s2 THEN CAST(__f0_s5 AS INT32) ELSE NULL \
             END IN CASE WHEN __f0_s2 THEN __f0_s6 WHEN __f0_s3 THEN CAST(t.id AS INT32) \
             ELSE NULL END END AS INT32)",
        ),
    ] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_variable_takes_no_text_that_is_longer_than_its_type() {
    for (body, told) in [(
        "DECLARE b varchar(3) := a; BEGIN RETURN length(b); END",
        "CAST(LET __f0_s3 = CASE WHEN RTRIM(CAST(CAST(t.id AS STRING) AS VARCHAR(3))) <> \
             RTRIM(CAST(t.id AS STRING)) THEN TRUE ELSE FALSE END, __f0_s4 = (NOT __f0_s3), \
             __f0_s5 = CASE WHEN __f0_s3 THEN CAST(numeric_nearest(raise_exception('22001', \
             'value too long for type character varying(3)', NULL, NULL)) AS INT32) ELSE \
             NULL END, __f0_s6 = CASE WHEN __f0_s4 THEN CAST(CAST(t.id AS STRING) AS \
             VARCHAR(3)) ELSE CAST(NULL AS VARCHAR(3)) END IN CASE WHEN __f0_s3 THEN __f0_s5 \
             WHEN __f0_s4 THEN CAST(CHAR_LENGTH(__f0_s6) AS INT32) ELSE NULL END END AS \
             INT32)",
    )] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_step_is_done_where_its_condition_holds() {
    for (body, told) in [
        (
            "BEGIN IF a > 1 THEN RETURN 1; END IF; RETURN 2; END",
            "CAST(LET __f0_s2 = CASE WHEN t.id > 1 THEN TRUE ELSE FALSE END, __f0_s3 \
             = (NOT __f0_s2) IN CASE WHEN __f0_s2 THEN CAST(1 AS INT32) WHEN __f0_s3 \
             THEN CAST(2 AS INT32) ELSE NULL END END AS INT32)",
        ),
        (
            "DECLARE b int; BEGIN IF a > 1 THEN b := 1; ELSEIF a < 0 THEN b := 2; ELSE b := \
             3; END IF; RETURN b; END",
            "CAST(LET __f0_s3 = CASE WHEN t.id > 1 THEN TRUE ELSE FALSE END, __f0_s4 \
             = (NOT __f0_s3), __f0_s5 = CASE WHEN __f0_s3 THEN CAST(1 AS INT32) ELSE \
             CAST(NULL AS INT32) END, __f0_s6 = CASE WHEN __f0_s4 THEN CASE WHEN t.id \
             < 0 THEN TRUE ELSE FALSE END ELSE FALSE END, __f0_s7 = (__f0_s4 AND NOT \
             __f0_s6), __f0_s8 = CASE WHEN __f0_s6 THEN CAST(2 AS INT32) ELSE __f0_s5 \
             END, __f0_s9 = CASE WHEN __f0_s7 THEN CAST(3 AS INT32) ELSE __f0_s8 END \
             IN CAST(__f0_s9 AS INT32) END AS INT32)",
        ),
        (
            "BEGIN IF a > 1 THEN NULL; END IF; RETURN a; END",
            "CAST(LET __f0_s2 = CASE WHEN t.id > 1 THEN TRUE ELSE FALSE END, __f0_s3 \
             = (NOT __f0_s2) IN CAST(t.id AS INT32) END AS INT32)",
        ),
        ("BEGIN RETURN 1; a := 2; RETURN a; END", "CAST(1 AS INT32)"),
    ] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_case_without_an_else_fails_where_nothing_is_met() {
    for (body, told) in [
        (
            "BEGIN CASE a WHEN 1, 2 THEN RETURN 5; WHEN 3 THEN NULL; END CASE; RETURN 6; \
             END",
            "CAST(LET __f0_s3 = CASE WHEN t.id IN (1, 2) THEN TRUE ELSE FALSE END, \
             __f0_s4 = (NOT __f0_s3), __f0_s5 = CASE WHEN __f0_s3 THEN CAST(5 AS \
             INT32) ELSE NULL END, __f0_s6 = CASE WHEN __f0_s4 THEN CASE WHEN t.id IN \
             (3) THEN TRUE ELSE FALSE END ELSE FALSE END, __f0_s7 = (__f0_s4 AND NOT \
             __f0_s6) IN CASE WHEN __f0_s3 THEN __f0_s5 WHEN __f0_s7 THEN \
             CAST(numeric_nearest(raise_exception('20000', 'case not found', NULL, \
             'CASE statement is missing ELSE part.')) AS INT32) WHEN __f0_s6 THEN \
             CAST(6 AS INT32) ELSE NULL END END AS INT32)",
        ),
        (
            "BEGIN CASE WHEN a = 1 THEN a := 2; ELSE END CASE; RETURN a; END",
            "CAST(LET __f0_s2 = CASE WHEN t.id = 1 THEN TRUE ELSE FALSE END, __f0_s3 \
             = (NOT __f0_s2), __f0_s4 = CASE WHEN __f0_s2 THEN CAST(2 AS INT32) ELSE \
             t.id END IN CAST(__f0_s4 AS INT32) END AS INT32)",
        ),
    ] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_function_says_what_is_wrong() {
    for (body, told) in [
        (
            "BEGIN RAISE EXCEPTION 'no % and 5%%', a USING HINT = 'do', DETAIL = a, ERRCODE \
             = 'unique_violation'; END",
            "CAST(numeric_nearest(raise_exception('23505', 'no ' || COALESCE(CAST(t.id AS \
             STRING), '<NULL>') || ' and 5%', CAST(t.id AS STRING), CAST('do' AS STRING))) \
             AS INT32)",
        ),
        (
            "BEGIN RAISE division_by_zero; END",
            "CAST(numeric_nearest(raise_exception('22012', 'division_by_zero', NULL, NULL)) \
             AS INT32)",
        ),
        (
            "BEGIN RAISE SQLSTATE '22012' USING MESSAGE = 'x'; END",
            "CAST(numeric_nearest(raise_exception('22012', CAST('x' AS STRING), NULL, \
             NULL)) AS INT32)",
        ),
        (
            "BEGIN RAISE 'x' USING ERRCODE := '22012'; END",
            "CAST(numeric_nearest(raise_exception('22012', 'x', NULL, NULL)) AS INT32)",
        ),
        (
            "BEGIN END",
            "CAST(numeric_nearest(raise_exception('2F005', 'control reached end of function \
             without RETURN', NULL, NULL)) AS INT32)",
        ),
    ] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_variable_that_is_not_null_is_never_given_null() {
    for (body, told) in [(
        "DECLARE c int NOT NULL := 1; BEGIN c := a; RETURN c; END",
        "CAST(LET __f0_s3 = CASE WHEN CAST(1 AS INT32) IS NULL THEN TRUE ELSE FALSE \
         END, __f0_s4 = (NOT __f0_s3), __f0_s5 = CASE WHEN __f0_s3 THEN \
         CAST(numeric_nearest(raise_exception('22004', 'null value cannot be assigned \
         to variable \"c\" declared NOT NULL', NULL, NULL)) AS INT32) ELSE NULL END, \
         __f0_s6 = CASE WHEN __f0_s4 THEN CAST(1 AS INT32) ELSE CAST(NULL AS INT32) \
         END, __f0_s7 = CASE WHEN __f0_s4 THEN CAST(t.id AS INT32) ELSE NULL END, \
         __f0_s8 = CASE WHEN __f0_s4 THEN CASE WHEN __f0_s7 IS NULL THEN TRUE ELSE \
         FALSE END ELSE FALSE END, __f0_s9 = (__f0_s4 AND NOT __f0_s8), __f0_s10 = \
         CASE WHEN __f0_s8 THEN CAST(numeric_nearest(raise_exception('22004', 'null \
         value cannot be assigned to variable \"c\" declared NOT NULL', NULL, NULL)) \
         AS INT32) ELSE NULL END, __f0_s11 = CASE WHEN __f0_s9 THEN __f0_s7 ELSE \
         __f0_s6 END IN CASE WHEN __f0_s3 THEN __f0_s5 WHEN __f0_s8 THEN __f0_s10 WHEN \
         __f0_s9 THEN CAST(__f0_s11 AS INT32) ELSE NULL END END AS INT32)",
    )] {
        assert_eq!(called(body), told, "{body}");
    }
}

#[test]
fn a_query_gives_variables_what_its_first_row_has() {
    let host = Host::of(&[&of("DECLARE n text; k int; \
         BEGIN IF a > 0 THEN SELECT name, id INTO n, k FROM t WHERE id = a ORDER BY id; END IF; \
         IF NOT FOUND THEN RETURN -1; END IF; RETURN k; END")]);
    assert_eq!(
        host.gql("SELECT f(id * 7) FROM t"),
        "MATCH (t:t) LET __q0_s1 = CAST(t.id * 7 AS INT32) LET __q0_s4 = CASE WHEN \
         __q0_s1 > 0 THEN TRUE ELSE FALSE END LET __q0_s5 = NOT __q0_s4 OPTIONAL CALL { \
         MATCH (__t1_t:t) WHERE __q0_s4 AND __t1_t.id = __q0_s1 RETURN __t1_t.name AS \
         __q1_0, __t1_t.id AS __q1_1, TRUE AS __q1_2 ORDER BY __q1_1 LIMIT 1 } LET \
         __q0_s7 = CASE WHEN __q0_s4 THEN __q1_2 IS NOT NULL ELSE FALSE END LET __q0_s8 \
         = CASE WHEN __q0_s4 THEN CAST(__q1_0 AS STRING) ELSE CAST(NULL AS STRING) END \
         LET __q0_s9 = CASE WHEN __q0_s4 THEN CAST(__q1_1 AS INT32) ELSE CAST(NULL AS \
         INT32) END LET __q0_s10 = CASE WHEN NOT __q0_s7 THEN TRUE ELSE FALSE END LET \
         __q0_s11 = NOT __q0_s10 RETURN CAST(CASE WHEN __q0_s10 THEN CAST(-1 AS INT32) \
         WHEN __q0_s11 THEN CAST(__q0_s9 AS INT32) ELSE NULL END AS INT32) AS f"
    );
    let host = Host::of(&[&of("BEGIN SELECT INTO a count(*) FROM t; RETURN a; END")]);
    assert_eq!(
        host.gql("SELECT f(1)"),
        "OPTIONAL CALL { MATCH (__t1_t:t) RETURN COUNT(*) AS __q1_0, \
         TRUE AS __q1_1 LIMIT 1 } LET __q0_s3 = __q1_1 IS NOT NULL \
         RETURN CAST(__q1_0 AS INT32) AS f"
    );
}

#[test]
fn what_a_function_does_is_kept_as_it_is_written() {
    let mut host = Host::default();
    let only = "CREATE FUNCTION only_in_s() RETURNS int LANGUAGE sql AS 'SELECT 1'";
    let only = host.declared(only).routine().clone();
    host.routines.push(leaph_sql::Routine::new(
        "s.only_in_s".to_owned(),
        Vec::new(),
        only.returns().clone(),
        only.on_null(),
        only.query().to_owned(),
    ));
    let create = host.declared(
        "CREATE FUNCTION f(int) RETURNS int STRICT LANGUAGE plpgsql \
         AS 'DECLARE n int; BEGIN SELECT only_in_s() + id INTO n FROM t; RETURN n + $1; END;'",
    );
    let routine = create.routine();
    assert_eq!(routine.language(), Language::Plpgsql);
    assert_eq!(
        routine.query(),
        "DECLARE n int; BEGIN SELECT s.only_in_s() + id INTO n FROM t; RETURN n + $1; END;"
    );
    assert_eq!(only.language(), Language::Sql);
}

#[test]
fn what_no_steps_can_be_is_refused() {
    for (body, why) in [
        ("BEGIN b := 1; END", "\"b\" is not a known variable"),
        (
            "BEGIN SELECT 1 INTO b; END",
            "\"b\" is not a known variable",
        ),
        (
            "DECLARE c CONSTANT int := 1; BEGIN c := 2; END",
            "variable \"c\" is declared CONSTANT",
        ),
        (
            "DECLARE c int; c int; BEGIN END",
            "duplicate declaration at or near \"c\"",
        ),
        (
            "DECLARE c int NOT NULL; BEGIN END",
            "variable \"c\" must have a default value, since it's declared NOT NULL",
        ),
        ("BEGIN RETURN b; END", "column \"b\" does not exist"),
        ("BEGIN RETURN; END", "syntax error at or near \";\""),
        (
            "BEGIN returnn 1; END",
            "syntax error at or near \"returnn\"",
        ),
        ("BEGIN RETURN 1 END", "syntax error at or near \"END\""),
        ("BEGIN RETURN 1; END IF", "syntax error at or near \"IF\""),
        (
            "BEGIN IF true THEN END; END",
            "syntax error at or near \";\"",
        ),
        (
            "BEGIN RAISE EXCEPTION '%'; END",
            "syntax error at or near \";\"",
        ),
        (
            "BEGIN RAISE EXCEPTION 'x', 1; END",
            "syntax error at or near \",\"",
        ),
        (
            "BEGIN RAISE SQLSTATE '1'; END",
            "syntax error at or near \"'1'\"",
        ),
        (
            "BEGIN RAISE EXCEPTION no_such_thing; END",
            "unrecognized exception condition \"no_such_thing\"",
        ),
    ] {
        assert_eq!(refused(body), why, "{body}");
    }
    for body in [
        "BEGIN FOR a IN EXECUTE 'SELECT 1' LOOP NULL; END LOOP; END",
        "BEGIN FOREACH a SLICE 1 IN ARRAY ARRAY[1] LOOP NULL; END LOOP; END",
        "BEGIN PERFORM 1; RETURN 1; END",
        "BEGIN SELECT 1 INTO STRICT a; RETURN 1; END",
        "BEGIN SELECT id INTO a FROM t LIMIT $1; RETURN 1; END",
        "BEGIN RETURN 1; EXCEPTION WHEN OTHERS THEN RETURN 2; END",
        "BEGIN RAISE NOTICE 'x'; RETURN 1; END",
        "BEGIN RAISE; END",
        "BEGIN RAISE 'x' USING ERRCODE = a; END",
        "BEGIN RAISE 'x' USING TABLE = 'y'; END",
        "BEGIN RETURN sum(a); END",
        "BEGIN a := row_number() OVER (); RETURN a; END",
        "BEGIN RETURN QUERY SELECT 1; END",
        "DECLARE b ALIAS FOR a; BEGIN RETURN b; END",
        "BEGIN a[1] := 1; END",
        "BEGIN RETURN lastval(); END",
    ] {
        let why = refused(body);
        assert!(why.contains("not supported yet"), "{body}: {why}");
    }
    let host = Host::default();
    for (sql, why) in [
        (
            "CREATE FUNCTION f() RETURNS int LANGUAGE plpgsql RETURN 1",
            "inline SQL function body only valid for language SQL",
        ),
        (
            "CREATE FUNCTION f() RETURNS SETOF int LANGUAGE plpgsql AS 'BEGIN RETURN 1; END'",
            "this function is not supported yet (at line 1, column 60)",
        ),
    ] {
        assert_eq!(host.refused(sql), why, "{sql}");
    }
}

#[test]
fn a_function_is_as_long_as_its_text() {
    let long = |count: usize| {
        let step = "IF a > 1 THEN a := a - 1; ELSIF a < 0 THEN RETURN a; END IF; ";
        called(&format!("BEGIN {} RETURN a; END", step.repeat(count))).len()
    };
    let (once, twice) = (long(40), long(80));
    assert!(twice < once.saturating_mul(3), "{once} {twice}");
}
