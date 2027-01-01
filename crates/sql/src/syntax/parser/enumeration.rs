//! Enumerated types: how they are declared, and the names that stand for them.

use std::collections::BTreeSet;

use leaph_gql::ast::{Enumeration, Keyword, ValueType};

use super::{Kind, Parser, Symbol, Type};
use crate::catalog::Namespace;
use crate::error::{Construct, SqlError};
use crate::schema::{AlterType, CreateType, LabelPlace, TypeChange};
use crate::views::Naming;

/// How a type is to be written for it to be one of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spelt {
    /// With its schema.
    Whole,
    /// With or without.
    Either,
}

impl Parser<'_> {
    /// `name AS ENUM ( ['label', …] )`, after `CREATE TYPE`.
    pub(super) fn create_type(&mut self) -> Result<CreateType, SqlError> {
        let name = self.new_name()?.folded;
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
        } else if self.eat("set") {
            self.expect("schema")?;
            TypeChange::Move(self.catalog_name()?.folded)
        } else {
            return Err(self.unsupported(Construct::Clause));
        };
        Ok(AlterType { name, change })
    }

    /// `(source AS target) WITH INOUT [AS ASSIGNMENT | AS IMPLICIT]`, after `CREATE CAST`, between
    /// an enumerated type and a text.
    pub(super) fn create_cast(&mut self) -> Result<AlterType, SqlError> {
        let refused = self.unsupported(Construct::Statement);
        self.expect_symbol(Symbol::Open, "(")?;
        let source = self.postfix_type()?;
        self.expect("as")?;
        let target = self.postfix_type()?;
        self.expect_symbol(Symbol::Close, ")")?;
        let ends = [source, target].map(|end| match end {
            Type::Value(end) => Some(end),
            Type::Domain(_) | Type::Object(_) | Type::Objects(_) => None,
        });
        let ([Some(ValueType::Enumerated(of)), Some(text)]
        | [Some(text), Some(ValueType::Enumerated(of))]) = ends
        else {
            return Err(refused);
        };
        let is_text = matches!(text, ValueType::String { .. } | ValueType::Varchar { .. });
        self.expect("with")?;
        if !is_text || !self.eat("inout") {
            return Err(refused);
        }
        if self.eat("as") && !self.eat("assignment") {
            self.expect("implicit")?;
        }
        Ok(AlterType {
            name: of.name().to_owned(),
            change: TypeChange::Cast,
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

    /// The type that `text` is the name of, if it is `[schema.]name [[]]…` and no more: one that the
    /// host declares, or an array of an enumerated one. `first` is the token that it begins with.
    pub(super) fn declared_type(
        &mut self,
        (text, first): (&str, usize),
        spelt: Spelt,
    ) -> Result<Option<Type>, SqlError> {
        let at = self.tokens.get(first).map_or(self.at(), |token| token.at);
        let mut parser = Parser::new(text, self.views)?;
        let Ok((schema, name)) = parser.graph_and_label() else {
            return Ok(None);
        };
        if schema.is_none() && spelt == Spelt::Whole {
            return Ok(None);
        }
        let Some((name, own)) = self.placed(schema.as_deref(), &name, Naming::There) else {
            // Those of the system are for GQL to read.
            let elsewhere = schema.filter(|schema| Namespace::named(schema).is_none());
            return elsewhere.map_or(Ok(None), |schema| {
                Err(SqlError::NoType {
                    name: format!("{schema}.{}", name.folded),
                    at,
                })
            });
        };
        let name = name.folded;
        if schema.is_none() {
            self.is_bare(first, own);
        }
        let mut dimensions = 0_u8;
        while parser.eat_symbol(Symbol::OpenArray) && parser.eat_symbol(Symbol::CloseArray) {
            dimensions = dimensions.saturating_add(1);
        }
        if !matches!(parser.kind(0), Kind::End) {
            return Ok(None);
        }
        let refused = self.unsupported(Construct::Type);
        let Some(of) = self.views.enumeration(&name) else {
            let Some(domain) = self.views.domain(&name) else {
                let brackets = "[]".repeat(usize::from(dimensions.min(1)));
                let name = name + &brackets;
                return Err(SqlError::NoType { name, at });
            };
            if dimensions > 0 {
                return Err(refused);
            }
            let _new = self.mentions.types.insert(name);
            return self.ruled(domain).map(Some);
        };
        let _new = self.mentions.types.insert(name);
        let one = ValueType::Enumerated(Box::new(of));
        // An array of arrays is of what is in these, as it is in PostgreSQL.
        let of = (0..dimensions).fold(one, |of, _| ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(of),
            max_length: None,
        });
        Ok(Some(Type::Value(of)))
    }
}
