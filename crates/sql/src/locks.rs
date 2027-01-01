//! The locks that a statement takes and gives back by the advisory functions of PostgreSQL.

/// What a statement asks of the locks that applications agree on, by a call of
/// `pg_advisory_lock` or one of its like. The host sees to it before it asks the statement, which
/// reads what came of it as a parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lock {
    /// The parameter that the host is to give the statement: for [`Turn::Waits`] and
    /// [`LockAct::ReleaseAll`] an empty text, and else whether it was done, as a truth value.
    pub parameter: String,
    /// What to do.
    pub act: LockAct,
    /// The query whose one row names the lock, by one BIGINT or by two INTEGERs, which are never
    /// the same lock; empty for [`LockAct::ReleaseAll`]. It takes the parameters of the statement.
    /// Where one of its columns is NULL nothing is done, and the parameter is NULL.
    pub keys: String,
}

/// What is done with a lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LockAct {
    /// It is taken.
    Take {
        /// Beside whom.
        hold: Hold,
        /// Until when.
        term: Term,
        /// What if somebody else has it.
        turn: Turn,
    },
    /// One that the connection holds is given back, once.
    Release(Hold),
    /// All that it holds of [`Term::Connection`] are.
    ReleaseAll,
}

/// Who may hold a lock at the same time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Hold {
    /// One connection.
    Exclusive,
    /// All that hold it so.
    Shared,
}

/// How long a lock is held, or a setting has the value that it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Term {
    /// Until it is given back or set again, or the connection ends.
    Connection,
    /// Until the transaction ends, however it does.
    Transaction,
}

/// What a statement does that finds a lock taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Turn {
    /// It waits.
    Waits,
    /// It says so.
    Tries,
}

impl LockAct {
    /// What a call of `name`, in lower case, does.
    pub(crate) fn named(name: &str) -> Option<Self> {
        let take = |hold, term, turn| Some(Self::Take { hold, term, turn });
        match name {
            "pg_advisory_lock" => take(Hold::Exclusive, Term::Connection, Turn::Waits),
            "pg_advisory_lock_shared" => take(Hold::Shared, Term::Connection, Turn::Waits),
            "pg_try_advisory_lock" => take(Hold::Exclusive, Term::Connection, Turn::Tries),
            "pg_try_advisory_lock_shared" => take(Hold::Shared, Term::Connection, Turn::Tries),
            "pg_advisory_xact_lock" => take(Hold::Exclusive, Term::Transaction, Turn::Waits),
            "pg_advisory_xact_lock_shared" => take(Hold::Shared, Term::Transaction, Turn::Waits),
            "pg_try_advisory_xact_lock" => take(Hold::Exclusive, Term::Transaction, Turn::Tries),
            "pg_try_advisory_xact_lock_shared" => {
                take(Hold::Shared, Term::Transaction, Turn::Tries)
            }
            "pg_advisory_unlock" => Some(Self::Release(Hold::Exclusive)),
            "pg_advisory_unlock_shared" => Some(Self::Release(Hold::Shared)),
            "pg_advisory_unlock_all" => Some(Self::ReleaseAll),
            _ => None,
        }
    }

    /// Whether it says if it was done.
    pub(crate) const fn tells(self) -> bool {
        match self {
            Self::Take { turn, .. } => matches!(turn, Turn::Tries),
            Self::Release(_) => true,
            Self::ReleaseAll => false,
        }
    }
}

/// The query of a lock that is named by `keys`, each as it is written.
pub(crate) fn query(keys: &[String]) -> String {
    let value_type = if keys.len() == 1 { "BIGINT" } else { "INTEGER" };
    let columns = keys
        .iter()
        .map(|key| format!("CAST(({key}) AS {value_type})"));
    let columns: Vec<_> = columns.collect();
    format!("SELECT {}", columns.join(", "))
}
