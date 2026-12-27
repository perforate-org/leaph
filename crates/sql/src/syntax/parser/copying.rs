//! `COPY`, as [`CopyStatement`] has it.

use super::{Kind, Parser, Symbol};
use crate::copying::{
    Copied, CopyColumns, CopyHeader, CopyOptions, CopyStatement, CopyWay, Format, wrong,
};
use crate::error::{Construct, SqlError};

impl Parser<'_> {
    /// The `COPY` that comes next, if one does.
    pub(super) fn copy(&mut self) -> Result<Option<CopyStatement>, SqlError> {
        if !self.eat("copy") {
            return Ok(None);
        }
        let mut options = CopyOptions::default();
        if self.is_word(0, "binary")
            && !matches!(self.kind(1), Kind::Word(next) if next == "from" || next == "to")
        {
            self.bump();
            options.format = Some(Format::Binary);
        }
        let source = if self.eat_symbol(Symbol::Open) {
            Copied::Query(self.enclosed()?)
        } else {
            self.copied_table()?
        };
        let is_query = matches!(source, Copied::Query(_));
        let way = if !is_query && self.eat("from") {
            CopyWay::In
        } else {
            self.expect("to")?;
            CopyWay::Out
        };
        match way {
            // Either word goes with either way.
            CopyWay::In | CopyWay::Out if self.eat("stdin") || self.eat("stdout") => {}
            CopyWay::In => return Err(self.elsewhere("STDIN")),
            CopyWay::Out => return Err(self.elsewhere("STDOUT")),
        }
        if self.is_word(0, "using") || self.is_word(0, "delimiters") {
            self.eat("using");
            self.expect("delimiters")?;
            once(&mut options.delimiter, self.said()?)?;
        }
        self.eat("with");
        if self.eat_symbol(Symbol::Open) {
            let _each = self.list(|parser| parser.copy_option(&mut options))?;
            self.expect_symbol(Symbol::Close, ")")?;
        } else {
            while self.old_copy_option(&mut options)? {}
        }
        let filter = self.copy_filter(way)?;
        let source = match source {
            Copied::Table {
                written,
                name,
                columns,
                ..
            } => Copied::Table {
                written,
                name,
                columns,
                filter,
            },
            query @ Copied::Query(_) => query,
        };
        CopyStatement::new((way, source), options).map(Some)
    }

    /// The error for rows that are in a file, of the server or beside it, where `stream` is read.
    fn elsewhere(&self, stream: &'static str) -> SqlError {
        if self.is_word(0, "program") || matches!(self.kind(0), Kind::Text(_)) {
            let said = "COPY reads and writes no files of the server: use STDIN or STDOUT";
            return wrong(said);
        }
        self.error(stream)
    }

    /// The text up to the parenthesis that closes the one before it.
    fn enclosed(&mut self) -> Result<String, SqlError> {
        let start = self.next;
        let mut open = 0_usize;
        loop {
            match self.kind(0) {
                Kind::Symbol(Symbol::Open) => open = open.saturating_add(1),
                Kind::Symbol(Symbol::Close) => match open.checked_sub(1) {
                    Some(left) => open = left,
                    None => break,
                },
                Kind::End => return Err(self.error(")")),
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
            self.bump();
        }
        let text = self.copied_since(start);
        self.bump();
        Ok(text)
    }

    /// The text from the token `first` to the next one.
    fn copied_since(&self, first: usize) -> String {
        self.written_since(first).unwrap_or_default().to_owned()
    }

    /// `table [(column, …)]`
    fn copied_table(&mut self) -> Result<Copied, SqlError> {
        let start = self.next;
        let mut name = self.name()?;
        while self.eat_symbol(Symbol::Dot) {
            name = self.name()?;
        }
        let written = self.copied_since(start);
        let mut columns = Vec::new();
        if self.eat_symbol(Symbol::Open) {
            columns = self.list(Self::name)?;
            self.expect_symbol(Symbol::Close, ")")?;
        }
        Ok(Copied::Table {
            written,
            name,
            columns,
            filter: None,
        })
    }

    /// `WHERE condition`, which only rows that go in have.
    fn copy_filter(&mut self, way: CopyWay) -> Result<Option<String>, SqlError> {
        if way == CopyWay::Out || !self.eat("where") {
            return Ok(None);
        }
        let start = self.next;
        let _condition = self.expr()?;
        Ok(Some(self.copied_since(start)))
    }

    /// One of the options between parentheses, which goes to `options`.
    fn copy_option(&mut self, options: &mut CopyOptions) -> Result<(), SqlError> {
        let at = self.at();
        let Kind::Word(name) = self.bump() else {
            return Err(SqlError::unsupported(Construct::Clause, at));
        };
        match name.as_str() {
            "format" => {
                let format = match self.said()?.as_str() {
                    "text" => Format::Text,
                    "csv" => Format::Csv,
                    "binary" => Format::Binary,
                    other => return Err(wrong(format!("COPY format \"{other}\" not recognized"))),
                };
                once(&mut options.format, format)
            }
            "delimiter" => once(&mut options.delimiter, self.said()?),
            "null" => once(&mut options.null, self.said()?),
            "quote" => once(&mut options.quote, self.said()?),
            "escape" => once(&mut options.escape, self.said()?),
            "encoding" => self.encoding(),
            "freeze" => {
                let _is_wanted = self.truth("freeze")?;
                Ok(())
            }
            "header" => {
                let header = if self.eat("match") {
                    CopyHeader::Matching
                } else if self.truth("header")? {
                    CopyHeader::Present
                } else {
                    CopyHeader::Absent
                };
                once(&mut options.header, header)
            }
            "force_quote" => {
                let columns = self.forced()?;
                once(&mut options.always, columns)
            }
            "force_not_null" => {
                let columns = self.forced()?;
                once(&mut options.never_null, columns)
            }
            "force_null" => {
                let columns = self.forced()?;
                once(&mut options.null_too, columns)
            }
            "default" | "on_error" | "reject_limit" | "log_verbosity" => {
                Err(SqlError::unsupported(Construct::Clause, at))
            }
            name => Err(wrong(format!("option \"{name}\" not recognized"))),
        }
    }

    /// One of the options as they were before there were parentheses around them, which goes to
    /// `options`: whether there was one.
    fn old_copy_option(&mut self, options: &mut CopyOptions) -> Result<bool, SqlError> {
        if self.eat("binary") {
            once(&mut options.format, Format::Binary)?;
        } else if self.eat("csv") {
            once(&mut options.format, Format::Csv)?;
        } else if self.eat("header") {
            once(&mut options.header, CopyHeader::Present)?;
        } else if self.eat("freeze") {
        } else if self.eat("delimiter") {
            once(&mut options.delimiter, self.said()?)?;
        } else if self.eat("null") {
            once(&mut options.null, self.said()?)?;
        } else if self.eat("quote") {
            once(&mut options.quote, self.said()?)?;
        } else if self.eat("escape") {
            once(&mut options.escape, self.said()?)?;
        } else if self.eat("encoding") {
            self.encoding()?;
        } else if self.eat("force") {
            let which = if self.eat("quote") {
                &mut options.always
            } else if self.eat("not") {
                self.expect("null")?;
                &mut options.never_null
            } else {
                self.expect("null")?;
                &mut options.null_too
            };
            let columns = if self.eat_symbol(Symbol::Star) {
                CopyColumns::All
            } else {
                CopyColumns::These(self.list(Self::name)?)
            };
            once(which, columns)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// `[AS] value`, a string or a word.
    fn said(&mut self) -> Result<String, SqlError> {
        self.eat("as");
        match self.kind(0).clone() {
            Kind::Word(said) | Kind::Quoted(said) | Kind::Text(said) => {
                self.bump();
                Ok(said)
            }
            Kind::Number(_) | Kind::Parameter(_) | Kind::Symbol(_) | Kind::Other(_) | Kind::End => {
                Err(self.error("a string"))
            }
        }
    }

    /// Whether the option `name` is wanted, which it is if nothing more is said.
    fn truth(&mut self, name: &str) -> Result<bool, SqlError> {
        let said = match self.kind(0).clone() {
            Kind::Word(said) | Kind::Quoted(said) | Kind::Text(said) | Kind::Number(said) => said,
            Kind::Parameter(_) | Kind::Symbol(_) | Kind::Other(_) | Kind::End => return Ok(true),
        };
        self.bump();
        match said.to_ascii_lowercase().as_str() {
            "true" | "on" | "1" => Ok(true),
            "false" | "off" | "0" => Ok(false),
            _ => Err(wrong(format!("{name} requires a Boolean value"))),
        }
    }

    /// The name of an encoding: every text here is of one.
    fn encoding(&mut self) -> Result<(), SqlError> {
        let said = self.said()?;
        let plain: String = said.chars().filter(char::is_ascii_alphanumeric).collect();
        match plain.to_ascii_lowercase().as_str() {
            "utf8" | "unicode" => Ok(()),
            _ => Err(wrong(format!(
                "encoding \"{said}\" is not supported: every text is UTF8"
            ))),
        }
    }

    /// `*` or `(column, …)`
    fn forced(&mut self) -> Result<CopyColumns, SqlError> {
        if self.eat_symbol(Symbol::Star) {
            return Ok(CopyColumns::All);
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let columns = self.list(Self::name)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(CopyColumns::These(columns))
    }
}

/// Puts `value` where an option is kept, which none may be yet.
fn once<T>(kept: &mut Option<T>, value: T) -> Result<(), SqlError> {
    match kept.replace(value) {
        None => Ok(()),
        Some(_) => Err(wrong("conflicting or redundant options")),
    }
}
