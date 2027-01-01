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

/// What `expr` is a `CAST` of: an integer is made to fit its type.
fn held(expr: Expr) -> Expr {
    let ExprKind::Cast { expr, .. } = expr.kind else {
        panic!("{expr:?}")
    };
    *expr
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
    } = held(*sum).kind
    else {
        panic!("not a sum")
    };
    let product = held(*product);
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
    } = held(expr).kind
    else {
        panic!("not a difference")
    };
    let left = held(*left);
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
fn a_query_may_be_other_than_a_select() {
    for sql in [
        "VALUES (1), (2) ORDER BY 1 LIMIT 1",
        "(SELECT x FROM t) UNION (VALUES (1))",
        "SELECT x FROM t WHERE EXISTS (VALUES (1))",
        "SELECT x FROM t WHERE x = ANY (VALUES (1))",
        "SELECT x FROM t WHERE x = 'a' COLLATE pg_catalog.\"default\"",
        "SELECT x OPERATOR(pg_catalog.=) 1 FROM t",
        "SELECT 1 FROM t a CROSS JOIN LATERAL unnest(a.x) WITH ORDINALITY AS u (y, n)",
        "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT x FROM b",
    ] {
        let read = leaph_sql::to_gql(sql, &NoSchema);
        assert!(read.is_ok(), "{sql}: {read:?}");
    }
}

#[test]
fn unsupported_forms_are_refused_where_they_begin() {
    let cases = [
        ("SELECT x[1:2][1] FROM t", Construct::Expression, 14),
        ("SELECT FROM t", Construct::Clause, 1),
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
    assert_eq!(
        lowered("SELECT U&'caf\\00e9 ''\\+01F600' AS s, u&'\\\\' AS t"),
        lowered("SELECT 'café ''😀' AS s, '\\' AS t"),
    );
    // Of a column `u` it is the operator.
    assert_eq!(
        lowered("SELECT u&1 AS n FROM (SELECT 1 AS u) x"),
        lowered("SELECT u & 1 AS n FROM (SELECT 1 AS u) x"),
    );
    assert!(matches!(
        refused("SELECT U&'\\00g0'"),
        SqlError::Syntax { .. }
    ));
    assert!(matches!(
        refused("SELECT 999999999999999999999999999999999999999"),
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
        SqlError::NoType { name, .. } if name == "nosuchtype"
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
fn any_word_names_a_result_after_as() {
    let name = |sql: &str| format!("{:?}", leaph_sql::to_gql(sql, &NoSchema).unwrap());
    for word in ["some", "order", "from"] {
        let quoted = name(&format!("SELECT x AS \"{word}\" FROM t"));
        assert_eq!(name(&format!("SELECT x AS {word} FROM t")), quoted);
    }
    assert!(leaph_sql::to_gql("SELECT x AS 1 FROM t", &NoSchema).is_err());
    assert!(leaph_sql::to_gql("SELECT x FROM t AS order", &NoSchema).is_err());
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
    for sql in ["VACUUM person", "EXPLAIN SELECT 1"] {
        let err = refused(sql);
        let construct = Construct::Statement;
        assert!(
            matches!(err, SqlError::Unsupported { construct: found, .. } if found == construct),
            "{sql}: {err}"
        );
    }
}

#[test]
fn an_array_is_a_list_of_its_entries() {
    let expr = returned("SELECT ARRAY[1, x, 'a'] FROM t");
    let ExprKind::ListLiteral(entries) = expr.kind else {
        panic!("{expr:?}");
    };
    assert_eq!(entries.len(), 3);
    let expr = returned("SELECT ARRAY[[1, 2], [], ARRAY[3]]::int[][] AS x");
    let ExprKind::Cast { expr, .. } = expr.kind else {
        panic!("{expr:?}");
    };
    let ExprKind::ListLiteral(entries) = expr.kind else {
        panic!("{expr:?}");
    };
    let lengths = entries.iter().map(|entry| {
        let ExprKind::ListLiteral(entries) = &entry.kind else {
            panic!("{entry:?}");
        };
        entries.len()
    });
    assert_eq!(lengths.collect::<Vec<_>>(), [2, 0, 1]);
    assert!(lowered("SELECT ARRAY[1]").contains("\"array\""));
    for sql in ["SELECT ARRAY[1", "SELECT ARRAY[1,]", "SELECT ARRAY[1 2]"] {
        assert!(matches!(refused(sql), SqlError::Syntax { .. }), "{sql}");
    }
}

#[test]
fn what_nests_too_deep_is_refused() {
    let nested = |open: &str, close: &str, count: usize| {
        format!(
            "SELECT {}NULL{} AS x",
            open.repeat(count),
            close.repeat(count)
        )
    };
    for (open, close) in [
        ("(", ")"),
        ("NOT ", ""),
        ("- ", ""),
        ("CASE WHEN true THEN ", " END"),
        ("abs(", ")"),
        ("ARRAY[", "]"),
        ("CAST(", " AS int)"),
        ("", "::int"),
        ("", " + 1"),
        ("", " * 1"),
        ("", " % 1"),
        ("", " || 'a'"),
        ("", " IS NULL"),
        #[cfg(feature = "cypher")]
        ("", " BETWEEN NULL AND NULL"),
    ] {
        for count in [20, 250] {
            let _read = leaph_sql::plan(&nested(open, close, count), &NoSchema, None);
        }
        assert!(
            leaph_sql::plan(&nested(open, close, 20), &NoSchema, None).is_ok(),
            "{open}{close}"
        );
        let deep = refused(&nested(open, close, 50_000));
        assert!(matches!(deep, SqlError::TooDeep { .. }), "{open}{close}");
    }
    for (open, close) in [
        ("SELECT x FROM t WHERE EXISTS (", ")"),
        ("SELECT x FROM t WHERE x IN (", ")"),
        ("SELECT x FROM t WHERE x = (", ")"),
        ("SELECT x FROM (", ") AS t"),
        ("WITH t AS (", ") SELECT x FROM t"),
        ("(", ") UNION SELECT x FROM t"),
    ] {
        let nested = |count: usize| {
            format!(
                "{}SELECT x FROM t{}",
                open.repeat(count),
                close.repeat(count)
            )
        };
        assert!(
            leaph_sql::plan(&nested(3), &NoSchema, None).is_ok(),
            "{open}"
        );
        for count in [30, 250] {
            let _read = leaph_sql::plan(&nested(count), &NoSchema, None);
        }
        let deep = refused(&nested(50_000));
        assert!(matches!(deep, SqlError::TooDeep { .. }), "{open}: {deep}");
    }
    let nested = format!(
        "SELECT ARRAY{}{} AS x",
        "[".repeat(50_000),
        "]".repeat(50_000)
    );
    assert!(matches!(refused(&nested), SqlError::TooDeep { .. }));
    let deep = format!("SELECT 1::int{} AS x", "[]".repeat(50_000));
    assert!(matches!(refused(&deep), SqlError::TooDeep { .. }));
}

#[test]
fn a_long_condition_and_many_expressions_are_not_deep() {
    for joiner in [" OR ", " AND "] {
        let condition = vec!["x = 1"; 20_000].join(joiner);
        let sql = format!("SELECT x FROM t WHERE {condition}");
        assert!(leaph_sql::plan(&sql, &NoSchema, None).is_ok());
    }
    let _read = lowered(&format!(
        "SELECT x FROM t WHERE x IN ({})",
        ["1 + 1"; 200].join(", ")
    ));
    let items = (0..1000).map(|at| format!("x + 1 AS c{at}"));
    let items = items.collect::<Vec<_>>().join(", ");
    let _read = lowered(&format!("SELECT {items} FROM t"));
}

#[test]
fn what_is_computed_and_tested_with_between_is_written_once() {
    let written = |sql: &str| lowered(sql).matches("\"abs\"").count();
    // A column is read twice, so that an index may be.
    let twice = lowered("SELECT x FROM t WHERE \"abs\" BETWEEN 1 AND 2");
    assert_eq!(twice.matches("property: \"abs\"").count(), 2);
    #[cfg(feature = "cypher")]
    {
        let once = written("SELECT x FROM t WHERE t.\"abs\" + 1 BETWEEN 1 AND 2");
        assert_eq!(once, 1);
    }
    #[cfg(not(feature = "cypher"))]
    {
        let twice = written("SELECT x FROM t WHERE t.\"abs\" + 1 BETWEEN 1 AND 2");
        assert_eq!(twice, 2);
        let nested = refused("SELECT 1 BETWEEN 1 AND 2 BETWEEN false AND true");
        assert!(matches!(nested, SqlError::Unsupported { .. }), "{nested:?}");
    }
}

#[test]
fn a_word_that_postgresql_does_not_reserve_is_a_name() {
    for word in ["over", "set", "exclude", "if", "day", "value"] {
        let plain = lowered(&format!(
            "SELECT t.{word}, {word} AS x FROM {word} AS t WHERE {word} = 1 ORDER BY {word}"
        ));
        let quoted = format!("\"{word}\"");
        let whole = lowered(&format!(
            "SELECT t.{quoted}, {quoted} AS x FROM {quoted} AS t WHERE {quoted} = 1 \
             ORDER BY {quoted}"
        ));
        assert_eq!(plain, whole, "{word}");
    }
    // After a table comes a clause, not another name for it.
    assert!(matches!(
        refused("SELECT 1 FROM t set"),
        SqlError::Syntax { .. }
    ));
}
