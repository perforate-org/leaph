//! `DO`: statements that are run one after the other, some of them only where something holds or has
//! failed.

use super::conditions::CONDITIONS;

/// `BEGIN … [EXCEPTION …] END`: all of it takes place, or none where it fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub(crate) steps: Vec<Step>,
    pub(crate) handlers: Vec<Handler>,
}

impl Block {
    /// What it does, in that order.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// What it does instead where a step fails, after that is undone: the first that is for the
    /// failure.
    #[must_use]
    pub fn handlers(&self) -> &[Handler] {
        &self.handlers
    }
}

/// One step of a [`Block`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
    /// A statement, whose rows go nowhere.
    Run(String),
    /// `EXECUTE text`: a query whose one value is the statement.
    Execute(String),
    /// `IF … THEN … [ELSIF … THEN …] [ELSE …] END IF`
    If {
        /// Queries whose one value says whether the steps beside it are to be done. Those of the
        /// first that is true are, and nothing else.
        arms: Vec<(String, Vec<Self>)>,
        /// What is done where none is.
        otherwise: Vec<Self>,
    },
    /// A block within the block.
    Block(Block),
    /// `RAISE level 'text' [, value]…`: a query whose one value is what is said.
    Raise(Level, String),
}

/// How much what `RAISE` says matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Level {
    /// The block fails with it.
    Exception,
    /// The client is warned.
    Warning,
    /// The client is told.
    Notice,
    /// The client is told if it did not ask to be told only what matters.
    Info,
    /// It is told if it asked for that.
    Log,
    /// It is told if it asked for all.
    Debug,
}

/// `WHEN failure [OR failure]… THEN …`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    pub(crate) caught: Vec<Caught>,
    pub(crate) steps: Vec<Step>,
}

impl Handler {
    /// Whether it is for what fails with `state`, five letters as PostgreSQL has them.
    #[must_use]
    pub fn is_for(&self, state: &str) -> bool {
        self.caught.iter().any(|caught| caught.is(state))
    }

    /// What it does.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }
}

/// What a [`Handler`] is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Caught {
    /// `OTHERS`: all but being told to stop.
    Others,
    /// These states.
    States(Vec<String>),
}

impl Caught {
    /// What [`Self::Others`] is not for: `query_canceled` and `assert_failure`.
    pub(crate) const BUT_OTHERS: [&str; 2] = ["57014", "P0004"];

    /// What all states begin with that `named` is for, if it is one for a class of them.
    pub(crate) fn class_of(named: &str) -> Option<&str> {
        named.strip_suffix("000")
    }

    /// What PostgreSQL calls `name`, if it does.
    pub(crate) fn named(name: &str) -> Option<Self> {
        if name == "others" {
            return Some(Self::Others);
        }
        let states: Vec<String> = CONDITIONS
            .iter()
            .filter(|(called, _)| *called == name)
            .map(|(_, state)| (*state).to_owned())
            .collect();
        (!states.is_empty()).then_some(Self::States(states))
    }

    fn is(&self, state: &str) -> bool {
        match self {
            Self::Others => !Self::BUT_OTHERS.contains(&state),
            // One that ends so is all of its class.
            Self::States(states) => states.iter().any(|named| {
                let class = Self::class_of(named);
                named == state || class.is_some_and(|class| state.starts_with(class))
            }),
        }
    }
}
