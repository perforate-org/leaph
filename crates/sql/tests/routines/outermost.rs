//! Queries that are statements of their own and call functions which do something to a table.

use std::collections::BTreeSet;

use leaph_gql::type_check::Type;
use leaph_sql::{Calls, Effect, Lowered, Parsed, Source, Verb, type_name};

use super::after::told;
use super::{Host, Tables, printed};

const ADD: &str = "CREATE FUNCTION add(a int) RETURNS int LANGUAGE plpgsql AS $$
    BEGIN INSERT INTO log VALUES (a, 'x'); RETURN a + 1; END $$";

const QUIET: &str = "CREATE FUNCTION quiet(a int) RETURNS void STRICT LANGUAGE plpgsql AS $$
    BEGIN UPDATE log SET name = 'y' WHERE id = a; END $$";

const SEVERAL: &str = "CREATE FUNCTION several(a int) RETURNS SETOF int LANGUAGE plpgsql AS $$
    BEGIN FOR i IN 1..a LOOP INSERT INTO log VALUES (i, 'x'); RETURN NEXT i; END LOOP; END $$";

const COUNTED: &str = "CREATE FUNCTION counted() RETURNS int LANGUAGE plpgsql AS $$
    DECLARE n int; BEGIN SELECT count(*) INTO n FROM log; RETURN n; END $$";

/// What `sql` does, where the host has all of these.
fn calls(sql: &str) -> Calls {
    match Host::of(&[ADD, QUIET, SEVERAL, COUNTED]).lowered(sql) {
        Ok(Lowered::Calls(calls)) => *calls,
        other => panic!("{sql}: {other:?}"),
    }
}

/// The same, each step told.
fn steps(sql: &str) -> Vec<String> {
    let calls = calls(sql);
    let given = calls.given().map(|given| {
        let fields = given.fields().join(",");
        format!("{} -> [{fields}]", printed(given.statement().clone()))
    });
    let stages = calls.stages().iter().map(told);
    let answer = printed(calls.answer().statement().clone());
    let steps = given.into_iter().chain(stages).chain([answer]);
    steps.map(|step| step.replace('\u{1}', "'")).collect()
}

/// What each step of `sql` does to what, and nothing of how.
fn outline(sql: &str) -> Vec<String> {
    let calls = calls(sql);
    let stages = calls.stages().iter().map(told);
    let stages = stages.map(|step| step.split(" [").next().unwrap_or_default().to_owned());
    let stages = stages.map(|step| {
        if step.starts_with('[') {
            "reckon".to_owned()
        } else {
            step
        }
    });
    stages.collect()
}

/// What SQL calls the type of a value.
fn called(of: &Type) -> String {
    match of {
        Type::Scalar(of) => type_name(of).expect("a name"),
        Type::NonNull(inner) => called(inner),
        Type::Union(_)
        | Type::TypedList(_)
        | Type::Unknown
        | Type::Never
        | Type::Node(_)
        | Type::Edge(_)
        | Type::Path(_)
        | Type::Record(_) => format!("{of:?}"),
    }
}

fn refused(sql: &str) -> String {
    Host::of(&[ADD, QUIET, SEVERAL, COUNTED]).refused(sql)
}

const ADDS_ONE: &str =
    r#"add log [] FOR __row IN $__rows INSERT (:"log" {id: CAST(1 AS INT32), name: 'x'}) -> []"#;

#[test]
fn a_query_of_no_table_calls_once() {
    let one =
        r#"[] {"own.'1": CASE WHEN TRUE THEN CAST(CAST(1 AS INT32) + 1 AS INT32) ELSE NULL END}"#;
    assert_eq!(
        steps("SELECT add(1)"),
        [
            ADDS_ONE,
            one,
            r#"FOR __row IN $__rows LET "own.'1" = __row."own.'1" RETURN "own.'1" AS add"#,
        ]
    );
    // What reads what it gives is computed last.
    assert_eq!(
        steps("SELECT add(1) * 2 AS x, 'a'"),
        [
            ADDS_ONE,
            one,
            r#"FOR __row IN $__rows LET "own.'1" = __row."own.'1" RETURN CAST("own.'1" * 2 AS INT32) AS x, 'a' AS "?column?""#,
        ]
    );
    // One that reads sees what those before it did, and nothing of those after it.
    assert_eq!(
        outline("SELECT counted(), add(1), counted(), quiet(2)"),
        [
            "look",
            "add log",
            "reckon",
            "look",
            "reckon",
            "change where own.'c2.'$",
            "reckon"
        ]
    );
    // A query of its own sees none of it.
    assert_eq!(
        outline("SELECT add(1), (SELECT count(*) FROM log)"),
        ["look", "add log", "reckon"]
    );
}

#[test]
fn a_query_of_tables_calls_for_each_of_its_rows() {
    assert_eq!(
        steps("SELECT t.*, add(id + 1), name AS n FROM t WHERE id > 2 ORDER BY n LIMIT 3"),
        [
            r#"MATCH (t:t) WHERE t.id > 2 RETURN t.id AS id, t.name AS name, t.id AS "'2", t.name AS n ORDER BY n LIMIT 3 -> [own.'g0,own.'g1,own.'g2,own.'g3]"#,
            r#"[own.'g2] {"own.'c1.'$0": CAST("own.'g2" + 1 AS INT32)}"#,
            r#"add log [own.'c1.'$0] FOR __row IN $__rows LET "own.'c1.'$0" = __row."own.'c1.'$0" INSERT (:"log" {id: numeric_nearest("own.'c1.'$0"), name: 'x'}) -> []"#,
            r#"[own.'c1.'$0] {"own.'3": CASE WHEN TRUE THEN CAST("own.'c1.'$0" + 1 AS INT32) ELSE NULL END}"#,
            r#"FOR __row IN $__rows LET "own.'3" = __row."own.'3", "own.'g0" = __row."own.'g0", "own.'g1" = __row."own.'g1", "own.'g3" = __row."own.'g3" RETURN "own.'g0" AS id, "own.'g1" AS name, "own.'3" AS add, "own.'g3" AS n"#,
        ]
    );
    for (sql, given) in [
        // Of a group there is no less than what is given.
        (
            "SELECT name, add(count(*)::int + 1) FROM t GROUP BY name",
            r#"MATCH (t:t) RETURN t.name AS name, CAST(CAST(COUNT(*) AS INT32) + 1 AS INT32) AS "'2" GROUP BY t.name"#,
        ),
        // Of each row it is its columns: the rest may be an error where nothing is called.
        (
            "SELECT CASE WHEN id > 1 THEN add(7 / (id - 1)) END FROM t",
            r#"MATCH (t:t) RETURN t.id AS "'2", t.id AS "'3""#,
        ),
        (
            "SELECT add(1) WHERE EXISTS (SELECT 1 FROM t)",
            r#"CALL { MATCH (__t0_t:t) LIMIT 1 RETURN COUNT(*) AS __q0 } FILTER WHERE __q0 > 0 RETURN NULL AS "'1""#,
        ),
        (
            "SELECT add(x) FROM (VALUES (1), (2)) v(x)",
            r#"FOR __d0 IN [{column1: 1}, {column1: 2}] RETURN __d0.column1 AS "'2""#,
        ),
        (
            "SELECT add(generate_series(1, 3))",
            r#"FOR __d0 IN generate_series(1, 3) LET __d0_0 = __d0 RETURN __d0_0 AS "'2""#,
        ),
    ] {
        let calls = calls(sql);
        let found = calls.given().expect("what is given");
        assert_eq!(*found.source(), Source::Own, "{sql}");
        let found = printed(found.statement().clone()).replace('\u{1}', "'");
        assert_eq!(found, given, "{sql}");
    }
    // The tables of the system are only read before.
    let of_system = calls("SELECT add(length(relname)) FROM pg_class");
    let given = of_system.given().expect("what is given");
    assert_eq!(*given.source(), Source::System);
}

#[test]
fn a_query_may_be_of_the_rows_that_a_function_gives() {
    assert_eq!(
        steps("SELECT * FROM add(1)").last().expect("an answer"),
        r#"FOR __row IN $__rows LET "own.'1" = __row."own.'1" CALL { RETURN "own.'1" AS __d0_0 } RETURN __d0_0 AS add"#
    );
    assert_eq!(
        steps("SELECT x + 1 AS y FROM several(3) AS x WHERE x > 1 ORDER BY x DESC")
            .last()
            .expect("an answer"),
        r#"FOR __row IN $__rows LET "own.'1" = __row."own.'1" FOR __d0 IN "own.'1" FILTER WHERE __d0.c0 > 1 RETURN CAST(__d0.c0 + 1 AS INT32) AS y ORDER BY __d0.c0 DESC"#
    );
}

#[test]
fn a_host_knows_what_such_a_query_is() {
    let host = Host::of(&[ADD, COUNTED]);
    let parsed = Parsed::with_views(
        "SELECT add($1), name, $2::text || 'a' FROM t WHERE id > $3",
        &host,
    );
    let parsed = parsed.expect("it is read");
    assert_eq!(parsed.verb(), Verb::Select);
    assert_eq!(parsed.effect(), Effect::Writes);
    assert!(parsed.returns());
    let shape = parsed.shape(&Tables).expect("a shape");
    let types = shape
        .parameters
        .iter()
        .map(|(name, of)| format!("{name} {}", called(of)));
    assert_eq!(
        types.collect::<Vec<_>>(),
        ["1 integer", "2 text", "3 integer"]
    );
    let columns = shape
        .columns
        .iter()
        .map(|one| format!("{} {}", one.name, called(&one.value_type)));
    assert_eq!(
        columns.collect::<Vec<_>>(),
        ["add integer", "name text", "?column? text"]
    );
    // What the stages read says which rows may have their turns at once.
    let none = BTreeSet::new();
    assert_eq!(*calls("SELECT add(id) FROM t").looks_at(), none);
    let both = ["log", "t"].map(str::to_owned).into();
    assert_eq!(*calls("SELECT counted(), add(id) FROM t").looks_at(), both);
    assert_eq!(calls("SELECT add(1), add(2)").columns(), ["add", "add"]);
}

#[test]
fn what_would_see_too_much_or_too_little_is_refused() {
    for sql in [
        "SELECT DISTINCT add(id) FROM t",
        "SELECT add(id) AS name FROM t ORDER BY name",
        "SELECT add(id) FROM t ORDER BY 1",
        "SELECT t.*, add(id) FROM t ORDER BY 1",
        "SELECT id, add(id) FROM t GROUP BY id, 2",
        "SELECT add(id) FROM t WHERE add(id) > 1",
        "SELECT sum(add(id)) FROM t",
        "SELECT * FROM add(1), t",
        "SELECT * FROM t, add(1)",
        "SELECT * FROM add(1) JOIN t ON true",
        "SELECT (SELECT count(*) FROM log) FROM add(1)",
        "SELECT (SELECT add(1))",
        "SELECT add(1) UNION SELECT 2",
        "SELECT add(1), several(2)",
        "WITH a AS (INSERT INTO log VALUES (1, 'x') RETURNING id) SELECT add(id) FROM a",
    ] {
        let why = refused(sql);
        assert!(
            why.starts_with("this function is not supported yet"),
            "{sql}: {why}"
        );
    }
    // A number before is known before.
    assert_eq!(
        calls("SELECT id, add(id) FROM t ORDER BY 1, t.name").columns(),
        ["id", "add"]
    );
}
