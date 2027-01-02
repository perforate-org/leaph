//! Functions that are queries.

use leaph_gql::ast::ValueType;

use super::{Dependents, OnMissing, OnView};
use crate::routine::{Routine, RoutineKind};

/// What a function promises of what it gives for the same values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "PostgreSQL has these three")]
pub enum Volatility {
    /// That it is the same for ever.
    Immutable,
    /// That it is the same within one statement.
    Stable,
    /// Nothing.
    #[default]
    Volatile,
}

/// `CREATE [OR REPLACE] FUNCTION name ( … ) RETURNS type LANGUAGE sql …`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateFunction {
    pub(crate) routine: Routine,
    pub(crate) volatility: Volatility,
    pub(crate) written: String,
    pub(crate) there: OnView,
}

impl CreateFunction {
    /// The function, as the host is to tell of it.
    #[must_use]
    pub const fn routine(&self) -> &Routine {
        &self.routine
    }

    /// What it promises.
    #[must_use]
    pub const fn volatility(&self) -> Volatility {
        self.volatility
    }

    /// What it does, as the statement writes it: for whoever asks to see that again.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// What to do when there is one of that name which takes values of the same types.
    #[must_use]
    pub const fn there(&self) -> OnView {
        self.there
    }
}

/// A function or procedure that a statement names.
#[derive(Clone, Debug, PartialEq)]
pub struct Signature {
    pub(crate) kind: Option<RoutineKind>,
    pub(crate) name: String,
    pub(crate) takes: Option<Vec<ValueType>>,
}

impl Signature {
    /// What it is said to be; `None` where it may be either (`ROUTINE`).
    #[must_use]
    pub const fn kind(&self) -> Option<RoutineKind> {
        self.kind
    }

    /// What the host calls it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The types of what it takes; `None` where the statement does not say them, and means the only
    /// one of that name.
    #[must_use]
    pub fn takes(&self) -> Option<&[ValueType]> {
        self.takes.as_deref()
    }
}

/// `DROP {FUNCTION | PROCEDURE | ROUTINE} [IF EXISTS] name [( type, … )], … [CASCADE | RESTRICT]`: all of them go, or none.
#[derive(Clone, Debug, PartialEq)]
pub struct DropFunction {
    pub(crate) kind: Option<RoutineKind>,
    pub(crate) functions: Vec<Signature>,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropFunction {
    /// What all of them are said to be; `None` where each may be either (`DROP ROUTINE`).
    #[must_use]
    pub const fn kind(&self) -> Option<RoutineKind> {
        self.kind
    }

    /// The functions, at least one.
    #[must_use]
    pub fn functions(&self) -> &[Signature] {
        &self.functions
    }

    /// What to do about one that is not there.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when something calls one of them.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}
