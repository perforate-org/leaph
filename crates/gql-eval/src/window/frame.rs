//! The frame of each row of a part.

use std::cmp::Ordering;
use std::ops::Range;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, FrameBound, FrameExclusion, FrameUnit, WindowFrame};

use super::{Part, WindowError, integer, is_negative};
use crate::scalar::{ExprEvaluationError, eval_binary_expr};

/// The rows that the value of one row is made of, by their places in the part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Around {
    /// Those up to where some are left out, if any are.
    before: Range<usize>,
    /// The row itself, where those around it are left out.
    itself: Range<usize>,
    /// Those from where no more are left out.
    after: Range<usize>,
}

impl Around {
    /// The places of `frame` that `exclusion` leaves, around the row at `place`, one of `peers`.
    fn new(
        frame: Range<usize>,
        exclusion: FrameExclusion,
        place: usize,
        peers: &Range<usize>,
    ) -> Self {
        let itself = place..place.saturating_add(1);
        let out = match exclusion {
            FrameExclusion::NoOthers => {
                return Self {
                    before: frame,
                    itself: 0..0,
                    after: 0..0,
                };
            }
            FrameExclusion::CurrentRow => &itself,
            FrameExclusion::Group | FrameExclusion::Ties => peers,
        };
        let is_kept = exclusion == FrameExclusion::Ties && frame.contains(&place);
        Self {
            before: frame.start..out.start.clamp(frame.start, frame.end),
            after: out.end.clamp(frame.start, frame.end)..frame.end,
            itself: if is_kept { itself } else { 0..0 },
        }
    }

    pub(super) fn before(&self) -> Range<usize> {
        self.before.clone()
    }

    pub(super) fn itself(&self) -> Range<usize> {
        self.itself.clone()
    }

    pub(super) fn after(&self) -> Range<usize> {
        self.after.clone()
    }

    /// How many there are.
    pub(super) fn len(&self) -> usize {
        let pieces = [&self.before, &self.itself, &self.after];
        pieces.iter().map(|piece| piece.len()).sum()
    }

    /// The places, in order.
    pub(super) fn places(&self) -> impl DoubleEndedIterator<Item = usize> {
        let before = self.before();
        before.chain(self.itself()).chain(self.after())
    }

    pub(super) fn first(&self) -> Option<usize> {
        self.places().next()
    }

    pub(super) fn last(&self) -> Option<usize> {
        self.places().next_back()
    }

    /// The place that `before` others come before.
    pub(super) fn nth(&self, mut before: usize) -> Option<usize> {
        for piece in [&self.before, &self.itself, &self.after] {
            if let Some(over) = before.checked_sub(piece.len()) {
                before = over;
            } else {
                return piece.start.checked_add(before);
            }
        }
        None
    }
}

/// The frames of the rows of a part, one after another.
pub(super) struct Frames<'a> {
    part: &'a Part,
    exclusion: FrameExclusion,
    /// Where the frame of each row begins and ends, or that of each group of peers.
    bounds: Bounds,
    /// The next row, and the number of its group.
    next: (usize, usize),
}

/// Where frames begin and end.
enum Bounds {
    /// So many rows from each.
    Rows([Edge; 2]),
    /// At these places, for each group of peers.
    Groups(Vec<Range<usize>>),
}

/// One end of a frame that counts rows.
#[derive(Clone, Copy)]
enum Edge {
    /// The end of the part on this side.
    Unbounded,
    Before(usize),
    After(usize),
}

impl<'a> Frames<'a> {
    pub(super) fn new(part: &'a Part, frame: &WindowFrame<Value>) -> Result<Self, WindowError> {
        let bounds = match frame.unit {
            FrameUnit::Rows => Bounds::Rows([counted(&frame.start)?, counted(&frame.end)?]),
            FrameUnit::Groups => {
                let edges = [counted(&frame.start)?, counted(&frame.end)?];
                let groups = part.peers.len();
                let frames = (0..groups).map(|group| {
                    let groups = ended(edges, group, groups);
                    let first = part.peers.get(groups.start);
                    let start = first.map_or(part.rows.len(), |peers| peers.start);
                    let last = groups.end.checked_sub(1);
                    let last = last.and_then(|last| part.peers.get(last));
                    start..last.map_or(0, |peers| peers.end).max(start)
                });
                Bounds::Groups(frames.collect())
            }
            FrameUnit::Range => Bounds::Groups(ranged(part, frame)?),
        };
        Ok(Self {
            part,
            exclusion: frame.exclusion,
            bounds,
            next: (0, 0),
        })
    }
}

impl Iterator for Frames<'_> {
    type Item = Around;

    fn next(&mut self) -> Option<Around> {
        let (place, mut group) = self.next;
        let mut peers = self.part.peers.get(group)?;
        if place >= peers.end {
            group = group.saturating_add(1);
            peers = self.part.peers.get(group)?;
        }
        self.next = (place.saturating_add(1), group);
        let frame = match &self.bounds {
            Bounds::Rows(edges) => ended(*edges, place, self.part.rows.len()),
            Bounds::Groups(groups) => groups.get(group)?.clone(),
        };
        Some(Around::new(frame, self.exclusion, place, peers))
    }
}

/// The end of a frame that counts whole rows, or groups of them.
fn counted(bound: &FrameBound<Value>) -> Result<Edge, WindowError> {
    let offset = |offset: &Value| -> Result<usize, WindowError> {
        let offset = integer(offset).filter(|offset| *offset >= 0);
        let offset = offset.ok_or(WindowError::Offset)?;
        Ok(usize::try_from(offset).unwrap_or(usize::MAX))
    };
    Ok(match bound {
        FrameBound::UnboundedPreceding | FrameBound::UnboundedFollowing => Edge::Unbounded,
        FrameBound::Preceding(before) => Edge::Before(offset(before)?),
        FrameBound::CurrentRow => Edge::Before(0),
        FrameBound::Following(after) => Edge::After(offset(after)?),
    })
}

/// The places between the edges `start` and `end` of the frame of the one at `place`, of `all`.
fn ended([start, end]: [Edge; 2], place: usize, all: usize) -> Range<usize> {
    let start = match start {
        Edge::Unbounded => 0,
        Edge::Before(before) => place.saturating_sub(before),
        Edge::After(after) => place.saturating_add(after).min(all),
    };
    let next = place.saturating_add(1);
    let end = match end {
        Edge::Unbounded => all,
        Edge::Before(before) => next.saturating_sub(before),
        Edge::After(after) => next.saturating_add(after).min(all),
    };
    start..end.max(start)
}

/// The frame of each group of peers of `part` by what the rows are ordered by.
fn ranged(part: &Part, frame: &WindowFrame<Value>) -> Result<Vec<Range<usize>>, WindowError> {
    let all = part.rows.len();
    let mut found = Vec::with_capacity(part.peers.len());
    for (peers, keys) in part.peers.iter().zip(&part.keys) {
        let place = |bound: &FrameBound<Value>, side: Side| -> Result<usize, WindowError> {
            Ok(match bound {
                FrameBound::UnboundedPreceding => 0,
                FrameBound::CurrentRow => side.of(peers),
                FrameBound::UnboundedFollowing => all,
                FrameBound::Preceding(offset) => {
                    part.reached(keys, (offset, Ordering::Less), side, peers)?
                }
                FrameBound::Following(offset) => {
                    part.reached(keys, (offset, Ordering::Greater), side, peers)?
                }
            })
        };
        let start = place(&frame.start, Side::Start)?;
        let end = place(&frame.end, Side::End)?;
        found.push(start..end.max(start));
    }
    Ok(found)
}

/// A side of a frame.
#[derive(Clone, Copy)]
enum Side {
    Start,
    End,
}

impl Side {
    /// That side of `rows`.
    const fn of(self, rows: &Range<usize>) -> usize {
        match self {
            Self::Start => rows.start,
            Self::End => rows.end,
        }
    }
}

impl Part {
    /// The `side` of the rows that lie no further than `offset` that way of `peers`, whose key is
    /// `keys`. Those without a key lie near one another only.
    fn reached(
        &self,
        keys: &[Value],
        (offset, way): (&Value, Ordering),
        side: Side,
        peers: &Range<usize>,
    ) -> Result<usize, WindowError> {
        let ([key], [order]) = (keys, self.order.as_slice()) else {
            return Err(WindowError::Range);
        };
        if offset == &Value::Null || is_negative(offset) {
            return Err(WindowError::Offset);
        }
        if key == &Value::Null {
            return Ok(side.of(peers));
        }
        let op = if (way == Ordering::Less) == order.is_descending() {
            BinaryOp::Add
        } else {
            BinaryOp::Sub
        };
        let limit = match eval_binary_expr(key.clone(), op, offset.clone()) {
            Ok(limit) => Some(limit),
            // Further than any value lies.
            Err(ExprEvaluationError::NumericOverflow | ExprEvaluationError::Beyond(_)) => None,
            Err(_) => return Err(WindowError::Range),
        };
        let is_before = |other: &[Value]| {
            let [other] = other else {
                return Err(WindowError::Range);
            };
            let compared = match &limit {
                Some(limit) => order.compare(other, limit)?,
                None if other == &Value::Null => order.compare(other, key)?,
                None => way.reverse(),
            };
            Ok(match side {
                Side::Start => compared.is_lt(),
                Side::End => compared.is_le(),
            })
        };
        let groups = place_after(&self.keys, is_before)?;
        let next = self.peers.get(groups).map(|peers| peers.start);
        Ok(next.unwrap_or(self.rows.len()))
    }
}

/// How many of `items` come before the first that `is_before` does not hold for.
fn place_after<T, X>(
    items: &[Vec<T>],
    is_before: impl Fn(&[T]) -> Result<bool, X>,
) -> Result<usize, X> {
    let (mut low, mut high) = (0, items.len());
    while low < high {
        let middle = low.midpoint(high);
        let Some(item) = items.get(middle) else {
            break;
        };
        if is_before(item)? {
            low = middle.saturating_add(1);
        } else {
            high = middle;
        }
    }
    Ok(low)
}
