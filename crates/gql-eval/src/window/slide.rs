//! An aggregate of rows that follow one another, as they come and go at the ends.

use std::ops::Range;

use leaph_gql::Value;

use crate::aggregate::{Accumulator, AggregateError};

/// Two stacks: the first has folded what is left of its rows from each of them on, the second all
/// that have come since it was filled. A row is folded once into each, whatever the frames are.
pub(super) struct Slide<'a, F, K> {
    empty: &'a Accumulator,
    fold: &'a F,
    /// Takes note of what a stack keeps of values.
    keep: &'a K,
    /// The places of the rows.
    rows: Range<usize>,
    /// Those of the first stack, from the last row of it to the first.
    first: Vec<Accumulator>,
    second: Accumulator,
}

impl<'a, F, K> Slide<'a, F, K> {
    pub(super) fn new(empty: &'a Accumulator, (fold, keep): (&'a F, &'a K)) -> Self {
        Self {
            empty,
            fold,
            keep,
            rows: 0..0,
            first: Vec::new(),
            second: empty.clone(),
        }
    }

    /// The aggregate of `rows`, neither end of which is before that of the rows it was asked for
    /// last; `None` where it cannot be put together.
    pub(super) fn over<X: From<AggregateError>>(
        &mut self,
        rows: Range<usize>,
    ) -> Result<Option<Accumulator>, X>
    where
        F: Fn(usize, &mut Accumulator) -> Result<(), X>,
        K: Fn(&Value) -> Result<(), X>,
    {
        if rows.start >= self.rows.end {
            self.rows = rows.start..rows.start;
            self.first.clear();
            self.second = self.empty.clone();
        }
        for place in self.rows.end..rows.end {
            (self.fold)(place, &mut self.second)?;
        }
        let gone = rows.start.saturating_sub(self.rows.start);
        self.rows = rows;
        if let Some(left) = self.first.len().checked_sub(gone) {
            self.first.truncate(left);
        } else if !self.refilled()? {
            return Ok(None);
        }
        Ok(match self.first.last() {
            None => Some(self.second.clone()),
            Some(first) => first.joined(&self.second)?,
        })
    }

    /// Makes the first stack one of all rows, if that can be put together.
    fn refilled<X: From<AggregateError>>(&mut self) -> Result<bool, X>
    where
        F: Fn(usize, &mut Accumulator) -> Result<(), X>,
        K: Fn(&Value) -> Result<(), X>,
    {
        self.first.clear();
        self.second = self.empty.clone();
        for place in self.rows.clone().rev() {
            let mut folded = self.empty.clone();
            (self.fold)(place, &mut folded)?;
            if let Some(rest) = self.first.last() {
                let Some(all) = folded.joined(rest)? else {
                    return Ok(false);
                };
                folded = all;
            }
            if let Some(value) = folded.held() {
                (self.keep)(value)?;
            }
            self.first.push(folded);
        }
        Ok(true)
    }
}
