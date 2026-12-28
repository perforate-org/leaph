//! `INSERT`, `UPDATE` and `DELETE` that `WITH` names: what they do, and where they may not be.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::{PropertySchema, Type};
use leaph_gql_planner::explain_plan;
use leaph_sql::{Construct, Effect, Misrecursion, Parsed, SqlError, Verb};

/// `person(name, pay)`, and the edges `knows` from one to another.
struct Firm;

impl PropertySchema for Firm {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["person"] {
            return Vec::new();
        }
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let pay = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let columns = [("name", text), ("pay", pay)];
        let columns = columns.map(|(name, value_type)| (name.to_owned(), value_type, false));
        columns.to_vec()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["knows".to_owned()]
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["person".to_owned()])]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// What `sql` does.
fn does(sql: &str) -> String {
    let plan = leaph_sql::plan(sql, &Firm, None);
    explain_plan(&plan.unwrap_or_else(|why| panic!("{sql}: {why}")))
}

/// What `sql` is refused for.
fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &Firm, None).unwrap_err()
}

#[test]
fn a_change_is_made_once_and_what_it_returns_is_read_by_its_name() {
    let done = does(
        "WITH gone AS (DELETE FROM person WHERE pay = 0 RETURNING name) \
         SELECT a.name FROM gone a, gone b",
    );
    assert_eq!(done.matches("Aside __w0 [").count(), 1, "{done}");
    assert_eq!(done.matches("For(").count(), 2, "{done}");
    let made = done.find("Aside").unwrap();
    assert!(made < done.find("For(").unwrap(), "{done}");
}

#[test]
fn changes_are_made_in_order_and_read_those_before_them() {
    let done = does(
        "WITH a AS (UPDATE person SET pay = pay + 1 RETURNING name, pay), \
              b(who) AS (INSERT INTO person (name) SELECT name FROM a RETURNING name) \
         INSERT INTO person (name, pay) SELECT who, 1 FROM b WHERE who IN (SELECT name FROM a)",
    );
    let asides: Vec<_> = done.lines().filter(|line| line.contains("Aside")).collect();
    let [first, second] = asides.as_slice() else {
        panic!("{done}");
    };
    assert!(first.contains("Aside __w0 [NodeScan"), "{done}");
    assert!(
        second.contains("For(") && !second.contains("NodeScan"),
        "{done}"
    );
}

#[test]
fn rows_name_what_was_added_beside_them() {
    let added = "INSERT INTO person (name) VALUES ('a') RETURNING _id";
    let insert = "INSERT INTO knows (src, dst) SELECT _id, _id FROM a";
    let done = does(&format!("WITH a AS ({added}) {insert}"));
    let caught_up = done.find("Current").unwrap();
    assert!(done.find("For(").unwrap() < caught_up, "{done}");
    assert!(caught_up < done.find("NodeScan").unwrap(), "{done}");
    let alone = does("INSERT INTO knows (src, dst) VALUES (1, 2)");
    assert!(!alone.contains("Current"), "{alone}");
}

#[test]
fn a_query_that_with_names_is_read_by_the_changes_beside_it() {
    let done = does(
        "WITH rich AS (SELECT name FROM person WHERE pay > 9), \
              cut AS (UPDATE person p SET pay = 9 FROM rich WHERE p.name = rich.name) \
         SELECT count(*) FROM rich",
    );
    assert_eq!(done.matches("Aside").count(), 1, "{done}");
}

#[test]
fn a_statement_with_changes_writes_and_is_called_what_comes_last() {
    let is = |sql: &str| {
        let parsed = Parsed::of(sql).unwrap();
        (parsed.verb(), parsed.effect(), parsed.returns())
    };
    let gone = "WITH gone AS (DELETE FROM person RETURNING name)";
    let read = is(&format!("{gone} SELECT name FROM gone"));
    assert_eq!(read, (Verb::Select, Effect::Writes, true));
    let added = is(&format!(
        "{gone} INSERT INTO person (name) SELECT name FROM gone"
    ));
    assert_eq!(added, (Verb::Insert, Effect::Writes, false));
    let only_read = is("WITH a AS (SELECT 1) SELECT * FROM a");
    assert_eq!(only_read, (Verb::Select, Effect::Reads, true));
}

#[test]
fn the_columns_have_the_types_of_what_is_returned() {
    let sql = "WITH a(who, much) AS (UPDATE person SET pay = 1 RETURNING name, pay) \
               SELECT who, much FROM a WHERE much > $1";
    let shape = Parsed::of(sql).unwrap().shape(&Firm).unwrap();
    let columns = shape.columns.iter();
    let columns: Vec<_> = columns
        .map(|column| (column.name.as_str(), &column.value_type))
        .collect();
    let declared = Firm.node_property_types(&["person".to_owned()]);
    let declared = declared.iter().map(|(_, of, _)| Type::from_value_type(of));
    let [name, pay] = <[_; 2]>::try_from(declared.collect::<Vec<_>>()).unwrap();
    assert_eq!(columns, [("who", &name), ("much", &pay)]);
    assert_eq!(shape.parameters.get("1"), Some(&pay));
}

#[test]
fn a_change_without_returning_has_no_rows_to_read() {
    let why = refused("WITH a AS (DELETE FROM person) SELECT * FROM a");
    assert!(matches!(&why, SqlError::NoReturning(name) if name == "a"));
    assert_eq!(
        why.to_string(),
        "WITH query \"a\" does not have a RETURNING clause"
    );
}

#[test]
fn a_change_is_named_only_before_a_whole_statement() {
    for sql in [
        "SELECT * FROM (WITH a AS (DELETE FROM person RETURNING name) SELECT * FROM a) b",
        "WITH b AS (WITH a AS (DELETE FROM person RETURNING name) SELECT * FROM a) \
         SELECT * FROM b",
        "INSERT INTO person (name) WITH a AS (DELETE FROM person RETURNING name) \
         SELECT name FROM a",
        "SELECT EXISTS (WITH a AS (DELETE FROM person RETURNING name) SELECT * FROM a)",
    ] {
        let why = refused(sql);
        let construct = Construct::With;
        assert!(
            matches!(why, SqlError::Unsupported { construct: given, .. } if given == construct),
            "{sql}: {why}"
        );
    }
}

#[test]
fn a_change_does_not_read_itself() {
    let why = refused(
        "WITH RECURSIVE a AS (INSERT INTO person (name) SELECT name FROM a RETURNING name) \
         SELECT * FROM a",
    );
    assert!(
        matches!(&why, SqlError::Recursion { name, why, .. }
            if name == "a" && *why == Misrecursion::Changes),
        "{why}"
    );
    // One that does not is as any other, and so is what comes after it.
    let done = does(
        "WITH RECURSIVE a AS (DELETE FROM person RETURNING pay), \
         n(i) AS (SELECT pay FROM a UNION SELECT i - 1 FROM n WHERE i > 0) SELECT i FROM n",
    );
    assert!(
        done.contains("Aside") && done.contains("Fixpoint"),
        "{done}"
    );
}

#[test]
fn a_query_whose_rows_are_drawn_is_asked_once() {
    let drawn = "WITH r AS (SELECT name, random() AS key FROM person)";
    let both = does(&format!(
        "{drawn} SELECT a.key FROM r a JOIN r b ON a.key = b.key"
    ));
    assert_eq!(both.matches("Aside").count(), 1, "{both}");
    assert_eq!(both.matches("CallProcedure").count(), 1, "{both}");
    // One that only reads it stands where it is read.
    let read = does(&format!(
        "{drawn}, s AS (SELECT key FROM r) SELECT a.key FROM s a, s b"
    ));
    assert_eq!(read.matches("Aside").count(), 1, "{read}");
    let parsed = Parsed::of(&format!("{drawn} SELECT key FROM r")).unwrap();
    assert_eq!(parsed.effect(), Effect::Reads);
    let shape = parsed.shape(&Firm).unwrap();
    let float = ValueType::Float64 {
        keyword: Keyword::new("FLOAT64"),
    };
    let [key] = shape.columns.as_slice() else {
        panic!("{:?}", shape.columns);
    };
    assert_eq!(key.value_type, Type::from_value_type(&float));
    let nested = refused(&format!("SELECT * FROM ({drawn} SELECT key FROM r) s"));
    assert!(matches!(
        nested,
        SqlError::Unsupported {
            construct: Construct::With,
            ..
        }
    ));
}

#[test]
fn what_is_drawn_has_a_type() {
    let shape = Parsed::of("SELECT gen_random_uuid(), uuidv7()").unwrap();
    let shape = shape.shape(&Firm).unwrap();
    let uuid = Type::from_value_type(&ValueType::Uuid);
    let columns = shape.columns.iter();
    let columns: Vec<_> = columns
        .map(|column| (column.name.as_str(), &column.value_type))
        .collect();
    assert_eq!(columns, [("gen_random_uuid", &uuid), ("uuidv7", &uuid)]);
    let shape = Parsed::of("SELECT pg_notify($1, $2)").unwrap();
    let shape = shape.shape(&Firm).unwrap();
    let text = Type::from_value_type(&ValueType::String {
        min_length: None,
        max_length: None,
    });
    assert_eq!(shape.columns[0].value_type, text);
    assert_eq!(shape.parameters.len(), 2);
}
