//! How long it takes to lower a statement: about as long as its text, whatever is in it.
//!
//! None of these looks at a clock. What takes twice as long for each level does not come to an end
//! in the time that a test has.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::{NoSchema, PropertySchema};
use leaph_gql_planner::build_statement_plan_with_schema;
use leaph_sql::{Lowered, Parsed, SqlError};

/// How many levels are looked at: the parser refuses a few more.
const LEVELS: usize = 24;

/// `form`, whose `{}` is `form` again, so many `levels` deep, and `innermost` in the last.
fn nested(form: &str, innermost: &str, levels: usize) -> String {
    (0..levels).fold(innermost.to_owned(), |inner, _| form.replace("{}", &inner))
}

/// `form` of each number below `count`, with `between` them.
fn many(count: usize, between: &str, form: impl Fn(usize) -> String) -> String {
    (0..count).map(form).collect::<Vec<_>>().join(between)
}

fn refused(sql: &str) -> SqlError {
    let lowered = Parsed::of(sql).unwrap().lower(&NoSchema);
    lowered.map(|_| "lowered").unwrap_err()
}

/// The type of each is known from that of its argument, which is asked for more than once.
#[test]
fn a_function_within_another_looks_at_its_argument_once() {
    for (form, innermost) in [
        ("substring({} from 1 for 2)", "'a'"),
        ("array_replace({}, 1, 2)", "ARRAY[1]"),
        ("date_bin('1 day', {}, now())", "now()"),
        ("bit_length({}::text)", "1"),
        ("coalesce({}, 1)", "1"),
        ("nullif({}, 1)", "1"),
        ("length({}::text)", "'a'"),
    ] {
        let sql = format!("SELECT {}", nested(form, innermost, LEVELS));
        let parsed = Parsed::of(&sql).unwrap();
        assert!(parsed.lower(&NoSchema).is_ok(), "{form}");
        assert!(parsed.shape(&NoSchema).is_ok(), "{form}");
    }
}

/// The type of each is known from those of both its sides.
#[test]
fn an_operator_within_another_looks_at_each_side_once() {
    for (form, innermost) in [
        ("{} || 'a'", "'a'::text"),
        ("'a' || ({})", "'a'::text"),
        ("({}) || ARRAY[1]", "ARRAY[1]"),
        ("1 || ({})", "ARRAY[1]"),
        ("({}) || ('a' || 'b')", "'a'::text"),
        ("({}) % 7", "1"),
        ("7 % ({})", "1"),
        ("({}) + 1", "1"),
        ("1 - ({})", "1"),
        ("2 * ({})", "1.5"),
        ("({}) / 2", "1"),
        ("2 / ({})", "1"),
        ("-({})", "1"),
        ("(({}) = 1)::int", "1"),
        ("({}) -> 'a'", "'{}'::jsonb"),
        ("({}) IS NOT NULL", "1"),
        ("NOT ({})", "true"),
        ("({}) AND true", "true"),
        ("({}) IS DISTINCT FROM true", "true"),
        ("({}) IN (true, false)", "true"),
        ("(ARRAY[{}])[1]", "1"),
        ("CASE WHEN true THEN {} ELSE 2 END", "1"),
        ("CASE WHEN ({}) = 1 THEN 1 ELSE 2 END", "1"),
        ("CASE {} WHEN 1 THEN 1 ELSE 2 END", "1"),
        ("greatest({}, 2)", "1"),
        ("round({}, 2)", "1.5"),
        ("abs({})", "1"),
        ("mod({}, 7)", "1"),
        ("upper({})", "'a'"),
        ("concat({}, 'a')", "'a'"),
        ("({})::int", "1"),
        ("({}) + interval '1 day'", "timestamp '2020-01-01'"),
        ("date_trunc('day', {})", "now()"),
        ("array_append({}, 1)", "ARRAY[1]"),
    ] {
        let of = |levels| Parsed::of(&format!("SELECT {}", nested(form, innermost, levels)));
        // Some go more than one level deeper each time.
        let parsed = (LEVELS / 2..=LEVELS)
            .rev()
            .find_map(|levels| of(levels).ok());
        let parsed = parsed.unwrap();
        let lowered = parsed.lower(&NoSchema);
        assert!(lowered.is_ok(), "{form}: {lowered:?}");
        assert!(parsed.shape(&NoSchema).is_ok(), "{form}");
    }
    let chain = format!("SELECT {}", many(60, " || ", |n| format!("'{n}'::text")));
    let lowered = Parsed::of(&chain).unwrap().lower(&NoSchema);
    assert!(lowered.is_ok(), "{lowered:?}");
}

/// The types of the columns of a `UNION` are known from both sides.
#[test]
fn a_union_within_another_is_looked_at_once() {
    for form in ["SELECT 1 UNION ({})", "SELECT ({}) UNION SELECT 2"] {
        let sql = nested(form, "SELECT 1", LEVELS / 2);
        assert!(Parsed::of(&sql).unwrap().shape(&NoSchema).is_ok(), "{form}");
    }
}

/// The key is both what is collected and what it is sorted by.
#[test]
fn what_is_made_twice_at_each_level_is_refused() {
    let form = "(SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY {}))";
    let fine = format!("SELECT {}", nested(form, "1", 4));
    assert!(Parsed::of(&fine).unwrap().lower(&NoSchema).is_ok());
    let deep = format!("SELECT {}", nested(form, "1", 14));
    assert!(matches!(refused(&deep), SqlError::TooDeep { .. }));
}

#[test]
fn a_query_has_so_many_columns_at_most() {
    let of = |count| format!("SELECT {}", many(count, ", ", |n| format!("{n} AS a{n}")));
    assert!(Parsed::of(&of(1664)).unwrap().lower(&NoSchema).is_ok());
    for sql in [
        of(1665),
        nested("SELECT x.*, x.* FROM ({}) AS x", "SELECT 1 AS a", LEVELS),
    ] {
        let refused = refused(&sql);
        assert!(
            matches!(refused, SqlError::TooManyColumns { most: 1664 }),
            "{refused}"
        );
    }
}

/// Of so many that an order of all of them would take longer than anyone waits for.
#[test]
fn many_tables_are_put_in_order() {
    let of = |count| {
        let tables = many(count, ", ", |n| format!("(SELECT 1 AS a) AS x{n}"));
        let same = many(count, " AND ", |n| format!("x{n}.a = x0.a"));
        format!("SELECT 1 FROM {tables} WHERE {same}")
    };
    assert!(Parsed::of(&of(256)).unwrap().lower(&NoSchema).is_ok());
    let refused = refused(&of(257));
    assert!(
        matches!(refused, SqlError::TooManyTables { most: 256 }),
        "{refused}"
    );
}

/// That `e` are edges.
struct Ends;

impl PropertySchema for Ends {
    fn node_property_types(&self, _: &[String]) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }

    fn edge_endpoint_types(&self, _: &str) -> Vec<(Vec<String>, Vec<String>)> {
        Vec::new()
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["e".to_owned()]
    }
}

/// Each row finds two vertices, and is no step of its own.
#[test]
fn rows_to_add_are_one_list() {
    for (into, row) in [
        ("a (x, y)", "{n}, 'b'"),
        ("a (_id, x)", "{n}, {n}"),
        ("e (src, dst)", "{n}, {n}"),
    ] {
        let rows = many(4000, ", ", |n| {
            format!("({})", row.replace("{n}", &n.to_string()))
        });
        let lowered = Parsed::of(&format!("INSERT INTO {into} VALUES {rows}")).unwrap();
        let lowered = lowered.lower(&Ends);
        let Ok(Lowered::Gql { statement, .. }) = lowered else {
            panic!("{into}: {lowered:?}");
        };
        let plan = build_statement_plan_with_schema(&statement, None, &Ends).unwrap();
        assert!(plan.ops().len() < 8, "{into}: {} steps", plan.ops().len());
    }
}

/// They are found side by side, as the tables of a `FROM` are.
#[test]
fn rows_that_are_not_alike_find_so_many_vertices_at_most() {
    let of = |count| {
        let row = |n: usize| {
            let x = if n == 0 { "DEFAULT" } else { "1" };
            format!("({n}, {n}, {x})")
        };
        format!(
            "INSERT INTO e (src, dst, x) VALUES {}",
            many(count, ", ", row)
        )
    };
    assert!(Parsed::of(&of(128)).unwrap().lower(&Ends).is_ok());
    let refused = Parsed::of(&of(129)).unwrap().lower(&Ends);
    assert!(
        matches!(refused, Err(SqlError::TooManyTables { most: 256 })),
        "{refused:?}"
    );
}

#[test]
fn a_statement_has_so_many_queries_at_most() {
    for query in ["(SELECT 1)", "(SELECT 1 FROM t)"] {
        let of = |count| format!("SELECT {}", many(count, ", ", |_| query.to_owned()));
        assert!(Parsed::of(&of(1024)).is_ok(), "{query}");
        let refused = Parsed::of(&of(1025)).map(|_| ()).unwrap_err();
        assert!(matches!(refused, SqlError::TooDeep { .. }), "{refused}");
    }
}
