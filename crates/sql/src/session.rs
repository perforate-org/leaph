//! Statements about a session rather than its data: `BEGIN`, `COMMIT`, `SET` and their kin.
//!
//! They mean nothing to a planner. A host that serves SQL to clients that hold a connection
//! reads each statement with [`Session::of`] first, and with [`crate::Parsed`] when it is none.

mod block;
mod conditions;

use std::fmt;

use leaph_gql::ast::ValueType;

pub(crate) use self::block::Caught;
pub use self::block::{Block, Handler, Level, Step};
use crate::catalog::ColumnType;
use crate::syntax;
use crate::{SqlError, Term};

/// What follows a transaction that ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "there is one more or there is none"
)]
pub enum Next {
    /// Nothing, as `AND NO CHAIN` says too.
    Nothing,
    /// Another transaction that may do the same, for `AND CHAIN`.
    Alike,
}

/// What is to be as it was when the connection began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum Discarded {
    /// All of it.
    All,
    /// The plans that are kept.
    Plans,
    /// What is known of the numbers that sequences gave.
    Sequences,
    /// The tables that are for the connection only.
    Temporary,
}

/// A statement about a session.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Session {
    /// `BEGIN` or `START TRANSACTION`.
    Begin(Access),
    /// `SET TRANSACTION`, of the one that is open.
    Transaction(Access),
    /// `SET SESSION CHARACTERISTICS AS TRANSACTION`, of those that follow.
    Transactions(Access),
    /// `COMMIT` or `END`.
    Commit(Next),
    /// `ROLLBACK` or `ABORT`.
    Rollback(Next),
    /// `SAVEPOINT name`.
    Savepoint(String),
    /// `ROLLBACK TO [SAVEPOINT] name`.
    RollbackTo(String),
    /// `RELEASE [SAVEPOINT] name`.
    Release(String),
    /// `SET [SESSION | LOCAL] name = value`.
    Set {
        /// The setting, in lower case.
        name: String,
        /// Its value; `None` for `DEFAULT`.
        value: Option<String>,
        /// How long it has it: for the transaction only, as `LOCAL` says.
        term: Term,
    },
    /// `RESET name`, or all of them without one.
    Reset(Option<String>),
    /// `SHOW name`.
    Show(String),
    /// `DISCARD …`.
    Discard(Discarded),
    /// `DEALLOCATE name`, or all of them without one.
    Deallocate(Option<String>),
    /// `PREPARE name [(type, …)] AS statement`.
    Prepare {
        /// What [`Self::Execute`] calls it.
        name: String,
        /// A query whose one row has the `oid` of each type that a parameter is said to be of, in
        /// their order; none where none is.
        types: Option<String>,
        /// The statement.
        statement: String,
    },
    /// `EXECUTE name [(value, …)]`, of what was prepared.
    Execute {
        /// What it is called.
        name: String,
        /// A query whose one row has the values of its parameters, in their order; none where none
        /// is given.
        values: Option<String>,
    },
    /// `LOCK [TABLE] name, … IN ACCESS SHARE MODE [NOWAIT]`: that they stay what they are, which
    /// they do for a transaction that reads them as of one moment. The other modes keep others
    /// from the rows, and are not read.
    Lock {
        /// A query that fails where one of them is not there.
        tables: String,
    },
    /// `SET CONSTRAINTS name, … DEFERRED`, or of all of them without one, in the transaction that
    /// is open.
    Constraints {
        /// Each with its schema, where it is said.
        named: Option<Vec<(Option<String>, String)>>,
        /// When they are checked from here on. Those that waited are at once, where that is each.
        checked: Heeded,
    },
    /// `ANALYZE` or `VACUUM`, which looks after what is stored and changes no row.
    Tend {
        /// Which of them.
        kind: Tending,
        /// A query that fails where one of the tables is not there; none where none is named.
        tables: Option<String>,
    },
    /// `ALTER kind name OWNER TO role`.
    Own {
        /// What it is.
        kind: Owned,
        /// A query that fails where what it is of is not there; none for a database.
        of: Option<String>,
        /// Whose it is to be; none for whoever asks, as `CURRENT_USER` says.
        owner: Option<String>,
    },
    /// `DECLARE name CURSOR FOR query`: the rows of the query, kept for [`Self::Fetch`].
    Declare {
        /// What it is called.
        name: String,
        /// Until when it is kept.
        held: Held,
        /// The query.
        query: String,
    },
    /// `FETCH … FROM name` or `MOVE … FROM name`, of a cursor.
    Fetch {
        /// What it is called.
        name: String,
        /// Where to.
        motion: Motion,
        /// Whether the rows on the way are sent.
        passed: Passed,
    },
    /// `CLOSE name`, of a cursor, or all of them without one.
    Close(Option<String>),
    /// `NOTIFY channel [, 'payload']`
    Notify {
        /// Whom to tell.
        channel: String,
        /// What to tell them: an empty text where nothing is said.
        payload: String,
    },
    /// `EXPLAIN [(option, …)] statement`: how the statement is answered.
    Explain {
        /// Whether it is answered, to tell of that.
        outcome: Outcome,
        /// How the plan is written.
        format: PlanFormat,
        /// The statement.
        statement: String,
    },
    /// `DO 'BEGIN … END'`
    Do(Block),
    /// `CREATE EXTENSION name`: that what PostgreSQL has in one of that name is there.
    Extend(String),
    /// `LISTEN channel`
    Listen(String),
    /// `UNLISTEN name`, or all of them without one.
    Unlisten(Option<String>),
}

/// When a constraint that may wait is checked in a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Heeded {
    /// At the end of each statement: `IMMEDIATE`.
    Each,
    /// At the end of the transaction: `DEFERRED`.
    Commit,
}

/// A statement that looks after what is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Tending {
    /// `ANALYZE`, which counts what a planner goes by.
    Analyze,
    /// `VACUUM`, which lets go of what no one reads any more. No transaction may be open.
    Vacuum,
    /// `REINDEX`, which makes what an index has again.
    Reindex,
}

/// What `EXPLAIN` tells of a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Outcome {
    /// What is expected of it, without doing it.
    Expected,
    /// What came of it as well, once it is done: `ANALYZE`.
    Actual,
}

/// How `EXPLAIN` writes a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlanFormat {
    /// A row of text for each line.
    Text,
    /// One JSON document.
    Json,
}

/// Until when a cursor is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Held {
    /// Until the transaction ends that declares it.
    Within,
    /// Until it is closed, once that transaction has committed: `WITH HOLD`.
    Beyond,
}

/// What becomes of the rows that a cursor passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Passed {
    /// They are sent: `FETCH`.
    Sent,
    /// They are counted: `MOVE`.
    Counted,
}

/// Where a cursor goes from the row that it is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no other")]
pub enum Motion {
    /// Past so many rows, or back where it is less than none. None at all is the row that it is at.
    Rows(i64),
    /// Past all that are left.
    End,
    /// Back past all that were before.
    Beginning,
    /// To the row of this number, from the last where it is less than none, or before the first.
    To(i64),
    /// To the row that is so many further, and past none between.
    By(i64),
}

/// What has an owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Owned {
    /// A table.
    Table,
    /// A view.
    View,
    /// A view whose rows are kept.
    MaterializedView,
    /// A sequence.
    Sequence,
    /// An index.
    Index,
    /// A type.
    Type,
    /// A schema.
    Schema,
    /// The database.
    Database,
}

impl fmt::Display for Owned {
    /// As a statement has it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Table => "TABLE",
            Self::View => "VIEW",
            Self::MaterializedView => "MATERIALIZED VIEW",
            Self::Sequence => "SEQUENCE",
            Self::Index => "INDEX",
            Self::Type => "TYPE",
            Self::Schema => "SCHEMA",
            Self::Database => "DATABASE",
        })
    }
}

/// What a statement asks of the host and the connection, which the host answers: the lowered
/// statement reads each as a parameter of a name that no `$` in SQL can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Setting {
    /// `version()`: what the host is, and which version of it.
    Version,
    /// `current_database()`, or `current_catalog`: the database that the client is connected to.
    Database,
    /// `current_schema()`: the schema whose tables need no other name than their own.
    Schema,
    /// `current_schemas(…)`: all the schemas that a name is looked for in which does not say its
    /// own, but for those of the system that nobody named.
    Schemas,
    /// `pg_backend_pid()`: the number that the client was told of its connection.
    Backend,
    /// `inet_client_addr()`: where the client is.
    Client,
    /// `inet_client_port()`
    ClientPort,
    /// `inet_server_addr()`: where the client found the host.
    Server,
    /// `inet_server_port()`
    ServerPort,
    /// `get_current_ts_config()`: the language that a text is searched in where none is said.
    Search,
}

impl Setting {
    /// All of them.
    pub const ALL: [Self; 10] = [
        Self::Version,
        Self::Database,
        Self::Schema,
        Self::Schemas,
        Self::Backend,
        Self::Client,
        Self::ClientPort,
        Self::Server,
        Self::ServerPort,
        Self::Search,
    ];

    /// What the function called `name` (already folded) asks for that takes no arguments.
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "version" => Self::Version,
            "current_database" | "current_catalog" => Self::Database,
            "current_schema" => Self::Schema,
            "pg_backend_pid" => Self::Backend,
            "inet_client_addr" => Self::Client,
            "inet_client_port" => Self::ClientPort,
            "inet_server_addr" => Self::Server,
            "inet_server_port" => Self::ServerPort,
            "get_current_ts_config" => Self::Search,
            _ => return None,
        })
    }

    /// The parameter that a host is to give a statement for it: a list of texts for
    /// [`Self::Schemas`], and one of the [type](Self::value_type) of it otherwise, or NULL.
    #[must_use]
    pub const fn parameter(self) -> &'static str {
        match self {
            Self::Version => "session.version",
            Self::Database => "session.database",
            Self::Schema => "session.schema",
            Self::Schemas => "session.schemas",
            Self::Backend => "session.backend",
            Self::Client => "session.client",
            Self::ClientPort => "session.client.port",
            Self::Server => "session.server",
            Self::ServerPort => "session.server.port",
            Self::Search => "session.search",
        }
    }

    /// The type of what the function gives that asks for it.
    #[must_use]
    pub fn value_type(self) -> ValueType {
        let column = match self {
            Self::Version | Self::Database | Self::Schema | Self::Search => ColumnType::Text,
            Self::Schemas => ColumnType::Names,
            Self::Backend | Self::ClientPort | Self::ServerPort => ColumnType::Int4,
            Self::Client | Self::Server => ColumnType::Address,
        };
        column.value_type()
    }
}

/// What a transaction may do, as its modes say. Those of isolation are left out: a host gives
/// one that is at least as strong, or says that it does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Access {
    /// It is not said.
    #[default]
    Unsaid,
    /// `READ WRITE`
    ReadWrite,
    /// `READ ONLY`
    ReadOnly,
}

impl Session {
    /// The statement about a session that `sql` is, or `None` when it is another statement.
    ///
    /// # Errors
    ///
    /// [`SqlError::Syntax`] and [`SqlError::Unsupported`], for one that begins as such a
    /// statement does and goes on otherwise.
    pub fn of(sql: &str) -> Result<Option<Self>, SqlError> {
        syntax::session(sql)
    }
}

/// How many tokens `sql` has, up to where it stops being SQL.
///
/// It keeps none of them, so it takes no memory to speak of: a host that bounds the memory of what
/// it is asked can tell by it, before it reads a text, how much that will take.
#[must_use]
pub fn count(sql: &str) -> usize {
    syntax::count(sql)
}

/// The statements of `sql`, each as it is written there, with the semicolon that ends it.
///
/// # Errors
///
/// [`SqlError::Syntax`] when a literal or a quoted name does not end.
pub fn split(sql: &str) -> Result<Vec<&str>, SqlError> {
    syntax::split(sql)
}
