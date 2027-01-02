//! What is done to rows as they are written.

use std::collections::BTreeSet;

use leaph_gql::ast::{Expr, Statement};

use super::{Dependents, OnMissing, OnView};
use crate::aims::Doing;

/// The procedure that an upsert calls for a row that the triggers of a table are to see first, where
/// [`PropertySchema::node_reacts_to_insert`] says that there are any. It is given the label of the
/// table and a record of what the row is to have, and gives what they make of that, or no row where
/// one leaves it out. The `INSERT` that says what it gave is not for them to see again.
///
/// [`PropertySchema::node_reacts_to_insert`]: leaph_gql::type_check::PropertySchema::node_reacts_to_insert
pub const BEFORE_INSERT: &str = "before_insert";

/// The record that [`BEFORE_INSERT`] gives.
pub const BEFORE_INSERT_ROW: &str = "made";

/// The parameter of each [`Ask::statement`]: the list of the records of the rows that it is for.
pub const TRIGGERED_ROWS: &str = "__rows";

/// The field of each of those that tells it from the others, a number.
pub const TRIGGERED_ROW: &str = "__n";

/// The parameters that a statement may have besides, where [`Series::tables`] says so: the lists of
/// the records of all the rows as they were before the statement, and as it left them.
pub const TRIGGERED_TABLES: [&str; 2] = ["__old_rows", "__new_rows"];

/// When a trigger is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum Timing {
    /// `BEFORE`: before a row is written, which is what the trigger makes of it.
    Before,
    /// `AFTER`: once the statement is over that wrote the rows.
    After,
}

impl Timing {
    /// What `TG_WHEN` is then.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Before => "BEFORE",
            Self::After => "AFTER",
        }
    }
}

/// What a trigger is called for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Level {
    /// `FOR EACH ROW`
    Row,
    /// `FOR EACH STATEMENT`, also for one that wrote no row.
    Statement,
}

impl Level {
    /// What `TG_LEVEL` is then.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Row => "ROW",
            Self::Statement => "STATEMENT",
        }
    }
}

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

/// One expression of what is known of a row: a record of what is known besides from then on.
#[derive(Clone, Debug, PartialEq)]
pub struct Reckoning {
    pub(crate) value: Expr,
    pub(crate) reads: BTreeSet<String>,
}

impl Reckoning {
    /// The expression, which reads each field as the variable of that name, and has no subquery or
    /// aggregate.
    #[must_use]
    pub const fn value(&self) -> &Expr {
        &self.value
    }

    /// The fields that it reads.
    #[must_use]
    pub const fn reads(&self) -> &BTreeSet<String> {
        &self.reads
    }
}

/// What a statement within a trigger does to the graph.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum Act {
    /// Nothing: it reads, and may draw what nobody can tell before.
    Look,
    /// It adds rows to this table, whatever is there.
    Add(String),
    /// Anything else.
    Change,
}

/// A statement within a trigger: it has a list of records as its parameter [`TRIGGERED_ROWS`].
///
/// It gives rows of which the first column is the [number](TRIGGERED_ROW) of the record that they
/// come of, and the others are the values of [`Self::gives`], in order. They are for fields of that
/// record, which are NULL where it gives none; only the first row of each counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub(crate) statement: Statement,
    pub(crate) act: Act,
    pub(crate) path: Option<String>,
    pub(crate) reads: BTreeSet<String>,
    pub(crate) gives: Vec<String>,
    pub(crate) count: Option<String>,
    pub(crate) doings: Vec<Doing>,
}

impl Ask {
    /// The statement. Where it gives nothing it says nothing of the records.
    #[must_use]
    pub const fn statement(&self) -> &Statement {
        &self.statement
    }

    /// What it does.
    #[must_use]
    pub const fn act(&self) -> &Act {
        &self.act
    }

    /// The field that is true in each of the records that it is for, if it is not for all.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// The fields that it reads, and [`TRIGGERED_ROW`] where it gives something.
    #[must_use]
    pub const fn reads(&self) -> &BTreeSet<String> {
        &self.reads
    }

    /// The fields that it gives.
    #[must_use]
    pub fn gives(&self) -> &[String] {
        &self.gives
    }

    /// The field that is how many rows it gave, if anything reads that.
    #[must_use]
    pub fn count(&self) -> Option<&str> {
        self.count.as_deref()
    }

    /// What it does to which tables, be there rows that it does that to or none.
    #[must_use]
    pub fn doings(&self) -> &[Doing] {
        &self.doings
    }
}

/// One of the things that a trigger does one after the other.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "there is no fourth")]
pub enum Stage {
    /// Something is computed of what is known of the row alone.
    Reckon(Reckoning),
    /// The graph is asked or changed.
    Ask(Box<Ask>),
    /// Some are done again and again.
    Loop(Turns),
}

/// Stages that are done again and again for what is known of a row, for as long as one of the
/// fields of that is true before.
#[derive(Clone, Debug, PartialEq)]
pub struct Turns {
    pub(crate) again: String,
    pub(crate) stages: Vec<Stage>,
}

impl Turns {
    /// The field.
    #[must_use]
    pub fn again(&self) -> &str {
        &self.again
    }

    /// The stages, each of which sees what the one before it did, and the first what the last did
    /// in the turn before.
    #[must_use]
    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }
}

/// What a trigger does once a statement is over, for each of the rows or once: what is known is a
/// record, whose fields are at first the columns that [`Self::reads`] says, each called as
/// [`Reaction::variable`] has it, and to which each stage adds.
///
/// Each stage sees what the one before it did. What SQL means is that all of them are done for a
/// row before the next row has its turn, in the order in which those were written.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub(crate) when: Option<Reckoning>,
    pub(crate) stages: Vec<Stage>,
    pub(crate) reads: Vec<(Version, String)>,
    pub(crate) tables: Vec<Version>,
    pub(crate) looks_at: BTreeSet<String>,
}

impl Series {
    /// The condition of the rows that it is about, if it is not about all: true for those.
    #[must_use]
    pub const fn when(&self) -> Option<&Reckoning> {
        self.when.as_ref()
    }

    /// What it does.
    #[must_use]
    pub fn stages(&self) -> &[Stage] {
        &self.stages
    }

    /// The columns that it reads, its condition too, in order.
    #[must_use]
    pub fn reads(&self) -> &[(Version, String)] {
        &self.reads
    }

    /// Which of [`TRIGGERED_TABLES`] its statements read, each record of which has a field for every
    /// column of the table, called as that is.
    #[must_use]
    pub fn tables(&self) -> &[Version] {
        &self.tables
    }

    /// The tables of the host that it reads, and those of which it changes rows that are there.
    #[must_use]
    pub const fn looks_at(&self) -> &BTreeSet<String> {
        &self.looks_at
    }
}

/// What a trigger does when it is called.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum Does {
    /// It makes something of a row [before](Timing::Before) that is written.
    Row(Reaction),
    /// It does this [afterwards](Timing::After).
    Series(Box<Series>),
}

/// What a trigger does on one event.
#[derive(Clone, Debug, PartialEq)]
pub struct Firing {
    pub(crate) event: TriggerEvent,
    pub(crate) columns: Vec<String>,
    pub(crate) does: Does,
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
    pub const fn does(&self) -> &Does {
        &self.does
    }
}

/// `CREATE [OR REPLACE] TRIGGER name {BEFORE | AFTER} event [OR …] ON table [REFERENCING …]
/// FOR EACH {ROW | STATEMENT} [WHEN (…)] EXECUTE FUNCTION function()`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateTrigger {
    pub(crate) name: String,
    pub(crate) table: String,
    pub(crate) timing: Timing,
    pub(crate) level: Level,
    pub(crate) tables: [Option<String>; 2],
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

    /// When it is called.
    #[must_use]
    pub const fn timing(&self) -> Timing {
        self.timing
    }

    /// What it is called for.
    #[must_use]
    pub const fn level(&self) -> Level {
        self.level
    }

    /// What it calls the table of all the rows that are this `version`, if anything (`REFERENCING
    /// {OLD | NEW} TABLE AS name`).
    #[must_use]
    pub fn table_of(&self, version: Version) -> Option<&str> {
        let [old, new] = &self.tables;
        match version {
            Version::Old => old.as_deref(),
            Version::New => new.as_deref(),
        }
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
