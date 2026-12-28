//! Queries that a host reads by a name.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use leaph_gql::ast::Enumeration;

use crate::catalog::OWN_SCHEMA;

/// The views and the enumerated types of a host.
pub trait Views {
    /// The one that an unquoted or quoted name reads as `name`, the case of whose ASCII letters
    /// makes no difference.
    fn view(&self, name: &str) -> Option<View>;

    /// The enumerated type that a name reads as `name`, in the same way.
    fn enumeration(&self, name: &str) -> Option<Enumeration>;
}

/// The query that is read by the name of a view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    query: String,
    columns: Vec<String>,
    tables: Known,
}

/// The columns that tables had once, by what [`Mentions::tables`] calls each.
pub(crate) type Known = BTreeMap<String, Arc<[String]>>;

impl View {
    /// That of the rows of `query`, whose columns the view calls `columns`, each at its place.
    #[must_use]
    pub const fn new(query: String, columns: Vec<String>) -> Self {
        Self {
            query,
            columns,
            tables: BTreeMap::new(),
        }
    }

    /// The same, whose query knows only these `columns` of the table that [`Mentions::tables`]
    /// calls `table`, a view among them: those that it had when this one was made. A column that the table gets later
    /// then changes nothing of what the query means.
    #[must_use]
    pub fn knowing(mut self, table: String, columns: impl IntoIterator<Item = String>) -> Self {
        let _before = self.tables.insert(table, columns.into_iter().collect());
        self
    }

    /// The query, its columns, and those that it knows of tables.
    pub(crate) fn into_parts(self) -> (String, Vec<String>, Known) {
        (self.query, self.columns, self.tables)
    }
}

/// None at all.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NoViews;

impl Views for NoViews {
    fn view(&self, _: &str) -> Option<View> {
        None
    }

    fn enumeration(&self, _: &str) -> Option<Enumeration> {
        None
    }
}

/// What a statement says of tables and columns, before anything is known of either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mentions {
    /// The tables of the host that it reads or changes.
    pub(crate) tables: BTreeSet<String>,
    /// The enumerated types of the host that it names.
    pub(crate) types: BTreeSet<String>,
    /// Where the name of one of either begins that does not say which schema it is of.
    pub(crate) bare: BTreeSet<usize>,
    /// All its words, some of which are columns.
    pub(crate) words: BTreeSet<String>,
    /// That it reads all the columns of something, if it does.
    pub(crate) all: Option<()>,
}

impl Mentions {
    /// The names of the tables of the host that it reads or changes, or of its views. A name that
    /// was not quoted is in lower case.
    pub fn tables(&self) -> impl Iterator<Item = &str> {
        self.tables.iter().map(String::as_str)
    }

    /// The names of the enumerated types of the host that it is read by.
    pub fn types(&self) -> impl Iterator<Item = &str> {
        self.types.iter().map(String::as_str)
    }

    /// `sql`, which says this, where each name of a table, a view or an enumerated type of the host
    /// says that it is of the schema `public`.
    #[must_use]
    pub fn qualified(&self, sql: &str) -> String {
        let mut whole = String::with_capacity(sql.len());
        let mut from = 0;
        for at in &self.bare {
            whole.push_str(sql.get(from..*at).unwrap_or_default());
            whole.push_str(OWN_SCHEMA);
            whole.push('.');
            from = *at;
        }
        whole.push_str(sql.get(from..).unwrap_or_default());
        whole
    }

    /// Whether it may be that it reads the column called `column` of one of them. Where it does
    /// not say so, it does not, but by the value of a whole row.
    #[must_use]
    pub fn has_column(&self, column: &str) -> bool {
        self.all.is_some()
            || self
                .words
                .iter()
                .any(|word| word.eq_ignore_ascii_case(column))
    }
}
