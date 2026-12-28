//! What `COMMENT ON` says, and of what.

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{Commented, SchemaChange};
use leaph_sql::{Effect, Lowered, Parsed, SqlError, Verb};

/// `Person(Id)`, a table whose names are not in lower case.
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        let keyword = Keyword::new("INT32");
        vec![("Id".to_owned(), ValueType::Int32 { keyword }, true)]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["Person".to_owned()]
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

#[test]
fn a_comment_is_on_what_is_declared_by_the_name_that_it_has() {
    let table = || "Person".to_owned();
    let cases = [
        ("TABLE person", Commented::Table(table())),
        ("TABLE public.\"Person\"", Commented::Table(table())),
        (
            "COLUMN person.id",
            Commented::Column {
                table: table(),
                column: "Id".to_owned(),
            },
        ),
        (
            "COLUMN public.person.other",
            Commented::Column {
                table: table(),
                column: "other".to_owned(),
            },
        ),
        (
            "CONSTRAINT Person_Key ON public.person",
            Commented::Constraint {
                table: table(),
                name: "person_key".to_owned(),
            },
        ),
        ("INDEX public.found", Commented::Index("found".to_owned())),
        ("SEQUENCE \"S\"", Commented::Sequence("S".to_owned())),
        ("SCHEMA \"Shop\"", Commented::Schema("Shop".to_owned())),
    ];
    for (on, wanted) in cases {
        for (said, text) in [
            ("'it''s who'", Some("it's who")),
            ("NULL", None),
            ("''", None),
        ] {
            let sql = format!("COMMENT ON {on} IS {said}");
            let Ok(Lowered::Schema(SchemaChange::Comment(comment))) =
                leaph_sql::lower(&sql, &People)
            else {
                panic!("{sql}");
            };
            assert_eq!((comment.on(), comment.text()), (&wanted, text), "{sql}");
        }
    }
}

#[test]
fn a_comment_defines_and_returns_nothing() {
    let parsed = Parsed::of("COMMENT ON TABLE t IS 'x'").unwrap();
    assert_eq!(parsed.verb(), Verb::Comment);
    assert_eq!(parsed.verb().to_string(), "COMMENT");
    assert_eq!(parsed.effect(), Effect::Defines);
    assert!(!parsed.returns());
}

#[test]
fn what_else_is_said_or_commented_on_is_refused() {
    let unread = Parsed::of("COMMENT ON ROLE me IS 'x'").unwrap_err();
    assert!(matches!(unread, SqlError::Unsupported { .. }), "{unread}");
    for sql in [
        "COMMENT ON TABLE t",
        "COMMENT ON TABLE t IS 7",
        "COMMENT ON CONSTRAINT c IS 'x'",
        "COMMENT ON COLUMN t IS 'x'",
        "COMMENT TABLE t IS 'x'",
        "COMMENT ON TABLE t IS 'x' 'y'",
    ] {
        let wrong = Parsed::of(sql).unwrap_err();
        assert!(matches!(wrong, SqlError::Syntax { .. }), "{sql}: {wrong}");
    }
}
