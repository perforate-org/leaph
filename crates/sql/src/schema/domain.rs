//! Types that are another type and rules that its values keep to.

use leaph_gql::ast::ValueType;

use super::{ColumnDefault, DropConstraint, Formula, Nullability};

/// `CREATE DOMAIN name AS type …`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateDomain {
    pub(crate) name: String,
    pub(crate) value_type: ValueType,
    pub(crate) over: Option<String>,
    pub(crate) nullability: Nullability,
    pub(crate) default: Option<ColumnDefault>,
    pub(crate) checks: Vec<DomainCheck>,
}

impl CreateDomain {
    /// The name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The type that the values are of in the end, which is no domain.
    #[must_use]
    pub const fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// The domain that it is declared as, if it is one of another: its values keep to the rules of
    /// that as well.
    #[must_use]
    pub fn over(&self) -> Option<&str> {
        self.over.as_deref()
    }

    /// Whether a value may be null.
    #[must_use]
    pub const fn nullability(&self) -> Nullability {
        self.nullability
    }

    /// What a column of it that has no default of its own takes, if anything.
    #[must_use]
    pub const fn default(&self) -> Option<&ColumnDefault> {
        self.default.as_ref()
    }

    /// Its own rules.
    #[must_use]
    pub fn checks(&self) -> &[DomainCheck] {
        &self.checks
    }
}

/// `[CONSTRAINT name] CHECK (…)` of a domain, in which a value is called `VALUE`.
#[derive(Clone, Debug, PartialEq)]
pub struct DomainCheck {
    pub(crate) name: Option<String>,
    pub(crate) holds: Formula,
}

impl DomainCheck {
    /// What the rule is called, if it is said.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// What is not false of any value: one of the variable `value`.
    #[must_use]
    pub const fn holds(&self) -> &Formula {
        &self.holds
    }
}

/// `ALTER DOMAIN name …`, unless it gives another name.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterDomain {
    pub(crate) name: String,
    pub(crate) change: DomainChange,
}

impl AlterDomain {
    /// The name of the domain.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What becomes of it.
    #[must_use]
    pub const fn change(&self) -> &DomainChange {
        &self.change
    }
}

/// What an `ALTER DOMAIN` makes of a domain.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum DomainChange {
    /// `SET DEFAULT …`, or `DROP DEFAULT`
    Default(Option<ColumnDefault>),
    /// `{SET | DROP} NOT NULL`: every value that is kept has to keep to the first.
    Nullability(Nullability),
    /// `ADD [CONSTRAINT name] CHECK (…)`: every value that is kept has to keep to it.
    AddCheck(DomainCheck),
    /// `DROP CONSTRAINT …`
    DropConstraint(DropConstraint),
}
