//! What a host tells of its functions that are queries.
//!
//! A call of one is the expression that its query comes to, in the place of the call: nothing of a
//! function is left in what a statement lowers to.

use std::fmt;

use leaph_gql::ast::ValueType;

/// The name of the table that has the values of a function by their numbers, which no statement
/// can name.
pub(crate) const NUMBERED: &str = "$";

/// What the type is taken for that has no values.
static VOID: ValueType = ValueType::String {
    min_length: None,
    max_length: None,
};

/// What a function of a host makes of a NULL that it is given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "PostgreSQL has these two")]
pub enum OnNull {
    /// What its query makes of it (`CALLED ON NULL INPUT`, the default).
    #[default]
    Called,
    /// NULL (`STRICT`).
    Null,
}

/// The language in which a function of a host says what it does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a function says so in one of these"
)]
pub enum Language {
    /// A query.
    #[default]
    Sql,
    /// Steps in PL/pgSQL.
    Plpgsql,
}

/// What the column is called of the `nth` value that a routine gives, from 1, where that has no
/// name.
pub(crate) fn unnamed(nth: usize) -> String {
    format!("column{nth}")
}

/// What a routine of a host is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "PostgreSQL has these two")]
pub enum RoutineKind {
    /// Something computes with what it gives (`FUNCTION`).
    #[default]
    Function,
    /// It is a statement of its own (`CALL` of a `PROCEDURE`).
    Procedure,
}

impl fmt::Display for RoutineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Function => "function",
            Self::Procedure => "procedure",
        })
    }
}

/// Which way a value goes between a routine of a host and what calls it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no fourth")]
pub enum Passing {
    /// The routine takes it (`IN`, the default).
    #[default]
    In,
    /// It gives it (`OUT`).
    Out,
    /// It takes one and gives one (`INOUT`).
    InOut,
}

/// One of the values that are written between the parentheses of a routine of a host.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Argument<'r> {
    /// Which way it goes.
    pub passing: Passing,
    /// What the routine calls it, if it has a name.
    pub name: Option<&'r str>,
    /// Its type.
    pub value_type: &'r ValueType,
    /// What it is where a call does not give it, as it is written, if it need not.
    pub default: Option<&'r str>,
}

/// A value that a function of a host takes.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    name: Option<String>,
    value_type: ValueType,
    default: Option<String>,
}

impl Param {
    /// One of `value_type`, which the query calls `name` if it has one.
    #[must_use]
    pub const fn new(name: Option<String>, value_type: ValueType) -> Self {
        Self {
            name,
            value_type,
            default: None,
        }
    }

    /// The same, which is what is `written` where a call does not give it.
    #[must_use]
    pub fn or(self, written: String) -> Self {
        Self {
            default: Some(written),
            ..self
        }
    }

    /// What the query calls it, if it has a name.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Its type.
    #[must_use]
    pub const fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// What it is where a call does not give it, as it is written, if it need not.
    #[must_use]
    pub fn default(&self) -> Option<&str> {
        self.default.as_deref()
    }

    fn place(&self, passing: Passing) -> Argument<'_> {
        Argument {
            passing,
            name: self.name(),
            value_type: &self.value_type,
            default: self.default(),
        }
    }
}

/// What one row is of those that a function of a host gives.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "PostgreSQL has these")]
pub enum Row {
    /// A value of the type.
    Value(ValueType),
    /// These columns, by their names (`TABLE (name type, …)`).
    Columns(Vec<(String, ValueType)>),
    /// What a row is of the table that the host calls so.
    Table(String),
    /// Nothing (`void`, or a procedure without `OUT`), which is read as a text that is empty.
    Void,
    /// What a trigger makes of the row that it is called for (`trigger`).
    Trigger,
}

/// How many of the rows of its query a function of a host gives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Rows {
    /// The first.
    #[default]
    First,
    /// All (`SETOF type` and `TABLE (…)`).
    All,
}

/// What a function of a host gives.
#[derive(Clone, Debug, PartialEq)]
pub struct Returns {
    row: Row,
    rows: Rows,
}

impl Returns {
    /// So many `rows`, each of which is a `row`.
    #[must_use]
    pub const fn new(row: Row, rows: Rows) -> Self {
        Self { row, rows }
    }

    /// What each row is.
    #[must_use]
    pub const fn row(&self) -> &Row {
        &self.row
    }

    /// How many rows there are.
    #[must_use]
    pub const fn rows(&self) -> Rows {
        self.rows
    }

    /// The name, where there is one, and the type of each value of a row that says them itself.
    fn given(&self) -> impl Iterator<Item = (Option<&str>, &ValueType)> {
        let (one, columns) = match &self.row {
            Row::Value(value_type) => (Some((None, value_type)), None),
            Row::Columns(columns) => (None, Some(columns)),
            Row::Table(_) | Row::Void | Row::Trigger => (None, None),
        };
        let columns = columns.into_iter().flatten();
        let columns = columns.map(|(name, value_type)| (Some(name.as_str()), value_type));
        one.into_iter().chain(columns)
    }

    /// The type of the only value of a row, if it is no more than that.
    #[must_use]
    pub fn value_type(&self) -> Option<&ValueType> {
        match &self.row {
            Row::Value(value_type) => Some(value_type),
            Row::Columns(columns) => match columns.as_slice() {
                [(_, value_type)] => Some(value_type),
                _ => None,
            },
            Row::Void => Some(&VOID),
            Row::Table(_) | Row::Trigger => None,
        }
    }
}

impl From<ValueType> for Returns {
    /// One value of the type.
    fn from(value_type: ValueType) -> Self {
        Self::new(Row::Value(value_type), Rows::First)
    }
}

/// A function of a host that is a query, some of whose rows it gives.
#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    name: String,
    params: Vec<Param>,
    returns: Returns,
    on_null: OnNull,
    language: Language,
    query: String,
    kind: RoutineKind,
    passing: Vec<Passing>,
}

impl Routine {
    /// The one that the host calls `name`, which gives of `params` what `returns` says of the rows
    /// of `query`.
    #[must_use]
    pub const fn new(
        name: String,
        params: Vec<Param>,
        returns: Returns,
        on_null: OnNull,
        query: String,
    ) -> Self {
        Self {
            name,
            params,
            returns,
            on_null,
            language: Language::Sql,
            query,
            kind: RoutineKind::Function,
            passing: Vec::new(),
        }
    }

    /// The same, which is of this `kind`.
    #[must_use]
    pub fn of_kind(self, kind: RoutineKind) -> Self {
        Self { kind, ..self }
    }

    /// The same, whose values go these ways in the order in which they are written: those that it
    /// takes are its [`params`](Self::params), and those that it gives the columns of its
    /// [`returns`](Self::returns), or its only value. Where none gives one, that need not be said.
    #[must_use]
    pub fn passing(self, passing: Vec<Passing>) -> Self {
        Self { passing, ..self }
    }

    /// The same, which does what `query` says.
    pub(crate) fn that_does(self, query: String) -> Self {
        Self { query, ..self }
    }

    /// What it is for.
    #[must_use]
    pub const fn kind(&self) -> RoutineKind {
        self.kind
    }

    /// The ways in which its values go, if it gives one of them.
    #[must_use]
    pub fn ways(&self) -> &[Passing] {
        &self.passing
    }

    /// All of its values, in the order in which they are written.
    #[must_use]
    pub fn places(&self) -> Vec<Argument<'_>> {
        let mut params = self.params.iter();
        let mut given = (1_usize..).zip(self.returns.given());
        let all = self.passing.iter().copied();
        let some = all.filter_map(|passing| {
            let out = match passing {
                Passing::In => None,
                Passing::Out | Passing::InOut => given.next(),
            };
            match passing {
                Passing::In | Passing::InOut => params.next().map(|param| param.place(passing)),
                Passing::Out => out.map(|(nth, (name, value_type))| Argument {
                    passing,
                    name: name.filter(|name| **name != *unnamed(nth)),
                    value_type,
                    default: None,
                }),
            }
        });
        let mut places: Vec<_> = some.collect();
        places.extend(params.map(|param| param.place(Passing::In)));
        places
    }

    /// The same, where the text that is taken for a query is in this `language`.
    #[must_use]
    pub fn written_in(self, language: Language) -> Self {
        Self { language, ..self }
    }

    /// The language of what [`Routine::query`] gives.
    #[must_use]
    pub const fn language(&self) -> Language {
        self.language
    }

    /// What the host calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it takes, in order.
    #[must_use]
    pub fn params(&self) -> &[Param] {
        &self.params
    }

    /// What it gives.
    #[must_use]
    pub const fn returns(&self) -> &Returns {
        &self.returns
    }

    /// What it makes of a NULL.
    #[must_use]
    pub const fn on_null(&self) -> OnNull {
        self.on_null
    }

    /// Its query, or the steps that it takes, each name of a table, a type or a function in which says its schema unless that
    /// is the first.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }
}
