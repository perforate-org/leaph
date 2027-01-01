//! Names in schemas other than `public`.

use leaph_gql::ast::{Enumeration, Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{
    Constraint, CreateIndex, OnExisting, OnMissing, Part, Relation, Rule, SchemaChange, TypeChange,
};
use leaph_sql::{Lowered, Naming, Parsed, Place, Placed, SqlError, Verb, View, Views};

/// A host that has these, asked by somebody who looks in the schema `shop` before `public`.
const THERE: &[&str] = &[
    "shop.item",
    "item",
    "pay",
    "shop.mood",
    "glad",
    "shop.cheap",
    "shop.no",
    "shop.Odd One",
];

struct Host;

impl Views for Host {
    fn view(&self, name: &str) -> Option<View> {
        // What it keeps says the schema of all that is not of the first.
        let query = "SELECT i.id FROM shop.item i JOIN item o ON i.id = o.id";
        (name == "shop.cheap").then(|| View::new(query.to_owned(), vec!["id".to_owned()]))
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        let is_there = THERE.contains(&name);
        is_there.then(|| Enumeration::new(name.to_owned(), vec!["ok".to_owned()]))
    }

    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        let within = Place::Host(Placed::within("shop", name));
        match schema {
            Some("public") => Place::Host(Placed::own(name)),
            Some("shop") => within,
            Some("gone") => Place::Nowhere,
            Some(_) => Place::Graph,
            None if naming == Naming::New || THERE.contains(&&*format!("shop.{name}")) => within,
            None if THERE.contains(&name) => Place::Host(Placed::own(name)),
            None if name == "nothing" => Place::Nowhere,
            None => within,
        }
    }
}

impl PropertySchema for Host {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        let id = ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        };
        vec![("id".to_owned(), id, true)]
    }

    fn node_labels(&self) -> Vec<String> {
        THERE.iter().map(|&name| name.to_owned()).collect()
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

fn parsed(sql: &str) -> Parsed {
    Parsed::with_views(sql, &Host).unwrap_or_else(|error| panic!("{sql}: {error}"))
}

/// What `sql` does to the schema.
fn change(sql: &str) -> SchemaChange {
    match parsed(sql).lower(&Host) {
        Ok(Lowered::Schema(change)) => change,
        other => panic!("{sql}: {other:?}"),
    }
}

/// The tables that `sql` names.
fn tables(sql: &str) -> Vec<String> {
    let read = parsed(sql);
    if let Err(error) = read.lower(&Host) {
        panic!("{sql}: {error}");
    }
    read.mentions().tables().map(str::to_owned).collect()
}

#[test]
fn a_table_is_looked_for_where_the_host_says() {
    for (sql, wanted) in [
        ("SELECT id FROM item", &["shop.item"][..]),
        ("SELECT item.id FROM shop.item", &["shop.item"]),
        ("SELECT shop.item.id FROM shop.item", &["shop.item"]),
        ("SELECT i.id FROM ONLY shop.item AS i", &["shop.item"]),
        ("SELECT public.item.id FROM public.item", &["item"]),
        ("SELECT pay.id FROM pay", &["pay"]),
        (
            "SELECT \"Odd One\".id FROM shop.\"Odd One\"",
            &["shop.Odd One"],
        ),
        ("SELECT id FROM cheap", &["item", "shop.item"]),
        ("SELECT cheap.id FROM shop.cheap", &["item", "shop.item"]),
        (
            "WITH item AS (SELECT 1 AS id) SELECT item.id FROM item",
            &[],
        ),
        (
            "WITH nothing AS (SELECT 1 AS id) SELECT nothing.id FROM nothing",
            &[],
        ),
        (
            "WITH RECURSIVE nothing AS (SELECT 1 AS id UNION \
             SELECT nothing.id FROM nothing) SELECT id FROM nothing AS n",
            &[],
        ),
        ("UPDATE item SET id = 2 WHERE item.id = 1", &["shop.item"]),
        ("DELETE FROM shop.item WHERE item.id = 1", &["shop.item"]),
        (
            "INSERT INTO item (id) VALUES (1) RETURNING item.id",
            &["shop.item"],
        ),
        (
            "INSERT INTO shop.item AS i (id) VALUES (1) RETURNING i.id",
            &["shop.item"],
        ),
        ("SELECT relname FROM pg_catalog.pg_class", &[]),
    ] {
        assert_eq!(tables(sql), wanted, "{sql}");
    }
}

#[test]
fn nothing_is_read_where_there_is_nothing() {
    for (sql, whole) in [
        ("SELECT id FROM gone.item", "gone.item"),
        ("SELECT id FROM nothing", "nothing"),
        ("INSERT INTO gone.item (id) VALUES (1)", "gone.item"),
        ("UPDATE nothing SET id = 1", "nothing"),
        ("DELETE FROM gone.item", "gone.item"),
        ("GRANT SELECT ON gone.item TO me", "gone.item"),
        ("DROP TABLE nothing", "nothing"),
    ] {
        match Parsed::with_views(sql, &Host) {
            Err(SqlError::UnknownTable(name)) => assert_eq!(name, whole, "{sql}"),
            other => panic!("{sql}: {other:?}"),
        }
    }
    // What is of no schema of the host's may be of a graph.
    assert!(Parsed::with_views("SELECT id FROM other.item", &Host).is_ok());
}

#[test]
fn a_column_goes_by_the_name_of_its_type_in_the_schema() {
    for sql in ["SELECT 'ok'::shop.mood", "SELECT 'ok'::mood"] {
        let lowered = parsed(sql).lower(&Host);
        let Ok(Lowered::Gql { columns, .. }) = lowered else {
            panic!("{sql}: {lowered:?}");
        };
        assert_eq!(columns, ["mood"], "{sql}");
    }
}

#[test]
fn a_column_is_of_the_table_that_has_its_schema() {
    for sql in [
        "SELECT public.item.id FROM shop.item",
        "SELECT shop.item.id FROM public.item",
        "SELECT shop.i.id FROM shop.item i",
        "SELECT sho.item.id FROM shop.item",
    ] {
        assert!(parsed(sql).lower(&Host).is_err(), "{sql}");
    }
    let read = Parsed::with_views("SELECT id FROM elsewhere.item", &Host);
    assert!(
        read.unwrap().mentions().tables().next().is_none(),
        "a graph"
    );
    for sql in [
        "CREATE TABLE elsewhere.t (id INT)",
        "CREATE TABLE pg_catalog.t (id INT)",
        "DROP TABLE a.b.c",
    ] {
        assert!(Parsed::with_views(sql, &Host).is_err(), "{sql}");
    }
}

#[test]
fn what_is_made_goes_where_the_host_puts_it() {
    let SchemaChange::CreateTable(table) = change(
        "CREATE TABLE pay (id INT PRIMARY KEY, m mood, g shop.mood[], n INT REFERENCES pay (id), \
         k INT DEFAULT nextval('no'), CHECK (m <> 'ok'::mood))",
    ) else {
        panic!("no table");
    };
    assert_eq!(table.name(), "shop.pay");
    let of_type = |at: usize| format!("{:?}", table.columns()[at].value_type());
    assert!(of_type(1).contains("shop.mood"), "{}", of_type(1));
    assert!(of_type(2).contains("shop.mood"), "{}", of_type(2));
    let whole = format!("{table:?}");
    assert!(whole.contains("\"shop.no\""), "{whole}");
    assert!(whole.contains("m <> 'ok'::shop.mood"), "{whole}");
    let mut rules = table.constraints().iter().map(Constraint::rule);
    let is_own = |rule: &Rule| matches!(rule, Rule::References(of) if of.table() == "shop.pay");
    assert!(rules.any(is_own), "{whole}");
    let SchemaChange::CreateTable(table) = change("CREATE TABLE public.pay (m glad)") else {
        panic!("no table");
    };
    assert_eq!(table.name(), "pay");
}

#[test]
fn a_sequence_is_asked_where_it_is() {
    for (sql, names) in [
        ("SELECT currval('no')", "[\"shop.no\"]"),
        ("SELECT currval('no'::regclass)", "[\"shop.no\"]"),
        ("SELECT currval('pay')", "[\"pay\"]"),
        ("SELECT currval('public.no')", "[\"public.no\"]"),
        (
            "SELECT currval(pg_get_serial_sequence('item', 'id'))",
            "[\"shop.item\", \"id\"]",
        ),
        (
            "SELECT currval('\"Odd One\"')",
            "[\"shop.\\\"Odd One\\\"\"]",
        ),
    ] {
        let whole = format!("{:?}", parsed(sql).recalls());
        assert!(whole.contains(names), "{sql}: {whole}");
    }
}

#[test]
fn what_a_host_keeps_of_a_view_says_where_all_is() {
    let sql = "CREATE VIEW v AS SELECT i.id FROM item i, pay, public.item WHERE 'ok'::mood = \
               'ok'::mood AND 'ok'::glad = 'ok'::glad";
    let SchemaChange::CreateView(view) = change(sql) else {
        panic!("no view");
    };
    assert_eq!(view.name(), "shop.v");
    assert_eq!(
        view.query(),
        "SELECT i.id FROM shop.item i, pay, public.item WHERE 'ok'::shop.mood = \
         'ok'::shop.mood AND 'ok'::glad = 'ok'::glad"
    );
    let sql = "SELECT id FROM item, pay, shop.no";
    let whole = "SELECT id FROM shop.item, public.pay, shop.no";
    assert_eq!(parsed(sql).mentions().qualified(sql), whole);
}

#[test]
fn an_index_is_beside_its_table() {
    let SchemaChange::CreateIndex(index) = change("CREATE INDEX found ON shop.item (id)") else {
        panic!("no index");
    };
    assert_eq!(CreateIndex::table(&index), "shop.item");
    let SchemaChange::DropIndex(dropped) = change("DROP INDEX shop.found, public.other") else {
        panic!("no index");
    };
    assert_eq!(dropped.names(), ["shop.found", "other"]);
}

#[test]
fn a_schema_is_made_and_dropped() {
    let SchemaChange::CreateSchema(made) = change("CREATE SCHEMA IF NOT EXISTS \"Shop\"") else {
        panic!("no schema");
    };
    assert_eq!((made.name(), made.existing()), ("Shop", OnExisting::Keep));
    let SchemaChange::DropSchema(dropped) = change("DROP SCHEMA IF EXISTS a, b CASCADE") else {
        panic!("no schema");
    };
    assert_eq!(dropped.names(), ["a", "b"]);
    assert_eq!(dropped.missing(), OnMissing::Ignore);
    for (sql, verb) in [
        ("CREATE SCHEMA a", Verb::CreateSchema),
        ("ALTER SCHEMA a RENAME TO b", Verb::AlterSchema),
        ("DROP SCHEMA a", Verb::DropSchema),
    ] {
        assert_eq!(parsed(sql).verb(), verb, "{sql}");
        assert!(sql.starts_with(&verb.to_string()), "{verb}");
    }
    for sql in [
        "CREATE SCHEMA a AUTHORIZATION me",
        "CREATE SCHEMA a CREATE TABLE t (id INT)",
        "DROP SCHEMA a.b",
        "ALTER SCHEMA a SET SCHEMA b",
    ] {
        assert!(Parsed::with_views(sql, &Host).is_err(), "{sql}");
    }
}

#[test]
fn names_move_to_another_schema() {
    for (sql, of, name, part, to) in [
        (
            "ALTER TABLE item SET SCHEMA public",
            Relation::Table,
            "shop.item",
            Part::Schema,
            "public",
        ),
        (
            "ALTER TABLE IF EXISTS shop.item SET SCHEMA b",
            Relation::Table,
            "shop.item",
            Part::Schema,
            "b",
        ),
        (
            "ALTER VIEW cheap SET SCHEMA b",
            Relation::View,
            "shop.cheap",
            Part::Schema,
            "b",
        ),
        (
            "ALTER SEQUENCE no SET SCHEMA b",
            Relation::Sequence,
            "shop.no",
            Part::Schema,
            "b",
        ),
        (
            "ALTER SCHEMA shop RENAME TO b",
            Relation::Schema,
            "shop",
            Part::Whole,
            "b",
        ),
        (
            "ALTER TABLE item RENAME TO thing",
            Relation::Table,
            "shop.item",
            Part::Whole,
            "thing",
        ),
    ] {
        let SchemaChange::Rename(renamed) = change(sql) else {
            panic!("{sql}");
        };
        assert_eq!(renamed.relation(), of, "{sql}");
        assert_eq!((renamed.name(), renamed.to()), (name, to), "{sql}");
        assert_eq!(*renamed.part(), part, "{sql}");
    }
    let SchemaChange::AlterType(altered) = change("ALTER TYPE mood SET SCHEMA b") else {
        panic!("no type");
    };
    assert_eq!(altered.name(), "shop.mood");
    assert_eq!(*altered.change(), TypeChange::Move("b".to_owned()));
}

#[test]
fn a_host_of_one_schema_has_no_other() {
    assert!(Parsed::of("CREATE TABLE public.t (id INT)").is_ok());
    for sql in ["CREATE TABLE shop.t (id INT)", "SELECT 'ok'::shop.mood"] {
        assert!(Parsed::of(sql).is_err(), "{sql}");
    }
    for (sql, said) in [
        (
            "CREATE TABLE gone.t (id INT)",
            "schema \"gone\" does not exist",
        ),
        (
            "CREATE VIEW gone.v AS SELECT 1",
            "schema \"gone\" does not exist",
        ),
    ] {
        let refused = Parsed::with_views(sql, &Host).map(|_| ());
        let refused = refused.expect_err(sql);
        assert_eq!(refused.to_string(), said, "{sql}");
    }
    let nowhere = SqlError::NoSchema(None).to_string();
    assert_eq!(nowhere, "no schema has been selected to create in");
    assert!(Parsed::with_views("DROP TABLE gone.t", &Host).is_ok());
    let sql = "SELECT 'ok'::shop.sad";
    let refused = Parsed::with_views(sql, &Host);
    assert!(matches!(refused, Err(SqlError::NoType { name, .. }) if name == "shop.sad"));
}
