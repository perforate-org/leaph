//! What the rows of a table keep to beside the types of their columns.

use super::{Formula, Nulls};

/// One constraint of a table, as `CREATE TABLE` or `ALTER TABLE … ADD` states it.
#[derive(Clone, Debug, PartialEq)]
pub struct Constraint {
    pub(crate) name: Option<String>,
    pub(crate) rule: Rule,
    pub(crate) included: Vec<String>,
    pub(crate) checked: Checked,
    pub(crate) binds: Binding,
}

impl Constraint {
    /// The name, unless the host is to give one.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// What the rows keep to.
    #[must_use]
    pub const fn rule(&self) -> &Rule {
        &self.rule
    }

    /// When they have to.
    #[must_use]
    pub const fn checked(&self) -> Checked {
        self.checked
    }

    /// The columns that `INCLUDE` has the index of a key keep beside those of it, which do not
    /// have to differ.
    #[must_use]
    pub fn included(&self) -> &[String] {
        &self.included
    }

    /// Which rows have to.
    #[must_use]
    pub const fn binds(&self) -> Binding {
        self.binds
    }
}

/// What the rows of a table keep to.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Rule {
    /// `PRIMARY KEY`: no two rows have the same in all of these columns, and none is null.
    Primary(Vec<String>),
    /// `UNIQUE`: no two rows have the same in all of these columns, unless one is null
    /// and those are distinct.
    Unique(Vec<String>, Nulls),
    /// `FOREIGN KEY`: another row has what is in some columns, unless one is null.
    References(Reference),
    /// `CHECK`: a condition is true or unknown of every row.
    Check(Formula),
}

/// The columns of a table that name rows of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub(crate) columns: Vec<String>,
    pub(crate) table: String,
    pub(crate) keys: Vec<String>,
    pub(crate) on_delete: Action,
    pub(crate) on_update: Action,
}

impl Reference {
    /// The columns.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The label of the rows that they name.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The columns of those rows, one for each, or none for their primary key.
    #[must_use]
    pub fn keys(&self) -> &[String] {
        &self.keys
    }

    /// What becomes of a row when the one that it names is deleted.
    #[must_use]
    pub const fn on_delete(&self) -> Action {
        self.on_delete
    }

    /// What becomes of a row when the one that it names gets another key.
    #[must_use]
    pub const fn on_update(&self) -> Action {
        self.on_update
    }
}

/// What becomes of a row that names one which goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// `NO ACTION`: the change is refused if the row still names it once the constraint is
    /// checked (the default).
    #[default]
    Refuse,
    /// `RESTRICT`: the change is refused at once.
    Restrict,
    /// `CASCADE`: the same is done to the row.
    Cascade,
    /// `SET NULL`: its columns are null.
    Null,
    /// `SET DEFAULT`: its columns have their defaults.
    Default,
}

/// When a constraint is checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Checked {
    /// At the end of each statement (`NOT DEFERRABLE`, the default).
    #[default]
    Each,
    /// The same, unless the transaction asks for later (`DEFERRABLE INITIALLY IMMEDIATE`).
    EachUnlessDeferred,
    /// At the end of the transaction (`DEFERRABLE INITIALLY DEFERRED`).
    Commit,
}

/// Which rows a constraint binds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Binding {
    /// Every one: those that the table has are looked at when it is declared.
    #[default]
    All,
    /// Those written from then on, until `VALIDATE CONSTRAINT` looks at the others (`NOT VALID`).
    Written,
}
