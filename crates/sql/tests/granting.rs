//! `GRANT` and `REVOKE` as what a host is to grant and take back.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{ElementKind, GraphTypeDefinition};
use leaph_gql::format::{FormatOptions, format_expr};
use leaph_gql::token::Span;
use leaph_gql::type_check::{GraphTypePropertySchema, PropertySchema};
use leaph_sql::granting::{Action, Columns, Grantee, Granting, On, Privilege, Share};
use leaph_sql::{Construct, Effect, Lowered, Parsed, SqlError, Verb};

/// A graph of people who follow each other and of what they wrote.
fn tables() -> GraphTypeDefinition {
    let mut definition = GraphTypeDefinition {
        span: Span::DUMMY,
        elements: Vec::new(),
    };
    for sql in [
        "CREATE TABLE person (name TEXT PRIMARY KEY)",
        "CREATE TABLE post (title TEXT, body TEXT, owner TEXT, likes INT, public BOOLEAN, day DATE)",
        "CREATE EDGE TABLE follows (FROM person TO person, since INT)",
    ] {
        let lowered = leaph_sql::lower(
            sql,
            &GraphTypePropertySchema::try_from_definition(&definition).unwrap(),
        )
        .unwrap();
        let Lowered::Schema(change) = lowered else {
            panic!("{sql} declares nothing");
        };
        let changes = change.alterations(&definition).unwrap();
        definition = leaph_gql::validate::alter_graph_type(&definition, &changes).unwrap();
    }
    definition
}

fn lowered(sql: &str) -> Result<Granting, SqlError> {
    let definition = tables();
    let schema: &dyn PropertySchema =
        &GraphTypePropertySchema::try_from_definition(&definition).unwrap();
    let Lowered::Granting(granting) = leaph_sql::lower(sql, schema)? else {
        panic!("{sql} grants nothing");
    };
    Ok(granting)
}

/// The one table that `sql` is of.
fn share(sql: &str) -> Share {
    let On::Tables(shares) = lowered(sql).unwrap().on else {
        panic!("{sql} is of all tables");
    };
    let [share] = <[_; 1]>::try_from(shares).unwrap();
    share
}

/// The condition of `sql`, as GQL.
fn condition(says: &str) -> String {
    let share = share(&format!("GRANT DELETE ON post WHERE {says} TO PUBLIC"));
    let condition = share.condition.unwrap();
    format_expr(&condition, &FormatOptions::default()).unwrap()
}

fn these<const N: usize>(columns: [&str; N]) -> Columns {
    Columns::These(columns.map(str::to_owned).to_vec())
}

#[test]
fn a_grant_is_of_privileges_on_tables_to_names() {
    let granting = lowered(
        "GRANT SELECT, INSERT (Title, owner), UPDATE (title), DELETE ON TABLE Post, public.follows \
         TO PUBLIC, \"aaaaa-aa\"",
    );
    // `follows` has no title.
    assert!(matches!(granting, Err(SqlError::UnknownColumn { .. })));
    let granting =
        lowered("GRANT SELECT, DELETE ON TABLE Post, public.follows TO PUBLIC, \"aaaaa-AA\", Bob")
            .unwrap();
    assert_eq!(granting.action, Action::Grant);
    let whom = ["aaaaa-AA", "bob"].map(|name| Grantee::Named(name.to_owned()));
    assert_eq!(granting.whom[0], Grantee::Public);
    assert_eq!(granting.whom[1..], whom);
    let On::Tables(shares) = granting.on else {
        panic!("it is of two tables");
    };
    let seen: Vec<_> = shares
        .iter()
        .map(|share| (share.table.as_str(), share.kind))
        .collect();
    assert_eq!(
        seen,
        [("post", ElementKind::Node), ("follows", ElementKind::Edge)]
    );
    for share in &shares {
        let expected = [Privilege::Select(Columns::All), Privilege::Delete];
        assert_eq!(share.privileges, expected);
        assert_eq!(share.condition, None);
    }
}

#[test]
fn a_privilege_may_be_of_columns() {
    let granted = share("GRANT INSERT (TITLE, owner), UPDATE (title) ON post TO bob");
    let expected = [
        Privilege::Insert(these(["title", "owner"])),
        Privilege::Update(these(["title"])),
    ];
    assert_eq!(granted.privileges, expected);
}

#[test]
fn all_is_each_of_them() {
    let all = |columns: &Columns| {
        vec![
            Privilege::Select(columns.clone()),
            Privilege::Insert(columns.clone()),
            Privilege::Update(columns.clone()),
        ]
    };
    let mut whole = all(&Columns::All);
    whole.push(Privilege::Delete);
    for sql in [
        "GRANT ALL ON post TO bob",
        "GRANT ALL PRIVILEGES ON post TO bob",
        "REVOKE ALL ON post FROM bob CASCADE",
    ] {
        assert_eq!(share(sql).privileges, whole, "{sql}");
    }
    let some = share("GRANT ALL (title) ON post TO bob");
    assert_eq!(some.privileges, all(&these(["title"])));
    let everywhere = lowered("REVOKE ALL ON ALL TABLES IN SCHEMA public FROM PUBLIC").unwrap();
    assert_eq!(everywhere.action, Action::Revoke);
    assert_eq!(everywhere.on, On::All(whole));
}

#[test]
fn the_ends_of_an_edge_come_with_it() {
    let granted = share("GRANT SELECT (_id, src), INSERT (src, dst, since) ON follows TO bob");
    let expected = [
        Privilege::Select(these([])),
        Privilege::Insert(these(["since"])),
    ];
    assert_eq!(granted.privileges, expected);
    for sql in [
        "GRANT UPDATE (src) ON follows TO bob",
        "GRANT INSERT (_src) ON follows TO bob",
        "GRANT INSERT (_id) ON post TO bob",
    ] {
        let refused = lowered(sql);
        assert!(
            matches!(refused, Err(SqlError::ImplicitColumnWrite { .. })),
            "{sql}: {refused:?}"
        );
    }
}

#[test]
fn a_condition_reads_the_row_and_whoever_asks() {
    for (sql, gql) in [
        ("owner = current_user", "row.owner = SESSION_USER"),
        (
            "post.likes >= 3 AND public",
            "row.likes >= 3 AND row.public",
        ),
        (
            "day > '2026-01-02'",
            "row.\"day\" > CAST('2026-01-02' AS DATE)",
        ),
    ] {
        assert_eq!(condition(sql), gql, "{sql}");
    }
    let edge = share("REVOKE SELECT ON follows WHERE since > 2020 FROM bob").condition;
    let edge = format_expr(&edge.unwrap(), &FormatOptions::default()).unwrap();
    assert_eq!(edge, "row.since > 2020");
}

#[test]
fn it_is_told_apart_before_it_is_lowered() {
    for (sql, verb) in [
        ("GRANT SELECT ON post TO bob", Verb::Grant),
        ("REVOKE SELECT ON post FROM bob", Verb::Revoke),
    ] {
        let parsed = Parsed::of(sql).unwrap();
        assert_eq!((parsed.verb(), parsed.effect()), (verb, Effect::Grants));
        assert!(sql.starts_with(&verb.to_string()));
        assert!(!parsed.returns());
        let definition = tables();
        let schema = GraphTypePropertySchema::try_from_definition(&definition).unwrap();
        assert!(parsed.shape(&schema).unwrap().columns.is_empty());
        let refused = leaph_sql::to_gql(sql, &schema);
        assert!(matches!(refused, Err(SqlError::GrantStatement)));
        let planned = leaph_sql::plan(sql, &schema, None);
        assert!(matches!(planned, Err(SqlError::GrantStatement)));
    }
}

#[test]
fn what_has_no_meaning_here_is_refused() {
    for (sql, construct) in [
        ("GRANT TRUNCATE ON post TO bob", Construct::Privilege),
        ("GRANT USAGE ON SCHEMA public TO bob", Construct::Privilege),
        ("GRANT ALL ON SCHEMA public TO bob", Construct::Privilege),
        (
            "GRANT ALL ON ALL SEQUENCES IN SCHEMA public TO bob",
            Construct::Privilege,
        ),
        (
            "GRANT ALL ON ALL TABLES IN SCHEMA other TO bob",
            Construct::Privilege,
        ),
        ("GRANT admin TO bob", Construct::Privilege),
        (
            "GRANT SELECT ON post TO bob WITH GRANT OPTION",
            Construct::Clause,
        ),
        (
            "GRANT SELECT ON post TO bob GRANTED BY ann",
            Construct::Clause,
        ),
        ("GRANT SELECT ON post TO current_user", Construct::Clause),
        (
            "REVOKE GRANT OPTION FOR SELECT ON post FROM bob",
            Construct::Clause,
        ),
        ("CREATE POLICY own ON post USING (true)", Construct::Policy),
    ] {
        let refused = lowered(sql);
        assert!(
            matches!(&refused, Err(SqlError::Unsupported { construct: why, .. }) if *why == construct),
            "{sql}: {refused:?}"
        );
    }
    for sql in [
        "GRANT SELECT ON nothing TO bob",
        "GRANT SELECT ON post WHERE likes = 1 TO nobody WHERE likes = 2",
        "GRANT SELECT (title) ON ALL TABLES IN SCHEMA public TO bob",
        "GRANT SELECT ON post",
        "REVOKE SELECT ON post TO bob",
        "GRANT SELECT ON pg_class TO bob",
        "GRANT SELECT ON post WHERE nothing = 1 TO bob",
    ] {
        assert!(lowered(sql).is_err(), "{sql}");
    }
}
