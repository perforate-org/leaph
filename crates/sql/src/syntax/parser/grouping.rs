//! `GROUP BY`, with the groupings that `ROLLUP`, `CUBE` and `GROUPING SETS` make of one list.

use super::{Kind, Parser};
use crate::error::{Construct, SqlError};
use crate::syntax::ast::{Duplicates, Expr, ExprKind, GroupBy};
use crate::syntax::lexer::Symbol;

/// How many groupings a query may have, as PostgreSQL has it.
const MOST: usize = 4096;

/// The places of the keys of a grouping.
type Set = Vec<usize>;

impl Parser<'_> {
    /// What follows `GROUP`.
    pub(super) fn group_by(&mut self) -> Result<GroupBy, SqlError> {
        self.expect("by")?;
        let duplicates = if self.eat("distinct") {
            Duplicates::Distinct
        } else {
            let _all = self.eat("all");
            Duplicates::All
        };
        let mut keys = Vec::new();
        let mut sets = vec![Set::new()];
        loop {
            // Each with each: all are of the same rows.
            let more = self.groupings(&mut keys)?;
            if sets.len().saturating_mul(more.len()) > MOST {
                return Err(self.unsupported(Construct::Clause));
            }
            let both = |set: &Set| more.iter().map(|more| [&set[..], more].concat()).collect();
            sets = sets.iter().flat_map::<Vec<_>, _>(both).collect();
            if !self.eat_symbol(Symbol::Comma) {
                break;
            }
        }
        let is_plain =
            !keys.is_empty() && matches!(sets.as_slice(), [all] if all.len() == keys.len());
        Ok(GroupBy {
            keys,
            sets: (!is_plain).then_some(sets),
            duplicates,
        })
    }

    /// The groupings that one item of the list says, whose keys go to `keys`.
    fn groupings(&mut self, keys: &mut Vec<Expr>) -> Result<Vec<Set>, SqlError> {
        if self.is_word(0, "grouping") && self.is_word(1, "sets") {
            self.bump();
            self.bump();
            self.expect_symbol(Symbol::Open, "(")?;
            let sets = self.list(|parser| parser.deeper(|parser| parser.groupings(keys)))?;
            let sets = sets.concat();
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(sets);
        }
        let is_called = matches!(self.kind(1), Kind::Symbol(Symbol::Open));
        if is_called && self.eat("rollup") {
            let units = self.units(keys)?;
            let longest = (0..=units.len()).rev();
            let first = |most| units.iter().take(most).flatten().copied().collect();
            return Ok(longest.map(first).collect());
        }
        if is_called && self.eat("cube") {
            let units = self.units(keys)?;
            let mut sets = vec![Set::new()];
            for unit in units.iter().rev() {
                if sets.len() >= MOST {
                    return Err(self.unsupported(Construct::Clause));
                }
                let with = sets.iter().map(|set| [&unit[..], set].concat());
                sets = with.chain(sets.iter().cloned()).collect();
            }
            return Ok(sets);
        }
        Ok(vec![self.unit(keys)?])
    }

    /// `( unit, … )`
    fn units(&mut self, keys: &mut Vec<Expr>) -> Result<Vec<Set>, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let units = self.list(|parser| parser.unit(keys))?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(units)
    }

    /// `key`, or several that go together: `(key, …)`, or none: `()`.
    fn unit(&mut self, keys: &mut Vec<Expr>) -> Result<Set, SqlError> {
        let first = keys.len();
        let is_none = matches!(self.kind(0), Kind::Symbol(Symbol::Open))
            && matches!(self.kind(1), Kind::Symbol(Symbol::Close));
        if is_none {
            self.bump();
            self.bump();
            return Ok(Set::new());
        }
        let Expr { mut kind, mut at } = self.expr()?;
        while let ExprKind::Paren(inner) = kind {
            Expr { kind, at } = *inner;
        }
        if let ExprKind::Tuple(entries) = kind {
            keys.extend(entries);
        } else {
            keys.push(Expr { kind, at });
        }
        Ok((first..keys.len()).collect())
    }
}
