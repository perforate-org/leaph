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
fn keywords_are_read_in_any_case_and_trailing_semicolons_are_allowed() {
    assert_eq!(
        lowered("select NAME from PERSON where AGE >= 1 order by NAME limit all offset 2 rows;;"),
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
            "SELECT name FROM person WHERE name LIKE 'a%'",
            Construct::Expression,
            36,
        ),
        (
            "SELECT CASE WHEN x THEN 1 END FROM t",
            Construct::Expression,
            8,
        ),
        ("SELECT x::INT FROM t", Construct::Expression, 9),
        ("SELECT x % 2 FROM t", Construct::Expression, 10),
        (
            "SELECT x FROM t WHERE EXISTS (SELECT 1)",
            Construct::Subquery,
            23,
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
        ("SELECT DATE '2026-01-01'", Construct::Literal, 8),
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
