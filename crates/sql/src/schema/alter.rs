//! `ALTER TABLE` and `DROP TABLE`.

use leaph_gql::ast::ValueType;

use super::{Column, ColumnDefault, Constraint, Nullability, OnExisting, OnMissing, Steps};

/// `ALTER TABLE table change, change, …`.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterTable {
    pub(crate) table: String,
    pub(crate) changes: Vec<TableChange>,
}

impl AlterTable {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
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
    /// `SET NOT NULL` or `DROP NOT NULL`.
    Nullability(Nullability),
    /// `SET DEFAULT`, or `DROP DEFAULT` with `None`.
    Default(Option<ColumnDefault>),
    /// `ADD GENERATED … AS IDENTITY`: rows that say nothing of it get the next number of a
    /// sequence of its own from now on.
    Identity(Giving, Steps),
    /// `DROP IDENTITY`: they do no more.
    NoIdentity(OnMissing),
    /// `SET GENERATED …`: whether rows may say another, of one that is an identity.
    Giving(Giving),
    /// `RESTART`: the next number of its sequence is this, or the first again.
    Restart(Option<i64>),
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

/// `DROP TABLE table`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTable {
    pub(crate) table: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropTable {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// What to do when no table has that label.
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

/// What a `DROP` does when constraints of others need what it drops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dependents {
    /// Refuse the statement (`RESTRICT`, the default).
    #[default]
    Refuse,
    /// Drop those too (`CASCADE`).
    Drop,
}
