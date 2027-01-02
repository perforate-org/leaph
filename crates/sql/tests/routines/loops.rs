//! Loops in PL/pgSQL.

use leaph_gql::ast::{ExprKind, FixpointRows, FixpointStatement, SimpleQueryStatement, Statement};
use leaph_sql::Lowered;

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

/// What `f` is of the loop that it has, without what comes before its value.
fn iterated(body: &str) -> String {
    let told = called(body);
    let (_, after) = told.split_once("iterate(").expect("a loop");
    let (turns, _) = after.rsplit_once(" END) IN ").expect("its end");
    turns.to_owned()
}

#[test]
fn what_asks_nothing_is_one_expression() {
    for (body, told) in [
        (
            "BEGIN WHILE a < 10 LOOP a := a + 1; END LOOP; RETURN a; END",
            "__f0_s3_t = {__f0_s3_v0: TRUE, __f0_s3_v1: t.id} WHILE __f0_s3_t.__f0_s3_v0 | LET \
             __f0_s3_s0 = CASE WHEN __f0_s3_t.__f0_s3_v1 < 10 THEN TRUE ELSE FALSE END, \
             __f0_s3_s1 = (NOT __f0_s3_s0), __f0_s3_s2 = CASE WHEN __f0_s3_s1 THEN FALSE ELSE \
             __f0_s3_t.__f0_s3_v0 END, __f0_s3_s3 = CASE WHEN __f0_s3_s0 THEN \
             CAST(__f0_s3_t.__f0_s3_v1 + 1 AS INT32) ELSE __f0_s3_t.__f0_s3_v1 END IN \
             {__f0_s3_v0: __f0_s3_s2, __f0_s3_v1: __f0_s3_s3}",
        ),
        (
            "BEGIN LOOP a := a + 1; EXIT WHEN a > 5; END LOOP; RETURN a; END",
            "__f0_s3_t = {__f0_s3_v0: t.id, __f0_s3_v1: TRUE} WHILE __f0_s3_t.__f0_s3_v1 | LET \
             __f0_s3_s0 = CAST(__f0_s3_t.__f0_s3_v0 + 1 AS INT32), __f0_s3_s1 = CASE WHEN \
             __f0_s3_s0 > 5 THEN TRUE ELSE FALSE END, __f0_s3_s2 = (NOT __f0_s3_s1), __f0_s3_s3 \
             = CASE WHEN __f0_s3_s1 THEN FALSE ELSE __f0_s3_t.__f0_s3_v1 END IN {__f0_s3_v0: \
             __f0_s3_s0, __f0_s3_v1: __f0_s3_s3}",
        ),
    ] {
        assert_eq!(iterated(body), told, "{body}");
    }
}

#[test]
fn a_loop_that_counts_gives_its_number_to_each_turn() {
    let up = iterated("BEGIN FOR i IN 1..9 LOOP a := a + i; END LOOP; RETURN a; END");
    assert!(up.contains("<= CAST(9 - 1 AS INT64)"), "{up}");
    let down =
        iterated("BEGIN FOR i IN REVERSE 9..1 BY 2 LOOP a := a + i; END LOOP; RETURN a; END");
    assert!(down.contains(">= CAST(1 + 2 AS INT64)"), "{down}");
    // Nothing is told of bounds that are there for all to see.
    let plain = called("BEGIN FOR i IN 1..9 LOOP a := a + i; END LOOP; RETURN a; END");
    assert!(!plain.contains("raise_exception"), "{plain}");
    let told = called("BEGIN FOR i IN a..9 BY a LOOP a := a + i; END LOOP; RETURN a; END");
    for said in [
        "'22004', 'lower bound of FOR loop cannot be null'",
        "'22004', 'BY value of FOR loop cannot be null'",
        "'22023', 'BY value of FOR loop must be greater than zero'",
    ] {
        assert!(told.contains(said), "{told}");
    }
}

#[test]
fn rows_are_asked_for_once() {
    let told = Host::of(&[&of(
        "DECLARE r record; BEGIN FOR r IN SELECT id, name FROM t WHERE id < a LOOP a := a + \
         r.id; END LOOP; RETURN a; END",
    )])
    .gql("SELECT f(id) FROM t");
    let (asked, turns) = told.split_once("iterate(").expect("a loop");
    assert!(
        asked.contains("array_agg_finalfn(COLLECT_LIST([{c0: __q1_0, c1: __q1_1}])) AS __q1"),
        "{asked}"
    );
    assert!(!turns.contains("MATCH"), "{turns}");
}

/// The loop that asks for something in each turn, of what `body` does.
fn turns(body: &str) -> FixpointStatement {
    let lowered = Host::of(&[&of(body)]).lowered("SELECT f(id) FROM t");
    let Ok(Lowered::Gql {
        statement: Statement::Query(query),
        ..
    }) = lowered
    else {
        panic!("{lowered:?}");
    };
    let found = query.left.parts.into_iter().find_map(|part| {
        if let SimpleQueryStatement::Fixpoint(turns) = part {
            Some(turns)
        } else {
            None
        }
    });
    found.expect("a loop")
}

#[test]
fn what_asks_in_each_turn_goes_on_with_all_rows_together() {
    let turns = turns(
        "DECLARE x int; BEGIN WHILE a < 5 LOOP SELECT max(id) INTO x FROM t WHERE id > a; \
         a := x; END LOOP; RETURN a; END",
    );
    assert_eq!(turns.kept, FixpointRows::Last);
    let parts = &turns.step.left.parts;
    let [
        SimpleQueryStatement::For(each),
        SimpleQueryStatement::Filter(_),
        ..,
    ] = parts.as_slice()
    else {
        panic!("{parts:?}");
    };
    assert_eq!(each.list.kind, ExprKind::Variable(turns.newest));
}

#[test]
fn what_goes_out_of_nothing_is_refused() {
    for (body, why) in [
        (
            "BEGIN EXIT; END",
            "EXIT cannot be used outside a loop, unless it has a label",
        ),
        (
            "<<b>> BEGIN EXIT; END",
            "EXIT cannot be used outside a loop, unless it has a label",
        ),
        (
            "BEGIN CONTINUE WHEN a > 1; END",
            "CONTINUE cannot be used outside a loop",
        ),
        (
            "BEGIN LOOP EXIT x; END LOOP; END",
            "there is no label \"x\" attached to any block or loop enclosing this statement",
        ),
        (
            "<<b>> BEGIN LOOP CONTINUE b; END LOOP; END",
            "block label \"b\" cannot be used in CONTINUE",
        ),
        (
            "<<b>> BEGIN RETURN 1; END c",
            "end label \"c\" differs from block's label \"b\"",
        ),
        (
            "BEGIN LOOP NULL; END LOOP q; END",
            "end label \"q\" specified for unlabeled block",
        ),
        ("BEGIN RETURN 1..2; END", "syntax error at or near \"..\""),
        (
            "BEGIN FOR nope IN SELECT 1 LOOP NULL; END LOOP; END",
            "loop variable of loop over rows must be a record variable or list of scalar variables",
        ),
    ] {
        assert_eq!(refused(body), why, "{body}");
    }
}

#[test]
fn what_is_left_by_its_name_goes_on_after_it() {
    for body in [
        "<<b>> BEGIN IF a > 1 THEN EXIT b; END IF; a := 7; END b",
        "<<b>> BEGIN LOOP EXIT b WHEN a > 1; a := 7; END LOOP; END",
        "BEGIN <<outer>> LOOP LOOP CONTINUE outer WHEN a > 1; EXIT outer; END LOOP; END LOOP \
         outer; END",
        "BEGIN CASE 2 WHEN 1 THEN LOOP EXIT WHEN a > 1; END LOOP; WHEN 2 THEN a := 1; END \
         CASE; END",
    ] {
        let told = called(body);
        // Who leaves without a value comes to the end.
        assert!(told.contains("'2F005'"), "{body}: {told}");
    }
}

#[test]
fn a_record_is_read_where_a_turn_has_it() {
    let body = |before: &str| {
        of(&format!(
            "DECLARE r record; BEGIN FOR i IN 1..2 LOOP {before} FOR r IN SELECT id FROM t LOOP \
             NULL; END LOOP; a := a + r.id; END LOOP; RETURN a; END"
        ))
    };
    let _read = Host::of(&[&body("")]);
    // It is not carried on from the turn before.
    let why = Host::of(&[]).refused(&body("a := r.id;"));
    assert_eq!(why, "missing FROM-clause entry for table \"r\"");
}
