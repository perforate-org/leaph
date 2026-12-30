//! Statements that are prepared by SQL itself, and those that only ask whether something is
//! there, as [`Session`] has them.
//!
//! What needs the types or the values of a host is a query for it to run.

use super::{Kind, Parser, Symbol};
use crate::error::{Construct, SqlError};
use crate::session::{Held, Motion, Owned, Passed, Session};

/// How the name of what is there is read.
#[derive(Clone, Copy)]
enum Named {
    /// A table, or what else has rows or their order.
    Class,
    /// A type.
    Type,
    /// A schema.
    Namespace,
}

impl Named {
    /// The type whose text is such a name.
    const fn by(self) -> &'static str {
        match self {
            Self::Class => "regclass",
            Self::Type => "regtype",
            Self::Namespace => "regnamespace",
        }
    }
}

impl Parser<'_> {
    /// `name [(type, …)] AS statement` after `PREPARE`.
    pub(super) fn prepare(&mut self) -> Result<Session, SqlError> {
        if self.is_word(0, "transaction") {
            return Err(self.unsupported(Construct::Statement));
        }
        let name = self.name()?;
        let types = if self.eat_symbol(Symbol::Open) {
            let types = self.list(|parser| {
                let text = parser.type_written()?;
                Ok(format!("{text}::regtype::oid"))
            })?;
            self.expect_symbol(Symbol::Close, ")")?;
            Some(format!("SELECT {}", types.join(", ")))
        } else {
            None
        };
        self.expect("as")?;
        let statement = self.rest("a statement")?;
        Ok(Session::Prepare {
            name,
            types,
            statement,
        })
    }

    /// `name [BINARY] [[IN | A]SENSITIVE] [[NO] SCROLL] CURSOR [{WITH | WITHOUT} HOLD] FOR query`
    /// after `DECLARE`.
    pub(super) fn declare(&mut self) -> Result<Session, SqlError> {
        let name = self.name()?;
        if self.is_word(0, "binary") {
            return Err(self.unsupported(Construct::Clause));
        }
        // The rows are kept, so that every cursor goes both ways and sees no change.
        while !self.is_word(0, "cursor") {
            if self.eat("no") {
                self.expect("scroll")?;
            } else {
                self.expect_any(&["insensitive", "asensitive", "scroll"], "CURSOR")?;
            }
        }
        self.expect("cursor")?;
        let held = if self.eat("with") {
            self.expect("hold")?;
            Held::Beyond
        } else {
            if self.eat("without") {
                self.expect("hold")?;
            }
            Held::Within
        };
        self.expect("for")?;
        let query = self.rest("a query")?;
        Ok(Session::Declare { name, held, query })
    }

    /// `[direction] [FROM | IN] name` after `FETCH` or `MOVE`.
    pub(super) fn fetch(&mut self, passed: Passed) -> Result<Session, SqlError> {
        let motion = self.motion()?;
        if !self.eat("from") {
            self.eat("in");
        }
        let name = self.name()?;
        Ok(Session::Fetch {
            name,
            motion,
            passed,
        })
    }

    /// A direction of a cursor, or the next row where none is said. A word that is before the end
    /// is the name of the cursor.
    fn motion(&mut self) -> Result<Motion, SqlError> {
        if matches!(self.kind(1), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
            return Ok(Motion::Rows(1));
        }
        let single = [
            ("next", Motion::Rows(1)),
            ("prior", Motion::Rows(-1)),
            ("first", Motion::To(1)),
            ("last", Motion::To(-1)),
            ("all", Motion::End),
        ];
        if let Some((_, motion)) = single.into_iter().find(|(word, _)| self.eat(word)) {
            return Ok(motion);
        }
        if self.eat("absolute") {
            return self.whole_number().map(Motion::To);
        }
        if self.eat("relative") {
            return self.whole_number().map(Motion::By);
        }
        if self.eat("forward") {
            return Ok(match self.how_far()? {
                None => Motion::End,
                Some(count) => Motion::Rows(count),
            });
        }
        if self.eat("backward") {
            return Ok(match self.how_far()? {
                None => Motion::Beginning,
                Some(count) => Motion::Rows(count.saturating_neg()),
            });
        }
        if self.at_number() {
            return self.whole_number().map(Motion::Rows);
        }
        Ok(Motion::Rows(1))
    }

    /// How many rows are said, one where nothing is; `None` for all.
    fn how_far(&mut self) -> Result<Option<i64>, SqlError> {
        if self.eat("all") {
            Ok(None)
        } else if self.at_number() {
            self.whole_number().map(Some)
        } else {
            Ok(Some(1))
        }
    }

    /// Whether a number comes next.
    fn at_number(&self) -> bool {
        matches!(
            self.kind(0),
            Kind::Number(_) | Kind::Symbol(Symbol::Minus | Symbol::Plus)
        )
    }

    /// All that is left of the statement, which has to be something: `what`.
    pub(super) fn rest(&mut self, what: &'static str) -> Result<String, SqlError> {
        let first = self.next;
        if matches!(self.kind(0), Kind::End) {
            return Err(self.error(what));
        }
        while !matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
            self.bump();
        }
        Ok(self.written_since(first).unwrap_or_default().to_owned())
    }

    /// The name of a type, as a text. Only the host knows which there are.
    fn type_written(&mut self) -> Result<String, SqlError> {
        let first = self.next;
        let mut open = 0_usize;
        while open > 0 || !(self.is_symbol(Symbol::Comma) || self.is_symbol(Symbol::Close)) {
            if matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
                return Err(self.error("a type"));
            }
            if self.is_symbol(Symbol::Open) {
                open = open.saturating_add(1);
            } else if self.is_symbol(Symbol::Close) {
                open = open.saturating_sub(1);
            }
            self.bump();
        }
        if self.next == first {
            return Err(self.error("a type"));
        }
        Ok(self.quoted_since(first))
    }

    /// `name [(value, …)]` after `EXECUTE`.
    pub(super) fn execute(&mut self) -> Result<Session, SqlError> {
        let name = self.name()?;
        let values = if self.eat_symbol(Symbol::Open) {
            let first = self.next;
            let _values = self.list(Self::expr)?;
            let values = self.written_since(first).unwrap_or_default();
            let values = format!("SELECT {values}");
            self.expect_symbol(Symbol::Close, ")")?;
            Some(values)
        } else {
            None
        };
        Ok(Session::Execute { name, values })
    }

    /// The name of a table, as what fails where it is not there.
    pub(super) fn class_there(&mut self) -> Result<String, SqlError> {
        self.there(Named::Class)
    }

    /// `[TABLE] name, … IN ACCESS SHARE MODE [NOWAIT]` after `LOCK`.
    pub(super) fn lock_tables(&mut self) -> Result<Session, SqlError> {
        self.eat("table");
        let tables = self.list(Self::class_there)?;
        let refused = self.unsupported(Construct::Clause);
        let is_shared = ["in", "access", "share", "mode"]
            .into_iter()
            .all(|word| self.eat(word));
        if !is_shared {
            return Err(refused);
        }
        self.eat("nowait");
        let tables = format!("SELECT {}", tables.join(", "));
        Ok(Session::Lock { tables })
    }

    /// Whether `ALTER kind name OWNER TO` comes next.
    pub(super) fn is_of_owner(&self) -> bool {
        self.is_word(0, "alter")
            && (1..=MOST).any(|ahead| {
                let after = ahead.saturating_add(1);
                self.is_word(ahead, "owner") && self.is_word(after, "to")
            })
    }

    /// `kind name OWNER TO role` after `ALTER`.
    pub(super) fn own(&mut self) -> Result<Session, SqlError> {
        let kind = self.owned()?;
        let named = match kind {
            Owned::Table
            | Owned::View
            | Owned::MaterializedView
            | Owned::Sequence
            | Owned::Index => Some(Named::Class),
            Owned::Type => Some(Named::Type),
            Owned::Schema => Some(Named::Namespace),
            Owned::Database => None,
        };
        if self.is_word(0, "if") {
            return Err(self.unsupported(Construct::Clause));
        }
        let of = if let Some(named) = named {
            Some(format!("SELECT {}", self.there(named)?))
        } else {
            let _database = self.name()?;
            None
        };
        self.expect("owner")?;
        self.expect("to")?;
        let is_asking = ["current_user", "current_role", "session_user"]
            .into_iter()
            .any(|role| self.eat(role));
        let owner = if is_asking { None } else { Some(self.name()?) };
        Ok(Session::Own { kind, of, owner })
    }

    /// The kind of what has an owner.
    fn owned(&mut self) -> Result<Owned, SqlError> {
        if self.is_word(0, "materialized") && self.is_word(1, "view") {
            self.bump();
            self.bump();
            return Ok(Owned::MaterializedView);
        }
        let kinds = [
            ("table", Owned::Table),
            ("view", Owned::View),
            ("sequence", Owned::Sequence),
            ("index", Owned::Index),
            ("type", Owned::Type),
            ("domain", Owned::Type),
            ("schema", Owned::Schema),
            ("database", Owned::Database),
        ];
        let found = kinds.into_iter().find(|(word, _)| self.eat(word));
        found
            .map(|(_, kind)| kind)
            .ok_or_else(|| self.unsupported(Construct::Statement))
    }

    /// `[ONLY] [schema.]name`: an expression that is an error where nothing `named` so is there.
    fn there(&mut self, named: Named) -> Result<String, SqlError> {
        if matches!(named, Named::Class) {
            self.eat("only");
        }
        let first = self.next;
        let _first = self.catalog_name()?;
        while self.eat_symbol(Symbol::Dot) {
            let _next = self.catalog_name()?;
        }
        let text = self.quoted_since(first);
        Ok(format!("{text}::{}", named.by()))
    }

    /// What is written from the token `first` to the next one, as a text.
    fn quoted_since(&self, first: usize) -> String {
        let written = self.written_since(first).unwrap_or_default();
        format!("'{}'", written.replace('\'', "''"))
    }
}

/// How far after `ALTER` the word `OWNER` is at most: `MATERIALIZED VIEW ONLY database.schema.name`.
const MOST: usize = 9;
