//! Quoted literals, which PostgreSQL gives the type of what they are used with.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::spelling::read;
use leaph_gql::type_check::types::{is_decimal_vt, is_float_vt, is_integer_vt};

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
    let target = unbounded(other);
    if matches!(target, ValueType::String { .. }) {
        return value;
    }
    Expr::new(ExprKind::Cast {
        expr: Box::new(said(value, &target)),
        target,
    })
}

/// `value`, which is of the type `own` where it says one, as one of some values that have the type
/// `common`: a quoted literal is of that, and so is a number that is of another kind.
pub(crate) fn alike(value: Expr, own: Option<&ValueType>, common: &ValueType) -> Expr {
    let is_number = |of: &ValueType| is_integer_vt(of) || is_decimal_vt(of) || is_float_vt(of);
    let has_fraction = is_decimal_vt(common) || is_float_vt(common);
    let is_alike = |own| {
        (is_decimal_vt(own) && is_decimal_vt(common)) || (is_float_vt(own) && is_float_vt(common))
    };
    if has_fraction && own.is_some_and(|own| is_number(own) && !is_alike(own)) {
        return Expr::new(ExprKind::Cast {
            expr: Box::new(value),
            target: unbounded(common),
        });
    }
    beside(value, common)
}

/// `declared` without a length or a number of digits, also of what is in an array.
fn unbounded(declared: &ValueType) -> ValueType {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a literal is of the other types as they are"
    )]
    match declared {
        ValueType::NotNull(inner) => unbounded(inner),
        ValueType::String { .. } | ValueType::Char { .. } | ValueType::Varchar { .. } => {
            ValueType::String {
                min_length: None,
                max_length: None,
            }
        }
        ValueType::Decimal { keyword, .. } => ValueType::Decimal {
            keyword: keyword.clone(),
            precision: None,
            scale: None,
        },
        ValueType::List {
            keyword,
            element_type,
            ..
        } => ValueType::List {
            keyword: keyword.clone(),
            element_type: Box::new(unbounded(element_type)),
            max_length: None,
        },
        declared => declared.clone(),
    }
}
