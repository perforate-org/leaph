//! `OVER` and `WINDOW`: what is made of the rows around each row, and where it may not be.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::explain_plan;
use leaph_sql::{Construct, Miswindow, Position, SqlError};

/// `person(name, boss, pay, since)`.
struct Firm;

impl PropertySchema for Firm {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["person"] {
            return Vec::new();
        }
        let text = ValueType::String {
            min_length: None,
            max_length: None,
        };
        let pay = ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        };
        let columns = [
            ("name", text.clone()),
            ("boss", text),
            ("pay", pay),
            ("since", ValueType::Date),
        ];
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

/// What `sql` does.
fn does(sql: &str) -> String {
    let plan = leaph_sql::plan(sql, &Firm, None);
    explain_plan(&plan.unwrap_or_else(|why| panic!("{sql}: {why}")))
}

/// What `sql` is refused for.
fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &Firm, None).unwrap_err()
}

/// Whether what `sql` does has each of `wanted`, in that order.
fn has(sql: &str, wanted: &[&str]) {
    let done = does(sql);
    let mut rest = done.as_str();
    for wanted in wanted {
        let (_, after) = rest
            .split_once(wanted)
            .unwrap_or_else(|| panic!("{sql}: no {wanted} in {done}"));
        rest = after;
    }
}

/// What is wrong with the window of `sql`.
fn miswindow(sql: &str) -> Miswindow {
    let SqlError::Window { why, .. } = refused(sql) else {
        panic!("{sql}: {}", refused(sql));
    };
    why
}

#[test]
fn rows_that_are_parted_and_ordered_alike_are_so_once() {
    has(
        "SELECT name, row_number() OVER (PARTITION BY boss ORDER BY pay DESC) FROM person",
        &[
            "NodeScan(person, label=person) props=[boss, name, pay]",
            "Window(__w0 BY [person.boss] ORDER [person.pay])",
            "Project(2 columns)",
        ],
    );
    has(
        "SELECT rank() OVER w, sum(pay) OVER w, lag(pay, 1, 0) OVER (w), rank() OVER w + 1, \
         count(*) OVER (w ROWS 1 PRECEDING), max(pay) OVER (PARTITION BY boss) \
         FROM person WINDOW w AS (PARTITION BY boss ORDER BY pay) ORDER BY rank() OVER w",
        &[
            "Window(__w0, __w1, __w2, __w3 BY [person.boss] ORDER [person.pay])",
            "Window(__w4 BY [person.boss] ORDER [])",
            "Sort(1 key)",
            "Project(6 columns)",
        ],
    );
}

#[test]
fn groups_are_made_before_the_windows_over_them() {
    has(
        "SELECT boss, sum(pay), rank() OVER (ORDER BY sum(pay) DESC) AS r, \
         sum(sum(pay)) OVER () * 2 BETWEEN 1 AND count(*) \
         FROM person GROUP BY boss HAVING count(*) > 1 ORDER BY r, max(pay)",
        &[
            "Aggregate(GROUP BY [person.boss], [Max(), Sum(), CountStar()])",
            "Filter(CountStar(*) > Int64(1)) -> Project(4 columns)]",
            "Window(__w0 BY [] ORDER [__g2_2])",
            "Window(__w1 BY [] ORDER [])",
            "Sort(2 keys)",
        ],
    );
    has(
        "SELECT row_number() OVER () FROM person GROUP BY boss",
        &[
            "Aggregate(GROUP BY [person.boss], []) -> Project(1 column)]",
            "Window(",
        ],
    );
    has(
        "SELECT rank() OVER (ORDER BY count(*)) FROM person",
        &[
            "Aggregate(GROUP BY [], [CountStar()])",
            "Window(__w0 BY [] ORDER [__g1_0])",
        ],
    );
    let ungrouped = |sql: &str, column: &str| {
        let refused = refused(sql);
        let is_so =
            matches!(&refused, SqlError::UngroupedColumn { column: own, .. } if own == column);
        assert!(is_so, "{sql}: {refused}");
    };
    ungrouped(
        "SELECT boss, rank() OVER (ORDER BY pay) FROM person GROUP BY boss",
        "person.pay",
    );
    ungrouped(
        "SELECT name, sum(sum(pay)) OVER () FROM person GROUP BY boss",
        "person.name",
    );
    ungrouped(
        "SELECT sum(pay) OVER (), count(*) FROM person",
        "person.pay",
    );
}

#[test]
fn windows_come_before_what_is_made_of_all_rows() {
    has(
        "SELECT DISTINCT ON (boss) name, count(*) OVER (PARTITION BY boss) FROM person",
        &["Window(__w0 BY [person.boss] ORDER [])", "Window(__f"],
    );
    // A condition on the rows of a query with a window is asked of them after it.
    has(
        "SELECT * FROM (SELECT name, rank() OVER (ORDER BY pay) AS n FROM person) t \
         WHERE n <= 3 AND name = 'a'",
        &[
            "Window(",
            "Filter(__w1 <= Int64(3))",
            "Filter(__t0_person.name = Text(\"a\"))",
        ],
    );
    has(
        "SELECT boss FROM person WHERE EXISTS (SELECT rank() OVER () FROM person)",
        &["Window(__w1 BY [] ORDER [])", "Limit(Int64(1))"],
    );
    has(
        "SELECT (SELECT sum(pay) OVER () FROM person LIMIT 1) FROM person",
        &["OPTIONAL InlineProcedureCall", "Window("],
    );
}

#[test]
fn a_function_has_a_window_where_there_may_be_one() {
    assert_eq!(
        miswindow("SELECT rank() FROM person"),
        Miswindow::NoOver("rank".to_owned())
    );
    assert_eq!(
        miswindow("SELECT upper(name) OVER () FROM person"),
        Miswindow::NoFunction("upper".to_owned())
    );
    for (sql, place) in [
        (
            "SELECT name FROM person WHERE rank() OVER () = 1",
            Position::Where,
        ),
        (
            "SELECT p.name FROM person p JOIN person q ON rank() OVER () = 1",
            Position::JoinOn,
        ),
        (
            "SELECT boss FROM person GROUP BY boss HAVING rank() OVER () = 1",
            Position::Having,
        ),
        (
            "SELECT rank() OVER () FROM person GROUP BY 1",
            Position::GroupBy,
        ),
        (
            "SELECT boss FROM person GROUP BY boss, rank() OVER ()",
            Position::GroupBy,
        ),
        (
            "SELECT boss FROM person LIMIT rank() OVER ()",
            Position::Limit,
        ),
        ("UPDATE person SET pay = rank() OVER ()", Position::Update),
        (
            "SELECT rank() OVER (ORDER BY rank() OVER ()) FROM person",
            Position::Window,
        ),
        (
            "SELECT count(*) FILTER (WHERE rank() OVER () = 1) FROM person",
            Position::Filter,
        ),
    ] {
        assert_eq!(miswindow(sql), Miswindow::Place(Some(place)), "{sql}");
    }
    assert_eq!(
        miswindow("SELECT sum(rank() OVER ()) FROM person"),
        Miswindow::Summed
    );
    for sql in ["SELECT lag(rank() OVER ()) OVER () FROM person"] {
        assert_eq!(miswindow(sql), Miswindow::Nested, "{sql}");
    }
    for (sql, construct) in [
        (
            "SELECT count(DISTINCT pay) OVER () FROM person",
            Construct::Window,
        ),
        (
            "SELECT array_agg(pay ORDER BY pay) OVER () FROM person",
            Construct::Window,
        ),
        (
            "SELECT string_agg(name, boss) OVER () FROM person",
            Construct::Window,
        ),
        (
            "SELECT rank() FILTER (WHERE true) OVER () FROM person",
            Construct::Window,
        ),
        ("SELECT rank(1) OVER () FROM person", Construct::Function),
        (
            "SELECT nth_value(pay) OVER () FROM person",
            Construct::Function,
        ),
        (
            "SELECT lag(pay, 1, 2, 3) OVER () FROM person",
            Construct::Function,
        ),
        (
            "SELECT unnest(ARRAY[1]), rank() OVER () FROM person",
            Construct::Function,
        ),
    ] {
        let refused = refused(sql);
        let is_so =
            matches!(&refused, SqlError::Unsupported { construct: own, .. } if *own == construct);
        assert!(is_so, "{sql}: {refused}");
    }
}

#[test]
fn a_window_is_like_one_with_a_name_but_for_what_that_does_not_say() {
    let of = |windows: &str, over: &str| {
        format!("SELECT count(*) OVER {over} FROM person WINDOW {windows}")
    };
    has(
        &of(
            "v AS (PARTITION BY boss), w AS (v ORDER BY pay)",
            "(w ROWS 1 PRECEDING)",
        ),
        &["Window(__w0 BY [person.boss] ORDER [person.pay])"],
    );
    let w = || "w".to_owned();
    let framed = "w AS (ORDER BY pay ROWS 1 PRECEDING)";
    has(&of(framed, "w"), &["Window("]);
    for (windows, over, why) in [
        (framed, "(w)", Miswindow::Framed(w())),
        (
            "w AS ()",
            "(w PARTITION BY boss)",
            Miswindow::Partition(w()),
        ),
        (
            "w AS (ORDER BY pay)",
            "(w ORDER BY name)",
            Miswindow::Order(w()),
        ),
        ("w AS (), w AS ()", "w", Miswindow::Twice(w())),
    ] {
        assert_eq!(miswindow(&of(windows, over)), why, "{windows} {over}");
    }
    for (windows, over) in [
        ("w AS ()", "x"),
        ("w AS ()", "(x)"),
        ("v AS (x), x AS ()", "v"),
    ] {
        let refused = refused(&of(windows, over));
        let is_so = matches!(&refused, SqlError::NoWindow { name, .. } if name == "x");
        assert!(is_so, "{windows} {over}: {refused}");
    }
    // One that nothing is made of is read all the same.
    assert!(matches!(
        refused("SELECT name FROM person WINDOW w AS (ORDER BY nothing)"),
        SqlError::UnknownColumn { .. }
    ));
}

#[test]
fn a_frame_begins_before_it_ends() {
    let of = |window: &str| format!("SELECT count(*) OVER ({window}) FROM person");
    for frame in [
        "ROWS UNBOUNDED PRECEDING",
        "ROWS BETWEEN 2 PRECEDING AND 1 PRECEDING EXCLUDE GROUP",
        "ORDER BY pay RANGE BETWEEN 1 FOLLOWING AND UNBOUNDED FOLLOWING EXCLUDE NO OTHERS",
        "ORDER BY since RANGE BETWEEN '1 month' PRECEDING AND CURRENT ROW EXCLUDE TIES",
        "RANGE CURRENT ROW EXCLUDE CURRENT ROW",
        "ORDER BY pay, name GROUPS $1 PRECEDING",
    ] {
        has(&of(frame), &["Window("]);
    }
    for (frame, why) in [
        ("ROWS UNBOUNDED FOLLOWING", Miswindow::Endless),
        (
            "ROWS BETWEEN CURRENT ROW AND UNBOUNDED PRECEDING",
            Miswindow::Beginningless,
        ),
        ("ROWS 1 FOLLOWING", Miswindow::Passed),
        (
            "ROWS BETWEEN 1 FOLLOWING AND 1 PRECEDING",
            Miswindow::Backwards,
        ),
        (
            "ROWS BETWEEN CURRENT ROW AND 1 PRECEDING",
            Miswindow::Before,
        ),
        ("GROUPS 1 PRECEDING", Miswindow::Groups),
        ("RANGE 1 PRECEDING", Miswindow::Range),
        ("ORDER BY pay, name RANGE 1 PRECEDING", Miswindow::Range),
    ] {
        assert_eq!(miswindow(&of(frame)), why, "{frame}");
    }
    let column = refused(&of("ROWS pay PRECEDING"));
    assert!(matches!(column, SqlError::UnknownColumn { .. }), "{column}");
}
