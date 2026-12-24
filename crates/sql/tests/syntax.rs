//! What the SQL parser reads, refuses as unsupported, and refuses as not SQL.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::{BinaryOp, CmpOp, Expr, ExprKind, ResultStatement, ReturnBody, Statement};
use leaph_gql::type_check::NoSchema;
use leaph_sql::{Construct, SqlError};

fn lowered(sql: &str) -> String {
    format!("{:?}", leaph_sql::to_gql(sql, &NoSchema).unwrap())
}

fn refused(sql: &str) -> SqlError {
    leaph_sql::to_gql(sql, &NoSchema).unwrap_err()
}

#[test]
fn quoted_names_keep_their_case() {
    let gql = lowered(r#"SELECT "Name" FROM "Person" AS "P""#);
    assert!(gql.contains("\"Person\""), "{gql}");
    assert!(gql.contains("\"Name\""), "{gql}");
    assert!(gql.contains("\"P\""), "{gql}");
}

#[test]
fn names_the_catalog_does_not_hold_are_read_as_written() {
    let gql = lowered("SELECT firstName FROM Person AS P WHERE p.Age > 1");
    assert!(gql.contains("Name(\"Person\")"), "{gql}");
    assert!(gql.contains("\"firstName\""), "{gql}");
    assert!(gql.contains("\"Age\""), "{gql}");
    // The table's own name folds, as SQL folds every name it defines.
    assert!(gql.contains("Variable(\"p\")"), "{gql}");
}

#[test]
fn keywords_are_read_in_any_case_and_trailing_semicolons_are_allowed() {
    assert_eq!(
        lowered("select name from person where age >= 1 order by name limit all offset 2 rows;;"),
        lowered("SELECT name FROM person WHERE age >= 1 ORDER BY name OFFSET 2"),
    );
}

/// The expression of the first item `sql` returns.
fn returned(sql: &str) -> Expr {
    let Statement::Query(query) = leaph_sql::to_gql(sql, &NoSchema).unwrap() else {
        panic!("a query lowers to a query");
    };
    let Some(ResultStatement::Return(result)) = query.left.result else {
        panic!("a query returns");
    };
    let ReturnBody::Items { items, .. } = result.body else {
        panic!("a query returns items");
    };
    items.into_iter().next().unwrap().expr
}

#[test]
fn operators_bind_as_in_postgresql() {
    // a OR (b AND (NOT ((c = (1 + (2 * 3))) IS NULL)))
    let expr = returned("SELECT a OR b AND NOT c = 1 + 2 * 3 IS NULL AS x FROM t");
    let ExprKind::Or(_, and) = expr.kind else {
        panic!("{expr:?}")
    };
    let ExprKind::And(_, not) = and.kind else {
        panic!("{and:?}")
    };
    let ExprKind::Not(is_null) = not.kind else {
        panic!("{not:?}")
    };
    let ExprKind::IsNull(compare) = is_null.kind else {
        panic!("{is_null:?}")
    };
    let ExprKind::Compare {
        op: CmpOp::Eq,
        right: sum,
        ..
    } = compare.kind
    else {
        panic!("{compare:?}")
    };
    let ExprKind::BinaryOp {
        op: BinaryOp::Add,
        right: product,
        ..
    } = sum.kind
    else {
        panic!("{sum:?}")
    };
    assert!(
        matches!(
            product.kind,
            ExprKind::BinaryOp {
                op: BinaryOp::Mul,
                ..
            }
        ),
        "{product:?}"
    );
    // (1 - 2) - 3
    let expr = returned("SELECT 1 - 2 - 3 AS x");
    let ExprKind::BinaryOp {
        op: BinaryOp::Sub,
        left,
        ..
    } = expr.kind
    else {
        panic!("{expr:?}")
    };
    assert!(
        matches!(
            left.kind,
            ExprKind::BinaryOp {
                op: BinaryOp::Sub,
                ..
            }
        ),
        "{left:?}"
    );
    let expr = returned("SELECT x NOT BETWEEN 1 AND 2 AND y AS z FROM t");
    assert!(matches!(expr.kind, ExprKind::And(..)), "{expr:?}");
}

#[test]
fn unsupported_forms_are_refused_where_they_begin() {
    let cases = [
        (
            "SELECT x FROM t WHERE x SIMILAR TO 'a'",
            Construct::Expression,
            25,
        ),
        ("SELECT ARRAY[1] FROM t", Construct::Expression, 8),
        (
            "SELECT x FROM t WHERE EXISTS (VALUES (1))",
            Construct::Subquery,
            31,
        ),
        ("SELECT DISTINCT ON (x) x FROM t", Construct::DistinctOn, 17),
        (
            "SELECT x FROM t FETCH FIRST 1 ROWS ONLY",
            Construct::Clause,
            17,
        ),
        ("SELECT x FROM (SELECT 1) AS s", Construct::TableFactor, 15),
        (
            "SELECT x FROM generate_series(1, 2)",
            Construct::TableFactor,
            15,
        ),
        (
            "SELECT x = ANY (VALUES (1)) FROM t",
            Construct::Subquery,
            17,
        ),
        ("SELECT x < ANY (SELECT 1) FROM t", Construct::Subquery, 12),
        ("VALUES (1)", Construct::QueryBody, 1),
        ("SELECT x FROM t GROUP BY ROLLUP (x)", Construct::Clause, 26),
    ];
    for (sql, construct, column) in cases {
        let err = refused(sql);
        assert!(
            matches!(err, SqlError::Unsupported { construct: found, at }
                if found == construct && at.line() == 1 && at.column() == column),
            "{sql}: {err}"
        );
    }
}

#[test]
fn syntax_errors_say_where_and_what() {
    let err = refused("SELECT name\nFROM person WHERE");
    let SqlError::Syntax {
        at,
        expected,
        found,
    } = err
    else {
        panic!("{err}");
    };
    assert_eq!(
        (at.line(), at.column(), expected, found.as_str()),
        (2, 18, "an expression", "the end")
    );
    for sql in [
        "SELECT",
        "SELECT 1 2 3",
        "SELECT x FROM",
        "SELECT (1",
        "SELECT 'open",
    ] {
        assert!(matches!(refused(sql), SqlError::Syntax { .. }), "{sql}");
    }
}

#[test]
fn escaped_strings_and_numbers() {
    assert_eq!(
        lowered("SELECT E'a\\'b' AS s, 1.5e1 AS f, 9223372036854775807 AS i"),
        lowered("SELECT 'a''b' AS s, 15.0 AS f, 9223372036854775807 AS i"),
    );
    assert!(matches!(
        refused("SELECT 99999999999999999999"),
        SqlError::Number(_)
    ));
}

#[cfg(not(feature = "cypher"))]
#[test]
fn like_needs_the_cypher_dialect() {
    let err = refused("SELECT name FROM person WHERE name LIKE 'a%'");
    assert!(
        matches!(err, SqlError::Unsupported { construct: Construct::Expression, at } if at.column() == 36),
        "{err}"
    );
}

#[cfg(feature = "cypher")]
#[test]
fn like_lowers_to_the_string_predicate() {
    use leaph_gql::ast::StringPredicateKind;
    let expr = returned("SELECT name NOT ILIKE 'a!%%' ESCAPE '!' AS m FROM person");
    assert!(
        matches!(
            expr.kind,
            ExprKind::StringPredicate {
                kind: StringPredicateKind::ILike,
                negated: true,
                escape: Some(_),
                ..
            }
        ),
        "{expr:?}"
    );
}

#[test]
fn case_cast_and_modulo() {
    let expr = returned("SELECT CASE WHEN x > 1 THEN 'a' ELSE 'b' END FROM t");
    assert!(
        matches!(expr.kind, ExprKind::CaseSearched { ref when_clauses, else_clause: Some(_) } if when_clauses.len() == 1),
        "{expr:?}"
    );
    let expr = returned("SELECT CASE x WHEN 1 THEN 'a' WHEN 2 THEN 'b' END AS c FROM t");
    assert!(
        matches!(expr.kind, ExprKind::CaseSimple { ref when_clauses, else_clause: None, .. } if when_clauses.len() == 2),
        "{expr:?}"
    );
    assert_eq!(
        lowered("SELECT CAST(x AS bigint) AS a, x::int8 AS b, CAST(x AS INT64) AS c FROM t")
            .matches("INT64")
            .count(),
        3,
    );
    let expr = returned("SELECT x::double precision AS y FROM t");
    assert!(matches!(expr.kind, ExprKind::Cast { .. }), "{expr:?}");
    assert!(matches!(
        refused("SELECT CAST(x AS nosuchtype) FROM t"),
        SqlError::Type { .. }
    ));
    let expr = returned("SELECT x % 2 + mod(x, 3) AS m FROM t");
    let ExprKind::BinaryOp { left, right, .. } = expr.kind else {
        panic!()
    };
    assert!(matches!(left.kind, ExprKind::Mod(..)), "{left:?}");
    assert!(matches!(right.kind, ExprKind::Mod(..)), "{right:?}");
    lowered("SELECT abs(x), floor(x), power(x, 2), sqrt(x) FROM t");
}

#[test]
fn a_type_before_a_text_casts_it() {
    for (sql, cast) in [
        ("DATE '2026-01-02'", "'2026-01-02'::date"),
        ("int4 '7'", "'7'::int"),
        (
            "Timestamp '2026-01-02 03:04:05'",
            "'2026-01-02 03:04:05'::timestamp",
        ),
        (
            "TIMESTAMP WITH TIME ZONE '2026-01-02 03:04:05+09'",
            "'2026-01-02 03:04:05+09'::timestamptz",
        ),
        (
            "time without time zone '03:04'",
            "'03:04'::time without time zone",
        ),
        (
            "INTERVAL '1 mon 2 days'",
            "CAST('1 month 48:00' AS interval)",
        ),
    ] {
        assert_eq!(
            returned(&format!("SELECT {sql} AS x")).kind,
            returned(&format!("SELECT {cast} AS x")).kind,
            "{sql}"
        );
    }
    // Elsewhere such a word is a name.
    assert_eq!(
        returned("SELECT date AS x FROM t").kind,
        returned("SELECT \"date\" AS x FROM t").kind
    );
}

#[test]
fn an_interval_is_read_in_words_of_postgresql() {
    use leaph_gql::Value;
    let day = 86_400_000_000_000;
    let expr = returned("SELECT INTERVAL '1 year 2 days' AS x");
    assert_eq!(expr.kind, ExprKind::Literal(Value::Duration(12, 2 * day)));
    // Words that it does not have are for the cast to refuse, or to read.
    let expr = returned("SELECT 'P1Y'::interval AS x");
    assert!(matches!(expr.kind, ExprKind::Cast { .. }), "{expr:?}");
}

#[test]
fn what_begins_no_statement_is_no_sql() {
    for sql in ["SELEC 1", "person", "1"] {
        let err = refused(sql);
        assert!(matches!(err, SqlError::Syntax { .. }), "{sql}: {err}");
    }
    for sql in ["TRUNCATE person", "EXPLAIN SELECT 1"] {
        let err = refused(sql);
        let construct = Construct::Statement;
        assert!(
            matches!(err, SqlError::Unsupported { construct: found, .. } if found == construct),
            "{sql}: {err}"
        );
    }
}
