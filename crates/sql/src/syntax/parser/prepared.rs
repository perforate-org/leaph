//! Statements that are prepared by SQL itself, and those that only ask whether something is
//! there, as [`Session`] has them.
//!
//! What needs the types or the values of a host is a query for it to run.

use super::{Kind, Parser, Symbol};
use crate::error::{Construct, SqlError};
use crate::session::{Owned, Session};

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
        let first = self.next;
        if matches!(self.kind(0), Kind::End) {
            return Err(self.error("a statement"));
        }
        while !matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
            self.bump();
        }
        let statement = self.written_since(first).unwrap_or_default().to_owned();
        Ok(Session::Prepare {
            name,
            types,
            statement,
        })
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

    /// `[TABLE] name, … IN ACCESS SHARE MODE [NOWAIT]` after `LOCK`.
    pub(super) fn lock_tables(&mut self) -> Result<Session, SqlError> {
        self.eat("table");
        let tables = self.list(|parser| parser.there(Named::Class))?;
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
