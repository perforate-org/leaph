//! Operators and functions over values, with GQL's three-valued logic.
//!
//! Operands arrive evaluated. Unless a function says otherwise, a `NULL` operand makes the result
//! `NULL` and an operand of the wrong kind is [`ExprEvaluationError::InvalidValue`].

#![expect(
    clippy::needless_pass_by_value,
    reason = "a caller evaluates each operand for one use, and the operators that can reuse it do"
)]
#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "every kind of value an operation does not name is refused"
)]

use leaph_decimal::Decimal;
use leaph_gql::Value;
#[cfg(feature = "cypher")]
use leaph_gql::ast::StringPredicateKind;
use leaph_gql::ast::{BinaryOp, CmpOp, UnaryOp, ValueType};
use leaph_gql::json::JsonFunction;
use leaph_gql::numeric_ops::{
    NumericOpError, eval_abs_numeric, eval_binary_numeric, eval_ceil_numeric, eval_floor_numeric,
    eval_integer_quotient, eval_mod_numeric, eval_unary_numeric,
};
use leaph_gql::spelling::Kind;
use leaph_gql::types::{narrow_signed, narrow_unsigned};
use leaph_gql::value::cmp::compare_values;
use leaph_gql::value::vector::VectorError;
use std::cmp::Ordering;
use std::fmt;

use crate::json::eval_json_function;
use crate::postgres::NotSearched;
use crate::temporal::{combined, is_temporal, negated};
use crate::wrong::{Beyond, Misspelt, Operation, Raised, Undefined, Unknown};

/// Why an operator, function or cast has no value for its operands.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum ExprEvaluationError {
    /// An operand is of a kind the operation does not take, or outside its domain.
    InvalidValue,
    /// A text that spells no value of the type that it is cast to.
    Misspelt(Box<Misspelt>),
    /// An operator that there is none of for the kinds of its operands.
    NoOperator(Operation),
    /// A value of the first kind, of which a cast makes none of the second.
    Uncastable(Kind, Kind),
    /// An operand that a function makes nothing of.
    Undefined(Undefined),
    /// A name or a letter that nothing goes by.
    Unknown(Box<Unknown>),
    /// The result does not fit the type of this kind.
    Beyond(Beyond),
    /// Division by zero.
    DivisionByZero,
    /// The result does not fit its numeric type.
    NumericOverflow,
    /// The result has more digits than the declared precision.
    NumericPrecisionOverflow,
    /// The result is NaN or infinite.
    NonFiniteNumeric,
    /// Two values that do not compare.
    IncomparableValues,
    /// A numeric conversion that does not exist.
    UnsupportedNumericConversion,
    /// A query in the place of a value that gives more than one row.
    MoreThanOne,
    /// A row that one `MERGE` would change twice.
    Repeated,
    /// A value that breaks a rule of the domain that it is to be of.
    OutsideDomain,
    /// NULL, where a domain has none.
    NullInDomain,
    /// A text is not searched as it is to be.
    Search(NotSearched),
    /// What a function of a host says itself is wrong.
    Raised(Box<Raised>),
    /// Something is no vector, or nothing is made of two of them.
    Vector(VectorError),
}

impl fmt::Display for ExprEvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Search(why) => return why.fmt(f),
            Self::Vector(why) => return why.fmt(f),
            Self::Raised(why) => return why.fmt(f),
            Self::InvalidValue => "invalid operand",
            Self::Misspelt(why) => return why.fmt(f),
            Self::NoOperator(why) => return why.fmt(f),
            Self::Uncastable(from, to) => return write!(f, "cannot cast type {from} to {to}"),
            Self::Undefined(why) => return why.fmt(f),
            Self::Unknown(why) => return why.fmt(f),
            Self::Beyond(why) => return why.fmt(f),
            Self::DivisionByZero => "division by zero",
            Self::NumericOverflow => "value out of range",
            Self::NumericPrecisionOverflow => "numeric field overflow",
            Self::NonFiniteNumeric => "value out of range: overflow",
            Self::IncomparableValues => "incomparable values",
            Self::UnsupportedNumericConversion => "unsupported numeric conversion",
            Self::MoreThanOne => "more than one row returned by a subquery used as an expression",
            Self::Repeated => "MERGE command cannot affect row a second time",
            Self::OutsideDomain => "value violates a check constraint of its domain",
            Self::NullInDomain => "domain does not allow null values",
        })
    }
}

impl std::error::Error for ExprEvaluationError {}

/// That there is no operator `sign` for `left` and `right`.
pub(crate) fn no_operator(left: &Value, sign: &'static str, right: &Value) -> ExprEvaluationError {
    let (left, right) = (Kind::of(left), Kind::of(right));
    ExprEvaluationError::NoOperator(Operation::between(left, sign, right))
}

/// Why `left` and `right`, between which the comparison `sign` is, do not compare: there is none
/// for their kinds, or one of them is what compares with nothing.
pub(crate) fn incomparable(left: &Value, sign: &'static str, right: &Value) -> ExprEvaluationError {
    if Kind::of(left).is_comparable(Kind::of(right)) {
        return ExprEvaluationError::IncomparableValues;
    }
    no_operator(left, sign, right)
}

/// How `PostgreSQL` writes a comparison.
const fn compared_by(op: CmpOp) -> &'static str {
    match op {
        CmpOp::Eq => "=",
        CmpOp::Ne => "<>",
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
    }
}

/// How an operator of numbers is written.
const fn reckoned_by(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
    }
}

/// `NOT value`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean.
pub fn eval_not_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    match value {
        Value::Bool(value) => Ok(Value::Bool(!value)),
        Value::Null => Ok(Value::Null),
        _ => invalid_expr_value(),
    }
}

/// `left AND right`: `FALSE` outranks `NULL`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean.
pub fn eval_and_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    match (truthy(left)?, truthy(right)?) {
        (Some(false), _) | (_, Some(false)) => Ok(Value::Bool(false)),
        (None, _) | (_, None) => Ok(Value::Null),
        (Some(true), Some(true)) => Ok(Value::Bool(true)),
    }
}

/// `left OR right`: `TRUE` outranks `NULL`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean.
pub fn eval_or_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    match (truthy(left)?, truthy(right)?) {
        (Some(true), _) | (_, Some(true)) => Ok(Value::Bool(true)),
        (None, _) | (_, None) => Ok(Value::Null),
        (Some(false), Some(false)) => Ok(Value::Bool(false)),
    }
}

/// `left XOR right`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean.
pub fn eval_xor_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    match (truthy(left)?, truthy(right)?) {
        (Some(left), Some(right)) => Ok(Value::Bool(left ^ right)),
        _ => Ok(Value::Null),
    }
}

/// The truth value a condition stands for; `None` is unknown (`NULL`).
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean.
pub fn truthy(value: Value) -> Result<Option<bool>, ExprEvaluationError> {
    match value {
        Value::Bool(value) => Ok(Some(value)),
        Value::Null => Ok(None),
        _ => invalid_expr_value().map(|_| None),
    }
}

/// `left op right`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NoOperator`] for kinds that do not compare, and
/// [`ExprEvaluationError::IncomparableValues`] for a NaN.
pub fn eval_compare_expr(
    left: Value,
    op: CmpOp,
    right: Value,
) -> Result<Value, ExprEvaluationError> {
    if left == Value::Null || right == Value::Null {
        return Ok(Value::Null);
    }

    let Some(ordering) = compare_property_values(&left, &right) else {
        // What a document has where the query looks is for whoever wrote it to say.
        if is_json(&left) || is_json(&right) {
            return Ok(match op {
                CmpOp::Eq => Value::Bool(false),
                CmpOp::Ne => Value::Bool(true),
                CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => Value::Null,
            });
        }
        return Err(incomparable(&left, compared_by(op), &right));
    };
    let matched = match op {
        CmpOp::Eq => ordering == Ordering::Equal,
        CmpOp::Ne => ordering != Ordering::Equal,
        CmpOp::Lt => ordering == Ordering::Less,
        CmpOp::Le => ordering != Ordering::Greater,
        CmpOp::Gt => ordering == Ordering::Greater,
        CmpOp::Ge => ordering != Ordering::Less,
    };
    Ok(Value::Bool(matched))
}

/// `left IN (elements…)` under Cypher/GQL three-valued logic.
///
/// Every element is compared eagerly with [`CmpOp::Eq`] semantics so a type
/// mismatch anywhere in the list fails closed through the same
/// [`ExprEvaluationError::NoOperator`] path as the desugared OR-chain of
/// comparisons. Any match yields `Bool(true)`; otherwise a `Null` operand or
/// element (unknown comparison) yields `Null`; no match and no unknown yields
/// `Bool(false)`.
///
/// # Errors
///
/// Those of [`eval_compare_expr`] when any element does not compare with `left`.
pub fn eval_in_list_expr(left: Value, elements: &[Value]) -> Result<Value, ExprEvaluationError> {
    let mut matched = false;
    let mut saw_unknown = left == Value::Null;
    for element in elements {
        match truthy(eval_compare_expr(left.clone(), CmpOp::Eq, element.clone())?)? {
            Some(true) => matched = true,
            Some(false) => {}
            None => saw_unknown = true,
        }
    }
    Ok(match (matched, saw_unknown) {
        (true, _) => Value::Bool(true),
        (false, true) => Value::Null,
        (false, false) => Value::Bool(false),
    })
}

/// The order of two values, `None` when their kinds do not compare.
#[must_use]
pub fn compare_property_values(left: &Value, right: &Value) -> Option<Ordering> {
    compare_values(left, right)
}

/// `left <kind> pattern` for a string predicate under Cypher/GQL three-valued logic.
///
/// A `Null` operand yields `Null`. Non-`Text` operands fail closed through the
/// same [`ExprEvaluationError::NoOperator`] path as comparisons: type
/// inference only warns on non-string operands, so execution must reject what
/// inference merely flags. `Like` implements SQL wildcard semantics over Unicode
/// scalars (`%` any run, `_` one scalar, the escape character escapes the next
/// pattern scalar — a trailing escape is a literal escape character); `ILike`
/// folds both operands with `str::to_lowercase` and runs the same matcher. The escape
/// character is `\` when `escape` is `None` (no `ESCAPE` clause); an explicit
/// `ESCAPE` clause replaces it — `\` then becomes an ordinary scalar — and an
/// empty one leaves no escape character at all. A `NULL` escape yields `Null`
/// (SQL 3VL); a non-`Text` or multi-scalar escape fails closed. For `ILike` the escape scalar is folded together with
/// both operands, so a cased escape matches its folded form.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NoOperator`] for a non-text operand, and
/// [`ExprEvaluationError::Undefined`] for a bad escape.
#[cfg(feature = "cypher")]
pub fn eval_string_predicate_expr(
    left: Value,
    kind: StringPredicateKind,
    pattern: Value,
    escape: Option<Value>,
) -> Result<Value, ExprEvaluationError> {
    if left == Value::Null || pattern == Value::Null {
        return Ok(Value::Null);
    }
    if escape == Some(Value::Null) {
        return Ok(Value::Null);
    }
    let (Value::Text(left), Value::Text(pattern)) = (&left, &pattern) else {
        let sign = match kind {
            StringPredicateKind::ILike => "~~*",
            _ => "~~",
        };
        return Err(no_operator(&left, sign, &pattern));
    };
    let escape = resolve_like_escape(escape)?;
    let matched = match kind {
        StringPredicateKind::StartsWith => left.starts_with(pattern.as_str()),
        StringPredicateKind::EndsWith => left.ends_with(pattern.as_str()),
        StringPredicateKind::Contains => left.contains(pattern.as_str()),
        StringPredicateKind::Like => sql_like_match(left.as_str(), pattern.as_str(), escape),
        StringPredicateKind::ILike => {
            // The escape scalar folds with both operands; a fold that no
            // longer resolves to one scalar (e.g. `İ` folds to two) fails
            // closed instead of silently going without an escape.
            let folded_escape = match escape {
                None => None,
                Some(e) => {
                    // `char::to_lowercase` yields the folded scalar sequence
                    // directly (no intermediate `String`).
                    let mut folded = e.to_lowercase();
                    match (folded.next(), folded.next()) {
                        (Some(single), None) => Some(single),
                        _ => return Err(Undefined::EscapeString.error()),
                    }
                }
            };
            sql_like_match(&left.to_lowercase(), &pattern.to_lowercase(), folded_escape)
        }
    };
    Ok(Value::Bool(matched))
}

/// Resolve the `ESCAPE` clause value to its escape scalar: a backslash where
/// there is no clause, and none where it is empty. A `NULL` never reaches here
/// (it returns UNKNOWN above); non-`Text` or multi-scalar values fail closed —
/// including `$param` escapes the static check could not verify.
#[cfg(feature = "cypher")]
fn resolve_like_escape(escape: Option<Value>) -> Result<Option<char>, ExprEvaluationError> {
    let Some(value) = escape else {
        return Ok(Some('\\'));
    };
    let Value::Text(literal) = &value else {
        return Err(ExprEvaluationError::IncomparableValues);
    };
    let mut chars = literal.chars();
    match (chars.next(), chars.next()) {
        (single, None) => Ok(single),
        _ => Err(Undefined::EscapeString.error()),
    }
}

/// SQL LIKE match over Unicode scalars, case-sensitive. `%` matches any
/// (possibly empty) scalar run, `_` matches exactly one scalar, and the
/// escape character, if there is one, escapes the next pattern scalar (a
/// backslash is ordinary where it is another). A trailing escape is a literal escape character. No regex
/// engine, no new dependency: the classic two-pointer scan with `%`
/// backtracking.
#[cfg(feature = "cypher")]
fn sql_like_match(text: &str, pattern: &str, escape: Option<char>) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    let (mut text, mut pattern) = (text.as_slice(), pattern.as_slice());
    // What follows the last `%`, and the text from where that `%` stops.
    let mut retry: Option<(&[char], &[char])> = None;
    while let [scalar, text_rest @ ..] = text {
        let advanced = match pattern {
            [first, literal, rest @ ..] if Some(*first) == escape => {
                (literal == scalar).then_some(rest)
            }
            ['%', rest @ ..] => {
                pattern = rest;
                retry = Some((rest, text));
                continue;
            }
            ['_', rest @ ..] => Some(rest),
            [literal, rest @ ..] => (literal == scalar).then_some(rest),
            [] => None,
        };
        if let Some(rest) = advanced {
            pattern = rest;
            text = text_rest;
            continue;
        }
        // Mismatch (or exhausted pattern): let the last `%` consume one more scalar.
        let Some((after_star, [_, stop @ ..])) = retry else {
            return false;
        };
        retry = Some((after_star, stop));
        pattern = after_star;
        text = stop;
    }
    pattern.iter().all(|scalar| *scalar == '%')
}

/// `left || right` over two texts, two byte strings or two lists.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for any other pair.
pub fn eval_concat_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    match (left, right) {
        (Value::Null, _) | (_, Value::Null) => Ok(Value::Null),
        (Value::Text(left), Value::Text(right)) => Ok(Value::Text(format!("{left}{right}"))),
        (Value::Bytes(mut left), Value::Bytes(right)) => {
            left.extend_from_slice(&right);
            Ok(Value::Bytes(left))
        }
        (Value::List(mut left), Value::List(right)) => {
            left.extend(right);
            Ok(Value::List(left))
        }
        (left, right) if is_json(&left) || is_json(&right) => {
            eval_json_function(JsonFunction::Concat, vec![left, right])
        }
        (left, right) => Err(no_operator(&left, "||", &right)),
    }
}

/// Unary plus or minus.
///
/// # Errors
///
/// Returns the [`ExprEvaluationError`] that names what the operands or the result violate.
pub fn eval_unary_expr(op: UnaryOp, value: Value) -> Result<Value, ExprEvaluationError> {
    match (op, value) {
        (UnaryOp::Pos, value @ Value::Duration(..)) => Ok(value),
        (UnaryOp::Neg, Value::Duration(months, nanos)) => {
            negated((months, nanos)).map(|(months, nanos)| Value::Duration(months, nanos))
        }
        (_, Value::Null) => Ok(Value::Null),
        (op, value) if !value.is_numeric() => {
            let sign = match op {
                UnaryOp::Pos => "+",
                UnaryOp::Neg => "-",
            };
            let operation = Operation::before(sign, Kind::of(&value));
            Err(ExprEvaluationError::NoOperator(operation))
        }
        (op, value) => eval_unary_numeric(op, value).map_err(map_numeric_op_err),
    }
}

/// `ABS(value)`, widening where the magnitude does not fit.
///
/// # Errors
///
/// Returns the [`ExprEvaluationError`] that names what the operands or the result violate.
pub fn eval_abs_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    eval_abs_numeric(value).map_err(map_numeric_op_err)
}

/// `out` rounded to `f32`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when it is not finite, before or after
/// rounding.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "rounding to the narrower float is the point, and an overflow is checked"
)]
pub fn try_finite_f32_from_f64(out: f64) -> Result<f32, ExprEvaluationError> {
    if !out.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    let narrowed = out as f32;
    if !narrowed.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    Ok(narrowed)
}

fn finite_f32_from_f64(out: f64) -> Result<Value, ExprEvaluationError> {
    try_finite_f32_from_f64(out).map(Value::Float32)
}

fn try_finite_f16_from_f64(out: f64) -> Result<half::f16, ExprEvaluationError> {
    if !out.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    let narrowed = half::f16::from_f64(out);
    if !narrowed.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    Ok(narrowed)
}

fn finite_f16_from_f64(out: f64) -> Result<Value, ExprEvaluationError> {
    try_finite_f16_from_f64(out).map(Value::Float16)
}

fn numeric_unary_f16(
    value: Value,
    f: impl FnOnce(f64) -> f64,
) -> Result<Value, ExprEvaluationError> {
    if value == Value::Null {
        return Ok(Value::Null);
    }
    let Some(v) = value.as_f64() else {
        return invalid_expr_value();
    };
    finite_f16_from_f64(f(v))
}

/// `out` as `FLOAT64`.
fn finite_f64(out: f64) -> Result<Value, ExprEvaluationError> {
    let finite = Some(out).filter(|out| out.is_finite());
    finite
        .map(Value::Float64)
        .ok_or(ExprEvaluationError::NonFiniteNumeric)
}

fn numeric_unary_f64(
    value: Value,
    f: impl FnOnce(f64) -> f64,
) -> Result<Value, ExprEvaluationError> {
    if value == Value::Null {
        return Ok(Value::Null);
    }
    let Some(v) = value.as_f64() else {
        return invalid_expr_value();
    };
    finite_f64(f(v))
}

fn numeric_unary_f32(
    value: Value,
    f: impl FnOnce(f64) -> f64,
) -> Result<Value, ExprEvaluationError> {
    if value == Value::Null {
        return Ok(Value::Null);
    }
    let Some(v) = value.as_f64() else {
        return invalid_expr_value();
    };
    finite_f32_from_f64(f(v))
}

/// `FLOOR(value)`, of the type of `value`.
///
/// # Errors
///
/// Returns the [`ExprEvaluationError`] that names what the operand violates.
pub fn eval_floor_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    eval_floor_numeric(value).map_err(map_numeric_op_err)
}

/// `CEIL(value)`, of the type of `value`.
///
/// # Errors
///
/// Returns the [`ExprEvaluationError`] that names what the operand violates.
pub fn eval_ceil_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    eval_ceil_numeric(value).map_err(map_numeric_op_err)
}

/// Refuses a `value` that has no logarithm.
fn refuse_logarithm(value: &Value) -> Result<(), ExprEvaluationError> {
    match value.as_f64() {
        Some(0.0) => Err(Undefined::LogarithmOfZero.error()),
        Some(number) if number < 0.0 => Err(Undefined::LogarithmOfNegative.error()),
        _ => Ok(()),
    }
}

/// Refuses a `value` that is no sine and no cosine.
fn refuse_far(value: &Value) -> Result<(), ExprEvaluationError> {
    if value.as_f64().is_some_and(|number| number.abs() > 1.0) {
        return Err(Undefined::OutsideDomain.error());
    }
    Ok(())
}

/// `SQRT(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_sqrt_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    if value.as_f64().is_some_and(|number| number < 0.0) {
        return Err(Undefined::NegativeRoot.error());
    }
    numeric_unary_f64(value, f64::sqrt)
}

/// `EXP(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_exp_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    let of = Kind::of(&value);
    numeric_unary_f64(value, f64::exp).map_err(|why| match why {
        // That of an exact number is one too.
        ExprEvaluationError::NonFiniteNumeric if of.is_exact() => {
            ExprEvaluationError::Beyond(Beyond::numeric())
        }
        why => why,
    })
}

/// `LN(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_ln_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    refuse_logarithm(&value)?;
    numeric_unary_f64(value, f64::ln)
}

/// `LOG10(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_log10_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    refuse_logarithm(&value)?;
    numeric_unary_f64(value, f64::log10)
}

/// `SIN(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_sin_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::sin)
}

/// `COS(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_cos_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::cos)
}

/// `TAN(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_tan_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::tan)
}

/// `ASIN(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_asin_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    refuse_far(&value)?;
    numeric_unary_f64(value, f64::asin)
}

/// `ACOS(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_acos_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    refuse_far(&value)?;
    numeric_unary_f64(value, f64::acos)
}

/// `ATAN(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_atan_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::atan)
}

/// `DEGREES(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_degrees_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::to_degrees)
}

/// `RADIANS(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_radians_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::to_radians)
}

/// `COT(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_cot_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, |v| 1.0 / v.tan())
}

/// `SINH(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_sinh_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::sinh)
}

/// `COSH(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_cosh_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::cosh)
}

/// `TANH(value)` as `FLOAT64`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] when the result is not a finite `FLOAT64`.
pub fn eval_tanh_expr(value: Value) -> Result<Value, ExprEvaluationError> {
    numeric_unary_f64(value, f64::tanh)
}

/// What a searched `CASE` does after one `WHEN` condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a condition selects its clause or does not"
)]
pub enum SearchedCaseWhenOutcome {
    /// The clause applies.
    Match,
    /// The next clause is tried.
    Continue,
}

/// What a searched `CASE` does after `condition`; unknown continues like false.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean.
pub fn searched_case_when_outcome(
    condition: Value,
) -> Result<SearchedCaseWhenOutcome, ExprEvaluationError> {
    match truthy(condition)? {
        Some(true) => Ok(SearchedCaseWhenOutcome::Match),
        None | Some(false) => Ok(SearchedCaseWhenOutcome::Continue),
    }
}

fn decimal_precision_to_width(precision: u64) -> u16 {
    match precision {
        0..=2 => 8,
        3..=4 => 16,
        5..=9 => 32,
        10..=18 => 64,
        19..=38 => 128,
        _ => 256,
    }
}

fn fits_signed_decimal_digits(v: i128, precision: u64) -> Result<(), ExprEvaluationError> {
    if precision == 0 {
        return if v == 0 {
            Ok(())
        } else {
            Err(ExprEvaluationError::NumericPrecisionOverflow)
        };
    }
    let digits = if v == 0 {
        1
    } else {
        v.unsigned_abs().ilog10() + 1
    };
    if u64::from(digits) > precision {
        return Err(ExprEvaluationError::NumericPrecisionOverflow);
    }
    Ok(())
}

fn fits_unsigned_decimal_digits(v: u128, precision: u64) -> Result<(), ExprEvaluationError> {
    if precision == 0 {
        return if v == 0 {
            Ok(())
        } else {
            Err(ExprEvaluationError::NumericPrecisionOverflow)
        };
    }
    let digits = if v == 0 { 1 } else { v.ilog10() + 1 };
    if u64::from(digits) > precision {
        return Err(ExprEvaluationError::NumericPrecisionOverflow);
    }
    Ok(())
}

fn fits_i256_decimal_digits(
    value: &leaph_gql::types::Int256,
    precision: u64,
) -> Result<(), ExprEvaluationError> {
    if precision == 0 {
        return if value.is_zero() {
            Ok(())
        } else {
            Err(ExprEvaluationError::NumericPrecisionOverflow)
        };
    }
    let digits = value.unsigned_decimal_digit_count();
    if digits > precision {
        return Err(ExprEvaluationError::NumericPrecisionOverflow);
    }
    Ok(())
}

fn fits_u256_decimal_digits(
    value: &leaph_gql::types::Uint256,
    precision: u64,
) -> Result<(), ExprEvaluationError> {
    if precision == 0 {
        return if value.is_zero() {
            Ok(())
        } else {
            Err(ExprEvaluationError::NumericPrecisionOverflow)
        };
    }
    let digits = value.unsigned_decimal_digit_count();
    if digits > precision {
        return Err(ExprEvaluationError::NumericPrecisionOverflow);
    }
    Ok(())
}

fn cast_signed_with_decimal_precision(
    value: Value,
    precision: u64,
) -> Result<Value, ExprEvaluationError> {
    let width = decimal_precision_to_width(precision);
    if let Value::Int256(v) = &value {
        fits_i256_decimal_digits(v, precision)?;
        if width == 256 {
            return Ok(value);
        }
        let narrowed = i128::try_from(v.0).map_err(|_| ExprEvaluationError::NumericOverflow)?;
        return narrow_signed(narrowed, width).ok_or(ExprEvaluationError::NumericOverflow);
    }
    let v = numeric_to_i128(&value)?;
    fits_signed_decimal_digits(v, precision)?;
    narrow_signed(v, width).ok_or(ExprEvaluationError::NumericOverflow)
}

fn cast_unsigned_with_decimal_precision(
    value: Value,
    precision: u64,
) -> Result<Value, ExprEvaluationError> {
    let width = decimal_precision_to_width(precision);
    if let Value::Uint256(v) = &value {
        fits_u256_decimal_digits(v, precision)?;
        if width == 256 {
            return Ok(value);
        }
        let narrowed = u128::try_from(v.0).map_err(|_| ExprEvaluationError::NumericOverflow)?;
        return narrow_unsigned(narrowed, width).ok_or(ExprEvaluationError::NumericOverflow);
    }
    let v = numeric_to_u128(&value)?;
    fits_unsigned_decimal_digits(v, precision)?;
    narrow_unsigned(v, width).ok_or(ExprEvaluationError::NumericOverflow)
}

fn cast_to_float64(value: Value) -> Result<Value, ExprEvaluationError> {
    let Some(v) = value.as_f64() else {
        return Err(ExprEvaluationError::UnsupportedNumericConversion);
    };
    if !v.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    Ok(Value::Float64(v))
}

#[cfg(feature = "f128")]
fn cast_to_float128(value: Value) -> Result<Value, ExprEvaluationError> {
    if value.is_float() {
        if let Value::Float128(v) = &value {
            if !leaph_gql::value::f128_is_finite(*v) {
                return Err(ExprEvaluationError::NonFiniteNumeric);
            }
        } else {
            let Some(v) = value.as_f64() else {
                return Err(ExprEvaluationError::UnsupportedNumericConversion);
            };
            if !v.is_finite() {
                return Err(ExprEvaluationError::NonFiniteNumeric);
            }
        }
    }
    let narrowed = value
        .as_f128()
        .ok_or(ExprEvaluationError::UnsupportedNumericConversion)?;
    if !leaph_gql::value::f128_is_finite(narrowed) {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    Ok(Value::Float128(narrowed))
}

#[cfg(feature = "f256")]
fn cast_to_float256(value: Value) -> Result<Value, ExprEvaluationError> {
    if value.is_float() {
        if let Value::Float256(v) = &value {
            if !v.is_finite() {
                return Err(ExprEvaluationError::NonFiniteNumeric);
            }
        } else {
            let Some(v) = value.as_f64() else {
                return Err(ExprEvaluationError::UnsupportedNumericConversion);
            };
            if !v.is_finite() {
                return Err(ExprEvaluationError::NonFiniteNumeric);
            }
        }
    }
    let narrowed = value
        .as_f256()
        .ok_or(ExprEvaluationError::UnsupportedNumericConversion)?;
    if !narrowed.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    Ok(Value::Float256(narrowed))
}

fn cast_to_float_precision(
    value: Value,
    precision: u64,
    scale: Option<u64>,
) -> Result<Value, ExprEvaluationError> {
    let Some(v) = value.as_f64() else {
        return Err(ExprEvaluationError::UnsupportedNumericConversion);
    };
    if !v.is_finite() {
        return Err(ExprEvaluationError::NonFiniteNumeric);
    }
    if let Some(scale) = scale {
        let decimal = Decimal::from_f64(v).ok_or(ExprEvaluationError::NumericOverflow)?;
        let rounded = decimal.round(digits(scale)?);
        if !rounded.fits(precision, scale) {
            return Err(ExprEvaluationError::NumericPrecisionOverflow);
        }
        return Ok(Value::Float64(rounded.to_f64()));
    }
    if precision == 0 {
        return if v == 0.0 {
            Ok(Value::Float64(0.0))
        } else {
            Err(ExprEvaluationError::NumericOverflow)
        };
    }
    if precision <= 16 {
        try_finite_f16_from_f64(v)?;
    } else if precision <= 24 {
        try_finite_f32_from_f64(v)?;
    }
    Ok(Value::Float64(v))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "the value is checked against the range of `i128` first"
)]
pub(crate) fn numeric_to_i128(value: &Value) -> Result<i128, ExprEvaluationError> {
    if let Some(v) = value.as_i128() {
        return Ok(v);
    }
    if let Some(v) = value.as_i256() {
        return i128::try_from(v).map_err(|_| ExprEvaluationError::NumericOverflow);
    }
    if let Value::Decimal(d) = value {
        return Ok(d.trunc().mantissa());
    }
    if let Some(f) = value.as_f64() {
        if !f.is_finite() {
            return Err(ExprEvaluationError::NonFiniteNumeric);
        }
        if f < i128::MIN as f64 || f > i128::MAX as f64 {
            return Err(ExprEvaluationError::NumericOverflow);
        }
        return Ok(f as i128);
    }
    Err(ExprEvaluationError::UnsupportedNumericConversion)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "the value is checked against the range of `u128` first"
)]
fn numeric_to_u128(value: &Value) -> Result<u128, ExprEvaluationError> {
    if let Some(v) = value.as_u128() {
        return Ok(v);
    }
    if let Some(v) = value.as_u256() {
        return u128::try_from(v).map_err(|_| ExprEvaluationError::NumericOverflow);
    }
    if let Value::Decimal(d) = value {
        return u128::try_from(d.trunc()).map_err(|_| ExprEvaluationError::NumericOverflow);
    }
    if let Some(f) = value.as_f64() {
        if !f.is_finite() {
            return Err(ExprEvaluationError::NonFiniteNumeric);
        }
        if f < 0.0 || f > u128::MAX as f64 {
            return Err(ExprEvaluationError::NumericOverflow);
        }
        return Ok(f as u128);
    }
    Err(ExprEvaluationError::UnsupportedNumericConversion)
}

fn cast_signed(value: Value, width: u16) -> Result<Value, ExprEvaluationError> {
    if width == 256
        && let Some(v) = value.as_i256()
    {
        return Ok(Value::Int256(leaph_gql::types::Int256::new(v)));
    }
    let v = numeric_to_i128(&value)?;
    narrow_signed(v, width).ok_or(ExprEvaluationError::NumericOverflow)
}

fn cast_unsigned(value: Value, width: u16) -> Result<Value, ExprEvaluationError> {
    if width == 256
        && let Some(v) = value.as_u256()
    {
        return Ok(Value::Uint256(leaph_gql::types::Uint256::new(v)));
    }
    let v = numeric_to_u128(&value)?;
    narrow_unsigned(v, width).ok_or(ExprEvaluationError::NumericOverflow)
}

/// `value` as a decimal: a float as the shortest number that reads back as it.
pub(crate) fn cast_to_decimal(value: &Value) -> Result<Decimal, ExprEvaluationError> {
    let decimal = match value {
        Value::Decimal(decimal) => Some(*decimal),
        Value::Float32(value) if value.is_finite() => Decimal::from_f32(*value),
        value if value.is_signed_int() => value
            .as_i256()
            .and_then(|value| i128::try_from(value).ok())
            .and_then(|value| Decimal::try_from(value).ok()),
        value if value.is_unsigned_int() => value
            .as_u256()
            .and_then(|value| u128::try_from(value).ok())
            .and_then(|value| Decimal::try_from(value).ok()),
        value => {
            let value = value
                .as_f64()
                .ok_or(ExprEvaluationError::UnsupportedNumericConversion)?;
            if !value.is_finite() {
                return Err(ExprEvaluationError::NonFiniteNumeric);
            }
            Decimal::from_f64(value)
        }
    };
    decimal.ok_or(ExprEvaluationError::NumericOverflow)
}

/// A scale the decimal type can round to.
fn digits(scale: u64) -> Result<u32, ExprEvaluationError> {
    u32::try_from(scale).map_err(|_| ExprEvaluationError::NumericPrecisionOverflow)
}

fn cast_decimal(
    value: &Value,
    precision: Option<u64>,
    scale: Option<u64>,
) -> Result<Value, ExprEvaluationError> {
    let decimal = cast_to_decimal(value)?;
    let Some(precision) = precision else {
        return Ok(Value::Decimal(decimal));
    };
    let scale = scale.unwrap_or(0);
    let rounded = decimal.round(digits(scale)?);
    if !rounded.fits(precision, scale) {
        return Err(ExprEvaluationError::NumericPrecisionOverflow);
    }
    Ok(Value::Decimal(rounded))
}

/// `value`, a number, as the numeric type `target`.
pub(crate) fn convert_number(
    value: Value,
    target: &ValueType,
) -> Result<Value, ExprEvaluationError> {
    let from = Kind::of(&value);
    converted(value, target).map_err(|why| match (why, Kind::declared(target)) {
        (ExprEvaluationError::NumericOverflow, Some(to)) => {
            ExprEvaluationError::Beyond(Beyond::of(to))
        }
        (ExprEvaluationError::UnsupportedNumericConversion, Some(to)) => {
            ExprEvaluationError::Uncastable(from, to)
        }
        (why, _) => why,
    })
}

fn converted(value: Value, target: &ValueType) -> Result<Value, ExprEvaluationError> {
    match target {
        ValueType::Float32 { .. } => numeric_unary_f32(value, |v| v),
        ValueType::Float64 { .. } => cast_to_float64(value),
        ValueType::Float16 { .. } => numeric_unary_f16(value, |v| v),
        ValueType::Decimal {
            precision, scale, ..
        } => cast_decimal(&value, *precision, *scale),
        ValueType::FloatPrecision { precision, scale } => {
            cast_to_float_precision(value, *precision, *scale)
        }
        ValueType::Int8 { .. } => cast_signed(value, 8),
        ValueType::Int16 { .. } => cast_signed(value, 16),
        ValueType::Int32 { .. } => cast_signed(value, 32),
        ValueType::Int64 { .. } => cast_signed(value, 64),
        ValueType::Int128 { .. } => cast_signed(value, 128),
        ValueType::Int256 { .. } => cast_signed(value, 256),
        ValueType::Uint8 { .. } => cast_unsigned(value, 8),
        ValueType::Uint16 { .. } => cast_unsigned(value, 16),
        ValueType::Uint32 { .. } => cast_unsigned(value, 32),
        ValueType::Uint64 { .. } => cast_unsigned(value, 64),
        ValueType::Uint128 { .. } => cast_unsigned(value, 128),
        ValueType::Uint256 { .. } => cast_unsigned(value, 256),
        ValueType::IntPrecision { precision, .. } => {
            cast_signed_with_decimal_precision(value, *precision)
        }
        ValueType::UintPrecision { precision, .. } => {
            cast_unsigned_with_decimal_precision(value, *precision)
        }
        #[cfg(feature = "f128")]
        ValueType::Float128 => cast_to_float128(value),
        #[cfg(feature = "f256")]
        ValueType::Float256 => cast_to_float256(value),
        _ => Err(ExprEvaluationError::UnsupportedNumericConversion),
    }
}

/// A simple `CASE operand WHEN …` over evaluated clauses: the result of the first clause that equals
/// `operand`, else `else_clause`. A clause that is `NULL` or does not compare never matches.
#[must_use]
pub fn eval_case_simple_expr(
    operand: Value,
    when_clauses: &[(Value, Value)],
    else_clause: Option<Value>,
) -> Value {
    for (condition, result) in when_clauses {
        if operand == Value::Null || *condition == Value::Null {
            continue;
        }
        if eval_compare_expr(operand.clone(), CmpOp::Eq, condition.clone()).ok()
            == Some(Value::Bool(true))
        {
            return result.clone();
        }
    }
    else_clause.unwrap_or(Value::Null)
}

/// A searched `CASE` over evaluated clauses: the first true condition's result, else `else_clause`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a non-boolean condition met before a true
/// one.
pub fn eval_case_searched_expr(
    when_clauses: &[(Value, Value)],
    else_clause: Option<Value>,
) -> Result<Value, ExprEvaluationError> {
    for (condition, result) in when_clauses {
        if searched_case_when_outcome(condition.clone())? == SearchedCaseWhenOutcome::Match {
            return Ok(result.clone());
        }
    }
    Ok(else_clause.unwrap_or(Value::Null))
}

/// `LOG(left, right)`: the logarithm of `right` to base `left`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for a base or argument that is not positive and
/// finite, and [`ExprEvaluationError::NonFiniteNumeric`] for a result outside `FLOAT64`.
pub fn eval_log_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    if left == Value::Null || right == Value::Null {
        return Ok(Value::Null);
    }
    let (Some(base), Some(x)) = (left.as_f64(), right.as_f64()) else {
        return invalid_expr_value();
    };
    refuse_logarithm(&left)?;
    refuse_logarithm(&right)?;
    if !base.is_finite() || !x.is_finite() {
        return Err(ExprEvaluationError::InvalidValue);
    }
    let out = x.log(base);
    finite_f64(out)
}

/// `MOD(left, right)`, exact for integers and decimals and with the sign of `left`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::DivisionByZero`] when `right` is zero.
pub fn eval_mod_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    eval_mod_numeric(left, right).map_err(map_numeric_op_err)
}

/// `left / right` as SQL has it: that of two integers is the integer towards zero, and any other
/// is as [`eval_binary_expr`] has it.
///
/// # Errors
///
/// As [`eval_binary_expr`].
pub fn eval_quotient_expr(left: &Value, right: &Value) -> Result<Value, ExprEvaluationError> {
    if left.is_any_int() && right.is_any_int() {
        return eval_integer_quotient(left, right).map_err(map_numeric_op_err);
    }
    eval_binary_expr(left.clone(), BinaryOp::Div, right.clone())
}

/// `POWER(left, right)`.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::NonFiniteNumeric`] for a result outside `FLOAT64`.
pub fn eval_power_expr(left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
    if left == Value::Null || right == Value::Null {
        return Ok(Value::Null);
    }
    let (Some(l), Some(r)) = (left.as_f64(), right.as_f64()) else {
        return invalid_expr_value();
    };
    if l < 0.0 && r.fract() != 0.0 {
        return Err(Undefined::ComplexPower.error());
    }
    if l == 0.0 && r < 0.0 {
        return Err(Undefined::ZeroToNegative.error());
    }
    let out = l.powf(r);
    finite_f64(out)
}

/// Arithmetic `left op right`; `+` also joins two texts.
///
/// A duration is added to a date or a time or taken from it, which stays of its type; it is added
/// to another, and multiplied or divided by a number. `-` of two dates or times is the duration
/// between them.
///
/// # Errors
///
/// Returns the [`ExprEvaluationError`] that names what the operands or the result violate.
pub fn eval_binary_expr(
    left: Value,
    op: BinaryOp,
    right: Value,
) -> Result<Value, ExprEvaluationError> {
    if left == Value::Null || right == Value::Null {
        return Ok(Value::Null);
    }

    if let BinaryOp::Add = op
        && let (Value::Text(left), Value::Text(right)) = (&left, &right)
    {
        return Ok(Value::Text(format!("{left}{right}")));
    }

    if op == BinaryOp::Sub && is_json(&left) {
        return eval_json_function(JsonFunction::Delete, vec![left, right]);
    }

    if is_temporal(&left) || is_temporal(&right) {
        return combined(&left, op, &right).map_err(|why| unlike(why, (&left, op, &right)));
    }
    if !left.is_numeric() || !right.is_numeric() {
        return Err(no_operator(&left, reckoned_by(op), &right));
    }

    eval_binary_numeric(left, op, right).map_err(map_numeric_op_err)
}

/// Why `op` makes nothing of `left` and `right`, one of which is a date, a time or a duration.
fn unlike(
    why: ExprEvaluationError,
    (left, op, right): (&Value, BinaryOp, &Value),
) -> ExprEvaluationError {
    let is_moment = |value: &&Value| is_temporal(value) && !matches!(value, Value::Duration(..));
    match why {
        ExprEvaluationError::InvalidValue => no_operator(left, reckoned_by(op), right),
        ExprEvaluationError::NumericOverflow => {
            let mut moments = [left, right].into_iter().filter(is_moment);
            let of = match (moments.next(), moments.next()) {
                (Some(moment), None) => Kind::of(moment),
                // What is between two of them is an interval too.
                _ => Kind::of(&Value::Duration(0, 0)),
            };
            ExprEvaluationError::Beyond(Beyond::of(of))
        }
        why => why,
    }
}

const fn is_json(value: &Value) -> bool {
    matches!(value, Value::Json(_))
}

fn map_numeric_op_err(err: NumericOpError) -> ExprEvaluationError {
    match err {
        NumericOpError::DivisionByZero => ExprEvaluationError::DivisionByZero,
        NumericOpError::Overflow => ExprEvaluationError::NumericOverflow,
        NumericOpError::NonFinite => ExprEvaluationError::NonFiniteNumeric,
        NumericOpError::UnsupportedConversion => ExprEvaluationError::UnsupportedNumericConversion,
        NumericOpError::InvalidOperand => ExprEvaluationError::InvalidValue,
    }
}

fn invalid_expr_value() -> Result<Value, ExprEvaluationError> {
    Err(ExprEvaluationError::InvalidValue)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::eval_cast_expr;
    use crate::wrong::said;
    use leaph_gql::types::{Int256, Uint256};

    #[test]
    fn a_document_is_compared_with_the_values_that_it_is_one_of() {
        let json = |spelt: &str| Value::Json(spelt.parse().expect("a document"));
        let text = |text: &str| Value::Text(text.to_owned());
        for (left, right, ordering) in [
            (json("1"), Value::Int32(1), Some(Ordering::Equal)),
            (json("1.5"), Value::Int64(1), Some(Ordering::Greater)),
            (Value::Float64(0.5), json("1"), Some(Ordering::Less)),
            (json("\"b\""), text("a"), Some(Ordering::Greater)),
            (json("true"), Value::Bool(true), Some(Ordering::Equal)),
            (json("[1]"), json("[1.0]"), Some(Ordering::Equal)),
            (json("\"1\""), Value::Int32(1), None),
            (json("null"), Value::Int32(1), None),
            (json("[1]"), Value::Int32(1), None),
        ] {
            for (op, is_so) in [
                (CmpOp::Eq, Some(ordering == Some(Ordering::Equal))),
                (CmpOp::Ne, Some(ordering != Some(Ordering::Equal))),
                (CmpOp::Lt, ordering.map(Ordering::is_lt)),
                (CmpOp::Ge, ordering.map(Ordering::is_ge)),
            ] {
                let given = eval_compare_expr(left.clone(), op, right.clone());
                let given = given.expect("a comparison");
                let wanted = is_so.map_or(Value::Null, Value::Bool);
                assert_eq!(given, wanted, "{left} {op:?} {right}");
            }
        }
        let both = eval_concat_expr(json("[1]"), text("[2]"));
        assert_eq!(both, Ok(json("[1, 2]")));
        let rest = eval_binary_expr(json("[\"a\", 2]"), BinaryOp::Sub, text("a"));
        assert_eq!(rest, Ok(json("[2]")));
    }

    #[test]
    fn preserves_numeric_precision_when_evaluating_arithmetic() {
        assert_eq!(
            eval_binary_expr(Value::Int8(120), BinaryOp::Add, Value::Int8(10))
                .expect("signed widening"),
            Value::Int16(130)
        );
        assert_eq!(
            eval_binary_expr(Value::Uint8(250), BinaryOp::Add, Value::Uint8(10))
                .expect("unsigned widening"),
            Value::Uint16(260)
        );
        assert_eq!(
            eval_binary_expr(Value::Int64(1), BinaryOp::Div, Value::Int64(4))
                .expect("integer division decimal"),
            Value::Decimal("0.25".parse::<Decimal>().expect("decimal"))
        );
        assert_eq!(
            eval_binary_expr(Value::Uint8(2), BinaryOp::Sub, Value::Uint8(5))
                .expect("unsigned subtraction below zero"),
            Value::Int128(-3)
        );

        let large = Value::Int256(Int256::new(ethnum::I256::from(i128::MAX)));
        assert_eq!(
            eval_binary_expr(large, BinaryOp::Add, Value::Int64(1)).expect("i256 add"),
            Value::Int256(Int256::new(ethnum::I256::from(i128::MAX) + 1))
        );
        assert_eq!(
            eval_binary_expr(Value::Int128(i128::MAX), BinaryOp::Add, Value::Int64(1))
                .expect("i128 overflow widens"),
            Value::Int256(Int256::new(ethnum::I256::from(i128::MAX) + 1))
        );
        assert_eq!(
            eval_binary_expr(Value::Uint128(u128::MAX), BinaryOp::Add, Value::Uint8(1))
                .expect("u128 overflow widens"),
            Value::Uint256(Uint256::new(ethnum::U256::from(u128::MAX) + 1))
        );
        assert_eq!(
            eval_binary_expr(
                Value::Uint128(u128::MAX),
                BinaryOp::Sub,
                Value::Uint256(Uint256::new(ethnum::U256::from(u128::MAX) + 1)),
            )
            .expect("large unsigned subtraction below zero"),
            Value::Int256(Int256::new(ethnum::I256::from(-1)))
        );
        assert_eq!(
            eval_binary_expr(
                Value::Int256(Int256::new(ethnum::I256::from(1))),
                BinaryOp::Div,
                Value::Int256(Int256::new(ethnum::I256::from(4))),
            )
            .expect("i256 fractional division"),
            Value::Decimal("0.25".parse().expect("decimal"))
        );
        assert_eq!(
            eval_binary_expr(
                Value::Uint256(Uint256::new(ethnum::U256::from(1u8))),
                BinaryOp::Div,
                Value::Uint256(Uint256::new(ethnum::U256::from(4u8))),
            )
            .expect("u256 fractional division"),
            Value::Decimal("0.25".parse().expect("decimal"))
        );
    }

    #[test]
    fn preserves_float_width_when_evaluating_arithmetic() {
        assert_eq!(
            eval_binary_expr(
                Value::Float16(half::f16::from_f32(1.5)),
                BinaryOp::Add,
                Value::Float16(half::f16::from_f32(2.0)),
            )
            .expect("f16 add"),
            Value::Float16(half::f16::from_f32(3.5))
        );
        assert_eq!(
            eval_binary_expr(Value::Float32(1.5), BinaryOp::Add, Value::Int64(2))
                .expect("f32 plus int"),
            Value::Float32(3.5)
        );
        assert_eq!(
            eval_binary_expr(
                Value::Float128(1.5f128),
                BinaryOp::Add,
                Value::Float128(2.25f128),
            )
            .expect("f128 add"),
            Value::Float128(3.75f128)
        );
        assert_eq!(
            eval_binary_expr(
                Value::Float256("1.5".parse::<f256::f256>().expect("f256")),
                BinaryOp::Add,
                Value::Int64(2),
            )
            .expect("f256 plus int"),
            Value::Float256("3.5".parse::<f256::f256>().expect("f256"))
        );
        assert_eq!(
            eval_binary_expr(
                Value::Decimal("1.25".parse::<Decimal>().expect("decimal")),
                BinaryOp::Add,
                Value::Float32(2.25),
            )
            .expect("decimal plus f32"),
            Value::Float64(3.5)
        );
        assert_eq!(
            eval_binary_expr(
                Value::Decimal("1.25".parse::<Decimal>().expect("decimal")),
                BinaryOp::Add,
                Value::Float256("2.25".parse::<f256::f256>().expect("f256")),
            )
            .expect("decimal plus f256"),
            Value::Float256("3.5".parse::<f256::f256>().expect("f256"))
        );
    }

    #[test]
    fn division_by_zero_maps_to_distinct_error() {
        assert_eq!(
            eval_binary_expr(Value::Int64(1), BinaryOp::Div, Value::Int64(0)),
            Err(ExprEvaluationError::DivisionByZero)
        );
    }

    #[test]
    fn an_infinity_compares_with_numbers_and_nan_with_nothing() {
        let compared = |left: f64, op, right: Value| {
            eval_compare_expr(Value::Float64(left), op, right).map(|is| is == Value::Bool(true))
        };
        let (above, below) = (f64::INFINITY, f64::NEG_INFINITY);
        for (left, op, right, is) in [
            (above, CmpOp::Gt, Value::Int64(5), true),
            (above, CmpOp::Le, Value::Int64(5), false),
            (below, CmpOp::Lt, Value::Int64(5), true),
            (above, CmpOp::Eq, Value::Float32(f32::INFINITY), true),
            (above, CmpOp::Gt, Value::Float64(above), false),
            (above, CmpOp::Ne, Value::Float64(below), true),
        ] {
            assert_eq!(
                compared(left, op, right.clone()),
                Ok(is),
                "{left} {op:?} {right:?}"
            );
        }
        for with in [
            Value::Int64(5),
            Value::Float64(above),
            Value::Float64(f64::NAN),
        ] {
            let refused = compared(f64::NAN, CmpOp::Eq, with);
            assert_eq!(refused, Err(ExprEvaluationError::IncomparableValues));
        }
    }

    #[test]
    fn incomparable_comparison_maps_to_distinct_error() {
        assert_eq!(
            said(eval_compare_expr(
                Value::Text("a".into()),
                CmpOp::Lt,
                Value::Int64(1)
            )),
            "operator does not exist: text < bigint"
        );
    }

    #[test]
    fn in_list_matches_any_element() {
        assert_eq!(
            eval_in_list_expr(
                Value::Int64(2),
                &[Value::Int64(1), Value::Int64(2), Value::Int64(3)]
            )
            .expect("in list match"),
            Value::Bool(true)
        );
    }

    #[test]
    fn in_list_without_match_is_false() {
        assert_eq!(
            eval_in_list_expr(Value::Int64(9), &[Value::Int64(1), Value::Int64(2)])
                .expect("in list without match"),
            Value::Bool(false)
        );
    }

    #[test]
    fn in_list_over_empty_list_is_false() {
        assert_eq!(
            eval_in_list_expr(Value::Int64(1), &[]).expect("empty in list"),
            Value::Bool(false)
        );
    }

    #[test]
    fn in_list_null_left_operand_is_unknown() {
        assert_eq!(
            eval_in_list_expr(Value::Null, &[Value::Int64(1)]).expect("null left operand"),
            Value::Null
        );
    }

    #[test]
    fn in_list_null_element_makes_non_match_unknown() {
        // A Null element cannot prove or disprove membership: without a match the
        // result stays UNKNOWN even though other elements compared false.
        assert_eq!(
            eval_in_list_expr(Value::Int64(9), &[Value::Int64(1), Value::Null])
                .expect("null element"),
            Value::Null
        );
    }

    #[test]
    fn in_list_match_outranks_unknown_elements() {
        // A proven match wins over an unknown comparison elsewhere in the list.
        assert_eq!(
            eval_in_list_expr(Value::Int64(1), &[Value::Int64(1), Value::Null])
                .expect("match with null element"),
            Value::Bool(true)
        );
    }

    #[test]
    fn in_list_numeric_widening_matches_across_widths() {
        // Equality follows the existing compare semantics: exact numerics compare
        // across widths (Uint8(5) equals Int64(5)).
        assert_eq!(
            eval_in_list_expr(Value::Uint8(5), &[Value::Int64(5)]).expect("cross-width equality"),
            Value::Bool(true)
        );
    }

    #[test]
    fn in_list_type_mismatch_fails_closed() {
        // Eager evaluation: every element is compared, so a mismatch anywhere errors
        // through the same NoOperator path as the desugared OR-chain.
        assert_eq!(
            said(eval_in_list_expr(
                Value::Int64(1),
                &[Value::Int64(2), Value::Text("a".into())]
            )),
            "operator does not exist: bigint = text"
        );
    }

    #[test]
    fn not_in_list_negation_follows_three_valued_logic() {
        let negate = |value| eval_not_expr(value).expect("three-valued not");
        // true -> false
        assert_eq!(
            negate(eval_in_list_expr(Value::Int64(1), &[Value::Int64(1)]).expect("match")),
            Value::Bool(false)
        );
        // false -> true
        assert_eq!(
            negate(eval_in_list_expr(Value::Int64(1), &[Value::Int64(2)]).expect("no match")),
            Value::Bool(true)
        );
        // UNKNOWN stays UNKNOWN
        assert_eq!(
            negate(
                eval_in_list_expr(Value::Null, &[Value::Int64(2)]).expect("unknown left operand")
            ),
            Value::Null
        );
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn string_predicates_match_by_kind() {
        use leaph_gql::ast::StringPredicateKind as K;
        let text = Value::Text("Ada Lovelace".into());
        for (kind, pattern, expected) in [
            (K::StartsWith, "Ada", true),
            (K::StartsWith, "Lovelace", false),
            (K::EndsWith, "lace", true),
            (K::EndsWith, "Ada", false),
            (K::Contains, "Love", true),
            (K::Contains, "love", false),
            (K::ILike, "ADA LOVELACE", true),
            (K::ILike, "ada", false),
        ] {
            assert_eq!(
                eval_string_predicate_expr(text.clone(), kind, Value::Text(pattern.into()), None)
                    .unwrap_or_else(|err| panic!("{kind:?} '{pattern}' must evaluate: {err:?}")),
                Value::Bool(expected),
                "{kind:?} '{pattern}'"
            );
        }
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn string_predicate_null_operand_is_unknown() {
        use leaph_gql::ast::StringPredicateKind as K;
        for kind in [K::StartsWith, K::EndsWith, K::Contains, K::ILike, K::Like] {
            // Either side Null makes the predicate UNKNOWN.
            assert_eq!(
                eval_string_predicate_expr(Value::Null, kind, Value::Text("Ada".into()), None)
                    .expect("null left operand"),
                Value::Null,
                "{kind:?} null left operand"
            );
            assert_eq!(
                eval_string_predicate_expr(Value::Text("Ada".into()), kind, Value::Null, None)
                    .expect("null pattern"),
                Value::Null,
                "{kind:?} null pattern"
            );
        }
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn negated_string_predicate_follows_three_valued_logic() {
        use leaph_gql::ast::StringPredicateKind as K;
        let negate = |value| eval_not_expr(value).expect("three-valued not");
        for kind in [K::StartsWith, K::EndsWith, K::Contains, K::ILike, K::Like] {
            let matched = eval_string_predicate_expr(
                Value::Text("Ada".into()),
                kind,
                Value::Text("Ada".into()),
                None,
            )
            .expect("matched operand");
            let unmatched = eval_string_predicate_expr(
                Value::Text("Ada".into()),
                kind,
                Value::Text("zzz-never".into()),
                None,
            )
            .expect("unmatched operand");
            assert_eq!(negate(matched), Value::Bool(false), "{kind:?} true->false");
            assert_eq!(negate(unmatched), Value::Bool(true), "{kind:?} false->true");
            let unknown =
                eval_string_predicate_expr(Value::Null, kind, Value::Text("Ada".into()), None)
                    .expect("unknown operand");
            assert_eq!(
                negate(unknown),
                Value::Null,
                "{kind:?} UNKNOWN stays UNKNOWN"
            );
        }
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn like_match_implies_extracted_literal_prefix() {
        use leaph_gql::ast::StringPredicateKind as K;
        use leaph_gql_planner::anchor::like_literal_prefix;

        // Differential fuzz: a LIKE match must start with the planner's
        // extracted prefix, or the fused interval could miss rows (fail
        // direction: over-narrow is fatal, over-wide is just slow). The
        // alphabet is heavy on wildcards, both escapes, and multi-byte scalars
        // to stress escape resolution and char-boundary slicing. Each case
        // runs under the default backslash escape and under an explicit `#`
        // escape (where `\` is ordinary and `#` is special).
        let pieces = ["a", "%", "_", "\\", "#", "\u{e9}", "b"];
        let mut state: u64 = 0x1234_5678_9abc_def1;
        // A number below `bound`, which is small.
        let mut next = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::from(state.to_le_bytes()[0]) % bound
        };
        let mut checked = 0;
        for _ in 0..3000 {
            let plen = next(7);
            let tlen = next(7);
            let pattern: String = (0..plen).map(|_| pieces[next(pieces.len())]).collect();
            let text: String = (0..tlen).map(|_| pieces[next(pieces.len())]).collect();
            for escape in [None, Some('#')] {
                let escape_value = escape.map(|e| Value::Text(e.to_string()));
                let matched = eval_string_predicate_expr(
                    Value::Text(text.clone()),
                    K::Like,
                    Value::Text(pattern.clone()),
                    escape_value,
                )
                .expect("LIKE fuzz inputs are always Text");
                if matched == Value::Bool(true) {
                    checked += 1;
                    let prefix = like_literal_prefix(&pattern, escape);
                    assert!(
                        text.starts_with(prefix.as_ref()),
                        "LIKE match text={text:?} pattern={pattern:?} escape={escape:?} must start with {prefix:?}"
                    );
                }
            }
        }
        assert!(checked > 100, "fuzz must exercise matches, got {checked}");
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn like_and_ilike_apply_sql_wildcard_semantics() {
        use leaph_gql::ast::StringPredicateKind as K;
        // `%`/`_` are wildcards; `\\` escapes them.
        // (text, pattern, like_expected, ilike_pattern, ilike_expected)
        for (text, pattern, like_expected) in [
            ("100%", "100%", true), // exact text still matches
            ("100", "100%", true),  // `%` matches the empty run
            ("100 whatsoever", "100%", true),
            ("x100", "100%", false),
            ("a_b", "A_B", false), // LIKE is case-sensitive
            ("a_b", "a_b", true),
            ("axb", "a_b", true), // `_` matches one scalar
            ("axxb", "a_b", false),
            ("100%", "100\\%", true), // escaped `%` matches a literal
            ("100x", "100\\%", false),
            ("a_b", "a\\_b", true),
            ("axb", "a\\_b", false),
            ("", "%", true),
            ("", "", true),
            ("Ada", "", false),
            ("Müller", "M_ller", true), // `_` spans a multi-byte scalar
            ("trail\\", "trail\\\\", true), // `\\\\` matches one backslash
        ] {
            assert_eq!(
                eval_string_predicate_expr(
                    Value::Text(text.into()),
                    K::Like,
                    Value::Text(pattern.into()),
                    None
                )
                .unwrap_or_else(|err| panic!("LIKE '{text}' '{pattern}': {err:?}")),
                Value::Bool(like_expected),
                "LIKE '{text}' '{pattern}'"
            );
        }
        for (text, pattern, expected) in [
            ("Ada Lovelace", "ADA LOVELACE", true), // no wildcards: folded equality
            ("Ada Lovelace", "ada%", true),
            ("Ada Lovelace", "%LOVE%", true),
            ("Ada Lovelace", "ada", false),
            ("Müller", "MÜLLER", true),
            ("100%", "100\\%", true), // escape survives folding
        ] {
            assert_eq!(
                eval_string_predicate_expr(
                    Value::Text(text.into()),
                    K::ILike,
                    Value::Text(pattern.into()),
                    None
                )
                .unwrap_or_else(|err| panic!("ILIKE '{text}' '{pattern}': {err:?}")),
                Value::Bool(expected),
                "ILIKE '{text}' '{pattern}'"
            );
        }
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn ilike_folds_unicode_case_not_ascii_only() {
        use leaph_gql::ast::StringPredicateKind as K;
        assert_eq!(
            eval_string_predicate_expr(
                Value::Text("Müller".into()),
                K::ILike,
                Value::Text("MÜLLER".into()),
                None
            )
            .expect("unicode case folding"),
            Value::Bool(true)
        );
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn string_predicate_non_text_operand_fails_closed() {
        use leaph_gql::ast::StringPredicateKind as K;
        for kind in [K::StartsWith, K::EndsWith, K::Contains, K::ILike, K::Like] {
            assert_eq!(
                eval_string_predicate_expr(Value::Int64(1), kind, Value::Text("1".into()), None)
                    .map_err(|why| matches!(why, ExprEvaluationError::NoOperator(_))),
                Err(true),
                "{kind:?} non-text left operand"
            );
            assert_eq!(
                eval_string_predicate_expr(Value::Text("Ada".into()), kind, Value::Int64(1), None)
                    .map_err(|why| matches!(why, ExprEvaluationError::NoOperator(_))),
                Err(true),
                "{kind:?} non-text pattern"
            );
        }
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn like_escape_clause_replaces_default_escape() {
        use leaph_gql::ast::StringPredicateKind as K;
        let text = |s: &str| Value::Text(s.into());
        // (text, pattern, escape, expected)
        for (t, p, e, expected) in [
            ("100%", "100#%", Some("#"), true), // kill: `#%` is a literal `%`
            ("100x", "100#%", Some("#"), false),
            ("a_b", "a#_b", Some("#"), true), // kill: `#_` is a literal `_`
            ("axb", "a#_b", Some("#"), false),
            ("a#b", "a##b", Some("#"), true),  // escaped escape char
            ("a\\b", "a\\b", Some("#"), true), // backslash ordinary, not special
            ("100%", "100\\%", None, true),    // omitted clause keeps the default
            ("100%", "100\\%", Some("#"), false), // kill: replacement, not addition
            ("a#", "a#", Some("#"), true),     // trailing escape is literal
            ("", "%", Some("#"), true),
            ("a\\b", "a\\_", Some(""), true), // an empty one leaves none
            ("a_", "a\\_", Some(""), false),
        ] {
            assert_eq!(
                eval_string_predicate_expr(text(t), K::Like, text(p), e.map(text))
                    .unwrap_or_else(|err| panic!("LIKE '{t}' '{p}' ESCAPE {e:?}: {err:?}")),
                Value::Bool(expected),
                "LIKE '{t}' '{p}' ESCAPE {e:?}"
            );
        }
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn like_escape_clause_fail_closed() {
        use leaph_gql::ast::StringPredicateKind as K;
        let text = |s: &str| Value::Text(s.into());
        // Multi-scalar and non-Text escapes never match — they error.
        for (escape, why) in [
            (text("##"), Undefined::EscapeString.error()),
            (Value::Int64(1), ExprEvaluationError::IncomparableValues),
        ] {
            assert_eq!(
                eval_string_predicate_expr(text("100%"), K::Like, text("100%"), Some(escape)),
                Err(why),
                "bad escape must fail closed"
            );
        }
        // A NULL escape is UNKNOWN under 3VL, like a NULL pattern.
        assert_eq!(
            eval_string_predicate_expr(text("100%"), K::Like, text("100%"), Some(Value::Null))
                .expect("null escape"),
            Value::Null
        );
        // NULL operands stay UNKNOWN even with an explicit escape.
        assert_eq!(
            eval_string_predicate_expr(Value::Null, K::Like, text("100%"), Some(text("#")))
                .expect("null left with escape"),
            Value::Null
        );
    }

    #[cfg(feature = "cypher")]
    #[test]
    fn ilike_escape_clause_folds_with_operands() {
        use leaph_gql::ast::StringPredicateKind as K;
        let text = |s: &str| Value::Text(s.into());
        assert_eq!(
            eval_string_predicate_expr(text("100% X"), K::ILike, text("100#% x"), Some(text("#")))
                .expect("ILIKE with ESCAPE"),
            Value::Bool(true)
        );
        // A cased escape folds with the operands: `K` matches `k`.
        assert_eq!(
            eval_string_predicate_expr(text("100% x"), K::ILike, text("100K% X"), Some(text("k")))
                .expect("ILIKE with cased ESCAPE"),
            Value::Bool(true)
        );
        // Kill: a fold that stops being one scalar (`İ` folds to two)
        // fails closed instead of silently reverting to the default escape.
        assert_eq!(
            eval_string_predicate_expr(text("100%"), K::ILike, text("100%"), Some(text("İ"))),
            Err(Undefined::EscapeString.error()),
            "fold-collapsed escape must fail closed"
        );
    }

    #[test]
    fn an_exact_number_is_raised_to_one_that_there_is_room_for() {
        let why = eval_exp_expr(Value::Decimal("1000".parse().expect("a number")));
        let why = why.expect_err("no value");
        assert_eq!(why.to_string(), "value overflows numeric format");
        assert!(matches!(why, ExprEvaluationError::Beyond(why) if !why.is_time()));
        let why = eval_exp_expr(Value::Float64(1000.0));
        assert_eq!(why, Err(ExprEvaluationError::NonFiniteNumeric));
    }

    #[test]
    fn non_finite_float_division_maps_to_distinct_error() {
        assert_eq!(
            eval_binary_expr(Value::Float32(1.0), BinaryOp::Div, Value::Float32(0.0)),
            Err(ExprEvaluationError::NonFiniteNumeric)
        );
    }

    #[test]
    fn preserves_numeric_precision_when_comparing_values() {
        assert_eq!(
            compare_property_values(
                &Value::Float128(1.0f128 + f128::EPSILON),
                &Value::Float128(1.0f128),
            ),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_property_values(
                &Value::Float256("1.0000000000000000000000000000000000001".parse().unwrap()),
                &Value::Float256("1.0000000000000000000000000000000000000".parse().unwrap()),
            ),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn abs_null_is_null() {
        assert_eq!(eval_abs_expr(Value::Null).expect("abs null"), Value::Null);
    }

    #[test]
    fn abs_widens_int32_min() {
        assert_eq!(
            eval_abs_expr(Value::Int32(i32::MIN)).expect("abs i32 min"),
            Value::Int64(2_147_483_648)
        );
    }

    #[test]
    fn abs_widens_int64_min() {
        assert_eq!(
            eval_abs_expr(Value::Int64(i64::MIN)).expect("abs i64 min"),
            Value::Int128(i128::from(i64::MAX) + 1)
        );
    }

    #[test]
    fn eval_case_searched_unknown_condition_falls_through() {
        let result = eval_case_searched_expr(
            &[
                (Value::Null, Value::Int32(1)),
                (Value::Bool(true), Value::Int32(2)),
            ],
            Some(Value::Int32(3)),
        )
        .expect("case searched");
        assert_eq!(result, Value::Int32(2));
    }

    #[test]
    fn eval_case_searched_all_unknown_uses_else() {
        let result =
            eval_case_searched_expr(&[(Value::Null, Value::Int32(1))], Some(Value::Int32(3)))
                .expect("case searched");
        assert_eq!(result, Value::Int32(3));
    }

    #[test]
    fn cast_large_float32_errors() {
        let err = eval_cast_expr(
            Value::Float64(1e40),
            &ValueType::Float32 {
                keyword: leaph_gql::ast::Keyword::new("FLOAT32"),
            },
        )
        .expect_err("large float32 cast");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn floor_of_a_large_float64_stays_float64() {
        let floor = eval_floor_expr(Value::Float64(1e40));
        assert_eq!(floor, Ok(Value::Float64(1e40)));
    }

    #[test]
    fn cast_int8_returns_int8() {
        let result = eval_cast_expr(
            Value::Float64(42.0),
            &ValueType::Int8 {
                keyword: leaph_gql::ast::Keyword::new("INT8"),
            },
        )
        .expect("int8 cast");
        assert_eq!(result, Value::Int8(42));
    }

    #[test]
    fn cast_int8_overflow_errors() {
        let err = eval_cast_expr(
            Value::Float64(1e40),
            &ValueType::Int8 {
                keyword: leaph_gql::ast::Keyword::new("INT8"),
            },
        )
        .expect_err("int8 overflow cast");
        assert_eq!(err, ExprEvaluationError::NumericOverflow);
    }

    #[test]
    fn cast_float64_non_finite_errors() {
        let err = eval_cast_expr(
            Value::Float64(f64::NAN),
            &ValueType::Float64 {
                keyword: leaph_gql::ast::Keyword::new("FLOAT64"),
            },
        )
        .expect_err("nan float64 cast");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn cast_float16_returns_float16() {
        let result = eval_cast_expr(
            Value::Float64(1.5),
            &ValueType::Float16 {
                keyword: leaph_gql::ast::Keyword::new("FLOAT16"),
            },
        )
        .expect("float16 cast");
        assert_eq!(result, Value::Float16(half::f16::from_f64(1.5)));
    }

    #[test]
    fn cast_float16_large_errors() {
        let err = eval_cast_expr(
            Value::Float64(1e40),
            &ValueType::Float16 {
                keyword: leaph_gql::ast::Keyword::new("FLOAT16"),
            },
        )
        .expect_err("large float16 cast");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn case_searched_all_unknown_no_else_is_null() {
        let result = eval_case_searched_expr(&[(Value::Null, Value::Int32(1))], None)
            .expect("case searched");
        assert_eq!(result, Value::Null);
    }

    #[test]
    fn a_root_has_all_the_digits_of_a_float() {
        let root = eval_sqrt_expr(Value::Int64(2)).expect("a root");
        assert_eq!(root, Value::Float64(std::f64::consts::SQRT_2));
        let power = eval_power_expr(Value::Int64(10), Value::Int64(100)).expect("a power");
        assert_eq!(power, Value::Float64(1e100));
        let log = eval_log_expr(Value::Int64(2), Value::Int64(1 << 40)).expect("a logarithm");
        assert_eq!(log, Value::Float64(40.0));
        assert_eq!(eval_sqrt_expr(Value::Null), Ok(Value::Null));
        let refused = eval_sqrt_expr(Value::Bool(true));
        assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
        let refused = eval_ln_expr(Value::Int64(0));
        assert_eq!(said(refused), "cannot take logarithm of zero");
    }

    #[test]
    fn a_power_beyond_every_float_errors() {
        let err =
            eval_power_expr(Value::Float64(1e200), Value::Float64(2.0)).expect_err("large power");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn mod_of_large_floats_stays_float64() {
        let rest = eval_mod_expr(Value::Float64(1e40), Value::Float64(1e41));
        assert_eq!(rest, Ok(Value::Float64(1e40)));
    }

    #[test]
    fn cast_int_precision_returns_int32() {
        let result = eval_cast_expr(
            Value::Int32(42),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 9,
            },
        )
        .expect("int precision cast");
        assert_eq!(result, Value::Int32(42));
    }

    #[test]
    fn cast_int_precision_10_returns_int64() {
        let result = eval_cast_expr(
            Value::Int32(42),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 10,
            },
        )
        .expect("int(10) precision cast");
        assert_eq!(result, Value::Int64(42));
    }

    #[test]
    fn cast_int_precision_digit_limit_errors() {
        let err = eval_cast_expr(
            Value::Int32(999),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 2,
            },
        )
        .expect_err("too many digits for int(2)");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_int_precision_digit_overflow_differs_from_width_overflow() {
        let digit_err = eval_cast_expr(
            Value::Int32(999),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 2,
            },
        )
        .expect_err("too many digits for int(2)");
        assert_eq!(digit_err, ExprEvaluationError::NumericPrecisionOverflow);

        let width_err = eval_cast_expr(
            Value::Int32(100_000),
            &ValueType::Int16 {
                keyword: leaph_gql::ast::Keyword::new("INT16"),
            },
        )
        .expect_err("int16 width overflow");
        assert_eq!(width_err.to_string(), "smallint out of range");
    }

    #[test]
    fn cast_uint_precision_digit_overflow_differs_from_width_overflow() {
        let digit_err = eval_cast_expr(
            Value::Uint32(999),
            &ValueType::UintPrecision {
                keyword: leaph_gql::ast::Keyword::new("UINT"),
                precision: 2,
            },
        )
        .expect_err("too many digits for uint(2)");
        assert_eq!(digit_err, ExprEvaluationError::NumericPrecisionOverflow);

        let width_err = eval_cast_expr(
            Value::Uint32(100_000),
            &ValueType::Uint16 {
                keyword: leaph_gql::ast::Keyword::new("UINT16"),
            },
        )
        .expect_err("uint16 width overflow");
        assert_eq!(width_err, ExprEvaluationError::NumericOverflow);
    }

    #[test]
    fn cast_to_decimal_from_f64_overflow_errors() {
        let err = eval_cast_expr(
            Value::Float64(1e38),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: None,
                scale: None,
            },
        )
        .expect_err("unrepresentable float to decimal");
        assert_eq!(err.to_string(), "value overflows numeric format");
    }

    #[test]
    fn cast_uint_precision_returns_uint32() {
        let result = eval_cast_expr(
            Value::Uint32(42),
            &ValueType::UintPrecision {
                keyword: leaph_gql::ast::Keyword::new("UINT"),
                precision: 9,
            },
        )
        .expect("uint precision cast");
        assert_eq!(result, Value::Uint32(42));
    }

    #[test]
    fn cast_uint_precision_digit_limit_errors() {
        let err = eval_cast_expr(
            Value::Uint32(999),
            &ValueType::UintPrecision {
                keyword: leaph_gql::ast::Keyword::new("UINT"),
                precision: 2,
            },
        )
        .expect_err("too many digits for uint(2)");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_int256_precision_narrows_to_int64() {
        let int256 = Int256::parse("1000000000000000").expect("int256");
        let result = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 18,
            },
        )
        .expect("int256 precision cast");
        assert_eq!(result, Value::Int64(1_000_000_000_000_000));
    }

    #[test]
    fn cast_int256_to_decimal() {
        let int256 = Int256::parse("42").expect("int256");
        let result = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: None,
                scale: None,
            },
        )
        .expect("int256 to decimal");
        let Value::Decimal(decimal) = result else {
            panic!("expected decimal");
        };
        assert_eq!(decimal.to_string(), "42");
    }

    #[test]
    fn cast_float_precision_with_scale_rounds_fraction() {
        let result = eval_cast_expr(
            Value::Float64(12.345),
            &ValueType::FloatPrecision {
                precision: 4,
                scale: Some(2),
            },
        )
        .expect("rounds into float(4,2)");
        assert_eq!(result, Value::Float64(12.35));
    }

    #[test]
    fn cast_float_precision_with_scale_rejects_after_round() {
        let err = eval_cast_expr(
            Value::Float64(999.945),
            &ValueType::FloatPrecision {
                precision: 4,
                scale: Some(2),
            },
        )
        .expect_err("integer part too wide after round");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_float_precision_with_scale_rejects_large_integer_part() {
        let err = eval_cast_expr(
            Value::Float64(999.9),
            &ValueType::FloatPrecision {
                precision: 4,
                scale: Some(2),
            },
        )
        .expect_err("integer part too wide");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_float_precision_with_scale_accepts_in_range() {
        let result = eval_cast_expr(
            Value::Float64(99.99),
            &ValueType::FloatPrecision {
                precision: 4,
                scale: Some(2),
            },
        )
        .expect("float(4,2) in range");
        assert_eq!(result, Value::Float64(99.99));
    }

    #[test]
    fn cast_decimal_with_precision_scale_rejects_overflow() {
        let err = eval_cast_expr(
            Value::Int32(12_345),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: Some(4),
                scale: Some(2),
            },
        )
        .expect_err("decimal(4,2) integer overflow");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_decimal_with_precision_only_defaults_scale_zero() {
        let err = eval_cast_expr(
            Value::Int32(12_345),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: Some(4),
                scale: None,
            },
        )
        .expect_err("decimal(4) overflow");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_decimal_with_precision_scale_rounds_fraction() {
        let result = eval_cast_expr(
            Value::Float64(12.345),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: Some(4),
                scale: Some(2),
            },
        )
        .expect("decimal(4,2) rounds");
        let Value::Decimal(decimal) = result else {
            panic!("expected decimal");
        };
        assert_eq!(decimal.to_string(), "12.35");
    }

    #[test]
    fn cast_decimal_with_precision_scale_rejects_float_overflow() {
        let err = eval_cast_expr(
            Value::Float64(999.9),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: Some(4),
                scale: Some(2),
            },
        )
        .expect_err("decimal(4,2) overflow");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_decimal_with_precision_scale_accepts_in_range() {
        let result = eval_cast_expr(
            Value::Float64(99.99),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: Some(4),
                scale: Some(2),
            },
        )
        .expect("decimal(4,2) in range");
        let Value::Decimal(decimal) = result else {
            panic!("expected decimal");
        };
        assert_eq!(decimal.to_string(), "99.99");
    }

    #[test]
    fn cast_int256_precision_digit_limit_errors() {
        let int256 = Int256::parse("1000").expect("int256");
        let err = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 2,
            },
        )
        .expect_err("too many digits for int(2)");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_negative_int256_precision_narrows_to_int64() {
        let int256 = Int256::parse("-1000000000000000").expect("int256");
        let result = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 18,
            },
        )
        .expect("negative int256 precision cast");
        assert_eq!(result, Value::Int64(-1_000_000_000_000_000));
    }

    #[test]
    fn cast_float_precision_16_rejects_f16_overflow() {
        let err = eval_cast_expr(
            Value::Float64(70_000.0),
            &ValueType::FloatPrecision {
                precision: 16,
                scale: None,
            },
        )
        .expect_err("float(16) overflow");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn cast_uint256_precision_narrows_to_uint64() {
        let uint256 = Uint256::parse("1000000000000000").expect("uint256");
        let result = eval_cast_expr(
            Value::Uint256(uint256),
            &ValueType::UintPrecision {
                keyword: leaph_gql::ast::Keyword::new("UINT"),
                precision: 18,
            },
        )
        .expect("uint256 precision cast");
        assert_eq!(result, Value::Uint64(1_000_000_000_000_000));
    }

    #[test]
    fn cast_float_precision_binary_24_rejects_large_value() {
        let err = eval_cast_expr(
            Value::Float64(1e40),
            &ValueType::FloatPrecision {
                precision: 24,
                scale: None,
            },
        )
        .expect_err("float32-range overflow");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn cast_float_precision_returns_float64() {
        let result = eval_cast_expr(
            Value::Float32(2.5),
            &ValueType::FloatPrecision {
                precision: 10,
                scale: None,
            },
        )
        .expect("float precision cast");
        assert_eq!(result, Value::Float64(2.5));
    }

    #[test]
    fn a_float32_casts_to_the_decimal_that_shows_it() {
        let shown = "0.1".parse().map(Value::Decimal).expect("a decimal");
        let decimal = eval_cast_expr(
            Value::Float32(0.1),
            &ValueType::Decimal {
                keyword: leaph_gql::ast::Keyword::new("DECIMAL"),
                precision: None,
                scale: None,
            },
        );
        assert_eq!(decimal, Ok(shown));
    }

    #[test]
    fn cast_decimal_to_int32() {
        let decimal = "123.45".parse::<Decimal>().expect("decimal");
        let result = eval_cast_expr(
            Value::Decimal(decimal),
            &ValueType::Int32 {
                keyword: leaph_gql::ast::Keyword::new("INT32"),
            },
        )
        .expect("decimal to int32");
        assert_eq!(result, Value::Int32(123));
    }

    #[test]
    fn cast_decimal_to_int32_overflow() {
        let decimal = "100000000000000000000"
            .parse::<Decimal>()
            .expect("large decimal");
        let err = eval_cast_expr(
            Value::Decimal(decimal),
            &ValueType::Int32 {
                keyword: leaph_gql::ast::Keyword::new("INT32"),
            },
        )
        .expect_err("decimal overflow");
        assert_eq!(err.to_string(), "integer out of range");
    }

    #[test]
    fn cast_int256_min_int_precision_does_not_panic() {
        let int256 = Int256::new(ethnum::I256::MIN);
        let err = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 38,
            },
        )
        .expect_err("int256 min exceeds int(38) digit limit");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_int256_min_int_precision_76_errors() {
        let int256 = Int256::new(ethnum::I256::MIN);
        let err = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 76,
            },
        )
        .expect_err("int256 min exceeds int(76) digit limit");
        assert_eq!(err, ExprEvaluationError::NumericPrecisionOverflow);
    }

    #[test]
    fn cast_int256_min_int_precision_77_ok() {
        let int256 = Int256::new(ethnum::I256::MIN);
        let result = eval_cast_expr(
            Value::Int256(int256),
            &ValueType::IntPrecision {
                keyword: leaph_gql::ast::Keyword::new("INT"),
                precision: 77,
            },
        )
        .expect("int256 min fits int(77)");
        assert_eq!(result, Value::Int256(int256));
    }

    #[test]
    fn cast_to_float128_from_float32() {
        let result =
            eval_cast_expr(Value::Float32(2.5), &ValueType::Float128).expect("float128 cast");
        assert_eq!(result, Value::Float128(2.5f128));
    }

    #[test]
    fn cast_to_float256_from_float32() {
        let result =
            eval_cast_expr(Value::Float32(2.5), &ValueType::Float256).expect("float256 cast");
        let Value::Float256(decimal) = result else {
            panic!("expected float256");
        };
        assert_eq!(decimal, f256::f256::from(2.5f64));
    }

    #[test]
    fn cast_to_float128_non_finite_errors() {
        let err = eval_cast_expr(Value::Float64(f64::NAN), &ValueType::Float128)
            .expect_err("float128 non-finite");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn cast_to_float128_nan_errors() {
        let nan = f128::from_bits((0x7FFFu128 << 112) | 1);
        let err =
            eval_cast_expr(Value::Float128(nan), &ValueType::Float128).expect_err("float128 nan");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn cast_to_float256_non_finite_errors() {
        let err = eval_cast_expr(Value::Float64(f64::NAN), &ValueType::Float256)
            .expect_err("float256 non-finite");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }

    #[test]
    fn cast_float128_identity_preserves_value() {
        let fine = 1.0f128 + f128::from(2f64.powi(-55));
        let original = Value::Float128(fine);
        let result =
            eval_cast_expr(original.clone(), &ValueType::Float128).expect("float128 identity cast");
        assert_eq!(result, original);
    }

    #[test]
    fn cast_float128_large_finite_identity_preserves_value() {
        let large = f128::from(f64::MAX) * 2.0f128;
        let original = Value::Float128(large);
        let result = eval_cast_expr(original.clone(), &ValueType::Float128)
            .expect("large finite float128 identity cast");
        assert_eq!(result, original);
    }

    #[test]
    fn cast_float256_identity_preserves_value() {
        let original = Value::Float256(
            "1.234567890123456789012345678901234567890123456789"
                .parse::<f256::f256>()
                .expect("high-precision f256"),
        );
        let result =
            eval_cast_expr(original.clone(), &ValueType::Float256).expect("float256 identity cast");
        assert_eq!(result, original);
    }

    #[test]
    fn cast_float256_large_finite_identity_preserves_value() {
        let large = "1e400".parse::<f256::f256>().expect("large finite f256");
        let original = Value::Float256(large);
        let result = eval_cast_expr(original.clone(), &ValueType::Float256)
            .expect("large finite float256 identity cast");
        assert_eq!(result, original);
    }

    #[test]
    fn cast_float256_to_float128_unsupported() {
        let finite = f256::f256::from(2.5f64);
        let err = eval_cast_expr(Value::Float256(finite), &ValueType::Float128)
            .expect_err("float256 to float128");
        assert_eq!(err, ExprEvaluationError::UnsupportedNumericConversion);
    }

    #[test]
    fn eval_log_non_finite_result_errors() {
        let err =
            eval_log_expr(Value::Float64(1.0), Value::Float64(2.0)).expect_err("log non-finite");
        assert_eq!(err, ExprEvaluationError::NonFiniteNumeric);
    }
}
