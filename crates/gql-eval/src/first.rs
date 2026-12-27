//! The first of many rows by an order, without the others in order as well.
//!
//! The rows are taken as they come, and those that no one asks for are let go: all that come after
//! the last of those asked for at once, and the others when twice as many are held as are asked
//! for. Many rows after the first few cost no more than one comparison each.

use std::cmp::Ordering;

use leaph_gql::Value;
use leaph_gql::ast::Ranking;

use crate::sort_order::{Incomparable, SortKey, compare_sort_keys, try_sort_by};

/// A row, and what it is ordered by.
pub(crate) type Keyed<T> = (T, Vec<Value>);

/// The rows that are asked for: those that `by` gives a number of at most `most`.
///
/// It leaves out only rows that come after all of them, so that what does not go by later rows is
/// the same of each as if none were left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_structs, reason = "the pair is the whole question")]
pub struct First {
    /// How the rows are numbered.
    pub by: Ranking,
    /// The greatest number.
    pub most: usize,
}

/// Those of `rows`, each with what it is ordered by, that `first` asks for, or all if there is none,
/// in `order`, those alike as they came: no more than about twice as many as are asked for are held
/// on the way, but for peers.
///
/// # Errors
///
/// Returns the error of the first row that is one, and [`Incomparable`] for two rows that `order`
/// cannot tell the order of.
pub fn first_rows<T, E: From<Incomparable>>(
    rows: impl IntoIterator<Item = Result<(T, Vec<Value>), E>>,
    order: &[SortKey],
    first: Option<First>,
) -> Result<Vec<T>, E> {
    let mut kept = Kept::none(first);
    for row in rows {
        kept.add(row?, order)?;
    }
    let sorted = kept.sorted(order)?;
    Ok(sorted.into_iter().map(|(row, _)| row).collect())
}

/// Those rows so far that may be asked for.
pub(crate) struct Kept<T> {
    first: Option<First>,
    rows: Vec<Keyed<T>>,
    /// The place of the last of those asked for, once no row after it can be.
    last: Option<usize>,
    /// As many rows as are held before all but those asked for go.
    room: usize,
}

impl<T> Kept<T> {
    /// No rows yet of those that `first` asks for, or of all.
    pub(crate) fn none(first: Option<First>) -> Self {
        Self {
            room: first.map_or(usize::MAX, |first| room(first.most)),
            first,
            rows: Vec::new(),
            last: None,
        }
    }

    /// Adds `row`, which came after all others, unless there are enough before it.
    pub(crate) fn add(&mut self, row: Keyed<T>, order: &[SortKey]) -> Result<(), Incomparable> {
        let Some(first) = self.first else {
            self.rows.push(row);
            return Ok(());
        };
        if first.most == 0 {
            return Ok(());
        }
        if let Some((_, last)) = self.last.and_then(|last| self.rows.get(last)) {
            let is_after = match compare_sort_keys(&row.1, last, order)? {
                Ordering::Less => false,
                // A peer has the number of the last, unless each has its own.
                Ordering::Equal => first.by == Ranking::RowNumber,
                Ordering::Greater => true,
            };
            if is_after {
                return Ok(());
            }
        }
        self.rows.push(row);
        if self.rows.len() >= self.room {
            self.settle(first, order)?;
        }
        Ok(())
    }

    /// Puts the rows in order and lets go of those that `first` does not ask for.
    fn settle(&mut self, first: First, order: &[SortKey]) -> Result<(), Incomparable> {
        self.rows = in_order(std::mem::take(&mut self.rows), order)?;
        let (asked, is_all) = asked(&self.rows, first, order)?;
        self.last = asked.checked_sub(1).filter(|_| is_all);
        self.rows.truncate(asked);
        self.room = room(asked);
        Ok(())
    }

    /// The rows that are asked for, in order.
    pub(crate) fn sorted(mut self, order: &[SortKey]) -> Result<Vec<Keyed<T>>, Incomparable> {
        match self.first {
            Some(first) => self.settle(first, order)?,
            None => self.rows = in_order(self.rows, order)?,
        }
        Ok(self.rows)
    }
}

/// How many rows are held at once where `most` are asked for: so many more that to put them in order
/// takes few comparisons for each of the others.
const fn room(most: usize) -> usize {
    most.saturating_mul(2).saturating_add(1)
}

fn in_order<T>(rows: Vec<Keyed<T>>, order: &[SortKey]) -> Result<Vec<Keyed<T>>, Incomparable> {
    try_sort_by(rows, |(_, left), (_, right)| {
        compare_sort_keys(left, right, order)
    })
}

/// How many of `rows`, which are in `order`, `first` asks for, and whether they have all the
/// numbers that it asks for.
fn asked<T>(
    rows: &[Keyed<T>],
    first: First,
    order: &[SortKey],
) -> Result<(usize, bool), Incomparable> {
    let mut number = 0_usize;
    let mut before: Option<&Keyed<T>> = None;
    for (place, row) in rows.iter().enumerate() {
        let is_peer = match before {
            Some((_, before)) if first.by != Ranking::RowNumber => {
                compare_sort_keys(before, &row.1, order)?.is_eq()
            }
            _ => false,
        };
        before = Some(row);
        if is_peer {
            continue;
        }
        let ahead = match first.by {
            Ranking::RowNumber | Ranking::Rank => place,
            Ranking::DenseRank => number,
        };
        if ahead >= first.most {
            return Ok((place, true));
        }
        number = number.saturating_add(1);
    }
    let given = match first.by {
        Ranking::RowNumber | Ranking::Rank => rows.len(),
        Ranking::DenseRank => number,
    };
    Ok((rows.len(), given >= first.most))
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::Ranking;

    use super::{First, Incomparable, first_rows};
    use crate::sort_order::SortKey;

    /// The places of the first `most` of `keys`, or of all.
    fn firsts(keys: &[Value], most: Option<usize>) -> Result<Vec<usize>, Incomparable> {
        let rows = keys.iter().map(|key| vec![key.clone()]).enumerate().map(Ok);
        let by = Ranking::RowNumber;
        let first = most.map(|most| First { by, most });
        first_rows(rows, &[SortKey::default()], first)
    }

    #[test]
    fn the_first_rows_are_those_of_a_sort_of_all() {
        let mut seed = 7_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            i64::try_from((seed >> 33) % 90).unwrap()
        };
        for count in [0, 1, 31, 32, 33, 400] {
            let keys: Vec<_> = (0..count).map(|_| next()).collect();
            let mut sorted: Vec<_> = (0..keys.len()).collect();
            sorted.sort_by_key(|at| keys[*at]);
            let keys: Vec<_> = keys.into_iter().map(Value::Int64).collect();
            assert_eq!(firsts(&keys, None).as_ref(), Ok(&sorted));
            for most in [0, 1, 2, 31, 40, 1000, usize::MAX] {
                let expected: Vec<_> = sorted.iter().copied().take(most).collect();
                assert_eq!(firsts(&keys, Some(most)), Ok(expected), "{most} of {count}");
            }
        }
    }

    #[test]
    fn rows_that_do_not_compare_have_no_first() {
        let keys = [Value::Int64(1), Value::Text("a".into())];
        assert!(firsts(&keys, Some(1)).is_err());
    }
}
