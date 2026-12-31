//! How long it takes to lower a statement: about as long as its text, whatever is in it.
//!
//! None of these looks at a clock. What takes twice as long for each level does not come to an end
//! in the time that a test has.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::type_check::NoSchema;
use leaph_sql::{Parsed, SqlError};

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
