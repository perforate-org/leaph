//! `ALTER … RENAME`, and `TRUNCATE`: what they name, and what they make of it.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{
    Dependents, Numbering, OnMissing, Part, Relation, Rename, SchemaChange, recalled,
};
use leaph_sql::{Construct, Effect, Lowered, Parsed, SqlError};

/// The tables `Person(Id)` and, of edges, `Knows(Id)`, whose names are not in lower case.
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        labels
            .iter()
            .filter(|label| *label == "Person")
            .map(|_| id())
            .collect()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["Person".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["Knows".to_owned()]
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        Some(label)
            .filter(|label| *label == "Knows")
            .map(|_| id())
            .into_iter()
            .collect()
    }
}

/// The column `Id`.
fn id() -> (String, ValueType, bool) {
    let keyword = Keyword::new("INT32");
    ("Id".to_owned(), ValueType::Int32 { keyword }, true)
}

/// What `sql` does to the schema.
fn change(sql: &str) -> SchemaChange {
    let Lowered::Schema(change) = leaph_sql::lower(sql, &People).unwrap() else {
        panic!("{sql} is no schema change");
    };
    change
}

/// What `sql` gives another name.
fn renamed(sql: &str) -> Rename {
    let SchemaChange::Rename(rename) = change(sql) else {
        panic!("{sql} renames nothing");
    };
    rename
}

#[test]
fn whatever_has_a_name_may_get_another() {
    let column = |name: &str| Part::Column(name.to_owned());
    for (sql, of, name, part, to) in [
        (
            "TABLE person RENAME TO Folk",
            Relation::Table,
            "Person",
            Part::Whole,
            "folk",
        ),
        (
            "TABLE ONLY public.person * RENAME TO \"Folk\"",
            Relation::Table,
            "Person",
            Part::Whole,
            "Folk",
        ),
        (
            "TABLE person RENAME COLUMN id TO no",
            Relation::Table,
            "Person",
            column("Id"),
            "no",
        ),
        (
            "TABLE person RENAME id TO no",
            Relation::Table,
            "Person",
            column("Id"),
            "no",
        ),
        (
            "TABLE knows RENAME x TO y",
            Relation::Table,
            "Knows",
            column("x"),
            "y",
        ),
        (
            "TABLE person RENAME CONSTRAINT a TO b",
            Relation::Table,
            "Person",
            Part::Constraint("a".to_owned()),
            "b",
        ),
        (
            "INDEX public.i RENAME TO j",
            Relation::Index,
            "i",
            Part::Whole,
            "j",
        ),
        (
            "SEQUENCE s RENAME TO t",
            Relation::Sequence,
            "s",
            Part::Whole,
            "t",
        ),
        ("VIEW v RENAME TO w", Relation::View, "v", Part::Whole, "w"),
        (
            "VIEW v RENAME a TO b",
            Relation::View,
            "v",
            column("a"),
            "b",
        ),
        (
            "VIEW v RENAME COLUMN a TO b",
            Relation::View,
            "v",
            column("a"),
            "b",
        ),
    ] {
        let rename = renamed(&format!("ALTER {sql}"));
        assert_eq!(rename.relation(), of, "{sql}");
        assert_eq!((rename.name(), rename.to()), (name, to), "{sql}");
        assert_eq!(rename.part(), &part, "{sql}");
        assert_eq!(rename.missing(), OnMissing::Refuse, "{sql}");
    }
    for kind in ["TABLE", "INDEX", "SEQUENCE", "VIEW"] {
        let sql = format!("ALTER {kind} IF EXISTS a RENAME TO b");
        assert_eq!(renamed(&sql).missing(), OnMissing::Ignore, "{sql}");
        let parsed = Parsed::of(&sql).unwrap();
        assert_eq!(parsed.verb().to_string(), format!("ALTER {kind}"));
        assert_eq!(parsed.effect(), Effect::Defines);
        assert!(!parsed.returns());
        let definition = leaph_gql::ast::GraphTypeDefinition {
            span: leaph_gql::token::Span::DUMMY,
            elements: Vec::new(),
        };
        assert_eq!(change(&sql).alterations(&definition).unwrap(), []);
    }
}

#[test]
fn a_name_is_not_given_to_what_has_none_or_may_not_have_it() {
    for (sql, column) in [
        ("ALTER TABLE person RENAME id TO _id", "_id"),
        ("ALTER TABLE knows RENAME id TO src", "src"),
    ] {
        let why = leaph_sql::lower(sql, &People).unwrap_err();
        assert!(
            matches!(&why, SqlError::ImplicitColumn(name) if name == column),
            "{sql}: {why}"
        );
    }
    assert_eq!(renamed("ALTER TABLE person RENAME id TO src").to(), "src");
    for sql in [
        "ALTER INDEX i RENAME a TO b",
        "ALTER SEQUENCE s RENAME COLUMN a TO b",
    ] {
        let why = Parsed::of(sql).unwrap_err();
        let is_so = matches!(
            why,
            SqlError::Unsupported {
                construct: Construct::Clause,
                ..
            }
        );
        assert!(is_so, "{sql}: {why}");
    }
    for sql in [
        "ALTER TABLE t RENAME",
        "ALTER TABLE t RENAME a b",
        "ALTER VIEW v RENAME CONSTRAINT a TO b",
        "ALTER TABLE t RENAME a TO b, RENAME c TO d",
    ] {
        let why = Parsed::of(sql).unwrap_err();
        assert!(matches!(why, SqlError::Syntax { .. }), "{sql}: {why}");
    }
}

#[test]
fn tables_are_emptied_together() {
    use Dependents::{Drop, Refuse};
    use Numbering::{Continue, Restart};
    for (sql, tables, numbers, dependents) in [
        ("TRUNCATE person", &["Person"][..], Continue, Refuse),
        (
            "TRUNCATE TABLE ONLY public.person *, knows, t",
            &["Person", "Knows", "t"],
            Continue,
            Refuse,
        ),
        ("TRUNCATE a RESTART IDENTITY", &["a"], Restart, Refuse),
        (
            "TRUNCATE a CONTINUE IDENTITY RESTRICT",
            &["a"],
            Continue,
            Refuse,
        ),
        (
            "TRUNCATE a, b RESTART IDENTITY CASCADE",
            &["a", "b"],
            Restart,
            Drop,
        ),
    ] {
        let SchemaChange::Truncate(truncate) = change(sql) else {
            panic!("{sql}");
        };
        assert_eq!(truncate.tables(), tables, "{sql}");
        assert_eq!(
            (truncate.numbers(), truncate.dependents()),
            (numbers, dependents),
            "{sql}"
        );
        let parsed = Parsed::of(sql).unwrap();
        assert_eq!(parsed.verb().to_string(), "TRUNCATE TABLE");
        assert_eq!(parsed.effect(), Effect::Defines);
        assert!(!parsed.returns());
    }
    for sql in [
        "TRUNCATE",
        "TRUNCATE a RESTART",
        "TRUNCATE a CASCADE RESTART IDENTITY",
    ] {
        let why = Parsed::of(sql).unwrap_err();
        assert!(matches!(why, SqlError::Syntax { .. }), "{sql}: {why}");
    }
}

#[test]
fn a_condition_says_the_same_of_a_column_by_another_name() {
    for (condition, names, now) in [
        ("size > 0", ["size", "width"], "width > 0"),
        (
            "(Size > 0 OR size < -1) AND t.size <> public.t.\"size\"",
            ["size", "Big Size"],
            "(\"Big Size\" > 0 OR \"Big Size\" < -1) AND t.\"Big Size\" <> public.t.\"Big Size\"",
        ),
        // Neither a type, a function, a text, a part of a day nor another column.
        (
            "text::text = lower(lower) || 'text' /* text */ AND texts IS NULL",
            ["text", "a\"b"],
            "\"a\"\"b\"::text = lower(lower) || 'text' /* text */ AND texts IS NULL",
        ),
        (
            "text::text = lower(lower) || 'text'",
            ["lower", "user"],
            "text::text = lower(\"user\") || 'text'",
        ),
        (
            "extract(year FROM at) > year + 1",
            ["year", "_y2"],
            "extract(year FROM at) > _y2 + 1",
        ),
        (
            "CASE WHEN a IN (a, 1) THEN b ELSE a END = 'é' || a",
            ["a", "z"],
            "CASE WHEN z IN (z, 1) THEN b ELSE z END = 'é' || z",
        ),
        ("a > 0", ["b", "c"], "a > 0"),
    ] {
        assert_eq!(recalled(condition, names).unwrap(), now, "{condition}");
    }
    for condition in ["", "a > 0 b", "a >"] {
        assert!(recalled(condition, ["a", "b"]).is_err(), "{condition}");
    }
}
