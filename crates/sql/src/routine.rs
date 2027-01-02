//! What a host tells of its functions that are queries.
//!
//! A call of one is the expression that its query comes to, in the place of the call: nothing of a
//! function is left in what a statement lowers to.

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
    /// Nothing (`void`), which is read as a text that is empty.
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
        }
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
