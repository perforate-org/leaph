//! Who may do what with which rows, as `GRANT` and `REVOKE` state it.
//!
//! The statements are PostgreSQL's, and a condition may follow the tables, as in GQL's `GRANT` of
//! the `gleaph` dialect:
//!
//! ```sql
//! GRANT SELECT, UPDATE (title) ON post WHERE owner = current_user TO PUBLIC
//! ```
//!
//! The host says who a name is, which conditions it can hold rows to, and what a grant comes to
//! beside those that it has.

use leaph_gql::ast::{ElementKind, Expr};

/// A `GRANT` or a `REVOKE`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Granting {
    /// Which of the two it is.
    pub action: Action,
    /// What is granted or taken back.
    pub on: On,
    /// To whom, or from whom: at least one.
    pub whom: Vec<Grantee>,
}

/// Whether something is granted or taken back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Action {
    /// `GRANT`
    Grant,
    /// `REVOKE`: as in PostgreSQL, it is no mistake to take back what nobody has, and with a
    /// privilege on a table goes the same on its columns.
    Revoke,
}

/// What privileges are on.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum On {
    /// These tables, at least one.
    Tables(Vec<Share>),
    /// `ALL TABLES IN SCHEMA public`: every table that there is, and none that comes later.
    All(Vec<Privilege>),
}

/// The privileges on one table.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Share {
    /// The label whose table it is, as the schema has it.
    pub table: String,
    /// Whether its rows are vertices or edges.
    pub kind: ElementKind,
    /// The privileges, at least one.
    pub privileges: Vec<Privilege>,
    /// The rows that they are on: those for which this is true, or all of them. It reads a
    /// property as `row.name`, where the row is the variable [`ROW`](Self::ROW), and whoever asks
    /// as [`ExprKind::SessionUser`](leaph_gql::ast::ExprKind::SessionUser).
    pub condition: Option<Expr>,
}

impl Share {
    /// The variable by which a condition reads the row.
    pub const ROW: &'static str = "row";
}

/// What one may do with the rows of a table.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum Privilege {
    /// `SELECT`: see that a row is there, and read these columns of it.
    Select(Columns),
    /// `INSERT`: add a row that gives a value to no other columns.
    Insert(Columns),
    /// `UPDATE`: give these columns another value.
    Update(Columns),
    /// `DELETE`
    Delete,
}

/// The columns that a privilege is on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it is all, or some")]
pub enum Columns {
    /// All, also those to come.
    All,
    /// The properties of these names, as the schema has them. Those that every table of its kind
    /// has, such as `src`, come with the row and are left out: there may be none besides.
    These(Vec<String>),
}

/// Whom a privilege is for.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "it is one, or all")]
pub enum Grantee {
    /// `PUBLIC`
    Public,
    /// Whoever has this name, in its case only where it is quoted.
    Named(String),
}
