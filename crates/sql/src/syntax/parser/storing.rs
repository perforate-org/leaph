//! What is said of how a table and its indexes are stored, and an index that becomes a key's.

use super::{Kind, Parser, Symbol};
use crate::error::{Construct, SqlError};
use crate::schema::{AdoptIndex, Adopted};

/// The storage parameters of tables and indexes: they say how the work is done, which changes
/// no answer.
const PARAMETERS: &[&str] = &[
    "autosummarize",
    "buffering",
    "deduplicate_items",
    "ef_construction",
    "fastupdate",
    "fillfactor",
    "gin_pending_list_limit",
    "lists",
    "log_autovacuum_min_duration",
    "m",
    "n_distinct",
    "n_distinct_inherited",
    "pages_per_range",
    "parallel_workers",
    "toast_tuple_target",
    "vacuum_index_cleanup",
    "vacuum_max_eager_freeze_failure_rate",
    "vacuum_truncate",
];

/// How PostgreSQL may keep a long value.
const STORAGES: &[&str] = &["default", "extended", "external", "main", "plain"];

impl Parser<'_> {
    /// `[WITH (parameter [= value], …)]`.
    pub(super) fn storage(&mut self) -> Result<(), SqlError> {
        if self.is_word(0, "with") && matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            self.bump();
            self.settings()?;
        }
        Ok(())
    }

    /// `(parameter [= value], …)`.
    fn settings(&mut self) -> Result<(), SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let _all = self.list(Self::parameter)?;
        self.expect_symbol(Symbol::Close, ")")
    }

    /// `[toast.]parameter [= value]`.
    fn parameter(&mut self) -> Result<(), SqlError> {
        let refused = self.unsupported(Construct::Clause);
        if self.is_word(0, "toast") {
            self.bump();
            self.expect_symbol(Symbol::Dot, ".")?;
        }
        let name = self.name()?;
        if !(PARAMETERS.contains(&name.as_str()) || name.starts_with("autovacuum_")) {
            return Err(refused);
        }
        if self.eat_symbol(Symbol::Eq) {
            let _sign = self.eat_symbol(Symbol::Minus);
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

    /// `{SET | RESET} (…)`, `CLUSTER ON index` or `SET WITHOUT CLUSTER` of a table, if that is
    /// next.
    pub(super) fn stored(&mut self) -> Result<bool, SqlError> {
        if self.eat("cluster") {
            self.expect("on")?;
            let _index = self.name()?;
            return Ok(true);
        }
        if self.is_word(0, "set") && self.is_word(1, "without") {
            self.bump();
            self.bump();
            self.expect("cluster")?;
            return Ok(true);
        }
        self.told()
    }

    /// `SET {STATISTICS … | STORAGE … | COMPRESSION …}` or `{SET | RESET} (…)` of a column, if
    /// that is next.
    pub(super) fn column_stored(&mut self) -> Result<bool, SqlError> {
        if !self.is_word(0, "set") {
            return self.told();
        }
        if self.is_word(1, "statistics") {
            self.bump();
            self.bump();
            let _sign = self.eat_symbol(Symbol::Minus);
            if !matches!(self.kind(0), Kind::Number(_)) && !self.is_word(0, "default") {
                return Err(self.error("a number"));
            }
            self.bump();
            return Ok(true);
        }
        if self.is_word(1, "storage") {
            self.bump();
            self.bump();
            self.expect_any(STORAGES, "PLAIN, MAIN, EXTERNAL, EXTENDED or DEFAULT")?;
            return Ok(true);
        }
        if self.is_word(1, "compression") {
            self.bump();
            self.bump();
            let _method = self.name()?;
            return Ok(true);
        }
        self.told()
    }

    /// `{SET | RESET} (parameter [= value], …)`, if that is next.
    fn told(&mut self) -> Result<bool, SqlError> {
        let is_next = (self.is_word(0, "set") || self.is_word(0, "reset"))
            && matches!(self.kind(1), Kind::Symbol(Symbol::Open));
        if is_next {
            self.bump();
            self.settings()?;
        }
        Ok(is_next)
    }

    /// The key that an index is to be of, if `[CONSTRAINT name] {PRIMARY KEY | UNIQUE} USING
    /// INDEX` is next.
    pub(super) fn at_adoption(&self) -> Option<Adopted> {
        let first = if self.is_word(0, "constraint") {
            2
        } else {
            0_usize
        };
        let is_next = |words: &[&str]| {
            let mut words = (first..).zip(words);
            words.all(|(ahead, word)| self.is_word(ahead, word))
        };
        if is_next(&["primary", "key", "using", "index"]) {
            Some(Adopted::Primary)
        } else if is_next(&["unique", "using", "index"]) {
            Some(Adopted::Unique)
        } else {
            None
        }
    }

    /// `[CONSTRAINT name] {PRIMARY KEY | UNIQUE} USING INDEX index`, which comes next, of `key`.
    pub(super) fn adoption(&mut self, key: Adopted) -> Result<AdoptIndex, SqlError> {
        let name = self.constraint_name()?;
        if key == Adopted::Primary {
            self.expect("primary")?;
            self.expect("key")?;
        } else {
            self.expect("unique")?;
        }
        self.expect("using")?;
        self.expect("index")?;
        let index = self.name()?;
        if self.is_any(&["deferrable", "initially"]) {
            return Err(self.unsupported(Construct::Constraint));
        }
        Ok(AdoptIndex { name, index, key })
    }
}
