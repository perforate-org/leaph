//! Functions that are queries: how they are declared, and what a call of one is.

#![expect(
    clippy::expect_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

mod after;
mod errors;
mod loops;
mod outermost;
mod parts;
mod reacting;
mod records;
mod rows;
mod steps;
mod writing;

use leaph_gql::ast::{Enumeration, Keyword, Statement, ValueType};
use leaph_gql::format::{FormatOptions, format_program};
use leaph_gql::parser::parse;
use leaph_gql::type_check::PropertySchema;
use leaph_sql::schema::{
    Commented, CreateFunction, Dependents, DropFunction, OnMissing, OnView, SchemaChange,
    Volatility,
};
use leaph_sql::{
    Effect, Location, Lowered, Naming, OnNull, Parsed, Place, Placed, Routine, Row, Rows, SqlError,
    Verb, View, Views,
};

fn int() -> ValueType {
    ValueType::Int32 {
        keyword: Keyword::new("INT32"),
    }
}

const TEXT: ValueType = ValueType::String {
    min_length: None,
    max_length: None,
};

/// `t(id int, name text)`, and `log` with the same
struct Tables;

impl PropertySchema for Tables {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels != ["t"] && labels != ["log"] {
            return Vec::new();
        }
        vec![
            ("id".to_owned(), int(), false),
            ("name".to_owned(), TEXT, false),
        ]
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["t".to_owned(), "log".to_owned()]
    }

    fn node_unique_keys(&self, label: &str) -> Vec<Vec<String>> {
        let keys = (label == "log").then(|| vec!["id".to_owned()]);
        keys.into_iter().collect()
    }

    fn edge_property_types(&self, _: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

/// The functions that statements have declared, in the schemas `public` and `s`.
#[derive(Default)]
struct Host {
    routines: Vec<Routine>,
}

impl Views for Host {
    fn view(&self, name: &str) -> Option<View> {
        let of = |query: &str| View::new(query.to_owned(), vec!["x".to_owned()]);
        (name == "doubled").then(|| of("SELECT twice(id) FROM t"))
    }

    fn enumeration(&self, _: &str) -> Option<Enumeration> {
        None
    }

    fn routines(&self, name: &str) -> Vec<Routine> {
        let all = self.routines.iter();
        all.filter(|one| one.name() == name).cloned().collect()
    }

    fn columns(&self, table: &str) -> Option<Vec<(String, ValueType)>> {
        let columns = Tables.node_property_types(&[table.to_owned()]);
        let columns = columns.into_iter().map(|(name, of, _)| (name, of));
        Some(columns.collect::<Vec<_>>()).filter(|columns| !columns.is_empty())
    }

    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        match schema {
            None if naming == Naming::Called && name == "only_in_s" => {
                Place::Host(Placed::within("s", name))
            }
            None | Some("public") => Place::Host(Placed::own(name)),
            Some("s") => Place::Host(Placed::within("s", name)),
            Some(_) => Place::Nowhere,
        }
    }
}

impl Host {
    /// One that each of these has declared its function to.
    fn of(declared: &[&str]) -> Self {
        let mut host = Self::default();
        for sql in declared {
            let routine = host.declared(sql).routine().clone();
            host.routines.push(routine);
        }
        host
    }

    fn lowered(&self, sql: &str) -> Result<Lowered, SqlError> {
        Parsed::with_views(sql, self)?.lower(&Tables)
    }

    fn declared(&self, sql: &str) -> CreateFunction {
        match self.lowered(sql) {
            Ok(Lowered::Schema(SchemaChange::CreateFunction(create))) => create,
            other => panic!("{sql}: {other:?}"),
        }
    }

    fn refused(&self, sql: &str) -> String {
        match self.lowered(sql) {
            Err(error) => error.to_string(),
            Ok(done) => panic!("{sql}: {done:?}"),
        }
    }

    /// `sql` in GQL, on one line.
    fn gql(&self, sql: &str) -> String {
        let lowered = self.lowered(sql);
        let Ok(Lowered::Gql { statement, .. }) = lowered else {
            panic!("{sql}: {lowered:?}");
        };
        printed(statement)
    }

    /// What the one column of `SELECT {sql} FROM t` is in GQL.
    fn value(&self, sql: &str) -> String {
        let told = self.gql(&format!("SELECT {sql} AS x FROM t"));
        let (_, after) = told.split_once("RETURN ").expect("a result");
        let (value, _) = after.rsplit_once(" AS ").expect("a name");
        value.to_owned()
    }
}

/// `statement` on one line.
fn printed(statement: Statement) -> String {
    let mut program = parse("RETURN 1").expect("a program");
    if let Some(body) = &mut program.transaction_activity.as_mut().expect("one").body {
        body.first = statement;
    }
    let told = format_program(&program, &FormatOptions::default()).expect("GQL has it");
    told.split_whitespace().collect::<Vec<_>>().join(" ")
}

const TWICE: &str =
    "CREATE FUNCTION twice(a int) RETURNS int LANGUAGE sql IMMUTABLE AS $$ SELECT a + a $$";

#[test]
fn a_call_is_what_the_function_makes_of_its_values() {
    let host = Host::of(&[TWICE]);
    for (sql, told) in [
        ("twice(id)", "CAST(t.id + t.id AS INT32)"),
        ("twice(a => id)", "CAST(t.id + t.id AS INT32)"),
        ("public.twice(id)", "CAST(t.id + t.id AS INT32)"),
        (
            "twice($1)",
            "CAST(CAST($1 AS INT32) + CAST($1 AS INT32) AS INT32)",
        ),
        // What has to be computed is once.
        (
            "twice(id * 7)",
            "LET __f0_0 = CAST(t.id * 7 AS INT32) IN CAST(__f0_0 + __f0_0 AS INT32) END",
        ),
        (
            "twice(twice(id + 1))",
            "LET __f1_0 = CAST(LET __f0_0 = CAST(t.id + 1 AS INT32) \
             IN CAST(__f0_0 + __f0_0 AS INT32) END AS INT32) \
             IN CAST(__f1_0 + __f1_0 AS INT32) END",
        ),
    ] {
        assert_eq!(host.value(sql), told, "{sql}");
    }
    assert_eq!(
        host.gql("SELECT name FROM t WHERE id = twice(id)"),
        "MATCH (t:t) WHERE t.id = CAST(t.id + t.id AS INT32) RETURN t.name AS name"
    );
    assert_eq!(
        host.gql("SELECT twice(sum(id)::int) FROM t GROUP BY name"),
        "MATCH (t:t) RETURN LET __f0_0 = CAST(SUM(t.id) AS INT32) \
         IN CAST(__f0_0 + __f0_0 AS INT32) END AS twice GROUP BY t.name"
    );
    assert!(
        host.gql("SELECT x FROM doubled")
            .contains("CAST(__t0_t.id + __t0_t.id AS INT32)")
    );
}

#[test]
fn a_function_that_reads_a_table_gives_its_first_row() {
    let host = Host::of(&[
        "CREATE FUNCTION named(a int, b text = 'x') RETURNS text STABLE LANGUAGE sql \
         AS 'SELECT name || b FROM t WHERE id = a ORDER BY id'",
        "CREATE FUNCTION most() RETURNS int LANGUAGE sql AS 'SELECT max(id) FROM t;'",
        "CREATE FUNCTION any_of(a int) RETURNS int LANGUAGE sql \
         AS 'SELECT id FROM t WHERE id > any_of.a LIMIT 2'",
    ]);
    let asked = |given: &str| {
        format!(
            "OPTIONAL CALL {{ MATCH (__t0_t:t) WHERE __t0_t.id = {given} RETURN \
             CAST(__t0_t.name || CAST('x' AS STRING) AS STRING) AS __q0_0 \
             ORDER BY __t0_t.id LIMIT 1 }} RETURN __q0_0 AS named"
        )
    };
    assert_eq!(
        host.gql("SELECT named(id) FROM t"),
        format!("MATCH (t:t) {}", asked("t.id"))
    );
    // It is asked before the row is there, so that what it is given is written where it reads it.
    assert_eq!(
        host.gql("SELECT named(id + 1) FROM t"),
        format!("MATCH (t:t) {}", asked("CAST(t.id + 1 AS INT32)"))
    );
    let of_groups = host.gql("SELECT named(sum(id)::int) FROM t GROUP BY name");
    assert!(
        of_groups.contains("WHERE __t1_t.id = __g0_0"),
        "{of_groups}"
    );
    assert_eq!(host.gql("SELECT most()").matches("MATCH").count(), 1);
    let some = host.gql("SELECT any_of(3)");
    assert_eq!(some.matches("LIMIT 1").count(), 1, "{some}");
    assert!(some.contains("__t0_t.id > CAST(3 AS INT32)"), "{some}");
}

#[test]
fn a_column_goes_before_a_value_of_its_name() {
    let host = Host::of(&[
        "CREATE FUNCTION of(id int) RETURNS text LANGUAGE sql AS 'SELECT name FROM t WHERE id = $1'",
        "CREATE FUNCTION all_of(id int) RETURNS text LANGUAGE sql \
         AS 'SELECT name FROM t WHERE t.id = id'",
    ]);
    let of = host.gql("SELECT of(5)");
    assert!(of.contains("__t0_t.id = CAST(5 AS INT32)"), "{of}");
    let all = host.gql("SELECT all_of(5)");
    assert!(all.contains("__t0_t.id = __t0_t.id"), "{all}");
}

#[test]
fn what_is_given_says_which_of_several_functions_is_called() {
    let host = Host::of(&[
        "CREATE FUNCTION f(a int) RETURNS text LANGUAGE sql RETURN 'integer'",
        "CREATE FUNCTION f(a float8) RETURNS text LANGUAGE sql RETURN 'double'",
        "CREATE FUNCTION f(a text) RETURNS text LANGUAGE sql RETURN 'text'",
        "CREATE FUNCTION f(a int, b date) RETURNS text LANGUAGE sql RETURN 'date'",
        "CREATE FUNCTION f(a int, b timestamptz) RETURNS text LANGUAGE sql RETURN 'moment'",
        "CREATE FUNCTION g(a int, b bigint) RETURNS text LANGUAGE sql RETURN 1",
        "CREATE FUNCTION g(a bigint, b int) RETURNS text LANGUAGE sql RETURN 2",
        "CREATE FUNCTION h(a int, b int = 1, c int = 2) RETURNS int LANGUAGE sql RETURN a+b*c",
    ]);
    for (sql, told) in [
        ("f(id)", "integer"),
        ("f(id::bigint)", "double"),
        ("f(1.5)", "double"),
        ("f(name)", "text"),
        ("f('a')", "text"),
        ("f(name::varchar(3))", "text"),
        ("f(id, now()::date)", "date"),
        ("f(id, now()::timestamp)", "moment"),
    ] {
        assert!(host.value(sql).contains(told), "{sql}: {}", host.value(sql));
    }
    assert_eq!(
        host.value("h(id, c => 7)"),
        "CAST(t.id + CAST(CAST(1 AS INT32) * CAST(7 AS INT32) AS INT32) AS INT32)"
    );
    for (sql, why) in [
        ("g(1, 2)", "function g(integer, integer) is not unique"),
        ("f(true)", "function f(boolean) does not exist"),
        ("f()", "function f() does not exist"),
        (
            "f(1, 2, 3)",
            "function f(integer, integer, integer) does not exist",
        ),
        ("h(1.5)", "function h(numeric) does not exist"),
        (
            "h(1, 2, b => 3)",
            "function h(integer, integer, integer) does not exist",
        ),
        (
            "h(1, d => 3)",
            "function h(integer, integer) does not exist",
        ),
        ("h(a => 1, 3)", "syntax error at or near \"3\""),
        ("i(1)", "function i(integer) does not exist"),
        ("i(a => 1)", "function i(integer) does not exist"),
        (
            "s.i(1, b => 'a')",
            "function s.i(integer, unknown) does not exist",
        ),
    ] {
        assert_eq!(host.refused(&format!("SELECT {sql}")), why, "{sql}");
    }
}

#[test]
fn a_strict_function_makes_null_of_null() {
    for strict in ["STRICT", "RETURNS NULL ON NULL INPUT"] {
        let sql = format!(
            "{} {strict}",
            TWICE.replace("$$ SELECT a + a $$", "'SELECT 1'")
        );
        let host = Host::of(&[&sql]);
        assert_eq!(
            host.value("twice(id)"),
            "CASE WHEN t.id IS NULL THEN NULL ELSE CAST(1 AS INT32) END"
        );
        assert_eq!(host.declared(&sql).routine().on_null(), OnNull::Null);
    }
    let called = format!("{TWICE} CALLED ON NULL INPUT");
    let routine = Host::default().declared(&called);
    assert_eq!(routine.routine().on_null(), OnNull::Called);
}

#[test]
fn a_declaration_says_what_the_host_is_to_keep() {
    let host = Host::of(&["CREATE FUNCTION s.one() RETURNS int LANGUAGE sql RETURN 1"]);
    let create = host.declared(
        "CREATE OR REPLACE FUNCTION s.f(a int, b date = now()::date, double precision = .5) \
         RETURNS text LANGUAGE sql STABLE PARALLEL SAFE COST 10 SECURITY INVOKER \
         AS $f$ SELECT s.one()::text FROM s.u, t $f$",
    );
    let routine = create.routine();
    assert_eq!(routine.name(), "s.f");
    assert_eq!(routine.returns(), &TEXT.into());
    assert_eq!(routine.query(), "SELECT s.one()::text FROM s.u, t");
    assert_eq!(create.written(), " SELECT s.one()::text FROM s.u, t ");
    assert_eq!(create.volatility(), Volatility::Stable);
    assert_eq!(create.there(), OnView::Replace);
    let params = routine.params().iter();
    let params: Vec<_> = params.map(|one| (one.name(), one.default())).collect();
    assert_eq!(
        params,
        [
            (Some("a"), None),
            (Some("b"), Some("now()::date")),
            (None, Some(".5"))
        ]
    );
    assert_eq!(
        routine.params().first().map(leaph_sql::Param::value_type),
        Some(&int())
    );

    let create = host.declared("CREATE FUNCTION f(a int) RETURNS int RETURN s.one() + $1");
    assert_eq!(create.routine().query(), "SELECT s.one() + $1");
    assert_eq!(create.written(), "RETURN s.one() + $1");
    assert_eq!(create.volatility(), Volatility::Volatile);
    assert_eq!(create.there(), OnView::Refuse);

    let create = "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS 'SELECT s.one() FROM t'";
    let parsed = Parsed::with_views(create, &host).expect("a function");
    assert_eq!(parsed.verb(), Verb::CreateFunction);
    assert_eq!(parsed.verb().to_string(), "CREATE FUNCTION");
    assert_eq!(parsed.effect(), Effect::Defines);
    assert!(!parsed.returns());
    assert_eq!(parsed.mentions().routines().collect::<Vec<_>>(), ["s.one"]);
    assert_eq!(parsed.mentions().tables().collect::<Vec<_>>(), ["t"]);
}

#[test]
fn a_statement_says_which_functions_it_calls() {
    let host = Host::of(&[
        TWICE,
        "CREATE FUNCTION named(a int) RETURNS text LANGUAGE sql \
         AS 'SELECT name FROM t WHERE id = twice(a)'",
    ]);
    let sql = "SELECT named(1), 'twice(1)'";
    let parsed = Parsed::with_views(sql, &host).expect("a query");
    let routines: Vec<_> = parsed.mentions().routines().collect();
    assert_eq!(routines, ["named", "twice"]);
    assert_eq!(parsed.mentions().tables().collect::<Vec<_>>(), ["t"]);
    assert!(parsed.mentions().has_column("name"));
    assert!(!parsed.mentions().has_column("other"));
    let all = "CREATE FUNCTION all_of() RETURNS int LANGUAGE sql \
               AS 'SELECT 1 FROM (SELECT * FROM t) AS u'";
    let reads = Parsed::with_views("SELECT all_of()", &Host::of(&[all])).expect("a query");
    assert!(reads.mentions().has_column("other"));
    assert_eq!(
        parsed.mentions().qualified(sql),
        "SELECT public.named(1), 'twice(1)'"
    );

    // Whoever knows of none hears of all that may be its own.
    let other = "SELECT lower(named(a => 1)), s.named(2), make_interval(days => 2), x FROM named";
    let unheard = Parsed::with_views(other, &Host::default()).expect("a query");
    let called: Vec<_> = unheard.mentions().routines().collect();
    assert_eq!(called, ["named", "s.named"]);
}

#[test]
fn a_function_is_looked_for_among_functions() {
    let host = Host::of(&["CREATE FUNCTION s.only_in_s() RETURNS int RETURN 1"]);
    let sql = "SELECT only_in_s() FROM only_in_s";
    let parsed = Parsed::with_views(sql, &host).expect("a query");
    assert_eq!(
        parsed.mentions().routines().collect::<Vec<_>>(),
        ["s.only_in_s"]
    );
    assert_eq!(
        parsed.mentions().tables().collect::<Vec<_>>(),
        ["only_in_s"]
    );
    assert_eq!(
        parsed.mentions().qualified(sql),
        "SELECT s.only_in_s() FROM public.only_in_s"
    );
}

#[test]
fn a_function_is_dropped_by_what_it_takes() {
    let of = |sql: &str| -> DropFunction {
        match Host::default().lowered(sql) {
            Ok(Lowered::Schema(SchemaChange::DropFunction(drop))) => drop,
            other => panic!("{sql}: {other:?}"),
        }
    };
    let drop = of("DROP FUNCTION IF EXISTS f(a int, text), s.g, h() CASCADE");
    let functions = drop.functions().iter();
    let functions: Vec<_> = functions.map(|one| (one.name(), one.takes())).collect();
    assert_eq!(
        functions,
        [
            ("f", Some([int(), TEXT].as_slice())),
            ("s.g", None),
            ("h", Some([].as_slice())),
        ]
    );
    assert_eq!(drop.missing(), OnMissing::Ignore);
    assert_eq!(drop.dependents(), Dependents::Drop);
    let drop = of("DROP FUNCTION f");
    assert_eq!(drop.missing(), OnMissing::Refuse);
    assert_eq!(drop.dependents(), Dependents::Refuse);
}

#[test]
fn what_is_given_as_a_text_has_to_say_a_value_of_what_is_taken() {
    let host =
        Host::of(&["CREATE FUNCTION f(a int, b int) RETURNS int LANGUAGE sql AS 'SELECT b'"]);
    for (sql, column) in [("SELECT f('x', 2)", 10), ("SELECT f(2, 'x')", 13)] {
        let error = host.lowered(sql).expect_err("refused");
        let told = "invalid input syntax for type integer: \"x\"";
        assert_eq!(error.to_string(), told, "{sql}");
        assert_eq!(error.at().map(Location::column), Some(column), "{sql}");
    }
}

#[test]
fn a_comment_may_be_on_a_function() {
    for (named, takes) in [
        ("f(a int, text)", Some(vec![int(), TEXT])),
        ("s.f", None),
        ("f()", Some(Vec::new())),
    ] {
        let sql = format!("COMMENT ON FUNCTION {named} IS 'what'");
        let Ok(Lowered::Schema(SchemaChange::Comment(comment))) = Host::default().lowered(&sql)
        else {
            panic!("{sql}");
        };
        let Commented::Function(of) = comment.on() else {
            panic!("{sql}");
        };
        let name = named.split_once('(').map_or(named, |(name, _)| name);
        assert_eq!((of.name(), of.takes()), (name, takes.as_deref()));
    }
}

#[test]
fn what_no_function_can_be_is_refused() {
    let host = Host::of(&[TWICE]);
    let mismatch = "return type mismatch in function declared to return";
    for (rest, why) in [
        ("() RETURNS int LANGUAGE sql", "no function body specified"),
        ("() RETURNS int AS 'SELECT 1'", "no language specified"),
        (
            "() RETURNS int surely",
            "syntax error at or near \"surely\"",
        ),
        (
            "(a int = true) RETURNS int RETURN 1",
            "argument of DEFAULT must be type integer, not type boolean",
        ),
        (
            "(a int = sum(1)) RETURNS int RETURN 1",
            "aggregate functions are not allowed in DEFAULT expressions",
        ),
        (
            "(a int = (SELECT 1)) RETURNS int RETURN 1",
            "cannot use subquery in DEFAULT expression",
        ),
        ("() RETURNS int RETURN 'x'", &format!("{mismatch} integer")),
        ("() RETURNS int RETURN null", &format!("{mismatch} integer")),
        (
            "() RETURNS int LANGUAGE c AS 'x'",
            "language \"c\" does not exist",
        ),
        (
            "() RETURNS int LANGUAGE sql STABLE VOLATILE AS 'SELECT 1'",
            "conflicting or redundant options",
        ),
        (
            "(a int, a text) RETURNS int RETURN 1",
            "parameter name \"a\" used more than once",
        ),
        (
            "(a int = 1, b text) RETURNS int RETURN 1",
            "input parameters after one with a default value must also have defaults",
        ),
        ("(a int) RETURNS int RETURN $2", "there is no parameter $2"),
        ("(a int) RETURNS int RETURN $0", "there is no parameter $0"),
        (
            "(a int) RETURNS int RETURN b",
            "column \"b\" does not exist",
        ),
        (
            "() RETURNS SETOF int LANGUAGE sql AS 'SELECT * FROM nothing(1)'",
            "function nothing(integer) does not exist",
        ),
        (
            "(a int) RETURNS int LANGUAGE sql AS 'SELECT 1, 2'",
            &format!("{mismatch} integer"),
        ),
        (
            "(a int) RETURNS date LANGUAGE sql AS 'SELECT a'",
            &format!("{mismatch} date"),
        ),
        (
            "() RETURNS int LANGUAGE sql AS 'SELECT 1 1'",
            "syntax error at or near \"1\"",
        ),
        (
            "() RETURNS int RETURN nothing(1)",
            "function nothing(integer) does not exist",
        ),
    ] {
        assert_eq!(
            host.refused(&format!("CREATE FUNCTION f{rest}")),
            why,
            "{rest}"
        );
    }
    for rest in [
        "f() RETURNS void LANGUAGE sql AS 'SELECT 1'",
        "f() RETURNS SETOF record LANGUAGE sql AS 'SELECT 1'",
        "f(OUT a int) RETURNS int LANGUAGE sql AS 'SELECT 1'",
        "f() RETURNS int SECURITY DEFINER LANGUAGE sql AS 'SELECT 1'",
        "f() RETURNS int LANGUAGE sql AS 'INSERT INTO t VALUES (1)'",
        "f() RETURNS int LANGUAGE sql AS 'SELECT 1; SELECT 2'",
        "f() RETURNS int LANGUAGE sql AS 'SELECT * FROM t'",
        "f() RETURNS int LANGUAGE sql AS 'SELECT count(*)'",
        "f() RETURNS int LANGUAGE sql AS 'SELECT id FROM t LIMIT 1 + 1'",
        // A call of it would be one of the function that there is.
        "lower(a text) RETURNS text RETURN a",
    ] {
        let why = host.refused(&format!("CREATE FUNCTION {rest}"));
        assert!(why.contains("not supported yet"), "{rest}: {why}");
    }
}

#[test]
fn what_is_wrong_in_a_body_is_told_of_where_it_is() {
    let at = |sql: &str| {
        let error = Host::default().lowered(sql).expect_err("refused");
        let at = error.at().expect("somewhere");
        (at.line(), at.column())
    };
    let sql = "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $$SELECT a$$";
    assert_eq!(at(sql), (1, 58));
    let sql = "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $b$\nSELECT\n  a $b$";
    assert_eq!(at(sql), (3, 3));
    assert_eq!(at("CREATE FUNCTION f() RETURNS int RETURN a"), (1, 40));
    for (body, column) in [
        ("SELECT $2", 60),
        ("SELECT $2 + 1", 60),
        ("selec 1", 53),
        ("SELECT 1 FROM", 66),
    ] {
        let sql = format!("CREATE FUNCTION f(int) RETURNS int LANGUAGE sql AS '{body}'");
        assert_eq!(at(&sql), (1, column), "{body}");
    }
}

#[test]
fn functions_that_call_each_other_come_to_an_end() {
    let mut host = Host::of(&[TWICE]);
    let twice = host
        .declared(&TWICE.replace("a + a", "twice(a)"))
        .routine()
        .clone();
    host.routines = vec![twice];
    let why = host.refused("SELECT twice(1)");
    assert!(why.contains("too deep"), "{why}");

    // Each calls the one before it twice.
    let mut host = Host::of(&["CREATE FUNCTION f0(a int) RETURNS int RETURN a"]);
    for n in 1..25 {
        let sql = format!(
            "CREATE FUNCTION f{n}(a int) RETURNS int RETURN f{0}(a) + f{0}(a + 1)",
            n - 1
        );
        let Ok(Lowered::Schema(SchemaChange::CreateFunction(create))) = host.lowered(&sql) else {
            assert!(host.refused(&sql).contains("too deep"));
            return;
        };
        host.routines.push(create.routine().clone());
    }
    panic!("there are too many");
}

#[test]
fn a_rule_of_a_table_may_call_a_function() {
    let host = Host::of(&[TWICE]);
    for sql in [
        "CREATE TABLE u (a int CHECK (twice(a) > 3))",
        "CREATE TABLE u (a int DEFAULT twice(3))",
        "CREATE INDEX i ON t (twice(id))",
        "CREATE VIEW v AS SELECT twice(id) FROM t",
    ] {
        let lowered = host
            .lowered(sql)
            .unwrap_or_else(|why| panic!("{sql}: {why}"));
        assert!(matches!(lowered, Lowered::Schema(_)), "{sql}");
    }
}

/// What gives rows: the rows of a table, rows of columns of its own, and values.
const ROWS: &[&str] = &[
    "CREATE FUNCTION above(low int) RETURNS SETOF t STABLE LANGUAGE sql \
     AS 'SELECT * FROM t WHERE id > low ORDER BY id'",
    "CREATE FUNCTION pairs(a int, b text = 'x') RETURNS TABLE (n bigint, said text) \
     LANGUAGE sql AS 'SELECT id, name || b FROM t WHERE id = a'",
    "CREATE FUNCTION ids() RETURNS SETOF int LANGUAGE sql AS 'SELECT id FROM t'",
    "CREATE FUNCTION upto(n int) RETURNS TABLE (m int) STRICT LANGUAGE sql \
     AS 'SELECT generate_series(1, n)'",
    "CREATE FUNCTION first(a int) RETURNS t LANGUAGE sql AS 'SELECT * FROM t WHERE id = a'",
    "CREATE FUNCTION twice(a int) RETURNS int LANGUAGE sql AS 'SELECT a + a'",
    "CREATE FUNCTION two(a int) RETURNS SETOF int LANGUAGE sql AS 'VALUES (a), (2)'",
];

#[test]
fn a_function_that_gives_rows_is_read_as_a_table() {
    let host = Host::of(ROWS);
    for (sql, expected) in [
        (
            "SELECT name FROM above(3) WHERE id = 4",
            "CALL { MATCH (__t0_t:t) WHERE __t0_t.id > CAST(3 AS INT32) \
             RETURN __t0_t.id AS __d0_0, __t0_t.name AS __d0_1 ORDER BY __d0_0 } \
             FILTER WHERE __d0_0 = 4 RETURN __d0_1 AS name",
        ),
        // It may be given what the tables before it hold.
        (
            "SELECT a.name, b.id FROM t a, above(a.id) b",
            "MATCH (a:t) CALL { MATCH (__t0_t:t) WHERE __t0_t.id > a.id \
             RETURN __t0_t.id AS __d0_0, __t0_t.name AS __d0_1 ORDER BY __d0_0 } \
             RETURN a.name AS name, __d0_0 AS id",
        ),
        // A column is of the type that is declared, and is called as is asked.
        (
            "SELECT * FROM pairs(1)",
            "CALL { MATCH (__t0_t:t) WHERE __t0_t.id = CAST(1 AS INT32) \
             RETURN __t0_t.id AS __d0_0, __t0_t.name || CAST('x' AS STRING) AS __d0_1 } \
             RETURN CAST(__d0_0 AS INT64) AS n, __d0_1 AS said",
        ),
        (
            "SELECT p.y FROM pairs(1, 'z') AS p(x, y)",
            "CALL { MATCH (__t0_t:t) WHERE __t0_t.id = CAST(1 AS INT32) \
             RETURN __t0_t.id AS __d0_0, __t0_t.name || CAST('z' AS STRING) AS __d0_1 } \
             RETURN __d0_1 AS y",
        ),
        // A column of values goes by the name of the function, or by what it is called.
        (
            "SELECT ids.ids FROM public.ids()",
            "CALL { MATCH (__t0_t:t) RETURN CAST(__t0_t.id AS INT32) AS __d0_0 } \
             RETURN __d0_0 AS ids",
        ),
        (
            "SELECT i FROM ids() i",
            "CALL { MATCH (__t0_t:t) RETURN CAST(__t0_t.id AS INT32) AS __d0_0 } \
             RETURN __d0_0 AS i",
        ),
        // One that is strict gives no rows for what is null.
        (
            "SELECT * FROM upto($1)",
            "CALL { FILTER WHERE NOT CAST($1 AS INT32) IS NULL \
             CALL { FOR __d1 IN generate_series(1, CAST($1 AS INT32)) LET __d1_0 = __d1 \
             RETURN CAST(__d1_0 AS INT32) AS __d0_0 } RETURN __d0_0 AS __d0_0 } \
             RETURN __d0_0 AS m",
        ),
        // One that gives a row gives one in any case, and no more than one.
        (
            "SELECT * FROM first(3)",
            "OPTIONAL CALL { CALL { MATCH (__t0_t:t) WHERE __t0_t.id = CAST(3 AS INT32) \
             RETURN __t0_t.id AS __d0_0, __t0_t.name AS __d0_1 LIMIT 1 } \
             RETURN __d0_0 AS __d0_0, __d0_1 AS __d0_1 } RETURN __d0_0 AS id, __d0_1 AS name",
        ),
        (
            "SELECT * FROM twice(3)",
            "OPTIONAL CALL { CALL { \
             RETURN CAST(CAST(3 AS INT32) + CAST(3 AS INT32) AS INT32) AS __d0_0 } \
             RETURN __d0_0 AS __d0_0 } RETURN __d0_0 AS twice",
        ),
        (
            "SELECT * FROM two(1)",
            "CALL { FOR __d1 IN [{column1: CAST(1 AS INT32)}, {column1: 2}] \
             RETURN __d1.column1 AS __d0_0 } RETURN __d0_0 AS two",
        ),
    ] {
        assert_eq!(host.gql(sql), expected, "{sql}");
    }
}

#[test]
fn what_is_given_to_rows_is_worked_out_once() {
    let host = Host::of(ROWS);
    let told = host.gql("SELECT b.id FROM t a LEFT JOIN LATERAL above(a.id + 1) b ON true");
    let once = "LET __d0_f0 = CAST(a.id + 1 AS INT32)";
    assert_eq!(told.matches("a.id + 1").count(), 1, "{told}");
    assert!(told.contains(once) && told.contains("> __d0_f0"), "{told}");
    let told = host.gql("SELECT * FROM twice((SELECT max(id) FROM t))");
    assert_eq!(told.matches("MAX(").count(), 1, "{told}");
}

#[test]
fn a_set_of_values_may_be_selected() {
    let host = Host::of(ROWS);
    assert_eq!(
        host.gql("SELECT ids()"),
        "CALL { CALL { MATCH (__t0_t:t) RETURN CAST(__t0_t.id AS INT32) AS __q0_0 } \
         RETURN array_agg_finalfn(COLLECT_LIST([__q0_0])) AS __q0 } \
         FOR __d1 IN COALESCE(__q0, []) LET __d1_0 = __d1 RETURN __d1_0 AS ids"
    );
    let told = host.gql("SELECT id, upto(id) FROM t");
    let strict = "IN CASE WHEN t.id IS NULL THEN NULL ELSE COALESCE(__q0, []) END";
    assert!(told.contains(strict), "{told}");
    // Rows of several columns are read as a table alone, and no set is a value.
    for sql in ["SELECT above(1)", "SELECT 1 WHERE ids() = 1"] {
        let refused = host.refused(sql);
        assert!(refused.contains("not supported yet"), "{sql}: {refused}");
    }
    for (sql, said) in [
        (
            "SELECT * FROM above(1, 2)",
            "function above(integer, integer) does not exist",
        ),
        (
            "SELECT * FROM s.above(1)",
            "function s.above(integer) does not exist",
        ),
    ] {
        assert_eq!(host.refused(sql), said, "{sql}");
    }
}

#[test]
fn what_gives_rows_says_which() {
    let host = Host::of(&[]);
    let declared = |sql: &str| {
        let returns = host.declared(sql).routine().returns().clone();
        (returns.row().clone(), returns.rows())
    };
    let big = ValueType::Int64 {
        keyword: Keyword::new("INT64"),
    };
    let columns = vec![("n".to_owned(), big), ("said".to_owned(), TEXT)];
    assert_eq!(declared(ROWS[0]), (Row::Table("t".to_owned()), Rows::All));
    assert_eq!(declared(ROWS[1]), (Row::Columns(columns), Rows::All));
    assert_eq!(declared(ROWS[2]), (Row::Value(int()), Rows::All));
    assert_eq!(declared(ROWS[4]), (Row::Table("t".to_owned()), Rows::First));
}

#[test]
fn a_body_gives_the_rows_that_are_declared() {
    let host = Host::of(&[]);
    for (rest, said) in [
        ("TABLE (a int, b text) LANGUAGE sql AS 'SELECT 1'", "record"),
        (
            "TABLE (a int, b text) LANGUAGE sql AS 'SELECT 1, name, 2 FROM t'",
            "record",
        ),
        ("SETOF t LANGUAGE sql AS 'SELECT name, id FROM t'", "t"),
        ("t LANGUAGE sql AS 'SELECT id FROM t'", "t"),
        ("SETOF int LANGUAGE sql AS 'SELECT name FROM t'", "integer"),
        (
            "SETOF int LANGUAGE sql AS 'SELECT id, id FROM t'",
            "integer",
        ),
    ] {
        let sql = format!("CREATE FUNCTION f() RETURNS {rest}");
        let refused = host.refused(&sql);
        let expected = format!("return type mismatch in function declared to return {said}");
        assert_eq!(refused, expected, "{sql}");
    }
    let refused = host.refused("CREATE FUNCTION f() RETURNS SETOF nope LANGUAGE sql AS 'SELECT 1'");
    assert_eq!(refused, "type \"nope\" does not exist");
}

#[test]
fn the_rows_of_a_function_may_be_numbered() {
    let host = Host::of(ROWS);
    for (sql, same) in [
        (
            "SELECT * FROM ids() WITH ORDINALITY",
            "SELECT ids, ordinality FROM \
             (SELECT *, row_number() OVER () AS ordinality FROM ids()) AS ids",
        ),
        (
            "SELECT i, ordinality FROM ids() WITH ORDINALITY i",
            "SELECT i, ordinality FROM \
             (SELECT *, row_number() OVER () AS ordinality FROM ids() AS i) AS i",
        ),
        (
            "SELECT t.id, p.b FROM t, pairs(t.id) WITH ORDINALITY AS p(a, b, n) WHERE n = 1",
            "SELECT t.id, p.b FROM t, LATERAL \
             (SELECT *, row_number() OVER () AS ordinality FROM pairs(t.id) AS p) \
             AS p(a, b, n) WHERE n = 1",
        ),
    ] {
        let [sql, same] = [sql, same].map(|sql| match host.lowered(sql) {
            Ok(Lowered::Gql { statement, .. }) => format!("{statement:?}"),
            other => panic!("{sql}: {other:?}"),
        });
        assert_eq!(sql, same);
    }
}

/// What reads a statement to know what it names, and takes any type for an enumerated one.
struct Any;

impl Views for Any {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, name: &str) -> Option<Enumeration> {
        Some(Enumeration::new(name.to_owned(), Vec::new()))
    }
}

#[test]
fn what_gives_a_row_is_read_by_who_does_not_know_its_type() {
    let sql = "CREATE FUNCTION f() RETURNS t LANGUAGE sql AS 'SELECT * FROM t'";
    assert!(Parsed::with_views(sql, &Any).is_ok());
}
