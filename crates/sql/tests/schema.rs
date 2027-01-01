//! SQL DDL as changes to the graph's schema, and those changes as GQL graph types.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{GraphTypeDefinition, ValueType};
use leaph_gql::format::{FormatOptions, format_expr};
use leaph_gql::token::Span;
use leaph_gql::type_check::{GraphTypePropertySchema, NoSchema, PropertySchema};
use leaph_gql::value::vector::Distance;
use leaph_sql::schema::{
    AlterTable, Column, ColumnChange, ColumnDefault, Constraint, Contents, CreateIndex, Dependents,
    Direction, Formula, Generated, IndexColumn, IndexKey, Method, Mode, Nullability, Nulls,
    OnDelete, OnExisting, OnMissing, Rule, SchemaChange, Shape, Steps, Storage, Table, TableChange,
    Uniqueness,
};
use leaph_sql::{Construct, Lowered, SqlError};

/// The schema change `sql` makes, read against `schema`.
fn change_in(sql: &str, schema: &dyn PropertySchema) -> SchemaChange {
    let Lowered::Schema(change) = leaph_sql::lower(sql, schema).unwrap() else {
        panic!("{sql} is not a schema change");
    };
    change
}

/// The table `sql` creates.
fn created(sql: &str) -> Table {
    let SchemaChange::CreateTable(table) = change_in(sql, &NoSchema) else {
        panic!("{sql} creates no table");
    };
    table
}

/// What the `ALTER TABLE` `sql` changes, read against `schema`.
fn altered(sql: &str, schema: &dyn PropertySchema) -> AlterTable {
    let SchemaChange::AlterTable(alter) = change_in(sql, schema) else {
        panic!("{sql} alters no table");
    };
    alter
}

/// The index `sql` makes, read against `schema`.
fn indexed(sql: &str, schema: &dyn PropertySchema) -> CreateIndex {
    let SchemaChange::CreateIndex(create) = change_in(sql, schema) else {
        panic!("{sql} makes no index");
    };
    create
}

/// `constraint` in a few words: its name, what it is, and when it is checked.
fn shown(constraint: &Constraint) -> String {
    let rule = match constraint.rule() {
        Rule::Primary(columns) => format!("key {}", columns.join(" ")),
        Rule::Unique(columns, nulls) => {
            let alike = match nulls {
                Nulls::Distinct => "",
                Nulls::Alike => ", null as well,",
            };
            format!("unique{alike} {}", columns.join(" "))
        }
        Rule::References(reference) => format!(
            "{} names {}.{} {:?} {:?}",
            reference.columns().join(" "),
            reference.table(),
            reference.keys().join(" "),
            reference.on_delete(),
            reference.on_update()
        ),
        Rule::Check(check) => format!(
            "check {} is {} of {}",
            check.written(),
            format_expr(check.value(), &FormatOptions::default()).unwrap(),
            check.columns().join(" ")
        ),
        other => format!("{other:?}"),
    };
    let name = constraint.name().unwrap_or("-");
    format!("{name}: {rule} {:?}", constraint.checked())
}

/// All that the rows of `table` keep to, [`shown`].
fn kept(table: &Table) -> Vec<String> {
    table.constraints().iter().map(shown).collect()
}

/// The schema a graph type made of `tables` gives.
fn schema_of(tables: &[Table]) -> GraphTypePropertySchema {
    GraphTypePropertySchema::try_from_definition(&GraphTypeDefinition {
        span: Span::DUMMY,
        elements: tables.iter().flat_map(Table::graph_type_elements).collect(),
    })
    .unwrap()
}

/// The construct `sql` is refused for.
fn refused(sql: &str) -> Construct {
    match leaph_sql::lower(sql, &NoSchema) {
        Err(SqlError::Unsupported { construct, .. }) => construct,
        other => panic!("{sql}: expected Unsupported, got {other:?}"),
    }
}

/// The tables `person` and `knows`, of vertices and of edges.
struct Known;

impl PropertySchema for Known {
    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["knows".to_owned()]
    }
}

#[test]
fn a_vertex_table_declares_typed_columns_and_its_key() {
    let table = created(
        "CREATE TABLE Person (
           email text PRIMARY KEY,
           name text NOT NULL,
           age int4 UNIQUE,
           plan text DEFAULT 'free'
         ) STRICT",
    );
    assert_eq!(table.name(), "person", "an unquoted name is stored folded");
    assert_eq!(table.shape(), &Shape::Vertex);
    assert_eq!(table.mode(), Mode::Strict);
    assert_eq!(table.existing(), OnExisting::Refuse);
    assert_eq!(table.primary_key(), Some(&["email".to_owned()][..]));
    assert_eq!(kept(&table), ["-: key email Each", "-: unique age Each"]);
    let columns = table.columns();
    let names: Vec<&str> = columns.iter().map(Column::name).collect();
    assert_eq!(names, ["email", "name", "age", "plan"]);
    let [email, name, age, plan] = columns else {
        panic!("four columns");
    };
    assert_eq!(email.nullability(), Nullability::NotNull);
    assert_eq!(name.nullability(), Nullability::NotNull);
    assert!(matches!(age.value_type(), ValueType::Int32 { .. }));
    assert!(matches!(plan.default(), Some(ColumnDefault::Value(_))));
    assert_eq!(plan.storage(), Storage::Record);
}

#[test]
fn a_vertex_table_may_store_a_column_inline() {
    let person = created("CREATE TABLE person (age int4 STORAGE INLINE, name text)");
    let [age, _] = person.columns() else {
        panic!("two columns");
    };
    assert_eq!(age.storage(), Storage::Inline);
    let elements = person.graph_type_elements();
    let [leaph_gql::ast::GraphTypeElement::Node(node)] = elements.as_slice() else {
        panic!("one node type");
    };
    let inline: Vec<bool> = node
        .properties
        .iter()
        .map(|property| property.inline)
        .collect();
    assert_eq!(inline, [true, false]);
}

#[test]
fn a_column_may_be_an_array_or_an_interval() {
    let table = created(
        "CREATE TABLE t (a text[] NOT NULL, b int[3][], c interval DEFAULT '1 day', \
         d timestamp with time zone[ ])",
    );
    let [a, b, c, d] = table.columns() else {
        panic!("four columns");
    };
    let element = |ty: &ValueType| {
        let ValueType::List {
            element_type,
            max_length: None,
            ..
        } = ty
        else {
            panic!("{ty:?} is no list");
        };
        (**element_type).clone()
    };
    assert!(matches!(element(a.value_type()), ValueType::String { .. }));
    assert_eq!(a.nullability(), Nullability::NotNull);
    assert!(matches!(
        element(&element(b.value_type())),
        ValueType::Int32 { .. }
    ));
    assert_eq!(*c.value_type(), ValueType::Duration);
    let Some(ColumnDefault::Value(value)) = c.default() else {
        panic!("a default");
    };
    let day = leaph_gql::Value::Duration(0, 86_400_000_000_000);
    assert_eq!(value.value().kind, leaph_gql::ast::ExprKind::Literal(day));
    assert_eq!(value.written(), "'1 day'");
    assert!(matches!(
        element(d.value_type()),
        ValueType::ZonedDateTime { .. }
    ));
}

#[test]
fn the_type_of_a_column_may_be_called_as_postgresql_keeps_it() {
    let kept = created(
        "CREATE TABLE t (id pg_catalog.int8 PRIMARY KEY, a \"varchar\"(3), b \"pg_catalog\".\"_text\")",
    );
    let plain = created("CREATE TABLE t (id bigint PRIMARY KEY, a varchar(3), b text[])");
    assert_eq!(kept, plain);
}

#[test]
fn an_array_may_be_written_as_the_standard_writes_it() {
    let plain = created("CREATE TABLE t (id int PRIMARY KEY, a varchar(3)[], b int[] NOT NULL)");
    let sql = "CREATE TABLE t (id int PRIMARY KEY, a varchar(3) array, b int ARRAY[4] NOT NULL)";
    assert_eq!(created(sql), plain);
    let one = |sql: &str| format!("{:?}", leaph_sql::to_gql(sql, &NoSchema).unwrap());
    for (standard, own) in [("text ARRAY", "text[]"), ("int array[2]", "int[2]")] {
        let given = |of: &str| one(&format!("SELECT $1::{of} AS a, CAST('{{}}' AS {of}) AS b"));
        assert_eq!(given(standard), given(own), "{standard}");
    }
}

#[test]
fn a_table_level_primary_key_names_one_of_the_columns() {
    let table = created(r#"CREATE TABLE IF NOT EXISTS "Tag" (name text, PRIMARY KEY (NAME))"#);
    assert_eq!(table.name(), "Tag", "a quoted name keeps its case");
    assert_eq!(table.existing(), OnExisting::Keep);
    assert_eq!(kept(&table), ["-: key name Each"]);
    let [name] = table.columns() else {
        panic!("one column");
    };
    assert_eq!(name.nullability(), Nullability::NotNull);
}

#[test]
fn serial_and_uuid_defaults_are_generated_by_the_host() {
    let table = created(
        "CREATE TABLE ticket (
           n bigserial PRIMARY KEY,
           code text DEFAULT gen_random_uuid(),
           a uuid DEFAULT uuid_generate_v4(),
           b UUID NOT NULL DEFAULT uuidv7(),
           c uuid DEFAULT 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'
         )",
    );
    let [number, code, a, b, c] = table.columns() else {
        panic!("five columns");
    };
    for column in [a, b, c] {
        assert_eq!(column.value_type(), &ValueType::Uuid);
    }
    assert_eq!(
        [a, b].map(Column::default),
        [Generated::RandomUuid, Generated::TimelyUuid]
            .map(ColumnDefault::Generated)
            .each_ref()
            .map(Some)
    );
    assert!(matches!(c.default(), Some(ColumnDefault::Value(_))));
    assert!(matches!(number.value_type(), ValueType::Int64 { .. }));
    let steps = Steps::of(number.value_type());
    assert_eq!(
        number.default(),
        Some(&ColumnDefault::Generated(Generated::Serial(steps)))
    );
    assert_eq!(
        code.default(),
        Some(&ColumnDefault::Generated(Generated::RandomUuid))
    );
}

#[test]
fn an_identity_column_is_generated_and_never_null() {
    let table = created(
        "CREATE TABLE ticket (
           a bigserial,
           b int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
           c smallint GENERATED ALWAYS AS IDENTITY
         )",
    );
    let columns = table.columns().iter();
    let columns: Vec<_> = columns
        .map(|column| (column.default(), column.nullability()))
        .collect();
    let [a, b, c] = table.columns() else {
        panic!("three columns");
    };
    let steps = [a, b, c].map(|column| Steps::of(column.value_type()));
    assert_eq!(
        steps.map(|steps| steps.most()),
        [i64::MAX, i32::MAX.into(), i16::MAX.into()]
    );
    let wanted = [
        Generated::Serial(steps[0]),
        Generated::Identity(steps[1]),
        Generated::Always(steps[2]),
    ];
    let wanted = wanted.map(ColumnDefault::Generated);
    let wanted = wanted
        .iter()
        .map(|default| (Some(default), Nullability::NotNull));
    assert_eq!(columns, wanted.collect::<Vec<_>>());
    for refused in [
        "a int, b int GENERATED ALWAYS AS (a + 1)",
        "a int, b int GENERATED ALWAYS AS (a + 1) VIRTUAL",
        "a int, b int GENERATED BY DEFAULT AS (a + 1) STORED",
        "a int, b int DEFAULT 1 GENERATED ALWAYS AS (a + 1) STORED",
        "a int, b int GENERATED ALWAYS AS (max(a)) STORED",
        "a int, b int GENERATED ALWAYS AS (c + 1) STORED",
        "a int GENERATED ALWAYS AS IDENTITY (START WITH 5 START WITH 5)",
        "a int GENERATED ALWAYS AS IDENTITY (OWNED BY t.a)",
        "a smallint GENERATED ALWAYS AS IDENTITY (MAXVALUE 2147483647)",
        "a int GENERATED ALWAYS AS IDENTITY (CYCLE)",
        "a int GENERATED ALWAYS AS IDENTITY (NO START)",
        "a int GENERATED ALWAYS AS IDENTITY (START WITH 'x')",
        "a int DEFAULT 1 GENERATED ALWAYS AS IDENTITY",
        "a serial GENERATED ALWAYS AS IDENTITY",
        "a int GENERATED AS IDENTITY",
    ] {
        let sql = format!("CREATE TABLE t ({refused})");
        assert!(leaph_sql::lower(&sql, &NoSchema).is_err(), "{refused}");
    }
}

#[test]
fn an_edge_table_declares_its_endpoints_and_inline_columns() {
    let table = created(
        "CREATE EDGE TABLE follows (
           FROM person TO person,
           FROM person TO company,
           since date STORAGE INLINE NOT NULL,
           note text
         ) ON DELETE CASCADE",
    );
    let Shape::Edge(edge) = table.shape() else {
        panic!("an edge table");
    };
    let pairs: Vec<(&str, &str)> = edge
        .connections()
        .iter()
        .map(|connection| (connection.from(), connection.to()))
        .collect();
    assert_eq!(pairs, [("person", "person"), ("person", "company")]);
    assert_eq!(edge.on_delete(), OnDelete::Cascade);
    assert_eq!(table.mode(), Mode::Open);
    let [since, note] = table.columns() else {
        panic!("two columns");
    };
    assert_eq!(since.storage(), Storage::Inline);
    assert_eq!(since.nullability(), Nullability::NotNull);
    assert_eq!(note.storage(), Storage::Record);
}

#[test]
fn tables_are_the_node_and_edge_types_of_a_graph_type() {
    let person = created("CREATE TABLE person (name text NOT NULL, age int8)");
    let company = created("CREATE TABLE company (name text)");
    let follows = created(
        "CREATE EDGE TABLE follows (FROM person TO person, FROM person TO company, since date)",
    );
    assert_eq!(
        follows.graph_type_elements().len(),
        2,
        "one edge type per pair"
    );
    let schema = schema_of(&[person, company, follows]);
    let mut labels = schema.node_labels();
    labels.sort();
    assert_eq!(labels, ["company", "person"]);
    let person_columns: Vec<(String, bool)> = schema
        .node_property_types(&["person".to_owned()])
        .into_iter()
        .map(|(name, _, required)| (name, required))
        .collect();
    assert_eq!(
        person_columns,
        [("name".to_owned(), true), ("age".to_owned(), false)]
    );
    let since: Vec<String> = schema
        .edge_property_types("follows")
        .into_iter()
        .map(|(name, _, _)| name)
        .collect();
    assert_eq!(since, ["since"]);
    let mut endpoints = schema.edge_endpoint_types("follows");
    endpoints.sort();
    assert_eq!(
        endpoints,
        [
            (vec!["person".to_owned()], vec!["company".to_owned()]),
            (vec!["person".to_owned()], vec!["person".to_owned()]),
        ]
    );

    // The declared table reads as SQL reads any declared label.
    let plan = leaph_sql::plan("SELECT * FROM Person WHERE age > 30", &schema, None).unwrap();
    assert!(!plan.ops().is_empty());
}

#[test]
fn names_of_declared_labels_and_columns_match_in_any_case() {
    let schema = schema_of(&[
        created(r#"CREATE TABLE "Person" ("firstName" text, age int4)"#),
        created(r#"CREATE TABLE "Company" (name text)"#),
    ]);
    let alter = altered("ALTER TABLE person DROP COLUMN FIRSTNAME", &schema);
    assert_eq!(
        (alter.table(), alter.missing()),
        ("Person", OnMissing::Refuse)
    );
    let [TableChange::DropColumn(drop)] = alter.changes() else {
        panic!("not DropColumn");
    };
    assert_eq!(drop.column(), "firstName");
    assert_eq!(drop.missing(), OnMissing::Refuse);
    assert_eq!(drop.dependents(), Dependents::Refuse);
    let alter = "ALTER TABLE IF EXISTS ONLY PERSON ADD COLUMN nick text NOT NULL";
    let alter = altered(alter, &schema);
    assert_eq!(
        (alter.table(), alter.missing()),
        ("Person", OnMissing::Ignore)
    );
    let [TableChange::AddColumn(add)] = alter.changes() else {
        panic!("not AddColumn");
    };
    assert_eq!(add.column().name(), "nick");
    assert_eq!(add.column().nullability(), Nullability::NotNull);
    let SchemaChange::CreateTable(table) =
        change_in("CREATE EDGE TABLE works (FROM person TO company)", &schema)
    else {
        panic!("not CreateTable");
    };
    let Shape::Edge(edge) = table.shape() else {
        panic!("an edge table");
    };
    let [connection] = edge.connections() else {
        panic!("one pair");
    };
    assert_eq!((connection.from(), connection.to()), ("Person", "Company"));
    let SchemaChange::DropTable(drop) = change_in("DROP TABLE IF EXISTS company", &schema) else {
        panic!("not DropTable");
    };
    assert_eq!(drop.names(), ["Company"]);
    assert_eq!(drop.missing(), OnMissing::Ignore);
}

#[test]
fn a_condition_of_a_row_reads_its_columns() {
    let table = created(
        r#"CREATE TABLE p (
             a int4 CHECK (a > 0) CHECK (A < 9 -- not more
             ),
             "firstName" text CONSTRAINT named CHECK (length("firstName") <= 3),
             born date,
             CHECK (p.a <> 5 OR born > '2020-01-02'),
             CHECK (true)
           )"#,
    );
    assert_eq!(
        kept(&table),
        [
            "-: check a > 0 is a > 0 of a Each",
            "-: check A < 9 is a < 9 of a Each",
            "named: check length(\"firstName\") <= 3 is CHAR_LENGTH(firstName) <= 3 of firstName Each",
            "-: check p.a <> 5 OR born > '2020-01-02' is a <> 5 OR born > CAST('2020-01-02' AS DATE) of a born Each",
            "-: check true is TRUE of  Each",
        ]
    );
    let schema = schema_of(&[created("CREATE TABLE \"P\" (a int4)")]);
    let alter = altered(
        "ALTER TABLE p ADD CHECK (a > 0), ADD COLUMN b int4 CHECK (b > a), ADD CHECK (b <> 7)",
        &schema,
    );
    let checks = alter.changes().iter().flat_map(|change| {
        if let TableChange::AddColumn(add) = change {
            add.constraints().iter().map(shown).collect()
        } else if let TableChange::AddConstraint(constraint) = change {
            vec![shown(constraint)]
        } else {
            panic!("{change:?}")
        }
    });
    assert_eq!(
        checks.collect::<Vec<_>>(),
        [
            "-: check a > 0 is a > 0 of a Each",
            "-: check b > a is b > a of a b Each",
            "-: check b <> 7 is b <> 7 of b Each",
        ],
        "a column that is being added can be read"
    );
    for sql in [
        "CREATE TABLE p (a int4, CHECK (b > 0))",
        "CREATE TABLE p (a int4, CHECK (_id > 0))",
        "CREATE EDGE TABLE p (FROM a TO b, CHECK (src > 0))",
    ] {
        let read = leaph_sql::lower(sql, &NoSchema);
        assert!(
            matches!(read, Err(SqlError::UnknownColumn { .. })),
            "{sql}: {read:?}"
        );
    }
    assert_eq!(
        refused("CREATE TABLE p (a int4, CHECK (a IN (SELECT 1)))"),
        Construct::Subquery
    );
    assert!(
        matches!(
            leaph_sql::lower("CREATE TABLE p (a int4, CHECK a > 0)", &NoSchema),
            Err(SqlError::Syntax { .. })
        ),
        "the condition is in parentheses"
    );
}

#[test]
fn constraints_and_storage_it_does_not_give_a_meaning_are_refused() {
    assert_eq!(
        refused("CREATE EDGE TABLE f (FROM a TO b, n int8 PRIMARY KEY)"),
        Construct::EdgeKey
    );
    for sql in [
        "CREATE TABLE p (a int4 PRIMARY KEY, b int4 PRIMARY KEY)",
        "CREATE TABLE p (a int4 PRIMARY KEY, b int4, PRIMARY KEY (b))",
        "CREATE TABLE p (a int4 CHECK (a > $1))",
        "CREATE TABLE p (a int4, CHECK (sum(a) > 0))",
        "CREATE TABLE p (a int4, CHECK (generate_series(1, a) > 0))",
        "CREATE TABLE p (a int4, CHECK (a > 0) DEFERRABLE)",
        "CREATE TABLE p (a text COLLATE \"C\")",
        "CREATE TABLE p (a int4 REFERENCES q (a) MATCH FULL)",
        "CREATE TABLE p (a int4 REFERENCES q (a) ON DELETE SET NULL (a))",
        "ALTER TABLE p ADD COLUMN a int4 PRIMARY KEY",
        "ALTER TABLE p ALTER COLUMN a TYPE int4 USING sum(a)",
        "ALTER TABLE p ALTER COLUMN a TYPE int4 USING a + $1",
        "ALTER TABLE p ALTER COLUMN a TYPE int4 USING generate_series(1, a)",
    ] {
        assert_eq!(refused(sql), Construct::Constraint, "{sql}");
    }
    assert_eq!(
        refused("CREATE TABLE p (a int4) ON DELETE CASCADE"),
        Construct::Clause
    );
    assert_eq!(
        refused("ALTER TABLE p ADD COLUMN a serial, ADD PRIMARY KEY (a), ADD EXCLUDE (a WITH =)"),
        Construct::Constraint
    );
    for sql in [
        "CREATE TABLE pg_catalog.p (a int4)",
        "ALTER TABLE p ALTER COLUMN a SET CYCLE",
        "ALTER TABLE p ALTER COLUMN a TYPE serial",
        "CREATE INDEX i ON p USING gist (a)",
        "CREATE UNIQUE INDEX i ON p USING gin (a)",
        "CREATE INDEX i ON p USING gin (a DESC)",
        "CREATE INDEX i ON p USING gin (a gin_trgm_ops)",
        "CREATE INDEX i ON p USING gin (a) INCLUDE (b)",
        "CREATE INDEX i ON p (a jsonb_path_ops)",
        "CREATE UNIQUE INDEX i ON p USING bm25 (a)",
        "CREATE INDEX i ON p USING bm25 (a, b)",
        "CREATE INDEX i ON p USING bm25 (a DESC)",
        "CREATE INDEX i ON p USING bm25 (a) WITH (text_config = 'english')",
        "CREATE UNIQUE INDEX i ON p USING hnsw (a vector_l2_ops)",
        "CREATE INDEX i ON p USING hnsw (a vector_l2_ops, b vector_l2_ops)",
        "CREATE INDEX i ON p USING hnsw (a text_pattern_ops)",
        "CREATE INDEX i ON p (a vector_l2_ops)",
        "CREATE INDEX i ON p (a) WHERE a > 1 INCLUDE (b)",
        "CREATE INDEX i ON p (a int4_ops)",
    ] {
        assert_eq!(refused(sql), Construct::Clause, "{sql}");
    }
    for sql in [
        "CREATE INDEX i ON p USING bm25 (lower(a))",
        "CREATE INDEX i ON p USING hnsw ((a + a) vector_l2_ops)",
        "CREATE INDEX i ON p USING bm25 ((a || b))",
    ] {
        assert_eq!(refused(sql), Construct::Expression, "{sql}");
    }
    for sql in [
        "CREATE ROLE r",
        "ALTER INDEX i ATTACH PARTITION j",
        "ALTER VIEW v ALTER COLUMN a SET DEFAULT 1",
        "ALTER ROLE r RENAME TO q",
        "DROP ROLE r",
    ] {
        assert_eq!(refused(sql), Construct::Statement, "{sql}");
    }
    for sql in [
        "CREATE TABLE p (a int4 CONSTRAINT c)",
        "CREATE TABLE p (a int4, CONSTRAINT c)",
        "CREATE TABLE p (a int4 STORAGE plain)",
    ] {
        assert!(
            matches!(
                leaph_sql::lower(sql, &NoSchema),
                Err(SqlError::Syntax { .. })
            ),
            "{sql}"
        );
    }
}

#[test]
fn columns_every_table_has_and_repeated_columns_are_refused() {
    let implicit = |sql: &str, column: &str| {
        let lowered = leaph_sql::lower(sql, &Known);
        assert!(
            matches!(&lowered, Err(SqlError::ImplicitColumn(name)) if name == column),
            "{sql}: {lowered:?}"
        );
    };
    implicit("CREATE TABLE p (_ID int8)", "_ID");
    implicit("ALTER TABLE person ADD COLUMN _id int8", "_id");
    for column in ["_id", "_src", "_dst", "src", "dst"] {
        implicit(
            &format!("CREATE EDGE TABLE f (FROM a TO b, {column} int8)"),
            column,
        );
        implicit(
            &format!("ALTER TABLE knows ADD COLUMN {column} int8"),
            column,
        );
    }
    // `id` is a name like any other, and so are an edge's endpoints in a vertex table.
    for sql in [
        "CREATE TABLE p (id int8 PRIMARY KEY, src int8, _dst int8)",
        "CREATE EDGE TABLE f (FROM a TO b, id int8)",
        "ALTER TABLE person ADD COLUMN id int8",
        "ALTER TABLE knows ADD COLUMN id int8",
    ] {
        assert!(leaph_sql::lower(sql, &Known).is_ok(), "{sql}");
    }
    assert!(matches!(
        leaph_sql::lower(r#"CREATE TABLE p (a int4, "A" int4)"#, &NoSchema),
        Err(SqlError::RedeclaredColumn { column, .. }) if column == "A"
    ));
    assert!(matches!(
        leaph_sql::lower("CREATE TABLE p (a int4, PRIMARY KEY (b))", &NoSchema),
        Err(SqlError::UnknownColumn { column, .. }) if column == "b"
    ));
}

#[test]
fn a_query_entry_point_refuses_a_schema_change() {
    assert!(matches!(
        leaph_sql::to_gql("DROP TABLE p", &NoSchema),
        Err(SqlError::SchemaStatement)
    ));
    assert!(matches!(
        leaph_sql::lower("SELECT 1", &NoSchema),
        Ok(Lowered::Gql { .. })
    ));
}

/// `definition` after the statement `sql`, applied as `ALTER GRAPH TYPE` changes.
fn after(definition: &GraphTypeDefinition, sql: &str) -> Result<GraphTypeDefinition, SqlError> {
    let schema = GraphTypePropertySchema::try_from_definition(definition).unwrap();
    let alterations = change_in(sql, &schema).alterations(definition)?;
    Ok(leaph_gql::validate::alter_graph_type(
        definition,
        &alterations,
    )?)
}

#[test]
fn ddl_statements_change_a_graph_type_one_difference_at_a_time() {
    let empty = GraphTypeDefinition {
        span: Span::DUMMY,
        elements: Vec::new(),
    };
    let mut definition = after(&empty, "CREATE TABLE person (name text NOT NULL)").unwrap();
    for sql in [
        "CREATE TABLE IF NOT EXISTS Person (other text)",
        "CREATE EDGE TABLE knows (FROM person TO person)",
        "ALTER TABLE Person ADD COLUMN age int8",
        "ALTER TABLE knows ADD COLUMN since date",
        "ALTER TABLE person DROP COLUMN IF EXISTS height",
        "ALTER TABLE PERSON DROP COLUMN NAME, ADD COLUMN IF NOT EXISTS AGE text",
        "ALTER TABLE person ALTER AGE TYPE int4, ALTER age SET NOT NULL, ALTER age SET DEFAULT 7",
        "ALTER TABLE person ADD UNIQUE (age), DROP CONSTRAINT x",
        "CREATE INDEX i ON person (age)",
        "DROP INDEX i",
        "DROP TABLE IF EXISTS company",
    ] {
        definition = after(&definition, sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let schema = GraphTypePropertySchema::try_from_definition(&definition).unwrap();
    let person: Vec<String> = schema
        .node_property_types(&["person".to_owned()])
        .into_iter()
        .map(|(name, _, _)| name)
        .collect();
    assert_eq!(person, ["age"]);
    let types = schema.node_property_types(&["person".to_owned()]);
    let [(_, ValueType::Int32 { .. }, true)] = types.as_slice() else {
        panic!("{types:?}");
    };
    let declared = format!("{definition:?}");
    assert!(declared.contains("default_value: Some"), "{declared}");
    let undone = "ALTER TABLE person ALTER age DROP NOT NULL, ALTER age DROP DEFAULT";
    let undone = format!("{:?}", after(&definition, undone).unwrap());
    assert!(!undone.contains("default_value: Some"), "{undone}");
    assert!(!undone.contains("not_null: true"), "{undone}");
    let knows: Vec<String> = schema
        .edge_property_types("knows")
        .into_iter()
        .map(|(name, _, _)| name)
        .collect();
    assert_eq!(knows, ["since"]);

    assert!(matches!(
        after(&definition, "CREATE TABLE person (x text)"),
        Err(SqlError::TableExists(name)) if name == "person"
    ));
    assert!(matches!(
        after(&definition, "DROP TABLE company"),
        Err(SqlError::UnknownTable(_))
    ));
    assert!(matches!(
        after(&definition, "ALTER TABLE person DROP COLUMN height"),
        Err(SqlError::UnknownColumn { .. })
    ));
    assert!(matches!(
        after(&definition, "ALTER TABLE person ALTER height SET NOT NULL"),
        Err(SqlError::UnknownColumn { .. })
    ));
    // An edge table still connects person.
    assert!(matches!(
        after(&definition, "DROP TABLE person"),
        Err(SqlError::GraphTable(_))
    ));
    let without_knows = after(&definition, "DROP TABLE knows").unwrap();
    assert_eq!(
        after(&without_knows, "DROP TABLE person")
            .unwrap()
            .elements
            .len(),
        0
    );
}

#[test]
fn a_schema_change_is_an_alter_graph_program() {
    use leaph_gql::ast::{AlteredType, ObjectName, Statement};

    let empty = GraphTypeDefinition {
        span: Span::DUMMY,
        elements: Vec::new(),
    };
    let program = change_in("CREATE TABLE person (name text)", &NoSchema)
        .to_program(ObjectName::simple("g"), &empty)
        .unwrap();
    let Statement::AlterGraphType(alter) =
        &program.transaction_activity.unwrap().body.unwrap().first
    else {
        panic!("expected ALTER GRAPH");
    };
    assert!(matches!(&alter.target, AlteredType::OfGraph(name) if name.parts == ["g"]));
    assert_eq!(alter.alterations.len(), 1);
}

#[test]
fn a_table_takes_the_name_that_its_label_has_in_the_graph() {
    let schema = schema_of(&[
        created(r#"CREATE TABLE "Person" (name text)"#),
        created(r#"CREATE EDGE TABLE "KNOWS" (FROM "Person" TO "Person", since date)"#),
    ]);
    let table = |sql: &str| match change_in(sql, &schema) {
        SchemaChange::CreateTable(table) => table.name().to_owned(),
        SchemaChange::AlterTable(alter) => match alter.changes() {
            [TableChange::DropColumn(drop)] => format!("{}.{}", alter.table(), drop.column()),
            _ => alter.table().to_owned(),
        },
        SchemaChange::CreateIndex(create) => create.table().to_owned(),
        SchemaChange::DropTable(drop) => drop.names().join(", "),
        other @ (SchemaChange::DropIndex(_)
        | SchemaChange::CreateSequence(_)
        | SchemaChange::AlterSequence(_)
        | SchemaChange::DropSequence(_)
        | _) => panic!("{other:?}"),
    };
    assert_eq!(
        table("CREATE TABLE IF NOT EXISTS person (name text)"),
        "Person"
    );
    assert_eq!(
        table("CREATE EDGE TABLE knows (FROM person TO person)"),
        "KNOWS"
    );
    assert_eq!(table("ALTER TABLE knows ADD COLUMN note text"), "KNOWS");
    assert_eq!(table("ALTER TABLE knows DROP COLUMN SINCE"), "KNOWS.since");
    assert_eq!(table("DROP TABLE knows"), "KNOWS");
    assert_eq!(table("DROP TABLE KNOWS, public.person"), "KNOWS, Person");
    assert_eq!(table("CREATE INDEX ON public.knows (since)"), "KNOWS");
    assert_eq!(table("CREATE TABLE place (name text)"), "place");
    // No graph holds two labels that differ in case alone, so quotes make no other.
    assert_eq!(table(r#"CREATE TABLE "person" (name text)"#), "Person");
}

#[test]
fn an_identity_may_say_of_its_sequence_what_it_does_anyway() {
    let said = |sql: &str| {
        let table = created(sql);
        let [column] = table.columns() else {
            panic!("{sql}: {table:?}");
        };
        let called = column.sequence().map(ToOwned::to_owned);
        (column.default().cloned(), called)
    };
    let plain = |value_type: &str| {
        let sql = format!("CREATE TABLE p (a {value_type} GENERATED ALWAYS AS IDENTITY)");
        said(&sql).0
    };
    for (value_type, options, called) in [
        (
            "int",
            "sequence name \"p_a_seq\" INCREMENT BY 1 MINVALUE 1 MAXVALUE 2147483647 \
             START WITH 1 CACHE 1",
            Some("p_a_seq"),
        ),
        (
            "smallint",
            "INCREMENT 1 START 1 MAXVALUE 32767 CACHE 20",
            None,
        ),
        (
            "bigint",
            "SEQUENCE NAME public.s MAXVALUE 9223372036854775807",
            Some("s"),
        ),
        ("int", "NO MINVALUE NO MAXVALUE NO CYCLE", None),
    ] {
        let sql = format!(
            "CREATE TABLE p (a {value_type} GENERATED ALWAYS AS IDENTITY ({options}) NOT NULL)"
        );
        let called = called.map(ToOwned::to_owned);
        assert_eq!(said(&sql), (plain(value_type), called), "{options}");
    }
}

#[test]
fn a_table_may_have_no_columns_yet() {
    assert!(created("CREATE TABLE t ()").columns().is_empty());
    assert!(created("CREATE UNLOGGED TABLE t ()").columns().is_empty());
    for sql in ["CREATE TABLE t (a INT,)", "CREATE EDGE TABLE f ()"] {
        let refused = leaph_sql::lower(sql, &NoSchema);
        assert!(matches!(refused, Err(SqlError::Syntax { .. })), "{sql}");
    }
}

#[test]
fn a_table_states_what_its_rows_keep_to() {
    let note = created(
        r#"CREATE TABLE "public"."note" (
             a int CONSTRAINT named NOT NULL CONSTRAINT one UNIQUE NULLS DISTINCT,
             b int REFERENCES public."du" ("id") ON DELETE no action ON UPDATE no action,
             c int REFERENCES note ON DELETE CASCADE NOT NULL,
             d text CONSTRAINT far REFERENCES du (X) MATCH SIMPLE ON UPDATE SET NULL
               ON DELETE SET DEFAULT NOT DEFERRABLE INITIALLY IMMEDIATE DEFAULT 'x',
             CONSTRAINT "PK" PRIMARY KEY (B, a),
             UNIQUE (c, "d") DEFERRABLE,
             FOREIGN KEY (a, b) REFERENCES note (B, A) ON DELETE RESTRICT
               DEFERRABLE INITIALLY DEFERRED
           )"#,
    );
    assert_eq!(
        kept(&note),
        [
            "one: unique a Each",
            "-: b names du.id Refuse Refuse Each",
            "-: c names note. Cascade Refuse Each",
            "far: d names du.x Default Null Each",
            "PK: key b a Each",
            "-: unique c d EachUnlessDeferred",
            "-: a b names note.b a Restrict Refuse Commit",
        ]
    );
    let columns = note.columns().iter();
    let nullable: Vec<_> = columns.map(Column::nullability).collect();
    let (never, may) = (Nullability::NotNull, Nullability::Nullable);
    assert_eq!(nullable, [never, never, never, may]);
    let [.., last] = note.columns() else {
        panic!("columns");
    };
    assert!(last.default().is_some());
}

#[test]
fn a_constraint_names_columns_that_there_are() {
    let lowered = |sql: &str| leaph_sql::lower(sql, &NoSchema);
    assert!(matches!(
        lowered("CREATE TABLE p (a int, UNIQUE (a, A))"),
        Err(SqlError::RedeclaredColumn { column, .. }) if column == "A"
    ));
    assert!(matches!(
        lowered("CREATE TABLE p (a int, FOREIGN KEY (a) REFERENCES p (b))"),
        Err(SqlError::UnknownColumn { column, .. }) if column == "b"
    ));
    assert!(matches!(
        lowered("CREATE TABLE p (a int, FOREIGN KEY (a) REFERENCES q (b, c))"),
        Err(SqlError::ColumnNames {
            columns: 1,
            names: 2
        })
    ));
    assert!(matches!(
        leaph_sql::lower("ALTER TABLE knows ADD PRIMARY KEY (a)", &Known),
        Err(SqlError::Unsupported {
            construct: Construct::EdgeKey,
            ..
        })
    ));
}

#[test]
fn an_alter_table_says_what_changes_in_order() {
    let schema = schema_of(&[created(
        r#"CREATE TABLE "Person" (name text, age int4, at timestamptz)"#,
    )]);
    let alter = altered(
        "ALTER TABLE ONLY public.person
           ADD COLUMN IF NOT EXISTS boss int8 UNIQUE CONSTRAINT up REFERENCES person (AGE),
           ADD plain text,
           DROP COLUMN IF EXISTS NAME CASCADE,
           DROP CONSTRAINT IF EXISTS \"c 1\" RESTRICT,
           DROP CONSTRAINT c2 CASCADE,
           ADD CONSTRAINT twice UNIQUE (Age, name),
           ALTER COLUMN AGE TYPE varchar(9) USING \"age\"::varchar(9),
           ALTER age SET DATA TYPE int8,
           ALTER age SET NOT NULL,
           ALTER age DROP NOT NULL,
           ALTER at SET DEFAULT '2020-01-02',
           ALTER at DROP DEFAULT",
        &schema,
    );
    assert_eq!(alter.table(), "Person");
    let shown = alter.changes().iter().map(|change| match change {
        TableChange::AddColumn(add) => format!(
            "+{} {:?} {:?}",
            add.column().name(),
            add.existing(),
            add.constraints().iter().map(shown).collect::<Vec<_>>()
        ),
        TableChange::DropColumn(drop) => format!(
            "-{} {:?} {:?}",
            drop.column(),
            drop.missing(),
            drop.dependents()
        ),
        TableChange::AddConstraint(added) => format!("+{}", shown(added)),
        TableChange::DropConstraint(drop) => format!(
            "-{:?} {:?} {:?}",
            drop.name(),
            drop.missing(),
            drop.dependents()
        ),
        TableChange::AlterColumn(alter) => {
            let said = match alter.said() {
                ColumnChange::Type(ValueType::Varchar { .. }) => "varchar".to_owned(),
                ColumnChange::Type(ValueType::Int64 { .. }) => "int8".to_owned(),
                ColumnChange::Nullability(nullability) => format!("{nullability:?}"),
                ColumnChange::Default(None) => "none".to_owned(),
                ColumnChange::Default(stated) => {
                    let Some(ColumnDefault::Value(value)) = stated else {
                        panic!("{stated:?}");
                    };
                    let leaph_gql::ast::ExprKind::Literal(said) = &value.value().kind else {
                        panic!("{value:?}");
                    };
                    said.to_string()
                }
                other @ (ColumnChange::Type(_)
                | ColumnChange::Identity(..)
                | ColumnChange::NoIdentity(_)
                | ColumnChange::Giving(_)
                | ColumnChange::Restart(_)
                | _) => panic!("{other:?}"),
            };
            format!("{} {said}", alter.column())
        }
        other @ (TableChange::ValidateConstraint(_) | TableChange::AdoptIndex(_) | _) => {
            panic!("{other:?}")
        }
    });
    assert_eq!(
        shown.collect::<Vec<_>>(),
        [
            "+boss Keep [\"-: unique boss Each\", \
             \"up: boss names Person.age Refuse Refuse Each\"]",
            "+plain Refuse []",
            "-name Ignore Drop",
            "-\"c 1\" Ignore Refuse",
            "-\"c2\" Refuse Drop",
            "+twice: unique age name Each",
            "age varchar",
            "age int8",
            "age NotNull",
            "age Nullable",
            "at 2020-01-02 00:00:00",
            "at none",
        ]
    );
}

#[test]
fn an_index_finds_rows_by_order_or_by_words() {
    for (sql, method) in [
        ("CREATE INDEX i ON p (a)", Method::Ordered),
        ("CREATE INDEX i ON p USING btree (a)", Method::Ordered),
        ("CREATE INDEX i ON p USING hash (a)", Method::Ordered),
        ("CREATE INDEX i ON p USING BM25 (a)", Method::Words),
    ] {
        let index = indexed(sql, &NoSchema);
        assert_eq!(index.method(), method, "{sql}");
        assert_eq!(index.uniqueness(), Uniqueness::Shared, "{sql}");
        let columns = index.columns().iter();
        let columns: Vec<_> = columns.map(|column| column.key().clone()).collect();
        assert_eq!(columns, [IndexKey::Column("a".to_owned())], "{sql}");
    }
}

#[test]
fn an_index_finds_rows_by_what_is_in_their_columns() {
    let schema = schema_of(&[created("CREATE TABLE p (a jsonb, b text[], c int4)")]);
    let of = |sql: &str| {
        let index = indexed(sql, &schema);
        assert_eq!(index.method(), Method::Contents, "{sql}");
        assert_eq!(index.uniqueness(), Uniqueness::Shared, "{sql}");
        let columns = index.columns().iter();
        let columns = columns.map(|column| {
            let name = if let IndexKey::Column(name) = column.key() {
                Some(name.clone())
            } else {
                None
            };
            (name, column.contents())
        });
        (columns.collect::<Vec<_>>(), index.condition().is_some())
    };
    let named = |name: &str, contents| (Some(name.to_owned()), contents);
    for (sql, columns, is_partial) in [
        (
            "CREATE INDEX i ON p USING gin (a)",
            vec![named("a", Contents::Keyed)],
            false,
        ),
        (
            "CREATE INDEX ON p USING GIN (a jsonb_path_ops, b array_ops) WHERE c > 1",
            vec![named("a", Contents::Valued), named("b", Contents::Keyed)],
            true,
        ),
        (
            "CREATE INDEX ON p USING gin ((a -> 'tags') jsonb_ops)",
            vec![(None, Contents::Keyed)],
            false,
        ),
    ] {
        assert_eq!(of(sql), (columns, is_partial), "{sql}");
    }
}

#[test]
fn an_index_finds_the_nearest_as_those_of_pgvector_do() {
    let schema = schema_of(&[created("CREATE TABLE p (a vector(3), b vector, c int4)")]);
    for (sql, column, distance) in [
        ("hnsw (a vector_cosine_ops)", "a", Distance::Cosine),
        (
            "HNSW (b vector_ip_ops) WITH (m = 16, ef_construction = 64)",
            "b",
            Distance::NegativeInner,
        ),
        ("hnsw (a vector_l1_ops)", "a", Distance::Taxicab),
        ("ivfflat (a) WITH (lists = 100)", "a", Distance::Euclidean),
        ("ivfflat (a vector_l2_ops)", "a", Distance::Euclidean),
    ] {
        let index = indexed(&format!("CREATE INDEX ON p USING {sql}"), &schema);
        assert_eq!(index.method(), Method::Nearest(distance), "{sql}");
        let keys: Vec<_> = index.columns().iter().map(IndexColumn::key).collect();
        assert_eq!(keys, [&IndexKey::Column(column.to_owned())], "{sql}");
    }
    let index = indexed(
        "CREATE INDEX ON p USING hnsw (a vector_l2_ops) WHERE c > 1",
        &schema,
    );
    assert!(index.condition().is_some());
}

#[test]
fn an_index_keeps_other_columns_beside_its_own() {
    let schema = schema_of(&[created("CREATE TABLE p (a text, \"Owner\" text, at int4)")]);
    for (sql, included) in [
        ("CREATE INDEX i ON p USING bm25 (a)", &[][..]),
        ("CREATE INDEX i ON p USING bm25 (a) INCLUDE (AT)", &["at"]),
        (
            "CREATE INDEX i ON p USING bm25 (a) INCLUDE (owner, at)",
            &["Owner", "at"],
        ),
        ("CREATE INDEX i ON p (a) INCLUDE (at) WHERE at > 1", &["at"]),
        (
            "CREATE UNIQUE INDEX ON p (a) INCLUDE (owner) NULLS NOT DISTINCT",
            &["Owner"],
        ),
    ] {
        let index = indexed(sql, &schema);
        assert_eq!(index.included(), included, "{sql}");
        assert_eq!(index.columns().len(), 1, "{sql}");
    }
    for sql in [
        "CREATE INDEX i ON p USING bm25 (a) INCLUDE",
        "CREATE INDEX i ON p USING bm25 (a) INCLUDE ()",
        "CREATE INDEX i ON p USING bm25 (a) INCLUDE (at DESC)",
        "CREATE INDEX i ON p USING bm25 (a) INCLUDE (at",
    ] {
        let failed = leaph_sql::lower(sql, &NoSchema);
        assert!(matches!(failed, Err(SqlError::Syntax { .. })), "{sql}");
    }
    assert_eq!(
        refused("CREATE INDEX i ON p USING bm25 (a) INCLUDE (lower(at))"),
        Construct::Expression
    );
}

#[test]
fn an_index_is_of_columns_in_an_order() {
    let schema = schema_of(&[created(r#"CREATE TABLE "Person" (name text, age int4)"#)]);
    let index = indexed(
        "CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS \"I\" ON ONLY public.person
           USING btree (NAME varchar_pattern_ops DESC NULLS LAST, age ASC NULLS FIRST, x)",
        &schema,
    );
    assert_eq!((index.name(), index.table()), (Some("I"), "Person"));
    assert_eq!(index.uniqueness(), Uniqueness::Unique(Nulls::Distinct));
    assert_eq!(index.existing(), OnExisting::Keep);
    let columns = index.columns().iter();
    let columns: Vec<_> = columns
        .map(|column| {
            let nulls = format!("{:?}", column.nulls());
            let IndexKey::Column(name) = column.key() else {
                panic!("a column");
            };
            (name.as_str(), column.direction(), nulls)
        })
        .collect();
    let (up, down) = (Direction::Ascending, Direction::Descending);
    assert_eq!(
        columns,
        [
            ("name", down, "Some(Last)".to_owned()),
            ("age", up, "Some(First)".to_owned()),
            ("x", up, "None".to_owned()),
        ]
    );
    let index = indexed("CREATE INDEX ON person (age)", &schema);
    assert_eq!(index.name(), None);
    assert_eq!(index.uniqueness(), Uniqueness::Shared);
    assert_eq!(index.existing(), OnExisting::Refuse);
    for (sql, name, missing) in [
        ("DROP INDEX public.\"I\" RESTRICT", "I", OnMissing::Refuse),
        (
            "DROP INDEX CONCURRENTLY IF EXISTS i",
            "i",
            OnMissing::Ignore,
        ),
    ] {
        let SchemaChange::DropIndex(drop) = change_in(sql, &schema) else {
            panic!("{sql} drops no index");
        };
        assert_eq!(drop.names(), [name]);
        assert_eq!(drop.missing(), missing);
    }
    let SchemaChange::DropTable(drop) = change_in("DROP TABLE person CASCADE", &schema) else {
        panic!("drops no table");
    };
    assert_eq!(drop.dependents(), Dependents::Drop);
}

/// What `formula` is written as and what it reads.
fn said(formula: &Formula) -> String {
    let value = format_expr(formula.value(), &FormatOptions::default()).unwrap();
    let columns = formula.columns().join(" ");
    format!("{} is {value} of {columns}", formula.written())
}

#[test]
fn an_index_may_be_of_what_columns_come_to() {
    let schema = schema_of(&[created(
        "CREATE TABLE person (name text, \"Age\" int4, email text)",
    )]);
    let keys = |sql: &str| {
        let index = indexed(sql, &schema);
        let keys = index.columns().iter().map(|column| match column.key() {
            IndexKey::Column(name) => name.clone(),
            IndexKey::Computed(formula) => said(formula),
            other => format!("{other:?}"),
        });
        let condition = index
            .condition()
            .map(|among| format!("where {}", said(among)));
        keys.chain(condition).collect::<Vec<_>>()
    };
    assert_eq!(
        keys("CREATE INDEX i ON person (Lower(name) text_pattern_ops DESC, age, (age + 1))"),
        [
            "Lower(name) is LOWER(name) of name",
            "Age",
            "(age + 1) is CAST(Age + 1 AS INT32) of Age"
        ]
    );
    // Parentheses that say nothing are left out.
    assert_eq!(
        keys("CREATE INDEX i ON person ((age), ((lower(name))), (( age + 1 )))"),
        [
            "Age",
            "lower(name) is LOWER(name) of name",
            "( age + 1 ) is CAST(Age + 1 AS INT32) of Age"
        ]
    );
    assert_eq!(
        keys("CREATE UNIQUE INDEX i ON person (email) WHERE age > 17 AND name IS NOT NULL"),
        [
            "email",
            "where age > 17 AND name IS NOT NULL is Age > 17 AND name IS NOT NULL of name Age"
        ]
    );
    for sql in [
        "CREATE INDEX i ON person ((max(age)))",
        "CREATE INDEX i ON person ((SELECT 1))",
        "CREATE INDEX i ON person (lower($1))",
        "CREATE INDEX i ON person (lower(size))",
        "CREATE INDEX i ON person (name) WHERE age > (SELECT 1)",
        "CREATE INDEX i ON person (name) WHERE",
        "CREATE INDEX i ON person USING bm25 (name) WHERE age > 1",
        "CREATE INDEX i ON person (age + 1)",
    ] {
        assert!(leaph_sql::lower(sql, &schema).is_err(), "{sql}");
    }
}

#[test]
fn a_column_may_be_worked_out_of_others() {
    let table = created(
        "CREATE TABLE t (total numeric(10,2) GENERATED ALWAYS AS ( price * Count ) STORED NOT NULL,
           price numeric(10,2), count int)",
    );
    let [total, ..] = table.columns() else {
        panic!("three columns");
    };
    let Some(ColumnDefault::Computed(formula)) = total.default() else {
        panic!("it is worked out: {:?}", total.default());
    };
    assert_eq!(
        said(formula),
        "price * Count is price * \"count\" of price count"
    );
    assert_eq!(total.nullability(), Nullability::NotNull);

    let schema = schema_of(&[created("CREATE TABLE person (name text)")]);
    let change = change_in(
        "ALTER TABLE person ADD COLUMN low text GENERATED ALWAYS AS (lower(name)) STORED",
        &schema,
    );
    let SchemaChange::AlterTable(alter) = change else {
        panic!("alters a table");
    };
    let [TableChange::AddColumn(add)] = alter.changes() else {
        panic!("adds a column");
    };
    let Some(ColumnDefault::Computed(formula)) = add.column().default() else {
        panic!("it is worked out");
    };
    assert_eq!(said(formula), "lower(name) is LOWER(name) of name");
}

#[test]
fn a_statement_on_the_schema_says_what_it_is() {
    use leaph_sql::{Effect, Parsed};
    for (sql, verb) in [
        ("CREATE INDEX i ON p (a)", "CREATE INDEX"),
        ("DROP INDEX i", "DROP INDEX"),
        ("ALTER TABLE p ADD UNIQUE (a)", "ALTER TABLE"),
    ] {
        let parsed = Parsed::of(sql).unwrap();
        assert_eq!(parsed.verb().to_string(), verb);
        assert_eq!(parsed.effect(), Effect::Defines);
        assert!(!parsed.returns(), "{sql}");
    }
}

#[test]
fn a_new_uuid_may_be_made_a_text() {
    for written in [
        "gen_random_uuid()",
        "(gen_random_uuid())",
        "gen_random_uuid()::text",
        "(gen_random_uuid())::text",
        "(uuidv4())::varchar(36)",
    ] {
        let table = created(&format!(
            "CREATE TABLE t (a text DEFAULT {written} NOT NULL)"
        ));
        let [a] = table.columns() else {
            panic!("one column");
        };
        let made = ColumnDefault::Generated(Generated::RandomUuid);
        assert_eq!(a.default(), Some(&made), "{written}");
        assert_eq!(a.nullability(), Nullability::NotNull, "{written}");
    }
}

#[test]
fn nulls_may_be_alike_to_what_is_unique() {
    let table = created(
        "CREATE TABLE t (a int UNIQUE NULLS NOT DISTINCT, b int UNIQUE NULLS DISTINCT, c int UNIQUE,
           UNIQUE NULLS NOT DISTINCT (b, c), UNIQUE NULLS DISTINCT (a, c))",
    );
    let kept = kept(&table);
    let kept: Vec<_> = kept.iter().map(String::as_str).collect();
    assert_eq!(
        kept,
        [
            "-: unique, null as well, a Each",
            "-: unique b Each",
            "-: unique c Each",
            "-: unique, null as well, b c Each",
            "-: unique a c Each",
        ]
    );
    let schema = schema_of(&[created("CREATE TABLE t (a int)")]);
    for (sql, uniqueness) in [
        (
            "CREATE UNIQUE INDEX ON t (a) NULLS NOT DISTINCT WHERE a > 1",
            Uniqueness::Unique(Nulls::Alike),
        ),
        (
            "CREATE UNIQUE INDEX ON t (a) NULLS DISTINCT",
            Uniqueness::Unique(Nulls::Distinct),
        ),
        (
            "CREATE INDEX ON t (a) NULLS NOT DISTINCT",
            Uniqueness::Shared,
        ),
    ] {
        assert_eq!(indexed(sql, &schema).uniqueness(), uniqueness, "{sql}");
    }
    let wrong = leaph_sql::lower("CREATE TABLE t (a int UNIQUE NULLS NOT)", &NoSchema);
    assert!(wrong.is_err());
}

#[test]
fn a_key_may_say_what_its_index_keeps_beside_it() {
    let table = created(
        "CREATE TABLE t (a int, b int, \"C\" int, d int UNIQUE, PRIMARY KEY (a) INCLUDE (b),
           CONSTRAINT one UNIQUE (b) INCLUDE (\"C\", A) DEFERRABLE)",
    );
    let included: Vec<_> = table
        .constraints()
        .iter()
        .map(Constraint::included)
        .collect();
    assert_eq!(
        included,
        [
            Vec::<String>::new(),
            vec!["b".to_owned()],
            vec!["C".to_owned(), "a".to_owned()]
        ]
    );
    for sql in [
        "CREATE TABLE t (a int, UNIQUE (a) INCLUDE ())",
        "CREATE TABLE t (a int, UNIQUE (a) INCLUDE (b))",
        "CREATE TABLE t (a int, CHECK (a > 1) INCLUDE (a))",
        "CREATE TABLE t (a int, b int, UNIQUE (a) INCLUDE (b, B))",
    ] {
        assert!(leaph_sql::lower(sql, &NoSchema).is_err(), "{sql}");
    }
}

#[test]
fn the_values_of_a_column_are_worked_out_of_its_row() {
    let schema = schema_of(&[created("CREATE TABLE p (a int4, b text, c int8)")]);
    for (sql, columns, wanted) in [
        ("a + 1", &["a"][..], "CAST(a + 1 AS INT32)"),
        ("B::int4", &["b"], "CAST(b AS INT32)"),
        (
            "length(b) * c",
            &["b", "c"],
            "CAST(CHAR_LENGTH(b) * c AS INT64)",
        ),
        ("p.a::int4", &["a"], "CAST(a AS INT32)"),
        ("a::int8", &["a"], "CAST(a AS INT64)"),
        ("7", &[], "7"),
    ] {
        let alter = format!("ALTER TABLE p ALTER COLUMN a TYPE int4 USING {sql}, ADD d int4");
        let alter = altered(&alter, &schema);
        let [TableChange::AlterColumn(change), TableChange::AddColumn(_)] = alter.changes() else {
            panic!("{sql}: {alter:?}");
        };
        let ColumnChange::Work {
            value_type: ValueType::Int32 { .. },
            domain: None,
            by,
        } = change.said()
        else {
            panic!("{sql}: {change:?}");
        };
        assert_eq!(by.columns(), columns, "{sql}");
        assert_eq!(by.written(), sql);
        let value = format_expr(by.value(), &FormatOptions::default());
        assert_eq!(value.as_deref(), Ok(wanted), "{sql}");
    }
    // Each is to read what the row had before all of them.
    for sql in [
        "a TYPE int4 USING c, ALTER c TYPE int4 USING a",
        "a TYPE int8, ALTER c TYPE int4 USING a + 1",
    ] {
        let both = format!("ALTER TABLE p ALTER {sql}");
        let refused = leaph_sql::lower(&both, &schema).unwrap_err();
        assert!(
            matches!(
                refused,
                SqlError::Unsupported {
                    construct: Construct::Clause,
                    ..
                }
            ),
            "{sql}"
        );
    }
    // What the type alone says is no more than that.
    let alone = altered("ALTER TABLE p ALTER a TYPE int8 USING (a::int8)", &schema);
    let [TableChange::AlterColumn(change)] = alone.changes() else {
        panic!("{alone:?}");
    };
    assert!(matches!(
        change.said(),
        ColumnChange::Type(ValueType::Int64 { .. })
    ));
}
