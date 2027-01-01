//! What a statement takes and gives, before it runs.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Enumeration, Keyword, ValueType};
use leaph_gql::type_check::{PropertySchema, Type};
use leaph_sql::{Parsed, Shape, View, Views};

/// `person(name, age, born, tags)`, whose key is `name`, and `knows(since)` between persons, in a host
/// whose ids are numbers.
struct Friends;

impl PropertySchema for Friends {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["person"] {
            return Vec::new();
        }
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let int = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let tags = ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(text.clone()),
            max_length: None,
        };
        vec![
            ("name".to_owned(), text, false),
            ("age".to_owned(), int, false),
            ("born".to_owned(), ValueType::Date, false),
            ("tags".to_owned(), tags, true),
        ]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned()]
    }

    fn node_key(&self, _label: &str) -> Option<String> {
        Some("name".to_owned())
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["knows".to_owned()]
    }

    fn element_id_type(&self) -> ValueType {
        ValueType::Uint64 {
            keyword: Keyword::new("UINT64"),
        }
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        vec![("since".to_owned(), ValueType::Date, false)]
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["person".to_owned()])]
    }
}

/// `ty` in a word.
fn word(ty: &Type) -> String {
    if let Type::NonNull(inner) = ty {
        word(inner)
    } else if let Type::TypedList(element) = ty {
        format!("{}[]", word(element))
    } else if let Type::Scalar(scalar) = ty {
        scalar_word(scalar).to_owned()
    } else {
        assert_eq!(*ty, Type::Unknown);
        "?".to_owned()
    }
}

/// `scalar` in a word.
fn scalar_word(scalar: &ValueType) -> &'static str {
    if matches!(scalar, ValueType::String { .. }) {
        "text"
    } else if matches!(scalar, ValueType::Int32 { .. }) {
        "int4"
    } else if matches!(scalar, ValueType::Int64 { .. }) {
        "int8"
    } else if matches!(scalar, ValueType::Uint64 { .. }) {
        "id"
    } else if matches!(scalar, ValueType::Float64 { .. }) {
        "float8"
    } else if matches!(scalar, ValueType::Decimal { .. }) {
        "numeric"
    } else if matches!(scalar, ValueType::Bool { .. }) {
        "bool"
    } else if matches!(scalar, ValueType::ZonedDateTime { .. }) {
        "timestamptz"
    } else if matches!(
        scalar,
        ValueType::Timestamp | ValueType::LocalDateTime { .. }
    ) {
        "timestamp"
    } else if matches!(scalar, ValueType::ZonedTime { .. }) {
        "timetz"
    } else if matches!(scalar, ValueType::LocalTime { .. }) {
        "time"
    } else if matches!(scalar, ValueType::Duration) {
        "interval"
    } else if matches!(scalar, ValueType::Json) {
        "jsonb"
    } else {
        assert_eq!(*scalar, ValueType::Date);
        "date"
    }
}

/// `sql` takes and gives `expected`: `n type …; column type …`.
fn takes(sql: &str, expected: &str) {
    let shape = Parsed::of(sql).unwrap().shape(&Friends).unwrap();
    is_said(sql, &shape, expected);
}

/// `sql`, whose `$1` is of the type that `told` is of, takes and gives `expected`.
fn takes_told(told: &Told, sql: &str, expected: &str) {
    let parsed = Parsed::with_views(sql, told).unwrap();
    is_said(sql, &parsed.shape(&Friends).unwrap(), expected);
}

/// The type that a client says of `$1`.
struct Told(ValueType);

impl Views for Told {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, _: &str) -> Option<Enumeration> {
        None
    }

    fn parameter(&self, name: &str) -> Option<ValueType> {
        (name == "1").then(|| self.0.clone())
    }
}

/// `shape`, of `sql`, is `expected`: `n type …; column type …`.
fn is_said(sql: &str, shape: &Shape, expected: &str) {
    let said = |(name, ty): (&String, &Type)| format!("{name} {}", word(ty));
    let parameters: Vec<_> = shape.parameters.iter().map(said).collect();
    let columns = shape.columns.iter();
    let columns = columns.map(|column| said((&column.name, &column.value_type)));
    let columns: Vec<_> = columns.collect();
    let all = format!("{}; {}", parameters.join(", "), columns.join(", "));
    assert_eq!(all, expected, "{sql}");
}

#[test]
fn a_parameter_is_of_the_column_it_is_held_against() {
    takes(
        "SELECT * FROM person WHERE name = $1 AND age > $2 LIMIT $3 OFFSET $4",
        "1 text, 2 int8, 3 int8, 4 int8; name text, age int8, born date, tags text[]",
    );
    takes(
        "SELECT _id FROM person WHERE id = $1 AND name IN ('a', $2) AND age BETWEEN $3 AND $4",
        "1 id, 2 text, 3 int8, 4 int8; _id id",
    );
    takes(
        "SELECT p.name, k.since FROM person p JOIN knows k ON k.src = p.name WHERE k.since > $1",
        "1 date; name text, since date",
    );
    takes(
        "SELECT name FROM person GROUP BY name HAVING count(*) > $1",
        "1 int8; name text",
    );
    takes(
        "SELECT CASE WHEN age > $1 THEN 1 ELSE 2 END AS a FROM person",
        "1 int8; a int4",
    );
}

#[test]
fn a_parameter_is_of_the_column_it_is_written_to() {
    takes(
        "INSERT INTO person (name, age, born) VALUES ($1, $2, $3), ($4, $5, $6)",
        "1 text, 2 int8, 3 date, 4 text, 5 int8, 6 date; ",
    );
    takes(
        "INSERT INTO person (id, age) VALUES ($1, $2)",
        "1 id, 2 int8; ",
    );
    takes(
        "INSERT INTO knows (src, dst, since) VALUES ($1, $2, $3) RETURNING since, _src",
        "1 text, 2 text, 3 date; since date, _src id",
    );
    takes(
        "UPDATE person SET age = $1 WHERE name = $2 RETURNING age",
        "1 int8, 2 text; age int8",
    );
    // Two of them pass through a LET each.
    takes("UPDATE person SET age = $1, born = $2", "1 int8, 2 date; ");
    takes("UPDATE knows SET since = $1", "1 date; ");
    takes(
        "DELETE FROM person WHERE age = $1 RETURNING name, born",
        "1 int8; name text, born date",
    );
}

#[test]
fn a_parameter_is_likely_what_it_is_reckoned_with_or_cast_to() {
    takes("UPDATE person SET age = age + $1", "1 int8; ");
    takes(
        "SELECT $1::int4 AS a, CAST($2 AS TEXT) AS b, $3 AS c",
        "1 int4, 2 text, 3 ?; a int4, b text, c ?",
    );
    // What it is held against says more.
    takes(
        "SELECT $1::int4 AS a FROM person WHERE name = $1",
        "1 text; a int4",
    );
    takes("SELECT 1.5 * $1 AS a", "1 numeric; a numeric");
    takes("SELECT 1e40 * $1 AS a", "1 float8; a float8");
    takes("SELECT age / $1 AS a FROM person", "1 int8; a int8");
    takes(
        "SELECT p.name FROM person p LEFT JOIN (SELECT dst, count(*) AS n FROM knows GROUP BY dst) k \
         ON k.dst = p.id ORDER BY COALESCE(k.n, $1) DESC",
        "1 int8; name text",
    );
    takes(
        "SELECT name FROM person ORDER BY age + $1",
        "1 int8; name text",
    );
    takes(
        "SELECT max(name) AS m FROM person GROUP BY COALESCE(age, $1)",
        "1 int8; m text",
    );
    takes(
        "SELECT name FROM person GROUP BY name, age HAVING age + $1 > 0 ORDER BY age + $2",
        "1 int8, 2 int8; name text",
    );
}

#[test]
fn a_function_says_what_it_gives() {
    for (called, expected) in [
        ("round(1.55, 1)", "numeric"),
        ("round(1.55)", "numeric"),
        ("round(age)", "float8"),
        ("round(age, 1)", "numeric"),
        ("trunc(1e40)", "float8"),
        ("sign(1.5)", "numeric"),
        ("sqrt(age)", "float8"),
        ("greatest(1, 2)", "int4"),
        ("greatest(age, 2)", "int8"),
        ("least(NULL, born)", "date"),
        ("concat(name, age)", "text"),
        ("left(name, 1)", "text"),
        ("strpos(name, 'a')", "int4"),
        ("starts_with(name, 'a')", "bool"),
        ("date_trunc('month', born)", "timestamptz"),
        (
            "date_trunc('day', born::timestamp - born::timestamp)",
            "interval",
        ),
        ("date_trunc('month', born, 'UTC')", "timestamptz"),
        ("date_trunc('month', born::timestamp, 'UTC')", "timestamptz"),
        ("born AT TIME ZONE 'UTC'", "timestamp"),
        ("born::timestamp AT TIME ZONE 'UTC'", "timestamptz"),
        ("localtimestamp AT TIME ZONE 'UTC'", "timestamptz"),
        ("now() AT TIME ZONE 'UTC' AT TIME ZONE 'UTC'", "timestamptz"),
        ("'2024-07-01' AT TIME ZONE 'UTC'", "timestamp"),
        ("'12:00'::time AT TIME ZONE 'UTC'", "timetz"),
        ("timezone('UTC', now())", "timestamp"),
        ("date_part('year', born)", "float8"),
        ("extract(year from born)", "numeric"),
        ("to_char(age, '9')", "text"),
        ("to_date(name, 'YYYY')", "date"),
        ("to_timestamp(age)", "timestamptz"),
        ("make_date(1, 2, 3)", "date"),
        ("make_time(1, 2, 3)", "time"),
        ("array_fill(age, ARRAY[2])", "int8[]"),
        ("array_dims(ARRAY[1])", "text"),
        ("array_ndims(ARRAY[1])", "int4"),
        ("trim_array(ARRAY[1, 2], 1)", "int4[]"),
        ("isfinite(born)", "bool"),
        ("min_scale(1.50)", "int4"),
        ("trim_scale(1.50)", "numeric"),
        ("to_number(name, '99')", "numeric"),
        ("asinh(age)", "float8"),
        ("regexp_substr(name, 'a')", "text"),
        ("regexp_instr(name, 'a')", "int4"),
        ("bit_length(name)", "int4"),
        ("jsonb_pretty('{}')", "text"),
        ("jsonb_strip_nulls('{}')", "jsonb"),
        ("name IS JSON", "bool"),
        ("any_value(name)", "text"),
        ("corr(age, age)", "float8"),
        ("regr_count(age, age)", "int8"),
        ("make_timestamp(1, 2, 3, 4, 5, 6)", "timestamp"),
        ("age(born)", "interval"),
        ("regexp_match(name, 'a')", "text[]"),
        ("string_to_array(name, ',') || 'a'::text", "text[]"),
        ("ARRAY[1, 2]", "int4[]"),
        ("ARRAY[1, 2147483648]", "int8[]"),
        ("ARRAY['a'] || '{b}'", "text[]"),
        ("ARRAY['a'] || '{b}'", "text[]"),
        ("ARRAY[1] || 2", "int4[]"),
        ("array_append(ARRAY[1], 2)", "int4[]"),
        ("array_replace(tags, 'a', 'b')", "text[]"),
        ("array_position(tags, 'a')", "int4"),
        ("array_agg(name)", "text[]"),
        ("array_agg(age) || 1", "int8[]"),
        ("array_positions(tags, 'a')", "int4[]"),
        ("coalesce(age::int, 0)", "int4"),
        ("coalesce(born::timestamp, now())", "timestamptz"),
        ("(SELECT coalesce(max(age::int), 0) FROM person)", "int4"),
        ("ARRAY(SELECT name FROM person)", "text[]"),
        ("ARRAY(SELECT age::int * 2 FROM person)", "int4[]"),
        ("ARRAY[ARRAY[1, 2], ARRAY[3, 4]]", "int4[][]"),
        ("'{{1,2},{3,4}}'::int[]", "int4[][]"),
        ("ARRAY[ARRAY[1, 2]]::text[]", "text[][]"),
        ("ARRAY[1, 2]::text[]", "text[]"),
        ("ARRAY[ARRAY[1, 2]] || ARRAY[3, 4]", "int4[][]"),
        ("ARRAY[3, 4] || '{{1,2}}'::int[]", "int4[][]"),
        ("'{{1,2}}'::int[]::text[]", "text[][]"),
        ("array_cat(ARRAY[1], ARRAY[ARRAY[2]])", "int4[][]"),
        ("unnest('{{1,2}}'::int[])", "int4"),
        ("unnest(ARRAY[ARRAY['a']])", "text"),
        (
            "date_bin('1 hour', born::timestamp, '2026-01-01'::timestamp)",
            "timestamp",
        ),
        ("date_bin('1 hour', now(), now())", "timestamptz"),
        ("date_trunc('hour', born::timestamp)", "timestamp"),
        ("date_trunc('hour', now(), 'UTC')", "timestamptz"),
    ] {
        let sql = format!("SELECT {called} AS a FROM person");
        takes(&sql, &format!("; a {expected}"));
    }
}

#[test]
fn an_integer_is_as_wide_as_sql_has_it() {
    for (sql, expected) in [
        ("SELECT 1 AS a, -2 AS b", "; a int4, b int4"),
        ("SELECT 2147483648 AS a", "; a int8"),
        (
            "SELECT 1 + 2 * 3 AS a, 1 + 2147483648 AS b",
            "; a int4, b int8",
        ),
        ("SELECT 5 / 2 AS a", "; a int4"),
        ("SELECT coalesce(NULL, 1) AS a", "; a int4"),
        ("SELECT coalesce(age, 1) AS a FROM person", "; a int8"),
        ("SELECT age + 1 AS a FROM person", "; a int8"),
        ("SELECT count(*) AS a FROM person", "; a int8"),
        ("SELECT 1 = 1 AS a", "; a bool"),
        ("SELECT t.a FROM (SELECT 1 AS a) t", "; a int4"),
        (
            "SELECT CASE WHEN age > 1 THEN 1 ELSE age END AS a FROM person",
            "; a int8",
        ),
    ] {
        takes(sql, expected);
    }
}

#[cfg(feature = "cypher")]
#[test]
fn an_element_is_of_what_its_array_is_of() {
    takes("SELECT unnest(tags) AS a FROM person", "; a text");
    takes(
        "SELECT t.a FROM (SELECT unnest(tags) AS a FROM person) t",
        "; a text",
    );
    takes(
        "SELECT unnest(tags) AS a, generate_subscripts(tags, 1) AS b FROM person",
        "; a text, b int4",
    );
    takes(
        "SELECT generate_series(1, 3) AS a, generate_series(1, age) AS b FROM person",
        "; a int4, b int8",
    );
}

/// The types of the system that the columns of `sql` are of, `-` for one that is of none.
fn of_the_system(sql: &str) -> String {
    let shape = Parsed::of(sql).unwrap().shape(&Friends).unwrap();
    let columns = shape.columns.iter().map(|column| match column.system {
        Some(system) => format!("{system:?}"),
        None => "-".to_owned(),
    });
    columns.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_column_is_of_a_type_that_only_the_system_has() {
    for (sql, expected) in [
        (
            "SELECT relname, relkind, relnatts, oid FROM pg_class",
            "Name Letter - -",
        ),
        (
            "SELECT indkey, indclass, indkey[0], unnest(indkey) FROM pg_index",
            "Int2Vector ObjectVector - -",
        ),
        (
            "SELECT array_agg(relname), array_agg(relkind), min(relname) FROM pg_class",
            "Names - -",
        ),
        (
            "SELECT t.names, t.names[1], unnest(t.names), (t.names) \
             FROM (SELECT array_agg(relname) AS names FROM pg_class) t",
            "Names Name Name Names",
        ),
        // A literal is of the type of what is beside it.
        (
            "SELECT coalesce(relname, 'none'), CASE WHEN relispartition THEN relname ELSE '' END, \
             CASE WHEN relispartition THEN relname ELSE relname::text END, relname::text, \
             upper(relname) FROM pg_class",
            "Name Name - - -",
        ),
        // It is told by its name.
        ("SELECT prorettype::regtype, proname FROM pg_proc", "- Name"),
        ("SELECT name FROM person", "-"),
    ] {
        assert_eq!(of_the_system(sql), expected, "{sql}");
    }
}

#[test]
fn a_parameter_is_of_the_column_it_is_held_against_in_a_query_in_from() {
    takes(
        "SELECT t.name FROM (SELECT name FROM person WHERE age = $1) t WHERE t.name <> $2",
        "1 int8, 2 text; name text",
    );
    takes(
        "SELECT t.a FROM (SELECT count(*) AS a FROM person WHERE name IN ($1, $2)) t",
        "1 text, 2 text; a int8",
    );
    takes(
        "SELECT name FROM person WHERE age = $1 UNION ALL SELECT name FROM person WHERE born = $2",
        "1 int8, 2 date; name text",
    );
}

#[test]
fn a_declaration_takes_and_gives_nothing() {
    takes("CREATE TABLE city (name TEXT)", "; ");
}

#[cfg(feature = "cypher")]
#[test]
fn a_parameter_that_something_is_held_against_each_of_is_a_list() {
    takes(
        "SELECT name FROM person WHERE name = ANY($1) AND age <> ALL ($2)",
        "1 text[], 2 int8[]; name text",
    );
    takes(
        "INSERT INTO person (tags) VALUES ($1) RETURNING tags",
        "1 text[]; tags text[]",
    );
    takes(
        "SELECT $1 = SOME ('{}'::int4[]) AS a, $2 AS b",
        "1 int4, 2 ?; a bool, b ?",
    );
}

#[test]
fn a_window_function_gives_what_it_is_of() {
    takes(
        "SELECT row_number() OVER w, ntile($1) OVER w, cume_dist() OVER w, \
         lag(name, 1, $2) OVER w, lead(1) OVER w, lead(1, 1, 5000000000) OVER w, \
         nth_value(1, 5000000000) OVER w, array_agg(name) OVER w \
         FROM person WINDOW w AS (ORDER BY name)",
        "1 int8, 2 text; row_number int8, ntile int4, cume_dist float8, \
         lag text, lead int4, lead int8, nth_value int4, array_agg text[]",
    );
    takes(
        "SELECT count(*) OVER (ROWS $1 PRECEDING) FROM person",
        "1 int8; count int8",
    );
}

#[test]
fn a_parameter_is_of_the_place_it_has_in_a_function() {
    for (sql, expected) in [
        ("SELECT left(name, $1) AS x FROM person", "1 int4; x text"),
        ("SELECT substr(name, $1) AS x FROM person", "1 int4; x text"),
        (
            "SELECT split_part(name, $1, $2) AS x FROM person",
            // One that may be a text is not told of.
            "1 ?, 2 int4; x text",
        ),
        ("SELECT sqrt($1) AS x", "1 float8; x float8"),
        (
            "SELECT greatest(age, $1) AS x FROM person",
            "1 int8; x int8",
        ),
        (
            "SELECT coalesce($1, age) AS x FROM person",
            "1 int8; x int8",
        ),
        ("SELECT nullif(born, $1) AS x FROM person", "1 date; x date"),
        (
            "SELECT array_append(tags, $1) AS x FROM person",
            "1 text; x text[]",
        ),
        (
            "SELECT CASE age WHEN $1 THEN born ELSE $2 END AS x FROM person",
            "1 int8, 2 date; x date",
        ),
        ("SELECT name FROM person WHERE $1", "1 bool; name text"),
        (
            "SELECT name FROM person WHERE $1 OR NOT $2",
            "1 bool, 2 bool; name text",
        ),
        (
            "SELECT ntile($1) OVER (ORDER BY age) AS x FROM person",
            "1 int8; x int4",
        ),
    ] {
        takes(sql, expected);
    }
}

#[test]
fn a_parameter_beside_a_time_is_what_is_reckoned_with_it() {
    for (sql, expected) in [
        ("SELECT born - $1 AS x FROM person", "1 date; x int4"),
        ("SELECT $1 - born AS x FROM person", "1 date; x int4"),
        ("SELECT now() - $1 AS x", "1 timestamptz; x interval"),
        ("SELECT now() + $1 AS x", "1 interval; x timestamptz"),
        ("SELECT '1 day'::interval * $1 AS x", "1 float8; x interval"),
        (
            "SELECT '1 day'::interval + $1 AS x",
            "1 interval; x interval",
        ),
    ] {
        takes(sql, expected);
    }
}

#[test]
fn a_type_that_the_client_says_decides_what_is_meant() {
    let int = || ValueType::Int32 {
        keyword: Keyword::new("INT32"),
    };
    let float = ValueType::Float64 {
        keyword: Keyword::new("FLOAT64"),
    };
    for (told, sql, expected) in [
        (int(), "SELECT born - $1 AS x FROM person", "1 int4; x date"),
        (int(), "SELECT $1 + born AS x FROM person", "1 int4; x date"),
        (
            ValueType::Date,
            "SELECT born - $1 AS x FROM person",
            "1 date; x int4",
        ),
        (
            ValueType::Duration,
            "SELECT born - $1 AS x FROM person",
            "1 interval; x timestamp",
        ),
        (
            ValueType::Duration,
            "SELECT now() - $1 AS x",
            "1 interval; x timestamptz",
        ),
        (
            float,
            "SELECT $1 AS x, $1 + age AS y FROM person",
            "1 float8; x float8, y float8",
        ),
    ] {
        takes_told(&Told(told), sql, expected);
    }
    // One that is not in the text is not told of.
    takes_told(&Told(int()), "SELECT 1 AS x", "; x int4");
}
/// A time of day is of one type however SQL spells it, so that any two of them compare.
#[test]
fn a_time_of_day_is_without_a_zone() {
    let spelt = ["time", "TIME WITHOUT TIME ZONE", "time(3)"];
    for target in spelt {
        let sql = format!("SELECT CAST('01:02' AS {target}) AS a WHERE now()::{target} > $1");
        let shape = Parsed::of(&sql).unwrap().shape(&Friends).unwrap();
        let types = shape.columns.iter().map(|column| &column.value_type);
        for ty in types.chain(shape.parameters.values()) {
            assert!(
                matches!(ty, Type::Scalar(ValueType::LocalTime { .. })),
                "{sql}: {ty:?}"
            );
        }
    }
}
