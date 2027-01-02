//! Functions that do something to a table, called by others.

use leaph_sql::Lowered;
use leaph_sql::schema::SchemaChange;

use super::Host;
use super::after::{series, told};
use super::reacting::of;

/// What a trigger does for each new row whose function has this `body`, and may call those that
/// are `declared`.
fn done(declared: &[&str], body: &str) -> Result<Vec<String>, String> {
    let body = of(body);
    let declared: Vec<_> = declared.iter().copied().chain([&*body]).collect();
    let host = Host::of(&declared);
    let sql = "CREATE TRIGGER a AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()";
    match host.lowered(sql) {
        Ok(Lowered::Schema(SchemaChange::CreateTrigger(create))) => {
            Ok(series(&create).stages().iter().map(told).collect())
        }
        Ok(other) => panic!("{body}: {other:?}"),
        Err(why) => Err(why.to_string()),
    }
}

/// The same, each told without what it computes: what it does, when, and what it gives.
fn outline(body: &str) -> Vec<String> {
    let all = done(&[ADD, QUIET, SEVERAL], body).unwrap_or_else(|why| panic!("{body}: {why}"));
    all.iter().map(|one| outlined(one)).collect()
}

fn outlined(one: &str) -> String {
    if let Some(turns) = one.strip_prefix("while ") {
        let (again, stages) = turns.split_once(" { ").expect("its stages");
        let stages: Vec<_> = stages
            .trim_end_matches(" }")
            .split("; ")
            .map(outlined)
            .collect();
        return format!("while {again} {{ {} }}", stages.join("; "));
    }
    let (does, _) = one.split_once('[').expect("what it reads");
    match does.trim() {
        "" => "reckon".to_owned(),
        does => does.to_owned(),
    }
}

/// Why a trigger that calls a function with this `body` is refused.
fn refused(body: &str) -> String {
    let of = of(body);
    let host = Host::of(&[ADD, QUIET, SEVERAL]);
    if let Err(why) = host.lowered(&of) {
        return why.to_string();
    }
    match done(&[ADD, QUIET, SEVERAL], body) {
        Ok(all) => panic!("{body}: {all:#?}"),
        Err(why) => why,
    }
}

const ADD: &str = "CREATE FUNCTION add(a int) RETURNS int LANGUAGE plpgsql AS $$
    BEGIN INSERT INTO log VALUES (a, 'x'); RETURN a + 1; END $$";

const QUIET: &str = "CREATE FUNCTION quiet(a int) RETURNS void STRICT LANGUAGE plpgsql AS $$
    BEGIN PERFORM add(a); IF a > 5 THEN RAISE 'no'; END IF; END $$";

const SEVERAL: &str = "CREATE FUNCTION several(a int) RETURNS SETOF int LANGUAGE plpgsql AS $$
    BEGIN FOR i IN 1..a LOOP INSERT INTO log VALUES (i, 'x'); RETURN NEXT i; END LOOP;
    RETURN QUERY SELECT id FROM t; END $$";

#[test]
fn what_a_called_function_does_is_done_where_it_is_called() {
    for (body, stages) in [
        // In the order in which they are written, each with what it is given.
        (
            "DECLARE x int; BEGIN x := add(NEW.id) + add(2); INSERT INTO log VALUES (x, 'y');
             RETURN NULL; END",
            &[
                "reckon", "add log", "reckon", "add log", "reckon", "reckon", "add log",
            ][..],
        ),
        // One that is given what another gives comes after it.
        (
            "BEGIN PERFORM add(add(1)); RETURN NULL; END",
            &["add log", "reckon", "reckon", "add log", "reckon", "reckon"],
        ),
        // What a query sees is from before.
        (
            "DECLARE x int; BEGIN x := (SELECT count(*) FROM log) + add(1); PERFORM quiet(x);
             RETURN NULL; END",
            &[
                "look",
                "add log",
                "reckon",
                "reckon",
                "reckon",
                "reckon",
                "add log where own.'c2.'$",
                "reckon",
                "reckon",
                "reckon",
            ],
        ),
        // EXISTS computes nothing of what its rows hold.
        (
            "BEGIN PERFORM 1 WHERE EXISTS (SELECT add(1)); RETURN NULL; END",
            &["look"],
        ),
    ] {
        assert_eq!(outline(body), stages, "{body}");
    }
    let all = done(
        &[ADD],
        "DECLARE x int; BEGIN SELECT add(NEW.id) INTO x; INSERT INTO log VALUES (x, 'z');
         RETURN NULL; END",
    );
    assert_eq!(
        all.expect("stages"),
        [
            r#"[new.id] {"own.'c1.a": "new.id"}"#,
            r#"add log [own.'c1.a] FOR __row IN $__rows LET "own.'c1.a" = __row."own.'c1.a" INSERT (:"log" {id: numeric_nearest("own.'c1.a"), name: 'x'}) -> []"#,
            r#"[own.'c1.a] {"own.'1": CASE WHEN TRUE THEN CAST("own.'c1.a" + 1 AS INT32) ELSE NULL END}"#,
            r#"[own.'1] LET __p12 = (TRUE IS NOT NULL) IN {"own.x": CAST("own.'1" AS INT32)} END"#,
            r#"add log [own.x] FOR __row IN $__rows LET "own.x" = __row."own.x" INSERT (:"log" {id: numeric_nearest("own.x"), name: 'z'}) -> []"#,
        ]
    );
}

#[test]
fn a_function_is_called_only_where_its_value_is_asked_for() {
    for (value, reckoned) in [
        (
            "NEW.id > 3 AND add(1) = 2",
            "CASE WHEN CASE WHEN __p9 IS NULL THEN TRUE ELSE __p9 END THEN TRUE ELSE FALSE END",
        ),
        (
            "NEW.id > 3 OR add(1) = 2",
            "CASE WHEN CASE WHEN __p9 THEN FALSE ELSE TRUE END THEN TRUE ELSE FALSE END",
        ),
    ] {
        let body = format!("BEGIN IF {value} THEN PERFORM 1; END IF; RETURN NULL; END");
        let all = done(&[ADD], &body).expect("stages");
        assert!(all[0].contains(reckoned), "{value}: {}", all[0]);
        assert!(
            all[1].starts_with("add log where own.'2 "),
            "{value}: {}",
            all[1]
        );
    }
    // Each branch, and each after the first that is not NULL.
    assert_eq!(
        outline(
            "DECLARE x int; BEGIN
             x := CASE WHEN NEW.id = 1 THEN add(1) ELSE coalesce(NEW.id, add(3)) END;
             INSERT INTO log VALUES (x, 'y'); RETURN NULL; END"
        ),
        [
            "reckon",
            "add log where own.'2",
            "reckon",
            "reckon",
            "add log where own.'6",
            "reckon",
            "reckon",
            "add log",
        ]
    );
    // For a row that there is.
    assert_eq!(
        outline("BEGIN PERFORM add(2) WHERE NEW.id > 1; RETURN NULL; END"),
        ["reckon", "add log where own.'2", "reckon", "reckon"]
    );
    // One that is STRICT, for what is no NULL.
    let strict = done(
        &[ADD, QUIET],
        "BEGIN PERFORM quiet(NEW.id); RETURN NULL; END",
    );
    let strict = strict.expect("stages");
    assert_eq!(
        strict[0],
        r#"[new.id] {"own.'c1.'$": NOT "new.id" IS NULL}"#
    );
    assert!(
        strict[2].starts_with("add log where own.'c1.'$ "),
        "{strict:#?}"
    );
}

#[test]
fn functions_that_do_something_are_called_again_and_again() {
    assert_eq!(
        outline("BEGIN WHILE add(1) < 3 LOOP PERFORM add(1); END LOOP; RETURN NULL; END"),
        [
            "reckon",
            "while own.'1 { add log; reckon; reckon; add log where own.'4; reckon; reckon }",
        ]
    );
    // All of the rows are there before the first is looked at.
    assert_eq!(
        outline(
            "DECLARE x int; BEGIN FOR x IN SELECT * FROM several(3) LOOP PERFORM add(x); END LOOP;
             RETURN NULL; END"
        ),
        [
            "reckon",
            "while own.'c1.'8 { reckon; add log; reckon }",
            "look",
            "look",
            "while own.'7 { reckon; reckon; add log; reckon; reckon }",
            "reckon",
        ]
    );
}

#[test]
fn a_function_that_does_something_is_not_called_everywhere() {
    for body in [
        "BEGIN PERFORM id FROM t WHERE add(id) > 1; RETURN NULL; END",
        "BEGIN PERFORM add(id) FROM t; RETURN NULL; END",
        "BEGIN PERFORM sum(add(1)) FROM t; RETURN NULL; END",
        "BEGIN PERFORM 1 FROM t ORDER BY add(1); RETURN NULL; END",
        "BEGIN BEGIN PERFORM add(1); EXCEPTION WHEN others THEN NULL; END; RETURN NULL; END",
        "BEGIN INSERT INTO log VALUES (add(1), 'x'); RETURN NULL; END",
        "BEGIN UPDATE t SET id = add(1); RETURN NULL; END",
        "BEGIN RAISE 'a %', add(1); RETURN NULL; END",
    ] {
        let why = refused(body);
        assert!(
            why.starts_with("this function is not supported yet"),
            "{body}: {why}"
        );
    }
    let host = Host::of(&[ADD]);
    for sql in [
        "INSERT INTO log VALUES (add(1), 'x')",
        "UPDATE t SET id = add(1)",
        "CREATE INDEX i ON t (add(id))",
    ] {
        let why = host.refused(sql);
        assert!(
            why.starts_with("this function is not supported yet"),
            "{sql}: {why}"
        );
    }
    assert!(
        host.refused("CREATE VIEW v AS SELECT add(1)")
            .starts_with("a view that asks for what differs from one client to the next")
    );
}

#[test]
fn a_function_is_checked_as_it_is_declared() {
    let host = Host::of(&[ADD]);
    for (rest, why) in [
        (
            "RETURNS void LANGUAGE plpgsql AS $$ BEGIN RETURN 1; END $$",
            "RETURN cannot have a parameter in function returning void",
        ),
        (
            "RETURNS void LANGUAGE plpgsql AS $$ BEGIN INSERT INTO nope VALUES (1); END $$",
            "relation \"nope\" does not exist",
        ),
        (
            "RETURNS void LANGUAGE plpgsql AS $$ BEGIN INSERT INTO log VALUES (1, 'x', 3); END $$",
            "INSERT has more expressions than target columns",
        ),
        (
            "RETURNS void LANGUAGE sql AS $$ SELECT 1 $$",
            "this function is not supported yet (at line 1, column 17)",
        ),
        (
            "RETURNS SETOF void LANGUAGE plpgsql AS $$ BEGIN END $$",
            "this function is not supported yet (at line 1, column 40)",
        ),
    ] {
        let sql = format!("CREATE FUNCTION g(a int) {rest}");
        assert_eq!(host.refused(&sql), why, "{sql}");
    }
}
