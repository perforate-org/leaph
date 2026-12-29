//! The statement that asks what someone may see, of which standard GQL has none.

use crate::ast::GrantSubjectLiteral;
use crate::token::Span;

/// `EXPLAIN ACCESS FOR (PRINCIPAL '<text>' | PUBLIC) [<query>]`: what someone sees and why.
///
/// It is no part of a [`GqlProgram`](super::GqlProgram): `parser::parse_explain_access` reads
/// texts of nothing else.
#[derive(Clone, Debug, PartialEq)]
pub struct ExplainAccess {
    /// The statement.
    pub span: Span,
    /// Who it is that may see something.
    pub subject: GrantSubjectLiteral,
    /// Where the query lies whose nodes and edges it is about, a text for `parser::parse`;
    /// `None` where it is about the whole graph.
    pub query: Option<Span>,
}
