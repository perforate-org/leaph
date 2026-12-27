//! Sequences: what numbers rows, for a column of its own or for whoever asks.

use leaph_gql::ast::ValueType;

use super::{Dependents, OnExisting, OnMissing};
use crate::error::{Missteps, SqlError};

/// How a sequence counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Steps {
    start: i64,
    by: i64,
    least: i64,
    most: i64,
}

impl Steps {
    /// Those of a sequence of `value_type` of which nothing is said: from 1 on, one by one.
    #[must_use]
    pub const fn of(value_type: &ValueType) -> Self {
        Self {
            start: 1,
            by: 1,
            least: 1,
            most: Self::ends(value_type).1,
        }
    }

    /// Those that begin with `start` and go `by` that much each time, from `least` to `most`:
    /// what a host kept of others.
    ///
    /// # Errors
    ///
    /// [`Missteps`] when no sequence counts so.
    pub const fn new(start: i64, by: i64, least: i64, most: i64) -> Result<Self, Missteps> {
        if by == 0 {
            return Err(Missteps::Nowhere);
        }
        if least >= most {
            return Err(Missteps::Ends { least, most });
        }
        if !within(start, (least, most)) {
            return Err(Missteps::Start { start, least, most });
        }
        Ok(Self {
            start,
            by,
            least,
            most,
        })
    }

    /// They, once the numbers are of the type `now` that were of another `before`: an end that was
    /// that of the type is that of the other.
    ///
    /// # Errors
    ///
    /// [`Missteps`] when they do not fit the type.
    pub fn retyped(self, before: &ValueType, now: &ValueType) -> Result<Self, Missteps> {
        let (ends, new) = (Self::ends(before), Self::ends(now));
        let least = if self.least == ends.0 {
            new.0
        } else {
            self.least
        };
        let most = if self.most == ends.1 {
            new.1
        } else {
            self.most
        };
        Self::fitting(self.start, self.by, (least, most), new)
    }

    /// As [`Self::new`], of a type whose least and greatest number are `ends`.
    fn fitting(
        start: i64,
        by: i64,
        (least, most): (i64, i64),
        ends: (i64, i64),
    ) -> Result<Self, Missteps> {
        let beyond = [least, most].into_iter().find(|end| !within(*end, ends));
        match beyond {
            Some(end) if by != 0 => Err(Missteps::Type(end)),
            _ => Self::new(start, by, least, most),
        }
    }

    /// The first number.
    #[must_use]
    pub const fn start(&self) -> i64 {
        self.start
    }

    /// How much greater each is than the one before; less, where it is negative. Never 0.
    #[must_use]
    pub const fn by(&self) -> i64 {
        self.by
    }

    /// The least that there may be.
    #[must_use]
    pub const fn least(&self) -> i64 {
        self.least
    }

    /// The greatest that there may be.
    #[must_use]
    pub const fn most(&self) -> i64 {
        self.most
    }

    /// The least and the greatest number of `value_type`.
    const fn ends(value_type: &ValueType) -> (i64, i64) {
        if matches!(value_type, ValueType::Int16 { .. }) {
            (-32_768, 32_767)
        } else if matches!(value_type, ValueType::Int32 { .. }) {
            (-2_147_483_648, 2_147_483_647)
        } else {
            (i64::MIN, i64::MAX)
        }
    }
}

/// What a statement says of how a sequence counts, as far as it says anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) start: Option<i64>,
    pub(crate) by: Option<i64>,
    pub(crate) least: Option<i64>,
    pub(crate) most: Option<i64>,
}

impl Options {
    /// How a sequence of `value_type` counts by them.
    pub(crate) fn steps(self, value_type: &ValueType) -> Result<Steps, SqlError> {
        let ends = Steps::ends(value_type);
        let by = self.by.unwrap_or(1);
        let (first, last) = if by < 0 { (ends.0, -1) } else { (1, ends.1) };
        let least = self.least.unwrap_or(first);
        let most = self.most.unwrap_or(last);
        let start = self.start.unwrap_or(if by < 0 { most } else { least });
        Steps::fitting(start, by, (least, most), ends).map_err(SqlError::Sequence)
    }
}

/// Whether `number` is one of those from the one end to the other.
const fn within(number: i64, (least, most): (i64, i64)) -> bool {
    least <= number && number <= most
}

/// `CREATE SEQUENCE name …`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateSequence {
    pub(crate) name: String,
    pub(crate) existing: OnExisting,
    pub(crate) value_type: ValueType,
    pub(crate) steps: Steps,
    pub(crate) owner: Option<Owner>,
}

impl CreateSequence {
    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is one of that name.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }

    /// The type of its numbers: an integer of 16, 32 or 64 bits.
    #[must_use]
    pub const fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// How it counts.
    #[must_use]
    pub const fn steps(&self) -> Steps {
        self.steps
    }

    /// The column that it goes with, if there is one.
    #[must_use]
    pub const fn owner(&self) -> Option<&Owner> {
        self.owner.as_ref()
    }
}

/// The column that a sequence belongs to: it is dropped with that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub(crate) table: String,
    pub(crate) column: String,
}

impl Owner {
    /// The table's label.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The column of that.
    #[must_use]
    pub fn column(&self) -> &str {
        &self.column
    }
}

/// `ALTER SEQUENCE name …`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlterSequence {
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
    pub(crate) changes: Vec<SequenceChange>,
}

impl AlterSequence {
    /// The name of the sequence.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is none of that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What is changed: all of it, or nothing.
    #[must_use]
    pub fn changes(&self) -> &[SequenceChange] {
        &self.changes
    }
}

/// One change to a sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SequenceChange {
    /// `RESTART`: the next number is this, or the first again.
    Restart(Option<i64>),
    /// `OWNED BY`: it belongs to this column, or to none.
    Owner(Option<Owner>),
}

/// `DROP SEQUENCE name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropSequence {
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropSequence {
    /// The name of the sequence.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is none of that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when a column has its next number as default.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}
