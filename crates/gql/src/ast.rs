//! AST node definitions for the GQL parser (ISO/IEC 39075).
//!
//! This module defines all AST types covering the full GQL grammar, organized
//! by section. All types derive `Clone`, `Debug`, and `PartialEq`.

#[cfg(feature = "gleaph")]
mod access;
mod catalog;
mod children;
mod expr;
#[cfg(feature = "sql-pgq")]
mod graph_table;
mod graph_type;
mod index;
#[cfg(feature = "cypher")]
mod merge;
mod pattern;
mod program;
mod query;
mod window;

#[cfg(feature = "gleaph")]
pub use access::*;
pub use catalog::*;
pub use children::for_each_immediate_child_expr;
pub use expr::*;
#[cfg(feature = "sql-pgq")]
pub use graph_table::*;
pub use graph_type::*;
pub use index::*;
#[cfg(feature = "cypher")]
pub use merge::*;
pub use pattern::*;
pub use program::*;
pub use query::*;
pub use window::*;

#[cfg(test)]
mod tests;
