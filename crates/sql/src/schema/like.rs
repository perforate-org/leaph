//! Tables that begin as others are.

use std::collections::BTreeSet;

use super::OnExisting;

/// `CREATE TABLE name (… LIKE other [INCLUDING …] …)`: a table some of whose columns are of the
/// names and types of those of others, which may be views.
///
/// Only a host knows these, so it says what each [`Like`] stands for, and [`Self::declaring`] is the
/// statement that says that instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LikeTable {
    pub(crate) name: String,
    /// The name as the statement writes it.
    pub(crate) written: String,
    pub(crate) existing: OnExisting,
    /// The statement up to the first of `likes`.
    pub(crate) start: String,
    /// Each with what the statement says after it, up to the next.
    pub(crate) likes: Vec<(Like, String)>,
}

impl LikeTable {
    /// The name of the table.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The same, as the statement writes it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// What to do when there is one of that name.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }

    /// Those that it is to be like, in order.
    pub fn likes(&self) -> impl Iterator<Item = &Like> {
        self.likes.iter().map(|(like, _)| like)
    }

    /// The `CREATE TABLE` where each of `columns`, which are written as in one, is in the place of
    /// one of [`Self::likes`].
    #[must_use]
    pub fn declaring(&self, columns: &[String]) -> String {
        let after = self.likes.iter().map(|(_, after)| after.as_str());
        let columns = columns.iter().map(String::as_str);
        let rest = columns
            .zip(after)
            .flat_map(|(columns, after)| [columns, after]);
        [self.start.as_str()].into_iter().chain(rest).collect()
    }
}

/// `LIKE table [INCLUDING …] [EXCLUDING …]` among the columns of a `CREATE TABLE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Like {
    pub(crate) written: String,
    pub(crate) included: BTreeSet<Included>,
}

impl Like {
    /// The name of the other table, as the statement writes it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// Whether `what` was said of the other table is to go along.
    #[must_use]
    pub fn includes(&self, what: Included) -> bool {
        self.included.contains(&what)
    }
}

/// What may be known of a table beside the names and the types of its columns, and that these are
/// not null.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Included {
    /// What `COMMENT ON` says of its columns and the rest.
    Comments,
    /// How its values are compressed.
    Compression,
    /// Its `CHECK` constraints.
    Constraints,
    /// The defaults of its columns.
    Defaults,
    /// The columns that are computed.
    Generated,
    /// The columns that number the rows.
    Identity,
    /// Its indexes, and with these what is unique and its primary key.
    Indexes,
    /// What a planner counts of it.
    Statistics,
    /// How its columns are stored.
    Storage,
}

impl Included {
    /// All of them, by their names in a statement.
    pub(crate) const ALL: [(&'static str, Self); 9] = [
        ("comments", Self::Comments),
        ("compression", Self::Compression),
        ("constraints", Self::Constraints),
        ("defaults", Self::Defaults),
        ("generated", Self::Generated),
        ("identity", Self::Identity),
        ("indexes", Self::Indexes),
        ("statistics", Self::Statistics),
        ("storage", Self::Storage),
    ];
}
