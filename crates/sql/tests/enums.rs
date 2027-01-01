//! Types that are enumerated: how they are declared, and what goes by the order of their labels.

#![expect(
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Enumeration, Keyword, ValueType};
use leaph_gql::format::{FormatOptions, format_program};
use leaph_gql::parser::parse;
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{
    ColumnChange, Commented, Dependents, LabelPlace, OnExisting, OnMissing, SchemaChange,
    TableChange, TypeChange,
};
use leaph_sql::{Effect, Lowered, Parsed, SqlError, Verb, View, Views};

/// `mood`, whose labels are not in the order of their letters.
fn mood() -> Enumeration {
    let labels = ["sad", "ok", "happy"].map(str::to_owned);
    Enumeration::new("mood".to_owned(), labels.into())
}

/// `person(id int, m mood, was mood[], name text)`
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        let mood = || ValueType::Enumerated(Box::new(mood()));
        [
            (
                "id",
                ValueType::Int32 {
                    keyword: Keyword::new("INT32"),
                },
            ),
            ("m", mood()),
            (
                "was",
                ValueType::List {
                    keyword: Keyword::new("LIST"),
                    element_type: Box::new(mood()),
                    max_length: None,
                },
            ),
            (
                "name",
                ValueType::String {
                    min_length: None,
                    max_length: None,
                },
            ),
        ]
        .map(|(name, kind)| (name.to_owned(), kind, false))
        .into()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

impl Views for People {
    fn view(&self, name: &str) -> Option<View> {
        let query = "SELECT m FROM person WHERE m > 'sad'::mood";
        (name == "glad").then(|| View::new(query.to_owned(), Vec::new()))
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        name.eq_ignore_ascii_case("mood").then(mood)
    }
}

fn parsed(sql: &str) -> Parsed {
    Parsed::with_views(sql, &People).unwrap_or_else(|error| panic!("{sql}: {error}"))
}

/// `sql` in GQL, on one line and with `*` in place of the labels of `mood`.
fn lowered(sql: &str) -> String {
    let lowered = parsed(sql).lower(&People);
    let Ok(Lowered::Gql { statement, .. }) = lowered else {
        panic!("{sql}: {lowered:?}");
    };
    let mut program = parse("RETURN 1").expect("a program");
    if let Some(body) = &mut program.transaction_activity.as_mut().expect("one").body {
        body.first = statement;
    }
    let told = format_program(&program, &FormatOptions::default()).expect("GQL has it");
    let words: Vec<_> = told.split_whitespace().collect();
    words.join(" ").replace("['sad', 'ok', 'happy']", "*")
}

/// What the condition `sql` is in GQL.
fn condition(sql: &str) -> String {
    let whole = lowered(&format!("SELECT id FROM person WHERE {sql}"));
    let (_, after) = whole.split_once("WHERE ").expect("a condition");
    let (condition, _) = after.split_once(" RETURN").expect("a result");
    condition.replace("person.", "")
}

fn refused(sql: &str) -> SqlError {
    let done = Parsed::with_views(sql, &People).and_then(|parsed| parsed.lower(&People));
    match done {
        Err(error) => error,
        Ok(done) => panic!("{sql}: {done:?}"),
    }
}

/// How often what `sql` is in GQL, which not all of it can be written in, goes by the place of a
/// label.
fn places(sql: &str) -> usize {
    let lowered = parsed(sql).lower(&People);
    let Ok(Lowered::Gql { statement, .. }) = lowered else {
        panic!("{sql}: {lowered:?}");
    };
    format!("{statement:?}").matches("\"enum_place\"").count()
}

/// What `sql` does to the schema.
fn change(sql: &str) -> SchemaChange {
    let parsed = parsed(sql);
    assert_eq!(parsed.effect(), Effect::Defines, "{sql}");
    assert!(!parsed.returns(), "{sql}");
    match parsed.lower(&People) {
        Ok(Lowered::Schema(change)) => change,
        other => panic!("{sql}: {other:?}"),
    }
}

#[test]
fn what_is_less_goes_by_the_order_of_the_type() {
    for (sql, told) in [
        ("m = 'ok'", "m = 'ok'"),
        ("m <> name", "m <> name"),
        ("m < 'ok'", "enum_place(m, *) < 2"),
        ("'ok' <= m", "2 <= enum_place(m, *)"),
        ("m >= $1", "enum_place(m, *) >= enum_place($1, *)"),
        ("m IN ('sad', 'ok')", "m IN ('sad', 'ok')"),
        #[cfg(feature = "cypher")]
        (
            "m BETWEEN 'sad' AND 'ok'",
            "any(__each IN [enum_place(m, *)] WHERE __each >= 1 AND __each <= 2)",
        ),
        (
            "(m, id) > ('ok', 1)",
            "enum_place(m, *) >= 2 AND (enum_place(m, *) > 2 OR id > 1)",
        ),
        ("(m, id) = ('ok', 1)", "m = 'ok' AND id = 1"),
        ("m IS DISTINCT FROM 'ok'", "is_distinct(m, 'ok')"),
        // As a text it is in the order of texts.
        ("m::text < 'ok'", "CAST(m AS STRING) < 'ok'"),
        (
            "greatest(m, 'ok') = 'ok'",
            "enum_out(greatest(enum_place(m, *), 2), *) = 'ok'",
        ),
        ("enum_first(m) = 'sad'", "'sad' = 'sad'"),
        ("enum_range(m)[1] = m", "array_subscript(*, 1) = m"),
    ] {
        assert_eq!(condition(sql), told, "{sql}");
    }
    for (sql, told) in [
        ("m", "person.m AS m ORDER BY enum_place(m, *)"),
        ("m AS x", "person.m AS x ORDER BY enum_place(x, *)"),
        (
            "DISTINCT m",
            "DISTINCT person.m AS m ORDER BY enum_place(m, *)",
        ),
    ] {
        let told = format!("MATCH (person:person) RETURN {told}");
        assert_eq!(
            lowered(&format!("SELECT {sql} FROM person ORDER BY 1")),
            told
        );
    }
    for (sql, places) in [
        ("SELECT m AS x FROM person ORDER BY x", 1),
        ("SELECT id FROM person ORDER BY m, name, id", 1),
        ("SELECT min(m), max(m), max(name) FROM person", 2),
        ("SELECT m, count(*) FROM person GROUP BY m ORDER BY m", 1),
        ("SELECT m, rank() OVER (ORDER BY m) FROM person", 1),
        ("SELECT min(m) OVER (PARTITION BY m) FROM person", 1),
        ("SELECT array_agg(m ORDER BY m) FROM person", 1),
        ("SELECT array_agg(DISTINCT m) FROM person", 1),
        ("SELECT array_agg(DISTINCT name) FROM person", 0),
        ("SELECT mode() WITHIN GROUP (ORDER BY m) FROM person", 1),
        ("SELECT m FROM glad ORDER BY m", 2),
        (
            "SELECT m FROM person UNION SELECT m FROM person ORDER BY m",
            1,
        ),
        ("SELECT x FROM (SELECT m AS x FROM person) p ORDER BY x", 1),
        ("SELECT DISTINCT ON (m) m, id FROM person ORDER BY m, id", 2),
        ("UPDATE person SET m = 'ok' WHERE m > 'ok'", 1),
        ("SELECT m FROM person GROUP BY m", 0),
    ] {
        assert_eq!(self::places(sql), places, "{sql}");
    }
}

#[test]
fn a_text_is_a_label_or_is_refused_once_it_is_read() {
    for (sql, told) in [
        ("'ok'::mood", "'ok' AS mood"),
        ("'ok'::public.\"mood\"", "'ok' AS mood"),
        (
            "name::mood",
            "enum_in(CAST(person.name AS STRING), *, 'mood') AS name",
        ),
        (
            "m::mood",
            "enum_in(CAST(person.m AS STRING), *, 'mood') AS m",
        ),
        (
            "ARRAY[name]::mood[]",
            "enum_in(CAST([person.name] AS LIST<STRING>), *, 'mood') AS \"array\"",
        ),
        (
            "NULL::mood",
            "enum_in(CAST(NULL AS STRING), *, 'mood') AS mood",
        ),
        ("enum_range('ok'::mood)", "* AS enum_range"),
        (
            "enum_range(NULL, 'ok'::mood)",
            "array_slice(*, COALESCE(enum_place(NULL, *), 1), COALESCE(2, 3)) AS enum_range",
        ),
        ("enum_last(m)", "'happy' AS enum_last"),
        ("m || '!'", "person.m || '!' AS \"?column?\""),
    ] {
        let told = format!("MATCH (person:person) RETURN {told}");
        assert_eq!(lowered(&format!("SELECT {sql} FROM person")), told, "{sql}");
    }
    for sql in [
        "SELECT CAST('nope' AS Mood) FROM person",
        "SELECT m FROM person WHERE m = 'nope'",
        "SELECT '{ok,nope}'::mood[] FROM person",
    ] {
        let refused = refused(sql);
        let told = refused.to_string();
        assert_eq!(told, "invalid input value for enum mood: \"nope\"", "{sql}");
        assert!(matches!(refused, SqlError::Unread { .. }), "{sql}");
    }
    let shown = lowered("SELECT pg_typeof(m), pg_typeof(was) FROM person");
    assert!(
        shown.contains("'mood'") && shown.contains("'mood[]'"),
        "{shown}"
    );
}

#[test]
fn what_no_order_is_known_of_is_refused() {
    for sql in [
        "SELECT m > ALL (was) FROM person",
        "SELECT m < ANY (SELECT m FROM person) FROM person",
        "SELECT enum_first(name) FROM person",
        "SELECT enum_first() FROM person",
        "SELECT enum_last(m, m) FROM person",
    ] {
        let refused = refused(sql);
        assert!(
            matches!(refused, SqlError::Unsupported { .. }),
            "{sql}: {refused}"
        );
    }
}

#[test]
fn a_name_is_of_a_type_that_the_host_has() {
    let named = |sql: &str| {
        let parsed = parsed(sql);
        parsed
            .mentions()
            .types()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(named("SELECT 'ok'::MOOD"), ["mood"]);
    assert_eq!(named("SELECT m FROM glad"), ["mood"]);
    assert_eq!(named("SELECT 1::integer"), <[&str; 0]>::default());
    for (sql, called) in [
        ("SELECT 'ok'::\"Moody\"", "Moody"),
        ("CREATE TABLE t (id int, m \"Moody\"[])", "Moody[]"),
    ] {
        let refused = refused(sql);
        assert!(
            matches!(&refused, SqlError::NoType { name, .. } if name == called),
            "{sql}: {refused}"
        );
    }
    for sql in ["SELECT 1::mood(3)", "SELECT 1::mood[3 4]"] {
        assert!(!matches!(refused(sql), SqlError::NoType { .. }), "{sql}");
    }
    let SchemaChange::CreateTable(table) = change("CREATE TABLE t (id int, m mood, n mood[])")
    else {
        panic!("a table is made");
    };
    let told = format!("{table:?}");
    assert_eq!(told.matches("\"happy\"").count(), 2, "{told}");
}

#[test]
fn a_type_is_declared_by_its_labels() {
    let SchemaChange::CreateType(made) =
        change("CREATE TYPE public.Mood AS ENUM ('sad', 'ok', 'happy')")
    else {
        panic!("a type is made");
    };
    assert_eq!(made.enumeration(), &mood());
    let SchemaChange::CreateType(made) = change("CREATE TYPE none AS ENUM ()") else {
        panic!("a type is made");
    };
    assert!(made.enumeration().labels().is_empty());
    let twice = refused("CREATE TYPE a AS ENUM ('x', 'y', 'x')");
    assert!(
        matches!(&twice, SqlError::LabelTwice(label) if label == "x"),
        "{twice}"
    );
    for sql in [
        "CREATE TYPE a AS (x int)",
        "CREATE TYPE a AS RANGE (subtype = int4)",
    ] {
        assert!(
            matches!(refused(sql), SqlError::Unsupported { .. }),
            "{sql}"
        );
    }
    for sql in ["CREATE TYPE a AS ENUM (x)", "CREATE TYPE a"] {
        assert!(matches!(refused(sql), SqlError::Syntax { .. }), "{sql}");
    }
}

#[test]
fn a_type_gets_labels_and_names() {
    let add = |label: &str, existing, place| TypeChange::Add {
        label: label.to_owned(),
        existing,
        place,
    };
    for (sql, expected) in [
        (
            "ADD VALUE 'glad'",
            add("glad", OnExisting::Refuse, LabelPlace::Last),
        ),
        (
            "ADD VALUE IF NOT EXISTS 'glad' BEFORE 'ok'",
            add(
                "glad",
                OnExisting::Keep,
                LabelPlace::Before("ok".to_owned()),
            ),
        ),
        (
            "ADD VALUE 'glad' AFTER 'ok'",
            add(
                "glad",
                OnExisting::Refuse,
                LabelPlace::After("ok".to_owned()),
            ),
        ),
        (
            "RENAME VALUE 'ok' TO 'fine'",
            TypeChange::RenameLabel {
                label: "ok".to_owned(),
                to: "fine".to_owned(),
            },
        ),
        (
            "RENAME TO feeling",
            TypeChange::Rename("feeling".to_owned()),
        ),
    ] {
        let SchemaChange::AlterType(alter) = change(&format!("ALTER TYPE mood {sql}")) else {
            panic!("{sql}");
        };
        assert_eq!((alter.name(), alter.change()), ("mood", &expected), "{sql}");
    }
    let refused = refused("ALTER TYPE mood OWNER TO me");
    assert!(matches!(refused, SqlError::Unsupported { .. }), "{refused}");
}

#[test]
fn a_cast_between_a_type_and_a_text_is_of_the_type() {
    for sql in [
        "CREATE CAST (varchar AS mood) WITH INOUT AS IMPLICIT",
        "create cast (mood as character varying) with inout as assignment",
        "CREATE CAST (text AS public.mood) WITH INOUT",
    ] {
        let SchemaChange::AlterType(alter) = change(sql) else {
            panic!("{sql}");
        };
        let said = (alter.name(), alter.change());
        assert_eq!(said, ("mood", &TypeChange::Cast), "{sql}");
        assert_eq!(parsed(sql).verb(), Verb::CreateCast);
    }
    assert_eq!(Verb::CreateCast.to_string(), "CREATE CAST");
    for sql in [
        "CREATE CAST (int AS mood) WITH INOUT",
        "CREATE CAST (mood AS mood) WITH INOUT",
        "CREATE CAST (text AS int) WITH INOUT",
        "CREATE CAST (text AS regclass) WITH INOUT",
        "CREATE CAST (text AS mood) WITHOUT FUNCTION",
        "CREATE CAST (text AS mood) WITH FUNCTION f(text)",
        "CREATE CAST (text AS mood) WITH INOUT AS OTHER",
    ] {
        assert!(
            matches!(
                refused(sql),
                SqlError::Unsupported { .. } | SqlError::Syntax { .. }
            ),
            "{sql}"
        );
    }
}

#[test]
fn a_type_is_dropped_and_spoken_of() {
    for (sql, names, missing, dependents) in [
        (
            "DROP TYPE mood",
            vec!["mood"],
            OnMissing::Refuse,
            Dependents::Refuse,
        ),
        (
            "DROP TYPE IF EXISTS mood, public.size CASCADE",
            vec!["mood", "size"],
            OnMissing::Ignore,
            Dependents::Drop,
        ),
    ] {
        let SchemaChange::DropType(drop) = change(sql) else {
            panic!("{sql}");
        };
        assert_eq!(drop.names(), names, "{sql}");
        assert_eq!(
            (drop.missing(), drop.dependents()),
            (missing, dependents),
            "{sql}"
        );
    }
    let SchemaChange::Comment(comment) = change("COMMENT ON TYPE mood IS 'how one is'") else {
        panic!("a comment");
    };
    assert_eq!(comment.on(), &Commented::Type("mood".to_owned()));
    for (sql, verb, tag) in [
        ("CREATE TYPE a AS ENUM ()", Verb::CreateType, "CREATE TYPE"),
        ("ALTER TYPE a RENAME TO b", Verb::AlterType, "ALTER TYPE"),
        ("DROP TYPE a", Verb::DropType, "DROP TYPE"),
    ] {
        assert_eq!(parsed(sql).verb(), verb);
        assert_eq!(verb.to_string(), tag);
    }
}

/// Whether `sql` works out what a column has of what its rows have.
fn is_worked(sql: &str) -> bool {
    let SchemaChange::AlterTable(alter) = change(sql) else {
        panic!("{sql}");
    };
    let mut changes = alter.changes().iter();
    changes.any(|change| {
        let TableChange::AlterColumn(alter) = change else {
            return false;
        };
        matches!(alter.said(), ColumnChange::Work { .. })
    })
}

#[test]
fn a_column_comes_to_labels_by_way_of_text() {
    let alter = |rest: &str| format!("ALTER TABLE person ALTER COLUMN m TYPE {rest}");
    for rest in [
        "mood USING m::mood",
        "mood USING (\"m\"::text::\"mood\")",
        "public.mood USING m::text::public.mood",
        "mood[] USING (m::text::mood[])",
    ] {
        let sql = &alter(rest);
        let SchemaChange::AlterTable(alter) = change(sql) else {
            panic!("{rest}");
        };
        assert_eq!(alter.changes().len(), 1, "{rest}");
        assert!(!is_worked(sql), "{rest}");
    }
    for rest in [
        "mood USING m::int4::mood",
        "mood USING id::text::mood",
        "mood USING m::text::text",
        "mood USING m::text::text::mood",
        "mood USING m::varchar(2)::mood",
        "mood[] USING m::text::mood",
        "int4 USING m::text::int4",
    ] {
        let is_worked = is_worked(&alter(rest));
        assert!(is_worked, "{rest}");
    }
}

#[test]
fn a_name_is_said_with_its_schema() {
    for (sql, whole) in [
        (
            "SELECT p.m, 'ok'::mood FROM person p JOIN \"Team\" t ON p.id = t.id",
            "SELECT p.m, 'ok'::public.mood FROM public.person p JOIN public.\"Team\" t ON p.id = t.id",
        ),
        (
            "SELECT m::mood[], CAST('ok' AS mood) FROM public.person, glad",
            "SELECT m::public.mood[], CAST('ok' AS public.mood) FROM public.person, public.glad",
        ),
        (
            "SELECT 'ok'::public.mood, 1::int, 'person'",
            "SELECT 'ok'::public.mood, 1::int, 'person'",
        ),
        (
            "WITH p AS (SELECT * FROM person) SELECT * FROM p, (SELECT 1 FROM team) t WHERE EXISTS \
             (SELECT 1 FROM p, pay)",
            "WITH p AS (SELECT * FROM public.person) SELECT * FROM p, (SELECT 1 FROM public.team) t \
             WHERE EXISTS (SELECT 1 FROM p, public.pay)",
        ),
        (
            "WITH RECURSIVE up AS (SELECT id FROM team UNION ALL SELECT t.id FROM team t, up) \
             SELECT * FROM up, generate_series(1, 2)",
            "WITH RECURSIVE up AS (SELECT id FROM public.team UNION ALL SELECT t.id FROM \
             public.team t, up) SELECT * FROM up, generate_series(1, 2)",
        ),
    ] {
        assert_eq!(parsed(sql).mentions().qualified(sql), whole);
    }
}
