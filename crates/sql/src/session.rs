//! Statements about a session rather than its data: `BEGIN`, `COMMIT`, `SET` and their kin.
//!
//! They mean nothing to a planner. A host that serves SQL to clients that hold a connection
//! reads each statement with [`Session::of`] first, and with [`crate::Parsed`] when it is none.

use crate::SqlError;
use crate::syntax;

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
    Commit,
    /// `ROLLBACK` or `ABORT`.
    Rollback,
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
    },
    /// `RESET name`, or all of them without one.
    Reset(Option<String>),
    /// `SHOW name`.
    Show(String),
    /// `DISCARD …`.
    Discard,
    /// `DEALLOCATE name`, or all of them without one.
    Deallocate(Option<String>),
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

/// The statements of `sql`, each as it is written there, without the semicolons between them.
///
/// # Errors
///
/// [`SqlError::Syntax`] when a literal or a quoted name does not end.
pub fn split(sql: &str) -> Result<Vec<&str>, SqlError> {
    syntax::split(sql)
}
