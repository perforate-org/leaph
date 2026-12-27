//! What a statement asks of sequences by the functions of PostgreSQL.

use leaph_gql::postgres::Drawn;

/// A call of `currval` or `lastval`: a number that a sequence gave to the connection before. The
/// host that holds the connection gives the statement that as a parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Recall {
    /// The parameter: a BIGINT.
    pub parameter: String,
    /// What names the sequence, as `nextval` has it in the first place: its name, or that of a
    /// table and of a column that it numbers; none for the last number of any.
    /// [`catalog::name_parts`](crate::catalog::name_parts) reads the name of a sequence or a table.
    pub names: Vec<String>,
}

/// What a function asks of a sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    /// A number of it that nobody else has, or that it goes on from another.
    Drawn,
    /// `pg_sequence_last_value`: the one that it gave last to anyone.
    Kept,
    /// `currval`: the one that it gave last.
    Current,
    /// `lastval`: the one that any gave last.
    Last,
}

impl Asked {
    /// What a call of `name`, in lower case, does.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "currval" => Some(Self::Current),
            "lastval" => Some(Self::Last),
            name => {
                let drawn = Drawn::named(name).filter(|drawn| drawn.is_of_sequence())?;
                Some(if drawn.is_change() {
                    Self::Drawn
                } else {
                    Self::Kept
                })
            }
        }
    }
}
