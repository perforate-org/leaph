//! Schemas.

use super::OnExisting;

/// `CREATE SCHEMA [IF NOT EXISTS] name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSchema {
    pub(crate) name: String,
    pub(crate) existing: OnExisting,
}

impl CreateSchema {
    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is one.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }
}
