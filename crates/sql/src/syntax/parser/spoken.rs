//! The calls that SQL writes with words between their arguments.

use leaph_gql::Value;

use super::{Level, Parser};
use crate::error::SqlError;
use crate::syntax::ast::{Argument, Expr, ExprKind};
use crate::syntax::lexer::{Kind, Symbol};

/// A function and its arguments, in the order that it takes them.
pub(super) type Spoken = (&'static str, Vec<Argument>);

impl Parser<'_> {
    /// The arguments of the function called `name` up to the `)` after them, if it is one that
    /// has words between them. The `(` before them has been read.
    pub(super) fn spoken(&mut self, name: &str) -> Result<Option<Spoken>, SqlError> {
        let (name, args) = match name {
            "extract" => ("extract", self.extracted()?),
            "overlay" => ("overlay", self.covered()?),
            "position" => ("position", self.sought()?),
            "substring" => ("substring", self.cut_out()?),
            "trim" => self.trimmed()?,
            _ => return Ok(None),
        };
        self.expect_symbol(Symbol::Close, ")")?;
        let args = args.into_iter().map(Argument::Value).collect();
        Ok(Some((name, args)))
    }

    /// `field FROM when`
    fn extracted(&mut self) -> Result<Vec<Expr>, SqlError> {
        let at = self.at();
        let field = if let Kind::Text(field) = self.kind(0) {
            let field = field.clone();
            self.bump();
            field
        } else {
            self.label()?
        };
        self.expect("from")?;
        let kind = ExprKind::Literal(Value::Text(field));
        Ok(vec![Expr { kind, at }, self.expr()?])
    }

    /// `text PLACING by FROM first [FOR count]`, or the same with commas.
    fn covered(&mut self) -> Result<Vec<Expr>, SqlError> {
        let mut args = self.list(Self::expr)?;
        if args.len() > 1 {
            return Ok(args);
        }
        self.expect("placing")?;
        args.push(self.expr()?);
        self.expect("from")?;
        args.push(self.expr()?);
        if self.eat("for") {
            args.push(self.expr()?);
        }
        Ok(args)
    }

    /// `part IN text`
    fn sought(&mut self) -> Result<Vec<Expr>, SqlError> {
        let part = self.operation(Level::Other)?;
        self.expect("in")?;
        Ok(vec![self.expr()?, part])
    }

    /// `text [FROM first] [FOR count]`, or the same with commas.
    fn cut_out(&mut self) -> Result<Vec<Expr>, SqlError> {
        let mut args = self.list(Self::expr)?;
        if args.len() > 1 {
            return Ok(args);
        }
        let mut count = None;
        if self.eat("for") {
            count = Some(self.expr()?);
        }
        let at = self.at();
        if self.eat("from") {
            args.push(self.expr()?);
        } else if count.is_some() {
            let kind = ExprKind::Literal(Value::Int64(1));
            args.push(Expr { kind, at });
        }
        if count.is_none() && self.eat("for") {
            count = Some(self.expr()?);
        }
        args.extend(count);
        Ok(args)
    }

    /// `[BOTH | LEADING | TRAILING] [letters] [FROM] text`, or `text, letters`.
    fn trimmed(&mut self) -> Result<(&'static str, Vec<Expr>), SqlError> {
        let name = if self.eat("leading") {
            "ltrim"
        } else if self.eat("trailing") {
            "rtrim"
        } else {
            self.eat("both");
            "btrim"
        };
        if self.eat("from") {
            return Ok((name, self.list(Self::expr)?));
        }
        let mut args = self.list(Self::expr)?;
        if self.eat("from") {
            let letters = args;
            args = self.list(Self::expr)?;
            args.extend(letters);
        }
        Ok((name, args))
    }
}
