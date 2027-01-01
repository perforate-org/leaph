//! What is said of values of types that do not go together, and where: every statement here is
//! refused, or not, as PostgreSQL 18 has it, in its words.

#![cfg_attr(
    feature = "cypher",
    expect(
        clippy::unwrap_used,
        clippy::panic,
        reason = "the helpers fail the test that calls them by panicking"
    )
)]
#![cfg(feature = "cypher")]

use leaph_gql::ast::ValueType;
use leaph_gql::parser::parse_value_type;
use leaph_gql::type_check::PropertySchema;

/// The columns of `w`.
const COLUMNS: &[(&str, &str)] = &[
    ("a", "INT32"),
    ("d", "DATE"),
    ("t", "STRING"),
    ("j", "JSON"),
    ("f", "FLOAT64"),
    ("v", "VARCHAR(5)"),
    ("b", "BOOL"),
    ("s", "INT16"),
    ("r", "FLOAT32"),
    ("n", "DECIMAL(10,2)"),
    ("u", "UUID"),
    ("ia", "LIST<INT32>"),
    ("ta", "LIST<STRING>"),
    ("i", "DURATION"),
    ("ts", "TIMESTAMP"),
    ("tz", "ZONED DATETIME"),
    ("ti", "LOCAL TIME"),
    ("by", "BYTES"),
    ("e", "UINT32"),
];

/// The table `w`.
struct Wide;

impl PropertySchema for Wide {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["w"] {
            return Vec::new();
        }
        let columns = COLUMNS.iter().map(|(name, declared)| {
            let declared = parse_value_type(declared).unwrap();
            ((*name).to_owned(), declared, false)
        });
        // GQL has no name for an address.
        let address = ("ip".to_owned(), ValueType::Inet, false);
        columns.chain([address]).collect()
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["w".to_owned()]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// Operators that there are none of for these operands.
const OPERATORS: &[(&str, &str)] = &[
    (
        "select now() ^> interval '1 day'",
        "operator does not exist: timestamp with time zone > interval",
    ),
    (
        "select interval '1 day' ^- date '2020-01-01' = '1'",
        "operator does not exist: interval - date",
    ),
    (
        "select timetz '01:02+0' ^= interval '1 hour'",
        "operator does not exist: time with time zone = interval",
    ),
    (
        "select time '01:02' ^> timestamp '2020-01-01'",
        "operator does not exist: time without time zone > timestamp without time zone",
    ),
    (
        "select interval '1 day' ^- now() > now()",
        "operator does not exist: interval - timestamp with time zone",
    ),
    (
        "select 'a'::text ^= 'a'::tsvector",
        "operator does not exist: text = tsvector",
    ),
    (
        "select uuid '11111111-1111-1111-1111-111111111111' ^= 'a'::text",
        "operator does not exist: uuid = text",
    ),
    (
        "select '{}'::jsonb ^= 1",
        "operator does not exist: jsonb = integer",
    ),
    (
        "select '{}'::jsonb ^= 'a'::text",
        "operator does not exist: jsonb = text",
    ),
    (
        "select array[1] ^= array['a'::text]",
        "operator does not exist: integer[] = text[]",
    ),
    (
        "select 1 ^|| 2",
        "operator does not exist: integer || integer",
    ),
    (
        "select array[1] ^|| 'a'::text",
        "operator does not exist: integer[] || text",
    ),
    (
        "select array['a'] ^|| 1",
        "operator does not exist: text[] || integer",
    ),
    (
        "select date '2020-01-01' ^|| 1",
        "operator does not exist: date || integer",
    ),
    (
        "select array[1] ^|| array['a'::text]",
        "operator does not exist: integer[] || text[]",
    ),
    (
        "select '{}'::jsonb ^|| 1",
        "operator does not exist: jsonb || integer",
    ),
    ("select ^-true", "operator does not exist: - boolean"),
    ("select ^-'a'::text", "operator does not exist: - text"),
    (
        "select ^+date '2020-01-01'",
        "operator does not exist: + date",
    ),
    (
        "select 1 ^+ true",
        "operator does not exist: integer + boolean",
    ),
    (
        "select 1 ^% 'a'::text",
        "operator does not exist: integer % text",
    ),
    (
        "select 1.5::float8 ^% 2",
        "operator does not exist: double precision % integer",
    ),
    (
        "select 'a'::text ^~ 1",
        "operator does not exist: text ~ integer",
    ),
    (
        "select 'a' ^!~ 1",
        "operator does not exist: unknown !~ integer",
    ),
    (
        "select 1 ^like 'a'",
        "operator does not exist: integer ~~ unknown",
    ),
    (
        "select 1 ^not ilike 'a'",
        "operator does not exist: integer !~~* unknown",
    ),
    (
        "select 1 ^like any (array['a'])",
        "operator does not exist: integer ~~ text",
    ),
    (
        "select 1 ^= any (1)",
        "op ANY/ALL (array) requires array on right side",
    ),
    (
        "select 1 ^= any (array['a'::text])",
        "operator does not exist: integer = text",
    ),
    (
        "select 1 ^= all (select 'a'::text)",
        "operator does not exist: integer = text",
    ),
    (
        "select 1 ^< all (select 'a'::text)",
        "operator does not exist: integer < text",
    ),
    (
        "select 1 ^in (select 'a'::text)",
        "operator does not exist: integer = text",
    ),
    (
        "select 1 ^not in (select 'a'::text)",
        "operator does not exist: integer = text",
    ),
    (
        "select 1 ^in (2, true)",
        "operator does not exist: integer = boolean",
    ),
    (
        "select 1 ^not in (2, true)",
        "operator does not exist: integer <> boolean",
    ),
    (
        "select ^nullif(1, true)",
        "operator does not exist: integer = boolean",
    ),
    (
        "select row(1,2) ^= row(1,true)",
        "operator does not exist: integer = boolean",
    ),
    (
        "select (1,2) ^in ((1,true))",
        "operator does not exist: integer = boolean",
    ),
    (
        "select now() ^- 1",
        "operator does not exist: timestamp with time zone - integer",
    ),
    (
        "select now() ^+ now()",
        "operator does not exist: timestamp with time zone + timestamp with time zone",
    ),
    (
        "select date '2020-01-01' ^+ date '2020-01-01'",
        "operator does not exist: date + date",
    ),
    (
        "select date '2020-01-01' ^+ 1.5",
        "operator does not exist: date + numeric",
    ),
    (
        "select 1 ^- date '2020-01-01'",
        "operator does not exist: integer - date",
    ),
    (
        "select interval '1 day' ^* interval '1 day'",
        "operator does not exist: interval * interval",
    ),
    (
        "select interval '1 day' ^/ true",
        "operator does not exist: interval / boolean",
    ),
    (
        "select '{}'::jsonb ^- 1.5",
        "operator does not exist: jsonb - numeric",
    ),
    (
        "select '1'::text ^+ 1",
        "operator does not exist: text + integer",
    ),
    (
        "select * from w where a ^= t",
        "operator does not exist: integer = text",
    ),
    (
        "select * from w where t ^= any(ia)",
        "operator does not exist: text = integer",
    ),
    (
        "select * from w where j ->> 'a' ^= 1",
        "operator does not exist: text = integer",
    ),
    (
        "select * from w where j -> 'a' ^= 1",
        "operator does not exist: jsonb = integer",
    ),
    (
        "select * from w where d + 1 ^= 1",
        "operator does not exist: date = integer",
    ),
    (
        "select * from w where d ^between 1 and 2",
        "operator does not exist: date >= integer",
    ),
    (
        "select * from w where f ^% 2 = 0",
        "operator does not exist: double precision % integer",
    ),
    (
        "select ia ^|| t from w",
        "operator does not exist: integer[] || text",
    ),
    (
        "select ia ^= ta from w",
        "operator does not exist: integer[] = text[]",
    ),
    (
        "select ia ^@> ta from w",
        "operator does not exist: integer[] @> text[]",
    ),
    (
        "select * from w where b ^= 1",
        "operator does not exist: boolean = integer",
    ),
    (
        "select * from w where a ^= true",
        "operator does not exist: integer = boolean",
    ),
    (
        "select * from w x join w y on x.a ^= y.t",
        "operator does not exist: integer = text",
    ),
    (
        "select * from w where a ^in (select t from w)",
        "operator does not exist: integer = text",
    ),
    (
        "select * from w where exists (select 1 from w z where z.a ^= w.t)",
        "operator does not exist: integer = text",
    ),
    (
        "select * from w where (a, t) ^= (1, 2)",
        "operator does not exist: text = integer",
    ),
    (
        "select * from w where a ^= (select t from w)",
        "operator does not exist: integer = text",
    ),
    (
        "select * from w where u ^= t",
        "operator does not exist: uuid = text",
    ),
    (
        "select * from w where a ^like '1%'",
        "operator does not exist: integer ~~ unknown",
    ),
    (
        "select * from w where d ^like '2020%'",
        "operator does not exist: date ~~ unknown",
    ),
    (
        "select '[1,2]'::vector ^+ 1",
        "operator does not exist: vector + integer",
    ),
    (
        "select '[1,2]'::vector ^/ 2",
        "operator does not exist: vector / integer",
    ),
    (
        "select 2 ^* '[1,2]'::vector",
        "operator does not exist: integer * vector",
    ),
    (
        "select '[1,2]'::vector ^<-> t from w",
        "operator does not exist: vector <-> text",
    ),
    (
        "select t ^<=> '[1,2]'::vector from w",
        "operator does not exist: text <=> vector",
    ),
    (
        "select * from w where t ^= '[1,2]'::vector",
        "operator does not exist: text = vector",
    ),
    (
        "select * from w where ip ^= t",
        "operator does not exist: inet = text",
    ),
    (
        "select * from w where tz > now() ^- 1",
        "operator does not exist: timestamp with time zone - integer",
    ),
    (
        "select * from w where d ^> '2020-01-01'::text",
        "operator does not exist: date > text",
    ),
    (
        "select * from w where by ^= t",
        "operator does not exist: bytea = text",
    ),
    (
        "select a from w group by a having a ^= 't'::text",
        "operator does not exist: integer = text",
    ),
    (
        "select ^nullif(a, t) from w",
        "operator does not exist: integer = text",
    ),
    (
        "select j ^- f from w",
        "operator does not exist: jsonb - double precision",
    ),
    (
        "select j ^|| a from w",
        "operator does not exist: jsonb || integer",
    ),
    (
        "update w set a = 1 where t ^= 1",
        "operator does not exist: text = integer",
    ),
    (
        "delete from w where a ^= t",
        "operator does not exist: integer = text",
    ),
    (
        "delete from w where b ^= 0",
        "operator does not exist: boolean = integer",
    ),
    (
        "insert into w (a) select a from w where t ^= 1",
        "operator does not exist: text = integer",
    ),
    (
        "select a ^@@ 'a' from w",
        "operator does not exist: integer @@ unknown",
    ),
    (
        "select a ^is distinct from t from w",
        "operator does not exist: integer = text",
    ),
    (
        "select a ^+ t from w",
        "operator does not exist: integer + text",
    ),
    (
        "select d ^+ d from w",
        "operator does not exist: date + date",
    ),
    (
        "select ts ^+ ts from w",
        "operator does not exist: timestamp without time zone + timestamp without time zone",
    ),
    (
        "select i ^+ a from w",
        "operator does not exist: interval + integer",
    ),
    (
        "select t ^- t from w",
        "operator does not exist: text - text",
    ),
    ("select ^-t from w", "operator does not exist: - text"),
    ("select ^- d from w", "operator does not exist: - date"),
    (
        "select date '2020-01-01' + interval '1 day' ^+ 1 from w",
        "operator does not exist: timestamp without time zone + integer",
    ),
];

/// Values of another type than their place has a use for.
const PLACES: &[(&str, &str)] = &[
    (
        "select case when ^1 then 2 end",
        "argument of CASE/WHEN must be type boolean, not type integer",
    ),
    (
        "select 1 limit ^'a'::text",
        "argument of LIMIT must be type bigint, not type text",
    ),
    (
        "select 1 offset ^true",
        "argument of OFFSET must be type bigint, not type boolean",
    ),
    (
        "select not ^1",
        "argument of NOT must be type boolean, not type integer",
    ),
    (
        "select ^1 is not true",
        "argument of IS NOT TRUE must be type boolean, not type integer",
    ),
    (
        "select ^now() is unknown",
        "argument of IS UNKNOWN must be type boolean, not type timestamp with time zone",
    ),
    (
        "select 1 where ^2",
        "argument of WHERE must be type boolean, not type integer",
    ),
    (
        "select 1 where true and ^2",
        "argument of AND must be type boolean, not type integer",
    ),
    (
        "select 1 where ^3 or true",
        "argument of OR must be type boolean, not type integer",
    ),
    (
        "select 1 from (select 1 a) t join (select 1 b) u on ^a",
        "argument of JOIN/ON must be type boolean, not type integer",
    ),
    (
        "select 1 from (select 1 a) t join (select 1 b) u on a = b and ^a",
        "argument of AND must be type boolean, not type integer",
    ),
    (
        "select 1 from (select 1 a) t having ^a",
        "argument of HAVING must be type boolean, not type integer",
    ),
    (
        "select 1 having ^2",
        "argument of HAVING must be type boolean, not type integer",
    ),
    (
        "select count(*) filter (where ^1)",
        "argument of FILTER must be type boolean, not type integer",
    ),
    (
        "select * from w where ^a",
        "argument of WHERE must be type boolean, not type integer",
    ),
    (
        "select * from w where ^t",
        "argument of WHERE must be type boolean, not type text",
    ),
    (
        "select * from w where not ^a",
        "argument of NOT must be type boolean, not type integer",
    ),
    (
        "select * from w where ^a is true",
        "argument of IS TRUE must be type boolean, not type integer",
    ),
    (
        "select * from w where a = '1' or ^t",
        "argument of OR must be type boolean, not type text",
    ),
    (
        "select * from w x join w y on x.a = y.a and ^x.d",
        "argument of AND must be type boolean, not type date",
    ),
    (
        "select a from w group by a having sum(a) > 1 and ^a",
        "argument of AND must be type boolean, not type integer",
    ),
    (
        "select count(*) filter (where ^a) from w",
        "argument of FILTER must be type boolean, not type integer",
    ),
    (
        "update w set a = a + 1 where ^a",
        "argument of WHERE must be type boolean, not type integer",
    ),
    (
        "select ^a and b from w",
        "argument of AND must be type boolean, not type integer",
    ),
    (
        "select b or ^t from w",
        "argument of OR must be type boolean, not type text",
    ),
];

/// Values that are to be of one type, and have none in common.
const TOGETHER: &[(&str, &str)] = &[
    (
        "select array[1, ^true]",
        "ARRAY types integer and boolean cannot be matched",
    ),
    (
        "select greatest(1, ^true)",
        "GREATEST types integer and boolean cannot be matched",
    ),
    (
        "select least(1, ^now())",
        "LEAST types integer and timestamp with time zone cannot be matched",
    ),
    (
        "values (1), (^true)",
        "VALUES types integer and boolean cannot be matched",
    ),
    (
        "select 1 union select ^true",
        "UNION types integer and boolean cannot be matched",
    ),
    (
        "select 1, 2 union select 3, ^now()",
        "UNION types integer and timestamp with time zone cannot be matched",
    ),
    (
        "select 1 intersect select ^true",
        "INTERSECT types integer and boolean cannot be matched",
    ),
    (
        "select 1 except all select ^true",
        "EXCEPT types integer and boolean cannot be matched",
    ),
    (
        "select coalesce(a, ^t) from w",
        "COALESCE types integer and text cannot be matched",
    ),
    (
        "select coalesce(ip, ^t) from w",
        "COALESCE types inet and text cannot be matched",
    ),
    (
        "select a from w union select ^t from w",
        "UNION types integer and text cannot be matched",
    ),
    (
        "select d from w union select ^a from w",
        "UNION types date and integer cannot be matched",
    ),
    (
        "select a, t from w union select a, ^b from w",
        "UNION types text and boolean cannot be matched",
    ),
    (
        "select * from (values (1, 'a'), (^'x'::text, 'b')) as v (a, b)",
        "VALUES types integer and text cannot be matched",
    ),
    (
        "select case when b then ^a else t end from w",
        "CASE types text and integer cannot be matched",
    ),
    (
        "select case when b then a when a = 1 then ^d end from w",
        "CASE types integer and date cannot be matched",
    ),
    (
        "select array[a, ^t] from w",
        "ARRAY types integer and text cannot be matched",
    ),
];

/// Functions that there are none of for these arguments.
const FUNCTIONS: &[(&str, &str)] = &[
    (
        "select ^mod(1.5, 'a'::text)",
        "function mod(numeric, text) does not exist",
    ),
    ("select ^abs(true)", "function abs(boolean) does not exist"),
    (
        "select ^abs(interval '1 day')",
        "function abs(interval) does not exist",
    ),
    (
        "select ^abs(time '01:00')",
        "function abs(time without time zone) does not exist",
    ),
    ("select ^upper(1)", "function upper(integer) does not exist"),
    (
        "select ^upper('a'::bytea)",
        "function upper(bytea) does not exist",
    ),
    (
        "select ^length(1)",
        "function length(integer) does not exist",
    ),
    (
        "select ^bit_length(1)",
        "function bit_length(integer) does not exist",
    ),
    ("select ^min(true)", "function min(boolean) does not exist"),
    (
        "select ^max('{}'::jsonb)",
        "function max(jsonb) does not exist",
    ),
    (
        "select ^bool_and(1)",
        "function bool_and(integer) does not exist",
    ),
    (
        "select ^string_agg(1, ',')",
        "function string_agg(integer, unknown) does not exist",
    ),
    (
        "select ^string_agg('a', 1)",
        "function string_agg(unknown, integer) does not exist",
    ),
    (
        "select ^stddev('a'::text)",
        "function stddev(text) does not exist",
    ),
    (
        "select ^stddev(interval '1 day')",
        "function stddev(interval) does not exist",
    ),
    (
        "select ^round('a'::text)",
        "function round(text) does not exist",
    ),
    (
        "select ^round(1.5, 'a'::text)",
        "function round(numeric, text) does not exist",
    ),
    (
        "select ^sqrt(true)",
        "function sqrt(boolean) does not exist",
    ),
    (
        "select ^ceil('1'::text)",
        "function ceil(text) does not exist",
    ),
    ("select ^btrim(1)", "function btrim(integer) does not exist"),
    (
        "select ^nofun(1, 'a', null, 1.5)",
        "function nofun(integer, unknown, unknown, numeric) does not exist",
    ),
    ("select ^nofun(*)", "function nofun() does not exist"),
    ("select ^nofun()", "function nofun() does not exist"),
    (
        "select ^sum('a'::text)",
        "function sum(text) does not exist",
    ),
    ("select ^avg(true)", "function avg(boolean) does not exist"),
    (
        "select ^extract(year from 1)",
        "function pg_catalog.extract(unknown, integer) does not exist",
    ),
    (
        "select ^date_trunc('day', 1)",
        "function date_trunc(unknown, integer) does not exist",
    ),
    (
        "select ^substring(1, 2)",
        "function substring(integer, integer) does not exist",
    ),
    (
        "select ^replace('a', 1, 2)",
        "function replace(unknown, integer, integer) does not exist",
    ),
    (
        "select ^to_char('a'::text, 'b')",
        "function to_char(text, unknown) does not exist",
    ),
    (
        "select ^min(b) from w",
        "function min(boolean) does not exist",
    ),
    (
        "select ^bool_or(a) from w",
        "function bool_or(integer) does not exist",
    ),
    (
        "select ^sum(v) from w",
        "function sum(character varying) does not exist",
    ),
    (
        "select ^string_agg(a, ',') from w",
        "function string_agg(integer, unknown) does not exist",
    ),
    (
        "select ^lower(a) from w",
        "function lower(integer) does not exist",
    ),
    (
        "select ^replace(t, 1, 2) from w",
        "function replace(text, integer, integer) does not exist",
    ),
    (
        "select ^lpad(a, 3, '0') from w",
        "function lpad(integer, integer, unknown) does not exist",
    ),
    (
        "select ^date_trunc('month', t) from w",
        "function date_trunc(unknown, text) does not exist",
    ),
    (
        "select ^date_trunc('month', a) from w",
        "function date_trunc(unknown, integer) does not exist",
    ),
    (
        "select ^extract(year from t) from w",
        "function pg_catalog.extract(unknown, text) does not exist",
    ),
    (
        "select to_date(t, 'YYYY'), ^to_date(d, 'YYYY') from w",
        "function to_date(date, unknown) does not exist",
    ),
    (
        "select ^round(f, 1) from w",
        "function round(double precision, integer) does not exist",
    ),
    (
        "select ^mod(f, 2) from w",
        "function mod(double precision, integer) does not exist",
    ),
    ("select ^abs(t) from w", "function abs(text) does not exist"),
    (
        "select ^array_append(ia, t) from w",
        "function array_append(integer[], text) does not exist",
    ),
    (
        "select ^array_length(a, 1) from w",
        "function array_length(integer, integer) does not exist",
    ),
    (
        "select ^lag(a, 1, 'x'::text) over () from w",
        "function lag(integer, integer, text) does not exist",
    ),
    (
        "select ^ntile('a'::text) over () from w",
        "function ntile(text) does not exist",
    ),
    (
        "select ^sum(t) over () from w",
        "function sum(text) does not exist",
    ),
    (
        "select ^max(j) over () from w",
        "function max(jsonb) does not exist",
    ),
    (
        "select ^jsonb_array_length(t) from w",
        "function jsonb_array_length(text) does not exist",
    ),
    (
        "select ^jsonb_set(j, '{a}', a) from w",
        "function jsonb_set(jsonb, unknown, integer) does not exist",
    ),
    (
        "select ^generate_series(1, t) from w",
        "function generate_series(integer, text) does not exist",
    ),
    (
        "select ^percentile_cont(0.5) within group (order by t) from w",
        "function percentile_cont(numeric, text) does not exist",
    ),
    (
        "select ^corr(a, t) from w",
        "function corr(integer, text) does not exist",
    ),
    (
        "select ^to_tsvector(a) from w",
        "function to_tsvector(integer) does not exist",
    ),
    (
        "select ^make_date(t, 1, 1) from w",
        "function make_date(text, integer, integer) does not exist",
    ),
];

/// Values that are not made into something else, whether that is asked for or not.
const CASTS: &[(&str, &str)] = &[
    (
        "insert into w (a) values (1), (^true)",
        "column \"a\" is of type integer but expression is of type boolean",
    ),
    ("select d^::int from w", "cannot cast type date to integer"),
    ("select a^::date from w", "cannot cast type integer to date"),
    ("select b^::date from w", "cannot cast type boolean to date"),
    (
        "select f^::bool from w",
        "cannot cast type double precision to boolean",
    ),
    ("select u^::int from w", "cannot cast type uuid to integer"),
];

/// Aggregates where the rows are not all there yet.
const AGGREGATES: &[(&str, &str)] = &[
    (
        "select count(*) filter (where ^count(*) > 1)",
        "aggregate functions are not allowed in FILTER",
    ),
    (
        "select 1 where ^count(*) > 1",
        "aggregate functions are not allowed in WHERE",
    ),
    (
        "select 1 from (select 1 a) t join (select 1 b) u on ^count(*) = 1",
        "aggregate functions are not allowed in JOIN conditions",
    ),
    (
        "select sum(^count(*))",
        "aggregate function calls cannot be nested",
    ),
    (
        "select sum(^sum(1))",
        "aggregate function calls cannot be nested",
    ),
    (
        "select a from w where ^sum(a) > 1",
        "aggregate functions are not allowed in WHERE",
    ),
    (
        "select jsonb_build_object('a', ^a), jsonb_agg(t), json_agg(w), to_jsonb(a), row_to_json(w), jsonb_array_length(j), jsonb_set(j, '{a}', '1'), j || '{\"a\":1}', j - 'a', j - 1, j #>> '{a,b}', j ? 'a', j @> '{}' from w",
        "column \"w.a\" must appear in the GROUP BY clause or be used in an aggregate function",
    ),
];

/// Quoted literals that say no value of the type which they are of where they are.
const UNREAD: &[(&str, &str)] = &[
    (
        "select ^'x'::int",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select cast(^'x' as int)",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select int ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select (^'x')::int",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'x'::timestamp",
        "invalid input syntax for type timestamp: \"x\"",
    ),
    (
        "select ^'25:00'::time",
        "date/time field value out of range: \"25:00\"",
    ),
    (
        "select ^'2020-02-30 01:02'::timestamp",
        "date/time field value out of range: \"2020-02-30 01:02\"",
    ),
    ("select ^'a'::int[]", "malformed array literal: \"a\""),
    (
        "select ^'{a}'::int[]",
        "invalid input syntax for type integer: \"a\"",
    ),
    ("select ^'{'::jsonb", "invalid input syntax for type json"),
    ("select ^'{1,2'::int[]", "malformed array literal: \"{1,2\""),
    (
        "select ^'maybe'::bool",
        "invalid input syntax for type boolean: \"maybe\"",
    ),
    (
        "select ^'x'::numeric(5,2)",
        "invalid input syntax for type numeric: \"x\"",
    ),
    (
        "select ^'99999999999'::int",
        "value \"99999999999\" is out of range for type integer",
    ),
    (
        "select interval ^'zz'",
        "invalid input syntax for type interval: \"zz\"",
    ),
    ("select 1^::uuid", "cannot cast type integer to uuid"),
    (
        "select 1 = ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'x' = 1",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'x' <> a from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select a = ^'x' from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select * from w where d > ^'zz'",
        "invalid input syntax for type date: \"zz\"",
    ),
    (
        "select * from w where ts < ^'2020-13-01'",
        "date/time field value out of range: \"2020-13-01\"",
    ),
    (
        "select * from w where u = ^'zz'",
        "invalid input syntax for type uuid: \"zz\"",
    ),
    (
        "select * from w where b = ^'maybe'",
        "invalid input syntax for type boolean: \"maybe\"",
    ),
    (
        "select * from w where ia = ^'x'",
        "malformed array literal: \"x\"",
    ),
    (
        "select * from w where (a, d) = (1, ^'x')",
        "invalid input syntax for type date: \"x\"",
    ),
    (
        "select * from w where a is distinct from ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select 1 in (^'a')",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select 1 in (2, ^'a')",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select ^'a' in (1, 2)",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select a from w where a not in ('1', ^'b')",
        "invalid input syntax for type integer: \"b\"",
    ),
    (
        "select * from w where ^'x' in (select a from w)",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select 1 between ^'a' and 2",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select 1 between 0 and ^'b'",
        "invalid input syntax for type integer: \"b\"",
    ),
    (
        "select ^'x' between 0 and 1",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'x' = any(array[1,2])",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'x' = any(ia) from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select case a when ^'x' then 1 end from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select case when true then 1 else ^'a' end",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select case when true then ^'a' else 1 end",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select coalesce(a, ^'') from w",
        "invalid input syntax for type integer: \"\"",
    ),
    (
        "select coalesce(1, ^'a')",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select greatest(1,^'a')",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select nullif(1,^'a')",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select array[1,^'a']",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "values (1),(^'a')",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select 1 where ^'a'",
        "invalid input syntax for type boolean: \"a\"",
    ),
    (
        "select 1 where ^'a' and true",
        "invalid input syntax for type boolean: \"a\"",
    ),
    (
        "select not ^'a'",
        "invalid input syntax for type boolean: \"a\"",
    ),
    (
        "select case when ^'x' then 1 end",
        "invalid input syntax for type boolean: \"x\"",
    ),
    (
        "select 1 limit ^'a'",
        "invalid input syntax for type bigint: \"a\"",
    ),
    (
        "select 1 offset ^'a'",
        "invalid input syntax for type bigint: \"a\"",
    ),
    (
        "select 1 + ^'a'",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select a * ^'1.5' from w",
        "invalid input syntax for type integer: \"1.5\"",
    ),
    (
        "select ^'a' - a from w",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select 2 * ^'1 day'",
        "invalid input syntax for type integer: \"1 day\"",
    ),
    ("select array[1] || ^'x'", "malformed array literal: \"x\""),
    ("select ^'x' || ia from w", "malformed array literal: \"x\""),
    (
        "insert into w (a) values (^'x')",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "insert into w (a, d) values (1, ^'zz')",
        "invalid input syntax for type date: \"zz\"",
    ),
    (
        "insert into w (a, d) values (1, '2020-01-01'), (2, ^'zz')",
        "invalid input syntax for type date: \"zz\"",
    ),
    (
        "update w set a = ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "update w set a = 1, d = ^'zz' where a = 2",
        "invalid input syntax for type date: \"zz\"",
    ),
    (
        "insert into w (a) select 1 from w where d = ^'q'",
        "invalid input syntax for type date: \"q\"",
    ),
    (
        "delete from w where tz = ^'zz'",
        "invalid input syntax for type timestamp with time zone: \"zz\"",
    ),
    (
        "select * from w x join w y on x.a = ^'q'",
        "invalid input syntax for type integer: \"q\"",
    ),
    (
        "select count(*) from w having count(*) > ^'x'",
        "invalid input syntax for type bigint: \"x\"",
    ),
    (
        "select * from w order by a = ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select cast(^'{a}' as int[])",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select time ^'25:00'",
        "date/time field value out of range: \"25:00\"",
    ),
    (
        "select d from w where ts > timestamp ^'2020-01-01 24:30'",
        "date/time field value out of range: \"2020-01-01 24:30\"",
    ),
    (
        "select ^'{2020-01-01,zz}'::date[]",
        "invalid input syntax for type date: \"zz\"",
    ),
    (
        "select ^'{1,{2}}'::int[]",
        "malformed array literal: \"{1,{2}}\"",
    ),
    ("select ^'\\xzz'::bytea", "invalid hexadecimal digit: \"z\""),
    (
        "select ^'\\x1'::bytea",
        "invalid hexadecimal data: odd number of digits",
    ),
    (
        "select ^'{t,f,x}'::bool[]",
        "invalid input syntax for type boolean: \"x\"",
    ),
    (
        "select ^'[1,2'::jsonb",
        "invalid input syntax for type json",
    ),
    ("select ^'a b'::tsquery", "syntax error in tsquery: \"a b\""),
    (
        "select ^'a'':'::tsvector",
        "syntax error in tsvector: \"a':\"",
    ),
    (
        "select ^'99999'::smallint",
        "value \"99999\" is out of range for type smallint",
    ),
    (
        "select ^'1e400'::float8",
        "\"1e400\" is out of range for type double precision",
    ),
    (
        "select ^'12x'::numeric(3,1)",
        "invalid input syntax for type numeric: \"12x\"",
    ),
    (
        "select substring('abc', ^'x'::int)",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'zz'::oid",
        "invalid input syntax for type oid: \"zz\"",
    ),
    (
        "select * from generate_series(1, ^'x')",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select * from generate_series(^'a', 3)",
        "invalid input syntax for type integer: \"a\"",
    ),
    (
        "select lag(a, 1, ^'x') over () from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select least(d, ^'zz') from w",
        "invalid input syntax for type date: \"zz\"",
    ),
    (
        "select date_trunc('day', ^'zz'::timestamp)",
        "invalid input syntax for type timestamp: \"zz\"",
    ),
    (
        "select extract(year from ^'x'::date)",
        "invalid input syntax for type date: \"x\"",
    ),
    (
        "select ts at time zone 'UTC' > ^'x' from w",
        "invalid input syntax for type timestamp with time zone: \"x\"",
    ),
    (
        "select a from w union select ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ^'x' union select 1",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select (select a from w) = ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select a from w group by a having a > ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select e = ^'x' from w",
        "invalid input syntax for type oid: \"x\"",
    ),
    (
        "select count(*) filter (where ^'x') from w",
        "invalid input syntax for type boolean: \"x\"",
    ),
    (
        "select a from w where a = (case when b then 1 else ^'x' end)",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "merge into w using (values (1)) s(x) on w.a = s.x when matched then update set a = ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "insert into w (a) values (1) on conflict do nothing returning a = ^'x'",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "with q as (select a from w where a = ^'x') select * from q",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select round(^'x', 2)",
        "invalid input syntax for type numeric: \"x\"",
    ),
    (
        "select abs(^'x')",
        "invalid input syntax for type double precision: \"x\"",
    ),
    (
        "select sqrt(^'x')",
        "invalid input syntax for type double precision: \"x\"",
    ),
    (
        "select sum(^'x'::int) from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select i = ^'zz' from w",
        "invalid input syntax for type interval: \"zz\"",
    ),
    (
        "select ip << ^'zz' from w",
        "invalid input syntax for type inet: \"zz\"",
    ),
    (
        "select j -> 'a' = ^'x' from w",
        "invalid input syntax for type json",
    ),
    (
        "select a % ^'x' from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select ts - ^'x' from w",
        "invalid input syntax for type timestamp: \"x\"",
    ),
    (
        "select d - ^'x' from w",
        "invalid input syntax for type date: \"x\"",
    ),
    (
        "select a = any(^'x') from w",
        "malformed array literal: \"x\"",
    ),
    (
        "select a = any(^'{x}') from w",
        "invalid input syntax for type integer: \"x\"",
    ),
    (
        "select f = ^'x' and a = 1 from w",
        "invalid input syntax for type double precision: \"x\"",
    ),
];

/// What PostgreSQL has all of.
const FINE: &[&str] = &[
    "select time '01:02' < interval '1 hour'",
    "select time '01:02' = timetz '01:02+0'",
    "select case when true then time '01:02' else timetz '01:02+0' end",
    "select case when true then date '2020-01-01' else now() end",
    "select coalesce('1.2.3.4'::inet, '1.0.0.0/8'::cidr)",
    "select coalesce(1::oid, 2)",
    "select coalesce(array[1], array[1.5])",
    "select case when true then array[1::smallint] else array[1] end",
    "select 1 || 'a'::text",
    "select array[1] || 2",
    "select '{}'::jsonb || 'a'::text",
    "select octet_length('a'::bytea)",
    "select min(array[1])",
    "select string_agg('a'::bytea, ',')",
    "select btrim('a'::bytea, 'b'::bytea)",
    "select min('1.2.3.4'::inet)",
    "select min('a'::bytea)",
    "select -interval '1 day'",
    "select -time '01:00'",
    "select * from w where a = '1' and v = t and s = a and f = n and r = a and d = ts and d < tz and ts = tz",
    "select * from w where a = any(ia) and t = any(ta) and v = any(ta) and a = any('{1,2}') and t like any(ta)",
    "select * from w where v || a = 'x' and a || t = 'x' and d || '' = 'x'",
    "select * from w where j = '{}' and j ->> 'a' = 'x' and j -> 'a' = '1' and (j ->> 'a')::int = a",
    "select * from w where d = '2020-01-01' and d + 1 > d and d - d = 1 and d + i > ts and ts - ts > i and ti + i > ti",
    "select * from w where d between '2020-01-01' and now()",
    "select * from w where s % 2 = 0 and a % 2::bigint = 0 and n % 2 = 0",
    "select coalesce(a, f, n), coalesce(t, v), coalesce(d, ts), coalesce(ts, tz), coalesce(ia, '{}'), coalesce(j, '{}'), greatest(a, s, n), case when b then a else f end from w",
    "select sum(a), avg(f), sum(i), avg(i), min(d), max(ti), min(t), min(v), min(ip), max(ia), string_agg(v, ','), bool_or(b), count(j), stddev(a), sum(r), array_agg(j) from w",
    "select string_agg(a::text, ',') from w",
    "select upper(t), upper(v), length(v), lower('A'), substring(t, 1, 2), substring(v from 2), replace(v, 'a', t), left(t, a), split_part(v, ',', 1), trim(v), concat(a, t, d), octet_length(by), substring(by, 1, 1), md5(t), md5(by), repeat(t, a), lpad(v, 3, '0'), strpos(t, v), position('a' in t) from w",
    "select lpad(a::text, 3, '0') from w",
    "select date_trunc('month', d), date_trunc('month', ts), date_trunc('hour', i), extract(year from d), extract(epoch from tz), extract(hour from ti), extract(epoch from i), to_char(d, 'YYYY'), to_char(ts, 'YYYY'), to_char(a, '999'), to_char(n, '999'), to_char(f, '999'), to_char(i, 'HH'), date_part('year', d), age(ts), age(d, d), to_char(ti, 'HH') from w",
    "select to_timestamp(a), to_timestamp(f), to_timestamp(t, 'YYYY') from w",
    "select abs(a), abs(n), abs(f), round(n, 1), round(n), round(f), ceil(a), floor(n), sqrt(a), power(a, 2), mod(a, 2), mod(n, 2), sign(a), ln(n), log(2, n), trunc(n, 1), exp(f), a / 2, a * f, n / f, a ^ 2, -a, -f, -i, +n, a & 1, a | s, a << 2, ~a from w",
    "select mod(f::numeric, 2) from w",
    "select ia @> array[1], ta && array['a'] from w",
    "select * from w where b",
    "select * from w where b = true and b is true and not b and b = 't' and b::int = 1",
    "select * from w x join w y using (a)",
    "select * from w where a in (select s from w) and t in (select v from w)",
    "select * from w where (a, t) in ((1, 'a'), (2, 'b'))",
    "select * from w where (a, d) > (1, '2020-01-01')",
    "select * from w where a = (select s from w)",
    "select * from w where u = '11111111-1111-1111-1111-111111111111' and u = gen_random_uuid()",
    "select * from w where t like 'a%' and v ilike 'b' and t ~ 'a' and t similar to 'x' and v ~* 'x'",
    "select * from w where a::text like '1%'",
    "select * from w where ip << '10.0.0.0/8' and ip = '1.2.3.4'",
    "select * from w where e = 1 and e = a and e = '1' and e::int = a",
    "select * from w where tz > now() - interval '1 day' and tz > now() - '1 day'::interval and ts < current_timestamp and d = current_date and ti < localtime",
    "select * from w where i > '1 day' and i * 2 > i and i / 2 < i and i = ti",
    "select * from w where n > f and n > 1.5 and a > 1.5 and a = 1.0",
    "select * from w where by = 'a' and by || by = by",
    "select a from w union select s from w union all select f from w",
    "select t from w union select v from w union select 'x'",
    "select a from w union select null union select '1'",
    "select d from w union select ts from w",
    "select * from (values (1, 'a'), (2, null), (null, 'b')) as v (a, b)",
    "select a, sum(f) filter (where b), count(*) filter (where a > 1) from w group by a",
    "select a from w limit 1 offset 2",
    "select case a when 1 then 'x' when 2 then t end, case t when 'a' then 1 else 2.5 end, case when b then d else ts end from w",
    "select nullif(a, 0), nullif(t, ''), nullif(a, s), nullif(n, 0) from w",
    "select array[a, s, 1], array[t, v, 'x'], array[a, f] from w",
    "select row_number() over (order by a), sum(a) over (partition by t order by d), lag(a, 1, 0) over (), lead(t, 1, '') over (), ntile(4) over (), first_value(j) over () from w",
    "insert into w (a, t) values (1, 'a'), (default, 'b')",
    "select generate_series(1, a), generate_series(ts, ts, i), generate_series(d, d, '1 day') from w",
    "select pg_typeof(a), format('%s', a), quote_literal(a), coalesce(null, a), greatest(null, 1) from w",
    "select percentile_cont(0.5) within group (order by a) from w",
    "select percentile_cont(array[0.25, 0.5]) within group (order by a) from w",
    "select percentile_disc(array[0.25, 0.5]) within group (order by t) from w",
    "select array_to_string(array_agg(t order by t) || 'x'::text, '') from w",
    "select array_length(array_agg(a) || 1, 1) from w",
    "select array_length('x'::text || array_agg(t), 1) from w",
    "select mode() within group (order by t) from w",
    "select corr(a, f), regr_slope(n, s) from w",
    "select to_tsvector(t) @@ to_tsquery('a'), t @@ 'a', ts_rank(to_tsvector(t), to_tsquery('a')) from w",
    "select w = w, w is null, row(a, t) is not null from w",
    "select make_date(a, 1, 1), make_interval(days => a), make_date(s, 1, 1) from w",
    "select t collate \"C\" < 'a' from w",
    "select a is distinct from s, a is not distinct from 1, t is distinct from v from w",
    "select a + '1' from w",
    "select d - ts, ts - d, tz - d, d + ti, ti - ti from w",
    "select @ a, |/ f, a # s from w",
    "select '{{1,2},{3,4}}'::int[]",
    "select a = '1', d = '2020-01-01', ts > '2020-01-01 01:02', tz <= '2020-01-01 01:02+09', u = 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' from w",
    "select 1 in ('1', 2), 1 in ('1.5', 2.5), '2' in (1, 2), n in ('1.25') from w",
    "select 1 between '0' and 2.5",
    "select b = 't', b = 'yes', b = ' off ' from w",
    "select ia = '{1,2}', ta = '{a}', ia || '{3}', '{}' || ia from w",
    "select i > '1 day', ti < '01:02', by = '\\x00', ip = '10.0.0.1' from w",
    "select coalesce(a, '0'), coalesce(t, ''), coalesce(f, '1e3'), coalesce(j, '{}'), coalesce(d, '2020-01-01') from w",
    "select case a when '1' then 'x' end, case when b then '1' else 2 end from w",
    "select 1 where 't'",
    "select 1 limit '1' offset '0'",
    "select a + '1', f * '1.5', n - '2.5' from w",
    "select ts + '1 day', d + '1 day'::interval, ts - '2020-01-01' from w",
    "insert into w (a, d, t, j, ia, ts, by) values ('1', '2020-01-01', 'x', '{\"a\": 1}', '{1}', '2020-01-01', '\\x00')",
    "update w set a = '1', n = '1.255', v = 'abc', s = ' 7 '",
    "select e = '5', r > '1.5', f = '1', s = '1' from w",
    "select 'x' = any(ta), '1' = any(ia), t = any('{a,b}'), a = any('{1,2}') from w",
    "select a from w union select '1'",
    "select a from w union select null union select '2'",
    "select '1' union select 2",
    "select 'x' union select t from w",
    "select 'x' union select 'y'",
    "select a % '2', n % '1.5' from w",
    "select * from generate_series(1, '3')",
    "select * from generate_series('2020-01-01'::timestamp, '2020-01-03', '1 day')",
    "select * from unnest('{1,2}'::int[])",
    "select round('1.5', 1), abs('-1'), sqrt('4')",
    "select lag(a, 1, '0') over () from w",
    "select d - '2020-01-01', '2020-01-01' - d from w",
    "select ip << '10.0.0.0/8' from w",
    "select ta || '{x}', array_append(ta, 'x'), array_position(ia, '1') from w",
    "select i * '2', '1.5' * i, i + '1 day' from w",
    "select date_part('year', d), date_trunc('day', ts), to_char(a, '999') from w",
    "select concat('a', 1, 'b'), format('%s', 'x'), left('abc', '2') from w",
    "select j || '{\"a\": 1}', j @> '{\"a\": 1}' from w",
    "select json_build_object('a', 'b'), jsonb_build_array('x', 1) from w",
    "select width_bucket('5', 1, 10, '3')",
    "select make_date('2020', 1, 1)",
    "select string_agg(t, ',') from w",
    "select replace('abc', 'a', 'x'), split_part('a,b', ',', '1') from w",
    "select overlay('abc' placing 'x' from '1')",
    "select '{\"a\": 1}'::jsonb -> 'a', '[1]'::jsonb -> '0' from w",
    "select to_tsvector('x') @@ 'x', 'a b'::tsvector @@ 'a & b'::tsquery",
    "select age('2020-01-01', '2019-01-01'::timestamp)",
    "select (d, d) overlaps (d, '2 days'::interval) from w",
];

/// Checks that each statement, which has a `^` before what is wrong with it, is refused with these
/// words, there.
fn say(told: &[(&str, &str)]) {
    for (marked, words) in told {
        let before = marked.find('^').unwrap();
        let Err(error) = leaph_sql::lower(&marked.replace('^', ""), &Wide) else {
            panic!("{marked} is not refused");
        };
        assert_eq!(error.to_string(), *words, "{marked}");
        let at = error.at().map(|at| (at.line(), at.column()));
        assert_eq!(
            at,
            Some((1, u32::try_from(before).unwrap() + 1)),
            "{marked}"
        );
    }
}

#[test]
fn an_operator_is_of_what_it_is_between() {
    say(OPERATORS);
}

#[test]
fn a_place_has_a_type() {
    say(PLACES);
}

#[test]
fn what_is_of_one_type_has_one_in_common() {
    say(TOGETHER);
}

#[test]
fn a_function_goes_by_its_arguments() {
    say(FUNCTIONS);
}

#[test]
fn a_value_is_made_into_few_others() {
    say(CASTS);
}

#[test]
fn an_aggregate_is_of_rows_that_are_there() {
    say(AGGREGATES);
}

#[test]
fn a_quoted_literal_says_a_value() {
    say(UNREAD);
}

#[test]
fn what_goes_together_is_left_alone() {
    for sql in FINE {
        if let Err(error) = leaph_sql::lower(sql, &Wide) {
            panic!("{sql}: {error}");
        }
    }
}

#[test]
fn a_column_that_joins_is_once_on_either_side() {
    for (sql, words) in [
        (
            "SELECT * FROM w x JOIN w y USING (zz)",
            "column \"zz\" specified in USING clause does not exist in left table",
        ),
        (
            "SELECT * FROM w x JOIN (SELECT 1 AS q) y USING (a)",
            "column \"a\" specified in USING clause does not exist in right table",
        ),
        (
            "SELECT * FROM w x JOIN w z ON true JOIN w y USING (a)",
            "common column name \"a\" appears more than once in left table",
        ),
    ] {
        let Err(error) = leaph_sql::lower(sql, &Wide) else {
            panic!("{sql} is not refused");
        };
        assert_eq!(error.to_string(), words, "{sql}");
        assert_eq!(error.at(), None, "{sql}");
    }
}
