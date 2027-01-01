//! What SQL writes with signs or with words between is what it is by the name of a function.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{ExprKind, ResultStatement, ReturnBody, Statement};
use leaph_gql::type_check::NoSchema;
use leaph_sql::{Construct, Parsed, SqlError};

/// What `SELECT items` means in GQL.
fn gql(items: &str) -> String {
    let lowered = leaph_sql::to_gql(&format!("SELECT {items}"), &NoSchema);
    format!(
        "{:?}",
        lowered.unwrap_or_else(|error| panic!("{items}: {error}"))
    )
}

/// `written AS x` means what `called AS x` does.
fn same(written: &str, called: &str) {
    let [is, wanted] = [written, called].map(|one| gql(&format!("{one} AS x")));
    assert_eq!(is, wanted, "{written} is {called}");
}

/// The columns of `sql`, by the name and the type of each.
fn columns(sql: &str) -> String {
    let shape = Parsed::of(sql).unwrap().shape(&NoSchema).unwrap();
    let shown = shape.columns.iter().map(|column| {
        let one = format!("{:?}", column.value_type);
        let one = one.replace("Scalar(", "");
        let end = one.find([' ', ')']).unwrap_or(one.len());
        format!("{}: {}", column.name, &one[..end])
    });
    shown.collect::<Vec<_>>().join(", ")
}

/// `SELECT items` is refused for `construct`.
fn unsupported(items: &str, construct: Construct) {
    let error = leaph_sql::to_gql(&format!("SELECT {items}"), &NoSchema).unwrap_err();
    let is_it =
        matches!(error, SqlError::Unsupported { construct: found, .. } if found == construct);
    assert!(is_it, "{items}: {error}");
}

/// `SELECT items` cannot be read.
fn unread(items: &str) {
    let error = leaph_sql::to_gql(&format!("SELECT {items}"), &NoSchema).unwrap_err();
    assert!(matches!(error, SqlError::Syntax { .. }), "{items}: {error}");
}

#[test]
fn a_field_of_a_document_is_what_a_path_of_one_finds() {
    for (written, called) in [
        ("d.data['k']", "d.data #> ARRAY['k'::text]"),
        (
            "d.data['a']['0']['b']",
            "d.data #> ARRAY['a'::text] #> ARRAY['0'::text] #> ARRAY['b'::text]",
        ),
        (
            "d.data[d.data ->> 'at']",
            "d.data #> ARRAY[(d.data ->> 'at')::text]",
        ),
    ] {
        let of = "FROM (SELECT '{}'::jsonb AS data) AS d";
        let [is, wanted] = [written, called].map(|one| gql(&format!("{one} AS x {of}")));
        assert_eq!(is, wanted, "{written} is {called}");
    }
    for place in ["true", "1.5", "'{}'::jsonb"] {
        let items = format!("('{{}}'::jsonb)[{place}]");
        unsupported(&items, Construct::Expression);
    }
    unsupported("('{}'::jsonb)[1:2]", Construct::Function);
    // An array has places alone.
    let of_array = gql("(ARRAY[1, 2])[1]");
    assert!(of_array.contains("array_subscript"), "{of_array}");
}

#[test]
fn signs_are_functions() {
    for (written, called) in [
        ("5 & 3", "int8and(5, 3)"),
        ("5 | 3", "int8or(5, 3)"),
        ("5 # 3", "int8xor(5, 3)"),
        ("5#3", "int8xor(5, 3)"),
        ("1 << 4", "int8shl(1, 4)"),
        ("16 >> 2", "int8shr(16, 2)"),
        ("~ 5", "int8not(5)"),
        ("@ -5", "abs(-5)"),
        ("|/ 4", "sqrt(4)"),
        ("||/ 8", "cbrt(8)"),
        ("2 ^ 3", "power(2, 3)"),
        ("ARRAY[1] && ARRAY[2]", "arrayoverlap(ARRAY[1], ARRAY[2])"),
        ("ARRAY[1] @> ARRAY[2]", "arraycontains(ARRAY[1], ARRAY[2])"),
        ("ARRAY[1] <@ ARRAY[2]", "arraycontained(ARRAY[1], ARRAY[2])"),
        ("(ARRAY[1, 2])[1:2]", "array_slice((ARRAY[1, 2]), 1, 2)"),
        ("(ARRAY[1, 2])[:2]", "array_slice((ARRAY[1, 2]), 1, 2)"),
        (
            "(ARRAY[1, 2])[2:]",
            "array_slice((ARRAY[1, 2]), 2, 2147483647)",
        ),
        (
            "(ARRAY[1, 2])[:]",
            "array_slice((ARRAY[1, 2]), 1, 2147483647)",
        ),
    ] {
        same(written, called);
    }
}

#[test]
fn signs_bind_as_tight_as_in_postgresql() {
    for (written, called) in [
        ("2 ^ 3 ^ 2", "power(power(2, 3), 2)"),
        ("-2 ^ 2", "power(-2, 2)"),
        ("2 * 3 ^ 2", "2 * power(3, 2)"),
        ("3 ^ 2 * 2", "power(3, 2) * 2"),
        ("~ 1 + 2", "int8not(1 + 2)"),
        ("2 * ~ 1 + 3", "2 * int8not(1 + 3)"),
        ("@ 2 * 3 = 6", "abs(2 * 3) = 6"),
        ("1 << 2 + 1", "int8shl(1, 2 + 1)"),
        ("5 & 3 # 1", "int8xor(int8and(5, 3), 1)"),
        ("1 << 2 = 4", "int8shl(1, 2) = 4"),
        ("'a' || 'b' ^@ 'a'", "starts_with('a' || 'b', 'a')"),
    ] {
        same(written, called);
    }
}

#[test]
fn a_document_is_built_with_words() {
    let sparse = "jsonb_build_object_absent_on_null";
    for (written, called) in [
        (
            "json_object('a': 1, 'b' VALUE 2)",
            "jsonb_build_object('a', 1, 'b', 2)".to_owned(),
        ),
        ("json_object()", "jsonb_build_object()".to_owned()),
        (
            "json_object(RETURNING jsonb)",
            "jsonb_build_object()".to_owned(),
        ),
        (
            "json_object('a': 1 NULL ON NULL)",
            "jsonb_build_object('a', 1)".to_owned(),
        ),
        (
            "json_object('a': 1 ABSENT ON NULL)",
            format!("{sparse}('a', 1)"),
        ),
        (
            "json_object('a': 1 ABSENT ON NULL WITHOUT UNIQUE KEYS RETURNING json)",
            format!("{sparse}('a', 1)"),
        ),
        (
            "json_array(1, 2 NULL ON NULL)",
            "jsonb_build_array(1, 2)".to_owned(),
        ),
        ("json_array(1 ABSENT ON NULL)", "json_array(1)".to_owned()),
        ("json_array(RETURNING json)", "json_array()".to_owned()),
        ("'1' IS JSON", "is_json('1')".to_owned()),
        ("'1' IS JSON VALUE", "is_json('1')".to_owned()),
        ("'1' IS NOT JSON", "NOT is_json('1')".to_owned()),
        ("'1' IS JSON SCALAR", "is_json('1', 'scalar')".to_owned()),
        ("'1' IS JSON ARRAY", "is_json('1', 'array')".to_owned()),
        (
            "'1' IS JSON OBJECT WITHOUT UNIQUE",
            "is_json('1', 'object')".to_owned(),
        ),
    ] {
        same(written, &called);
    }
    for wrong in [
        "json_object('a': 1, 'b')",
        "json_object('a': 1 NULL ON)",
        "json_object('a': 1 RETURNING text)",
        "json_object('a': 1 WITH UNIQUE)",
        "json_array(1, )",
        "'1' IS JSON WITH UNIQUE",
    ] {
        let read = Parsed::of(&format!("SELECT {wrong}"));
        assert!(
            matches!(read, Err(SqlError::Syntax { .. })),
            "{wrong}: {read:?}"
        );
    }
}

#[test]
fn words_between_are_functions() {
    for (written, called) in [
        ("'a' SIMILAR TO 'b'", "similar_to('a', 'b')"),
        ("'a' SIMILAR TO 'b' ESCAPE '!'", "similar_to('a', 'b', '!')"),
        ("'a' NOT SIMILAR TO 'b'", "NOT similar_to('a', 'b')"),
        (
            "NOT 'a' SIMILAR TO 'b' AND true",
            "NOT similar_to('a', 'b') AND true",
        ),
        (
            "(now(), now()) OVERLAPS (now(), now())",
            "overlaps(now(), now(), now(), now())",
        ),
        (
            "(DATE '2026-01-01', '2026-01-02') OVERLAPS ('2026-01-01', INTERVAL '1 day')",
            "overlaps(DATE '2026-01-01', '2026-01-02'::date, '2026-01-01'::date, \
             INTERVAL '1 day')",
        ),
        (
            "make_interval(days => 1 + 1)",
            "make_interval(0, 0, 0, 1 + 1, 0, 0, 0)",
        ),
        (
            "make_interval(secs => 1.5, years => 2)",
            "make_interval(2, 0, 0, 0, 0, 0, 1.5)",
        ),
        (
            "make_interval(1, 2, days => 3)",
            "make_interval(1, 2, 0, 3, 0, 0, 0)",
        ),
        (
            "jsonb_path_exists('{}', '$.a', silent => true)",
            "jsonb_path_exists('{}', '$.a', '{}', true)",
        ),
        (
            "jsonb_path_query_first('{}', path => '$x', vars => '{\"x\": 1}')",
            "jsonb_path_query_first('{}', '$x', '{\"x\": 1}', false)",
        ),
        (
            "jsonb_set('{}', '{a}', replacement => '1')",
            "jsonb_set('{}', '{a}', '1', true)",
        ),
        (
            "jsonb_insert('[]', '{0}', '1', insert_after => true)",
            "jsonb_insert('[]', '{0}', '1', true)",
        ),
        ("2 BETWEEN ASYMMETRIC 1 AND 3", "2 BETWEEN 1 AND 3"),
        (
            "2 BETWEEN SYMMETRIC 3 AND 1",
            "2 >= 3 AND 2 <= 1 OR 2 >= 1 AND 2 <= 3",
        ),
    ] {
        same(written, called);
    }
    unread("make_interval(weeks => 1, eras => 2)");
    unread("make_interval(weeks => 1, weeks => 2)");
    unread("make_interval(1, years => 2)");
    unread("jsonb_set('{}', '{a}', create_if_missing => false)");
    // None of ours has names for what it takes but those.
    let error = leaph_sql::to_gql("SELECT upper(string => 'a')", &NoSchema).unwrap_err();
    assert!(matches!(error, SqlError::Misapplied { .. }), "{error}");
    unsupported("(1, 2) OVERLAPS 3", Construct::Expression);
}

#[test]
fn what_would_be_written_twice_is_not_within_itself() {
    for items in [
        "true BETWEEN SYMMETRIC false AND (2 BETWEEN 1 AND 3)",
        "true BETWEEN SYMMETRIC (2 BETWEEN 1 AND 3) AND false",
        "true BETWEEN SYMMETRIC ((1, 2) < (3, 4)) AND false",
    ] {
        unsupported(items, Construct::Expression);
    }
    let _once = gql("true BETWEEN (2 BETWEEN SYMMETRIC 1 AND 3) AND true");
}

#[test]
fn a_slice_is_of_the_whole_array() {
    unsupported("(ARRAY[1, 2])[1:2][1]", Construct::Expression);
    unread("(ARRAY[1, 2])[1:2");
}

#[test]
fn dollars_quote() {
    for (written, plain) in [
        ("$$it's$$", "'it''s'"),
        ("$$$$", "''"),
        ("$a$x$$y$b$z$a$", "'x$$y$b$z'"),
        ("$a_1$x$a_1$", "'x'"),
    ] {
        same(written, plain);
    }
    unread("$$x");
    unread("$a$x$b$");
    assert_eq!(gql("$1 AS x"), gql("$1  AS x"));
    assert!(gql("$1 AS x").contains("Parameter"));
}

#[test]
fn a_date_moves_by_days() {
    for (written, called) in [
        (
            "DATE '2026-01-05' - DATE '2026-01-01'",
            "date_mi(DATE '2026-01-05', DATE '2026-01-01')",
        ),
        (
            "DATE '2026-01-05' - '2026-01-01'",
            "date_mi(DATE '2026-01-05', '2026-01-01'::date)",
        ),
        (
            "'2026-01-05' - DATE '2026-01-01'",
            "date_mi('2026-01-05'::date, DATE '2026-01-01')",
        ),
    ] {
        same(written, called);
    }
    let types = "SELECT DATE '2026-01-05' - DATE '2026-01-01' AS a, \
                 DATE '2026-01-05' + 1 AS b, 1 + 1 + DATE '2026-01-05' AS c, \
                 DATE '2026-01-05' - (2 - 1) AS d, \
                 DATE '2026-01-05' + INTERVAL '1 day' AS e, \
                 DATE '2026-01-05' + 1 - DATE '2026-01-01' + 1 AS f, \
                 INTERVAL '1 day' + DATE '2026-01-05' AS g";
    assert_eq!(
        columns(types),
        "a: Int32, b: Date, c: Date, d: Date, e: Timestamp, f: Int32, g: Timestamp"
    );
    // Of many, each is looked at once.
    let many = format!("DATE '2026-01-05'{}", " + 1 - 1".repeat(50));
    assert_eq!(columns(&format!("SELECT {many} AS a")), "a: Date");
    let many = format!("1{}", " + DATE '2026-01-05' - DATE '2026-01-05'".repeat(40));
    assert_eq!(columns(&format!("SELECT {many} AS a")), "a: Int32");
}

/// A chain is followed without going deeper, so half of the usual stack holds the longest.
#[test]
fn a_long_chain_takes_no_more_of_the_stack() {
    let lowered = std::thread::Builder::new().stack_size(1 << 20).spawn(|| {
        let sum = format!("1{}", " + 1 - 1".repeat(55));
        assert_eq!(columns(&format!("SELECT {sum} AS a")), "a: Int32");
        let all = format!("true{}", " AND true OR 1 = 2".repeat(55));
        assert_eq!(columns(&format!("SELECT {all} AS a")), "a: Bool");
    });
    lowered.unwrap().join().unwrap();
}

#[test]
fn what_is_there_of_an_operator_has_no_name() {
    assert_eq!(
        columns("SELECT 5 # 3, ~ 5, 1::bigint << 2, 1::smallint >> 2, 5 & 3::bigint"),
        "?column?: Int32, ?column?: Int32, ?column?: Int64, ?column?: Int16, ?column?: Int64"
    );
    assert_eq!(
        columns("SELECT int8xor(5, 3), gcd(4, 6), 'a' SIMILAR TO 'a', (ARRAY[1, 2])[1:1]"),
        "int8xor: Int32, gcd: Int32, ?column?: Bool, array: TypedList(Int32"
    );
    assert_eq!(
        columns("SELECT tags[1:1] FROM (SELECT ARRAY['a'] AS tags) t"),
        "tags: TypedList(String"
    );
}

#[test]
fn steps_are_of_what_they_begin_with() {
    let types = "SELECT a, b, c, d + 1 AS d FROM \
                 generate_series(DATE '2026-01-01', '2026-01-03', '1 day') a, \
                 generate_series(TIMESTAMP '2026-01-01', '2026-01-03', '1 day') b, \
                 generate_series(1, 3) c, \
                 generate_series(1, 3::bigint, 2) d";
    assert_eq!(
        columns(types),
        "a: ZonedDateTime, b: Timestamp, c: Int32, d: Int64"
    );
    let from = |ends: &str| gql(&format!("x FROM generate_series({ends}) x"));
    let steps = from("DATE '2026-01-01', '2026-01-03', '1 day'");
    assert!(
        steps.contains("Literal(Duration(0, 86400000000000))"),
        "{steps}"
    );
    assert_eq!(steps.matches("target: Date").count(), 2, "{steps}");
    assert_eq!(
        columns("SELECT m, m[1] AS one FROM regexp_matches('ab', '(a)(b)') AS m"),
        "m: TypedList(String, one: String"
    );
    let error = leaph_sql::to_gql("SELECT generate_series(1)", &NoSchema).unwrap_err();
    let said = "function generate_series(integer) does not exist";
    assert_eq!(error.to_string(), said);
}

#[test]
fn integers_are_made_to_fit_their_type() {
    /// What the one that `item` makes is cast as, if it is.
    fn cast(item: &str) -> Option<String> {
        let sql = format!("SELECT {item}");
        let Statement::Query(query) = leaph_sql::to_gql(&sql, &NoSchema).unwrap() else {
            panic!("{item}: no query")
        };
        let Some(ResultStatement::Return(result)) = query.left.result else {
            panic!("{item}: no result")
        };
        let ReturnBody::Items { items, .. } = result.body else {
            panic!("{item}: no items")
        };
        let [item] = items.as_slice() else {
            panic!("{item}: not one")
        };
        let ExprKind::Cast { target, .. } = &item.expr.kind else {
            return None;
        };
        let target = format!("{target:?}");
        target.split_once(' ').map(|(name, _)| name.to_owned())
    }
    for (item, wanted) in [
        ("1 + 1", "Int32"),
        ("2147483648 - 1", "Int64"),
        ("1::smallint * 1::smallint", "Int16"),
        ("1::smallint * 1::bigint", "Int64"),
        ("-(1::smallint)", "Int16"),
        ("-(-2147483648)", "Int64"),
        ("1::int / (-1)", "Int32"),
        ("1::int / 1::bigint", "Int64"),
        ("abs(1::int)", "Int32"),
        ("gcd(4, 6::bigint)", "Int64"),
        ("lcm(4, 6)", "Int32"),
    ] {
        assert_eq!(cast(item).as_deref(), Some(wanted), "{item}");
    }
    // These have room for it, or are of no integers.
    for item in [
        "-1",
        "+(1::int)",
        "1::int / 2",
        "1::int % 2",
        "1 + 1.5",
        "-(1.5::numeric)",
        "1::int / 2.0",
        "1::float8 * 2",
        "date '2020-01-02' - date '2020-01-01'",
        "date '2020-01-02' + 1",
        "interval '1 day' * 2",
        "abs(1.5)",
    ] {
        assert_eq!(cast(item), None, "{item}");
    }
    // It is cast once, whoever asks for it.
    same("(1 + 1)::int", "1 + 1");
}

#[test]
fn the_sum_of_the_longest_integers_is_a_decimal() {
    for (item, wanted) in [
        ("sum(1::int)", "x: Int64"),
        ("sum(1::bigint)", "x: Decimal"),
        ("sum(1::bigint) / 2", "x: Decimal"),
        ("sum(1::bigint) OVER ()", "x: Decimal"),
        ("sum(1::float8)", "x: Float64"),
    ] {
        assert_eq!(columns(&format!("SELECT {item} AS x")), wanted, "{item}");
    }
    let sum = gql("sum(1::bigint) OVER ()");
    assert!(sum.contains("kind: Cast"), "{sum}");
}

#[test]
fn a_time_of_day_is_one_with_a_zone_beside_one() {
    let (time, zoned) = ("time '01:00'", "timetz '02:00+09'");
    for (written, called) in [
        (
            format!("{time} < {zoned}"),
            format!("{time}::timetz < {zoned}"),
        ),
        (
            format!("{zoned} = {time}"),
            format!("{zoned} = {time}::timetz"),
        ),
        (
            format!("coalesce({time}, {zoned})"),
            format!("coalesce({time}::timetz, {zoned})"),
        ),
    ] {
        same(&written, &called);
    }
    assert_eq!(columns(&format!("SELECT -{time} AS x")), "x: Duration");
}

#[test]
fn a_date_is_so_many_days_later() {
    let day = "date '2026-01-02'";
    same(&format!("3 + {day}"), &format!("{day} + 3"));
    let later = gql(&format!("{day} - 3"));
    assert!(later.contains("date_pli"), "{later}");
    assert!(later.contains("op: Neg"), "{later}");
}

#[test]
fn a_number_is_drawn_from_a_less_one_to_a_greater() {
    let crossed = leaph_sql::to_gql("SELECT random(3, 1)", &NoSchema).unwrap_err();
    assert!(matches!(crossed, SqlError::CrossedBounds), "{crossed}");
    let said = "lower bound must be less than or equal to upper bound";
    assert_eq!(crossed.to_string(), said);
    assert!(leaph_sql::to_gql("SELECT random(3, 3)", &NoSchema).is_ok());
}

#[test]
fn quoted_literals_are_of_what_a_function_takes() {
    for (written, called) in [
        ("encode('abc', 'hex')", "encode('abc'::bytea, 'hex')"),
        ("sha256('a')", "sha256('a'::bytea)"),
        ("ARRAY[1] && '{2}'", "ARRAY[1] && '{2}'::int[]"),
        ("'{2}' <@ ARRAY[1]", "'{2}'::int[] <@ ARRAY[1]"),
        ("gcd('4', 6::bigint)", "gcd('4'::bigint, 6::bigint)"),
        ("log(100)", "log10(100)"),
        ("bit_length('a')", "(octet_length('a') * 8)::int"),
        ("clock_timestamp()", "now()"),
        ("statement_timestamp()", "now()"),
        ("any_value(1)", "min(1)"),
        ("array_to_json(ARRAY[1])", "to_jsonb(ARRAY[1])"),
    ] {
        same(written, called);
    }
    for (items, count) in [
        ("json_object('{a,1}')", 1),
        ("jsonb_object('{a}', '{1}')", 2),
        ("jsonb_insert('{}', '{a}', '{1}')", 1),
    ] {
        let read = gql(items);
        assert_eq!(read.matches("Literal(List(").count(), count, "{read}");
    }
    for (items, days) in [
        ("justify_days('35 days')", 35),
        ("justify_hours('35 days')", 35),
        ("justify_interval('35 days')", 35),
        ("date_bin('2 days', '2026-01-01', '2026-01-01') AS x", 2),
    ] {
        let nanos = 86_400_000_000_000_i64 * days;
        let read = gql(items);
        assert!(read.contains(&format!("Duration(0, {nanos})")), "{read}");
        let times = read.matches("target: ZonedDateTime").count();
        assert_eq!(times, if days == 2 { 2 } else { 0 }, "{read}");
    }
}

#[test]
fn a_type_is_named_as_postgresql_does() {
    let named = |value: &str, name: &str| {
        let written = format!("pg_typeof({value})");
        same(
            &written,
            &format!("CASE WHEN {value} IS NULL THEN '{name}' ELSE '{name}' END"),
        );
    };
    for (value, name) in [
        ("1", "integer"),
        ("3000000000", "bigint"),
        ("1::smallint", "smallint"),
        ("1.5", "numeric"),
        ("1::real", "real"),
        ("1::float8", "double precision"),
        ("true", "boolean"),
        ("'a'", "unknown"),
        ("NULL", "unknown"),
        ("'a'::text", "text"),
        ("'a'::varchar(3)", "character varying"),
        ("'a'::character varying(3)", "character varying"),
        ("'{a}'::character varying (3)[]", "character varying[]"),
        ("'a'::char(3)", "character"),
        ("'a'::bytea", "bytea"),
        ("'{}'::json", "jsonb"),
        ("gen_random_uuid()::uuid", "uuid"),
        ("'::1'::inet", "inet"),
        ("'::1'::cidr", "cidr"),
        ("1::oid", "oid"),
        ("current_date", "date"),
        ("localtime", "time without time zone"),
        ("current_time", "time with time zone"),
        ("localtimestamp", "timestamp without time zone"),
        ("now()", "timestamp with time zone"),
        ("INTERVAL '1 day'", "interval"),
        ("'{1}'::int[]", "integer[]"),
        ("'{{1}}'::int[][]", "integer[]"),
        ("extract(year FROM current_date)", "numeric"),
        ("date_part('year', current_date)", "double precision"),
        ("1::float8 / 2", "double precision"),
        ("sqrt(2)", "double precision"),
        ("text_score('a'::text, 'a')", "double precision"),
        ("text_snippet('a', 'a', 9)", "jsonb"),
        ("text_highlights('a', 'a')", "jsonb"),
        ("atan2(1, 2)", "double precision"),
        ("ceil(1::float8)", "double precision"),
        ("ceil(1.5)", "numeric"),
        ("corr(1, 2)", "double precision"),
        ("regr_count(1, 2)", "bigint"),
        ("any_value(1)", "integer"),
        (
            "date '2020-01-01' + time '10:00'",
            "timestamp without time zone",
        ),
        (
            "time '10:00' + timestamp '2020-01-01'",
            "timestamp without time zone",
        ),
        ("now() - time '10:00'", "timestamp with time zone"),
        ("time '10:00' + interval '1 hour'", "time without time zone"),
        ("time '10:00' - time '08:00'", "interval"),
        ("time '10:00'", "time without time zone"),
        ("timetz '10:00+02'", "time with time zone"),
        ("upper('a'::text)", "text"),
        ("substr('a'::text, 1)", "text"),
        ("substr('a'::bytea, 1)", "bytea"),
        ("bit_length('a'::text)", "integer"),
    ] {
        named(value, name);
    }
    for unknown in [
        "pg_typeof()",
        "pg_typeof(1, 2)",
        "pg_typeof(*)",
        "pg_typeof(sqrt(1.5))",
        "pg_typeof(ceil(2))",
    ] {
        let refused = leaph_sql::to_gql(&format!("SELECT {unknown}"), &NoSchema);
        let is_refused = matches!(
            refused,
            Err(SqlError::Unsupported {
                construct: Construct::Function,
                ..
            })
        );
        assert!(is_refused, "{unknown}: {refused:?}");
    }
}

#[test]
fn a_time_is_so_long_after_midnight_beside_a_day() {
    for (written, is_after) in [
        ("date '2020-01-01' + make_time(1, 2, 3)", true),
        ("make_time(1, 2, 3) + now()", true),
        ("now() - make_time(1, 2, 3)", true),
        ("make_time(1, 2, 3) - now()", false),
        ("make_time(1, 2, 3) + interval '1 day'", false),
        ("make_time(1, 2, 3) - make_time(1, 2, 3)", false),
        ("interval '1 day' - make_time(1, 2, 3)", true),
        ("interval '1 day' + make_time(1, 2, 3)", false),
        ("make_time(1, 2, 3) * 2", true),
        ("0.5 * make_time(1, 2, 3)", true),
        ("make_time(1, 2, 3) / 2.5", true),
        ("make_time(1, 2, 3) = interval '1 hour'", true),
        ("interval '1 hour' > make_time(1, 2, 3)", true),
        ("make_time(1, 2, 3) = '1:02'", false),
        ("make_time(1, 2, 3)::interval", true),
        ("interval '1 hour'::time", true),
        ("interval '1 hour'::interval", false),
        ("make_time(1, 2, 3)::time", false),
    ] {
        let has_midnight = gql(written).contains("LocalTime(0)");
        assert_eq!(has_midnight, is_after, "{written}");
    }
    assert_eq!(
        columns(
            "SELECT time '1:02' * 2 AS a, interval '1 day' - time '1:02' AS b, \
             date_trunc('hour', time '1:02') AS c, time '1:02'::interval AS d, \
             interval '1 day' + time '1:02' AS e, interval '1 day'::time AS f"
        ),
        "a: Duration, b: Duration, c: Duration, d: Duration, e: LocalTime, f: LocalTime"
    );
}

#[test]
fn a_time_is_of_as_many_digits_as_it_is_asked_with() {
    for (written, called) in [
        (
            "CURRENT_TIMESTAMP(3)",
            "CAST(CURRENT_TIMESTAMP AS timestamptz(3))",
        ),
        (
            "CURRENT_TIME(0)",
            "CAST(CURRENT_TIME AS time(0) with time zone)",
        ),
        ("LOCALTIME(2)", "CAST(LOCALTIME AS time(2))"),
        ("LOCALTIMESTAMP(6)", "CAST(LOCALTIMESTAMP AS timestamp(6))"),
        ("LOCALTIMESTAMP(9)", "CAST(LOCALTIMESTAMP AS timestamp(6))"),
        ("timestamp(3) '2026-01-02'", "'2026-01-02'::timestamp(3)"),
        (
            "timestamp(3) with time zone '2026-01-02'",
            "'2026-01-02'::timestamptz(3)",
        ),
        ("time(0) '10:20'", "'10:20'::time(0) without time zone"),
        (
            "now()::timestamp(7)",
            "now()::timestamp(6) without time zone",
        ),
    ] {
        same(written, called);
    }
    for wrong in [
        "now()::timestamp(-1)",
        "now()::date(3)",
        "CURRENT_TIMESTAMP()",
        "CURRENT_DATE(3)",
    ] {
        assert!(
            leaph_sql::to_gql(&format!("SELECT {wrong}"), &NoSchema).is_err(),
            "{wrong}"
        );
    }
    let shown = columns("SELECT CURRENT_TIMESTAMP(3), now()::time(1) AS at");
    assert_eq!(shown, "current_timestamp: ZonedDateTime, at: LocalTime");
}

#[test]
fn what_a_time_is_compared_with_or_moved_by_has_as_many_digits_as_it_has() {
    let at = "now()::timestamp(3)";
    let spelt = "'2026-01-02 03:04:05.6785'";
    same(
        &format!("{at} > {spelt}"),
        &format!("{at} > {spelt}::timestamp without time zone"),
    );
    let digits = |sql: &str| {
        let shape = Parsed::of(sql).unwrap().shape(&NoSchema).unwrap();
        let shown = format!("{:?}", shape.columns[0].value_type);
        shown.contains("Some(3)")
    };
    assert!(digits(&format!("SELECT {at}")));
    assert!(digits(&format!("SELECT coalesce({at}, {at})")));
    for other in [
        format!("{at} + interval '1 us'"),
        format!("interval '1 us' + {at}"),
        format!("{at} - interval '1 us'"),
        format!("coalesce({at}, now()::timestamp(6))"),
        format!("{at} AT TIME ZONE 'UTC'"),
        format!("date_trunc('day', {at})"),
        format!("max({at})"),
    ] {
        assert!(!digits(&format!("SELECT {other}")), "{other}");
    }
}

#[test]
fn an_address_has_operators_of_its_own() {
    let (ip, net) = ("'10.1.2.3'::inet", "'10.1'::cidr");
    for (written, called) in [
        (
            format!("{ip} << {net}"),
            format!("network_sub({ip}, {net})"),
        ),
        (
            format!("{ip} << '10.1/16'"),
            format!("network_sub({ip}, '10.1/16'::inet)"),
        ),
        (
            format!("'10.1.2.3' << {net}"),
            format!("network_sub('10.1.2.3'::inet, {net})"),
        ),
        (
            format!("{ip} <<= {net}"),
            format!("network_subeq({ip}, {net})"),
        ),
        (
            format!("{net} >> {ip}"),
            format!("network_sup({net}, {ip})"),
        ),
        (
            format!("{net} >>= '10.1/16'"),
            format!("network_supeq({net}, '10.1/16'::inet)"),
        ),
        (
            format!("{net} && {net}"),
            format!("network_overlap({net}, {net})"),
        ),
        (
            format!("{ip} & '0.0.0.255'"),
            format!("inetand({ip}, '0.0.0.255'::inet)"),
        ),
        (format!("{ip} | {ip}"), format!("inetor({ip}, {ip})")),
        (format!("~ {ip}"), format!("inetnot({ip})")),
        (format!("{ip} + 5"), format!("inetpl({ip}, 5)")),
        (format!("5 + {ip}"), format!("inetpl({ip}, 5)")),
        (format!("{ip} - 5"), format!("inetmi_int8({ip}, 5)")),
        (format!("{ip} - {net}"), format!("inetmi({ip}, {net})")),
        (
            format!("{ip} - '10.0.0.0'"),
            format!("inetmi({ip}, '10.0.0.0'::inet)"),
        ),
        (
            format!("set_masklen({net}, 8)"),
            format!("cidr_set_masklen({net}, 8)"),
        ),
        (
            format!("set_masklen({ip}, 8)"),
            format!("inet_set_masklen({ip}, 8)"),
        ),
    ] {
        same(&written, &called);
    }
    let shape = columns(&format!(
        "SELECT {ip} + 5 AS a, {ip} - {net} AS b, {ip} << {net} AS c, network({ip}) AS d, \
         host({ip}) AS e, masklen({ip}) AS f, set_masklen({net}, 8) AS g, ~ {net} AS h, \
         inet '::1' AS i, 1 << 2 AS j, max({ip}) AS k, {ip} & {net} AS l"
    ));
    let types = "a: Inet, b: Int64, c: Bool, d: Cidr, e: String, f: Int32, g: Cidr, h: Inet, \
                 i: Inet, j: Int32, k: Inet, l: Inet";
    assert_eq!(shape, types);
}

#[test]
fn vectors_have_the_operators_of_pgvector() {
    let (one, other) = ("'[1,2]'::vector", "'[3,4]'::vector(2)");
    for (operator, called) in [
        ("<->", "l2_distance"),
        ("<=>", "cosine_distance"),
        ("<#>", "vector_negative_inner_product"),
        ("<+>", "l1_distance"),
        ("+", "vector_add"),
        ("-", "vector_sub"),
        ("*", "vector_mul"),
        ("||", "vector_concat"),
    ] {
        same(
            &format!("{one} {operator} {other}"),
            &format!("{called}({one}, {other})"),
        );
        // A quoted literal is a vector beside one, whichever is first.
        same(
            &format!("{one} {operator} '[3,4]'"),
            &format!("{called}({one}, '[3,4]'::vector)"),
        );
        same(
            &format!("'[3,4]' {operator} {one}"),
            &format!("{called}('[3,4]'::vector, {one})"),
        );
    }
    same("vector '[1,2]'", one);
    let shape = columns(&format!(
        "SELECT {one} <-> {other} AS a, {one} + {other} AS b, avg({one}) AS c, sum({one}) AS d, \
         vector_dims({one}) AS e, l2_normalize({one}) AS f, subvector({one}, 1, 1) AS g, \
         {one} || {one} AS h, ARRAY[1,2]::vector(2) AS i, count({one}) AS j, {one}::text AS k"
    ));
    let types = "a: Float64, b: Vector, c: Vector, d: Vector, e: Int32, f: Vector, g: Vector, \
                 h: Vector, i: Vector, j: Int64, k: String";
    assert_eq!(shape, types);
}

/// What is written, and the call that it is, of `VECTOR`, `QUERY` and the language of the session,
/// `OWN`.
const SEARCHED: &[(&str, &str)] = &[
    // Whichever is first.
    ("VECTOR @@ QUERY", "ts_match_vq(VECTOR, QUERY)"),
    ("QUERY @@ VECTOR", "ts_match_vq(VECTOR, QUERY)"),
    ("QUERY @@@ VECTOR", "ts_match_vq(VECTOR, QUERY)"),
    ("VECTOR @@ 'c'", "ts_match_vq(VECTOR, 'c'::tsquery)"),
    ("'c' @@ VECTOR", "ts_match_vq(VECTOR, 'c'::tsquery)"),
    // A text is read first.
    (
        "'cats' @@ QUERY",
        "ts_match_vq(to_tsvector(OWN, 'cats'), QUERY)",
    ),
    (
        "'cats' @@ 'cat'",
        "ts_match_vq(to_tsvector(OWN, 'cats'), plainto_tsquery(OWN, 'cat'))",
    ),
    (
        "'cats'::text @@ 'cat'::text",
        "ts_match_vq(to_tsvector(OWN, 'cats'::text), \
                 plainto_tsquery(OWN, 'cat'::text))",
    ),
    (
        "'{\"a\": 1}'::jsonb @@ '$.a == 1'",
        "jsonb_path_match_opr('{\"a\": 1}'::jsonb, '$.a == 1')",
    ),
    ("VECTOR || VECTOR", "tsvector_concat(VECTOR, VECTOR)"),
    (
        "VECTOR || 'c:2'",
        "tsvector_concat(VECTOR, 'c:2'::tsvector)",
    ),
    (
        "'c:2' || VECTOR",
        "tsvector_concat('c:2'::tsvector, VECTOR)",
    ),
    ("QUERY || 'c'", "tsquery_or(QUERY, 'c'::tsquery)"),
    ("QUERY && 'c'", "tsquery_and(QUERY, 'c'::tsquery)"),
    ("!! QUERY", "tsquery_not(QUERY)"),
    ("QUERY <-> 'c'", "tsquery_phrase(QUERY, 'c'::tsquery)"),
    ("QUERY @> 'c'", "tsq_mcontains(QUERY, 'c'::tsquery)"),
    ("'c' <@ QUERY", "tsq_mcontained('c'::tsquery, QUERY)"),
    ("length(VECTOR)", "tsvector_length(VECTOR)"),
    ("length('a')", "char_length('a')"),
    // What is left out, and what tells whether it is.
    ("to_tsvector('cats')", "to_tsvector(OWN, 'cats')"),
    (
        "websearch_to_tsquery('a')",
        "websearch_to_tsquery(OWN, 'a')",
    ),
    (
        "jsonb_to_tsvector('{}', '\"all\"')",
        "jsonb_to_tsvector(OWN, '{}'::jsonb, '\"all\"'::jsonb)",
    ),
    (
        "ts_headline('cats', QUERY)",
        "ts_headline(OWN, 'cats', QUERY)",
    ),
    (
        "ts_headline('cats', QUERY, 'MaxWords=5')",
        "ts_headline(OWN, 'cats', QUERY, 'MaxWords=5')",
    ),
    (
        "ts_headline('simple', 'cats', 'cat')",
        "ts_headline('simple', 'cats', 'cat'::tsquery)",
    ),
    (
        "ts_headline('{}'::jsonb, QUERY)",
        "ts_headline_jsonb(OWN, '{}'::jsonb, QUERY)",
    ),
    (
        "ts_rank('{1,1,1,1}', VECTOR, QUERY)",
        "ts_rank('{1,1,1,1}'::float4[], VECTOR, QUERY)",
    ),
    (
        "ts_rank(ARRAY[1, 1, 1, 1], 'a', QUERY, 2)",
        "ts_rank(ARRAY[1, 1, 1, 1]::float4[], 'a'::tsvector, QUERY, 2)",
    ),
    (
        "ts_rank_cd(VECTOR, 'a', 2)",
        "ts_rank_cd(VECTOR, 'a'::tsquery, 2)",
    ),
    ("'english'::regconfig", "'english'::text"),
];

#[test]
fn a_text_is_searched_by_operators_and_by_the_language_of_the_session() {
    let (vector, query) = ("'a:1 b'::tsvector", "'a & b'::tsquery");
    let own = "get_current_ts_config()";
    let of = |text: &str| {
        let text = text.replace("VECTOR", vector).replace("QUERY", query);
        text.replace("OWN", own)
    };
    for (written, called) in SEARCHED {
        same(&of(written), &of(called));
    }
    let shape = columns(&format!(
        "SELECT to_tsvector('a') AS a, to_tsquery('a') AS b, {vector} @@ 'a' AS c, \
         {vector} || 'a' AS d, {vector} || 'a'::text AS e, 'a' && {query} AS f, \
         ts_rank({vector}, 'a') AS g, ts_headline('a', {query}) AS h, \
         tsvector_to_array({vector}) AS i, length({vector}) AS j, tsquery 'a' AS k, \
         ts_headline('{{}}'::json, {query}) AS l, get_current_ts_config() AS m"
    ));
    let types = "a: TsVector, b: TsQuery, c: Bool, d: TsVector, e: String, f: TsQuery, \
                 g: Float32, h: String, i: TypedList(String, j: Int32, k: TsQuery, l: Json, m: String";
    assert_eq!(shape, types);
    for refused in [
        "to_tsvector('english', 'a', 'b')",
        "ts_headline('a')",
        "ts_lexize('simple')",
        "strip()",
    ] {
        let sql = format!("SELECT {refused}");
        assert!(leaph_sql::to_gql(&sql, &NoSchema).is_err(), "{refused}");
    }
}
