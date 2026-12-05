//! SQL/PGQ (ISO/IEC 9075-16) `GRAPH_TABLE` operand.

use crate::token::Span;

use super::catalog::ObjectName;
use super::pattern::GraphPattern;
use super::query::ReturnItem;
#[cfg(feature = "gleaph")]
use super::query::SearchStatement;

/// The operand of a SQL/PGQ `GRAPH_TABLE ( … )` table function:
/// `[graph [,]] MATCH <graph pattern> COLUMNS ( <item> [AS <name>], … )`.
///
/// The graph name is optional so a host can default it (for example to the namespace's implicit
/// graph). The pattern's `WHERE` belongs to [`GraphPattern::where_clause`]; each column is a
/// [`ReturnItem`] evaluated once per match.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct GraphTable {
    /// Source span of the operand, relative to the text handed to the parser.
    pub span: Span,
    /// The graph the pattern matches against, when named.
    pub graph: Option<ObjectName>,
    /// The `MATCH` graph pattern, including its `WHERE`.
    pub pattern: GraphPattern,
    /// The Gleaph `SEARCH` that ranks the pattern's matches, written between the pattern and
    /// `COLUMNS` as it is written between `MATCH` and `RETURN` in GQL; its score is a variable
    /// the columns may read.
    #[cfg(feature = "gleaph")]
    pub search: Option<SearchStatement>,
    /// The `COLUMNS` list, in order.
    pub columns: Vec<ReturnItem>,
}
