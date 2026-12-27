//! Enumerated types: how they are declared, and the names that stand for them.

use std::collections::BTreeSet;

use leaph_gql::ast::{Enumeration, Keyword, ValueType};

use super::{Kind, Parser, Symbol};
use crate::catalog::OWN_SCHEMA;
use crate::error::{Construct, SqlError};
use crate::schema::{AlterType, CreateType, DropType, LabelPlace, TypeChange};

impl Parser<'_> {
    /// `name AS ENUM ( ['label', …] )`, after `CREATE TYPE`.
    pub(super) fn create_type(&mut self) -> Result<CreateType, SqlError> {
        let name = self.own_name()?.folded;
        self.expect("as")?;
        if !self.is_word(0, "enum") {
            return Err(self.unsupported(Construct::Type));
        }
        self.bump();
        self.expect_symbol(Symbol::Open, "(")?;
        let labels = if self.is_symbol(Symbol::Close) {
            Vec::new()
        } else {
            self.list(Self::enum_label)?
        };
        self.expect_symbol(Symbol::Close, ")")?;
        let mut all = BTreeSet::new();
        if let Some(twice) = labels.iter().find(|label| !all.insert(*label)) {
            return Err(SqlError::LabelTwice(twice.clone()));
        }
        Ok(CreateType {
            of: Enumeration::new(name, labels),
        })
    }

    /// `name …`, after `ALTER TYPE`.
    pub(super) fn alter_type(&mut self) -> Result<AlterType, SqlError> {
        let name = self.own_name()?.folded;
        let change = if self.eat("add") {
            self.expect("value")?;
            let existing = self.if_not_exists()?;
            let label = self.enum_label()?;
            let place = if self.eat("before") {
                LabelPlace::Before(self.enum_label()?)
            } else if self.eat("after") {
                LabelPlace::After(self.enum_label()?)
            } else {
                LabelPlace::Last
            };
            TypeChange::Add {
                label,
                existing,
                place,
            }
        } else if self.eat("rename") {
            if self.eat("value") {
                let label = self.enum_label()?;
                self.expect("to")?;
                let to = self.enum_label()?;
                TypeChange::RenameLabel { label, to }
            } else {
                self.expect("to")?;
                TypeChange::Rename(self.catalog_name()?.folded)
            }
        } else {
            return Err(self.unsupported(Construct::Clause));
        };
        Ok(AlterType { name, change })
    }

    /// `[IF EXISTS] name [CASCADE | RESTRICT]`, after `DROP TYPE`.
    pub(super) fn drop_type(&mut self) -> Result<DropType, SqlError> {
        let missing = self.if_exists()?;
        let name = self.own_name()?.folded;
        if self.is_symbol(Symbol::Comma) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(DropType {
            name,
            missing,
            dependents: self.dependents(),
        })
    }

    /// A label of a type: a text in quotes.
    fn enum_label(&mut self) -> Result<String, SqlError> {
        let Kind::Text(text) = self.kind(0).clone() else {
            return Err(self.error("a label in quotes"));
        };
        self.bump();
        Ok(text)
    }

    /// The same of `text` that says that it is of the schema of the host's own.
    pub(super) fn type_of_own_schema(&mut self, text: &str) -> Result<Option<ValueType>, SqlError> {
        let mut parser = Parser::new(text, self.views)?;
        let is_own = parser
            .catalog_name()
            .is_ok_and(|name| name.folded == OWN_SCHEMA)
            && parser.is_symbol(Symbol::Dot);
        if is_own {
            self.declared_type(text)
        } else {
            Ok(None)
        }
    }

    /// The type that `text` is the name of, if it is `[public.]name [[]]…` and no more: one that the
    /// host declares, or an array of it.
    pub(super) fn declared_type(&mut self, text: &str) -> Result<Option<ValueType>, SqlError> {
        let mut parser = Parser::new(text, self.views)?;
        let Ok(name) = parser.own_name() else {
            return Ok(None);
        };
        let name = name.folded;
        let mut dimensions = 0_u8;
        while parser.eat_symbol(Symbol::OpenArray) && parser.eat_symbol(Symbol::CloseArray) {
            dimensions = dimensions.saturating_add(1);
        }
        if !matches!(parser.kind(0), Kind::End) {
            return Ok(None);
        }
        let Some(of) = self.views.enumeration(&name) else {
            return Err(SqlError::NoType(name));
        };
        let _new = self.mentions.types.insert(name);
        let one = ValueType::Enumerated(Box::new(of));
        // An array of arrays is of what is in these, as it is in PostgreSQL.
        Ok(Some((0..dimensions).fold(one, |of, _| ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(of),
            max_length: None,
        })))
    }
}
