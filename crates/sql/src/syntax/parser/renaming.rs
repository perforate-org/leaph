//! `ALTER … RENAME …`, and `TRUNCATE`.

use super::super::ast::{Rename, RenamedPart, Truncate};
use super::super::lexer::{Kind, Symbol};
use super::Parser;
use crate::error::{Construct, SqlError};
use crate::schema::{Numbering, Relation};

impl Parser<'_> {
    /// Whether `RENAME` comes after `[IF EXISTS] [ONLY] name [*]`.
    pub(super) fn at_renaming(&self) -> bool {
        let mut name = if self.is_word(1, "exists") { 2 } else { 0 };
        // `only` is no name.
        name += usize::from(self.is_word(name, "only"));
        let is_symbol =
            |place, symbol| matches!(self.kind(place), Kind::Symbol(own) if *own == symbol);
        let mut after = if is_symbol(name + 1, Symbol::Dot) {
            name + 3
        } else {
            name + 1
        };
        after += usize::from(is_symbol(after, Symbol::Star));
        self.is_word(after, "rename")
            || self.is_word(after, "set") && self.is_word(after + 1, "schema")
    }

    /// `[IF EXISTS] [ONLY] name [*] RENAME …`, after `ALTER {TABLE | INDEX | SEQUENCE | [MATERIALIZED] VIEW | DOMAIN}`.
    pub(super) fn renaming(&mut self, of: Relation) -> Result<Rename, SqlError> {
        let missing = self.if_exists();
        if of == Relation::Table {
            self.eat("only");
        }
        let name = if of == Relation::Schema {
            self.catalog_name()?
        } else {
            self.own_name()?
        };
        if of == Relation::Table {
            self.eat_symbol(Symbol::Star);
        }
        let refused = self.unsupported(Construct::Clause);
        if of != Relation::Schema && self.eat("set") {
            self.expect("schema")?;
            return Ok(Rename {
                of,
                name,
                missing,
                part: RenamedPart::Schema,
                to: self.catalog_name()?,
            });
        }
        self.expect("rename")?;
        let has_columns = matches!(
            of,
            Relation::Table | Relation::View | Relation::MaterializedView
        );
        let part = if self.is_word(0, "to") {
            RenamedPart::Whole
        } else if matches!(of, Relation::Table | Relation::Domain) && self.eat("constraint") {
            RenamedPart::Constraint(self.catalog_name()?)
        } else if !has_columns {
            return Err(refused);
        } else {
            self.eat("column");
            RenamedPart::Column(self.catalog_name()?)
        };
        self.expect("to")?;
        Ok(Rename {
            of,
            name,
            missing,
            part,
            to: self.catalog_name()?,
        })
    }

    /// `[TABLE] [ONLY] name [*], … [RESTART IDENTITY | CONTINUE IDENTITY] [CASCADE | RESTRICT]`,
    /// after `TRUNCATE`.
    pub(super) fn truncate(&mut self) -> Result<Truncate, SqlError> {
        self.eat("table");
        let tables = self.list(|parser| {
            parser.eat("only");
            let name = parser.own_name()?;
            parser.eat_symbol(Symbol::Star);
            Ok(name)
        })?;
        let numbers = if self.eat("restart") {
            self.expect("identity")?;
            Numbering::Restart
        } else {
            if self.eat("continue") {
                self.expect("identity")?;
            }
            Numbering::Continue
        };
        Ok(Truncate {
            tables,
            numbers,
            dependents: self.dependents(),
        })
    }
}
