//! What SQL's window functions make of each row and of the rows around it.
//!
//! The host evaluates what the rows are parted and ordered by; [`parts`] puts them together, and
//! [`Part::values`] computes one function for every row of a part. The value of a frame is not
//! folded anew for each row: rows enter and leave it one by one, so that a part of `n` rows takes
//! about `3n` steps whatever the size of the frame, unless the value holds the rows themselves.

mod frame;
mod slide;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use leaph_gql::Value;
use leaph_gql::ast::{WindowFrame, WindowFunction};
use leaph_gql::value::cmp::compare_values;
use leaph_gql::value::group_key::GroupKey;

use crate::aggregate::{Accumulator, AggregateError};
use crate::first::{First, Kept, Keyed};
use crate::sort_order::{Incomparable, SortKey, compare_sort_keys};

use self::frame::{Around, Frames};
use self::slide::Slide;

/// Why a window function has no value.
#[derive(Clone, Debug, PartialEq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum WindowError {
    /// Two values that the rows are ordered by do not compare.
    Incomparable(Incomparable),
    /// What bounds a frame is `NULL`, negative, or no number of rows.
    Offset,
    /// What bounds a `RANGE` cannot be added to what the rows are ordered by, or there is not one
    /// such value but none or several.
    Range,
    /// The rows are to be shared out among less than one bucket, or no number of them.
    Buckets,
    /// A row of the frame is asked for by a number below 1, or by none.
    Nth,
    /// A value of `LAG` or `LEAD` is asked for by no number of rows.
    Shift,
    /// The values hold more rows than the host lets them.
    TooMany,
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomparable(error) => write!(f, "window: {error}"),
            Self::Offset => write!(f, "window: invalid preceding or following size of a frame"),
            Self::Range => write!(f, "window: RANGE has an offset that its key does not take"),
            Self::Buckets => write!(f, "window: argument of ntile must be greater than zero"),
            Self::Nth => write!(f, "window: argument of nth_value must be greater than zero"),
            Self::Shift => write!(f, "window: offset of lag or lead must be an integer"),
            Self::TooMany => write!(f, "window: the values of the frames hold too many rows"),
        }
    }
}

impl std::error::Error for WindowError {}

impl From<Incomparable> for WindowError {
    fn from(error: Incomparable) -> Self {
        Self::Incomparable(error)
    }
}

/// The rows of a host, by their number, and its expressions `E` and aggregates `A`.
pub trait Rows<E, A> {
    /// What computing a value can fail with.
    type Error: From<WindowError> + From<AggregateError>;

    /// What `expr` is of the row `row`.
    ///
    /// # Errors
    ///
    /// Returns the host's error when the expression cannot be evaluated.
    fn eval(&self, expr: &E, row: usize) -> Result<Value, Self::Error>;

    /// `aggregate` of no rows.
    ///
    /// # Errors
    ///
    /// Returns the host's error when there is no such aggregate.
    fn empty(&self, aggregate: &A) -> Result<Accumulator, Self::Error>;

    /// Folds the row `row` into `folded`, which is one of `aggregate`, if its filter lets it.
    ///
    /// # Errors
    ///
    /// Returns the host's error when an operand cannot be evaluated or folded.
    fn fold(&self, aggregate: &A, row: usize, folded: &mut Accumulator) -> Result<(), Self::Error>;

    /// Takes note of `value`, which was just made and stays while others are made: there may be one
    /// for each row and more, however long each is. All of them are gone, but for those that it
    /// comes to, once the values of the part are there.
    ///
    /// # Errors
    ///
    /// Returns the host's error when it has no room for it. Without it, there is room for all.
    fn keep(&self, _value: &Value) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// The rows that are alike in what a window parts them by, in its order.
#[derive(Debug)]
pub struct Part {
    /// The number of each row.
    rows: Vec<usize>,
    /// The places of those that are peers, one after another.
    peers: Vec<Range<usize>>,
    /// What each group of peers is ordered by.
    keys: Vec<Vec<Value>>,
    /// The order.
    order: Vec<SortKey>,
}

/// The parts of rows, of each of which this is what it is parted by and what it is ordered by:
/// each part by the order, and the parts in the order that the first row of each came. Of each
/// part only the rows that `first` asks for, if it does: no more than about twice as many are held
/// on the way, but for peers.
///
/// # Errors
///
/// Returns the error of the first row that is one, and [`Incomparable`] for two rows of a part that
/// `order` cannot tell the order of.
pub fn parts<E: From<Incomparable>>(
    rows: impl IntoIterator<Item = Result<(Vec<Value>, Vec<Value>), E>>,
    order: &[SortKey],
    first: Option<First>,
) -> Result<Vec<Part>, E> {
    let mut places: HashMap<Vec<GroupKey>, usize> = HashMap::new();
    let mut parts: Vec<Kept<usize>> = Vec::new();
    for (row, keyed) in rows.into_iter().enumerate() {
        let (by, keys) = keyed?;
        let next = parts.len();
        let by = by.into_iter().map(GroupKey::new).collect();
        let place = *places.entry(by).or_insert(next);
        if place == next {
            parts.push(Kept::none(first));
        }
        if let Some(part) = parts.get_mut(place) {
            part.add((row, keys), order)?;
        }
    }
    let mut made = Vec::with_capacity(parts.len());
    for part in parts {
        made.push(Part::new(part.sorted(order)?, order)?);
    }
    Ok(made)
}

impl Part {
    /// The part of `sorted`, which are in `order`.
    fn new(sorted: Vec<Keyed<usize>>, order: &[SortKey]) -> Result<Self, Incomparable> {
        let mut part = Self {
            rows: Vec::with_capacity(sorted.len()),
            peers: Vec::new(),
            keys: Vec::new(),
            order: order.to_vec(),
        };
        for (place, (row, key)) in sorted.into_iter().enumerate() {
            let is_peer = match part.keys.last() {
                Some(last) => compare_sort_keys(last, &key, order)?.is_eq(),
                None => false,
            };
            match part.peers.last_mut() {
                Some(peers) if is_peer => peers.end = place.saturating_add(1),
                _ => {
                    part.peers.push(place..place.saturating_add(1));
                    part.keys.push(key);
                }
            }
            part.rows.push(row);
        }
        Ok(part)
    }

    /// The numbers of its rows, in its order.
    #[must_use]
    pub fn rows(&self) -> &[usize] {
        &self.rows
    }

    /// What `function` is for each of its rows, in its order, by the rows of `frame` where it goes
    /// by them. Values that hold the rows themselves take as many from `left` as they hold together,
    /// and there are to be so many.
    ///
    /// # Errors
    ///
    /// Returns the host's error when it cannot evaluate an expression, and a [`WindowError`] where
    /// one is not of the kind that the function or the frame takes.
    pub fn values<E, A, R: Rows<E, A>>(
        &self,
        host: &R,
        (function, frame): (&WindowFunction<E, A>, &WindowFrame<E>),
        left: &mut usize,
    ) -> Result<Vec<Value>, R::Error> {
        let kept = |value: Value| host.keep(&value).map(|()| value);
        let each = |expr: &E| {
            let rows = self.rows.iter();
            rows.map(|row| kept(host.eval(expr, *row)?))
                .collect::<Result<Vec<_>, _>>()
        };
        let optional = |expr: &Option<E>| expr.as_ref().map(each).transpose();
        let shift = |value, offset, default, to| {
            let places = Shifted {
                values: each(value)?,
                offsets: optional(offset)?,
                defaults: optional(default)?,
            };
            places
                .values(to)
                .map(|value| kept(value?))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(match function {
            WindowFunction::RowNumber => (1..).take(self.rows.len()).map(Value::Int64).collect(),
            WindowFunction::Rank => self.by_peers(|_, peers| number(peers.start.saturating_add(1))),
            WindowFunction::DenseRank => self.by_peers(|group, _| number(group.saturating_add(1))),
            WindowFunction::PercentRank => {
                let others = self.rows.len().saturating_sub(1).max(1);
                self.by_peers(|_, peers| share(peers.start, others))
            }
            WindowFunction::CumeDist => self.by_peers(|_, peers| share(peers.end, self.rows.len())),
            WindowFunction::Ntile(buckets) => {
                let first = self.rows.first();
                let buckets = first.map(|row| host.eval(buckets, *row)).transpose()?;
                self.shared_out(&buckets.unwrap_or(Value::Null))?
            }
            WindowFunction::Lag {
                value,
                offset,
                default,
            } => shift(value, offset, default, Towards::Before)?,
            WindowFunction::Lead {
                value,
                offset,
                default,
            } => shift(value, offset, default, Towards::After)?,
            WindowFunction::FirstValue(value) => {
                let values = each(value)?;
                let frames = self.frames(host, frame)?;
                frames
                    .map(|around| kept(picked(&values, around.first())))
                    .collect::<Result<_, _>>()?
            }
            WindowFunction::LastValue(value) => {
                let values = each(value)?;
                let frames = self.frames(host, frame)?;
                frames
                    .map(|around| kept(picked(&values, around.last())))
                    .collect::<Result<_, _>>()?
            }
            WindowFunction::NthValue { value, nth } => {
                let values = each(value)?;
                let numbers = each(nth)?;
                let frames = self.frames(host, frame)?.zip(&numbers);
                let nth = frames.map(|(around, nth)| {
                    let place = nth_place(nth)?;
                    kept(picked(&values, place.and_then(|place| around.nth(place))))
                });
                nth.collect::<Result<_, _>>()?
            }
            WindowFunction::Aggregate(aggregate) => {
                self.folded(host, aggregate, self.frames(host, frame)?, left)?
            }
        })
    }

    /// The value for each row that `value` gives its group of peers, of the group's number and the
    /// places of its rows.
    fn by_peers(&self, value: impl Fn(usize, &Range<usize>) -> Value) -> Vec<Value> {
        let groups = self.peers.iter().enumerate();
        let values = groups.flat_map(|(group, peers)| {
            let value = value(group, peers);
            peers.clone().map(move |_| value.clone())
        });
        values.collect()
    }

    /// The number of the bucket of each row, the first of which take one more where they are not
    /// all as large.
    fn shared_out(&self, buckets: &Value) -> Result<Vec<Value>, WindowError> {
        if buckets == &Value::Null {
            return Ok(vec![Value::Null; self.rows.len()]);
        }
        let buckets = integer(buckets).filter(|buckets| *buckets > 0);
        let buckets = buckets.ok_or(WindowError::Buckets)?;
        let buckets = usize::try_from(buckets).unwrap_or(usize::MAX);
        let rows = self.rows.len();
        let size = rows.checked_div(buckets).unwrap_or_default();
        let larger = rows.checked_rem(buckets).unwrap_or_default();
        let sizes = (0..buckets).map(|bucket| size.saturating_add(usize::from(bucket < larger)));
        let shared = sizes
            .take(rows)
            .enumerate()
            .flat_map(|(bucket, size)| (0..size).map(move |_| number(bucket.saturating_add(1))));
        Ok(shared.collect())
    }

    /// The frame of each row.
    fn frames<E, A, R: Rows<E, A>>(
        &self,
        host: &R,
        frame: &WindowFrame<E>,
    ) -> Result<Frames<'_>, R::Error> {
        let first = self.rows.first().copied().unwrap_or_default();
        let frame = frame.try_map(|offset| host.eval(offset, first))?;
        Ok(Frames::new(self, &frame)?)
    }

    /// `aggregate` of the frame of each row.
    fn folded<E, A, R: Rows<E, A>>(
        &self,
        host: &R,
        aggregate: &A,
        frames: Frames<'_>,
        left: &mut usize,
    ) -> Result<Vec<Value>, R::Error> {
        let empty = host.empty(aggregate)?;
        let fold = |place: usize, folded: &mut Accumulator| {
            let row = self.rows.get(place);
            row.map_or(Ok(()), |row| host.fold(aggregate, *row, folded))
        };
        let frames: Vec<_> = frames.collect();
        if empty.holds_every_row() {
            let held = frames.iter().map(Around::len);
            let after = left.checked_sub(held.fold(0, usize::saturating_add));
            *left = after.ok_or(WindowError::TooMany)?;
        } else if let Some(values) =
            slid(&frames, &empty, (&fold, &|value: &Value| host.keep(value)))?
        {
            return Ok(values);
        }
        let mut values: Vec<Value> = Vec::with_capacity(frames.len());
        let mut last = None;
        for around in &frames {
            let value = if let Some(value) = values.last().filter(|_| last == Some(around)) {
                value.clone()
            } else {
                let mut folded = empty.clone();
                for place in around.places() {
                    fold(place, &mut folded)?;
                }
                folded.finish()?
            };
            host.keep(&value)?;
            values.push(value);
            last = Some(around);
        }
        Ok(values)
    }
}

/// What `fold` makes of each of `frames`, begun with `empty`, where it can put together what it has
/// made of rows that follow one another. What stays it has `keep` take note of.
fn slid<X: From<AggregateError>>(
    frames: &[Around],
    empty: &Accumulator,
    (fold, keep): (
        &impl Fn(usize, &mut Accumulator) -> Result<(), X>,
        &impl Fn(&Value) -> Result<(), X>,
    ),
) -> Result<Option<Vec<Value>>, X> {
    let mut before = Slide::new(empty, (fold, keep));
    let mut after = Slide::new(empty, (fold, keep));
    let mut values: Vec<Value> = Vec::with_capacity(frames.len());
    let mut last = None;
    for around in frames {
        if let Some(value) = values.last().filter(|_| last == Some(around)) {
            keep(value)?;
            values.push(value.clone());
            continue;
        }
        let Some(mut folded) = before.over(around.before())? else {
            return Ok(None);
        };
        for place in around.itself() {
            fold(place, &mut folded)?;
        }
        if !around.after().is_empty() {
            let Some(rest) = after.over(around.after())? else {
                return Ok(None);
            };
            let Some(all) = folded.joined(&rest)? else {
                return Ok(None);
            };
            folded = all;
        }
        let value = folded.finish()?;
        keep(&value)?;
        values.push(value);
        last = Some(around);
    }
    Ok(Some(values))
}

/// Which way `LAG` and `LEAD` look.
#[derive(Clone, Copy)]
enum Towards {
    Before,
    After,
}

/// What `LAG` and `LEAD` read of each row.
struct Shifted {
    values: Vec<Value>,
    offsets: Option<Vec<Value>>,
    defaults: Option<Vec<Value>>,
}

impl Shifted {
    /// The value of the row that lies so far `to` that side of each.
    fn values(&self, to: Towards) -> impl Iterator<Item = Result<Value, WindowError>> {
        (0..self.values.len()).map(move |place| {
            let offset = match &self.offsets {
                None => 1,
                Some(offsets) => match offsets.get(place) {
                    None | Some(Value::Null) => return Ok(Value::Null),
                    Some(offset) => integer(offset).ok_or(WindowError::Shift)?,
                },
            };
            let here = i128::try_from(place).unwrap_or(i128::MAX);
            let there = match to {
                Towards::Before => here.saturating_sub(offset),
                Towards::After => here.saturating_add(offset),
            };
            let there = usize::try_from(there).ok();
            let default = || self.defaults.as_ref().and_then(|all| all.get(place));
            let found = there.and_then(|there| self.values.get(there));
            Ok(found.or_else(default).cloned().unwrap_or(Value::Null))
        })
    }
}

/// The value at `place`, `NULL` without one.
fn picked(values: &[Value], place: Option<usize>) -> Value {
    let value = place.and_then(|place| values.get(place));
    value.cloned().unwrap_or(Value::Null)
}

/// How many rows of a frame come before the one that has the number `nth`; `None` where that is
/// `NULL`.
fn nth_place(nth: &Value) -> Result<Option<usize>, WindowError> {
    if nth == &Value::Null {
        return Ok(None);
    }
    let nth = integer(nth).and_then(|nth| nth.checked_sub(1));
    let before = nth.filter(|before| *before >= 0).ok_or(WindowError::Nth)?;
    Ok(Some(usize::try_from(before).unwrap_or(usize::MAX)))
}

/// `value` as an integer, if it is one.
fn integer(value: &Value) -> Option<i128> {
    value.is_any_int().then(|| value.as_i128()).flatten()
}

/// Whether `value` is below zero: a number, or a span of time, in which a month has 30 days.
fn is_negative(value: &Value) -> bool {
    const MONTH: i128 = 30 * 86_400_000_000_000;
    if let Value::Duration(months, nanoseconds) = value {
        let months = i128::from(*months).saturating_mul(MONTH);
        months.saturating_add(i128::from(*nanoseconds)) < 0
    } else {
        compare_values(value, &Value::Int64(0)).is_some_and(Ordering::is_lt)
    }
}

fn number(number: usize) -> Value {
    Value::Int64(i64::try_from(number).unwrap_or(i64::MAX))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "a share of rows is as near as a float comes to it"
)]
fn share(rows: usize, of: usize) -> Value {
    Value::Float64(rows as f64 / of as f64)
}

#[cfg(test)]
mod tests;
