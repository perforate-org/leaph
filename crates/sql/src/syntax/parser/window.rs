//! The windows of `OVER` and of the `WINDOW` clause.

use leaph_gql::ast::{FrameBound, FrameExclusion, FrameUnit, WindowFrame};

use super::super::ast::{Expr, Window, WindowSpec};
use super::{Parser, Symbol};
use crate::error::SqlError;

/// What may begin a window that names no other.
const BEGINNINGS: &[&str] = &["groups", "order", "partition", "range", "rows"];

impl Parser<'_> {
    /// `name | ( … )`, after `OVER`.
    pub(super) fn window(&mut self) -> Result<Window, SqlError> {
        if self.is_symbol(Symbol::Open) {
            return self.window_spec().map(Box::new).map(Window::Written);
        }
        Ok(Window::Named(self.name()?))
    }

    /// `name AS ( … )`, after `WINDOW`.
    pub(super) fn named_window(&mut self) -> Result<(String, WindowSpec), SqlError> {
        let name = self.name()?;
        self.expect("as")?;
        Ok((name, self.window_spec()?))
    }

    /// `( [name] [PARTITION BY expr, …] [ORDER BY key, …] [frame] )`
    fn window_spec(&mut self) -> Result<WindowSpec, SqlError> {
        let at = self.at();
        self.expect_symbol(Symbol::Open, "(")?;
        let like = if self.is_symbol(Symbol::Close) || self.is_any(BEGINNINGS) {
            None
        } else {
            Some(self.name()?)
        };
        let partition_by = if self.eat("partition") {
            self.expect("by")?;
            self.list(Self::expr)?
        } else {
            Vec::new()
        };
        let order_by = self.order_by()?;
        let frame = self.frame()?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(WindowSpec {
            at,
            like,
            partition_by,
            order_by,
            frame,
        })
    }

    /// `[ROWS | RANGE | GROUPS bound | BETWEEN bound AND bound [EXCLUDE …]]`
    fn frame(&mut self) -> Result<Option<WindowFrame<Expr>>, SqlError> {
        let unit = if self.eat("rows") {
            FrameUnit::Rows
        } else if self.eat("range") {
            FrameUnit::Range
        } else if self.eat("groups") {
            FrameUnit::Groups
        } else {
            return Ok(None);
        };
        let (start, end) = if self.eat("between") {
            let start = self.frame_bound()?;
            self.expect("and")?;
            (start, self.frame_bound()?)
        } else {
            (self.frame_bound()?, FrameBound::CurrentRow)
        };
        Ok(Some(WindowFrame {
            unit,
            start,
            end,
            exclusion: self.exclusion()?,
        }))
    }

    /// `UNBOUNDED PRECEDING | expr PRECEDING | CURRENT ROW | expr FOLLOWING | UNBOUNDED FOLLOWING`
    fn frame_bound(&mut self) -> Result<FrameBound<Expr>, SqlError> {
        if self.is_word(0, "current") && self.is_word(1, "row") {
            self.bump();
            self.bump();
            return Ok(FrameBound::CurrentRow);
        }
        let is_side = |ahead| ["preceding", "following"].map(|side| self.is_word(ahead, side));
        let offset = if self.is_word(0, "unbounded") && is_side(1).contains(&true) {
            self.bump();
            None
        } else {
            Some(self.expr()?)
        };
        let is_before = self.eat("preceding");
        if !is_before {
            self.expect("following")?;
        }
        Ok(match (offset, is_before) {
            (None, true) => FrameBound::UnboundedPreceding,
            (Some(offset), true) => FrameBound::Preceding(offset),
            (Some(offset), false) => FrameBound::Following(offset),
            (None, false) => FrameBound::UnboundedFollowing,
        })
    }

    /// `[EXCLUDE CURRENT ROW | GROUP | TIES | NO OTHERS]`
    fn exclusion(&mut self) -> Result<FrameExclusion, SqlError> {
        if !self.eat("exclude") {
            return Ok(FrameExclusion::NoOthers);
        }
        Ok(if self.eat("group") {
            FrameExclusion::Group
        } else if self.eat("ties") {
            FrameExclusion::Ties
        } else if self.eat("no") {
            self.expect("others")?;
            FrameExclusion::NoOthers
        } else {
            self.expect("current")?;
            self.expect("row")?;
            FrameExclusion::CurrentRow
        })
    }
}
