//! What the rows of a table keep to beside the types of their columns.

use leaph_gql::ast::Expr;

/// One constraint of a table, as `CREATE TABLE` or `ALTER TABLE … ADD` states it.
#[derive(Clone, Debug, PartialEq)]
pub struct Constraint {
    pub(crate) name: Option<String>,
    pub(crate) rule: Rule,
    pub(crate) checked: Checked,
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
}

/// What the rows of a table keep to.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Rule {
    /// `PRIMARY KEY`: no two rows have the same in all of these columns, and none is null.
    Primary(Vec<String>),
    /// `UNIQUE`: no two rows have the same in all of these columns, unless one is null.
    Unique(Vec<String>),
    /// `FOREIGN KEY`: another row has what is in some columns, unless one is null.
    References(Reference),
    /// `CHECK`: a condition is not false of any row.
    Check(Check),
}

/// A condition that is true or unknown of every row of a table.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub(crate) condition: Expr,
    pub(crate) columns: Vec<String>,
    pub(crate) written: String,
}

impl Check {
    /// The condition. It reads each column of the row as the variable of the column's name, and
    /// has no parameter, subquery or aggregate.
    #[must_use]
    pub const fn condition(&self) -> &Expr {
        &self.condition
    }

    /// The columns that it reads, in the table's order: a change of a row's other columns leaves
    /// it as it was.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The condition as the SQL text has it, to show it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }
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
