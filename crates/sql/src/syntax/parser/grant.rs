//! `GRANT` and `REVOKE`.

use super::Parser;
use crate::catalog::OWN_SCHEMA;
use crate::error::{Construct, SqlError};
use crate::granting::{Action, Grantee};

use crate::syntax::ast::{Grant, GrantOn, Name, PrivilegeDef, TableRef, TableSource};
use crate::syntax::lexer::Symbol;

/// Words for whoever asks, who grants themselves nothing.
const ONESELF: &[&str] = &["current_role", "current_user", "session_user"];

impl Parser<'_> {
    /// `GRANT privilege, … ON … TO grantee, …`.
    pub(super) fn grant(&mut self) -> Result<Grant, SqlError> {
        self.expect("grant")?;
        let privileges = self.privileges()?;
        let on = self.grant_on()?;
        self.expect("to")?;
        let whom = self.list(Self::grantee)?;
        self.no_grantor()?;
        if self.is_word(0, "with") {
            // Whoever is granted something cannot grant it on.
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(Grant {
            action: Action::Grant,
            privileges,
            on,
            whom,
        })
    }

    /// `REVOKE privilege, … ON … FROM grantee, … [CASCADE | RESTRICT]`.
    pub(super) fn revoke(&mut self) -> Result<Grant, SqlError> {
        self.expect("revoke")?;
        if self.is_word(0, "grant") {
            return Err(self.unsupported(Construct::Clause));
        }
        let privileges = self.privileges()?;
        let on = self.grant_on()?;
        self.expect("from")?;
        let whom = self.list(Self::grantee)?;
        self.no_grantor()?;
        // Nothing depends on a grant, as nobody grants on what they were granted.
        let _depending = self.eat("cascade") || self.eat("restrict");
        Ok(Grant {
            action: Action::Revoke,
            privileges,
            on,
            whom,
        })
    }

    fn no_grantor(&self) -> Result<(), SqlError> {
        if self.is_word(0, "granted") {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(())
    }

    /// `ALL [PRIVILEGES] [(column, …)]`, or `privilege [(column, …)], …`.
    fn privileges(&mut self) -> Result<Vec<PrivilegeDef>, SqlError> {
        if self.eat("all") {
            let _said = self.eat("privileges");
            return Ok(vec![PrivilegeDef::All(self.of_columns()?)]);
        }
        self.list(|parser| {
            Ok(if parser.eat("select") {
                PrivilegeDef::Select(parser.of_columns()?)
            } else if parser.eat("insert") {
                PrivilegeDef::Insert(parser.of_columns()?)
            } else if parser.eat("update") {
                PrivilegeDef::Update(parser.of_columns()?)
            } else if parser.eat("delete") {
                PrivilegeDef::Delete
            } else {
                // Those of other objects, and roles, which are granted without `ON`.
                return Err(parser.unsupported(Construct::Privilege));
            })
        })
    }

    /// `(column, …)`, or nothing.
    fn of_columns(&mut self) -> Result<Vec<Name>, SqlError> {
        if self.is_symbol(Symbol::Open) {
            self.columns()
        } else {
            Ok(Vec::new())
        }
    }

    /// `ON [TABLE] name, … [WHERE condition]` or `ON ALL TABLES IN SCHEMA public`.
    fn grant_on(&mut self) -> Result<GrantOn, SqlError> {
        self.expect("on")?;
        let refused = self.unsupported(Construct::Privilege);
        if self.eat("all") {
            if !self.eat("tables") {
                return Err(refused);
            }
            self.expect("in")?;
            self.expect("schema")?;
            if self.catalog_name()?.folded != OWN_SCHEMA {
                return Err(refused);
            }
            return Ok(GrantOn::All);
        }
        let _said = self.eat("table");
        let tables = self.list(|parser| {
            let at = parser.at();
            let first = parser.catalog_name()?;
            let (graph, label) = if parser.eat_symbol(Symbol::Dot) {
                (Some(first.folded), parser.catalog_name()?)
            } else {
                (None, first)
            };
            Ok(TableRef {
                at,
                source: TableSource::Named {
                    graph,
                    label,
                    known: None,
                },
                alias: None,
            })
        })?;
        if !self.is_any(&["where", "to", "from"]) && !self.is_symbol(Symbol::Comma) {
            // `ON SCHEMA public`, `ON FUNCTION …` and the like.
            return Err(refused);
        }
        let condition = self.eat("where").then(|| self.expr()).transpose()?;
        Ok(GrantOn::Tables(tables, condition))
    }

    /// `PUBLIC`, or a name.
    fn grantee(&mut self) -> Result<Grantee, SqlError> {
        if self.is_any(ONESELF) {
            return Err(self.unsupported(Construct::Clause));
        }
        if self.eat("public") {
            return Ok(Grantee::Public);
        }
        Ok(Grantee::Named(self.catalog_name()?.folded))
    }
}
