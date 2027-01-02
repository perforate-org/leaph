//! Queries that a host reads by a name.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use leaph_gql::ast::{Enumeration, ValueType};
use leaph_gql::postgres::quoted_name;

use crate::catalog::OWN_SCHEMA;
use crate::domain::Domain;
use crate::lower::is_there;
use crate::routine::Routine;

/// How much a host tells of what it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Knowledge {
    /// All of it: what it does not tell of is not there.
    Whole,
    /// Nothing, as where a statement is read only for what it names: any table may be there, with
    /// any columns.
    Nothing,
}

/// The views and the enumerated types of a host, and what else it knows before a statement is read.
pub trait Views {
    /// The one that an unquoted or quoted name reads as `name`, the case of whose ASCII letters
    /// makes no difference.
    fn view(&self, name: &str) -> Option<View>;

    /// The enumerated type that a name reads as `name`, in the same way.
    fn enumeration(&self, name: &str) -> Option<Enumeration>;

    /// The domain that a name reads as `name`, in the same way. A name is of one or of an
    /// enumerated type, and not of both.
    ///
    /// By default there is none.
    fn domain(&self, _name: &str) -> Option<Domain> {
        None
    }

    /// The functions that a name reads as `name`, in the same way: those that go by it take values
    /// of other types each, or another number of them.
    ///
    /// By default there are none.
    fn routines(&self, _name: &str) -> Vec<Routine> {
        Vec::new()
    }

    /// The columns of the table that the host calls `table`, in order, and their types, if it has
    /// one.
    ///
    /// By default it has none that it tells of.
    fn columns(&self, _table: &str) -> Option<Vec<(String, ValueType)>> {
        None
    }

    /// Whether what it does not tell of is not there.
    ///
    /// By default it is not.
    fn knowledge(&self) -> Knowledge {
        Knowledge::Whole
    }

    /// Where that is which a statement calls `name`, of the `schema` if it says one. What this
    /// says it is called is what [`Self::view`], [`Self::enumeration`] and everything else of the
    /// host is asked for.
    ///
    /// By default there is one schema, `public`, any other is a graph, and there is none for what
    /// is [of one connection](Naming::Temporary) only.
    fn placed(&self, schema: Option<&str>, name: &str, naming: Naming) -> Place {
        match schema {
            _ if naming == Naming::Temporary => Place::Nowhere,
            Some(schema) if schema != OWN_SCHEMA => Place::Graph,
            Some(_) | None => Place::Host(Placed::own(name)),
        }
    }

    /// The type of the parameter `name`, without its `$`, where the client has said one. The
    /// statement then means what it would with a cast of it to that.
    ///
    /// By default none has.
    fn parameter(&self, _name: &str) -> Option<ValueType> {
        None
    }
}

/// Where a host has something that a statement names, whether or not that is there.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Place {
    /// In a schema of the host's.
    Host(Placed),
    /// In the graph that the statement says in the place of a schema.
    Graph,
    /// There is no such schema, or none that names are looked for in which do not say theirs.
    Nowhere,
}

/// What a statement has a name for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Naming {
    /// What is there already, if anything is.
    There,
    /// The functions that it calls so, if there are any: nothing else is called what they are, and
    /// they are not called what anything else is.
    Called,
    /// What it makes.
    New,
    /// What it makes for the connection only that it comes by.
    Temporary,
}

/// Where something is that a statement names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    schema: String,
    label: String,
}

impl Placed {
    /// What is called `name` in the schema `public`: the host calls it the same.
    #[must_use]
    pub fn own(name: &str) -> Self {
        Self {
            schema: OWN_SCHEMA.to_owned(),
            label: name.to_owned(),
        }
    }

    /// What is called `name` in another `schema`: the host calls it `schema.name`.
    #[must_use]
    pub fn within(schema: &str, name: &str) -> Self {
        Self {
            schema: schema.to_owned(),
            label: format!("{schema}.{name}"),
        }
    }

    /// What something is called in its schema that the host calls `label`.
    pub(crate) fn name(label: &str) -> &str {
        label.split_once('.').map_or(label, |(_, name)| name)
    }

    /// The schema, and what the host calls it.
    pub(crate) fn into_parts(self) -> (String, String) {
        (self.schema, self.label)
    }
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
    /// The enumerated types and the domains of the host that it names.
    pub(crate) types: BTreeSet<String>,
    /// The names that it calls functions by.
    pub(crate) routines: BTreeSet<String>,
    /// Where the name of one of either begins that does not say which schema it is of, and that.
    pub(crate) bare: BTreeMap<usize, String>,
    /// All its words, some of which are columns.
    pub(crate) words: BTreeSet<String>,
    /// What it reads of values that are rows, as `(value).field` does. `*` is all of one.
    pub(crate) fields: BTreeSet<String>,
    /// That it reads all the columns of something, if it does.
    pub(crate) all: Option<()>,
}

impl Mentions {
    /// The names of the tables of the host that it reads or changes, or of its views. A name that
    /// was not quoted is in lower case.
    pub fn tables(&self) -> impl Iterator<Item = &str> {
        self.tables.iter().map(String::as_str)
    }

    /// The names of the enumerated types and the domains of the host that it is read by.
    pub fn types(&self) -> impl Iterator<Item = &str> {
        self.types.iter().map(String::as_str)
    }

    /// The names that it calls functions of the host by, also in those that it calls. Where there is
    /// none of a name, there is none at all: none of ours has it.
    pub fn routines(&self) -> impl Iterator<Item = &str> {
        let all = self.routines.iter().map(String::as_str);
        all.filter(|name| !is_there(Placed::name(name)))
    }

    /// `sql`, which says this, where each name of a table, a view or an enumerated type of the host
    /// says which schema it is of, as [`Views::placed`] had it.
    #[must_use]
    pub fn qualified(&self, sql: &str) -> String {
        self.spelt((sql, 0..sql.len()), |_| true)
    }

    /// The same of what is `written` there, where only the names of the schemas that `is_said` say
    /// theirs.
    pub(crate) fn spelt(
        &self,
        (sql, written): (&str, Range<usize>),
        is_said: impl Fn(&str) -> bool,
    ) -> String {
        let mut whole = String::with_capacity(written.len());
        let mut from = written.start;
        let bare = self.bare.range(written.clone());
        for (at, schema) in bare.filter(|(_, schema)| is_said(schema)) {
            whole.push_str(sql.get(from..*at).unwrap_or_default());
            whole.push_str(&quoted_name(schema));
            whole.push('.');
            from = *at;
        }
        whole.push_str(sql.get(from..written.end).unwrap_or_default());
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
