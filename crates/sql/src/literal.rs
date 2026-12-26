//! Quoted literals, which PostgreSQL gives the type of what they are used with.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::spelling::read;

/// `value`, or what it says as a `declared` if it is a quoted literal, as [`read`] has it.
pub(crate) fn said(value: Expr, declared: &ValueType) -> Expr {
    if let ExprKind::Literal(Value::Text(spelt)) = &value.kind
        && let Some(said) = read(spelt, declared)
    {
        return Expr::new(ExprKind::Literal(said));
    }
    value
}

/// `value`, which is compared with one of the type `other`: of that type too if it is a quoted
/// literal, whatever its length or number of digits.
pub(crate) fn beside(value: Expr, other: &ValueType) -> Expr {
    if !matches!(value.kind, ExprKind::Literal(Value::Text(_))) {
        return value;
    }
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a literal is of the other types as they are"
    )]
    let target = match other {
        ValueType::NotNull(inner) => return beside(value, inner),
        ValueType::String { .. } | ValueType::Char { .. } | ValueType::Varchar { .. } => {
            return value;
        }
        ValueType::Decimal { keyword, .. } => ValueType::Decimal {
            keyword: keyword.clone(),
            precision: None,
            scale: None,
        },
        other => other.clone(),
    };
    Expr::new(ExprKind::Cast {
        expr: Box::new(said(value, &target)),
        target,
    })
}
