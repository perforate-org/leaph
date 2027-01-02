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

#[test]
fn show() {
    let add = "CREATE FUNCTION add(a int) RETURNS int LANGUAGE plpgsql AS $$ BEGIN INSERT INTO log VALUES (a, 'x'); RETURN a + 1; END $$";
    let quiet = "CREATE FUNCTION quiet(a int) RETURNS void STRICT LANGUAGE plpgsql AS $$ BEGIN PERFORM add(a); IF a > 5 THEN RAISE 'no'; END IF; END $$";
    let some = "CREATE FUNCTION several(a int) RETURNS SETOF int LANGUAGE plpgsql AS $$ BEGIN FOR i IN 1..a LOOP INSERT INTO log VALUES (i, 'x'); RETURN NEXT i; END LOOP; RETURN QUERY SELECT id FROM t; END $$";
    for body in [
        "BEGIN PERFORM add(NEW.id); RETURN NULL; END",
        "DECLARE x int; BEGIN x := add(NEW.id) + add(2); INSERT INTO log VALUES (x, 'y'); RETURN NULL; END",
        "BEGIN IF NEW.id > 3 AND add(1) = 2 THEN PERFORM quiet(NEW.id); END IF; RETURN NULL; END",
        "DECLARE x int; BEGIN FOR x IN SELECT * FROM several(3) LOOP PERFORM add(x); END LOOP; RETURN NULL; END",
        "DECLARE x int; BEGIN x := CASE WHEN NEW.id = 1 THEN add(1) ELSE coalesce(NEW.id, add(3)) END; INSERT INTO log VALUES (x, 'y'); RETURN NULL; END",
        "BEGIN PERFORM id FROM t WHERE add(id) > 1; RETURN NULL; END",
    ] {
        println!("== {body}");
        match done(&[add, quiet, some], body) {
            Ok(all) => {
                for one in all {
                    println!("  {one}");
                }
            }
            Err(why) => println!("  REFUSED {why}"),
        }
    }
}
