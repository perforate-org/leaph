//! What SQL calls window functions: one value for each row, of the rows that stand around it.

use crate::token::Span;

use super::{Expr, OrderByClause};

/// Variables bound to values that are each made of a row and of the rows around it: what SQL's
/// `function(…) OVER (…)` is. GQL has no words for it, so no GQL text is read as one or written of
/// one.
///
/// Every row stays, with the variables of `items` beside those it has. The rows are parted by the
/// values of `partition_by`, and those of a part put in the order of `order_by`; rows that neither
/// tells apart are peers.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct WindowStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// What the rows of a part are alike in; all rows are one part when empty.
    pub partition_by: Vec<Expr>,
    /// The order of the rows of a part; all are peers without one.
    pub order_by: Option<OrderByClause>,
    /// What is made of them.
    pub items: Vec<WindowItem>,
}

impl WindowStatement {
    /// Calls `visit` with each expression, those that are computed of a row and those that are
    /// the same for all of them.
    pub fn for_each_expr<'a>(&'a self, mut visit: impl FnMut(&'a Expr)) {
        self.partition_by.iter().for_each(&mut visit);
        let keys = self.order_by.iter().flat_map(|order| &order.items);
        keys.for_each(|key| visit(&key.expr));
        for item in &self.items {
            item.function.for_each_expr(&mut visit);
            item.frame.for_each_expr(&mut visit);
        }
    }
}

/// A variable and what it is bound to.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct WindowItem {
    /// The variable.
    pub variable: String,
    /// What makes the value.
    pub function: WindowFunction,
    /// The rows it is made of, for those functions that go by them.
    pub frame: WindowFrame,
}

/// How the rows of a part are numbered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum Ranking {
    /// Each by its own number, from 1.
    RowNumber,
    /// Each by the number of the first of its peers.
    Rank,
    /// Each by the number of its peers among the groups of peers.
    DenseRank,
}

/// What makes the value of a row of the rows of its part. A host that has expressions `E` and
/// aggregates `A` of its own has it of those ([`Self::try_map`]).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum WindowFunction<E = Expr, A = E> {
    /// The number of the row, from 1.
    RowNumber,
    /// The number of the first of its peers.
    Rank,
    /// The number of its peers among the groups of peers.
    DenseRank,
    /// The share of the other rows that come before its peers.
    PercentRank,
    /// The share of the rows that do not come after its peers.
    CumeDist,
    /// The number of its bucket, where the rows are shared out among so many.
    Ntile(E),
    /// The value `offset` rows before it, or `default` where there is none.
    Lag {
        value: E,
        offset: Option<E>,
        default: Option<E>,
    },
    /// The value `offset` rows after it, or `default` where there is none.
    Lead {
        value: E,
        offset: Option<E>,
        default: Option<E>,
    },
    /// The value of the first row of its frame.
    FirstValue(E),
    /// The value of the last row of its frame.
    LastValue(E),
    /// The value of the row of its frame that has the number, from 1.
    NthValue { value: E, nth: E },
    /// An [`ExprKind::Aggregate`](super::ExprKind::Aggregate) of the rows of its frame.
    Aggregate(A),
}

impl WindowFunction {
    /// Calls `visit` with each expression.
    pub fn for_each_expr<'a>(&'a self, mut visit: impl FnMut(&'a Expr)) {
        self.for_each(&mut visit);
        if let Self::Aggregate(aggregate) = self {
            visit(aggregate);
        }
    }
}

impl<E, A> WindowFunction<E, A> {
    /// How it numbers the rows, if that is what it does.
    pub const fn ranking(&self) -> Option<Ranking> {
        match self {
            Self::RowNumber => Some(Ranking::RowNumber),
            Self::Rank => Some(Ranking::Rank),
            Self::DenseRank => Some(Ranking::DenseRank),
            Self::PercentRank
            | Self::CumeDist
            | Self::Ntile(_)
            | Self::Lag { .. }
            | Self::Lead { .. }
            | Self::FirstValue(_)
            | Self::LastValue(_)
            | Self::NthValue { .. }
            | Self::Aggregate(_) => None,
        }
    }

    /// Calls `visit` with each expression, but for the aggregate.
    pub fn for_each<'a>(&'a self, mut visit: impl FnMut(&'a E)) {
        match self {
            Self::RowNumber
            | Self::Rank
            | Self::DenseRank
            | Self::PercentRank
            | Self::CumeDist
            | Self::Aggregate(_) => {}
            Self::Ntile(expr) | Self::FirstValue(expr) | Self::LastValue(expr) => visit(expr),
            Self::Lag {
                value,
                offset,
                default,
            }
            | Self::Lead {
                value,
                offset,
                default,
            } => {
                visit(value);
                offset.iter().chain(default).for_each(visit);
            }
            Self::NthValue { value, nth } => {
                visit(value);
                visit(nth);
            }
        }
    }

    /// Each expression, but for the aggregate.
    pub fn exprs_mut(&mut self) -> Vec<&mut E> {
        match self {
            Self::RowNumber
            | Self::Rank
            | Self::DenseRank
            | Self::PercentRank
            | Self::CumeDist
            | Self::Aggregate(_) => Vec::new(),
            Self::Ntile(expr) | Self::FirstValue(expr) | Self::LastValue(expr) => vec![expr],
            Self::Lag {
                value,
                offset,
                default,
            }
            | Self::Lead {
                value,
                offset,
                default,
            } => [Some(value), offset.as_mut(), default.as_mut()]
                .into_iter()
                .flatten()
                .collect(),
            Self::NthValue { value, nth } => vec![value, nth],
        }
    }

    /// The same of what `expr` makes of each expression and `aggregate` of the aggregate.
    ///
    /// # Errors
    ///
    /// Returns the first error that either does.
    pub fn try_map<F, B, X>(
        &self,
        mut expr: impl FnMut(&E) -> Result<F, X>,
        mut aggregate: impl FnMut(&A) -> Result<B, X>,
    ) -> Result<WindowFunction<F, B>, X> {
        let mut shift = |value: &E, offset: &Option<E>, default: &Option<E>| {
            Ok((
                expr(value)?,
                offset.as_ref().map(&mut expr).transpose()?,
                default.as_ref().map(&mut expr).transpose()?,
            ))
        };
        Ok(match self {
            Self::RowNumber => WindowFunction::RowNumber,
            Self::Rank => WindowFunction::Rank,
            Self::DenseRank => WindowFunction::DenseRank,
            Self::PercentRank => WindowFunction::PercentRank,
            Self::CumeDist => WindowFunction::CumeDist,
            Self::Ntile(buckets) => WindowFunction::Ntile(expr(buckets)?),
            Self::Lag {
                value,
                offset,
                default,
            } => {
                let (value, offset, default) = shift(value, offset, default)?;
                WindowFunction::Lag {
                    value,
                    offset,
                    default,
                }
            }
            Self::Lead {
                value,
                offset,
                default,
            } => {
                let (value, offset, default) = shift(value, offset, default)?;
                WindowFunction::Lead {
                    value,
                    offset,
                    default,
                }
            }
            Self::FirstValue(value) => WindowFunction::FirstValue(expr(value)?),
            Self::LastValue(value) => WindowFunction::LastValue(expr(value)?),
            Self::NthValue { value, nth } => WindowFunction::NthValue {
                value: expr(value)?,
                nth: expr(nth)?,
            },
            Self::Aggregate(of) => WindowFunction::Aggregate(aggregate(of)?),
        })
    }
}

/// The rows of a part that the value of one row is made of.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct WindowFrame<E = Expr> {
    /// What its bounds count.
    pub unit: FrameUnit,
    /// Where it begins.
    pub start: FrameBound<E>,
    /// Where it ends.
    pub end: FrameBound<E>,
    /// The rows around the row that are left out of it.
    pub exclusion: FrameExclusion,
}

impl<E> WindowFrame<E> {
    /// The frame where none is written: from the first row of the part to the last peer.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            unit: FrameUnit::Range,
            start: FrameBound::UnboundedPreceding,
            end: FrameBound::CurrentRow,
            exclusion: FrameExclusion::NoOthers,
        }
    }

    /// Calls `visit` with each expression, all of which are the same for all rows.
    pub fn for_each_expr<'a>(&'a self, mut visit: impl FnMut(&'a E)) {
        for bound in [&self.start, &self.end] {
            if let FrameBound::Preceding(offset) | FrameBound::Following(offset) = bound {
                visit(offset);
            }
        }
    }

    /// The same of what `expr` makes of each expression.
    ///
    /// # Errors
    ///
    /// Returns the first error that it does.
    pub fn try_map<F, X>(
        &self,
        mut expr: impl FnMut(&E) -> Result<F, X>,
    ) -> Result<WindowFrame<F>, X> {
        let mut bound = |bound: &FrameBound<E>| {
            Ok(match bound {
                FrameBound::UnboundedPreceding => FrameBound::UnboundedPreceding,
                FrameBound::Preceding(offset) => FrameBound::Preceding(expr(offset)?),
                FrameBound::CurrentRow => FrameBound::CurrentRow,
                FrameBound::Following(offset) => FrameBound::Following(expr(offset)?),
                FrameBound::UnboundedFollowing => FrameBound::UnboundedFollowing,
            })
        };
        Ok(WindowFrame {
            unit: self.unit,
            start: bound(&self.start)?,
            end: bound(&self.end)?,
            exclusion: self.exclusion,
        })
    }
}

/// What the bounds of a frame count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum FrameUnit {
    /// Rows.
    Rows,
    /// The difference of what the rows are ordered by. The row itself stands for its peers.
    Range,
    /// Groups of peers.
    Groups,
}

/// Where a frame begins or ends.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum FrameBound<E = Expr> {
    /// At the first row of the part.
    UnboundedPreceding,
    /// So far before the row.
    Preceding(E),
    /// At the row, or at its peers.
    CurrentRow,
    /// So far after the row.
    Following(E),
    /// At the last row of the part.
    UnboundedFollowing,
}

/// The rows that are left out of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum FrameExclusion {
    /// None.
    NoOthers,
    /// The row itself.
    CurrentRow,
    /// The row and its peers.
    Group,
    /// Its peers, but not the row itself.
    Ties,
}
