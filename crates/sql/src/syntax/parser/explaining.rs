//! `EXPLAIN`, as [`Session`] has it.

use super::{Kind, Parser, Symbol};
use crate::error::{Construct, SqlError};
use crate::session::{Outcome, PlanFormat, Session};

/// The options that add to what a plan says or leave something out of it, for a host to pass over.
const DETAILS: &[&str] = &[
    "verbose",
    "costs",
    "settings",
    "generic_plan",
    "buffers",
    "wal",
    "timing",
    "summary",
    "memory",
    "serialize",
];

impl Parser<'_> {
    /// `[ANALYZE] [VERBOSE] statement` or `(option [value], …) statement` after `EXPLAIN`.
    pub(super) fn explain(&mut self) -> Result<Session, SqlError> {
        let (mut outcome, mut format) = (Outcome::Expected, PlanFormat::Text);
        // A statement may be in parentheses as well.
        let is_query = ["select", "with", "values", "table"]
            .iter()
            .any(|word| self.is_word(1, word))
            || matches!(self.kind(1), Kind::Symbol(Symbol::Open));
        if self.is_symbol(Symbol::Open) && !is_query {
            self.bump();
            self.list(|parser| {
                if parser.eat("analyze") {
                    outcome = if parser.is_on()? {
                        Outcome::Actual
                    } else {
                        Outcome::Expected
                    };
                } else if parser.eat("format") {
                    format = parser.plan_format()?;
                } else {
                    parser.expect_any(DETAILS, "an option of EXPLAIN")?;
                    if !parser.is_symbol(Symbol::Comma) && !parser.is_symbol(Symbol::Close) {
                        parser.bump();
                    }
                }
                Ok(())
            })?;
            self.expect_symbol(Symbol::Close, ")")?;
        } else {
            if self.eat("analyze") {
                outcome = Outcome::Actual;
            }
            self.eat("verbose");
        }
        let statement = self.rest("a statement")?;
        Ok(Session::Explain {
            outcome,
            format,
            statement,
        })
    }

    /// What follows an option that is on or off: on where nothing does.
    fn is_on(&mut self) -> Result<bool, SqlError> {
        if self.is_symbol(Symbol::Comma) || self.is_symbol(Symbol::Close) {
            return Ok(true);
        }
        let (Kind::Word(says) | Kind::Text(says) | Kind::Number(says)) = self.kind(0) else {
            return Err(self.error("a truth value"));
        };
        let is_on = match says.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => true,
            "off" | "false" | "0" => false,
            _ => return Err(self.error("a truth value")),
        };
        self.bump();
        Ok(is_on)
    }

    fn plan_format(&mut self) -> Result<PlanFormat, SqlError> {
        let (Kind::Word(name) | Kind::Text(name)) = self.kind(0) else {
            return Err(self.error("a format"));
        };
        let format = match name.to_ascii_lowercase().as_str() {
            "text" => PlanFormat::Text,
            "json" => PlanFormat::Json,
            _ => return Err(self.unsupported(Construct::Clause)),
        };
        self.bump();
        Ok(format)
    }
}
