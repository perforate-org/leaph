//! What a host tells of its functions that are queries.
//!
//! A call of one is the expression that its query comes to, in the place of the call: nothing of a
//! function is left in what a statement lowers to.

use leaph_gql::ast::ValueType;

/// The name of the table that has the values of a function by their numbers, which no statement
/// can name.
pub(crate) const NUMBERED: &str = "$";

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

/// A function of a host that is a query, whose first row it gives.
#[derive(Clone, Debug, PartialEq)]
pub struct Routine {
    name: String,
    params: Vec<Param>,
    returns: ValueType,
    on_null: OnNull,
    query: String,
}

impl Routine {
    /// The one that the host calls `name`, which makes the only value of the first row of `query`,
    /// as a value of the type `returns`, of `params`.
    #[must_use]
    pub const fn new(
        name: String,
        params: Vec<Param>,
        returns: ValueType,
        on_null: OnNull,
        query: String,
    ) -> Self {
        Self {
            name,
            params,
            returns,
            on_null,
            query,
        }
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

    /// The type of what it gives.
    #[must_use]
    pub const fn returns(&self) -> &ValueType {
        &self.returns
    }

    /// What it makes of a NULL.
    #[must_use]
    pub const fn on_null(&self) -> OnNull {
        self.on_null
    }

    /// Its query, each name of a table, a type or a function in which says its schema unless that
    /// is the first.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }
}
