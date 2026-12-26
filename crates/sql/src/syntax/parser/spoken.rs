//! The calls that SQL writes with words between their arguments.

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;

use super::{Level, Parser, operated};
use crate::error::{Construct, SqlError};
use crate::syntax::ast::{Expr, ExprKind, Function, Negation, Spelling};
use crate::syntax::lexer::{Kind, Symbol};

/// The names of the arguments of `make_interval`.
const PARTS: &[&str] = &["years", "months", "weeks", "days", "hours", "mins", "secs"];

/// A function and its arguments, in the order that it takes them.
pub(super) type Spoken = (&'static str, Vec<Expr>);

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
            "make_interval" if self.is_given_by_name() => ("make_interval", self.by_name(PARTS)?),
            _ => return Ok(None),
        };
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(Some((name, args)))
    }

    /// Whether the next argument is given by the name of what it is for.
    fn is_given_by_name(&self) -> bool {
        matches!(self.kind(1), Kind::Symbol(Symbol::Arrow))
    }

    /// `name => number, …` in the order of `names`, with 0 for what is not given.
    fn by_name(&mut self, names: &[&str]) -> Result<Vec<Expr>, SqlError> {
        let at = self.at();
        let nothing = |_: &&str| Expr {
            kind: ExprKind::Literal(Value::Int64(0)),
            at,
        };
        let mut args: Vec<_> = names.iter().map(nothing).collect();
        self.list(|parser| {
            let error = parser.error("the name of an argument");
            let name = parser.name()?;
            let place = names.iter().position(|known| *known == name);
            let arg = place.and_then(|place| args.get_mut(place)).ok_or(error)?;
            parser.expect_symbol(Symbol::Arrow, "=>")?;
            *arg = parser.expr()?;
            Ok(())
        })?;
        Ok(args)
    }

    /// `pattern [ESCAPE escape]` after `left [NOT] SIMILAR TO`.
    pub(super) fn similar(&mut self, left: Expr, negation: Negation) -> Result<ExprKind, SqlError> {
        let at = left.at;
        self.expect("to")?;
        let mut args = vec![left, self.operation(Level::Other)?];
        if self.eat("escape") {
            args.push(self.operation(Level::Other)?);
        }
        let similar = operated(at, PostgresFunction::Similar.name(), args);
        Ok(match negation {
            Negation::Plain => similar.kind,
            Negation::Negated => {
                self.grow(1)?;
                ExprKind::Not(Box::new(similar))
            }
        })
    }

    /// `OVERLAPS (start, end)` after `(start, end)`.
    pub(super) fn overlapping(&mut self, one: Expr) -> Result<Expr, SqlError> {
        let at = self.at();
        self.bump();
        let place = one.at;
        let other = self.operation(Level::Other)?;
        let (ExprKind::Tuple(mut ends), ExprKind::Tuple(others)) = (one.kind, other.kind) else {
            return Err(SqlError::unsupported(Construct::Expression, at));
        };
        ends.extend(others);
        self.grow(1)?;
        let name = PostgresFunction::Overlaps.name();
        let function = Function::plain(place, Spelling::Call, name, ends);
        Ok(Expr {
            kind: ExprKind::Function(function),
            at: place,
        })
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
