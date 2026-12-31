//! `ALTER TABLE` and `DROP TABLE`.

use leaph_gql::ast::ValueType;

use super::{
    Column, ColumnDefault, Constraint, Dependents, Formula, Nullability, OnExisting, OnMissing,
    Recount, Steps,
};

/// `ALTER TABLE table change, change, …`.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterTable {
    pub(crate) table: String,
    pub(crate) missing: OnMissing,
    pub(crate) changes: Vec<TableChange>,
}

impl AlterTable {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// What to do when there is none.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What is changed, in order: all of it, or nothing.
    #[must_use]
    pub fn changes(&self) -> &[TableChange] {
        &self.changes
    }
}

/// One change to a table.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum TableChange {
    /// `ADD COLUMN`: declare one more column.
    AddColumn(AddColumn),
    /// `DROP COLUMN`: stop declaring a column.
    DropColumn(DropColumn),
    /// `ADD [CONSTRAINT name] …`.
    AddConstraint(Constraint),
    /// `DROP CONSTRAINT`.
    DropConstraint(DropConstraint),
    /// `VALIDATE CONSTRAINT name`: have it bind every row, once each was found to keep to it.
    ValidateConstraint(String),
    /// `ADD [CONSTRAINT name] {PRIMARY KEY | UNIQUE} USING INDEX index`.
    AdoptIndex(AdoptIndex),
    /// `ALTER COLUMN`: declare something else of a column.
    AlterColumn(AlterColumn),
}

/// `ADD COLUMN column`.
#[derive(Clone, Debug, PartialEq)]
pub struct AddColumn {
    pub(crate) column: Column,
    pub(crate) constraints: Vec<Constraint>,
    pub(crate) existing: OnExisting,
}

impl AddColumn {
    /// The column declared.
    #[must_use]
    pub const fn column(&self) -> &Column {
        &self.column
    }

    /// What its values keep to: each names the one column.
    #[must_use]
    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    /// What to do when the table declares it already.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }
}

/// `DROP COLUMN column`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropColumn {
    pub(crate) column: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropColumn {
    /// The column no longer declared.
    #[must_use]
    pub fn column(&self) -> &str {
        &self.column
    }

    /// What to do when the table declares no such column.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when the constraints of others need it.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}

/// `ADD [CONSTRAINT name] {PRIMARY KEY | UNIQUE} USING INDEX index`: a key of the columns of a
/// unique index that is there, which is called as the key from then on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoptIndex {
    pub(crate) name: Option<String>,
    pub(crate) index: String,
    pub(crate) key: Adopted,
}

/// The key that an index comes to be of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Adopted {
    /// `PRIMARY KEY`
    Primary,
    /// `UNIQUE`
    Unique,
}

impl AdoptIndex {
    /// The name of the key, unless it goes by that of the index.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The name of the index.
    #[must_use]
    pub fn index(&self) -> &str {
        &self.index
    }

    /// The key that it is to be of.
    #[must_use]
    pub const fn key(&self) -> Adopted {
        self.key
    }
}

/// `DROP CONSTRAINT name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropConstraint {
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropConstraint {
    /// The name of the constraint.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when the table has none of that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when the constraints of others need it.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}

/// `ALTER COLUMN column …`.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterColumn {
    pub(crate) column: String,
    pub(crate) said: ColumnChange,
}

impl AlterColumn {
    /// The column.
    #[must_use]
    pub fn column(&self) -> &str {
        &self.column
    }

    /// What is declared of it from now on.
    #[must_use]
    pub const fn said(&self) -> &ColumnChange {
        &self.said
    }
}

/// What is declared of a column that is there.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ColumnChange {
    /// `TYPE`: its values are of this type, and those there are cast to it.
    Type(ValueType),
    /// `TYPE` of a domain: they are of the type below it as well, and keep to its rules.
    Domain {
        /// The domain.
        name: String,
        /// The type below it.
        value_type: ValueType,
    },
    /// `TYPE … USING`: its values are of this type, and each row there has the one that is worked
    /// out of what the row has now, cast to the type.
    Work {
        /// The type.
        value_type: ValueType,
        /// The domain that it is the type below, if it is of one.
        domain: Option<String>,
        /// The value.
        by: Box<Formula>,
    },
    /// `SET NOT NULL` or `DROP NOT NULL`.
    Nullability(Nullability),
    /// `SET DEFAULT`, or `DROP DEFAULT` with `None`.
    Default(Option<ColumnDefault>),
    /// `ADD GENERATED … AS IDENTITY`: rows that say nothing of it get the next number of a
    /// sequence of its own from now on, which is called this where `SEQUENCE NAME` says so.
    Identity(Giving, Steps, Option<String>),
    /// `DROP IDENTITY`: they do no more.
    NoIdentity(OnMissing),
    /// `SET GENERATED …`: whether rows may say another, of one that is an identity.
    Giving(Giving),
    /// `RESTART`: the next number of its sequence is this, or the first again.
    Restart(Option<i64>),
    /// `SET` and what is said of how its sequence counts, with `RESTART` if that is said as well.
    Count(Recount),
}

/// Whether a row may say what an identity column is to have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Giving {
    /// It may: `BY DEFAULT`.
    ByDefault,
    /// It may not: `ALWAYS`.
    Always,
}
