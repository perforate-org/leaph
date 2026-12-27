//! What a `DROP` takes away.

/// `DROP {TABLE | INDEX | SEQUENCE | VIEW | TYPE} [IF EXISTS] name, … [CASCADE | RESTRICT]`: all of
/// them go, or none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    pub(crate) names: Vec<String>,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl Dropped {
    /// The names, at least one, each as often as it was given; of tables, their labels.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// What to do about a name that nothing has.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when something needs one of them that is not dropped with it. An index says
    /// nothing of that: only a constraint of its own table needs one.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}

/// What a `DROP` does when what it names is not declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnMissing {
    /// Refuse the statement.
    Refuse,
    /// Do nothing (`IF EXISTS`).
    Ignore,
}

/// What a `DROP` does when something else needs what it drops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dependents {
    /// Refuse the statement (`RESTRICT`, the default).
    #[default]
    Refuse,
    /// Drop those too (`CASCADE`).
    Drop,
}
