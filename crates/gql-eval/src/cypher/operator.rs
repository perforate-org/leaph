//! Cypher's operators, where they answer other than GQL's.

use std::cmp::Ordering;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, CmpOp, CypherFunction, StringPredicateKind};

use super::eval_cypher_function;
use crate::scalar::{
    ExprEvaluationError, compare_property_values, eval_binary_expr, eval_quotient_expr,
    eval_string_predicate_expr,
};

/// An operator as Cypher has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CypherOperator {
    /// A comparison. Values of kinds that do not compare are not equal, and which comes first is
    /// unknown. Lists and maps are compared entry by entry, where a `NULL` is unknown.
    Compare(CmpOp),
    /// Whether the first is equal to any of the others, as [`Self::Compare`] has it.
    In,
    /// Arithmetic. That of two integers is an integer, and `+` joins lists, puts a value into one,
    /// and writes a number or a truth value after a text.
    Binary(BinaryOp),
    /// A predicate on texts, unknown of anything else.
    Like(StringPredicateKind),
    /// How many entries a list or a map has, or characters a text.
    Size,
}

/// What `operator` makes of `args`.
///
/// # Errors
///
/// Those of [`eval_binary_expr`] and [`eval_string_predicate_expr`], and
/// [`ExprEvaluationError::InvalidValue`] for a number of `args` that `operator` does not take.
pub fn eval_cypher_operator(
    operator: CypherOperator,
    args: Vec<Value>,
) -> Result<Value, ExprEvaluationError> {
    let known = |truth: Option<bool>| truth.map_or(Value::Null, Value::Bool);
    if operator == CypherOperator::In {
        let (of, all) = args
            .split_first()
            .ok_or(ExprEvaluationError::InvalidValue)?;
        return Ok(known(any(all.iter().map(|one| equal(of, one)))));
    }
    if operator == CypherOperator::Size {
        return size(&args);
    }
    let mut args = args.into_iter();
    let (Some(left), Some(right)) = (args.next(), args.next()) else {
        return Err(ExprEvaluationError::InvalidValue);
    };
    match operator {
        CypherOperator::Compare(op) => Ok(known(holds(&left, op, &right))),
        CypherOperator::Binary(BinaryOp::Div) => match (&left, &right) {
            (Value::Null, _) | (_, Value::Null) => Ok(Value::Null),
            _ => eval_quotient_expr(&left, &right),
        },
        CypherOperator::Binary(op) => {
            let is_list = |of: &Value| matches!(of, Value::List(_));
            let (left, right) = match op {
                BinaryOp::Add if left == Value::Null || right == Value::Null => {
                    return Ok(Value::Null);
                }
                BinaryOp::Add if is_list(&left) || is_list(&right) => {
                    return Ok(joined(left, right));
                }
                BinaryOp::Add => {
                    let (left, right) = of_days(left, right);
                    worded(left, right)?
                }
                BinaryOp::Sub => of_days(left, right),
                _ => (left, right),
            };
            eval_binary_expr(left, op, right)
        }
        CypherOperator::Like(kind) => match (&left, &right) {
            (Value::Text(_), Value::Text(_)) => {
                eval_string_predicate_expr(left, kind, right, args.next())
            }
            _ => Ok(Value::Null),
        },
        CypherOperator::In | CypherOperator::Size => Err(ExprEvaluationError::InvalidValue),
    }
}

/// The entries of both, where one that is no list is an entry itself.
fn joined(left: Value, right: Value) -> Value {
    let entries = |of| match of {
        Value::List(entries) => entries,
        entry => vec![entry],
    };
    let mut all = entries(left);
    all.extend(entries(right));
    Value::List(all)
}

/// `left` and `right`, of which a duration has no part of a day where the other is a date.
fn of_days(left: Value, right: Value) -> (Value, Value) {
    const DAY: i64 = 24 * 60 * 60 * 1_000_000_000;
    let whole = |months, nanos: i64| Value::Duration(months, nanos - nanos % DAY);
    match (left, right) {
        (date @ Value::Date(_), Value::Duration(months, nanos)) => (date, whole(months, nanos)),
        (Value::Duration(months, nanos), date @ Value::Date(_)) => (whole(months, nanos), date),
        pair => pair,
    }
}

/// How many parts there are to the one of `args`.
fn size(args: &[Value]) -> Result<Value, ExprEvaluationError> {
    let size = match args {
        [Value::Null] => return Ok(Value::Null),
        [Value::List(entries)] => entries.len(),
        [Value::Record(fields)] => fields.len(),
        [Value::Text(text)] => text.chars().count(),
        _ => return Err(ExprEvaluationError::InvalidValue),
    };
    let size = i64::try_from(size).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int64(size))
}

/// `left` and `right`, both texts if one is and the other is what `+` writes after it.
fn worded(left: Value, right: Value) -> Result<(Value, Value), ExprEvaluationError> {
    let is_plain = |value: &Value| value.is_numeric() || matches!(value, Value::Bool(_));
    let text = |value| eval_cypher_function(CypherFunction::ToString, &[value]);
    Ok(match (&left, &right) {
        (Value::Text(_), other) if is_plain(other) => (left, text(right)?),
        (other, Value::Text(_)) if is_plain(other) => (text(left)?, right),
        _ => (left, right),
    })
}

/// Whether `left op right`, unless that is unknown.
fn holds(left: &Value, op: CmpOp, right: &Value) -> Option<bool> {
    let is = |wanted: fn(Ordering) -> bool| match order(left, right)? {
        Order::Is(order) => Some(wanted(order)),
        // A NaN is neither before nor after any number.
        Order::Never => Some(false),
    };
    match op {
        CmpOp::Eq => equal(left, right),
        CmpOp::Ne => equal(left, right).map(|same| !same),
        CmpOp::Lt => is(Ordering::is_lt),
        CmpOp::Le => is(Ordering::is_le),
        CmpOp::Gt => is(Ordering::is_gt),
        CmpOp::Ge => is(Ordering::is_ge),
    }
}

/// Whether any of `each` is so: unknown if none is and one is unknown.
fn any(each: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut so_far = Some(false);
    for one in each {
        match one {
            Some(true) => return one,
            Some(false) => {}
            None => so_far = None,
        }
    }
    so_far
}

/// Whether all of the pairs are equal: unknown if none is not and one is unknown.
fn all_equal<'v>(pairs: impl Iterator<Item = (&'v Value, &'v Value)>) -> Option<bool> {
    any(pairs.map(|(left, right)| equal(left, right).map(|same| !same))).map(|differs| !differs)
}

/// Whether `left` and `right` are equal, unless that is unknown.
fn equal(left: &Value, right: &Value) -> Option<bool> {
    match (left, right) {
        (Value::Null, _) | (_, Value::Null) => None,
        (Value::List(left), Value::List(right)) => {
            if left.len() == right.len() {
                all_equal(left.iter().zip(right))
            } else {
                Some(false)
            }
        }
        (Value::Record(left), Value::Record(right)) => {
            let named = |name: &String| right.iter().find(|(own, _)| own == name);
            let pairs = left
                .iter()
                .map(|(name, value)| named(name).map(|(_, other)| (value, other)));
            match pairs.collect::<Option<Vec<_>>>() {
                Some(pairs) if left.len() == right.len() => all_equal(pairs.into_iter()),
                _ => Some(false),
            }
        }
        _ => Some(compare_property_values(left, right) == Some(Ordering::Equal)),
    }
}

/// How two values that compare stand.
enum Order {
    Is(Ordering),
    /// One of them is no number of any size.
    Never,
}

/// How `left` stands to `right`, unless that is unknown.
fn order(left: &Value, right: &Value) -> Option<Order> {
    match (left, right) {
        // Neither a map nor a part of a graph is before another.
        (Value::Null | Value::Record(_) | Value::Extension(_), _) | (_, Value::Null) => None,
        (Value::List(one), Value::List(other)) => {
            for (left, right) in one.iter().zip(other) {
                match order(left, right)? {
                    Order::Is(Ordering::Equal) => {}
                    apart => return Some(apart),
                }
            }
            Some(Order::Is(one.len().cmp(&other.len())))
        }
        _ if left.is_numeric() && right.is_numeric() => {
            Some(compare_property_values(left, right).map_or(Order::Never, Order::Is))
        }
        _ => compare_property_values(left, right).map(Order::Is),
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::{BinaryOp, CmpOp, StringPredicateKind};

    use super::{CypherOperator as Op, eval_cypher_operator};
    use crate::scalar::ExprEvaluationError;

    const NULL: Value = Value::Null;
    const YES: Value = Value::Bool(true);
    const NO: Value = Value::Bool(false);

    fn int(number: i64) -> Value {
        Value::Int64(number)
    }

    fn float(number: f64) -> Value {
        Value::Float64(number)
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(all: impl Into<Vec<Value>>) -> Value {
        Value::List(all.into())
    }

    fn map(all: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
        let fields = all
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value));
        Value::Record(fields.collect())
    }

    fn of(op: Op, left: Value, right: Value) -> Result<Value, ExprEvaluationError> {
        eval_cypher_operator(op, vec![left, right])
    }

    #[test]
    fn what_is_of_another_kind_is_not_equal_and_neither_before_nor_after() {
        for (left, right) in [
            (int(1), text("1")),
            (list([int(1)]), int(1)),
            (map([]), list([])),
        ] {
            let as_is = |op| of(Op::Compare(op), left.clone(), right.clone());
            assert_eq!(as_is(CmpOp::Eq), Ok(NO));
            assert_eq!(as_is(CmpOp::Ne), Ok(YES));
            for op in [CmpOp::Lt, CmpOp::Le, CmpOp::Gt, CmpOp::Ge] {
                assert_eq!(as_is(op), Ok(NULL));
            }
        }
        let nan = || float(f64::NAN);
        assert_eq!(of(Op::Compare(CmpOp::Lt), nan(), int(1)), Ok(NO));
        assert_eq!(of(Op::Compare(CmpOp::Ge), nan(), nan()), Ok(NO));
        assert_eq!(of(Op::Compare(CmpOp::Ne), nan(), nan()), Ok(YES));
        assert_eq!(of(Op::Compare(CmpOp::Lt), nan(), text("a")), Ok(NULL));
    }

    #[test]
    fn numbers_and_texts_compare_as_they_do_in_gql() {
        for (left, op, right, wanted) in [
            (int(1), CmpOp::Eq, float(1.0), YES),
            (int(1), CmpOp::Lt, float(1.5), YES),
            (int(2), CmpOp::Lt, int(2), NO),
            (int(2), CmpOp::Le, int(2), YES),
            (int(2), CmpOp::Gt, int(2), NO),
            (int(3), CmpOp::Gt, int(2), YES),
            (int(2), CmpOp::Ge, int(2), YES),
            (text("a"), CmpOp::Ge, text("b"), NO),
            (NULL, CmpOp::Eq, NULL, NULL),
            (NULL, CmpOp::Ne, int(1), NULL),
            (int(1), CmpOp::Lt, NULL, NULL),
        ] {
            assert_eq!(of(Op::Compare(op), left, right), Ok(wanted));
        }
    }

    #[test]
    fn lists_and_maps_compare_entry_by_entry() {
        let one = || int(1);
        for (left, op, right, wanted) in [
            (list([NULL]), CmpOp::Eq, list([one()]), NULL),
            (list([NULL, one()]), CmpOp::Eq, list([NULL, int(2)]), NO),
            (list([NULL]), CmpOp::Eq, list([NULL, NULL]), NO),
            (list([one()]), CmpOp::Eq, list([float(1.0)]), YES),
            (list([one()]), CmpOp::Ne, list([text("1")]), YES),
            (list([one()]), CmpOp::Lt, list([one(), NULL]), YES),
            (list([one(), int(2)]), CmpOp::Lt, list([one(), NULL]), NULL),
            (list([one(), int(2)]), CmpOp::Ge, list([one()]), YES),
            (list([int(3)]), CmpOp::Gt, list([one(), NULL]), YES),
        ] {
            assert_eq!(of(Op::Compare(op), left, right), Ok(wanted));
        }
        let of_maps = |left, right| of(Op::Compare(CmpOp::Eq), left, right);
        let pair = || map([("a", one()), ("b", int(2))]);
        let turned = map([("b", int(2)), ("a", one())]);
        assert_eq!(of_maps(pair(), turned), Ok(YES));
        assert_eq!(of_maps(pair(), map([("a", one())])), Ok(NO));
        assert_eq!(of_maps(map([("a", one())]), pair()), Ok(NO));
        assert_eq!(of_maps(map([("a", one())]), map([("b", one())])), Ok(NO));
        assert_eq!(of_maps(map([("a", NULL)]), map([("a", one())])), Ok(NULL));
        assert_eq!(of(Op::Compare(CmpOp::Lt), pair(), pair()), Ok(NULL));
    }

    #[test]
    fn a_value_is_in_a_list_that_has_an_equal_one() {
        let among = |args: &[Value]| eval_cypher_operator(Op::In, args.to_vec());
        assert_eq!(among(&[int(1), text("1"), int(1)]), Ok(YES));
        assert_eq!(among(&[int(1), NULL, int(1)]), Ok(YES));
        assert_eq!(among(&[int(1), NULL, int(2)]), Ok(NULL));
        assert_eq!(among(&[int(1), text("1")]), Ok(NO));
        assert_eq!(among(&[NULL]), Ok(NO));
        assert_eq!(among(&[NULL, NULL]), Ok(NULL));
        assert_eq!(among(&[]), Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn integers_divide_to_an_integer() {
        let divided = |left, right| of(Op::Binary(BinaryOp::Div), left, right);
        assert_eq!(divided(int(7), int(2)), Ok(int(3)));
        assert_eq!(divided(int(-7), int(2)), Ok(int(-3)));
        assert_eq!(divided(int(7), float(2.0)), Ok(float(3.5)));
        assert_eq!(divided(int(7), NULL), Ok(NULL));
        assert_eq!(divided(NULL, int(7)), Ok(NULL));
        let by_zero = divided(int(7), int(0));
        assert_eq!(by_zero, Err(ExprEvaluationError::DivisionByZero));
    }

    #[test]
    fn a_text_takes_what_is_added_to_it() {
        let sum = |left, right| of(Op::Binary(BinaryOp::Add), left, right);
        assert_eq!(sum(text("a"), int(1)), Ok(text("a1")));
        assert_eq!(sum(float(1.5), text("a")), Ok(text("1.5a")));
        assert_eq!(sum(text("a"), YES), Ok(text("atrue")));
        assert_eq!(sum(text("a"), text("b")), Ok(text("ab")));
        assert_eq!(sum(text("a"), NULL), Ok(NULL));
        assert_eq!(
            sum(list([int(1)]), text("a")),
            Ok(list([int(1), text("a")]))
        );
        assert_eq!(sum(int(1), int(2)), Ok(int(3)));
        assert!(of(Op::Binary(BinaryOp::Sub), text("a"), int(1)).is_err());
        let one = eval_cypher_operator(Op::Binary(BinaryOp::Add), vec![int(1)]);
        assert_eq!(one, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn lists_add_up_to_their_entries() {
        let sum = |left, right| of(Op::Binary(BinaryOp::Add), left, right);
        let (one, two) = (|| list([int(1)]), || list([int(2), int(3)]));
        assert_eq!(sum(one(), two()), Ok(list([int(1), int(2), int(3)])));
        assert_eq!(sum(one(), int(2)), Ok(list([int(1), int(2)])));
        assert_eq!(sum(int(1), one()), Ok(list([int(1), int(1)])));
        assert_eq!(sum(one(), NULL), Ok(NULL));
        assert!(of(Op::Binary(BinaryOp::Sub), one(), one()).is_err());
    }

    #[test]
    fn a_date_moves_by_whole_days() {
        const HOUR: i64 = 3_600_000_000_000;
        let moved = |op, left, right| of(Op::Binary(op), left, right);
        let (day, span) = (Value::Date, |hours: i64| Value::Duration(0, hours * HOUR));
        assert_eq!(moved(BinaryOp::Add, day(10), span(47)), Ok(day(11)));
        assert_eq!(moved(BinaryOp::Add, span(47), day(10)), Ok(day(11)));
        assert_eq!(moved(BinaryOp::Sub, day(10), span(47)), Ok(day(9)));
        assert_eq!(moved(BinaryOp::Sub, day(10), span(23)), Ok(day(10)));
    }

    #[test]
    fn there_is_a_size_to_lists_maps_and_texts() {
        let size = |of: &[Value]| eval_cypher_operator(Op::Size, of.to_vec());
        assert_eq!(size(&[list([int(1), NULL])]), Ok(int(2)));
        assert_eq!(size(&[map([("a", int(1))])]), Ok(int(1)));
        assert_eq!(size(&[text("おと")]), Ok(int(2)));
        assert_eq!(size(&[NULL]), Ok(NULL));
        assert!(size(&[int(1)]).is_err());
        assert!(size(&[]).is_err());
    }

    #[test]
    fn what_is_no_text_neither_has_nor_lacks_a_part() {
        let has = |left, right| of(Op::Like(StringPredicateKind::Contains), left, right);
        assert_eq!(has(text("abc"), text("b")), Ok(YES));
        assert_eq!(has(text("abc"), text("d")), Ok(NO));
        assert_eq!(has(int(1), text("1")), Ok(NULL));
        assert_eq!(has(text("1"), int(1)), Ok(NULL));
        assert_eq!(has(NULL, text("1")), Ok(NULL));
    }
}
