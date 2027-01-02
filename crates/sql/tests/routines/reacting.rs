//! Triggers.

use leaph_gql::ast::Expr;
use leaph_gql::format::{FormatOptions, format_expr};
use leaph_sql::schema::{
    CreateTrigger, Dependents, Does, Firing, OnMissing, OnView, Reaction, SchemaChange,
    TriggerEvent, Version,
};
use leaph_sql::{Effect, Lowered, Parsed, Verb};

use super::{Host, TWICE};

/// `f()`, which a trigger calls and which does what `body` says.
pub(super) fn of(body: &str) -> String {
    format!("CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $${body}$$")
}

/// The trigger that `sql` makes, which calls [`of`] this `body`.
fn made(body: &str, sql: &str) -> CreateTrigger {
    match Host::of(&[&of(body)]).lowered(sql) {
        Ok(Lowered::Schema(SchemaChange::CreateTrigger(create))) => *create,
        other => panic!("{body} {sql}: {other:?}"),
    }
}

pub(super) fn spelt(expr: &Expr) -> String {
    format_expr(expr, &FormatOptions::default()).expect("GQL has it")
}

/// What is made of a row on this `event` of `t`, where `f` does what `body` says.
fn done(event: &str, body: &str) -> String {
    let sql =
        format!("CREATE TRIGGER a BEFORE {event} ON t FOR EACH ROW EXECUTE FUNCTION f('x', 2)");
    let made = made(body, &sql);
    let [firing] = made.firings() else {
        panic!("{sql}: {made:?}");
    };
    spelt(made_of(firing).value())
}

/// What `firing` makes of a row before it is written.
fn made_of(firing: &Firing) -> &Reaction {
    match firing.does() {
        Does::Row(row) => row,
        Does::Series(series) => panic!("{series:?}"),
    }
}

#[test]
fn what_is_done_to_a_row_is_one_expression() {
    for (event, body, told) in [
        ("INSERT", "RETURN NEW;", "{}"),
        ("INSERT", "RETURN OLD;", "NULL"),
        ("INSERT", "RETURN NULL;", "NULL"),
        ("DELETE", "RETURN OLD;", "{}"),
        ("DELETE", "RETURN NEW;", "NULL"),
        ("DELETE", "RETURN (COALESCE(NEW, OLD));", "{}"),
        ("UPDATE", "RETURN COALESCE(NEW, OLD);", "{}"),
        // Nothing is made of what a row is not any more.
        ("DELETE", "NEW.id := 1; OLD.id := 2; RETURN OLD;", "{}"),
        (
            "UPDATE",
            "NEW.name := now(); RETURN NEW;",
            "LET __f0_s9 = text_written(CAST(CURRENT_TIMESTAMP AS TIMESTAMP WITH TIME ZONE)) \
             IN {name: __f0_s9} END",
        ),
        (
            "UPDATE",
            "NEW.id = OLD.id + 1; NEW.ID = NEW.id * 2; RETURN NEW;",
            "LET __f0_s9 = CAST(\"old.id\" + 1 AS INT32), __f0_s10 = CAST(__f0_s9 * 2 AS INT32) \
             IN {id: __f0_s10} END",
        ),
        (
            "UPDATE",
            "NEW.id = 7; RETURN OLD;",
            "{id: \"old.id\", name: \"old.name\"}",
        ),
        (
            "UPDATE",
            "OLD.id = 7; NEW.id = OLD.id; RETURN NEW;",
            "{id: CAST(7 AS INT32)}",
        ),
        (
            "UPDATE",
            "IF NEW IS DISTINCT FROM OLD THEN NEW.id = 1; END IF; RETURN NEW;",
            "LET __f0_s9 = CASE WHEN is_distinct(\"new.id\", \"old.id\") OR \
             is_distinct(\"new.name\", \"old.name\") THEN TRUE ELSE FALSE END, __f0_s10 = (NOT \
             __f0_s9), __f0_s11 = CASE WHEN __f0_s9 THEN CAST(1 AS INT32) ELSE \"new.id\" END \
             IN {id: __f0_s11} END",
        ),
        (
            "INSERT",
            "IF NEW.id < 0 THEN RETURN NULL; END IF; RETURN NEW;",
            "LET __f0_s9 = CASE WHEN \"new.id\" < 0 THEN TRUE ELSE FALSE END, __f0_s10 = (NOT \
             __f0_s9) IN CASE WHEN CASE WHEN __f0_s9 THEN FALSE WHEN __f0_s10 THEN TRUE ELSE \
             NULL END THEN {} ELSE NULL END END",
        ),
        (
            "INSERT",
            "NEW.id = 1;",
            "CASE WHEN CAST(raise_exception('2F005', 'control reached end of trigger procedure \
             without RETURN', NULL, NULL) AS BOOL) THEN {id: CAST(1 AS INT32)} ELSE NULL END",
        ),
    ] {
        let body = format!("BEGIN {body} END");
        assert_eq!(done(event, &body), told, "{event} {body}");
    }
}

#[test]
fn a_function_is_told_of_the_trigger_that_calls_it() {
    for (told, is) in [
        ("TG_OP", "{name: CAST('UPDATE' AS STRING)}"),
        ("TG_NAME", "{name: CAST('a' AS STRING)}"),
        ("TG_WHEN", "{name: CAST('BEFORE' AS STRING)}"),
        ("TG_LEVEL", "{name: CAST('ROW' AS STRING)}"),
        ("TG_TABLE_NAME", "{name: CAST('t' AS STRING)}"),
        ("TG_RELNAME", "{name: CAST('t' AS STRING)}"),
        ("TG_TABLE_SCHEMA", "{name: CAST('public' AS STRING)}"),
        ("TG_NARGS", "{name: CAST(CAST(2 AS INT32) AS STRING)}"),
        (
            "TG_ARGV[0]",
            "LET __f0_s9 = CAST(['x', '2'] AS LIST<STRING>), __f0_s10 = \
             CAST(array_subscript(__f0_s9, CAST(1 + 0 AS INT32)) AS STRING) IN {name: \
             __f0_s10} END",
        ),
    ] {
        let body = format!("BEGIN NEW.name = {told}; RETURN NEW; END");
        assert_eq!(done("UPDATE", &body), is, "{told}");
    }
}

#[test]
fn a_trigger_says_what_it_is() {
    let sql = "CREATE OR REPLACE TRIGGER a BEFORE INSERT OR UPDATE OF name, \"id\" ON public.t \
               FOR ROW WHEN (NEW.id > 1) EXECUTE PROCEDURE public.f(x, 'Y', 1.5)";
    let made = made("BEGIN NEW.name = 'x'; RETURN NEW; END", sql);
    assert_eq!(
        (made.name(), made.table(), made.function(), made.there()),
        ("a", "t", "f", OnView::Replace)
    );
    assert_eq!(made.when(), Some("NEW.id > 1"));
    assert_eq!(made.arguments(), ["x", "Y", "1.5"]);
    let firings: Vec<_> = made
        .firings()
        .iter()
        .map(|one| (one.event(), one.columns().join(","), made_of(one).reads()))
        .collect();
    let reads = [(Version::New, "id".to_owned())];
    assert_eq!(
        firings,
        [
            (TriggerEvent::Insert, String::new(), &reads[..]),
            (TriggerEvent::Update, "name,id".to_owned(), &reads[..]),
        ]
    );
    for firing in made.firings() {
        assert_eq!(
            spelt(made_of(firing).value()),
            "CASE WHEN \"new.id\" > 1 THEN {name: CAST('x' AS STRING)} ELSE {} END"
        );
    }
    let parsed = Parsed::of(sql).expect("SQL");
    assert_eq!(parsed.verb(), Verb::CreateTrigger);
    assert_eq!(parsed.effect(), Effect::Defines);
    assert_eq!(parsed.mentions().tables().collect::<Vec<_>>(), ["t"]);
    assert_eq!(parsed.mentions().routines().collect::<Vec<_>>(), ["f"]);
}

#[test]
fn a_trigger_is_of_a_table_that_is_there() {
    let host = Host::default();
    for (table, why) in [
        ("doubled", "\"doubled\" is a view"),
        ("nope", "relation \"nope\" does not exist"),
    ] {
        let sql =
            format!("CREATE TRIGGER a BEFORE INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION f()");
        let Err(told) = host.lowered(&sql) else {
            panic!("{sql}");
        };
        assert_eq!(told.to_string(), why);
    }
}

#[test]
fn a_trigger_is_dropped_of_its_table() {
    let host = Host::default();
    for (sql, told) in [
        (
            "DROP TRIGGER a ON s.t",
            ("a", "s.t", OnMissing::Refuse, Dependents::Refuse),
        ),
        (
            "DROP TRIGGER IF EXISTS a ON t CASCADE",
            ("a", "t", OnMissing::Ignore, Dependents::Drop),
        ),
    ] {
        let Ok(Lowered::Schema(SchemaChange::DropTrigger(drop))) = host.lowered(sql) else {
            panic!("{sql}");
        };
        let is = (drop.name(), drop.table(), drop.missing(), drop.dependents());
        assert_eq!(is, told, "{sql}");
        let parsed = Parsed::with_views(sql, &host).expect("SQL");
        assert_eq!(parsed.verb(), Verb::DropTrigger);
    }
    assert_eq!(
        host.refused("DROP TRIGGER a"),
        "syntax error at end of input"
    );
}

/// What is refused of a trigger that does too much.
const TOO_MUCH: &str = "a trigger that does this is not supported yet";

#[test]
fn what_no_trigger_can_be_is_refused() {
    let host = Host::of(&[&of("BEGIN RETURN NEW; END"), TWICE]);
    let row = "ON t FOR EACH ROW";
    for (sql, why) in [
        (
            format!("BEFORE INSERT OR INSERT {row} EXECUTE FUNCTION f()"),
            "duplicate trigger events specified",
        ),
        (
            format!("BEFORE INSERT OR UPDATE {row} WHEN (OLD.id > 1) EXECUTE FUNCTION f()"),
            "INSERT trigger's WHEN condition cannot reference OLD values",
        ),
        (
            format!("BEFORE DELETE {row} WHEN (NEW IS NULL) EXECUTE FUNCTION f()"),
            "DELETE trigger's WHEN condition cannot reference NEW values",
        ),
        (
            format!("BEFORE DELETE {row} WHEN (NEW.* IS NULL) EXECUTE FUNCTION f()"),
            "DELETE trigger's WHEN condition cannot reference NEW values",
        ),
        (
            format!("BEFORE UPDATE {row} WHEN (NEW.id) EXECUTE FUNCTION f()"),
            "argument of WHEN must be type boolean, not type integer",
        ),
        (
            format!("BEFORE UPDATE {row} WHEN (NEW.nope = 1) EXECUTE FUNCTION f()"),
            "column new.nope does not exist",
        ),
        (
            format!("BEFORE UPDATE {row} WHEN (id = 1) EXECUTE FUNCTION f()"),
            "column \"id\" does not exist",
        ),
        (
            format!("BEFORE UPDATE {row} WHEN (sum(NEW.id) = 1) EXECUTE FUNCTION f()"),
            "aggregate functions are not allowed in trigger WHEN conditions",
        ),
        (
            format!("BEFORE UPDATE {row} WHEN (NEW.id = (SELECT 1)) EXECUTE FUNCTION f()"),
            "cannot use subquery in trigger WHEN condition",
        ),
        (
            format!("BEFORE UPDATE {row} WHEN (NEW.id = nextval('s')) EXECUTE FUNCTION f()"),
            TOO_MUCH,
        ),
        (
            format!("BEFORE UPDATE OF nope {row} EXECUTE FUNCTION f()"),
            "column \"nope\" of relation \"t\" does not exist",
        ),
        (
            format!("BEFORE UPDATE OF id, id {row} EXECUTE FUNCTION f()"),
            "column \"id\" specified more than once",
        ),
        (
            "BEFORE UPDATE ON nope FOR EACH ROW EXECUTE FUNCTION g()".to_owned(),
            "relation \"nope\" does not exist",
        ),
        (
            format!("BEFORE UPDATE {row} EXECUTE FUNCTION g()"),
            "function g() does not exist",
        ),
        // That takes a value.
        (
            format!("BEFORE UPDATE {row} EXECUTE FUNCTION twice()"),
            "function twice() does not exist",
        ),
        (
            format!("INSTEAD OF UPDATE {row} EXECUTE FUNCTION f()"),
            TOO_MUCH,
        ),
        (
            "BEFORE UPDATE ON t EXECUTE FUNCTION f()".to_owned(),
            TOO_MUCH,
        ),
        (
            "BEFORE UPDATE ON t FOR EACH STATEMENT EXECUTE FUNCTION f()".to_owned(),
            TOO_MUCH,
        ),
        (
            "BEFORE TRUNCATE ON t EXECUTE FUNCTION f()".to_owned(),
            TOO_MUCH,
        ),
        (
            "BEFORE UPDATE ON t REFERENCING OLD TABLE AS o FOR EACH ROW EXECUTE FUNCTION f()"
                .to_owned(),
            "transition table name can only be specified for an AFTER trigger",
        ),
        (
            format!("BEFORE UPDATE {row} EXECUTE f()"),
            "syntax error at or near \"f\"",
        ),
    ] {
        let told = host.refused(&format!("CREATE TRIGGER a {sql}"));
        assert!(told.starts_with(why), "{sql}: {told}");
    }
}

#[test]
fn a_trigger_is_no_constraint_and_calls_what_returns_one() {
    let host = Host::of(&[&of("BEGIN RETURN NEW; END")]);
    let row = "ON t FOR EACH ROW";
    let sql = format!("CREATE CONSTRAINT TRIGGER a AFTER UPDATE {row} EXECUTE FUNCTION f()");
    assert!(host.refused(&sql).starts_with(TOO_MUCH));
    let one = "CREATE FUNCTION one() RETURNS int LANGUAGE sql AS 'select 1'";
    assert_eq!(
        Host::of(&[one]).refused(&format!(
            "CREATE TRIGGER a BEFORE UPDATE {row} EXECUTE FUNCTION one()"
        )),
        "function one must return type trigger"
    );
}

#[test]
fn what_no_function_of_a_trigger_can_be_is_refused() {
    let host = Host::of(&[&of("BEGIN RETURN NEW; END")]);
    for (sql, why) in [
        (
            "SELECT f()".to_owned(),
            "trigger functions can only be called as triggers",
        ),
        (
            "SELECT * FROM f()".to_owned(),
            "trigger functions can only be called as triggers",
        ),
        (
            "CREATE FUNCTION g() RETURNS trigger LANGUAGE sql AS 'select 1'".to_owned(),
            "SQL functions cannot return type trigger",
        ),
        (
            "CREATE FUNCTION g(a int) RETURNS trigger LANGUAGE plpgsql AS 'begin return new; end'"
                .to_owned(),
            "trigger functions cannot have declared arguments",
        ),
        (
            "CREATE FUNCTION g() RETURNS SETOF trigger LANGUAGE plpgsql AS 'begin return new; \
             end'"
                .to_owned(),
            "this function is not supported yet",
        ),
        (of("BEGIN NEW = OLD; RETURN NEW; END"), TOO_MUCH),
        (of("BEGIN RETURN 1; END"), TOO_MUCH),
        (of("BEGIN RETURN COALESCE(1, NEW); END"), TOO_MUCH),
        (
            of("BEGIN nope = 1; RETURN NEW; END"),
            "\"nope\" is not a known variable",
        ),
    ] {
        let told = host.refused(&sql);
        assert!(told.starts_with(why), "{sql}: {told}");
    }
    // Only a trigger says whether it is called before a row is written.
    for body in [
        "BEGIN NEW.id = (SELECT 1); RETURN NEW; END",
        "BEGIN SELECT 1 INTO NEW.id; RETURN NEW; END",
        "BEGIN DELETE FROM t; RETURN NEW; END",
    ] {
        let sql = "CREATE TRIGGER a BEFORE UPDATE ON t FOR EACH ROW EXECUTE FUNCTION f()";
        let told = Host::of(&[&of(body)]).refused(sql);
        assert!(told.starts_with(TOO_MUCH), "{body}: {told}");
    }
    // What columns there are is for the table of a trigger to say.
    for body in [
        "BEGIN NEW.nope = 1; RETURN NEW; END",
        "BEGIN NEW.id = NEW.nope; RETURN NEW; END",
    ] {
        let sql = "CREATE TRIGGER a BEFORE UPDATE ON t FOR EACH ROW EXECUTE FUNCTION f()";
        assert_eq!(
            Host::of(&[&of(body)]).refused(sql),
            "record \"new\" has no field \"nope\"",
            "{body}"
        );
    }
}
