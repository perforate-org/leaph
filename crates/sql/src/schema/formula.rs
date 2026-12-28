//! What is worked out of the columns of a row.

use leaph_gql::ast::Expr;

/// An expression over the columns of one row: a condition that is held of it, or a value that
/// is worked out of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Formula {
    pub(crate) value: Expr,
    pub(crate) columns: Vec<String>,
    pub(crate) written: String,
}

impl Formula {
    /// The expression. It reads each column of the row as the variable of the column's name, and
    /// has no parameter, subquery or aggregate.
    #[must_use]
    pub const fn value(&self) -> &Expr {
        &self.value
    }

    /// The columns that it reads, in the table's order: a change of a row's other columns leaves
    /// it as it was.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// It as the SQL text has it, to show it.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }
}
