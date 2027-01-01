//! Quoted literals, which PostgreSQL gives the type of what they are used with.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::spelling::{as_deep, read};
use leaph_gql::type_check::types::{is_decimal_vt, is_float_vt, is_integer_vt};

use crate::label::{labelled, within};

mod spoken;

pub(crate) use spoken::{is_by_the_clock, is_spoken, spoken};

/// `value`, or what it says as a `declared` if it is a quoted literal, as [`read`] has it.
pub(crate) fn said(value: Expr, declared: &ValueType) -> Expr {
    let ExprKind::Literal(Value::Text(spelt)) = &value.kind else {
        return value;
    };
    if let Some(said) = read(spelt, declared) {
        return Expr::new(ExprKind::Literal(said));
    }
    spoken(spelt, declared).unwrap_or(value)
}

/// `value`, which is only good as an `array`: what it says as one if it is a quoted literal, and a
/// parameter is one, whose text a client may leave to be read.
pub(crate) fn listed(value: Expr, array: &ValueType) -> Expr {
    if matches!(value.kind, ExprKind::Parameter(_)) {
        return cast(value, array.clone());
    }
    said(value, array)
}

/// `value`, which is to be a `target`: a quoted literal and a parameter are one.
pub(crate) fn told(value: Expr, target: ValueType) -> Expr {
    if matches!(
        value.kind,
        ExprKind::Parameter(_) | ExprKind::Literal(Value::Text(_))
    ) {
        return cast(said(value, &target), target);
    }
    value
}

/// `value`, which is compared with one of the type `other`: of that type too if it is a quoted
/// literal, whatever its length or number of digits, or a parameter beside an array.
pub(crate) fn beside(value: Expr, other: &ValueType) -> Expr {
    if matches!(other, ValueType::List { .. }) && matches!(value.kind, ExprKind::Parameter(_)) {
        return cast(value, unbounded(other));
    }
    if !matches!(value.kind, ExprKind::Literal(Value::Text(_))) {
        return value;
    }
    let target = unbounded(other);
    if matches!(target, ValueType::String { .. }) {
        return value;
    }
    cast(said(value, &target), target)
}

/// `value` as a `target`. That of an enumerated type is a text that is one of its labels.
pub(crate) fn cast(value: Expr, target: ValueType) -> Expr {
    let time = if let ExprKind::Literal(Value::Text(spelt)) = &value.kind {
        spoken(spelt, &target)
    } else {
        None
    };
    let value = time.unwrap_or(value);
    let target = if let ExprKind::Literal(literal) = &value.kind {
        as_deep(&target, literal)
    } else {
        target
    };
    let Some(of) = within(&target) else {
        // What an operator makes of integers is cast as it is lowered.
        if matches!(&value.kind, ExprKind::Cast { target: own, .. } if *own == target) {
            return value;
        }
        return Expr::new(ExprKind::Cast {
            expr: Box::new(value),
            target,
        });
    };
    let is_text = matches!(target, ValueType::Enumerated(_));
    if is_text && matches!(value.kind, ExprKind::Literal(Value::Text(_))) {
        return labelled(value, of);
    }
    labelled(cast(said(value, &spelt(&target)), spelt(&target)), of)
}

/// `declared` with texts in place of labels.
fn spelt(declared: &ValueType) -> ValueType {
    if let ValueType::NotNull(inner) = declared {
        return spelt(inner);
    }
    if let ValueType::List {
        keyword,
        element_type,
        max_length,
    } = declared
    {
        return ValueType::List {
            keyword: keyword.clone(),
            element_type: Box::new(spelt(element_type)),
            max_length: *max_length,
        };
    }
    ValueType::String {
        min_length: None,
        max_length: None,
    }
}

/// `value`, which is of the type `own` where it says one, as one of some values that have the type
/// `common`: a quoted literal is of that, and so is a number that is of another kind, and a date or a time.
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
    if own.is_some_and(|own| is_wider(common, own)) {
        return cast(value, common.clone());
    }
    beside(value, common)
}

/// Whether a value of the type `declared` is a moment, which clocks show by their zones.
pub(crate) const fn is_moment(declared: &ValueType) -> bool {
    matches!(
        declared,
        ValueType::DateTime | ValueType::ZonedDateTime { .. }
    )
}

/// Whether a date or a time of the type `other` is one of the type `declared` beside one of that: a
/// date is the timestamp of its midnight, a timestamp the moment when the clocks show it, and a time
/// of day has the zone of the clocks.
pub(crate) fn is_wider(declared: &ValueType, other: &ValueType) -> bool {
    let is_local =
        |of: &ValueType| matches!(of, ValueType::Timestamp | ValueType::LocalDateTime { .. });
    let is_moment = is_moment(declared);
    if *other == ValueType::Date {
        return is_moment || is_local(declared);
    }
    if matches!(declared, ValueType::ZonedTime { .. }) {
        return matches!(other, ValueType::Time | ValueType::LocalTime { .. });
    }
    is_moment && is_local(other)
}

/// `declared` without a length or a number of digits, also of what is in an array.
pub(crate) fn unbounded(declared: &ValueType) -> ValueType {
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
