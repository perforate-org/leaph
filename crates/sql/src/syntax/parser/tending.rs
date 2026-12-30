//! Statements about when constraints are checked, and what looks after what is stored.

use super::{Kind, Parser, Symbol};
use crate::error::SqlError;
use crate::session::{Heeded, Session, Tending};

/// What `ANALYZE` and `VACUUM` may be told between parentheses.
const OPTIONS: &[&str] = &[
    "analyze",
    "analyse",
    "buffer_usage_limit",
    "disable_page_skipping",
    "freeze",
    "full",
    "index_cleanup",
    "only_database_stats",
    "parallel",
    "process_main",
    "process_toast",
    "skip_database_stats",
    "skip_locked",
    "truncate",
    "verbose",
];

/// What an option may be told that is so or not.
const SWITCHES: &[&str] = &["false", "off", "on", "true"];

/// The options of `VACUUM` that may stand without parentheses, in their order.
const PLAIN: &[&str] = &["full", "freeze", "verbose", "analyze", "analyse"];

impl Parser<'_> {
    /// `CONSTRAINTS {ALL | name, …} {DEFERRED | IMMEDIATE}` after `SET`.
    pub(super) fn constraints(&mut self) -> Result<Session, SqlError> {
        self.expect("constraints")?;
        let named = if self.eat("all") {
            None
        } else {
            Some(self.list(|parser| {
                let first = parser.name()?;
                if parser.eat_symbol(Symbol::Dot) {
                    Ok((Some(first), parser.name()?))
                } else {
                    Ok((None, first))
                }
            })?)
        };
        let checked = if self.eat("deferred") {
            Heeded::Commit
        } else {
            self.expect_any(&["immediate"], "DEFERRED or IMMEDIATE")?;
            Heeded::Each
        };
        Ok(Session::Constraints { named, checked })
    }

    /// `[(option, …)] [table [(column, …)], …]` after the word for `kind`.
    pub(super) fn tend(&mut self, kind: Tending) -> Result<Session, SqlError> {
        if self.eat_symbol(Symbol::Open) {
            let _options = self.list(Self::option)?;
            self.expect_symbol(Symbol::Close, ")")?;
        } else {
            let plain = match kind {
                Tending::Analyze | Tending::Reindex => &["verbose"],
                Tending::Vacuum => PLAIN,
            };
            for option in plain {
                self.eat(option);
            }
        }
        let is_over = matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon));
        let tables = if is_over {
            None
        } else {
            let tables = self.list(|parser| {
                let table = parser.class_there()?;
                if matches!(parser.kind(0), Kind::Symbol(Symbol::Open)) {
                    let _columns = parser.columns()?;
                }
                Ok(table)
            })?;
            Some(format!("SELECT {}", tables.join(", ")))
        };
        Ok(Session::Tend { kind, tables })
    }

    /// `[(option, …)] {TABLE | INDEX} [CONCURRENTLY] name` or
    /// `{SCHEMA | DATABASE | SYSTEM} [CONCURRENTLY] [name]` after `REINDEX`.
    pub(super) fn reindex(&mut self) -> Result<Session, SqlError> {
        if self.eat_symbol(Symbol::Open) {
            let _options = self.list(|parser| {
                parser.expect_any(&["concurrently", "verbose"], "an option")?;
                let _said = parser.is_any(SWITCHES).then(|| parser.bump());
                Ok(())
            })?;
            self.expect_symbol(Symbol::Close, ")")?;
        }
        let is_one = self.is_any(&["index", "table"]);
        let kinds = &["database", "index", "schema", "system", "table"];
        self.expect_any(kinds, "TABLE, INDEX, SCHEMA or DATABASE")?;
        let _online = self.eat("concurrently");
        let tables = if is_one {
            Some(format!("SELECT {}", self.class_there()?))
        } else {
            if !matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
                let _name = self.name()?;
            }
            None
        };
        Ok(Session::Tend {
            kind: Tending::Reindex,
            tables,
        })
    }

    /// `option [value]`. They say how the work is done, which changes no answer.
    fn option(&mut self) -> Result<(), SqlError> {
        self.expect_any(OPTIONS, "an option")?;
        if !(self.is_symbol(Symbol::Comma) || self.is_symbol(Symbol::Close)) {
            let is_value = matches!(
                self.kind(0),
                Kind::Word(_) | Kind::Text(_) | Kind::Number(_)
            );
            if !is_value {
                return Err(self.error("a value"));
            }
            self.bump();
        }
        Ok(())
    }
}
