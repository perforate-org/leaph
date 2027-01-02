//! The forms of a query that GQL writes in other words: what each of them is, to the last
//! expression.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{
    AggregateFunc, Expr, ExprKind, Keyword, SortDirection, Statement, ValueType, WindowFunction,
};
use leaph_gql::type_check::{NoSchema, PropertySchema};
use leaph_gql_planner::plan::PlanOp;
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema, explain_plan};
use leaph_sql::catalog::SystemSchema;
use leaph_sql::{Construct, Lowered, Setting, Source, SqlError};

/// `person(name, age, tags)` and nothing more.
struct People;

impl PropertySchema for People {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["person"] {
            return Vec::new();
        }
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let age = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let tags = ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(text.clone()),
            max_length: None,
        };
        let columns = [("name", text), ("age", age), ("tags", tags)];
        let columns = columns.map(|(name, value_type)| (name.to_owned(), value_type, false));
        columns.to_vec()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// What `plan` does, but for where in a text its parts stand and for the maps of names, which are
/// in no order.
fn said(plan: &PhysicalPlan) -> String {
    let mut said = format!("{:?}", plan.ops());
    for begins in ["Span { start: ", "index: {"] {
        let mut parts = said.split(begins);
        let mut told = parts.next().unwrap().to_owned();
        for part in parts {
            told.push_str(part.split_once('}').unwrap().1);
        }
        said = told;
    }
    said
}

/// The statement that `sql` is, and whose tables it reads.
fn lowered(sql: &str) -> (Statement, Source) {
    match leaph_sql::lower(sql, &People) {
        Ok(Lowered::Gql {
            statement, source, ..
        }) => (statement, source),
        other => panic!("{sql}: {other:?}"),
    }
}

/// `sql` does what `gql` does, over the tables of `source`.
fn same_of(source: &Source, sql: &str, gql: &str) {
    let schema: &dyn PropertySchema = match source {
        Source::Own | Source::Both(_) => &People,
        Source::System => &SystemSchema,
    };
    let (statement, read) = lowered(sql);
    assert_eq!(read, *source, "{sql}");
    let from_sql = build_statement_plan_with_schema(&statement, None, schema).unwrap();
    let program = leaph_gql::parser::parse(gql).unwrap();
    let statement = program.transaction_activity.unwrap().body.unwrap().first;
    let from_gql = build_statement_plan_with_schema(&statement, None, schema).unwrap();
    let (from_sql, from_gql) = (said(&from_sql), said(&from_gql));
    if from_sql == from_gql {
        return;
    }
    // A plan is long: what comes from where they part is enough.
    let mut letters = from_sql.chars().zip(from_gql.chars());
    let agreed = letters.position(|(sql, gql)| sql != gql).unwrap_or(0);
    let from = |plan: &str| plan.chars().skip(agreed).take(300).collect::<String>();
    panic!("{sql}\nis {}\nnot {}", from(&from_sql), from(&from_gql));
}

/// The same over the tables of the graph.
fn same(sql: &str, gql: &str) {
    same_of(&Source::Own, sql, gql);
}

/// Both do the same.
fn alike(one: &str, other: &str) {
    let plan = |sql: &str| {
        let plan = build_statement_plan_with_schema(&lowered(sql).0, None, &People);
        said(&plan.unwrap())
    };
    assert_eq!(plan(one), plan(other), "{one}");
}

/// The steps of the plan of `sql`, without the names that a subquery or a call is read by.
fn unnamed(sql: &str) -> String {
    let steps = does(sql);
    let mut kept = String::new();
    let mut words = steps.split("__");
    kept.extend(words.next());
    for word in words {
        kept.push_str("__");
        let name = word.trim_start_matches(|letter: char| letter.is_ascii_alphanumeric());
        kept.push_str(name);
    }
    kept
}

/// The same over those of the system.
fn same_system(sql: &str, gql: &str) {
    same_of(&Source::System, sql, gql);
}

/// The steps of the plan of `sql`.
fn does(sql: &str) -> String {
    let plan = leaph_sql::plan(sql, &People, None);
    explain_plan(&plan.unwrap_or_else(|why| panic!("{sql}: {why}")))
}

/// Why `sql` is refused.
fn refused(sql: &str) -> SqlError {
    leaph_sql::lower(sql, &People).unwrap_err()
}

/// `sql` is refused for a `construct`.
fn unsupported(sql: &str, construct: Construct) {
    let error = refused(sql);
    let is_it =
        matches!(error, SqlError::Unsupported { construct: found, .. } if found == construct);
    assert!(is_it, "{sql}: {error}");
}

#[test]
fn queries_are_put_together() {
    same(
        "SELECT name FROM person UNION ALL SELECT 'x' EXCEPT SELECT 'y' ORDER BY name LIMIT 2",
        "CALL { MATCH (__t0_person:person) RETURN __t0_person.name AS __d0_0 \
         UNION ALL RETURN 'x' AS __d0_0 EXCEPT DISTINCT RETURN 'y' AS __d0_0 } \
         RETURN __d0_0 AS name ORDER BY name LIMIT 2",
    );
    assert!(matches!(
        refused("SELECT 1 UNION SELECT 1, 2"),
        SqlError::SetArity {
            operator: "UNION",
            at: Some(_)
        }
    ));
}

#[test]
fn a_named_query_stands_wherever_its_name_does() {
    same(
        "WITH q (n) AS (SELECT age FROM person) SELECT a.n FROM q a JOIN q b ON a.n = b.n",
        "CALL { MATCH (__t0_person:person) RETURN __t0_person.age AS __d0_0 } \
         CALL { MATCH (__t1_person:person) RETURN __t1_person.age AS __d1_0 } \
         FILTER WHERE __d0_0 = __d1_0 RETURN __d0_0 AS n",
    );
}

#[test]
fn a_lateral_query_reads_the_tables_before_it() {
    same(
        "SELECT x.n FROM person p, LATERAL (SELECT p.age + 1 AS n) x",
        "MATCH (p:person) CALL { RETURN CAST(p.age + 1 AS INT64) AS __d0_0 } RETURN __d0_0 AS n",
    );
    let error = refused("SELECT x.n FROM person p, (SELECT p.age + 1 AS n) x");
    assert!(matches!(error, SqlError::NoTable { .. }), "{error}");
    // It reads what encloses all of its query, though.
    same(
        "SELECT (SELECT max(x.n) FROM (SELECT p.age AS n) x) FROM person p",
        "MATCH (p:person) OPTIONAL CALL { CALL { RETURN p.age AS __d1_0 } \
         RETURN max(__d1_0) AS __q0_0 } RETURN __q0_0 AS max",
    );
}

#[test]
fn what_a_query_reads_around_it_tells_no_groups_apart() {
    same(
        "SELECT x.n, x.age FROM person p, LATERAL (SELECT count(*) AS n, p.age FROM tag) x",
        "MATCH (p:person) CALL { MATCH (__t0_tag:tag) \
         RETURN COUNT(*) AS __d1_0, p.age AS __d1_1 GROUP BY () } RETURN __d1_0 AS n, __d1_1 AS age",
    );
}

#[test]
fn functions_give_rows() {
    same(
        "SELECT tag FROM person p, unnest(p.tags) AS tag",
        "MATCH (p:person) FOR __d0 IN p.tags RETURN __d0 AS tag",
    );
    same(
        "SELECT t.a, t.b, t.n FROM unnest(ARRAY['x', 'y'], ARRAY[1]) WITH ORDINALITY AS t (a, b, n)",
        "FOR __d0 IN array_zipped(['x', 'y'], [1]) WITH ORDINALITY __o0 \
         RETURN array_subscript(__d0, 1) AS a, array_subscript(__d0, 2) AS b, __o0 AS n",
    );
    same(
        "SELECT a, b, n FROM ROWS FROM (unnest(ARRAY['x', 'y']), unnest(ARRAY[1])) \
         WITH ORDINALITY AS t (a, b, n)",
        "FOR __d0 IN array_zipped(['x', 'y'], [1]) WITH ORDINALITY __o0 \
         RETURN array_subscript(__d0, 1) AS a, array_subscript(__d0, 2) AS b, __o0 AS n",
    );
    same(
        "SELECT n FROM string_to_table('a,b', ',') AS n",
        "FOR __d0 IN text_to_array('a,b', ',') RETURN __d0 AS n",
    );
    same(
        "SELECT n FROM regexp_split_to_table('a,b', ',') AS n",
        "FOR __d0 IN regexp_split_to_array('a,b', ',') RETURN __d0 AS n",
    );
    same(
        "SELECT n FROM generate_series(1, 3) AS n WHERE n > 1",
        "FOR __d0 IN generate_series(1, 3) FILTER WHERE __d0 > 1 RETURN __d0 AS n",
    );
    // One that gives a value gives one row of it.
    same(
        "SELECT * FROM upper('a')",
        "FOR __d0 IN [upper('a')] RETURN __d0 AS upper",
    );
    unsupported("SELECT * FROM max(1)", Construct::Function);
    let missed = refused("SELECT * FROM nothing(1)").to_string();
    assert_eq!(missed, "function nothing(integer) does not exist");
}

#[test]
fn documents_give_rows() {
    same(
        "SELECT e, e.value FROM jsonb_array_elements('[1]') e WHERE value IS NOT NULL",
        "FOR __d0 IN jsonb_array_elements('[1]') FILTER WHERE __d0 IS NOT NULL \
         RETURN __d0 AS e, __d0 AS value",
    );
    same(
        "SELECT x FROM jsonb_array_elements_text('[1]') e (x)",
        "FOR __d0 IN jsonb_array_elements_text('[1]') RETURN __d0 AS x",
    );
    same(
        "SELECT * FROM jsonb_object_keys('{}') k",
        "FOR __d0 IN jsonb_object_keys('{}') RETURN __d0 AS k",
    );
    same(
        "SELECT * FROM person p, json_each(p.name::json) WITH ORDINALITY",
        "MATCH (p:person) FOR __d0 IN jsonb_each(CAST(p.name AS JSON)) WITH ORDINALITY __o0 \
         RETURN p.name AS name, p.age AS age, p.tags AS tags, \
         __d0.key AS key, __d0.value AS value, __o0 AS ordinality",
    );
    same(
        "SELECT k, value FROM jsonb_each_text('{}') e (k)",
        "FOR __d0 IN jsonb_each_text('{}') RETURN __d0.key AS k, __d0.value AS value",
    );
    same(
        "SELECT jsonb_array_elements('[1]')",
        "FOR __d0 IN jsonb_array_elements('[1]') LET __d0_0 = __d0 \
         RETURN __d0_0 AS jsonb_array_elements",
    );
    unsupported("SELECT jsonb_to_record('{}')", Construct::Function);
    let error = refused("SELECT e.x FROM jsonb_array_elements('[1]') e");
    assert!(matches!(error, SqlError::UnknownColumn { .. }), "{error:?}");
}

#[test]
fn documents_give_records() {
    for name in ["AS r (a int, \"B\" text)", "r (a int, \"B\" text)"] {
        same(
            &format!("SELECT * FROM jsonb_to_recordset('[]') {name}"),
            "FOR __d0 IN jsonb_to_recordset('[]') \
             RETURN CAST(jsonb_object_field_text(__d0, 'a') AS INT32) AS a, \
             CAST(jsonb_object_field_text(__d0, 'B') AS STRING) AS B",
        );
    }
    // A `null` of a document is no value of a column.
    let sql = "SELECT jsonb_to_record.d FROM jsonb_to_record('{}') AS (d jsonb)";
    let plan = format!("{:?}", lowered(sql).0);
    assert!(
        plan.contains("NullIf") && plan.contains("Literal(Json(null))"),
        "{plan}"
    );
    same(
        "SELECT l FROM jsonb_to_record('{}') AS (d jsonb, l int[], n numeric(5, 1))",
        "FOR __d0 IN jsonb_to_record('{}') \
         RETURN CAST(jsonb_populate_record_field(__d0, 'l') AS LIST<INT32>) AS l",
    );
    for sql in [
        "SELECT 1 FROM jsonb_to_record('{}')",
        "SELECT 1 FROM jsonb_to_record('{}') r",
        "SELECT 1 FROM jsonb_to_record('{}') AS r (a regclass)",
    ] {
        unsupported(sql, Construct::TableFactor);
    }
    assert!(leaph_sql::lower("SELECT 1 FROM jsonb_to_record('{}') r (a)", &People).is_err());
}

#[test]
fn a_row_is_a_document() {
    let whole = "jsonb_build_object('name', p.name, 'age', p.age, 'tags', p.tags)";
    for row in ["p", "p.*", "(p)"] {
        same(
            &format!("SELECT row_to_json({row}) AS row FROM person p"),
            &format!("MATCH (p:person) RETURN to_jsonb({whole}) AS row"),
        );
    }
    // A column of that name comes first.
    same(
        "SELECT to_jsonb(name) AS row FROM person name",
        "MATCH (name:person) RETURN to_jsonb(name.name) AS row",
    );
    same(
        "SELECT to_jsonb(name.*) AS row FROM person name",
        &format!(
            "MATCH (name:person) RETURN to_jsonb({}) AS row",
            whole.replace("p.", "name.")
        ),
    );
    same(
        "SELECT count(p) AS n, count(p.*) AS m FROM person p",
        "MATCH (p:person) RETURN count(true) AS n, count(true) AS m",
    );
    same(
        "SELECT count(DISTINCT p) AS n FROM person p",
        &format!("MATCH (p:person) RETURN count(DISTINCT {whole}) AS n"),
    );
    // A row that a join has not found is null.
    same(
        "SELECT to_jsonb(p) AS row FROM person q LEFT JOIN person p ON p.age = q.age",
        &format!(
            "MATCH (q:person) OPTIONAL MATCH (p:person) WHERE p.age = q.age \
             RETURN to_jsonb(CASE WHEN p IS NOT NULL THEN {whole} END) AS row"
        ),
    );
    same(
        "SELECT count(p) AS n FROM person q LEFT JOIN person p ON p.age = q.age",
        "MATCH (q:person) OPTIONAL MATCH (p:person) WHERE p.age = q.age RETURN count(p) AS n",
    );
    same(
        "SELECT to_jsonb(x) AS row FROM person q LEFT JOIN (VALUES (1)) x (n) ON true",
        "MATCH (q:person) OPTIONAL CALL { FOR __d0 IN [{column1: 1}] FILTER WHERE true \
         RETURN __d0 AS __d0, true AS __p0 } RETURN to_jsonb(CASE WHEN __p0 IS NOT NULL \
         THEN jsonb_build_object('n', __d0.column1) END) AS row",
    );
    // What a function gives is itself one, with no columns of its own.
    same(
        "SELECT to_jsonb(e) AS row, to_jsonb(e.*) AS all FROM jsonb_array_elements('[1]') e",
        "FOR __d0 IN jsonb_array_elements('[1]') RETURN to_jsonb(__d0) AS row, to_jsonb(__d0) AS all",
    );
    unsupported("SELECT 1 + p.* FROM person p", Construct::Expression);
    let error = refused("SELECT to_jsonb(q) FROM person p");
    assert!(matches!(error, SqlError::UnknownColumn { .. }), "{error:?}");
    let error = refused("SELECT to_jsonb(q.*) FROM person p");
    assert!(matches!(error, SqlError::NoTable { .. }), "{error:?}");
    // One that is stated has no names for its values.
    same(
        "SELECT to_jsonb(row(1, (name, 2))) AS row FROM person p",
        "MATCH (p:person) RETURN to_jsonb(jsonb_build_object('f1', 1, 'f2', \
         jsonb_build_object('f1', p.name, 'f2', 2))) AS row",
    );
    // What only the text of is left makes none.
    unsupported(
        "SELECT to_jsonb(x.p) FROM (SELECT p FROM person p) x",
        Construct::Expression,
    );
}

#[test]
fn a_row_is_shown_as_a_text() {
    let whole = "text_record(p.name, p.age, p.tags)";
    for (row, text) in [
        ("p", whole),
        ("(p)", whole),
        ("p::text", &format!("CAST({whole} AS STRING)")),
        ("concat(p, '!')", &format!("text_concat({whole}, '!')")),
        ("row(age, 'a')", "text_record(p.age, 'a')"),
        ("(age, (1, 2))", "text_record(p.age, text_record(1, 2))"),
        ("row()", "text_record()"),
        // How many digits it has goes by its type.
        (
            "row(age::numeric(6, 2))",
            "text_record(text_written(CAST(p.age AS NUMERIC(6, 2)), 2))",
        ),
    ] {
        same(
            &format!("SELECT {row} AS row FROM person p"),
            &format!("MATCH (p:person) RETURN {text} AS row"),
        );
    }
    same(
        "SELECT p AS row FROM person q LEFT JOIN person p ON p.age = q.age",
        &format!(
            "MATCH (q:person) OPTIONAL MATCH (p:person) WHERE p.age = q.age \
             RETURN CASE WHEN p IS NOT NULL THEN {whole} END AS row"
        ),
    );
    let names = |sql| match leaph_sql::lower(sql, &People) {
        Ok(Lowered::Gql { columns, .. }) => columns,
        other => panic!("{sql}: {other:?}"),
    };
    assert_eq!(
        names("SELECT p, (p).name, (p).*, row(1) FROM person p"),
        ["p", "name", "name", "age", "tags", "row"]
    );
    for refused in [
        "p < p",
        "x.t < 'a'",
        "p + 1",
        "p % 2",
        "p = (1, 2)",
        "max(p)",
        "greatest(p, p)",
        "p BETWEEN p AND p",
        "row(p.*, 1)",
        "(p, 1) < (p, 2)",
    ] {
        unsupported(
            &format!("SELECT {refused} FROM person p, (SELECT q AS t FROM person q) x"),
            Construct::Expression,
        );
    }
}

#[test]
fn a_document_of_rows_has_their_columns() {
    let whole = "jsonb_build_object('name', p.name, 'age', p.age, 'tags', p.tags)";
    let array = |each: &str| format!("array_agg_finalfn(collect_list([{each}]))");
    for (rows, documents) in [
        ("(p)", whole.to_owned()),
        ("row_to_json(p, true)", format!("to_jsonb({whole})")),
        ("array_agg(p)", array(whole)),
        (
            "array_agg(DISTINCT p)",
            format!("array_agg_finalfn(collect_list(DISTINCT [{whole}]))"),
        ),
        ("ARRAY[p, NULL]", format!("[{whole}, NULL]")),
        ("coalesce(p, NULL)", format!("coalesce({whole}, NULL)")),
        (
            "CASE WHEN p.age > 1 THEN p END",
            format!("CASE WHEN p.age > 1 THEN {whole} END"),
        ),
        (
            "CASE p.age WHEN 1 THEN (p.age, 2) ELSE p END",
            format!(
                "CASE p.age WHEN 1 THEN jsonb_build_object('f1', p.age, 'f2', 2) ELSE {whole} END"
            ),
        ),
    ] {
        same(
            &format!("SELECT to_jsonb({rows}) AS it FROM person p"),
            &format!("MATCH (p:person) RETURN to_jsonb({documents}) AS it"),
        );
    }
    same(
        "SELECT to_jsonb((SELECT x FROM (SELECT p.age, p.name AS who) x)) AS it FROM person p",
        "MATCH (p:person) CALL { CALL { \
         CALL { RETURN p.age AS __d1_0, p.name AS __d1_1 } \
         RETURN jsonb_build_object('age', __d1_0, 'who', __d1_1) AS __q0_0 } LIMIT 2 \
         RETURN array_agg_finalfn(collect_list([__q0_0])) AS __q0 } \
         RETURN to_jsonb(array_only(__q0)) AS it",
    );
    let each = whole.replace("p.", "__t0_f.");
    same(
        "SELECT to_jsonb(ARRAY(SELECT f FROM person f ORDER BY f.age)) AS it",
        &format!(
            "CALL {{ CALL {{ MATCH (__t0_f:person) RETURN {each} AS __q0_0 ORDER BY __t0_f.age }} \
             RETURN array_agg_finalfn(collect_list([__q0_0])) AS __q0 }} \
             RETURN to_jsonb(coalesce(__q0, [])) AS it"
        ),
    );
    for refused in [
        // The columns of these are not told apart.
        "x.t",
        "x.ts",
        "coalesce(x.t, x.t)",
        "ARRAY[x.t]",
        "(array_agg(p))[1]",
        "max(x.t)",
        "(SELECT q FROM person q UNION SELECT q FROM person q)",
        "v.column1",
        "u",
    ] {
        unsupported(
            &format!(
                "SELECT to_jsonb({refused}) FROM person p, \
                 (SELECT q AS t, ARRAY[q] AS ts FROM person q) x, \
                 (VALUES (1), (row(1, 2))) v, unnest(ARRAY[row(1, 2)]) u"
            ),
            Construct::Expression,
        );
    }
}

#[test]
fn a_type_is_called_to_cast_to_it() {
    for (called, cast) in [
        ("text(age)", "age::text"),
        ("int4('5')", "'5'::int4"),
        ("pg_catalog.float8(age + 1)", "(age + 1)::float8"),
        ("date(now())", "now()::date"),
        ("\"interval\"('1 day')", "interval '1 day'"),
        ("\"timestamp\"('2020-01-02')", "timestamp '2020-01-02'"),
    ] {
        alike(
            &format!("SELECT {called} FROM person"),
            &format!("SELECT {cast} FROM person"),
        );
    }
    // This one has more to say than its value, and is no type that is called.
    alike("SELECT json('[1]' FORMAT JSON)", "SELECT json('[1]')");
    let two = refused("SELECT text(1, 2)");
    assert!(matches!(two, SqlError::Syntax { .. }), "{two}");
}

#[test]
fn a_cast_to_an_integer_gives_the_nearest() {
    for (cast, value) in [
        ("1.5::int", "CAST(numeric_nearest(1.5M) AS INT32)"),
        (
            "(age * 2.5)::int2",
            "CAST(numeric_nearest(p.age * 2.5M) AS INT16)",
        ),
        (
            "ARRAY[1.5]::int[]",
            "CAST(numeric_nearest([1.5M]) AS LIST<INT32>)",
        ),
        ("age::int", "CAST(p.age AS INT32)"),
        ("name::int", "CAST(p.name AS INT32)"),
        ("'5'::int", "CAST('5' AS INT32)"),
        ("NULL::int", "CAST(NULL AS INT32)"),
        (
            "name::json::int",
            "CAST(numeric_nearest(CAST(p.name AS JSON)) AS INT32)",
        ),
        ("(age * 2.5)::float8", "CAST(p.age * 2.5M AS FLOAT64)"),
    ] {
        same(
            &format!("SELECT {cast} AS it FROM person p"),
            &format!("MATCH (p:person) RETURN {value} AS it"),
        );
    }
}

#[test]
fn a_path_is_asked_of_a_document() {
    let value = "json_value(p.name, '$.a', '{}', 'STRING', [NULL], [NULL])";
    for (asked, called) in [
        (
            "json_value(name, '$.a')",
            format!("CAST({value} AS STRING)"),
        ),
        (
            "json_value(name FORMAT JSON, '$.a' RETURNING int4 DEFAULT 1 ON EMPTY ERROR ON ERROR)",
            "CAST(json_value(p.name, '$.a', '{}', 'INT32', [CAST(1 AS INT32)], []) AS INT32)"
                .to_owned(),
        ),
        (
            "json_value(name, '$.a' PASSING age AS k, 'x' AS \"L\" RETURNING text NULL ON ERROR)",
            "CAST(json_value(p.name, '$.a', jsonb_build_object('k', p.age, 'L', 'x'), 'STRING', \
             [NULL], [NULL]) AS STRING)"
                .to_owned(),
        ),
        (
            "json_query(name, '$.a')",
            "CAST(json_query(p.name, '$.a', '{}', 'JSON', [NULL], [NULL], 'never', 'keep') \
             AS JSON)"
                .to_owned(),
        ),
        (
            "json_query(name, '$.a' RETURNING int[] WITH CONDITIONAL ARRAY WRAPPER KEEP QUOTES \
             ON SCALAR STRING EMPTY OBJECT ON EMPTY EMPTY ON ERROR)",
            "CAST(json_query(p.name, '$.a', '{}', 'LIST<INT32>', [CAST('{}' AS LIST<INT32>)], \
             [CAST('{}' AS LIST<INT32>)], 'several', 'keep') AS LIST<INT32>)"
                .to_owned(),
        ),
        (
            "json_query(name, '$.a' WITH WRAPPER)",
            "CAST(json_query(p.name, '$.a', '{}', 'JSON', [NULL], [NULL], 'always', 'keep') \
             AS JSON)"
                .to_owned(),
        ),
        (
            "json_query(name, '$.a' WITHOUT WRAPPER OMIT QUOTES)",
            "CAST(json_query(p.name, '$.a', '{}', 'JSON', [NULL], [NULL], 'never', 'omit') \
             AS JSON)"
                .to_owned(),
        ),
        (
            "json_exists(name, '$.a')",
            "json_exists(p.name, '$.a', '{}', [CAST(FALSE AS BOOL)])".to_owned(),
        ),
        (
            "json_exists(name, '$.a' UNKNOWN ON ERROR)",
            "json_exists(p.name, '$.a', '{}', [NULL])".to_owned(),
        ),
        (
            "json_exists(name, '$.a' ERROR ON ERROR) OR json_exists(name, '$' TRUE ON ERROR)",
            "json_exists(p.name, '$.a', '{}', []) OR \
             json_exists(p.name, '$', '{}', [CAST(TRUE AS BOOL)])"
                .to_owned(),
        ),
        ("json_scalar(age)", "to_jsonb(p.age)".to_owned()),
        ("json(name)", "CAST(p.name AS JSON)".to_owned()),
    ] {
        same(
            &format!("SELECT {asked} AS it FROM person p"),
            &format!("MATCH (p:person) RETURN {called} AS it"),
        );
    }
    for wrong in [
        "json_exists(name, '$' NULL ON ERROR)",
        "json_exists(name, '$' TRUE ON EMPTY)",
        "json_query(name, '$' WITH WRAPPER OMIT QUOTES)",
        "json_value(name, '$' EMPTY ON EMPTY)",
        "json_value(name, '$' NULL ON ERROR NULL ON EMPTY)",
        "json_value(name, '$' WITH WRAPPER)",
        "json_value(name)",
    ] {
        let error = refused(&format!("SELECT {wrong} FROM person"));
        assert!(matches!(error, SqlError::Syntax { .. }), "{wrong}: {error}");
    }
}

#[test]
fn a_path_gives_rows_of_a_document() {
    let elements = |path: &str, of: &str, variables: &str, on_error: &str| {
        format!(
            "jsonb_array_elements(json_query({of}, '{path}' {variables} WITH WRAPPER \
             EMPTY ON EMPTY {on_error} ON ERROR)) WITH ORDINALITY"
        )
    };
    let rows = elements("$[*]", "p.name", "", "EMPTY");
    let columns = "a int, b jsonb PATH '$.c' WITH WRAPPER, c text FORMAT JSON, n FOR ORDINALITY, \
                   e int EXISTS, f text PATH '$.a' DEFAULT 'x' ON EMPTY";
    let table = format!("json_table(p.name, '$[*]' COLUMNS ({columns}))");
    let plain = format!(
        "LATERAL (SELECT json_value(e.value, '$.\"a\"' RETURNING int) AS a, \
         json_query(e.value, '$.c' WITH WRAPPER) AS b, \
         json_query(e.value, '$.\"c\"' RETURNING text) AS c, \
         e.ordinality::int AS n, json_exists(e.value, '$.\"e\"')::int AS e, \
         json_value(e.value, '$.a' DEFAULT 'x' ON EMPTY) AS f FROM {rows} AS e)"
    );
    alike(
        &format!("SELECT x.* FROM person p, {table} x"),
        &format!("SELECT x.* FROM person p, {plain} x"),
    );
    // One table within the elements is joined to them, and more are first put together.
    let within = elements("$.b[*]", "e.value", "", "EMPTY");
    let other = elements("$.d", "e.value", "", "EMPTY");
    let of_all = elements("$[*]", "p.name", "", "ERROR");
    alike(
        "SELECT x.d, x.c, x.a FROM person p, json_table(p.name, '$[*]' AS root COLUMNS ( \
         NESTED PATH '$.b[*]' AS b COLUMNS (c text), a text, NESTED '$.d' COLUMNS (d int)) \
         ERROR ON ERROR) x",
        &format!(
            "SELECT x.d, x.c, x.a FROM person p, LATERAL (SELECT json_value(e.value, '$.\"a\"') \
             AS a, w.c, w.d FROM {of_all} AS e LEFT JOIN LATERAL ( \
             SELECT json_value(i.value, '$.\"c\"') AS c, NULL::int AS d FROM {within} AS i \
             UNION ALL SELECT NULL::text, json_value(i.value, '$.\"d\"' RETURNING int) \
             FROM {other} AS i) w ON true) x"
        ),
    );
    // What is passed is made once for every path.
    let sql = "SELECT x.a FROM person p, json_table(p.name, '$[*]' PASSING p.age AS k \
               COLUMNS (a int, b int)) x";
    let plan = build_statement_plan_with_schema(&lowered(sql).0, None, &People);
    let plan = said(&plan.unwrap());
    assert_eq!(plan.matches("jsonb_build_object").count(), 1);
    assert_eq!(plan.matches("\"json_value\"").count(), 2);
    for (sql, construct) in [
        (
            "SELECT * FROM json_table('1', '$' COLUMNS (a int, a text))",
            Construct::TableFactor,
        ),
        (
            "SELECT * FROM json_table('1', '$' COLUMNS (a regclass))",
            Construct::Expression,
        ),
    ] {
        unsupported(sql, construct);
    }
    let many: Vec<_> = (0..1665).map(|number| format!("c{number} int")).collect();
    let many = many.join(", ");
    let error = refused(&format!(
        "SELECT 1 FROM json_table('1', '$' COLUMNS ({many}))"
    ));
    assert!(matches!(error, SqlError::TooDeep { .. }), "{error}");
}

#[test]
fn a_row_is_asked_of_by_its_values() {
    for (row, values) in [
        ("(p).age", "p.age"),
        ("((p)).age + 1", "CAST(p.age + 1 AS INT64)"),
        (
            "p IS NULL",
            ("p.name IS NULL AND p.age IS NULL AND p.tags IS NULL"),
        ),
        (
            "p.* IS NOT NULL",
            ("p.name IS NOT NULL AND p.age IS NOT NULL AND p.tags IS NOT NULL"),
        ),
        ("(p.age, 1) IS NULL", ("p.age IS NULL AND 1 IS NULL")),
    ] {
        same(
            &format!("SELECT {row} AS it FROM person p"),
            &format!("MATCH (p:person) RETURN {values} AS it"),
        );
    }
    for sql in [
        "SELECT (p). FROM person p",
        "SELECT (p).* + 1 FROM person p",
    ] {
        assert!(matches!(refused(sql), SqlError::Syntax { .. }), "{sql}");
    }
}

#[test]
fn a_call_in_the_select_list_gives_rows_of_several_columns() {
    let each = "FROM person p, jsonb_each('{\"a\": 1}') e WHERE p.age > 1";
    let call = "jsonb_each('{\"a\": 1}')";
    let of = "FROM person p WHERE p.age > 1";
    for (listed, joined) in [
        (
            format!("SELECT ({call}).key {of}"),
            format!("SELECT e.key {each}"),
        ),
        (
            // What is written alike is called once.
            format!("SELECT ({call}).value, p.name, ({call}).key {of}"),
            format!("SELECT e.value, p.name, e.key {each}"),
        ),
        (
            format!("SELECT ({call}).* {of}"),
            format!("SELECT e.* {each}"),
        ),
        (
            format!("SELECT {call} {of}"),
            format!("SELECT e AS jsonb_each {each}"),
        ),
        (
            // Nothing but the call itself reads its columns.
            format!("SELECT *, {call} {of}"),
            format!("SELECT p.*, e AS jsonb_each {each}"),
        ),
        (
            String::from("SELECT (information_schema._pg_expandarray(ARRAY[5, 6])).n"),
            String::from(
                "SELECT e.n FROM (SELECT x, n FROM unnest(ARRAY[5, 6]) WITH ORDINALITY u(x, n)) e",
            ),
        ),
        (
            String::from("SELECT * FROM information_schema._pg_expandarray(ARRAY[5, 6])"),
            String::from(
                "SELECT * FROM (SELECT x, n FROM unnest(ARRAY[5, 6]) WITH ORDINALITY u(x, n)) e",
            ),
        ),
        (
            String::from("SELECT (pg_options_to_table(ARRAY['a=b'])).option_name"),
            String::from("SELECT o.option_name FROM pg_options_to_table(ARRAY['a=b']) o"),
        ),
    ] {
        assert_eq!(unnamed(&listed), unnamed(&joined), "{listed}");
    }
    for sql in [
        // The rows of several would be side by side.
        "SELECT jsonb_each('{}'), jsonb_each_text('{}')",
        "SELECT jsonb_each('{}'), unnest(ARRAY[1])",
        // They come after groups and windows.
        "SELECT jsonb_each('{}'), count(*) FROM person",
        "SELECT jsonb_each('{}'), row_number() OVER () FROM person",
        "SELECT name, jsonb_each('{}') FROM person GROUP BY name",
        // No other clause has a place for them.
        "SELECT name FROM person WHERE jsonb_each('{}') IS NULL",
        "SELECT information_schema.jsonb_each('{}')",
    ] {
        unsupported(sql, Construct::Function);
    }
    let sorted = "SELECT name FROM person ORDER BY (jsonb_each('{}')).key";
    unsupported(sorted, Construct::Expression);
}

#[test]
fn a_column_that_is_a_row_has_fields() {
    let rows = "(SELECT p AS whole, (p.age, p.name) AS pair, p.age AS n FROM person p) x";
    for (fields, read) in [
        ("(x.whole).age", "age"),
        ("(whole).age", "age"),
        ("(x.pair).f1", "age"),
        ("(x.pair).f1, (pair).f2", "age, name"),
        ("(x.pair).*", "age, name"),
        ("(x.whole).*", "name, age, tags"),
    ] {
        let sql = format!("SELECT {fields} FROM {rows} WHERE n > 1");
        let plan = does(&sql);
        for field in read.split(", ") {
            assert!(plan.contains(field), "{sql}: {plan}");
        }
    }
    // It has them where it is given on, by any name.
    does("SELECT (y.r).age FROM (SELECT x.whole AS r FROM (SELECT p AS whole FROM person p) x) y");
    does("SELECT (y.whole).age FROM (SELECT * FROM (SELECT p AS whole FROM person p) x LIMIT 1) y");
    does("WITH y(r) AS (SELECT p FROM person p) SELECT (y.r).age FROM y");
    does("SELECT (SELECT (x.p).age) FROM (SELECT p FROM person p) x");
    does("SELECT q.name, (x.p).age FROM person q LEFT JOIN (SELECT p FROM person p) x ON true");
    alike(
        "SELECT (ROW(name, age)).f2 AS a FROM person",
        "SELECT (age) AS a FROM person",
    );
    for sql in [
        "SELECT (x.whole).nope FROM (SELECT p AS whole FROM person p) x",
        "SELECT (x.n).age FROM (SELECT p.age AS n FROM person p) x",
        "SELECT (x.n).* FROM (SELECT p.age AS n FROM person p) x",
        // Only what they are grouped by is still there.
        "SELECT (x.p).age FROM (SELECT p, count(*) FROM person p GROUP BY p) x",
        "SELECT (x.p).age FROM (SELECT p FROM person p UNION SELECT p FROM person p) x",
    ] {
        assert!(matches!(refused(sql), SqlError::NoTable { .. }), "{sql}");
    }
    unsupported("SELECT (name || 'a').b FROM person", Construct::Expression);
    unsupported("SELECT (ROW(name)).f2 FROM person", Construct::Expression);
    unsupported("SELECT (ROW(name)).f0 FROM person", Construct::Expression);
}

#[test]
fn the_words_of_postgresql_are_told() {
    let words = "SELECT word, catcode FROM pg_catalog.pg_get_keywords() WHERE NOT barelabel";
    let asked = format!("{:?}", leaph_sql::to_gql(words, &People));
    for word in ["select", "varying", "authorization", "requires AS"] {
        assert!(asked.contains(&format!("Text(\"{word}\")")), "{word}");
    }
    does("SELECT * FROM pg_get_keywords() AS k(a, b) WHERE k.a = 'x' AND catdesc <> baredesc");
    assert!(matches!(
        refused("SELECT * FROM pg_get_keywords(1)"),
        SqlError::Syntax { .. }
    ));
}

#[test]
fn rows_are_in_the_order_of_their_values() {
    same(
        "SELECT p.age AS age FROM person p ORDER BY p DESC",
        "MATCH (p:person) RETURN p.age AS age ORDER BY p.name DESC, age DESC, p.tags DESC",
    );
    same(
        "SELECT p.age AS age FROM person p ORDER BY (age, 1)",
        "MATCH (p:person) RETURN p.age AS age ORDER BY age, 1",
    );
    for sql in [
        "SELECT p FROM person p ORDER BY 1",
        "SELECT q AS p FROM person p, person q ORDER BY p",
        "SELECT x.p FROM (SELECT p FROM person p) x ORDER BY x.p",
        "SELECT array_agg(x.p ORDER BY x.p) FROM (SELECT p FROM person p) x",
    ] {
        unsupported(sql, Construct::Expression);
    }
}

#[test]
fn a_column_may_be_called_as_a_table_is() {
    same(
        "SELECT p.name AS p FROM person p ORDER BY p.age",
        "MATCH (p:person) RETURN p.name AS __c0 ORDER BY p.age",
    );
}

/// Calls of functions, and what they are in GQL.
const CALLS: &[(&str, &str)] = &[
    ("length(name)", "char_length(p.name)"),
    ("char_length(name)", "char_length(p.name)"),
    ("octet_length(name)", "octet_length(p.name)"),
    ("trim(name)", "btrim(p.name)"),
    ("btrim(name)", "btrim(p.name)"),
    ("ltrim(name)", "ltrim(p.name)"),
    ("rtrim(name)", "rtrim(p.name)"),
    ("trim(name, 'x')", "btrim(p.name, 'x')"),
    ("trim(both from name)", "btrim(p.name)"),
    ("trim(from name)", "btrim(p.name)"),
    ("trim(both name)", "btrim(p.name)"),
    ("trim('x' from name)", "btrim(p.name, 'x')"),
    ("trim(leading 'x' from name)", "ltrim(p.name, 'x')"),
    ("trim(trailing 'x' from name)", "rtrim(p.name, 'x')"),
    ("rtrim(name, 'x')", "rtrim(p.name, 'x')"),
    ("left(name, 2)", "text_left(p.name, 2)"),
    ("right(name, 2)", "text_right(p.name, 2)"),
    ("substring(name, 2)", "text_substr(p.name, 2)"),
    ("substring(name, 2, 3)", "text_substr(p.name, 2, 3)"),
    ("substring(name from 2)", "text_substr(p.name, 2)"),
    ("substring(name from 2 for 3)", "text_substr(p.name, 2, 3)"),
    ("substring(name for 3 from 2)", "text_substr(p.name, 2, 3)"),
    ("substring(name for 3)", "text_substr(p.name, 1, 3)"),
    ("substr(name, 2)", "text_substr(p.name, 2)"),
    (
        "position('a' || 'b' in name)",
        "textpos(p.name, 'a' || 'b')",
    ),
    ("strpos(name, 'a')", "textpos(p.name, 'a')"),
    ("replace(name, 'a', 'b')", "replace_text(p.name, 'a', 'b')"),
    ("round(age)", "numeric_round(p.age)"),
    ("round(age, 2)", "numeric_round(p.age, 2)"),
    ("extract(year from now())", "extract_timestamp('year', NOW)"),
    (
        "extract('year' from now())",
        "extract_timestamp('year', NOW)",
    ),
    (
        "date_trunc('month', now())",
        "timestamp_trunc('month', NOW)",
    ),
    (
        "date_trunc('month', now(), 'UTC')",
        "timestamp_trunc('month', NOW, 'UTC')",
    ),
    ("now() AT TIME ZONE 'UTC'", "timestamp_zone('UTC', NOW)"),
    ("timezone('UTC', now())", "timestamp_zone('UTC', NOW)"),
    (
        "name || 'a' < 'b' AND now() AT TIME ZONE name IS NULL",
        "p.name || 'a' < 'b' AND timestamp_zone(p.name, NOW) IS NULL",
    ),
    (
        "now() at time zone 'a' at time zone name",
        "timestamp_zone(p.name, timestamp_zone('a', NOW))",
    ),
    (
        "'2024-07-01' AT TIME ZONE 'UTC'",
        "timestamp_zone('UTC', CAST('2024-07-01 00:00:00' AS TIMESTAMP WITH TIME ZONE))",
    ),
    ("greatest(age, '5')", "greatest(p.age, CAST('5' AS INT64))"),
    ("coalesce(age, '5')", "coalesce(p.age, CAST('5' AS INT64))"),
    ("TEXT_SCORE(name, 'a b')", "text_score(p.name, 'a b')"),
    (
        "text_snippet(name, 'a b', '80')",
        "to_jsonb(text_snippet(p.name, 'a b', CAST('80' AS INT32)))",
    ),
    (
        "Text_Highlights(name, 'a b')",
        "to_jsonb(text_highlights(p.name, 'a b'))",
    ),
    (
        "age('2026-01-02')",
        "timestamp_age(CAST(CURRENT_DATE AS DATE), CAST('2026-01-02 00:00:00' AS TIMESTAMP WITH TIME ZONE))",
    ),
    ("concat(name, age)", "text_concat(p.name, p.age)"),
    (
        "overlay(name placing 'x' from 2)",
        "text_overlay(p.name, 'x', 2)",
    ),
    (
        "overlay(name placing 'x' from 2 for 3)",
        "text_overlay(p.name, 'x', 2, 3)",
    ),
    ("overlay(name, 'x', 2)", "text_overlay(p.name, 'x', 2)"),
    ("age(now(), now())", "timestamp_age(NOW, NOW)"),
    (
        "age(now())",
        "timestamp_age(CAST(CURRENT_DATE AS DATE), NOW)",
    ),
    ("to_hex(5)", "to_hex(CAST(5 AS INT32))"),
    ("to_hex(age)", "to_hex(CAST(p.age AS INT64))"),
    ("to_char(age, '9')", "text_shaped(p.age, '9')"),
];

/// Quoted literals that say a date or a time by when they are read.
const SPOKEN: &[(&str, &str)] = &[
    ("'today'::date", "CAST(CURRENT_DATE AS DATE)"),
    ("DATE ' ToDay '", "CAST(CURRENT_DATE AS DATE)"),
    ("'now'::date", "CAST(CURRENT_DATE AS DATE)"),
    ("'now'::timestamp", "CAST(LOCAL_TIMESTAMP AS TIMESTAMP)"),
    ("'today'::timestamp", "CAST(CURRENT_DATE AS TIMESTAMP)"),
    ("'now'::timestamptz", "NOW"),
    ("'now'::time", "CAST(LOCAL_TIME AS TIME WITHOUT TIME ZONE)"),
    ("'now'::timetz", "CAST(CURRENT_TIME AS TIME WITH TIME ZONE)"),
    ("now() > 'now'", "NOW > NOW"),
    ("'now'::text", "CAST('now' AS STRING)"),
    ("name = 'now'", "p.name = 'now'"),
];

#[test]
fn words_say_a_time_by_when_they_are_read() {
    for (sql, gql) in SPOKEN {
        let gql = gql.replace("NOW", "CAST(CURRENT_TIMESTAMP AS TIMESTAMP WITH TIME ZONE)");
        same(
            &format!("SELECT {sql} AS n FROM person p"),
            &format!("MATCH (p:person) RETURN {gql} AS n"),
        );
    }
    for (word, op) in [("tomorrow", "Add"), ("yesterday", "Sub")] {
        let (statement, _) = lowered(&format!("SELECT '{word}'::timestamp AS n FROM person p"));
        let plan = build_statement_plan_with_schema(&statement, None, &People).unwrap();
        let plan = said(&plan);
        let moved = plan.contains(op) && plan.contains("Duration(0, 86400000000000)");
        assert!(moved && plan.contains("CurrentDate"), "{word}: {plan}");
    }
    let error = refused("SELECT 'today'::time");
    assert_eq!(
        error.to_string(),
        "invalid input syntax for type time: \"today\""
    );
}

/// PostgreSQL keeps the time when it reads them, and not the words.
#[test]
fn no_words_are_kept_that_say_a_time() {
    for kept in [
        "DEFAULT 'today'",
        "DEFAULT ('now'::date)",
        "CHECK (day > 'yesterday')",
    ] {
        let error = refused(&format!("CREATE TABLE t (day DATE {kept})"));
        assert!(
            matches!(
                error,
                SqlError::Unsupported {
                    construct: Construct::Literal,
                    ..
                }
            ),
            "{kept}: {error}"
        );
    }
    for kept in [
        "day DATE DEFAULT current_date, k TEXT DEFAULT 'today'",
        "k TEXT CHECK (k <> 'now')",
    ] {
        let declared = leaph_sql::lower(&format!("CREATE TABLE t ({kept})"), &NoSchema);
        assert!(declared.is_ok(), "{kept}: {declared:?}");
    }
}

#[test]
fn functions_are_called() {
    for (sql, gql) in CALLS {
        let gql = gql.replace("NOW", "CAST(CURRENT_TIMESTAMP AS TIMESTAMP WITH TIME ZONE)");
        same(
            &format!("SELECT {sql} AS n FROM person p"),
            &format!("MATCH (p:person) RETURN {gql} AS n"),
        );
    }
    // The words of a join are still those.
    same(
        "SELECT p.age FROM person p LEFT JOIN person q ON p.age = q.age",
        "MATCH (p:person) OPTIONAL MATCH (q:person) WHERE p.age = q.age RETURN p.age AS age",
    );
    for (called, said) in [
        ("length(name, 1)", "length(text, integer)"),
        ("left(name)", "left(text)"),
        ("replace(name, 'a')", "replace(text, unknown)"),
        ("round(age, 1, 1)", "round(bigint, integer, integer)"),
        ("trim(name, 'a', 'b')", "btrim(text, unknown, unknown)"),
        ("greatest()", "greatest()"),
        ("date_trunc('day')", "date_trunc(unknown)"),
    ] {
        misapplied(&format!("SELECT {called} FROM person"), said);
    }
    for called in [
        "extract(year, now())",
        "extract(5 from now())",
        "position('a', name)",
        "overlay(name from 2)",
        "overlay(name placing 'x')",
        "substring(name from 1, 2)",
        "trim(leading 'x' name)",
    ] {
        let error = refused(&format!("SELECT {called} FROM person"));
        assert!(
            matches!(error, SqlError::Syntax { .. }),
            "{called}: {error}"
        );
    }
}

#[test]
fn a_select_list_gives_a_row_for_each_entry() {
    same(
        "SELECT name, unnest(tags) AS tag, generate_series(1, 2) FROM person",
        "MATCH (person:person) FOR __d0 IN array_zipped(person.tags, generate_series(1, 2)) \
         LET __d0_0 = array_subscript(__d0, 1), __d0_1 = array_subscript(__d0, 2) \
         RETURN person.name AS name, __d0_0 AS tag, __d0_1 AS generate_series",
    );
    same(
        "SELECT unnest(tags) FROM person",
        "MATCH (person:person) FOR __d0 IN person.tags LET __d0_0 = __d0 RETURN __d0_0 AS unnest",
    );
    for sql in [
        "SELECT name FROM person WHERE unnest(tags) = 'a'",
        "SELECT unnest(tags), count(*) FROM person GROUP BY tags",
        "SELECT unnest(DISTINCT tags) FROM person",
    ] {
        unsupported(sql, Construct::Function);
    }
}

#[test]
fn a_subquery_gives_its_only_value() {
    let only = |limit: &str| {
        format!(
            "MATCH (person:person) CALL {{ CALL {{ MATCH (__t0_f:person) \
             RETURN __t0_f.name AS __q0_0 {limit} \
             RETURN array_agg_finalfn(collect_list([__q0_0])) AS __q0 }} \
             RETURN array_only(__q0) AS x"
        )
    };
    same(
        "SELECT (SELECT f.name FROM person f) AS x FROM person",
        &only("} LIMIT 2"),
    );
    // A limit of its own stays as it is.
    same(
        "SELECT (SELECT f.name FROM person f LIMIT 3) AS x FROM person",
        &only("LIMIT 3 }"),
    );
    same(
        "SELECT ARRAY(SELECT f.age FROM person f ORDER BY f.age)",
        "CALL { CALL { MATCH (__t0_f:person) RETURN __t0_f.age AS __q0_0 ORDER BY __q0_0 } \
         RETURN array_agg_finalfn(collect_list([__q0_0])) AS __q0 } \
         RETURN coalesce(__q0, []) AS array",
    );
}

#[test]
fn rows_of_no_columns_are_counted() {
    same(
        "SELECT count(*) AS n FROM (SELECT FROM person p WHERE p.age > 1) x",
        "CALL { MATCH (__t0_p:person) WHERE __t0_p.age > 1 RETURN 1 AS __d0_none } \
         RETURN count(*) AS n",
    );
    for sql in ["SELECT FROM person", "SELECT (SELECT FROM person)"] {
        unsupported(sql, Construct::Clause);
    }
}

#[test]
fn a_filter_reads_any_query() {
    same(
        "SELECT name FROM person WHERE EXISTS (SELECT f.age FROM person f GROUP BY f.age)",
        "MATCH (person:person) CALL { CALL { MATCH (__t0_f:person) RETURN __t0_f.age AS __q0_0 \
         GROUP BY __t0_f.age } LIMIT 1 RETURN count(*) AS __q0 } FILTER WHERE __q0 > 0 \
         RETURN person.name AS name",
    );
}

#[test]
fn tables_join_by_the_columns_they_share() {
    same(
        "SELECT age, b.name FROM person a JOIN person b USING (age)",
        "MATCH (a:person) MATCH (b:person) WHERE a.age = b.age RETURN a.age AS age, b.name AS name",
    );
    // `*` has them first and once.
    same(
        "SELECT * FROM (VALUES (1, 2)) a (x, y) LEFT JOIN (VALUES (3, 2)) b (z, y) USING (y)",
        "FOR __d0 IN [{column1: 1, column2: 2}] OPTIONAL CALL { \
         FOR __d1 IN [{column1: 3, column2: 2}] FILTER WHERE __d0.column2 = __d1.column2 \
         RETURN __d1 AS __d1, true AS __p1 } \
         RETURN __d0.column2 AS y, __d0.column1 AS x, __d1.column1 AS z",
    );
    let error = refused("SELECT 1 FROM person a JOIN person b USING (nothing)");
    assert!(matches!(error, SqlError::Unjoined { .. }), "{error}");
}

#[test]
fn a_join_reads_a_subquery() {
    same(
        "SELECT a.name FROM person a JOIN person b ON b.age = (SELECT max(age) FROM person)",
        "MATCH (a:person) MATCH (b:person) \
         OPTIONAL CALL { MATCH (__t0_person:person) RETURN max(__t0_person.age) AS __q0_0 } \
         FILTER WHERE b.age = __q0_0 RETURN a.name AS name",
    );
    // Which rows a left join adds is known only by its value.
    same(
        "SELECT a.name FROM person a LEFT JOIN person b \
         ON b.age = (SELECT max(c.age) FROM person c WHERE c.name = a.name)",
        "MATCH (a:person) \
         OPTIONAL CALL { MATCH (__t0_c:person) WHERE __t0_c.name = a.name \
         RETURN max(__t0_c.age) AS __q0_0 } \
         OPTIONAL MATCH (b:person) WHERE b.age = __q0_0 RETURN a.name AS name",
    );
    // One that reads the row to be added is asked of each that may be.
    same(
        "SELECT a.name, b.age FROM person a LEFT JOIN person b \
         ON a.age = (SELECT max(c.age) FROM person c WHERE c.name = b.name)",
        "MATCH (a:person) OPTIONAL CALL { MATCH (b:person) \
         OPTIONAL CALL { MATCH (__t0_c:person) WHERE __t0_c.name = b.name \
         RETURN max(__t0_c.age) AS __q0_0 } FILTER WHERE a.age = __q0_0 RETURN b AS b } \
         RETURN a.name AS name, b.age AS age",
    );
    same(
        "SELECT a.name, b.age FROM person a LEFT JOIN person b \
         ON b.age IN (SELECT c.age FROM person c WHERE c.name = a.name)",
        "MATCH (a:person) OPTIONAL CALL { MATCH (b:person) \
         CALL { MATCH (__t0_c:person) WHERE __t0_c.name = a.name AND __t0_c.age = b.age \
         LIMIT 1 RETURN count(*) AS __q0 } FILTER WHERE __q0 > 0 RETURN b AS b } \
         RETURN a.name AS name, b.age AS age",
    );
}

#[test]
fn an_array_is_put_together_with_entries_and_others() {
    for (sql, gql) in [
        ("tags || name", "array_append(p.tags, p.name)"),
        ("name || tags", "array_prepend(p.name, p.tags)"),
        ("tags || tags", "array_cat(p.tags, p.tags)"),
        ("tags || NULL", "array_cat(p.tags, NULL)"),
        ("NULL || (tags)", "array_cat(NULL, p.tags)"),
        ("ARRAY[age] || age", "array_append([p.age], p.age)"),
        (
            "ARRAY[ARRAY[age]] || ARRAY[age]",
            "array_cat([[p.age]], [p.age])",
        ),
        (
            "ARRAY[age] || ARRAY[ARRAY[age]]",
            "array_cat([p.age], [[p.age]])",
        ),
        (
            "ARRAY[ARRAY[age]] || ARRAY[ARRAY[age]]",
            "array_cat([[p.age]], [[p.age]])",
        ),
        ("array_append(tags, 'x')", "array_append(p.tags, 'x')"),
        (
            "array_position(ARRAY[age], '5')",
            "array_position([p.age], CAST('5' AS INT64))",
        ),
        (
            "array_remove(ARRAY[age], '5')",
            "array_remove([p.age], CAST('5' AS INT64))",
        ),
        ("cardinality(tags)", "array_cardinality(p.tags)"),
    ] {
        same(
            &format!("SELECT {sql} AS n FROM person p"),
            &format!("MATCH (p:person) RETURN {gql} AS n"),
        );
    }
}

#[test]
fn operators_are_functions() {
    same(
        "SELECT name ~ '^a', name !~* 'b', tags[1], age & 3, age | 4 FROM person",
        "MATCH (person:person) RETURN textregexeq(person.name, '^a') AS `?column?`, \
         NOT texticregexeq(person.name, 'b') AS __c1, array_subscript(person.tags, 1) AS tags, \
         int8and(person.age, 3) AS __c3, int8or(person.age, 4) AS __c4",
    );
}

#[test]
fn aggregates_of_an_order_collect_their_values_in_it() {
    let sql = "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY age DESC), \
               mode() WITHIN GROUP (ORDER BY name) FROM person";
    let descending = Some(SortDirection::Desc);
    let found = orders(sql);
    let read = found.iter().flatten().map(|(key, direction)| {
        let ExprKind::PropertyAccess { property, .. } = key else {
            panic!("{key:?}");
        };
        (property.as_str(), *direction)
    });
    let read: Vec<_> = read.collect();
    assert_eq!(read, [("age", descending), ("name", None)]);
    let plan = leaph_sql::plan(sql, &People, None).unwrap();
    let said = format!("{plan:?}");
    for made in ["percentile_cont_final", "mode_final"] {
        assert!(said.contains(made), "{made}: {said}");
    }
    // The fraction is of the group.
    let of_age = "SELECT percentile_disc(1.0 / age) WITHIN GROUP (ORDER BY name) FROM person";
    let grouped = leaph_sql::plan(&format!("{of_age} GROUP BY age"), &People, None);
    assert!(grouped.is_ok(), "{grouped:?}");
    let why = leaph_sql::plan(of_age, &People, None).unwrap_err();
    assert!(matches!(why, SqlError::UngroupedColumn { .. }), "{why}");
    for call in [
        "mode()",
        "mode(name)",
        "mode(name) WITHIN GROUP (ORDER BY name)",
        "mode() WITHIN GROUP (ORDER BY name, age)",
        "percentile_cont(0.5 ORDER BY age)",
        "percentile_cont(0.5 ORDER BY age) WITHIN GROUP (ORDER BY age)",
        "percentile_cont(DISTINCT 0.5) WITHIN GROUP (ORDER BY age)",
        "percentile_cont() WITHIN GROUP (ORDER BY age)",
        "percentile_disc(0.5, 1) WITHIN GROUP (ORDER BY age)",
        "sum(age) WITHIN GROUP (ORDER BY age)",
        "upper(name) WITHIN GROUP (ORDER BY age)",
        "text_score(DISTINCT name, 'a')",
    ] {
        unsupported(&format!("SELECT {call} FROM person"), Construct::Function);
    }
    misapplied("SELECT text_score(name) FROM person", "text_score(text)");
    misapplied(
        "SELECT text_score(name, 'a', 'b') FROM person",
        "text_score(text, unknown, unknown)",
    );
    misapplied(
        "SELECT text_highlights(name, 'a', 9) FROM person",
        "text_highlights(text, unknown, integer)",
    );
}

/// There is no such function as `sql` calls, for what it gives it.
fn misapplied(sql: &str, said: &str) {
    let error = refused(sql);
    assert!(
        matches!(error, SqlError::Misapplied { .. }),
        "{sql}: {error}"
    );
    assert_eq!(error.to_string(), format!("function {said} does not exist"));
}

#[test]
fn aggregates_collect() {
    same(
        "SELECT array_agg(name), string_agg(name, ',') FROM person",
        "MATCH (person:person) RETURN array_agg_finalfn(collect_list([person.name])) AS array_agg, \
         string_agg_finalfn(collect_list(person.name), ',') AS string_agg",
    );
    same(
        "SELECT bool_and(age > 1), every(age > 2), bool_or(age > 3) FROM person",
        "MATCH (person:person) RETURN min(person.age > 1) AS bool_and, \
         min(person.age > 2) AS every, max(person.age > 3) AS bool_or",
    );
    same(
        "SELECT stddev(age), stddev_samp(age), stddev_pop(age), variance(age), var_samp(age), \
         var_pop(DISTINCT age) FROM person",
        "MATCH (person:person) RETURN stddev_samp(person.age) AS stddev, \
         stddev_samp(person.age) AS stddev_samp, stddev_pop(person.age) AS stddev_pop, \
         var_samp(person.age) AS variance, var_samp(person.age) AS var_samp, \
         var_pop(DISTINCT person.age) AS var_pop",
    );
    same(
        "SELECT bit_and(age), bit_or(age), bit_xor(age) FROM person",
        "MATCH (person:person) RETURN bit_and(person.age) AS bit_and, \
         bit_or(person.age) AS bit_or, bit_xor(person.age) AS bit_xor",
    );
    same(
        "SELECT corr(age, age * 2), regr_count(DISTINCT age, age * 2) FROM person",
        "MATCH (person:person) RETURN corr(person.age, CAST(person.age * 2 AS INT64)) AS corr, \
         regr_count(DISTINCT person.age, CAST(person.age * 2 AS INT64)) AS regr_count",
    );
    misapplied("SELECT corr(age) FROM person", "corr(bigint)");
    unsupported("SELECT corr(*) FROM person", Construct::Function);
    misapplied(
        "SELECT array_agg(name, age) FROM person",
        "array_agg(text, bigint)",
    );
    misapplied("SELECT string_agg(name) FROM person", "string_agg(text)");
}

/// The orders by which what `sql` collects is read.
fn orders(sql: &str) -> Vec<Vec<(ExprKind, Option<SortDirection>)>> {
    fn within(ops: &[PlanOp], found: &mut Vec<Vec<(ExprKind, Option<SortDirection>)>>) {
        for op in ops {
            if let PlanOp::Aggregate { aggregates, .. } = op {
                for aggregate in aggregates {
                    assert_eq!(aggregate.func, AggregateFunc::Collect);
                    let keys = aggregate.order_by.iter().flat_map(|order| &order.items);
                    let keys = keys.map(|key| (key.expr.kind.clone(), key.direction));
                    found.push(keys.collect());
                }
            } else if let PlanOp::InlineProcedureCall { sub_plan, .. } = op {
                within(sub_plan.ops(), found);
            }
        }
    }
    let plan = build_statement_plan_with_schema(&lowered(sql).0, None, &People).unwrap();
    let mut found = Vec::new();
    within(plan.ops(), &mut found);
    found
}

#[test]
fn distinct_values_are_collected_in_their_own_order() {
    for (own, stated) in [
        (
            "array_agg(DISTINCT age)",
            "array_agg(DISTINCT age ORDER BY age)",
        ),
        (
            "jsonb_agg(DISTINCT age)",
            "jsonb_agg(DISTINCT age ORDER BY age)",
        ),
        (
            "string_agg(DISTINCT name, ',')",
            "string_agg(DISTINCT name, ',' ORDER BY name)",
        ),
        (
            "jsonb_object_agg(DISTINCT name, age)",
            "jsonb_object_agg(DISTINCT name, age ORDER BY name, age)",
        ),
    ] {
        alike(
            &format!("SELECT {own} AS it FROM person"),
            &format!("SELECT {stated} AS it FROM person"),
        );
    }
    // One that is stated is kept, and nothing sorts what need not be distinct.
    let stated = orders("SELECT array_agg(DISTINCT age ORDER BY age DESC) FROM person");
    let descending = Some(SortDirection::Desc);
    assert!(
        matches!(stated.as_slice(), [keys] if matches!(keys.as_slice(), [(_, by)] if *by == descending)),
        "{stated:?}"
    );
    assert_eq!(orders("SELECT array_agg(age) FROM person"), [Vec::new()]);
}

#[test]
fn a_quoted_literal_is_of_the_type_of_the_values_that_it_is_among() {
    let of = |values: &str| format!("SELECT {values} AS it FROM person");
    let from = |rows: &str| format!("SELECT x AS it FROM ({rows}) v(x)");
    let day = "date '2026-01-02'";
    for (quoted, stated) in [
        (
            "CASE WHEN age > 1 THEN '3' ELSE age::int END",
            "CASE WHEN age > 1 THEN '3'::int ELSE age::int END",
        ),
        ("nullif(age::int, '2')", "nullif(age::int, '2'::int)"),
        ("ARRAY[age::int, '2']", "ARRAY[age::int, '2'::int]"),
        ("'2' IN (age::int, 3)", "'2'::int IN (age::int, 3)"),
        ("7 / '2'", "7 / '2'::int"),
        ("7 % '2'", "7 % '2'::int"),
        ("interval '1 day' / '2'", "interval '1 day' / '2'::float8"),
    ] {
        alike(&of(quoted), &of(stated));
    }
    for (quoted, stated) in [
        (
            "VALUES (date '2026-01-01'), ('2026-01-02')".to_owned(),
            format!("VALUES (date '2026-01-01'), ({day})"),
        ),
        (
            "SELECT date '2026-01-01' UNION SELECT '2026-01-02' UNION SELECT NULL".to_owned(),
            format!("SELECT date '2026-01-01' UNION SELECT {day} UNION SELECT NULL"),
        ),
    ] {
        alike(&from(&quoted), &from(&stated));
    }
}

#[test]
fn an_integer_among_decimals_is_one() {
    // Were it not, half of it would be an integer.
    for (mixed, stated) in [
        ("coalesce(age, 0.5) / 2", "coalesce(age::decimal, 0.5) / 2"),
        ("greatest(0.5, age) / 2", "greatest(0.5, age::decimal) / 2"),
        (
            "CASE WHEN age > 1 THEN age ELSE 0.5 END / 2",
            "CASE WHEN age > 1 THEN age::decimal ELSE 0.5 END / 2",
        ),
        ("ARRAY[age, 0.5]", "ARRAY[age::decimal, 0.5]"),
    ] {
        alike(
            &format!("SELECT {mixed} AS it FROM person"),
            &format!("SELECT {stated} AS it FROM person"),
        );
    }
    for (mixed, stated) in [
        ("VALUES (1), (2.5)", "VALUES (1::decimal), (2.5)"),
        (
            "SELECT 1 UNION ALL SELECT 2.5",
            "SELECT 1::decimal UNION ALL SELECT 2.5",
        ),
        (
            "SELECT 2.5 UNION ALL SELECT 1",
            "SELECT 2.5 UNION ALL SELECT 1::decimal",
        ),
    ] {
        alike(
            &format!("SELECT x / 2 AS it FROM ({mixed}) v(x)"),
            &format!("SELECT x / 2 AS it FROM ({stated}) v(x)"),
        );
    }
    // Those of integers only stay as they are, and so do those of which one is not known.
    same(
        "SELECT coalesce(age, 0) AS it FROM person",
        "MATCH (person:person) RETURN coalesce(person.age, 0) AS it",
    );
}

#[cfg(feature = "cypher")]
#[test]
fn a_quoted_array_has_entries_of_what_is_sought() {
    for (quoted, stated) in [
        ("age::int = ANY('{1,2}')", "age::int = ANY('{1,2}'::int[])"),
        ("name <> ALL('{a,b}')", "name <> ALL('{a,b}'::text[])"),
        (
            "'1' = ANY(ARRAY[age::int])",
            "'1'::int = ANY(ARRAY[age::int])",
        ),
    ] {
        alike(
            &format!("SELECT name FROM person WHERE {quoted}"),
            &format!("SELECT name FROM person WHERE {stated}"),
        );
    }
}

#[cfg(feature = "cypher")]
#[test]
fn a_text_may_be_like_any_of_some() {
    for (sql, gql) in [
        (
            "name LIKE ANY (ARRAY['a%', 'b%'])",
            "ANY(__each IN ['a%', 'b%'] WHERE person.name LIKE __each)",
        ),
        (
            "name ILIKE SOME (tags)",
            "ANY(__each IN person.tags WHERE person.name ILIKE __each)",
        ),
        (
            "name NOT LIKE ALL (tags)",
            "ALL(__each IN person.tags WHERE person.name NOT LIKE __each)",
        ),
        (
            "name LIKE ANY (ARRAY[ARRAY['a%'], ARRAY['b%']])",
            "ANY(__each IN array_flattened([['a%'], ['b%']]) WHERE person.name LIKE __each)",
        ),
    ] {
        same(
            &format!("SELECT age FROM person WHERE {sql}"),
            &format!("MATCH (person:person) WHERE {gql} RETURN person.age AS age"),
        );
    }
    alike(
        "SELECT age FROM person WHERE name LIKE ANY ('{a%}')",
        "SELECT age FROM person WHERE name LIKE ANY ('{a%}'::text[])",
    );
    alike(
        "SELECT age FROM person WHERE name LIKE ANY (SELECT name || '%' FROM person)",
        "SELECT age FROM person WHERE name LIKE ANY (ARRAY(SELECT name || '%' FROM person))",
    );
}

#[test]
fn what_is_collected_is_in_order() {
    let found = orders("SELECT array_agg(name ORDER BY age DESC) FROM person");
    let [keys] = found.as_slice() else {
        panic!("{found:?}");
    };
    let [(ExprKind::PropertyAccess { property, .. }, Some(SortDirection::Desc))] = keys.as_slice()
    else {
        panic!("{keys:?}");
    };
    assert_eq!(property, "age");
}

#[test]
fn the_first_of_each_is_kept() {
    let does = |sql: &str| {
        let plan = build_statement_plan_with_schema(&lowered(sql).0, None, &People).unwrap();
        let mut ops = plan.ops().iter();
        let window = ops.find_map(|op| {
            if let PlanOp::Window { window, first } = op {
                Some((window.clone(), first.clone()))
            } else {
                None
            }
        });
        let (window, first) = window.unwrap();
        assert_eq!(first.unwrap().most, Expr::int(1));
        assert!(matches!(ops.next(), Some(PlanOp::Filter { .. })), "{sql}");
        let order = window
            .order_by
            .map_or(Vec::new(), |order_by| order_by.items);
        let order = order.into_iter().map(|key| (key.expr, key.direction));
        (window.partition_by, order.collect::<Vec<_>>())
    };
    let read = |property: &str| {
        Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(Expr::new(ExprKind::Variable("person".to_owned()))),
            property: property.to_owned(),
        })
    };
    let descending = Some(SortDirection::Desc);
    assert_eq!(
        does(
            "SELECT DISTINCT ON (name) name, age + 1 AS next FROM person \
             ORDER BY name, tags DESC LIMIT 3"
        ),
        (
            vec![read("name")],
            vec![(read("name"), None), (read("tags"), descending)]
        )
    );
    // Without an order any of them is.
    assert_eq!(
        does("SELECT DISTINCT ON (name) age FROM person"),
        (vec![read("name")], vec![])
    );
    // Of groups it is once they are made.
    let (keys, order) = does(
        "SELECT DISTINCT ON (name) name, count(*) AS n FROM person GROUP BY name, age \
         ORDER BY name, n DESC",
    );
    let carried = |place| Expr::new(ExprKind::Variable(format!("__g0_{place}")));
    assert_eq!(keys, [carried(0)]);
    assert_eq!(order, [(carried(0), None), (carried(1), descending)]);
}

#[test]
fn the_rows_beside_the_last_are_kept() {
    // The functions that number the rows, and what is asked of them.
    let does = |sql: &str| {
        let plan = build_statement_plan_with_schema(&lowered(sql).0, None, &People).unwrap();
        let mut functions = Vec::new();
        let mut asked = String::new();
        for op in plan.ops() {
            if let PlanOp::Window { window, .. } = op {
                let items = window.items.iter().map(|item| item.function.clone());
                functions.extend(items);
            } else if let PlanOp::Filter { .. } = op {
                asked = format!("{op:?}");
            }
            assert!(!matches!(op, PlanOp::Limit { .. }), "{sql}");
        }
        (functions, asked)
    };
    let (functions, asked) =
        does("SELECT name FROM person ORDER BY age OFFSET 5 ROWS FETCH FIRST 3 ROWS WITH TIES");
    assert_eq!(functions, [WindowFunction::RowNumber, WindowFunction::Rank]);
    assert!(
        asked.contains("Int64(3)") && asked.contains("Int64(5)"),
        "{asked}"
    );
    // Each is given once before the last of them is found.
    let distinct = "SELECT DISTINCT age FROM person ORDER BY age FETCH FIRST ROW WITH TIES";
    let of_all = "SELECT * FROM (SELECT DISTINCT age FROM person) AS all_of \
                  ORDER BY age FETCH FIRST ROW WITH TIES";
    assert_eq!(does(distinct).0, does(of_all).0);
    let error = refused("SELECT name FROM person FETCH FIRST ROW WITH TIES");
    assert!(matches!(error, SqlError::Ties), "{error}");
    assert!(matches!(
        refused("SELECT name FROM person ORDER BY name FETCH FIRST ROW WITH ALL"),
        SqlError::Syntax { .. }
    ));
}

#[test]
fn the_system_has_tables() {
    same_system(
        "SELECT c.relname FROM pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE pg_catalog.pg_table_is_visible(c.oid)",
        "MATCH (c:`pg_catalog.pg_class`) WHERE pg_table_is_visible(c.oid) \
         MATCH (n:`pg_catalog.pg_namespace`) WHERE n.oid = c.relnamespace \
         RETURN c.relname AS relname",
    );
    same_system(
        "SELECT information_schema.tables.table_name FROM information_schema.tables",
        "MATCH (tables:`information_schema.tables`) RETURN tables.table_name AS table_name",
    );
    // Each row says which table it is of, unless there is none.
    same_system(
        "SELECT c.tableoid FROM pg_class c",
        "MATCH (c:`pg_catalog.pg_class`) RETURN regclassin('pg_catalog.pg_class') AS tableoid",
    );
    same_system(
        "SELECT tableoid FROM pg_am WHERE getdatabaseencoding() = 'UTF8'",
        "MATCH (pg_am:`pg_catalog.pg_am`) WHERE CAST('UTF8' AS STRING) = 'UTF8' \
         RETURN regclassin('pg_catalog.pg_am') AS tableoid",
    );
    // `*` has what is declared, and nothing that a table of the graph has besides.
    let sql = "SELECT * FROM pg_catalog.pg_namespace";
    let Ok(Lowered::Gql { columns, .. }) = leaph_sql::lower(sql, &People) else {
        panic!("{sql}");
    };
    assert_eq!(columns, ["oid", "nspname", "nspowner", "nspacl"]);
    let error = refused("SELECT id FROM pg_class");
    assert!(matches!(error, SqlError::UnknownColumn { .. }), "{error}");
}

/// The tables of the system whose rows `sql` is to be given.
fn given(sql: &str) -> Vec<String> {
    let (statement, source) = lowered(sql);
    let Source::Both(given) = source else {
        panic!("{sql}: {source:?}");
    };
    let said = format!("{statement:?}");
    let given = given.iter().map(|table| {
        let parameter = table.parameter();
        assert!(said.contains(&format!("{parameter:?}")), "{sql}: {said}");
        parameter
    });
    given.collect()
}

#[test]
fn the_rows_of_the_system_are_given_beside_those_of_the_graph() {
    let class = "system.pg_catalog.pg_class";
    for sql in [
        "SELECT 1 FROM person, pg_class",
        "SELECT 1 FROM pg_class, person",
        "SELECT p.name FROM person p JOIN pg_class c ON c.relname = p.name",
        "SELECT p.name, c.oid FROM person p LEFT JOIN pg_catalog.pg_class c ON c.relname = p.name",
        "SELECT (SELECT count(*) FROM pg_class) FROM person",
        "WITH c AS (SELECT relname FROM pg_class) SELECT 1 FROM person, c",
        "INSERT INTO person (name) SELECT relname FROM pg_class",
        "DELETE FROM person WHERE name IN (SELECT relname FROM pg_class)",
        "SELECT c.*, pg_class.oid FROM pg_class c, pg_class, person",
    ] {
        assert_eq!(given(sql), [class], "{sql}");
    }
    let two = "SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace, person";
    assert_eq!(given(two), [class, "system.pg_catalog.pg_namespace"]);
}

#[test]
fn the_functions_of_the_system_are_called_beside_the_graph() {
    let class = "system.pg_catalog.pg_class";
    for (sql, tables) in [
        (
            "DELETE FROM person WHERE name = current_setting('x')",
            vec![],
        ),
        ("SELECT 'person'::regclass FROM person", vec![]),
        ("SELECT nextval('ticket'), 'person'::regclass", vec![]),
        ("SELECT random(), relname FROM pg_class", vec![class]),
        (
            "SELECT pg_get_viewdef(c.oid) FROM person, pg_class c",
            vec![class],
        ),
    ] {
        assert_eq!(given(sql), tables, "{sql}");
    }
    // What a sequence came to is known where the system is.
    let (_, source) = lowered("SELECT pg_sequence_last_value('ticket'), current_setting('x')");
    assert_eq!(source, Source::System);
}

#[test]
fn a_column_is_shown_alike_where_the_rows_are_given() {
    let shown = |sql: &str| {
        let parsed = leaph_sql::Parsed::of(sql).unwrap();
        let shape = parsed.shape(&People).unwrap();
        assert!(shape.parameters.is_empty(), "{sql}: {shape:?}");
        let columns = shape.columns.into_iter().take(4);
        let columns = columns.map(|column| (column.name, column.system));
        columns.collect::<Vec<_>>()
    };
    let columns = "SELECT c.oid, relname, relkind, c.relacl FROM pg_class c";
    assert_eq!(shown(&format!("{columns}, person")), shown(columns));
    let all = "SELECT * FROM pg_class";
    assert_eq!(shown(&format!("{all}, person")), shown(all));
}

#[test]
fn a_table_of_the_graph_goes_first_and_apart() {
    /// A graph with a table that is called what one of the system's is.
    struct Shadowed;
    impl PropertySchema for Shadowed {
        fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
            Vec::new()
        }

        fn node_labels(&self) -> Vec<String> {
            vec!["pg_class".to_owned()]
        }

        fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
            Vec::new()
        }
    }
    let source = |sql| match leaph_sql::lower(sql, &Shadowed) {
        Ok(Lowered::Gql { source, .. }) => source,
        other => panic!("{other:?}"),
    };
    assert_eq!(source("SELECT a FROM pg_class"), Source::Own);
    assert_eq!(source("SELECT a FROM public.pg_class"), Source::Own);
    assert_eq!(
        source("SELECT oid FROM pg_catalog.pg_class"),
        Source::System
    );
    same(
        "SELECT public.person.name FROM public.person",
        "MATCH (person:person) RETURN person.name AS name",
    );
    for sql in [
        "INSERT INTO pg_class (oid) VALUES (1)",
        "UPDATE pg_catalog.pg_class SET oid = 1",
        "DELETE FROM pg_class",
    ] {
        let error = refused(sql);
        assert!(matches!(error, SqlError::SystemTable(_)), "{sql}: {error}");
    }
    let error = refused("SELECT 1 FROM pg_catalog.person");
    assert!(matches!(error, SqlError::UnknownTable(_)), "{error}");
}

// `= ANY (array)` is of the `cypher` dialect.
#[cfg(feature = "cypher")]
#[test]
fn an_object_is_shown_by_its_name() {
    // It is its number wherever a statement goes on with it.
    same_system(
        "SELECT conrelid::regclass, conrelid::regclass::text || 'x', conrelid::regclass::oid \
         FROM pg_constraint WHERE conrelid = 'a'::regclass AND conrelid::regclass = 'b'",
        "MATCH (pg_constraint:`pg_catalog.pg_constraint`) \
         WHERE pg_constraint.conrelid = regclassin('a') AND pg_constraint.conrelid = regclassin('b') \
         RETURN regclassout(pg_constraint.conrelid) AS conrelid, \
         regclassout(pg_constraint.conrelid) || 'x' AS `?column?`, \
         CAST(pg_constraint.conrelid AS UINT32) AS __c2",
    );
    // Also when a query gives it to another.
    same_system(
        "SELECT q.t FROM (SELECT 'int4'::regtype AS t) q",
        "CALL { RETURN regtypein('int4') AS __d0_0 } RETURN regtypeout(__d0_0) AS t",
    );
    same_system(
        "SELECT typinput FROM pg_type WHERE oid = ANY ('{int4,\"char\"}'::regtype[])",
        "MATCH (pg_type:`pg_catalog.pg_type`) \
         WHERE any(__each IN [regtypein('int4'), regtypein('char')] WHERE pg_type.oid = __each) \
         RETURN regprocout(pg_type.typinput) AS typinput",
    );
    same_system(
        "SELECT 'f(int)'::regprocedure, 'f'::regproc",
        "RETURN regprocedureout(regprocedurein('f(int)')) AS regprocedure, \
         regprocout(regprocin('f')) AS regproc",
    );
    same_system(
        "SELECT to_regproc('f'), to_regprocedure('f(int)')",
        "RETURN regprocout(to_regproc('f')) AS to_regproc, \
         regprocedureout(to_regprocedure('f(int)')) AS to_regprocedure",
    );
}

#[test]
fn a_vector_is_counted_from_nothing() {
    same_system(
        "SELECT indkey, indkey[0], indkey[indnatts], array_upper(indkey, 1) FROM pg_index",
        "MATCH (pg_index:`pg_catalog.pg_index`) \
         RETURN pg_index.indkey AS indkey, \
         array_subscript(pg_index.indkey, 0 + 1) AS __c1, \
         array_subscript(pg_index.indkey, pg_index.indnatts + 1) AS __c2, \
         array_upper(pg_index.indkey, 1) - 1 AS array_upper",
    );
    // So is a name, which is made of letters.
    same_system(
        "SELECT typname[0] = '_' AS is_array FROM pg_type",
        "MATCH (pg_type:`pg_catalog.pg_type`) \
         RETURN text_substr(pg_type.typname, 0 + 1, 1) = '_' AS is_array",
    );
    same_system(
        "SELECT k FROM pg_index i, generate_subscripts(i.indkey::int2[], 1) k",
        "MATCH (i:`pg_catalog.pg_index`) \
         FOR __d0 IN generate_series(0, array_upper(CAST(i.indkey AS LIST<INT16>), 1) - 1) \
         RETURN __d0 AS k",
    );
}

// `= ANY (array)` is of the `cypher` dialect.
#[cfg(feature = "cypher")]
#[test]
fn every_client_is_read() {
    let mut read = 0;
    for sql in include_str!("clients.sql").split("\n----\n") {
        let (statement, source) = lowered(sql);
        assert_eq!(source, Source::System, "{sql}");
        if let Err(error) = build_statement_plan_with_schema(&statement, None, &SystemSchema) {
            panic!("{sql}: {error}");
        }
        read += 1;
    }
    assert_eq!(read, 161);
    assert_eq!(leaph_sql::catalog::tables().len(), 123);
}

#[test]
fn where_needs_no_table() {
    same(
        "SELECT 1 AS a WHERE 1 > 2 AND 3 < 5",
        "FILTER WHERE 1 > 2 AND 3 < 5 RETURN 1 AS a",
    );
    same(
        "SELECT count(*) AS n WHERE false",
        "FILTER WHERE false RETURN count(*) AS n",
    );
    for sql in [
        "SELECT name FROM person WHERE EXISTS (SELECT 1 WHERE person.age > 3)",
        "SELECT 1 WHERE EXISTS (SELECT 1 FROM person)",
        "SELECT 1 WHERE false UNION ALL SELECT 2",
        "INSERT INTO person (name) SELECT 'a' \
         WHERE NOT EXISTS (SELECT 1 FROM person WHERE name = 'a')",
    ] {
        let _lowered = lowered(sql);
    }
    assert!(matches!(
        refused("SELECT 1 WHERE person.age = 1"),
        SqlError::NoTable { .. }
    ));
}

#[test]
fn having_makes_one_group_of_all() {
    let (statement, _) = lowered("SELECT 1 AS a FROM person HAVING false");
    let plan = build_statement_plan_with_schema(&statement, None, &People).unwrap();
    let is_so = plan.ops().windows(2).any(|pair| {
        matches!(
            pair,
            [PlanOp::Aggregate { group_by, .. }, PlanOp::Filter { .. }] if group_by.is_empty()
        )
    });
    assert!(is_so, "{}", said(&plan));
}

#[test]
fn what_nobody_can_tell_before_is_drawn_for_each_row() {
    let uuid = "CALL gen_random_uuid() YIELD value AS";
    same(
        "SELECT gen_random_uuid() AS id, name FROM person",
        &format!("MATCH (person:person) {uuid} __q0 RETURN __q0 AS id, person.name AS name"),
    );
    same(
        "SELECT uuidv4() AS a, uuidv7() AS b, random() + random() AS c",
        &format!(
            "{uuid} __q0 CALL uuidv7() YIELD value AS __q1 \
             CALL random() YIELD value AS __q2 CALL random() YIELD value AS __q3 \
             RETURN __q0 AS a, __q1 AS b, __q2 + __q3 AS c"
        ),
    );
    // Whom it tells what may be of the row.
    same(
        "SELECT pg_notify('new', name) FROM person",
        "MATCH (person:person) CALL pg_notify('new', person.name) YIELD value AS __q0 \
         RETURN __q0 AS pg_notify",
    );
    // Before what reads it, though it reads nothing of the table.
    same(
        "SELECT name FROM person WHERE random() < 1",
        "MATCH (person:person) CALL random() YIELD value AS __q0 FILTER __q0 < 1 \
         RETURN person.name AS name",
    );
    // After the rows of a function that gives several, each of which has its own.
    let several = does("SELECT generate_series(1, 3), random()");
    let at = |what: &str| {
        several
            .find(what)
            .unwrap_or_else(|| panic!("{what}: {several}"))
    };
    assert!(at("For") < at("CallProcedure"), "{several}");
    // One for each group, not for each row of it.
    let groups = does("SELECT age, random() FROM person GROUP BY age");
    let at = |what: &str| {
        groups
            .find(what)
            .unwrap_or_else(|| panic!("{what}: {groups}"))
    };
    assert!(at("Aggregate") < at("CallProcedure"), "{groups}");
}

#[test]
fn a_whole_number_is_drawn_between_two() {
    same(
        "SELECT random(1, 6) AS die FROM person",
        "MATCH (person:person) CALL random() YIELD value AS __q0 \
         RETURN CAST(CAST(CAST(numeric_nearest(floor(__q0 * 6)) AS INT64) + 1 AS INT64) \
           AS INT32) AS die",
    );
    same(
        "SELECT random(0, 2147483648) AS far, random(5, 5) AS sure",
        "CALL random() YIELD value AS __q0 CALL random() YIELD value AS __q1 \
         RETURN CAST(CAST(numeric_nearest(floor(__q0 * 2147483649)) AS INT64) + 0 AS INT64) AS far, \
           CAST(CAST(CAST(numeric_nearest(floor(__q1 * 1)) AS INT64) + 5 AS INT64) AS INT32) AS sure",
    );
    let _below = does("SELECT random(-6, -1)");
    let _widest = does("SELECT random(1, 9007199254740992)");
    for said in [
        "0, 9007199254740992",
        "-9223372036854775808, 9223372036854775807",
        "6, 1",
        "1.5, 2.5",
        "1, name",
        "1",
        "1, 2, 3",
    ] {
        refused(&format!("SELECT random({said}) FROM person"));
    }
}

#[test]
fn a_sequence_is_asked_once_for_each_row() {
    same(
        "SELECT nextval('s') AS a, pg_catalog.nextval('public.\"S\"'::regclass) AS b",
        "CALL nextval(['s']) YIELD value AS __q0 \
         CALL nextval(['public.\"S\"']) YIELD value AS __q1 RETURN __q0 AS a, __q1 AS b",
    );
    // What it is set to may be of the rows, or of a query that comes before.
    same(
        "SELECT setval('s', age, false) AS a FROM person",
        "MATCH (person:person) CALL setval(['s'], person.age, FALSE) YIELD value AS __q0 \
         RETURN __q0 AS a",
    );
    let query = does("SELECT setval('s', (SELECT max(age) FROM person))");
    let at = |what: &str| {
        query
            .find(what)
            .unwrap_or_else(|| panic!("{what}: {query}"))
    };
    assert!(at("Aggregate") < at("CallProcedure"), "{query}");
    let whole = "SELECT setval(pg_get_serial_sequence('\"person\"', 'age'), \
                 coalesce(max(age), 1), max(age) IS NOT NULL) FROM person";
    let query = does(whole);
    let at = |what: &str| {
        query
            .find(what)
            .unwrap_or_else(|| panic!("{what}: {query}"))
    };
    assert!(at("Aggregate") < at("CallProcedure"), "{query}");
    assert!(query.contains("setval"), "{query}");
    same(
        "SELECT name FROM person WHERE age = nextval('s')",
        "MATCH (person:person) CALL nextval(['s']) YIELD value AS __q0 \
         FILTER person.age = __q0 RETURN person.name AS name",
    );
    let asked = leaph_sql::plan("SELECT nextval($1)", &People, None).unwrap();
    assert!(
        format!("{asked:?}").contains("ListLiteral([Expr"),
        "{asked:?}"
    );
    for sql in [
        "SELECT nextval()",
        "SELECT nextval('s', 2)",
        "SELECT nextval(DISTINCT 's')",
        "SELECT nextval(*)",
        "SELECT setval('s')",
        "SELECT setval('s', 1, true, 2)",
        "SELECT nextval('s'::regtype)",
        "SELECT nextval(pg_get_serial_sequence('person'))",
        "SELECT age FROM person GROUP BY nextval('s')",
        "SELECT currval(name) FROM person",
        "SELECT currval()",
        "SELECT lastval('s')",
        "SELECT setval('s', age, true), max(age) FROM person",
    ] {
        assert!(leaph_sql::lower(sql, &People).is_err(), "{sql}");
    }
}

#[test]
fn what_a_dump_reads_besides_tables() {
    same(
        "SELECT pg_catalog.pg_is_in_recovery() AS a",
        "RETURN FALSE AS a",
    );
    let asked = leaph_sql::to_gql("SELECT current_schemas(true)", &People);
    let asked = format!("{asked:?}");
    let place = |text: &str| {
        asked
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {asked}"))
    };
    assert!(place("pg_catalog") < place(Setting::Schemas.parameter()));
    same(
        "SELECT pg_sequence_last_value('s') AS a",
        "CALL pg_sequence_last_value(['s']) YIELD value AS __q0 RETURN __q0 AS a",
    );
    let options = "SELECT * FROM (SELECT split_part(o, '=', 1) AS option_name, \
                   substr(o, nullif(strpos(o, '='), 0) + 1) AS option_value \
                   FROM unnest(ARRAY['a=b=c', 'd']) o(o)) p";
    let asked = "SELECT * FROM pg_options_to_table(ARRAY['a=b=c', 'd'])";
    assert_eq!(does(asked), does(options));
    for sql in [
        "SELECT pg_is_in_recovery(1)",
        "SELECT current_schemas()",
        "SELECT current_schemas(true, false)",
        "SELECT pg_sequence_last_value()",
        "SELECT pg_sequence_last_value('s', 1)",
        "SELECT * FROM pg_options_to_table()",
        "SELECT * FROM pg_options_to_table(ARRAY['a'], ARRAY['b'])",
    ] {
        assert!(leaph_sql::lower(sql, &People).is_err(), "{sql}");
    }
}

#[test]
fn values_ask_for_what_they_are_given() {
    same(
        "SELECT column1 FROM (VALUES (random()), (1)) v",
        "CALL { CALL random() YIELD value AS __q1 \
         FOR __d0 IN [{column1: __q1}, {column1: CAST(1 AS FLOAT64)}] RETURN __d0 AS __d0 } \
         RETURN __d0.column1 AS column1",
    );
}

#[test]
fn what_is_drawn_takes_nothing_and_is_no_group() {
    unsupported(
        "SELECT name FROM person GROUP BY random()",
        Construct::Function,
    );
    for sql in [
        "SELECT random(1)",
        "SELECT random(DISTINCT)",
        "SELECT random(*)",
    ] {
        assert!(leaph_sql::lower(sql, &People).is_err(), "{sql}");
    }
}

#[test]
fn a_table_may_call_its_columns_otherwise() {
    for (from, rows) in [
        ("person AS p(a, b)", "(SELECT * FROM person p) AS p(a, b)"),
        (
            "public.person p(a, b)",
            "(SELECT * FROM person p) AS p(a, b)",
        ),
        (
            "person p(a, b) TABLESAMPLE system (10)",
            "(SELECT * FROM person p WHERE random() * 100 < 10) AS p(a, b)",
        ),
    ] {
        let [named, spelt] = [from, rows].map(|from| {
            let sql = format!("SELECT p.a, b FROM {from} WHERE a IS NOT NULL");
            format!("{:?}", leaph_sql::to_gql(&sql, &People).unwrap())
        });
        assert_eq!(named, spelt, "{from}");
    }
    // Without a name of its own it is a call.
    assert_eq!(
        refused("SELECT 1 FROM public.person (1)").to_string(),
        "function public.person(integer) does not exist"
    );
}

#[test]
fn a_sample_is_of_rows_that_are_drawn() {
    for (from, name) in [
        ("person TABLESAMPLE BERNOULLI (10)", "person"),
        ("person p TABLESAMPLE SYSTEM (10)", "p"),
        ("public.person AS p TABLESAMPLE bernoulli (5 * 2)", "p"),
    ] {
        let percentage = if from.contains('*') { "5 * 2" } else { "10" };
        let sampled = format!("SELECT {name}.name FROM {from} WHERE {name}.age > 1");
        let source = from.split(" TABLESAMPLE").next().unwrap();
        let drawn = format!(
            "SELECT {name}.name FROM (SELECT * FROM {source} \
             WHERE random() * 100 < {percentage}) {name} WHERE {name}.age > 1"
        );
        let [sampled, drawn] =
            [sampled, drawn].map(|sql| format!("{:?}", leaph_sql::to_gql(&sql, &People).unwrap()));
        assert_eq!(sampled, drawn, "{from}");
    }
    for refused in [
        "SELECT name FROM person TABLESAMPLE cubes (1)",
        "SELECT name FROM person TABLESAMPLE system (1) REPEATABLE (2)",
    ] {
        unsupported(refused, Construct::TableFactor);
    }
}
