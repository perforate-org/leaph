//! What is done to rows as they are written.

use leaph_gql::ast::Expr;

use super::{Dependents, OnMissing, OnView};

/// The procedure that an upsert calls for a row that the triggers of a table are to see first, where
/// [`PropertySchema::node_reacts_to_insert`] says that there are any. It is given the label of the
/// table and a record of what the row is to have, and gives what they make of that, or no row where
/// one leaves it out. The `INSERT` that says what it gave is not for them to see again.
///
/// [`PropertySchema::node_reacts_to_insert`]: leaph_gql::type_check::PropertySchema::node_reacts_to_insert
pub const BEFORE_INSERT: &str = "before_insert";

/// The record that [`BEFORE_INSERT`] gives.
pub const BEFORE_INSERT_ROW: &str = "made";

/// What is done to a row that a trigger sees to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum TriggerEvent {
    /// `INSERT`
    Insert,
    /// `UPDATE`
    Update,
    /// `DELETE`
    Delete,
}

impl TriggerEvent {
    /// What `TG_OP` is then.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
        }
    }

    /// Whether there is a row then that is this.
    #[must_use]
    pub const fn has(self, version: Version) -> bool {
        !matches!(
            (self, version),
            (Self::Insert, Version::Old) | (Self::Delete, Version::New)
        )
    }
}

/// Which one a row is of the two that an `UPDATE` has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Version {
    /// `OLD`: what is there.
    Old,
    /// `NEW`: what is to be there.
    New,
}

impl Version {
    /// Both.
    pub const ALL: [Self; 2] = [Self::Old, Self::New];

    /// What a trigger calls it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Old => "old",
            Self::New => "new",
        }
    }
}

/// What a trigger makes of one row.
#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    pub(crate) value: Expr,
    pub(crate) reads: Vec<(Version, String)>,
}

impl Reaction {
    /// What reads the `column` of a row that is this `version`, in [`Self::value`].
    #[must_use]
    pub fn variable(version: Version, column: &str) -> String {
        format!("{}.{column}", version.name())
    }

    /// The expression. It is NULL where nothing is to be done to the row, and a record of the
    /// columns that are to have another value, which may be none, where what is done goes on. It
    /// reads each column as the variable that [`Self::variable`] says, and has no parameter,
    /// subquery or aggregate.
    #[must_use]
    pub const fn value(&self) -> &Expr {
        &self.value
    }

    /// The columns that it reads, in order.
    #[must_use]
    pub fn reads(&self) -> &[(Version, String)] {
        &self.reads
    }
}

/// What a trigger does on one event.
#[derive(Clone, Debug, PartialEq)]
pub struct Firing {
    pub(crate) event: TriggerEvent,
    pub(crate) columns: Vec<String>,
    pub(crate) does: Reaction,
}

impl Firing {
    /// The event.
    #[must_use]
    pub const fn event(&self) -> TriggerEvent {
        self.event
    }

    /// The columns of which an `UPDATE` is to say something, or else there is nothing done; any,
    /// if these are none (`UPDATE OF column, …`).
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// What is done.
    #[must_use]
    pub const fn does(&self) -> &Reaction {
        &self.does
    }
}

/// `CREATE [OR REPLACE] TRIGGER name BEFORE event [OR …] ON table FOR EACH ROW [WHEN (…)] EXECUTE
/// FUNCTION function()`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateTrigger {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) firings: Vec<Firing>,
    pub(crate) when: Option<String>,
    pub(crate) function: String,
    pub(crate) arguments: Vec<String>,
    pub(crate) there: OnView,
}

impl CreateTrigger {
    /// The name, which no other of the table has.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The table.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// What it does on each of its events, of which there is at least one.
    #[must_use]
    pub fn firings(&self) -> &[Firing] {
        &self.firings
    }

    /// The condition of the rows that it is about, as it is written.
    #[must_use]
    pub fn when(&self) -> Option<&str> {
        self.when.as_deref()
    }

    /// The function that says what is done.
    #[must_use]
    pub fn function(&self) -> &str {
        &self.function
    }

    /// What that is given, `TG_ARGV`.
    #[must_use]
    pub fn arguments(&self) -> &[String] {
        &self.arguments
    }

    /// What to do when the table has one of that name.
    #[must_use]
    pub const fn there(&self) -> OnView {
        self.there
    }
}

/// `DROP TRIGGER [IF EXISTS] name ON table [CASCADE | RESTRICT]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropTrigger {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropTrigger {
    /// The name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The table.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// What to do if there is no such trigger, or no such table.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when something needs it, as nothing does.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}
