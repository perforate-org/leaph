//! How `ORDER BY` compares two rows. A host that sorts each shard's rows and then merges them
//! compares with the same rules both times.

use std::cmp::Ordering;
use std::fmt;

use leaph_gql::Value;
use leaph_gql::ast::{NullOrder, SortDirection, SortItem};
use leaph_gql::value::cmp::order_values;

/// Two sort key values `ORDER BY` cannot order.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::exhaustive_structs, reason = "the pair is the whole error")]
pub struct Incomparable {
    /// The value on the left of the comparison.
    pub left: Value,
    /// The value on the right of the comparison.
    pub right: Value,
}

impl fmt::Display for Incomparable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { left, right } = self;
        write!(f, "incomparable ORDER BY values: {left:?} and {right:?}")
    }
}

impl std::error::Error for Incomparable {}

/// How one key of an `ORDER BY` sorts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SortKey {
    direction: Option<SortDirection>,
    null_order: Option<NullOrder>,
}

impl SortKey {
    /// The key as the query wrote it; `None` where it left the default.
    #[must_use]
    pub const fn new(direction: Option<SortDirection>, null_order: Option<NullOrder>) -> Self {
        Self {
            direction,
            null_order,
        }
    }

    /// Whether the greatest comes first.
    #[must_use]
    pub const fn is_descending(self) -> bool {
        matches!(
            self.direction,
            Some(SortDirection::Desc | SortDirection::Descending)
        )
    }

    /// Whether `NULL` sorts before the others: last ascending and first descending unless the query
    /// says otherwise.
    #[must_use]
    pub const fn has_nulls_first(self) -> bool {
        match self.null_order {
            Some(NullOrder::First) => true,
            Some(NullOrder::Last) => false,
            None => self.is_descending(),
        }
    }

    /// The order of two values of this key: `NULL` sorts last ascending and first descending
    /// unless the query says otherwise, and NaN after all other numbers, which a descending key
    /// reverses.
    ///
    /// # Errors
    ///
    /// Returns [`Incomparable`] for two non-null values of kinds that do not compare.
    pub fn compare(self, left: &Value, right: &Value) -> Result<Ordering, Incomparable> {
        let descending = self.is_descending();
        let nulls_first = self.has_nulls_first();
        let null_side = |null_first: bool| {
            if null_first {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        };
        match (left == &Value::Null, right == &Value::Null) {
            (true, true) => return Ok(Ordering::Equal),
            (true, false) => return Ok(null_side(nulls_first)),
            (false, true) => return Ok(null_side(nulls_first).reverse()),
            (false, false) => {}
        }
        let ordering = order_values(left, right).ok_or_else(|| Incomparable {
            left: left.clone(),
            right: right.clone(),
        })?;
        Ok(if descending {
            ordering.reverse()
        } else {
            ordering
        })
    }
}

impl From<&SortItem> for SortKey {
    fn from(item: &SortItem) -> Self {
        Self::new(item.direction, item.null_order)
    }
}

/// The order of two rows by their sort keys: the first key that tells them apart decides.
///
/// # Errors
///
/// Returns [`Incomparable`] for the first pair of keys that does not compare, unless an earlier
/// key already decided.
pub fn compare_sort_keys(
    left: &[Value],
    right: &[Value],
    order: &[SortKey],
) -> Result<Ordering, Incomparable> {
    for ((left, right), key) in left.iter().zip(right).zip(order) {
        let ordering = key.compare(left, right)?;
        if ordering != Ordering::Equal {
            return Ok(ordering);
        }
    }
    Ok(Ordering::Equal)
}

/// Sorts `items` stably by `compare`, failing with the first error `compare` returns.
///
/// A merge sort over the input's ascending runs: `O(n log n)` comparisons, `n - 1` for input
/// already in order. Every pair that ends up next to each other has been compared, so two keys
/// `ORDER BY` cannot order fail the sort whenever they would have to sit side by side.
///
/// # Errors
///
/// Returns the first error `compare` returns; the items are dropped.
pub fn try_sort_by<T, E>(
    items: Vec<T>,
    mut compare: impl FnMut(&T, &T) -> Result<Ordering, E>,
) -> Result<Vec<T>, E> {
    let mut runs = ascending_runs(items, &mut compare)?;
    while runs.len() > 1 {
        let mut merged = Vec::with_capacity(runs.len().div_ceil(2));
        let mut pending = runs.into_iter();
        while let Some(left) = pending.next() {
            merged.push(match pending.next() {
                Some(right) => merge(left, right, &mut compare)?,
                None => left,
            });
        }
        runs = merged;
    }
    Ok(runs.into_iter().next().unwrap_or_default())
}

/// `items` cut where an item sorts strictly before the one ahead of it.
fn ascending_runs<T, E>(
    items: Vec<T>,
    compare: &mut impl FnMut(&T, &T) -> Result<Ordering, E>,
) -> Result<Vec<Vec<T>>, E> {
    let mut runs: Vec<Vec<T>> = Vec::new();
    let mut run: Vec<T> = Vec::new();
    for item in items {
        if let Some(last) = run.last()
            && compare(&item, last)? == Ordering::Less
        {
            runs.push(std::mem::take(&mut run));
        }
        run.push(item);
    }
    if !run.is_empty() {
        runs.push(run);
    }
    Ok(runs)
}

/// The items of two sorted runs in order, `left`'s first among equals.
fn merge<T, E>(
    left: Vec<T>,
    right: Vec<T>,
    compare: &mut impl FnMut(&T, &T) -> Result<Ordering, E>,
) -> Result<Vec<T>, E> {
    let mut out = Vec::with_capacity(left.len().saturating_add(right.len()));
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    while let (Some(first), Some(second)) = (left.peek(), right.peek()) {
        let next = if compare(second, first)? == Ordering::Less {
            right.next()
        } else {
            left.next()
        };
        out.extend(next);
    }
    out.extend(left);
    out.extend(right);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nulls_go_last_ascending_and_first_descending_by_default() {
        let null = Value::Null;
        let one = Value::Int64(1);
        assert_eq!(
            SortKey::new(None, None).compare(&null, &one),
            Ok(Ordering::Greater)
        );
        assert_eq!(
            SortKey::new(Some(SortDirection::Desc), None).compare(&null, &one),
            Ok(Ordering::Less)
        );
        assert_eq!(
            SortKey::new(None, Some(NullOrder::First)).compare(&one, &null),
            Ok(Ordering::Greater)
        );
    }

    #[test]
    fn what_is_no_number_goes_after_all_numbers() {
        let nan = Value::Float64(f64::NAN);
        let one = Value::Float64(1.0);
        let down = SortKey::new(Some(SortDirection::Desc), None);
        assert_eq!(down.compare(&nan, &one), Ok(Ordering::Less));
        let up = SortKey::new(None, None);
        assert_eq!(up.compare(&nan, &one), Ok(Ordering::Greater));
        assert_eq!(up.compare(&nan, &Value::Null), Ok(Ordering::Less));
    }

    #[test]
    fn descending_reverses_values() {
        assert_eq!(
            SortKey::new(Some(SortDirection::Descending), None)
                .compare(&Value::Int64(1), &Value::Int64(2)),
            Ok(Ordering::Greater)
        );
    }

    #[test]
    fn try_sort_by_is_stable_and_matches_a_std_sort() {
        let mut seed = 7_u64;
        for len in 0..200_usize {
            let items: Vec<(u64, usize)> = (0..len)
                .map(|at| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    ((seed >> 33) % 8, at)
                })
                .collect();
            let mut expected = items.clone();
            expected.sort_by_key(|item| item.0);
            let sorted = try_sort_by(items, |left, right| Ok::<_, ()>(left.0.cmp(&right.0)));
            assert_eq!(sorted, Ok(expected));
        }
    }

    #[test]
    fn try_sort_by_compares_sorted_input_once_per_neighbour() {
        let mut comparisons = 0;
        let sorted = try_sort_by((0..100).collect(), |left: &i32, right| {
            comparisons += 1;
            Ok::<_, ()>(left.cmp(right))
        });
        assert_eq!(sorted, Ok((0..100).collect()));
        assert_eq!(comparisons, 99);
    }

    #[test]
    fn try_sort_by_fails_on_keys_that_do_not_compare() {
        let keys = vec![
            Value::Int64(3),
            Value::Null,
            Value::Text("a".into()),
            Value::Int64(1),
        ];
        let sorted = try_sort_by(keys, |left, right| SortKey::default().compare(left, right));
        assert!(sorted.is_err());
    }

    #[test]
    fn an_explicit_null_order_outranks_the_direction() {
        for direction in [None, Some(SortDirection::Asc), Some(SortDirection::Desc)] {
            for (null_order, expected) in [
                (NullOrder::First, Ordering::Less),
                (NullOrder::Last, Ordering::Greater),
            ] {
                let key = SortKey::new(direction, Some(null_order));
                assert_eq!(key.compare(&Value::Null, &Value::Int64(1)), Ok(expected));
                assert_eq!(
                    key.compare(&Value::Int64(1), &Value::Null),
                    Ok(expected.reverse())
                );
            }
        }
    }

    #[test]
    fn the_first_key_that_differs_decides() {
        let order = [
            SortKey::default(),
            SortKey::new(Some(SortDirection::Desc), None),
        ];
        let compare = |left: [i64; 2], right: [i64; 2]| {
            compare_sort_keys(&left.map(Value::Int64), &right.map(Value::Int64), &order)
        };
        assert_eq!(compare([1, 10], [2, 1]), Ok(Ordering::Less));
        assert_eq!(compare([1, 10], [1, 1]), Ok(Ordering::Less));
        assert_eq!(compare([1, 1], [1, 1]), Ok(Ordering::Equal));
    }
}
