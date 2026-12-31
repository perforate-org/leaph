//! Constraints that a table gets while others write to it, and what is said of how it is stored.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::type_check::NoSchema;
use leaph_sql::schema::{Adopted, AlterTable, Binding, Constraint, SchemaChange, TableChange};
use leaph_sql::{Construct, Lowered, SqlError};

/// The schema change `sql` makes.
fn change(sql: &str) -> SchemaChange {
    let Lowered::Schema(change) = leaph_sql::lower(sql, &NoSchema).unwrap() else {
        panic!("{sql} is not a schema change");
    };
    change
}

/// What the `ALTER TABLE t` with `actions` changes.
fn altered(actions: &str) -> AlterTable {
    let SchemaChange::AlterTable(alter) = change(&format!("ALTER TABLE t {actions}")) else {
        panic!("{actions} alters no table");
    };
    alter
}

/// The construct that `sql` is refused for.
fn refused(sql: &str) -> Construct {
    let read = leaph_sql::lower(sql, &NoSchema);
    let Err(SqlError::Unsupported { construct, .. }) = read else {
        panic!("{sql}: {read:?}");
    };
    construct
}

#[test]
fn a_constraint_binds_all_rows_unless_it_is_not_valid() {
    let alter = altered(
        "ADD CONSTRAINT a FOREIGN KEY (x) REFERENCES u (id) ON DELETE CASCADE NOT VALID,
         ADD FOREIGN KEY (x) REFERENCES u (id) DEFERRABLE INITIALLY DEFERRED NOT VALID,
         ADD FOREIGN KEY (x) REFERENCES u (id) NOT DEFERRABLE NOT VALID,
         ADD FOREIGN KEY (x) REFERENCES u (id) NOT VALID NOT DEFERRABLE,
         ADD FOREIGN KEY (x) REFERENCES u (id),
         ADD UNIQUE (x)",
    );
    let binds: Vec<_> = alter
        .changes()
        .iter()
        .map(|change| {
            let TableChange::AddConstraint(constraint) = change else {
                panic!("{change:?}");
            };
            constraint.binds()
        })
        .collect();
    let (all, written) = (Binding::All, Binding::Written);
    assert_eq!(binds, [written, written, written, written, all, all]);

    let sql = "CREATE TABLE t (x int4, CONSTRAINT c CHECK (x > 0) NOT VALID)";
    let SchemaChange::CreateTable(table) = change(sql) else {
        panic!("{sql} creates no table");
    };
    let binds: Vec<_> = table.constraints().iter().map(Constraint::binds).collect();
    assert_eq!(binds, [all], "a new table has no rows to leave out");
}

#[test]
fn only_what_rows_are_looked_through_for_is_not_valid() {
    for sql in [
        "ALTER TABLE t ADD UNIQUE (x) NOT VALID",
        "ALTER TABLE t ADD PRIMARY KEY (x) NOT VALID",
        "ALTER TABLE t ADD COLUMN x int4 CHECK (x > 0) NOT VALID",
        "CREATE TABLE t (x int4 REFERENCES u (id) NOT VALID)",
    ] {
        assert_eq!(refused(sql), Construct::Constraint, "{sql}");
    }
}

#[test]
fn a_constraint_is_made_to_bind_all_rows_later() {
    let alter = altered("VALIDATE CONSTRAINT \"Ck\", VALIDATE CONSTRAINT Fk");
    let names = ["Ck", "fk"].map(|name| TableChange::ValidateConstraint(name.to_owned()));
    assert_eq!(alter.changes(), names);
}

#[test]
fn a_key_takes_over_a_unique_index() {
    let alter = altered(
        "ADD CONSTRAINT k PRIMARY KEY USING INDEX i, ADD PRIMARY KEY USING INDEX \"J\",
         ADD CONSTRAINT u UNIQUE USING INDEX i, ADD UNIQUE USING INDEX i",
    );
    let adopted: Vec<_> = alter
        .changes()
        .iter()
        .map(|change| {
            let TableChange::AdoptIndex(adopt) = change else {
                panic!("{change:?}");
            };
            (adopt.name(), adopt.key(), adopt.index())
        })
        .collect();
    let (key, unique) = (Adopted::Primary, Adopted::Unique);
    let wanted = [
        (Some("k"), key, "i"),
        (None, key, "J"),
        (Some("u"), unique, "i"),
        (None, unique, "i"),
    ];
    assert_eq!(adopted, wanted);
    let late = "ALTER TABLE t ADD UNIQUE USING INDEX i DEFERRABLE";
    assert_eq!(refused(late), Construct::Constraint);
}

#[test]
fn what_says_how_a_table_is_stored_changes_nothing() {
    for action in [
        "SET (fillfactor = 70, autovacuum_enabled = false, toast.autovacuum_enabled = off)",
        "RESET (fillfactor, parallel_workers)",
        "CLUSTER ON i",
        "SET WITHOUT CLUSTER",
        "ALTER COLUMN x SET STATISTICS 100",
        "ALTER x SET STATISTICS -1",
        "ALTER x SET STATISTICS DEFAULT",
        "ALTER x SET STORAGE EXTERNAL",
        "ALTER x SET STORAGE DEFAULT",
        "ALTER x SET COMPRESSION lz4",
        "ALTER x SET (n_distinct = -0.5)",
        "ALTER x RESET (n_distinct)",
    ] {
        assert_eq!(altered(action).changes(), [], "{action}");
    }
    let made = |rest: &str| {
        let (table, with) = ("CREATE TABLE t (x int4)", "CREATE INDEX i ON t");
        assert_eq!(change(&format!("{table} {rest}")), change(table), "{rest}");
        for of in ["(x)", "USING gin (x)", "USING bm25 (x)"] {
            let index = format!("{with} {of}");
            assert_eq!(change(&format!("{index} {rest}")), change(&index), "{rest}");
        }
    };
    made("WITH (fillfactor = 70)");
    made("WITH (fastupdate = 'off', deduplicate_items)");
    let some = change("CREATE INDEX i ON t (x) WITH (fillfactor = 70) WHERE true");
    assert_eq!(some, change("CREATE INDEX i ON t (x) WHERE true"));
    for sql in [
        "ALTER TABLE t SET (security = 1)",
        "ALTER TABLE t SET LOGGED",
        "CREATE TABLE t (x int4) WITH (oids = true)",
        "CREATE INDEX i ON t (x) WITH (toast.quick)",
    ] {
        assert_eq!(refused(sql), Construct::Clause, "{sql}");
    }
    for sql in [
        "ALTER TABLE t SET (fillfactor = )",
        "ALTER TABLE t SET ()",
        "ALTER TABLE t ALTER x SET STATISTICS",
        "ALTER TABLE t ALTER x SET STORAGE else",
        "ALTER TABLE t CLUSTER i",
    ] {
        let read = leaph_sql::lower(sql, &NoSchema);
        assert!(
            matches!(read, Err(SqlError::Syntax { .. })),
            "{sql}: {read:?}"
        );
    }
}
