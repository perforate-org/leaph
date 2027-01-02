//! Statements about a session, as [`Session`] has them.

use super::{Kind, Parser, Symbol};
use crate::Term;
use crate::error::{Construct, SqlError};
use crate::session::{Access, Discarded, Next, Passed, Session, Tending};

impl Parser<'_> {
    /// The statement about a session that comes next, if one does.
    pub(super) fn session(&mut self) -> Result<Option<Session>, SqlError> {
        let Kind::Word(first) = self.kind(0) else {
            return Ok(None);
        };
        let read = match first.as_str() {
            "begin" => Self::begin,
            "start" => Self::start,
            "commit" | "end" => Self::commit,
            "rollback" | "abort" => Self::rollback,
            "savepoint" => |parser: &mut Self| parser.name().map(Session::Savepoint),
            "release" => Self::release,
            "set" => Self::set,
            "reset" => Self::reset,
            "show" => Self::show,
            "discard" => Self::discard,
            "deallocate" => Self::deallocate,
            "declare" => Self::declare,
            "fetch" => |parser: &mut Self| parser.fetch(Passed::Sent),
            "move" => |parser: &mut Self| parser.fetch(Passed::Counted),
            "close" => Self::close,
            "notify" => Self::notify,
            "listen" => |parser: &mut Self| parser.name().map(Session::Listen),
            "unlisten" => Self::unlisten,
            "prepare" => Self::prepare,
            "execute" => Self::execute,
            "explain" => Self::explain,
            "lock" => Self::lock_tables,
            "analyze" | "analyse" => |parser: &mut Self| parser.tend(Tending::Analyze),
            "vacuum" => |parser: &mut Self| parser.tend(Tending::Vacuum),
            "reindex" => Self::reindex,
            "do" => return self.block_by_steps(),
            "create" if self.is_word(1, "extension") => Self::extend,
            "alter" if self.is_of_owner() => Self::own,
            _ => return Ok(None),
        };
        self.bump();
        read(self).map(Some)
    }

    /// The `DO` that comes next, unless it needs more than a session has: a block that has
    /// variables is a statement like any other.
    fn block_by_steps(&mut self) -> Result<Option<Session>, SqlError> {
        let first = self.next;
        let tokens = self.tokens.clone();
        self.bump();
        match self.block_of_steps() {
            Err(SqlError::Unsupported { .. }) => {
                self.tokens = tokens;
                self.next = first;
                Ok(None)
            }
            read => read.map(Some),
        }
    }

    /// `EXTENSION [IF NOT EXISTS] name [WITH] [SCHEMA name] [VERSION version] [CASCADE]` after
    /// `CREATE`.
    fn extend(&mut self) -> Result<Session, SqlError> {
        self.expect("extension")?;
        let _existing = self.if_not_exists()?;
        let name = self.name()?;
        let _said = self.eat("with");
        if self.eat("schema") {
            let _schema = self.name()?;
        }
        if self.is_word(0, "version") {
            return Err(self.unsupported(Construct::Clause));
        }
        let _also = self.eat("cascade");
        Ok(Session::Extend(name))
    }

    fn begin(&mut self) -> Result<Session, SqlError> {
        self.eat_any(&["transaction", "work"]);
        self.access().map(Session::Begin)
    }

    fn start(&mut self) -> Result<Session, SqlError> {
        self.expect("transaction")?;
        self.access().map(Session::Begin)
    }

    fn commit(&mut self) -> Result<Session, SqlError> {
        if self.is_word(0, "prepared") {
            return Err(self.unsupported(Construct::Statement));
        }
        self.eat_any(&["transaction", "work"]);
        self.next().map(Session::Commit)
    }

    fn rollback(&mut self) -> Result<Session, SqlError> {
        if self.is_word(0, "prepared") {
            return Err(self.unsupported(Construct::Statement));
        }
        self.eat_any(&["transaction", "work"]);
        if self.eat("to") {
            self.eat("savepoint");
            return self.name().map(Session::RollbackTo);
        }
        self.next().map(Session::Rollback)
    }

    fn release(&mut self) -> Result<Session, SqlError> {
        self.eat("savepoint");
        self.name().map(Session::Release)
    }

    /// `AND [NO] CHAIN` or nothing.
    fn next(&mut self) -> Result<Next, SqlError> {
        if !self.eat("and") {
            return Ok(Next::Nothing);
        }
        let next = if self.eat("no") {
            Next::Nothing
        } else {
            Next::Alike
        };
        self.expect("chain")?;
        Ok(next)
    }

    /// `mode, …`, the modes of a transaction: the last that says what it may do.
    fn access(&mut self) -> Result<Access, SqlError> {
        let mut access = Access::default();
        loop {
            if self.eat("isolation") {
                self.expect("level")?;
                if self.eat("read") {
                    self.expect_any(&["committed", "uncommitted"], "COMMITTED")?;
                } else if self.eat("repeatable") {
                    self.expect("read")?;
                } else {
                    self.expect("serializable")?;
                }
            } else if self.eat("read") {
                access = if self.eat("only") {
                    Access::ReadOnly
                } else {
                    self.expect("write")?;
                    Access::ReadWrite
                };
            } else if self.eat("not") {
                self.expect("deferrable")?;
            } else if !self.eat("deferrable") {
                return Ok(access);
            }
            self.eat_symbol(Symbol::Comma);
        }
    }

    fn set(&mut self) -> Result<Session, SqlError> {
        if self.eat("transaction") {
            return self.access().map(Session::Transaction);
        }
        if self.is_word(0, "session") && self.is_word(1, "characteristics") {
            self.bump();
            self.bump();
            self.expect("as")?;
            self.expect("transaction")?;
            return self.access().map(Session::Transactions);
        }
        let is_setting = self.is_word(1, "to") || matches!(self.kind(1), Kind::Symbol(Symbol::Eq));
        if self.is_word(0, "constraints") && !is_setting {
            return self.constraints();
        }
        let term = if self.eat("local") {
            Term::Transaction
        } else {
            self.eat("session");
            Term::Connection
        };
        let name = if self.eat("names") {
            String::from("client_encoding")
        } else if self.eat("time") {
            self.expect("zone")?;
            if self.eat("interval") {
                let value = Some(self.offset()?);
                let name = String::from("timezone");
                return Ok(Session::Set { name, value, term });
            }
            String::from("timezone")
        } else {
            let name = self.setting()?;
            if !self.eat("to") {
                self.expect_symbol(Symbol::Eq, "=")?;
            }
            name
        };
        let value = self.values()?;
        Ok(Session::Set { name, value, term })
    }

    /// `'hours:minutes' [HOUR TO MINUTE]`, by which a zone is ahead of UTC, as PostgreSQL shows such
    /// a zone: by its name, and by how far it is behind.
    fn offset(&mut self) -> Result<String, SqlError> {
        let Kind::Text(ahead) = self.kind(0).clone() else {
            return Err(self.error("an interval"));
        };
        let (sign, back, bare) = match ahead.strip_prefix('-') {
            Some(bare) => ("-", "+", bare),
            None => ("+", "-", ahead.strip_prefix('+').unwrap_or(&ahead)),
        };
        let is_time = bare.split(':').count() <= 2
            && bare
                .split(':')
                .all(|part| part.len() == 2 && part.bytes().all(|digit| digit.is_ascii_digit()));
        if !is_time {
            return Err(self.error("an interval of hours and minutes"));
        }
        self.bump();
        if self.eat("hour") {
            self.expect("to")?;
            self.expect("minute")?;
        }
        let bare = bare.strip_suffix(":00").unwrap_or(bare);
        Ok(format!("<{sign}{bare}>{back}{bare}"))
    }

    fn reset(&mut self) -> Result<Session, SqlError> {
        if self.eat("all") {
            return Ok(Session::Reset(None));
        }
        self.setting().map(|name| Session::Reset(Some(name)))
    }

    fn show(&mut self) -> Result<Session, SqlError> {
        if self.is_word(0, "transaction") && self.is_word(1, "isolation") {
            self.bump();
            self.bump();
            self.expect("level")?;
            return Ok(Session::Show(String::from("transaction_isolation")));
        }
        if self.eat("time") {
            self.expect("zone")?;
            return Ok(Session::Show(String::from("timezone")));
        }
        self.setting().map(Session::Show)
    }

    fn discard(&mut self) -> Result<Session, SqlError> {
        Ok(Session::Discard(if self.eat("all") {
            Discarded::All
        } else if self.eat("plans") {
            Discarded::Plans
        } else if self.eat("sequences") {
            Discarded::Sequences
        } else if self.eat("temp") || self.eat("temporary") {
            Discarded::Temporary
        } else {
            return Err(self.error("ALL"));
        }))
    }

    fn deallocate(&mut self) -> Result<Session, SqlError> {
        self.eat("prepare");
        if self.eat("all") {
            return Ok(Session::Deallocate(None));
        }
        self.name().map(|name| Session::Deallocate(Some(name)))
    }

    fn close(&mut self) -> Result<Session, SqlError> {
        if self.eat("all") {
            return Ok(Session::Close(None));
        }
        self.name().map(|name| Session::Close(Some(name)))
    }

    fn notify(&mut self) -> Result<Session, SqlError> {
        let channel = self.name()?;
        let payload = if self.eat_symbol(Symbol::Comma) {
            self.quoted()?
        } else {
            String::new()
        };
        Ok(Session::Notify { channel, payload })
    }

    fn unlisten(&mut self) -> Result<Session, SqlError> {
        if self.eat_symbol(Symbol::Star) {
            return Ok(Session::Unlisten(None));
        }
        self.name().map(|name| Session::Unlisten(Some(name)))
    }

    /// The name of a setting, `part.part` for one of an extension.
    fn setting(&mut self) -> Result<String, SqlError> {
        let mut name = self.name()?;
        while self.eat_symbol(Symbol::Dot) {
            name.push('.');
            name.push_str(&self.name()?);
        }
        name.make_ascii_lowercase();
        Ok(name)
    }

    /// `value, …` as one text; `None` for `DEFAULT`.
    fn values(&mut self) -> Result<Option<String>, SqlError> {
        if self.eat("default") {
            return Ok(None);
        }
        let values = self.list(|parser| {
            let sign = if parser.eat_symbol(Symbol::Minus) {
                "-"
            } else {
                ""
            };
            match parser.kind(0).clone() {
                Kind::Word(value)
                | Kind::Quoted(value)
                | Kind::Text(value)
                | Kind::Number(value) => {
                    parser.bump();
                    Ok(format!("{sign}{value}"))
                }
                Kind::Parameter(_) | Kind::Symbol(_) | Kind::Other(_) | Kind::End => {
                    Err(parser.error("a value"))
                }
            }
        })?;
        Ok(Some(values.join(", ")))
    }

    /// Moves past the next token if it is one of `words`.
    fn eat_any(&mut self, words: &[&str]) {
        if self.is_any(words) {
            self.bump();
        }
    }

    /// Moves past the next token, which must be one of `words`; `shown` is how an error names
    /// them.
    pub(super) fn expect_any(
        &mut self,
        words: &[&str],
        shown: &'static str,
    ) -> Result<(), SqlError> {
        if self.is_any(words) {
            self.bump();
            Ok(())
        } else {
            Err(self.error(shown))
        }
    }
}
