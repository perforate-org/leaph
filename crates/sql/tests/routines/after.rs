//! Triggers that are called once a statement is over, and what their functions do to tables.

use leaph_gql::ast::Statement;
use leaph_sql::Lowered;
use leaph_sql::schema::{
    Act, CreateTrigger, Does, Level, Reckoning, SchemaChange, Series, Stage, Timing, Version,
};

use super::reacting::{of, spelt};
use super::{Host, printed};

/// The trigger `a` that `sql` says the rest of, which calls a function that does what `body` says.
fn made(body: &str, sql: &str) -> CreateTrigger {
    let sql = format!("CREATE TRIGGER a {sql}");
    match Host::of(&[&of(body)]).lowered(&sql) {
        Ok(Lowered::Schema(SchemaChange::CreateTrigger(create))) => *create,
        other => panic!("{body} {sql}: {other:?}"),
    }
}

/// The only one of its series.
pub(super) fn series(made: &CreateTrigger) -> &Series {
    match made.firings() {
        [firing] => match firing.does() {
            Does::Series(series) => series,
            Does::Row(row) => panic!("{row:?}"),
        },
        other => panic!("{other:?}"),
    }
}

fn reckoned(reckoning: &Reckoning) -> String {
    let reads: Vec<_> = reckoning.reads().iter().cloned().collect();
    let value = spelt(reckoning.value());
    format!("[{}] {value}", reads.join(",")).replace('\u{1}', "'")
}

/// What a stage does, on one line.
pub(super) fn told(stage: &Stage) -> String {
    let ask = match stage {
        Stage::Reckon(reckoning) => return reckoned(reckoning),
        Stage::Ask(ask) => ask,
        Stage::Loop(turns) => {
            let stages: Vec<_> = turns.stages().iter().map(told).collect();
            let again = turns.again().replace('\u{1}', "'");
            return format!("while {again} {{ {} }}", stages.join("; "));
        }
    };
    let act = match ask.act() {
        Act::Look => "look".to_owned(),
        Act::Add(label) => format!("add {label}"),
        Act::Change => "change".to_owned(),
    };
    let reads: Vec<_> = ask.reads().iter().cloned().collect();
    let path = ask
        .path()
        .map_or_else(String::new, |path| format!(" where {path}"));
    let gives = ask.gives().iter().map(String::as_str).chain(ask.count());
    let gives: Vec<_> = gives.collect();
    let statement: Statement = ask.statement().clone();
    format!(
        "{act}{path} [{}] {} -> [{}]",
        reads.join(","),
        printed(statement),
        gives.join(",")
    )
    .replace('\u{1}', "'")
}

/// What `f` does for each row after this `event`, where its text says `body`.
fn done(event: &str, body: &str) -> Vec<String> {
    let sql = format!("AFTER {event} ON t FOR EACH ROW EXECUTE FUNCTION f()");
    series(&made(body, &sql))
        .stages()
        .iter()
        .map(told)
        .collect()
}

/// `FOR` each row, of which these fields are read.
pub(super) fn each(fields: &[&str]) -> String {
    let fields = fields.iter().map(|field| match *field {
        "__n" => "__n = __row.__n".to_owned(),
        field => format!("\"{field}\" = __row.\"{field}\""),
    });
    let fields: Vec<_> = fields.collect();
    if fields.is_empty() {
        return "FOR __row IN $__rows".to_owned();
    }
    format!("FOR __row IN $__rows LET {}", fields.join(", "))
}

#[test]
fn a_function_that_changes_nothing_has_nothing_to_do() {
    assert_eq!(done("INSERT", "BEGIN RETURN NULL; END"), [""; 0]);
    assert_eq!(done("DELETE", "BEGIN NEW.id = 1; RETURN OLD; END"), [""; 0]);
    // It may still fail.
    let stages = done(
        "INSERT",
        "BEGIN IF NEW.id < 0 THEN RAISE 'no'; END IF; RETURN NULL; END",
    );
    let [only] = stages.as_slice() else {
        panic!("{stages:?}");
    };
    assert!(only.starts_with("[new.id] LET __p9 = CASE"), "{only}");
    assert!(only.contains("raise_exception('P0001', 'no'"), "{only}");
}

#[test]
fn rows_are_added_for_all_rows_at_once() {
    let add = "INSERT INTO log VALUES (NEW.id, NEW.name);";
    let body = format!("BEGIN {add} RETURN NULL; END");
    let each_row = each(&["new.id", "new.name"]);
    let added = format!(
        "{each_row} INSERT (:\"log\" {{id: numeric_nearest(\"new.id\"), name: \"new.name\"}})"
    );
    assert_eq!(
        done("INSERT", &body),
        [format!("add log [new.id,new.name] {added} -> []")]
    );
    // Where a condition holds, which is worked out before.
    let body = format!("BEGIN IF NEW.id > 3 THEN {add} END IF; RETURN NULL; END");
    assert_eq!(
        done("INSERT", &body),
        [
            "[new.id] LET __p9 = CASE WHEN \"new.id\" > 3 THEN TRUE ELSE FALSE END, \
             __p10 = (NOT __p9) IN {\"own.'1\": __p9} END"
                .to_owned(),
            format!("add log where own.'1 [new.id,new.name] {added} -> []"),
        ]
    );
}

#[test]
fn what_reads_what_there_is_does_not_only_add() {
    for change in [
        "INSERT INTO log SELECT id, name FROM t WHERE id > NEW.id",
        "INSERT INTO log VALUES ((SELECT max(id) FROM log), 'a')",
        #[cfg(feature = "cypher")]
        "INSERT INTO log VALUES (NEW.id, 'a') ON CONFLICT (id) DO NOTHING",
        "UPDATE log SET name = NEW.name WHERE id = NEW.id",
        "UPDATE log SET name = t.name FROM t WHERE log.id = t.id AND t.id = NEW.id",
        "DELETE FROM log WHERE id = NEW.id",
        "DELETE FROM log USING t WHERE log.id = t.id AND t.id = NEW.id",
    ] {
        let body = format!("BEGIN {change}; RETURN NULL; END");
        let made = made(&body, "AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()");
        let series = series(&made);
        let [Stage::Ask(ask)] = series.stages() else {
            panic!("{change}: {series:?}");
        };
        assert_eq!(*ask.act(), Act::Change, "{change}");
        assert!(series.looks_at().contains("log"), "{change}");
    }
}

#[test]
fn what_a_change_returns_is_known_of_each_row() {
    let stages = done(
        "UPDATE",
        "DECLARE n int; BEGIN UPDATE log SET id = id + 1 WHERE name = NEW.name \
         RETURNING id INTO n; IF NOT FOUND THEN INSERT INTO log VALUES (n, OLD.name); END IF; \
         RETURN NULL; END",
    );
    let [changed, computed, added, last] = stages.as_slice() else {
        panic!("{stages:?}");
    };
    let row = each(&["__n", "new.name"]);
    assert_eq!(
        *changed,
        format!(
            "change [__n,new.name] {row} MATCH (\"log\":\"log\") WHERE \"log\".name = \
             \"new.name\" SET \"log\".id = CAST(\"log\".id + 1 AS INT32) RETURN __n AS __r0, \
             \"log\".id AS __r1 -> [own.'2,own.'1]"
        )
    );
    assert!(computed.starts_with("[own.'1,own.'2] LET"), "{computed}");
    assert!(computed.contains("raise_exception('P0003'"), "{computed}");
    let row = each(&["old.name", "own.n"]);
    assert_eq!(
        *added,
        format!(
            "add log where own.'5 [old.name,own.n] {row} INSERT (:\"log\" \
             {{id: numeric_nearest(\"own.n\"), name: \"old.name\"}}) -> []"
        )
    );
    assert!(last.contains("{\"own.'row\": CASE"), "{last}");
}

#[test]
fn what_is_asked_is_asked_for_all_rows_at_once() {
    let stages = done(
        "DELETE",
        "DECLARE n int; BEGIN SELECT count(*) INTO n FROM log WHERE id = OLD.id; n = n + 1; \
         DELETE FROM log WHERE id = n; PERFORM pg_notify('c', OLD.name); RETURN NULL; END",
    );
    let [looked, changed, told] = stages.as_slice() else {
        panic!("{stages:?}");
    };
    assert!(looked.starts_with("look [__n,old.id] FOR"), "{looked}");
    assert!(
        looked.ends_with("+ 1 AS INT32) RETURN __n AS __r0, __p13 AS __r1 -> [own.n]"),
        "{looked}"
    );
    assert!(changed.starts_with("change [own.n] FOR"), "{changed}");
    assert!(told.starts_with("look [__n,old.name] FOR"), "{told}");
    assert!(told.contains("CALL pg_notify('c', \"old.name\")"), "{told}");
    assert!(told.ends_with("RETURN __n AS __r0 -> []"), "{told}");
}

/// What the function does that the trigger `sql` calls, which reads a transition table.
const COPIES: &str = "BEGIN INSERT INTO log SELECT id, name FROM fresh; RETURN NULL; END";

#[test]
fn a_trigger_may_read_all_rows_of_a_statement() {
    for (each_of, level) in [
        ("FOR EACH STATEMENT", Level::Statement),
        ("FOR STATEMENT", Level::Statement),
        ("", Level::Statement),
        ("FOR EACH ROW", Level::Row),
    ] {
        let sql = format!(
            "AFTER INSERT ON t REFERENCING NEW TABLE AS fresh {each_of} EXECUTE FUNCTION f()"
        );
        let made = made(COPIES, &sql);
        assert_eq!((made.timing(), made.level()), (Timing::After, level));
        assert_eq!(made.table_of(Version::New), Some("fresh"));
        assert_eq!(made.table_of(Version::Old), None);
        let series = series(&made);
        assert_eq!(series.tables(), [Version::New]);
        assert_eq!(series.reads(), []);
        let [stage] = series.stages() else {
            panic!("{series:?}");
        };
        let row = each(&[]);
        assert_eq!(
            told(stage),
            format!(
                "change [] {row} CALL {{ FOR __d1 IN $__new_rows \
                 RETURN __d1.id AS __d0_0, __d1.name AS __d0_1 }} INSERT (:\"log\" \
                 {{id: numeric_nearest(__d0_0), name: __d0_1}}) -> []"
            )
        );
    }
}

#[test]
fn a_series_says_what_it_reads() {
    let sql = "AFTER UPDATE OF name ON t FOR EACH ROW WHEN (OLD.id > 1) EXECUTE FUNCTION f()";
    let body = "BEGIN INSERT INTO log VALUES (NEW.id, 'a'); \
                PERFORM 1 FROM t WHERE name = NEW.name; RETURN NULL; END";
    let made = made(body, sql);
    let series = series(&made);
    let when = series.when().map(reckoned);
    assert_eq!(when.as_deref(), Some("[old.id] \"old.id\" > 1"));
    let reads = series.reads().iter();
    let reads: Vec<_> = reads.map(|(of, name)| (*of, name.as_str())).collect();
    let (old, new) = (Version::Old, Version::New);
    assert_eq!(reads, [(old, "id"), (new, "id"), (new, "name")]);
    // What it only adds to is nothing that it looks at.
    let looks: Vec<_> = series.looks_at().iter().cloned().collect();
    assert_eq!(looks, ["t"]);
    assert_eq!(series.tables(), []);
}

#[test]
fn what_no_trigger_after_a_statement_can_be_is_refused() {
    let host = Host::of(&[&of("BEGIN RETURN NULL; END")]);
    for (sql, why) in [
        (
            "INSERT ON t FOR EACH STATEMENT WHEN (NEW.id > 1)",
            "statement trigger's WHEN condition cannot reference column values",
        ),
        (
            "INSERT ON t REFERENCING OLD TABLE AS o",
            "OLD TABLE can only be specified for a DELETE or UPDATE trigger",
        ),
        (
            "DELETE ON t REFERENCING NEW TABLE AS n",
            "NEW TABLE can only be specified for an INSERT or UPDATE trigger",
        ),
        (
            "UPDATE ON t REFERENCING NEW TABLE AS n NEW TABLE AS o",
            "NEW TABLE cannot be specified multiple times",
        ),
        (
            "UPDATE ON t REFERENCING NEW TABLE AS n OLD TABLE AS n",
            "OLD TABLE name and NEW TABLE name cannot be the same",
        ),
        (
            "INSERT OR UPDATE ON t REFERENCING NEW TABLE AS n",
            "transition tables cannot be specified for triggers with more than one event",
        ),
        (
            "UPDATE OF id ON t REFERENCING NEW TABLE AS n",
            "transition tables cannot be specified for triggers with column lists",
        ),
        (
            "UPDATE ON t REFERENCING NEW ROW AS n",
            "ROW variable naming in the REFERENCING clause is not supported",
        ),
    ] {
        let told = host.refused(&format!(
            "CREATE TRIGGER a AFTER {sql} EXECUTE FUNCTION f()"
        ));
        assert!(told.starts_with(why), "{sql}: {told}");
    }
    for (body, why) in [
        (
            "BEGIN SELECT 1; RETURN NULL; END",
            "query has no destination for result data",
        ),
        (
            "BEGIN DELETE FROM log RETURNING id; RETURN NULL; END",
            "query has no destination for result data",
        ),
    ] {
        let told = host.refused(&of(body).replace("f()", "g()"));
        assert!(told.starts_with(why), "{body}: {told}");
    }
}

#[test]
fn what_is_done_to_tables_is_known_before_any_row_is() {
    let doings = |sql: &str| {
        let parsed = leaph_sql::Parsed::of(sql).expect("SQL");
        let doings = parsed.doings().into_iter();
        let doings = doings.map(|one| {
            let set = one.columns().join(",");
            format!("{} {}({set})", one.event().name(), one.table())
        });
        doings.collect::<Vec<_>>().join(" ")
    };
    for (sql, told) in [
        ("SELECT 1", ""),
        ("INSERT INTO t VALUES (1)", "INSERT t()"),
        (
            "UPDATE t SET id = 1, (a, b) = (SELECT 1, 2)",
            "UPDATE t(id,a,b)",
        ),
        ("UPDATE t SET a[1] = 2", "UPDATE t(a)"),
        ("DELETE FROM t", "DELETE t()"),
        (
            "WITH gone AS (DELETE FROM t RETURNING id) INSERT INTO log SELECT id FROM gone",
            "DELETE t() INSERT log()",
        ),
        (
            "MERGE INTO t USING log ON t.id = log.id WHEN MATCHED THEN UPDATE SET name = 'a' \
             WHEN NOT MATCHED THEN INSERT VALUES (log.id)",
            "UPDATE t(name) INSERT t()",
        ),
        #[cfg(feature = "cypher")]
        (
            "INSERT INTO t VALUES (1) ON CONFLICT (id) DO UPDATE SET name = 'a'",
            "INSERT t() UPDATE t(name)",
        ),
    ] {
        assert_eq!(doings(sql), told, "{sql}");
    }
    let body = "BEGIN UPDATE log SET name = NEW.name; RETURN NULL; END";
    let made = made(body, "AFTER INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()");
    let [Stage::Ask(ask)] = series(&made).stages() else {
        panic!("{made:?}");
    };
    let [doing] = ask.doings() else {
        panic!("{ask:?}");
    };
    assert_eq!(
        (doing.table(), doing.columns()),
        ("log", &["name".to_owned()][..])
    );
}

#[test]
fn what_is_for_other_events_and_tables_is_nothing() {
    let add = "INSERT INTO log VALUES (NEW.id, NEW.name);";
    let wanted = done("INSERT", &format!("BEGIN {add} RETURN NULL; END"));
    for body in [
        format!(
            "IF TG_OP = 'DELETE' THEN UPDATE t SET nope = OLD.nope; \
             ELSIF (TG_TABLE_NAME) = 't' AND TG_OP <> 'UPDATE' THEN {add} \
             ELSIF NEW.nope THEN DELETE FROM nope; \
             ELSE IF NEW.nope THEN PERFORM CASE WHEN true THEN 1 ELSE 2 END; ELSE NULL; END IF; \
             END IF;"
        ),
        format!(
            "CASE TG_OP WHEN 'UPDATE', 'DELETE' THEN CASE WHEN NEW.nope THEN NULL; END CASE; \
             WHEN 'INSERT' THEN {add} WHEN 'x' THEN NEW.nope := 1; END CASE;"
        ),
        format!("CASE WHEN TG_OP IN ('UPDATE') OR 'a' = 'b' THEN NULL; ELSE {add} END CASE;"),
        format!("IF NOT (TG_WHEN = 'AFTER') THEN BEGIN DELETE FROM t; END; END IF; {add}"),
        format!("IF TG_OP NOT IN ('UPDATE', 'DELETE') THEN {add} ELSE DELETE FROM t; END IF;"),
    ] {
        let body = format!("BEGIN {body} RETURN NULL; END");
        assert_eq!(done("INSERT", &body), wanted, "{body}");
    }
    // What may be another by then is not known.
    let body = format!(
        "DECLARE tg_op TEXT := NEW.name; BEGIN IF TG_OP = 'INSERT' THEN {add} \
         ELSE DELETE FROM log; END IF; RETURN NULL; END"
    );
    assert!(done("INSERT", &body).len() > 2, "{body}");
}

#[test]
fn what_a_loop_does_is_done_again_and_again() {
    let body = "BEGIN FOR i IN 1..3 LOOP INSERT INTO log VALUES (i, NEW.name); END LOOP; \
                RETURN NULL; END";
    let stages = done("INSERT", body);
    let [before, turns] = stages.as_slice() else {
        panic!("{stages:#?}");
    };
    // What goes on from turn to turn is put down before the first, whatever it is.
    assert_eq!(
        before,
        "[] LET __p12 = (1 <= 3) IN {\"own.'1\": 1, \"own.'5\": __p12} END"
    );
    let added = each(&["new.name", "own.i"]);
    assert_eq!(
        *turns,
        format!(
            "while own.'5 {{ [own.'1] {{\"own.i\": CAST(\"own.'1\" AS INT32)}}; add log \
             [new.name,own.i] {added} INSERT (:\"log\" {{id: numeric_nearest(\"own.i\"), name: \
             \"new.name\"}}) -> []; [own.'1,own.'5] LET __p3 = (\"own.'5\" AND \"own.'1\" <= \
             CAST(3 - 1 AS INT64)), __p4 = CASE WHEN __p3 THEN CAST(\"own.'1\" + 1 AS INT64) \
             ELSE \"own.'1\" END IN {{\"own.'1\": __p4, \"own.'5\": __p3}} END }}"
        )
    );
}

#[test]
fn a_loop_takes_the_rows_that_there_were_before_it() {
    let body = "DECLARE r record; n int := 0; BEGIN FOR r IN SELECT id, name FROM log LOOP \
                UPDATE log SET name = r.name WHERE id = r.id + 1; n := n + 1; END LOOP; \
                INSERT INTO log VALUES (n, 'x'); RETURN NULL; END";
    let stages = done("INSERT", body);
    let [rows, turns, .., last] = stages.as_slice() else {
        panic!("{stages:#?}");
    };
    assert!(rows.starts_with("look [__n] "), "{rows}");
    assert!(
        rows.contains("COLLECT_LIST([{c0: __q0_0, c1: __q0_1}])"),
        "{rows}"
    );
    let row = "{\"own.r'.id\": __p0.c0, \"own.r'.name\": __p0.c1}";
    assert!(turns.contains(row), "{turns}");
    assert!(
        turns.contains("; change [own.r'.id,own.r'.name] "),
        "{turns}"
    );
    assert!(last.starts_with("add log [own.n] "), "{last}");
}

#[test]
fn a_loop_in_a_loop_begins_anew_with_each_turn() {
    let body = "BEGIN FOR i IN 1..2 LOOP FOR j IN i..2 LOOP INSERT INTO log VALUES (j, 'x'); \
                END LOOP; END LOOP; RETURN NULL; END";
    let stages = done("INSERT", body);
    let [_, turns, _] = stages.as_slice() else {
        panic!("{stages:#?}");
    };
    let (before, within) = turns.split_once(" { ").expect("a loop");
    let (begun, within) = within.split_once("; while ").expect("another");
    assert!(before.starts_with("while own."), "{before}");
    let (again, _) = within.split_once(' ').expect("its condition");
    assert!(begun.contains(&format!("\"{again}\": ")), "{begun}");
}

#[test]
fn a_record_is_asked_for_after_the_loop_that_gives_it_a_row() {
    let body = "DECLARE r record; BEGIN FOR i IN 1..3 LOOP SELECT id, name INTO r FROM log \
                WHERE id = i; UPDATE log SET name = 'y' WHERE id = i; END LOOP; \
                INSERT INTO log VALUES (9, r.name); RETURN NULL; END";
    let stages = done("INSERT", body);
    let [_, before, turns, last] = stages.as_slice() else {
        panic!("{stages:#?}");
    };
    assert_eq!(before, "[] {\"own.r'.id\": NULL, \"own.r'.name\": NULL}");
    assert!(turns.contains(",own.r'.id,own.r'.name]; "), "{turns}");
    assert!(last.starts_with("add log [own.r'.name] "), "{last}");
}
