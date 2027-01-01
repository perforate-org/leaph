//! Domains: how they are declared, and what is asked of a value that is cast to one.

#![expect(
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Enumeration, Keyword, ValueType};
use leaph_gql::format::{FormatOptions, format_expr, format_program};
use leaph_gql::parser::parse;
use leaph_gql::type_check::{NoSchema, PropertySchema};
use leaph_sql::schema::{
    ColumnChange, ColumnDefault, Commented, Dependents, DomainChange, Nullability, OnMissing, Part,
    Relation, SchemaChange, TableChange,
};
use leaph_sql::{Construct, Domain, Effect, Lowered, Parsed, SqlError, Verb, View, Views};

fn int() -> ValueType {
    ValueType::Int32 {
        keyword: Keyword::new("INT32"),
    }
}

const TEXT: ValueType = ValueType::String {
    min_length: None,
    max_length: None,
};

/// `small`, `known`, `glad`, `plain`, and two whose rules are of each other.
struct Host;

impl Views for Host {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        let labels = ["sad", "ok"].map(str::to_owned).into();
        (name == "mood").then(|| Enumeration::new("mood".to_owned(), labels))
    }

    fn domain(&self, name: &str) -> Option<Domain> {
        let of = |value_type, nullability| Domain::new(name.to_owned(), value_type, nullability);
        let nullable = |value_type| of(value_type, Nullability::Nullable);
        Some(match name {
            "small" => nullable(int())
                .checking("low".to_owned(), "VALUE > 0".to_owned())
                .checking("high".to_owned(), "value < 10".to_owned()),
            "known" => of(TEXT, Nullability::NotNull),
            "glad" => of(TEXT, Nullability::NotNull)
                .checking("is".to_owned(), "VALUE::public.mood > 'sad'".to_owned()),
            "plain" => nullable(int()),
            "this" => nullable(int()).checking("c".to_owned(), "VALUE::that > 0".to_owned()),
            "that" => nullable(int()).checking("c".to_owned(), "VALUE::this > 0".to_owned()),
            "astray" => nullable(int()).checking("c".to_owned(), "VALUE > 0 0".to_owned()),
            _ => return None,
        })
    }
}

/// `t(id int, name text)`
struct Tables;

impl PropertySchema for Tables {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        vec![
            ("id".to_owned(), int(), false),
            ("name".to_owned(), TEXT, false),
        ]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["t".to_owned()]
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

fn parsed(sql: &str) -> Parsed {
    Parsed::with_views(sql, &Host).unwrap_or_else(|error| panic!("{sql}: {error}"))
}

/// What the one column of `SELECT {sql} FROM t` is in GQL.
fn value(sql: &str) -> String {
    let sql = format!("SELECT {sql} AS x FROM t");
    let lowered = parsed(&sql).lower(&Tables);
    let Ok(Lowered::Gql { statement, .. }) = lowered else {
        panic!("{sql}: {lowered:?}");
    };
    let mut program = parse("RETURN 1").expect("a program");
    if let Some(body) = &mut program.transaction_activity.as_mut().expect("one").body {
        body.first = statement;
    }
    let told = format_program(&program, &FormatOptions::default()).expect("GQL has it");
    let words: Vec<_> = told.split_whitespace().collect();
    let told = words.join(" ");
    let (_, after) = told.split_once("RETURN ").expect("a result");
    let (value, _) = after.rsplit_once(" AS ").expect("a name");
    value.replace("\"value\"", "value")
}

fn change(sql: &str) -> SchemaChange {
    match parsed(sql).lower(&Tables) {
        Ok(Lowered::Schema(change)) => change,
        other => panic!("{sql}: {other:?}"),
    }
}

fn refused(sql: &str) -> SqlError {
    let done = Parsed::with_views(sql, &Host).and_then(|parsed| parsed.lower(&Tables));
    match done {
        Err(error) => error,
        Ok(done) => panic!("{sql}: {done:?}"),
    }
}

#[test]
fn a_cast_asks_for_the_rules_of_the_domain() {
    let small = "LET value = CAST(t.id AS INT32) IN domain_in(value, 'small', ['low', 'high'], \
                 [value > 0, value < 10]) END";
    for sql in ["id::small", "CAST(id AS small)", "id::public.small"] {
        assert_eq!(value(sql), small, "{sql}");
    }
    assert_eq!(value("'7'::small"), small.replace("t.id", "'7'"));
    assert_eq!(
        value("name::known"),
        "domain_present(CAST(t.name AS STRING), 'known')"
    );
    assert_eq!(value("id::plain"), "CAST(t.id AS INT32)");
    assert_eq!(
        value("name::glad"),
        "LET value = domain_present(CAST(t.name AS STRING), 'glad') IN domain_in(value, 'glad', ['is'], \
         [enum_place(enum_in(CAST(value AS STRING), ['sad', 'ok'], 'mood'), ['sad', 'ok']) > 1]) END"
    );
}

#[test]
fn a_statement_says_which_domains_it_names() {
    let mentions = parsed("SELECT id::small, name::glad FROM t");
    let types: Vec<_> = mentions.mentions().types().collect();
    assert_eq!(types, ["glad", "mood", "small"]);
    let sql = "SELECT id::small FROM public.t";
    let whole = parsed(sql).mentions().qualified(sql);
    assert_eq!(whole, "SELECT id::public.small FROM public.t");
}

#[test]
fn a_column_of_a_cast_has_the_name_of_the_domain() {
    let lowered = parsed("SELECT 7::small, id::small FROM t").lower(&Tables);
    let Ok(Lowered::Gql { columns, .. }) = lowered else {
        panic!("{lowered:?}");
    };
    let names: Vec<_> = columns.iter().map(String::as_str).collect();
    assert_eq!(names, ["small", "id"]);
}

#[test]
fn a_domain_is_declared() {
    let sql = "CREATE DOMAIN public.email AS text COLLATE \"C\" DEFAULT 'none' \
               CONSTRAINT at CHECK (VALUE <> '') NOT NULL CHECK (length(value) < 9)";
    assert_eq!(parsed(sql).verb(), Verb::CreateDomain);
    assert_eq!(parsed(sql).effect(), Effect::Defines);
    let SchemaChange::CreateDomain(made) = change(sql) else {
        panic!("no domain");
    };
    assert_eq!(made.name(), "email");
    assert_eq!(*made.value_type(), TEXT);
    assert_eq!(made.over(), None);
    assert_eq!(made.nullability(), Nullability::NotNull);
    let Some(ColumnDefault::Value(default)) = made.default() else {
        panic!("{made:?}");
    };
    assert_eq!(default.written(), "'none'");
    let checks = made.checks().iter();
    let checks: Vec<_> = checks
        .map(|check| (check.name(), check.holds().written()))
        .collect();
    assert_eq!(
        checks,
        [(Some("at"), "VALUE <> ''"), (None, "length(value) < 9")]
    );
    let last = made.checks().last().expect("two").holds();
    let last = format_expr(last.value(), &FormatOptions::default()).expect("GQL has it");
    assert_eq!(last, "CHAR_LENGTH(\"value\") < 9");
    // One of another has only its own rules, and the type below that.
    let SchemaChange::CreateDomain(tiny) = change("CREATE DOMAIN tiny small CHECK (VALUE < 5)")
    else {
        panic!("no domain");
    };
    assert_eq!((tiny.value_type(), tiny.over()), (&int(), Some("small")));
    assert_eq!(tiny.checks().len(), 1);
    assert_eq!(tiny.nullability(), Nullability::Nullable);
}

#[test]
fn a_domain_changes() {
    let changed = |sql: &str| {
        let sql = format!("ALTER DOMAIN small {sql}");
        assert_eq!(parsed(&sql).verb(), Verb::AlterDomain);
        let SchemaChange::AlterDomain(alter) = change(&sql) else {
            panic!("{sql}");
        };
        assert_eq!(alter.name(), "small");
        alter.change().clone()
    };
    assert_eq!(changed("DROP DEFAULT"), DomainChange::Default(None));
    assert!(matches!(
        changed("SET DEFAULT 3"),
        DomainChange::Default(Some(ColumnDefault::Value(_)))
    ));
    let none = DomainChange::Nullability(Nullability::NotNull);
    assert_eq!(changed("SET NOT NULL"), none);
    assert_eq!(changed("ADD NOT NULL"), none);
    assert_eq!(
        changed("DROP NOT NULL"),
        DomainChange::Nullability(Nullability::Nullable)
    );
    let DomainChange::AddCheck(check) = changed("ADD CONSTRAINT even CHECK (VALUE % 2 = 0)") else {
        panic!("no rule");
    };
    assert_eq!(check.name(), Some("even"));
    assert_eq!(check.holds().written(), "VALUE % 2 = 0");
    let DomainChange::DropConstraint(drop) = changed("DROP CONSTRAINT IF EXISTS low CASCADE")
    else {
        panic!("none is dropped");
    };
    assert_eq!(drop.name(), "low");
    assert_eq!(drop.missing(), OnMissing::Ignore);
    assert_eq!(drop.dependents(), Dependents::Drop);
}

#[test]
fn a_domain_gets_another_name() {
    let renamed = |sql: &str| {
        let sql = format!("ALTER DOMAIN small {sql}");
        assert_eq!(parsed(&sql).verb(), Verb::AlterDomain);
        let SchemaChange::Rename(rename) = change(&sql) else {
            panic!("{sql}");
        };
        assert_eq!(
            (rename.relation(), rename.name()),
            (Relation::Domain, "small")
        );
        (rename.part().clone(), rename.to().to_owned())
    };
    assert_eq!(renamed("RENAME TO s"), (Part::Whole, "s".to_owned()));
    assert_eq!(renamed("SET SCHEMA s"), (Part::Schema, "s".to_owned()));
    assert_eq!(
        renamed("RENAME CONSTRAINT low TO least"),
        (Part::Constraint("low".to_owned()), "least".to_owned())
    );
}

#[test]
fn domains_are_dropped_and_told_of() {
    let sql = "DROP DOMAIN IF EXISTS small, public.known CASCADE";
    assert_eq!(parsed(sql).verb(), Verb::DropDomain);
    let SchemaChange::DropDomain(drop) = change(sql) else {
        panic!("none is dropped");
    };
    assert_eq!(drop.names(), ["small", "known"]);
    assert_eq!(drop.dependents(), Dependents::Drop);
    let SchemaChange::Comment(comment) = change("COMMENT ON DOMAIN small IS 'less'") else {
        panic!("nothing is said");
    };
    assert_eq!(*comment.on(), Commented::Domain("small".to_owned()));
}

#[test]
fn a_column_is_of_a_domain() {
    let SchemaChange::CreateTable(table) = change("CREATE TABLE u (a small NOT NULL, b int)")
    else {
        panic!("no table");
    };
    let columns = table.columns().iter();
    let columns: Vec<_> = columns
        .map(|column| (column.domain(), column.value_type(), column.nullability()))
        .collect();
    assert_eq!(
        columns,
        [
            (Some("small"), &int(), Nullability::NotNull),
            (None, &int(), Nullability::Nullable)
        ]
    );
    for sql in [
        "ALTER TABLE t ALTER id TYPE small",
        "ALTER TABLE t ALTER id TYPE small USING id::small",
    ] {
        let SchemaChange::AlterTable(alter) = change(sql) else {
            panic!("{sql}");
        };
        let [TableChange::AlterColumn(alter)] = alter.changes() else {
            panic!("{sql}");
        };
        let expected = ColumnChange::Domain {
            name: "small".to_owned(),
            value_type: int(),
        };
        assert_eq!(*alter.said(), expected, "{sql}");
    }
    for (sql, wanted) in [
        ("small USING id::plain", Some("small")),
        ("small USING id::int", Some("small")),
        ("int USING id::plain", None),
    ] {
        let SchemaChange::AlterTable(alter) = change(&format!("ALTER TABLE t ALTER id TYPE {sql}"))
        else {
            panic!("{sql}");
        };
        let [TableChange::AlterColumn(alter)] = alter.changes() else {
            panic!("{sql}");
        };
        let ColumnChange::Work { domain, .. } = alter.said() else {
            panic!("{sql}: {alter:?}");
        };
        assert_eq!(domain.as_deref(), wanted, "{sql}");
    }
}

#[test]
fn what_no_domain_has_is_refused() {
    for sql in [
        "CREATE DOMAIN d AS int PRIMARY KEY",
        "CREATE DOMAIN d AS int REFERENCES t (id)",
        "CREATE DOMAIN d AS int UNIQUE",
        "CREATE DOMAIN d AS int DEFAULT 1 DEFAULT 2",
        "CREATE DOMAIN d AS int CHECK (VALUE > $1)",
        "SELECT ARRAY[1]::small[]",
        "ALTER DOMAIN small VALIDATE CONSTRAINT low",
        "ALTER DOMAIN small RENAME low TO least",
        "CREATE CAST (text AS small) WITH INOUT",
        "CREATE SEQUENCE s AS small",
    ] {
        let error = refused(sql);
        assert!(
            matches!(error, SqlError::Unsupported { .. }),
            "{sql}: {error:?}"
        );
    }
    let summed = refused("CREATE DOMAIN d AS int CHECK (max(VALUE) > 1)");
    assert_eq!(
        summed.to_string(),
        "aggregate functions are not allowed in check constraints"
    );
    let array = refused("SELECT ARRAY[1]::small[]");
    assert!(
        matches!(
            array,
            SqlError::Unsupported {
                construct: Construct::Type,
                ..
            }
        ),
        "{array:?}"
    );
    for sql in [
        "CREATE DOMAIN d AS int CONSTRAINT c DEFAULT 1",
        "CREATE DOMAIN d AS",
        "SELECT 1::astray",
    ] {
        let error = refused(sql);
        assert!(matches!(error, SqlError::Syntax { .. }), "{sql}: {error:?}");
    }
    let unknown = refused("CREATE DOMAIN d AS int CHECK (id > 1)");
    assert!(
        matches!(unknown, SqlError::UnknownColumn { .. }),
        "{unknown:?}"
    );
    for sql in [
        "ALTER DOMAIN nope DROP DEFAULT",
        "CREATE DOMAIN d AS regclass",
    ] {
        let nowhere = refused(sql);
        assert!(matches!(nowhere, SqlError::NoType { .. }), "{nowhere:?}");
    }
    let around = refused("SELECT 1::this");
    assert!(matches!(around, SqlError::TooDeep { .. }), "{around:?}");
}

#[test]
fn a_host_has_no_domain_unless_it_says_so() {
    /// It has none of anything.
    struct Bare;
    impl Views for Bare {
        fn view(&self, _: &str) -> Option<View> {
            None
        }

        fn enumeration(&self, _: &str) -> Option<Enumeration> {
            None
        }
    }
    let error = Parsed::with_views("SELECT 1::small", &Bare)
        .and_then(|parsed| parsed.lower(&NoSchema))
        .expect_err("no such type");
    assert!(matches!(error, SqlError::NoType { .. }), "{error:?}");
}
