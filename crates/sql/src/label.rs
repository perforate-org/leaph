//! The labels of an enumerated type in an expression.
//!
//! A label is kept and compared as the text that it is. Only what goes by which of two is less
//! goes by their places among the labels, so that nothing else has to know the type.

use leaph_gql::Value;
use leaph_gql::ast::{Enumeration, Expr, ExprKind, ObjectName, ValueType};
use leaph_gql::postgres::PostgresFunction;

/// The label of `of` at the place that `made` is.
pub(crate) fn at_place(made: ExprKind, of: &Enumeration) -> ExprKind {
    call(PostgresFunction::LabelAt, Expr::new(made), of)
}

/// The labels of `of`, the least first.
pub(crate) fn all(of: &Enumeration) -> Expr {
    let labels = of.labels().iter().cloned().map(Value::Text);
    Expr::new(ExprKind::ListLiteral(
        labels
            .map(|label| Expr::new(ExprKind::Literal(label)))
            .collect(),
    ))
}

/// Where `value` is among the labels of `of`.
pub(crate) fn place(value: Expr, of: &Enumeration) -> Expr {
    if let ExprKind::Literal(label) = &value.kind {
        let label = if let Value::Text(label) = label {
            Some(label)
        } else {
            None
        };
        let before = label.and_then(|label| of.labels().iter().position(|one| one == label));
        let place = before.and_then(|before| i32::try_from(before).ok()?.checked_add(1));
        if let Some(place) = place {
            return Expr::new(ExprKind::Literal(Value::Int32(place)));
        }
    }
    Expr::new(call(PostgresFunction::LabelPlace, value, of))
}

/// What puts `value` in the order of the type that it is `declared` of: its place among the labels
/// of one that is enumerated, and else the value.
pub(crate) fn ranked(value: Expr, declared: Option<&ValueType>) -> Expr {
    match declared {
        Some(ValueType::Enumerated(of)) => place(value, of),
        Some(ValueType::NotNull(inner)) => ranked(value, Some(inner)),
        Some(_) | None => value,
    }
}

/// Has `change` be made to the value whose place among labels `key` [is](ranked), or else to `key`.
pub(crate) fn change_ranked(key: &mut Expr, change: impl FnOnce(&mut Expr)) {
    if let ExprKind::FunctionCall { name, args, .. } = &mut key.kind
        && matches!(name.parts.as_slice(), [name] if name == PostgresFunction::LabelPlace.name())
        && let Some(value) = args.first_mut()
    {
        change(value);
    } else {
        change(key);
    }
}

/// `value`, a text or an array of such, where it is one of the labels of `of`.
pub(crate) fn labelled(value: Expr, of: &Enumeration) -> Expr {
    if matches!(&value.kind, ExprKind::Literal(value) if is_of(value, of)) {
        return value;
    }
    let mut made = call(PostgresFunction::Labelled, value, of);
    if let ExprKind::FunctionCall { args, .. } = &mut made {
        let name = Value::Text(of.name().to_owned());
        args.push(Expr::new(ExprKind::Literal(name)));
    }
    Expr::new(made)
}

/// The enumerated type that `declared` is, or that the entries of an array are of.
pub(crate) fn within(declared: &ValueType) -> Option<&Enumeration> {
    if let ValueType::Enumerated(of) = declared {
        return Some(of);
    }
    if let ValueType::NotNull(inner)
    | ValueType::List {
        element_type: inner,
        ..
    } = declared
    {
        return within(inner);
    }
    None
}

/// Whether `value` is a label of `of`, an array of such, or NULL.
fn is_of(value: &Value, of: &Enumeration) -> bool {
    if let Value::List(all) = value {
        return all.iter().all(|value| is_of(value, of));
    }
    matches!(value, Value::Null) || matches!(value, Value::Text(text) if of.has(text))
}

/// `function` of `value` and the labels of `of`.
fn call(function: PostgresFunction, value: Expr, of: &Enumeration) -> ExprKind {
    ExprKind::FunctionCall {
        name: ObjectName::simple(function.name()),
        args: vec![value, all(of)],
        distinct: false,
    }
}
