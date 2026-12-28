//! What `CREATE`, `ALTER` and `DROP SEQUENCE` say, and what a column has a sequence for.

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{
    AlterSequence, ColumnChange, ColumnDefault, CreateSequence, Dependents, Dropped, Generated,
    Giving, OnExisting, OnMissing, SchemaChange, SequenceChange, Steps, TableChange,
};
use leaph_sql::{Lowered, Missteps, Parsed, SqlError, Verb};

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

fn change(sql: &str) -> SchemaChange {
    match leaph_sql::lower(sql, &People) {
        Ok(Lowered::Schema(change)) => change,
        other => panic!("{sql}: {other:?}"),
    }
}

fn created(sql: &str) -> CreateSequence {
    let SchemaChange::CreateSequence(create) = change(sql) else {
        panic!("{sql}");
    };
    create
}

fn altered(sql: &str) -> AlterSequence {
    let SchemaChange::AlterSequence(alter) = change(sql) else {
        panic!("{sql}");
    };
    alter
}

fn dropped(sql: &str) -> Dropped {
    let SchemaChange::DropSequence(drop) = change(sql) else {
        panic!("{sql}");
    };
    drop
}

/// The start, the increment, the least and the greatest of `steps`.
fn told(steps: Steps) -> [i64; 4] {
    [steps.start(), steps.by(), steps.least(), steps.most()]
}

fn refused(sql: &str) -> String {
    match leaph_sql::lower(sql, &People) {
        Ok(lowered) => panic!("{sql}: {lowered:?}"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_sequence_counts_as_it_is_told() {
    let (small, long) = (i64::from(i32::MAX), i64::MAX);
    for (said, wanted) in [
        ("", [1, 1, 1, long]),
        ("AS integer", [1, 1, 1, small]),
        ("AS pg_catalog.int4 MAXVALUE 2147483647", [1, 1, 1, small]),
        (
            "AS smallint INCREMENT -1",
            [-1, -1, i64::from(i16::MIN), -1],
        ),
        ("INCREMENT BY -2 MINVALUE -9 MAXVALUE 9", [9, -2, -9, 9]),
        ("START WITH +5 INCREMENT 10 CACHE 20", [5, 10, 1, long]),
        ("MINVALUE 0 NO MAXVALUE NO CYCLE", [0, 1, 0, long]),
        ("START 7 NO MINVALUE MAXVALUE 7", [7, 1, 1, 7]),
        ("MINVALUE 3 MAXVALUE 4 START 3", [3, 1, 3, 4]),
        (
            "MINVALUE -9223372036854775808",
            [i64::MIN, 1, i64::MIN, long],
        ),
        ("AS smallint MINVALUE -32768", [-32_768, 1, -32_768, 32_767]),
        (
            "AS int MINVALUE -2147483648",
            [i32::MIN.into(), 1, i32::MIN.into(), small],
        ),
    ] {
        let create = created(&format!("CREATE SEQUENCE s {said}"));
        assert_eq!(told(create.steps()), wanted, "{said}");
    }
}

#[test]
fn a_sequence_that_counts_as_none_can_is_refused() {
    for (said, why) in [
        ("INCREMENT 0", "INCREMENT must not be zero"),
        (
            "MINVALUE 5 MAXVALUE 5",
            "MINVALUE (5) must be less than MAXVALUE (5)",
        ),
        (
            "START 0",
            "START value (0) cannot be less than MINVALUE (1)",
        ),
        (
            "START 9 MAXVALUE 8",
            "START value (9) cannot be greater than MAXVALUE (8)",
        ),
        (
            "AS smallint MAXVALUE 32768",
            "32768 is out of range for the data type of the sequence",
        ),
        (
            "AS int MINVALUE -2147483649",
            "-2147483649 is out of range for the data type of the sequence",
        ),
    ] {
        assert_eq!(refused(&format!("CREATE SEQUENCE s {said}")), why);
    }
    for said in [
        "CYCLE",
        "AS text",
        "START 1.5",
        "START '1'",
        "START 9223372036854775808",
        "START 1 START 1",
        "AS",
        "NO START",
        "OWNED BY",
        "OWNED BY person",
        "OWNER TO me",
        "RESTART",
    ] {
        let _why = refused(&format!("CREATE SEQUENCE s {said}"));
    }
    let _why = refused("CREATE SEQUENCE other.s");
}

#[test]
fn a_sequence_may_belong_to_a_column() {
    let create = created("CREATE SEQUENCE IF NOT EXISTS public.\"S\" OWNED BY person.id");
    assert_eq!(create.name(), "S");
    assert_eq!(create.existing(), OnExisting::Keep);
    assert!(matches!(create.value_type(), ValueType::Int64 { .. }));
    let owner = create.owner().map(|owner| (owner.table(), owner.column()));
    assert_eq!(owner, Some(("Person", "Id")));
    let plain = created("CREATE SEQUENCE S OWNED BY NONE");
    assert_eq!((plain.name(), plain.owner()), ("s", None));
    assert_eq!(plain.existing(), OnExisting::Refuse);
}

#[test]
fn a_sequence_is_altered_and_dropped() {
    let alter = altered("ALTER SEQUENCE IF EXISTS public.s OWNED BY public.person.id");
    assert_eq!((alter.name(), alter.missing()), ("s", OnMissing::Ignore));
    let [SequenceChange::Owner(Some(owner))] = alter.changes() else {
        panic!("{alter:?}");
    };
    assert_eq!((owner.table(), owner.column()), ("Person", "Id"));
    for (said, wanted) in [
        ("RESTART", vec![SequenceChange::Restart(None)]),
        ("RESTART 5", vec![SequenceChange::Restart(Some(5))]),
        ("RESTART WITH -5", vec![SequenceChange::Restart(Some(-5))]),
        (
            "CACHE 9 RESTART -5 NO CYCLE OWNED BY NONE",
            vec![
                SequenceChange::Restart(Some(-5)),
                SequenceChange::Owner(None),
            ],
        ),
    ] {
        let alter = altered(&format!("ALTER SEQUENCE s {said}"));
        assert_eq!(alter.changes(), wanted, "{said}");
        assert_eq!(alter.missing(), OnMissing::Refuse);
    }
    for said in ["", "INCREMENT 2", "RESTART WITH", "RENAME a TO t", "CYCLE"] {
        let _why = refused(&format!("ALTER SEQUENCE s {said}"));
    }
    let drop = dropped("DROP SEQUENCE IF EXISTS public.s CASCADE");
    assert_eq!(drop.names(), ["s"]);
    assert_eq!(drop.missing(), OnMissing::Ignore);
    assert_eq!(drop.dependents(), Dependents::Drop);
    let drop = dropped("DROP SEQUENCE s");
    assert_eq!(drop.missing(), OnMissing::Refuse);
    assert_eq!(drop.dependents(), Dependents::Refuse);
    let drop = dropped("DROP SEQUENCE s, public.\"T\"");
    assert_eq!(drop.names(), ["s", "T"]);
    let _why = refused("DROP SEQUENCE s,");
}

#[test]
fn a_statement_of_a_sequence_is_called_so_and_defines() {
    for (sql, verb, called) in [
        ("CREATE SEQUENCE s", Verb::CreateSequence, "CREATE SEQUENCE"),
        (
            "ALTER SEQUENCE s RESTART",
            Verb::AlterSequence,
            "ALTER SEQUENCE",
        ),
        ("DROP SEQUENCE s", Verb::DropSequence, "DROP SEQUENCE"),
    ] {
        let parsed = Parsed::of(sql).unwrap();
        assert_eq!(parsed.verb(), verb);
        assert_eq!(parsed.verb().to_string(), called);
        assert_eq!(parsed.effect(), leaph_sql::Effect::Defines);
        assert!(!parsed.returns());
        let program = leaph_sql::to_gql(sql, &People);
        assert!(matches!(program, Err(SqlError::SchemaStatement)), "{sql}");
    }
}

/// What the only change of `sql` declares of its column.
fn said(sql: &str) -> ColumnChange {
    let SchemaChange::AlterTable(alter) = change(sql) else {
        panic!("{sql}");
    };
    match alter.changes() {
        [TableChange::AlterColumn(alter)] => alter.said().clone(),
        other => panic!("{sql}: {other:?}"),
    }
}

#[test]
fn a_column_may_have_a_sequence_later() {
    let alter = |said: &str| format!("ALTER TABLE ONLY public.person ALTER COLUMN id {said}");
    let ColumnChange::Identity(Giving::Always, steps, called) = said(&alter(
        "ADD GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME public.person_id_seq START WITH 10 \
         INCREMENT BY 1 NO MINVALUE NO MAXVALUE CACHE 1)",
    )) else {
        panic!("an identity");
    };
    assert_eq!(told(steps), [10, 1, 1, i32::MAX.into()]);
    assert_eq!(called.as_deref(), Some("person_id_seq"));
    for (stated, wanted) in [
        (
            "DROP IDENTITY IF EXISTS",
            ColumnChange::NoIdentity(OnMissing::Ignore),
        ),
        ("DROP IDENTITY", ColumnChange::NoIdentity(OnMissing::Refuse)),
        (
            "SET GENERATED BY DEFAULT",
            ColumnChange::Giving(Giving::ByDefault),
        ),
        ("SET GENERATED ALWAYS", ColumnChange::Giving(Giving::Always)),
        ("RESTART", ColumnChange::Restart(None)),
        ("RESTART WITH 100", ColumnChange::Restart(Some(100))),
        (
            "SET DEFAULT nextval('public.person_id_seq'::regclass)",
            ColumnChange::Default(Some(ColumnDefault::Next("person_id_seq".to_owned()))),
        ),
    ] {
        assert_eq!(said(&alter(stated)), wanted, "{stated}");
    }
    for stated in [
        "ADD GENERATED ALWAYS",
        "ADD DEFAULT 5",
        "SET GENERATED",
        "SET DEFAULT nextval('other.s')",
        "SET DEFAULT nextval($1)",
        "SET DEFAULT nextval(pg_get_serial_sequence('person', 'id'))",
    ] {
        let _why = refused(&alter(stated));
    }
}

#[test]
fn a_new_column_may_count_by_a_sequence_that_is_there() {
    let SchemaChange::CreateTable(table) = change(
        "CREATE TABLE t (
           a bigint DEFAULT nextval('S')::bigint NOT NULL,
           b int DEFAULT pg_catalog.nextval('\"S\"'),
           c int GENERATED BY DEFAULT AS IDENTITY (START 5 INCREMENT 5))",
    ) else {
        panic!("a table");
    };
    let defaults: Vec<_> = table
        .columns()
        .iter()
        .map(|column| column.default())
        .collect();
    let next = |name: &str| ColumnDefault::Next(name.to_owned());
    let (folded, quoted) = (next("s"), next("S"));
    let [
        a,
        b,
        Some(ColumnDefault::Generated(Generated::Identity(steps))),
    ] = &*defaults
    else {
        panic!("{defaults:?}");
    };
    assert_eq!((*a, *b), (Some(&folded), Some(&quoted)));
    assert_eq!(told(*steps), [5, 5, 1, i32::MAX.into()]);
}

#[test]
fn a_host_keeps_how_a_sequence_counts() {
    let steps = created("CREATE SEQUENCE s AS int START 5 INCREMENT 2 MINVALUE 3").steps();
    let [start, by, least, most] = told(steps);
    assert_eq!(Steps::new(start, by, least, most), Ok(steps));
    assert_eq!(Steps::new(1, 0, 1, 9), Err(Missteps::Nowhere));
    let ends = Missteps::Ends { least: 9, most: 9 };
    assert_eq!(Steps::new(9, 1, 9, 9), Err(ends));
    let start = Missteps::Start {
        start: 10,
        least: 1,
        most: 9,
    };
    assert_eq!(Steps::new(10, 1, 1, 9), Err(start));
}

#[test]
fn a_sequence_of_another_type_ends_where_that_does() {
    let [small, int, big] = ["smallint", "int", "bigint"].map(|name| {
        let sql = format!("CREATE SEQUENCE s AS {name}");
        created(&sql).value_type().clone()
    });
    let wider = Steps::of(&int).retyped(&int, &big).unwrap();
    assert_eq!(wider, Steps::of(&big));
    let some = Steps::new(1, 1, 1, 40_000).unwrap();
    assert_eq!(some.retyped(&int, &big), Ok(some), "it says so itself");
    assert_eq!(some.retyped(&int, &small), Err(Missteps::Type(40_000)));
    let down = Steps::new(-1, -1, i32::MIN.into(), -1).unwrap();
    let narrower = Steps::new(-1, -1, i16::MIN.into(), -1);
    assert_eq!(down.retyped(&int, &small), narrower);
}
