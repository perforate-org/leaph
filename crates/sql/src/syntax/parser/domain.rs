//! Domains: how they are declared, and the names that stand for them.

use super::{Kind, Parser};
use crate::domain::{Domain, Ruled};
use crate::error::{Construct, SqlError};
use crate::schema::{DropConstraint, Nullability};
use crate::syntax::ast::{AlterDomain, CreateDomain, DomainAction, DomainCheck, Type};

impl Parser<'_> {
    /// `name [AS] type [DEFAULT … | [CONSTRAINT name] {[NOT] NULL | CHECK (…)}] …`, after
    /// `CREATE DOMAIN`.
    pub(super) fn create_domain(&mut self) -> Result<CreateDomain, SqlError> {
        let name = self.new_name()?.folded;
        self.eat("as");
        let refused = self.unsupported(Construct::Type);
        let of = self.stated_type()?;
        let (value_type, over) = match of {
            Type::Value(value_type) => (value_type, None),
            Type::Domain(over) => {
                let over = over.domain();
                (over.value_type().clone(), Some(over.name().to_owned()))
            }
            Type::Object(_) | Type::Objects(_) => return Err(refused),
        };
        let mut domain = CreateDomain {
            name,
            value_type,
            over,
            nullability: Nullability::Nullable,
            default: None,
            checks: Vec::new(),
        };
        loop {
            let named = self.constraint_name()?;
            if self.eat("not") {
                self.expect("null")?;
                domain.nullability = Nullability::NotNull;
            } else if self.eat("null") {
                domain.nullability = Nullability::Nullable;
            } else if self.is_word(0, "check") {
                domain.checks.push(self.domain_check(named)?);
            } else if named.is_some() {
                return Err(self.error("a constraint"));
            } else if self.is_word(0, "default") {
                if domain.default.is_some() {
                    return Err(self.unsupported(Construct::Constraint));
                }
                self.bump();
                domain.default = Some(self.default_value()?);
            } else if self.eat("collate") {
                self.collation()?;
            } else if self.is_any(&["primary", "references", "unique", "generated", "storage"]) {
                return Err(self.unsupported(Construct::Constraint));
            } else {
                return Ok(domain);
            }
        }
    }

    /// `CHECK (…)` of a domain, called `name`.
    fn domain_check(&mut self, name: Option<String>) -> Result<DomainCheck, SqlError> {
        let at = self.at();
        self.expect("check")?;
        let holds = self.formula()?;
        Ok(DomainCheck { at, name, holds })
    }

    /// `name …`, after `ALTER DOMAIN`.
    pub(super) fn alter_domain(&mut self) -> Result<AlterDomain, SqlError> {
        let at = self.at();
        let name = self.own_name()?.folded;
        let Some(domain) = self.views.domain(&name) else {
            return Err(SqlError::NoType { name, at });
        };
        let refused = self.unsupported(Construct::Clause);
        let action = if self.eat("set") {
            if self.eat("default") {
                DomainAction::Default(Some(self.default_value()?))
            } else {
                self.expect("not")?;
                self.expect("null")?;
                DomainAction::Nullability(Nullability::NotNull)
            }
        } else if self.eat("add") {
            let named = self.constraint_name()?;
            if self.eat("not") {
                self.expect("null")?;
                DomainAction::Nullability(Nullability::NotNull)
            } else {
                DomainAction::AddCheck(self.domain_check(named)?)
            }
        } else if self.eat("drop") {
            if self.eat("default") {
                DomainAction::Default(None)
            } else if self.eat("not") {
                self.expect("null")?;
                DomainAction::Nullability(Nullability::Nullable)
            } else {
                self.expect("constraint")?;
                let missing = self.if_exists();
                DomainAction::DropConstraint(DropConstraint {
                    name: self.name()?,
                    missing,
                    dependents: self.dependents(),
                })
            }
        } else {
            return Err(refused);
        };
        Ok(AlterDomain {
            name,
            value_type: domain.value_type().clone(),
            action,
        })
    }

    /// `domain`, whose rules are read.
    pub(super) fn ruled(&mut self, domain: Domain) -> Result<Type, SqlError> {
        let checks = domain.checks().iter();
        let checks = checks.map(|(_, written)| {
            // What one casts to may be another, so that those that are of each other come to an
            // end.
            self.deeper(|outside| {
                let mut parser = Parser::new(written, outside.views)?;
                parser.depth = outside.depth;
                parser.size = outside.size;
                let holds = parser.expr()?;
                if !matches!(parser.kind(0), Kind::End) {
                    return Err(parser.trailing());
                }
                outside.size = parser.size;
                outside.mentions.types.append(&mut parser.mentions.types);
                Ok(holds)
            })
        });
        let checks = checks.collect::<Result<_, _>>()?;
        Ok(Type::Domain(Box::new(Ruled::new(domain, checks))))
    }

    /// The type that ends where what is said of it begins.
    pub(super) fn stated_type(&mut self) -> Result<Type, SqlError> {
        self.type_schema();
        let first = self.next;
        self.past_type();
        if self.next == first {
            return Err(self.error("a type"));
        }
        self.stated(first)
    }
}
