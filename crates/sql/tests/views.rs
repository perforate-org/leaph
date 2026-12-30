//! Queries that are read by a name.

use leaph_gql::ast::{Enumeration, Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{
    Commented, Dependents, Filling, OnExisting, OnMissing, OnView, Part, Relation, SchemaChange,
};
use leaph_sql::{Effect, Lowered, Parsed, SqlError, Verb, View, Views};

/// `users(id, name)`
struct Shop;

impl PropertySchema for Shop {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        let id = ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        };
        let name = ValueType::String {
            min_length: None,
            max_length: None,
        };
        vec![("id".to_owned(), id, true), ("name".to_owned(), name, true)]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["users".to_owned()]
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// Views, each by its name, its query and its columns.
struct Named(&'static [(&'static str, &'static str, &'static [&'static str])]);

impl Views for Named {
    fn view(&self, name: &str) -> Option<View> {
        let mut views = self.0.iter();
        let (_, query, columns) = views.find(|(known, ..)| known.eq_ignore_ascii_case(name))?;
        let columns = columns.iter().map(|column| (*column).to_owned());
        Some(View::new((*query).to_owned(), columns.collect()))
    }

    fn enumeration(&self, _: &str) -> Option<Enumeration> {
        None
    }
}

const VIEWS: Named = Named(&[
    (
        "early",
        "SELECT name, id FROM users WHERE id < 10",
        &["name", "no"],
    ),
    ("first", "SELECT no AS id FROM early WHERE no = 1", &["id"]),
    ("this", "SELECT * FROM that, that x", &["id"]),
    ("that", "SELECT * FROM this, this x", &["id"]),
    ("bad", "SELECT 1 1", &[]),
]);

/// What `sql` does to the schema.
fn change(sql: &str) -> SchemaChange {
    let parsed = Parsed::of(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
    assert_eq!(parsed.effect(), Effect::Defines, "{sql}");
    assert!(!parsed.returns(), "{sql}");
    match parsed.lower(&Shop) {
        Ok(Lowered::Schema(change)) => change,
        other => panic!("{sql}: {other:?}"),
    }
}

/// The columns that `sql` gives, where there are [`VIEWS`].
fn columns(sql: &str) -> Vec<String> {
    let parsed = Parsed::with_views(sql, &VIEWS).unwrap_or_else(|error| panic!("{sql}: {error}"));
    let shape = parsed.shape(&Shop);
    let shape = shape.unwrap_or_else(|error| panic!("{sql}: {error}"));
    shape
        .columns
        .into_iter()
        .map(|column| column.name)
        .collect()
}

#[test]
fn a_view_is_declared_with_its_query_as_it_is_written() {
    let cases = [
        (
            "CREATE VIEW big AS SELECT id\n FROM users -- all\n ; -- of them",
            ("big", &[][..], "SELECT id\n FROM users"),
            OnView::Refuse,
        ),
        (
            "CREATE OR REPLACE VIEW public.\"Big\" (a, \"B\") WITH (security_invoker = true) AS \
             (SELECT id, name FROM users) ORDER BY 1",
            (
                "Big",
                &["a", "B"],
                "(SELECT id, name FROM users) ORDER BY 1",
            ),
            OnView::Replace,
        ),
        (
            "CREATE VIEW v WITH (security_invoker) AS WITH a AS (SELECT 1) SELECT * FROM a",
            ("v", &[], "WITH a AS (SELECT 1) SELECT * FROM a"),
            OnView::Refuse,
        ),
    ];
    for (sql, wanted, there) in cases {
        assert_eq!(Parsed::of(sql).unwrap().verb(), Verb::CreateView);
        let SchemaChange::CreateView(create) = change(sql) else {
            panic!("{sql}");
        };
        let columns: Vec<_> = create.columns().iter().map(String::as_str).collect();
        assert_eq!((create.name(), &*columns, create.query()), wanted, "{sql}");
        assert_eq!(create.there(), there, "{sql}");
    }
    assert_eq!(Verb::CreateView.to_string(), "CREATE VIEW");
}

#[test]
fn a_view_is_dropped_by_its_name() {
    for (sql, names, missing, dependents) in [
        (
            "DROP VIEW a, public.b",
            vec!["a", "b"],
            OnMissing::Refuse,
            Dependents::Refuse,
        ),
        (
            "DROP VIEW Big",
            vec!["big"],
            OnMissing::Refuse,
            Dependents::Refuse,
        ),
        (
            "DROP VIEW IF EXISTS public.\"Big\" CASCADE",
            vec!["Big"],
            OnMissing::Ignore,
            Dependents::Drop,
        ),
    ] {
        let SchemaChange::DropView(drop) = change(sql) else {
            panic!("{sql}");
        };
        assert_eq!(drop.names(), names, "{sql}");
        assert_eq!((drop.missing(), drop.dependents()), (missing, dependents));
        assert_eq!(Parsed::of(sql).unwrap().verb().to_string(), "DROP VIEW");
    }
    let SchemaChange::Comment(comment) = change("COMMENT ON VIEW big IS 'x'") else {
        panic!("no comment");
    };
    assert_eq!(comment.on(), &Commented::View("big".to_owned()));
}

#[test]
fn no_view_is_of_what_one_connection_has() {
    for query in [
        "SELECT $1",
        "SELECT nextval('s')",
        "SELECT currval('s')",
        "SELECT pg_advisory_lock(1)",
        "SELECT set_config('a', 'b', false)",
        "SELECT 1 WITH CHECK OPTION",
    ] {
        let refused = Parsed::of(&format!("CREATE VIEW v AS {query}")).unwrap_err();
        assert!(
            matches!(refused, SqlError::Unsupported { .. }),
            "{query}: {refused}"
        );
    }
    for sql in [
        "CREATE TEMP VIEW v AS SELECT 1",
        "CREATE VIEW v WITH (security_barrier) AS SELECT 1",
        "CREATE VIEW v WITH (security_invoker = false) AS SELECT 1",
        "CREATE VIEW v AS DELETE FROM users",
    ] {
        assert!(Parsed::of(sql).is_err(), "{sql}");
    }
}

#[test]
fn the_name_of_a_view_stands_for_its_query() {
    for (sql, wanted) in [
        ("SELECT * FROM early", &["name", "no"][..]),
        ("SELECT e.no FROM public.Early AS e", &["no"]),
        ("SELECT early.no FROM early", &["no"]),
        (
            "SELECT * FROM first f JOIN users u ON u.id = f.id",
            &["id", "id", "name"],
        ),
        ("SELECT (SELECT max(no) FROM early) AS m", &["m"]),
        ("SELECT * FROM early AS e (a)", &["a", "no"]),
        (
            "WITH early AS (SELECT 1 AS one) SELECT * FROM early",
            &["one"],
        ),
        ("TABLE first", &["id"]),
        (
            "DELETE FROM users WHERE id IN (SELECT id FROM first) RETURNING id",
            &["id"],
        ),
    ] {
        assert_eq!(columns(sql), wanted, "{sql}");
    }
}

#[test]
fn a_view_knows_the_columns_that_there_were_when_it_was_made() {
    /// A view of `query`, made when `users` had just an `id`.
    struct Old(&'static str);

    impl Views for Old {
        fn view(&self, name: &str) -> Option<View> {
            let id = || "id".to_owned();
            match name {
                "old" => {
                    let view = View::new(self.0.to_owned(), vec![id()]);
                    let view = view.knowing("users".to_owned(), [id()]);
                    Some(view.knowing("grown".to_owned(), [id()]))
                }
                "grown" => {
                    let query = "SELECT id, id + 1, name FROM users";
                    let columns = ["id", "next", "name"].map(str::to_owned);
                    Some(View::new(query.to_owned(), columns.into()))
                }
                _ => None,
            }
        }

        fn enumeration(&self, _: &str) -> Option<Enumeration> {
            None
        }
    }

    let read = |query, sql: &str| Parsed::with_views(sql, &Old(query)).unwrap().shape(&Shop);
    // With the name that there is now, these would have too many columns, or no clear one.
    for query in [
        "SELECT * FROM users UNION SELECT 1",
        "SELECT id FROM (SELECT 1 AS id) o WHERE id IN (SELECT * FROM public.users)",
        "SELECT u.id FROM users u, (SELECT 'x' AS name) o WHERE name = 'x'",
        "SELECT * FROM grown",
        "SELECT id FROM users NATURAL JOIN grown",
    ] {
        let sql = "SELECT old.id, users.name FROM old, users";
        assert_eq!(read(query, sql).unwrap().columns.len(), 2, "{query}");
    }
    let unknown = read("SELECT id FROM users WHERE name = 'x'", "SELECT * FROM old");
    assert!(unknown.is_err(), "{unknown:?}");
}

#[test]
fn a_view_is_neither_changed_nor_read_without_end() {
    for sql in [
        "INSERT INTO early VALUES (1)",
        "UPDATE early SET no = 1",
        "DELETE FROM public.early e",
        "WITH w AS (SELECT 1) UPDATE w SET a = 1",
    ] {
        let refused = Parsed::with_views(sql, &VIEWS).unwrap_err();
        assert!(
            matches!(refused, SqlError::IntoQuery(_)),
            "{sql}: {refused}"
        );
    }
    let refused = Parsed::with_views("SELECT * FROM this", &VIEWS).unwrap_err();
    assert!(matches!(refused, SqlError::TooDeep { .. }), "{refused}");
    let refused = Parsed::with_views("SELECT * FROM bad", &VIEWS).unwrap_err();
    assert!(matches!(refused, SqlError::Syntax { .. }), "{refused}");
}

#[test]
fn a_statement_says_which_tables_and_columns_it_may_read() {
    let tables = |sql: &str| {
        let parsed = Parsed::of(sql).unwrap();
        let tables = parsed.mentions().tables().map(str::to_owned);
        tables.collect::<Vec<_>>()
    };
    let sql = "WITH a AS (SELECT \"X\" FROM B) SELECT count(*) FROM a, public.c WHERE Y = 1";
    assert_eq!(tables(sql), ["b", "c"]);
    assert_eq!(tables("INSERT INTO d SELECT 1"), ["d"]);
    assert_eq!(tables("SELECT * FROM information_schema.tables"), [""; 0]);
    let parsed = Parsed::of(sql).unwrap();
    for (column, is_read) in [("x", true), ("y", true), ("z", false)] {
        assert_eq!(parsed.mentions().has_column(column), is_read, "{column}");
    }
    for all in [
        "SELECT * FROM b",
        "SELECT b.* FROM b",
        "SELECT (b).* FROM b",
        "SELECT 1 FROM b NATURAL JOIN c",
    ] {
        assert!(Parsed::of(all).unwrap().mentions().has_column("z"), "{all}");
    }
    let seen = Parsed::with_views("SELECT 1 FROM first", &VIEWS).unwrap();
    assert_eq!(seen.mentions().tables().collect::<Vec<_>>(), ["users"]);
}

#[test]
fn the_rows_of_a_view_may_be_kept() {
    for (sql, columns, rows, existing) in [
        (
            "CREATE MATERIALIZED VIEW big AS SELECT id FROM users",
            &[][..],
            Filling::Queried,
            OnExisting::Refuse,
        ),
        (
            "CREATE MATERIALIZED VIEW IF NOT EXISTS public.big (n) AS SELECT id FROM users \
             WITH NO DATA",
            &["n"],
            Filling::Nothing,
            OnExisting::Keep,
        ),
    ] {
        let verb = Parsed::of(sql).unwrap().verb();
        assert_eq!(verb, Verb::CreateMaterializedView(rows), "{sql}");
        let SchemaChange::FillTable(fill) = change(sql) else {
            panic!("{sql}");
        };
        assert_eq!((fill.name(), fill.rows()), ("big", rows), "{sql}");
        assert_eq!(fill.existing(), existing, "{sql}");
        let view = fill.view().unwrap();
        assert_eq!(
            (view.name(), view.columns()),
            ("big", columns_of(columns).as_slice())
        );
        assert_eq!(view.query(), "SELECT id FROM users", "{sql}");
    }
    let filled = change("CREATE TABLE big AS SELECT id FROM users");
    assert!(matches!(filled, SchemaChange::FillTable(fill) if fill.view().is_none()));
    // What it keeps would be of whoever made it.
    for refused in [
        "CREATE MATERIALIZED VIEW v AS SELECT id FROM users WHERE id = $1",
        "CREATE MATERIALIZED VIEW v AS SELECT nextval('s')",
        "REFRESH MATERIALIZED VIEW CONCURRENTLY v WITH NO DATA",
    ] {
        let refused = Parsed::of(refused);
        assert!(
            matches!(refused, Err(SqlError::Unsupported { .. })),
            "{refused:?}"
        );
    }
}

fn columns_of(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_view_whose_rows_are_kept_is_changed_as_a_whole() {
    for (sql, name, rows) in [
        ("REFRESH MATERIALIZED VIEW big", "big", Filling::Queried),
        (
            "REFRESH MATERIALIZED VIEW CONCURRENTLY public.\"Big\" WITH DATA",
            "Big",
            Filling::Queried,
        ),
        (
            "REFRESH MATERIALIZED VIEW big WITH NO DATA",
            "big",
            Filling::Nothing,
        ),
    ] {
        let SchemaChange::RefreshView(refresh) = change(sql) else {
            panic!("{sql}");
        };
        assert_eq!((refresh.name(), refresh.rows()), (name, rows), "{sql}");
        assert!(sql.contains(refresh.written()), "{sql}");
    }
    let drop = change("DROP MATERIALIZED VIEW IF EXISTS a, b");
    let SchemaChange::DropMaterializedView(drop) = drop else {
        panic!("{drop:?}");
    };
    assert_eq!(drop.names(), ["a", "b"]);
    let renamed = change("ALTER MATERIALIZED VIEW users RENAME COLUMN name TO called");
    let SchemaChange::Rename(rename) = renamed else {
        panic!("{renamed:?}");
    };
    assert_eq!(rename.relation(), Relation::MaterializedView);
    assert_eq!(rename.part(), &Part::Column("name".to_owned()));
    let comment = change("COMMENT ON MATERIALIZED VIEW big IS 'x'");
    let SchemaChange::Comment(comment) = comment else {
        panic!("{comment:?}");
    };
    assert_eq!(comment.on(), &Commented::MaterializedView("big".to_owned()));
    for (sql, said) in [
        ("REFRESH MATERIALIZED VIEW a", "REFRESH MATERIALIZED VIEW"),
        ("DROP MATERIALIZED VIEW a", "DROP MATERIALIZED VIEW"),
        (
            "ALTER MATERIALIZED VIEW a RENAME TO b",
            "ALTER MATERIALIZED VIEW",
        ),
        (
            "CREATE MATERIALIZED VIEW a AS SELECT 1",
            "CREATE MATERIALIZED VIEW",
        ),
    ] {
        assert_eq!(Parsed::of(sql).unwrap().verb().to_string(), said);
    }
}
