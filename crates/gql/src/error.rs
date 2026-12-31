//! GQL error types.

use crate::token::Location;

/// Unified error type for the GQL crate.
#[derive(Clone, Debug, thiserror::Error)]
pub enum GqlError {
    /// Syntax / parse error.
    #[error("parse error: {0}")]
    Parse(String),

    /// Semantic validation error (e.g. undeclared variable, invalid scope).
    #[error("validation error: {0}")]
    Validation(String),

    /// Static type error detected during analysis.
    #[error("type error: {0}")]
    TypeError(String),
}

impl GqlError {
    /// This error, its message ending with `at`, where the text stops being GQL. An error of what
    /// the text means has its place in the program, not in the text, and stays as it is.
    pub(crate) fn placed(self, at: Location) -> Self {
        match self {
            Self::Parse(why) => Self::Parse(format!("{why} at {at}")),
            meant @ (Self::Validation(_) | Self::TypeError(_)) => meant,
        }
    }
}

/// Convenience alias used throughout the crate.
pub type GqlResult<T> = Result<T, GqlError>;
