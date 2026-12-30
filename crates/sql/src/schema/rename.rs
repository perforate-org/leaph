//! New names for what is declared.

use leaph_gql::postgres::quoted_name;

use super::OnMissing;
use crate::SqlError;
use crate::syntax;

/// `ALTER {TABLE | INDEX | SEQUENCE | [MATERIALIZED] VIEW} [IF EXISTS] name {RENAME … | SET SCHEMA …}` or
/// `ALTER SCHEMA name RENAME …`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    pub(crate) of: Relation,
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
    pub(crate) part: Part,
    pub(crate) to: String,
}

impl Rename {
    /// What the statement says that [`Self::name`] is. As in PostgreSQL `ALTER TABLE` may name an
    /// index, a sequence or a view too.
    #[must_use]
    pub const fn relation(&self) -> Relation {
        self.of
    }

    /// The name of the relation, before this if it is what is renamed; of a table, its label.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when nothing has that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What of the relation is renamed.
    #[must_use]
    pub const fn part(&self) -> &Part {
        &self.part
    }

    /// What it is to be called.
    #[must_use]
    pub fn to(&self) -> &str {
        &self.to
    }
}

/// What has a name of its own beside the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Relation {
    /// `TABLE`
    Table,
    /// `INDEX`
    Index,
    /// `SEQUENCE`
    Sequence,
    /// `VIEW`
    View,
    /// `MATERIALIZED VIEW`
    MaterializedView,
    /// `DOMAIN`, which is none but is renamed as one.
    Domain,
    /// `SCHEMA`, which is none but is renamed as one.
    Schema,
}

/// What a [`Rename`] gives the name to.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Part {
    /// The relation itself: `RENAME TO name`.
    Whole,
    /// The schema that it is in: `SET SCHEMA name`.
    Schema,
    /// A column of it: `RENAME [COLUMN] this TO name`.
    Column(String),
    /// A constraint of it: `RENAME CONSTRAINT this TO name`.
    Constraint(String),
}

/// The text `condition` of a [`Check`](super::Rule::Check), where the column that the first of `names`
/// calls is called the second. What else has that name in it, such as a type or a function, keeps
/// it.
///
/// # Errors
///
/// [`SqlError`], when `condition` is none.
pub fn recalled(condition: &str, [name, now]: [&str; 2]) -> Result<String, SqlError> {
    let now = quoted_name(now);
    let mut text = condition.to_owned();
    for place in syntax::naming(condition, name)?.into_iter().rev() {
        text.replace_range(place, &now);
    }
    Ok(text)
}
