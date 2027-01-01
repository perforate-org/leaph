//! The joins that keep the rows of the right, or of both sides, and those of several tables
//! together: each is a query of GQL.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{Keyword, Statement, ValueType};
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema};
use leaph_sql::{Lowered, SqlError};

/// `person(name, age)`, `city(name, size)` and the edges `lives_in(since)` from the one to the
/// other.
struct Places;

impl PropertySchema for Places {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let of = |own: &str| {
            let text = ValueType::String {
                min_length: None,
                max_length: None,
            };
            vec![("name".to_owned(), text, false), number(own)]
        };
        match labels {
            [label] if label == "person" => of("age"),
            [label] if label == "city" => of("size"),
            _ => Vec::new(),
        }
    }

    fn node_labels(&self) -> Vec<String> {
        vec!["person".to_owned(), "city".to_owned()]
    }

    fn edge_labels(&self) -> Vec<String> {
        vec!["lives_in".to_owned()]
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        let is_known = label == "lives_in";
        is_known.then(|| number("since")).into_iter().collect()
    }

    fn edge_endpoint_types(&self, _label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        vec![(vec!["person".to_owned()], vec!["city".to_owned()])]
    }
}

/// The column `name` of whole numbers.
fn number(name: &str) -> (String, ValueType, bool) {
    let keyword = Keyword::new("INT64");
    (name.to_owned(), ValueType::Int64 { keyword }, false)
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

/// The plan of `statement`, of which nothing is to be warned.
fn planned(statement: &Statement, of: &str) -> PhysicalPlan {
    let plan = build_statement_plan_with_schema(statement, None, &Places).unwrap();
    let warnings = &plan.diagnostics().type_warnings;
    assert!(warnings.is_empty(), "{of}: {warnings:?}");
    plan
}

/// `sql` does what `gql` does.
fn same(sql: &str, gql: &str) {
    let statement = match leaph_sql::lower(sql, &Places) {
        Ok(Lowered::Gql { statement, .. }) => statement,
        other => panic!("{sql}: {other:?}"),
    };
    let program = leaph_gql::parser::parse(gql).unwrap_or_else(|error| panic!("{gql}: {error}"));
    let parsed = program.transaction_activity.unwrap().body.unwrap().first;
    let (from_sql, from_gql) = (planned(&statement, sql), planned(&parsed, gql));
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

/// Why `sql` is refused.
fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &Places, None).unwrap_err()
}

/// The columns that `sql` returns.
fn columns(sql: &str) -> Vec<String> {
    match leaph_sql::lower(sql, &Places) {
        Ok(Lowered::Gql { columns, .. }) => columns,
        other => panic!("{sql}: {other:?}"),
    }
}

#[test]
fn a_right_join_is_a_left_join_of_the_other() {
    same(
        "SELECT p.age, c.size FROM person p RIGHT JOIN city c ON p.name = c.name WHERE c.size > 1",
        "MATCH (c:city) WHERE c.size > 1 OPTIONAL MATCH (p:person) WHERE p.name = c.name \
         RETURN p.age AS age, c.size AS size",
    );
    same(
        "SELECT p.age, l.src FROM lives_in l RIGHT OUTER JOIN person p ON l.src = p.id",
        "MATCH (p:person) OPTIONAL MATCH (p:person)-[l:lives_in]->(__dst_l) \
         RETURN p.age AS age, CASE WHEN l IS NOT NULL THEN ELEMENT_ID(p) END AS src",
    );
    // What comes before stays before, and what comes after joins both.
    same(
        "SELECT o.age FROM person o, person p RIGHT JOIN city c ON p.name = c.name \
         JOIN city d ON d.size = c.size AND d.name = coalesce(p.name, 'x')",
        "MATCH (o:person) MATCH (c:city) OPTIONAL MATCH (p:person) WHERE p.name = c.name \
         MATCH (d:city) WHERE d.size = c.size AND d.name = COALESCE(p.name, 'x') RETURN o.age AS age",
    );
}

/// The plan of `sql`, in words.
fn told(sql: &str) -> String {
    let Ok(Lowered::Gql { statement, .. }) = leaph_sql::lower(sql, &Places) else {
        panic!("{sql}");
    };
    said(&planned(&statement, sql))
}

#[test]
fn a_join_keeps_no_row_that_the_query_drops() {
    let with = |joins: &str| format!("SELECT p.age, c.size FROM person p {joins}");
    let on = "ON p.name = c.name";
    for (left, dropping) in [
        ("LEFT", "c.size > 1"),
        ("LEFT", "size > 1"),
        ("LEFT", "c.size IS NOT NULL"),
        ("LEFT", "(p.age = 1 AND NOT c.size = 2) IS TRUE"),
        ("LEFT", "(c.size = 1 OR c.name = 'x' AND p.age = 1)"),
        ("LEFT", "c.size IN (1, 2)"),
        #[cfg(feature = "cypher")]
        ("LEFT", "c.size = ANY (ARRAY[1, 2])"),
        #[cfg(feature = "cypher")]
        ("LEFT", "c.name LIKE 'x%'"),
        ("LEFT", "c.size NOT BETWEEN 1 AND 2"),
        (
            "LEFT",
            "lower(c.name) || 'x' = 'yx' AND -c.size::bigint + 1 = 3",
        ),
        ("LEFT", "upper(c.name) = 'X'"),
        ("LEFT", "c.size IN (SELECT q.age FROM person q)"),
        ("LEFT", "(c.size > 1) IS FALSE"),
        ("RIGHT", "p.age = 1"),
        ("FULL", "p.age = c.size"),
    ] {
        let [outer, inner] =
            [left, "INNER"].map(|kind| with(&format!("{kind} JOIN city c {on} WHERE {dropping}")));
        assert_eq!(told(&outer), told(&inner), "{outer}");
    }
    for (joins, simpler) in [
        (
            "FULL JOIN city c ON p.name = c.name WHERE p.age = 1",
            "LEFT JOIN city c ON p.name = c.name WHERE p.age = 1",
        ),
        (
            "FULL JOIN city c ON p.name = c.name WHERE c.size = 1",
            "RIGHT JOIN city c ON p.name = c.name WHERE c.size = 1",
        ),
        // What a join further out is on is asked of those within.
        (
            "LEFT JOIN city c ON p.name = c.name JOIN city d ON d.size = c.size",
            "JOIN city c ON p.name = c.name JOIN city d ON d.size = c.size",
        ),
        (
            "LEFT JOIN city c ON p.name = c.name LEFT JOIN city d ON d.size = c.size WHERE d.name = 'x'",
            "JOIN city c ON p.name = c.name JOIN city d ON d.size = c.size WHERE d.name = 'x'",
        ),
        (
            "LEFT JOIN (city c LEFT JOIN city d ON d.size = c.size) ON p.name = d.name",
            "LEFT JOIN (city c JOIN city d ON d.size = c.size) ON p.name = d.name",
        ),
        (
            "LEFT JOIN (city c LEFT JOIN city d ON d.size = c.size) ON p.name = c.name WHERE d.size = 1",
            "JOIN (city c JOIN city d ON d.size = c.size) ON p.name = c.name WHERE d.size = 1",
        ),
    ] {
        let [joins, simpler] = [joins, simpler].map(with);
        assert_eq!(told(&joins), told(&simpler), "{joins}");
    }
}

#[test]
fn a_join_keeps_a_row_that_the_query_may() {
    for keeping in [
        "c.size IS NULL",
        "c.size > 1 OR p.age = 1",
        "NOT (c.size = 1 AND p.age = 1)",
        "coalesce(c.size, 1) = 1",
        "c.size IS DISTINCT FROM 1",
        "(c.size > 1) IS NOT TRUE",
        "p.age = 1",
        "p.name = 'x'",
        #[cfg(feature = "cypher")]
        "NOT (c.size = ANY (ARRAY[1, 2]))",
        #[cfg(feature = "cypher")]
        "c.size > ALL (ARRAY[1, 2])",
        "c.size NOT IN (SELECT q.age FROM person q)",
    ] {
        let with = |kind: &str| {
            format!(
                "SELECT p.age, c.size FROM person p {kind} JOIN city c ON p.name = c.name WHERE {keeping}"
            )
        };
        assert_ne!(told(&with("LEFT")), told(&with("INNER")), "{keeping}");
    }
    // A row of the left is there without the right, whatever the join is on.
    let with = |kind: &str| {
        format!(
            "SELECT p.age, c.size FROM person p {kind} JOIN city c ON p.name = c.name \
             LEFT JOIN city d ON d.size = c.size"
        )
    };
    assert_ne!(told(&with("LEFT")), told(&with("INNER")));
}

#[test]
fn several_tables_are_missing_together() {
    same(
        "SELECT p.age, l.src, c.size FROM person p \
         LEFT JOIN (lives_in l JOIN city c ON c.id = l.dst) ON l.src = p.id AND c.size > 1 \
         WHERE c.name IS NULL",
        "MATCH (p:person) OPTIONAL CALL { \
         MATCH (p:person)-[l:lives_in]->(c:city) FILTER WHERE c.size > 1 \
         RETURN l AS l, p AS __src_l, c AS __dst_l, c AS c } \
         FILTER WHERE c.name IS NULL \
         RETURN p.age AS age, ELEMENT_ID(__src_l) AS src, c.size AS size",
    );
    // Those on the left of a right join are, too.
    same(
        "SELECT c.size, p.age FROM person p JOIN lives_in l ON l.src = p.id \
         RIGHT JOIN city c ON l.dst = c.id",
        "MATCH (c:city) OPTIONAL CALL { \
         MATCH (p:person) MATCH (p:person)-[l:lives_in]->(c:city) \
         RETURN p AS p, l AS l, p AS __src_l, c AS __dst_l } \
         RETURN c.size AS size, p.age AS age",
    );
    // Parentheses alone change nothing.
    same(
        "SELECT p.age FROM (person p JOIN (city c JOIN city d ON c.size = d.size) \
         ON p.name = c.name)",
        "MATCH (p:person) MATCH (c:city) WHERE p.name = c.name MATCH (d:city) \
         WHERE c.size = d.size RETURN p.age AS age",
    );
}

#[test]
fn a_full_join_adds_what_only_the_right_has() {
    same(
        "SELECT p.age, c.size FROM person p FULL JOIN city c ON p.name = c.name AND p.age > 1 \
         WHERE c.size IS NULL",
        "CALL { MATCH (p:person) OPTIONAL MATCH (c:city) WHERE p.name = c.name AND p.age > 1 \
         RETURN p AS p, c AS c \
         UNION ALL MATCH (c:city) CALL { MATCH (p:person) WHERE p.name = c.name AND p.age > 1 \
         LIMIT 1 RETURN count(*) AS __f0 } FILTER WHERE __f0 = 0 RETURN NULL AS p, c AS c } \
         FILTER WHERE c.size IS NULL RETURN p.age AS age, c.size AS size",
    );
    // An edge has the endpoints that it had, wherever they were bound.
    same(
        "SELECT p.age, l.dst FROM person p FULL JOIN \
         (lives_in l JOIN city c ON l.dst = c.id) ON l.src = p.id",
        "CALL { MATCH (p:person) OPTIONAL CALL { MATCH (p:person)-[l:lives_in]->(c:city) \
         RETURN l AS l, p AS __src_l, c AS __dst_l, c AS c } \
         RETURN p AS p, l AS l, __src_l AS __src_l, __dst_l AS __dst_l, c AS c \
         UNION ALL MATCH (__src_l)-[l:lives_in]->(c:city) LET __dst_l = c \
         CALL { MATCH (p:person) WHERE ELEMENT_ID(__src_l) = ELEMENT_ID(p) LIMIT 1 \
         RETURN count(*) AS __f0 } FILTER WHERE __f0 = 0 \
         RETURN NULL AS p, l AS l, __src_l AS __src_l, c AS __dst_l, c AS c } \
         RETURN p.age AS age, ELEMENT_ID(__dst_l) AS dst",
    );
    // So has a table that the statement makes a mark of whether it is there.
    same(
        "SELECT a.x, count(b) FROM (VALUES (1)) a (x) FULL JOIN (VALUES (2)) b (y) ON x = y \
         GROUP BY a.x",
        "CALL { FOR __d0 IN [{column1: 1}] OPTIONAL CALL { FOR __d1 IN [{column1: 2}] \
         FILTER WHERE __d0.column1 = __d1.column1 RETURN __d1 AS __d1, true AS __p1 } \
         RETURN __d0 AS __d0, true AS __p0, __d1 AS __d1, __p1 AS __p1 \
         UNION ALL FOR __d1 IN [{column1: 2}] CALL { FOR __d0 IN [{column1: 1}] \
         FILTER WHERE __d0.column1 = __d1.column1 LIMIT 1 RETURN count(*) AS __f2 } \
         FILTER WHERE __f2 = 0 \
         RETURN NULL AS __d0, NULL AS __p0, __d1 AS __d1, true AS __p1 } \
         RETURN __d0.column1 AS x, count(__p1) AS count GROUP BY __d0.column1",
    );
}

#[test]
fn a_shared_column_is_that_of_the_side_that_is_there() {
    same(
        "SELECT name FROM person p RIGHT JOIN city c USING (name) JOIN city d USING (name)",
        "MATCH (c:city) OPTIONAL MATCH (p:person) WHERE p.name = c.name \
         MATCH (d:city) WHERE c.name = d.name RETURN c.name AS name",
    );
    let either = "CASE WHEN p.name IS NOT NULL THEN p.name ELSE c.name END";
    same(
        "SELECT name, p.name AS own FROM person p FULL JOIN city c USING (name) \
         LEFT JOIN city d USING (name) GROUP BY name, p.name ORDER BY name",
        &format!(
            "CALL {{ MATCH (p:person) OPTIONAL MATCH (c:city) WHERE p.name = c.name \
             RETURN p AS p, c AS c \
             UNION ALL MATCH (c:city) CALL {{ MATCH (p:person) WHERE p.name = c.name \
             LIMIT 1 RETURN count(*) AS __f0 }} FILTER WHERE __f0 = 0 RETURN NULL AS p, c AS c }} \
             OPTIONAL MATCH (d:city) WHERE {either} = d.name \
             RETURN {either} AS name, p.name AS own GROUP BY {either}, p.name ORDER BY name"
        ),
    );
    same(
        "SELECT * FROM person NATURAL LEFT JOIN city",
        "MATCH (person:person) OPTIONAL MATCH (city:city) WHERE person.name = city.name \
         RETURN person.name AS name, person.age AS age, city.size AS size",
    );
    // With nothing to share, all join all.
    same(
        "SELECT * FROM (VALUES (1)) a (x) NATURAL JOIN (VALUES (2)) b (y)",
        "FOR __d0 IN [{column1: 1}] FOR __d1 IN [{column1: 2}] \
         RETURN __d0.column1 AS x, __d1.column1 AS y",
    );
}

#[test]
fn a_join_has_its_shared_columns_first() {
    let of = |name: &str, columns: &str| format!("(VALUES (1, 2, 3)) {name} ({columns})");
    let (a, b, c) = (of("a", "p, x, y"), of("b", "q, x, z"), of("c", "r, y, z"));
    for (from, named) in [
        (format!("{a} JOIN {b} USING (x)"), "x p y q z"),
        (format!("{a} RIGHT JOIN {b} USING (x)"), "x p y q z"),
        (format!("{a} FULL JOIN {b} USING (x)"), "x p y q z"),
        // The last join is the outermost.
        (
            format!("{a} JOIN {b} USING (x) JOIN {c} USING (y)"),
            "y x p q z r z",
        ),
        (
            format!("{a} JOIN {b} USING (x) JOIN {c} USING (z, y)"),
            "z y x p q r",
        ),
        (
            format!("{a} JOIN {b} USING (x) RIGHT JOIN {c} USING (z, y)"),
            "z y x p q r",
        ),
        (
            format!("{a} JOIN ({b} JOIN {c} USING (z)) USING (x)"),
            "x p y z q r y",
        ),
        (
            format!("{a} NATURAL FULL JOIN ({b} NATURAL JOIN {c})"),
            "x y p z q r",
        ),
        (
            format!("person o, {a} JOIN {b} USING (x)"),
            "name age x p y q z",
        ),
    ] {
        let sql = format!("SELECT * FROM {from}");
        assert_eq!(columns(&sql).join(" "), named, "{sql}");
    }
}

#[test]
fn a_condition_reads_the_columns_as_they_were_joined() {
    // `name` is that of both before the join that keeps `d` makes it that of `d`.
    same(
        "SELECT name FROM person p JOIN city c USING (name) JOIN (VALUES ('x')) e (k) ON k = name \
         RIGHT JOIN city d USING (name)",
        "MATCH (d:city) OPTIONAL CALL { MATCH (p:person) WHERE p.name = d.name \
         MATCH (c:city) WHERE p.name = c.name \
         FOR __d0 IN [{column1: 'x'}] FILTER WHERE __d0.column1 = p.name \
         RETURN p AS p, c AS c, __d0 AS __d0, true AS __p0 } RETURN d.name AS name",
    );
}

#[test]
fn what_reads_a_vertex_of_an_edge_finds_it_where_a_join_has_bound_it() {
    same(
        "SELECT x.n FROM person p JOIN lives_in l ON l.src = p.id, \
         LATERAL (SELECT l.src AS n) x",
        "MATCH (p:person) MATCH (p:person)-[l:lives_in]->(__dst_l) LET __src_l = p \
         CALL { RETURN ELEMENT_ID(__src_l) AS __d0_0 } RETURN __d0_0 AS n",
    );
    // One that reads no vertex does without.
    same(
        "SELECT x.n FROM person p JOIN lives_in l ON l.src = p.id, \
         LATERAL (SELECT l.since AS n) x",
        "MATCH (p:person) MATCH (p:person)-[l:lives_in]->(__dst_l) \
         CALL { RETURN l.since AS __d0_0 } RETURN __d0_0 AS n",
    );
    same(
        "SELECT q.age FROM person p LEFT JOIN lives_in l ON l.src = p.id \
         LEFT JOIN (person q JOIN city c ON q.name = c.name) ON q._id = l._src",
        "MATCH (p:person) OPTIONAL MATCH (p:person)-[l:lives_in]->(__dst_l) \
         LET __src_l = CASE WHEN l IS NOT NULL THEN p END \
         OPTIONAL CALL { MATCH (q:person) WHERE ELEMENT_ID(q) = ELEMENT_ID(__src_l) \
         MATCH (c:city) WHERE q.name = c.name RETURN q AS q, c AS c } RETURN q.age AS age",
    );
}

#[test]
fn what_a_join_may_not_read_is_refused() {
    let unknown = [
        // A table that is written before it, but that is not of the join.
        "SELECT 1 FROM person p, person q JOIN city c ON p.name = c.name",
        // One whose rows are looked for by its own.
        "SELECT 1 FROM person p RIGHT JOIN LATERAL (SELECT p.age) x ON true",
        "SELECT 1 FROM person p FULL JOIN LATERAL (SELECT p.age) x ON true",
        "SELECT 1 FROM person p RIGHT JOIN \
         (city c JOIN LATERAL (SELECT p.age) x ON true) ON true",
    ];
    for sql in unknown {
        assert!(matches!(refused(sql), SqlError::NoTable { .. }), "{sql}");
    }
    for sql in [
        "SELECT 1 FROM (person)",
        "SELECT 1 FROM (person p JOIN city c ON true) AS x",
        "SELECT 1 FROM LATERAL (person p JOIN city c ON true)",
        "SELECT 1 FROM person p LEFT JOIN city c",
        "SELECT 1 FROM person p FULL JOIN city c USING ()",
    ] {
        let error = refused(sql);
        let is_refused = matches!(
            error,
            SqlError::Unsupported { .. } | SqlError::Syntax { .. }
        );
        assert!(is_refused, "{sql}: {error}");
    }
    let sql = "SELECT 1 FROM person p NATURAL city c";
    assert!(matches!(refused(sql), SqlError::Syntax { .. }), "{sql}");
    let sql = "SELECT name FROM person p RIGHT JOIN city c ON p.name = c.name";
    assert!(
        matches!(refused(sql), SqlError::AmbiguousColumn { .. }),
        "{sql}"
    );
}

#[test]
fn joins_are_as_many_as_can_be_planned() {
    let joined = |kind: &str, times: usize| {
        let joins = (0..times).map(|n| format!(" {kind} JOIN city c{n} ON p.age = c{n}.size"));
        leaph_sql::plan(
            &format!("SELECT 1 FROM person p{}", joins.collect::<String>()),
            &Places,
            None,
        )
    };
    joined("FULL", 7).unwrap();
    for (kind, times) in [("FULL", 12), ("RIGHT", 1000)] {
        let error = joined(kind, times).unwrap_err();
        assert!(matches!(error, SqlError::TooDeep { .. }), "{kind}: {error}");
    }
    joined("RIGHT", 30).unwrap();
}
