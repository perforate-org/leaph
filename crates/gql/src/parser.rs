//! GQL parser — recursive-descent parser producing AST nodes.
//!
//! # Usage
//!
//! ```rust
//! use leaph_gql::parser::parse;
//! let program = parse("MATCH (n) RETURN n").unwrap();
//! ```

use crate::ast::GqlProgram;
use crate::error::GqlError;
use crate::lexer;
use crate::token::Comment;
#[cfg(feature = "gleaph")]
use crate::token::CommentKind;

#[cfg(feature = "gleaph")]
fn normalize_doc_comment_text(text: &str) -> String {
    text.trim().to_owned()
}

#[cfg(feature = "gleaph")]
mod access;
mod clause;
#[cfg(feature = "opencypher")]
mod cypher;
mod ddl;
pub(crate) mod expr;
#[cfg(feature = "sql-pgq")]
mod graph_table;
pub mod helpers;
mod index;
mod pattern;
mod session;
mod statement;
mod types;

#[cfg(feature = "opencypher")]
pub use cypher::parse_cypher;
pub use helpers::{Parser, is_prereserved_keyword, is_reserved_keyword};

/// The result of parsing with comment preservation.
#[derive(Debug)]
pub struct ParseResult {
    /// The parsed program AST.
    pub program: GqlProgram,
    /// All comments found in the source, in order of appearance.
    pub comments: Vec<Comment>,
}

/// Parses a GQL source string into a [`GqlProgram`] AST.
///
/// This is the main entry point. It tokenizes the input then runs the
/// recursive-descent parser. Comments are discarded unless the `gleaph`
/// feature is enabled, in which case `///` comments are retained in
/// [`GqlProgram::doc_comments`](crate::ast::GqlProgram::doc_comments).
pub fn parse(input: &str) -> Result<GqlProgram, GqlError> {
    #[cfg(feature = "gleaph")]
    let result = lexer::tokenize_with_comments(input)?;
    #[cfg(feature = "gleaph")]
    {
        let mut parser = Parser::new(&result.tokens);
        let mut program = parser.parse_program()?;
        if !parser.at_end() {
            return Err(parser.expected("end of input"));
        }
        program.doc_comments = result
            .comments
            .into_iter()
            .filter_map(|comment| (comment.kind == CommentKind::Doc).then_some(comment))
            .map(|comment| crate::token::DocComment {
                span: comment.span,
                text: normalize_doc_comment_text(&comment.text),
            })
            .collect();
        Ok(program)
    }

    #[cfg(not(feature = "gleaph"))]
    {
        let tokens = lexer::tokenize(input)?;
        let mut parser = Parser::new(&tokens);
        let program = parser.parse_program()?;
        if !parser.at_end() {
            return Err(parser.expected("end of input"));
        }
        Ok(program)
    }
}

/// Parses a GQL source string, preserving comments alongside the AST.
///
/// This is the comment-preserving alternative to [`parse`]. Comments can
/// be correlated to AST nodes by comparing their [`Span`](crate::token::Span)
/// positions.
pub fn parse_with_comments(input: &str) -> Result<ParseResult, GqlError> {
    let result = lexer::tokenize_with_comments(input)?;
    let mut parser = Parser::new(&result.tokens);
    let program = parser.parse_program()?;
    if !parser.at_end() {
        return Err(parser.expected("end of input"));
    }
    #[cfg(feature = "gleaph")]
    let mut program = program;
    #[cfg(feature = "gleaph")]
    {
        program.doc_comments = result
            .comments
            .iter()
            .filter(|comment| comment.kind == CommentKind::Doc)
            .map(|comment| crate::token::DocComment {
                span: comment.span,
                text: normalize_doc_comment_text(&comment.text),
            })
            .collect();
    }
    Ok(ParseResult {
        program,
        comments: result.comments,
    })
}

/// Parses a text of statements that make or drop indexes and uniqueness constraints, one after
/// another with `NEXT` between them. `None` when it does not begin with one: it is for [`parse`].
///
/// Standard GQL has no such statements, so [`parse`] takes none, and a host says itself where it
/// does.
#[must_use]
pub fn parse_index_statements(
    input: &str,
) -> Option<Result<Vec<crate::ast::IndexStatement>, GqlError>> {
    let tokens = lexer::tokenize(input).ok()?;
    let mut parser = Parser::new(&tokens);
    parser.at_index_statement().then(|| {
        let mut statements = vec![parser.parse_index_statement()?];
        while parser.eat_keyword("NEXT") {
            statements.push(parser.parse_index_statement()?);
        }
        if parser.at_end() {
            Ok(statements)
        } else {
            Err(parser.expected("end of input"))
        }
    })
}

/// Parses `EXPLAIN ACCESS FOR …`, which asks what someone may see. `None` when the text is something
/// else: it is for [`parse`].
///
/// Whether what follows is a query is for [`parse`] to say of the text at
/// [`ExplainAccess::query`](crate::ast::ExplainAccess::query).
#[cfg(feature = "gleaph")]
#[must_use]
pub fn parse_explain_access(input: &str) -> Option<Result<crate::ast::ExplainAccess, GqlError>> {
    let tokens = lexer::tokenize(input).ok()?;
    let mut parser = Parser::new(&tokens);
    parser
        .at_explain_access()
        .then(|| parser.parse_explain_access())
}

/// Parses a single GQL expression from a source string.
/// Useful for testing and REPL-like contexts.
pub fn parse_expr(input: &str) -> Result<crate::ast::Expr, GqlError> {
    let tokens = lexer::tokenize(input)?;
    let mut parser = Parser::new(&tokens);
    let expr = parser.parse_expr()?;
    if !parser.at_end() {
        return Err(parser.expected("end of input"));
    }
    Ok(expr)
}

/// Parses the operand of a SQL/PGQ `GRAPH_TABLE ( … )` table function, without the surrounding
/// parentheses: `[graph [,]] MATCH <graph pattern> COLUMNS ( <item> [AS <name>], … )`.
///
/// Spans in the result are relative to `input`.
#[cfg(feature = "sql-pgq")]
pub fn parse_graph_table(input: &str) -> Result<crate::ast::GraphTable, GqlError> {
    let tokens = lexer::tokenize(input)?;
    let mut parser = Parser::new(&tokens);
    let table = parser.parse_graph_table()?;
    if !parser.at_end() {
        return Err(parser.expected("end of input"));
    }
    Ok(table)
}

/// Parses a value type on its own, such as the target of a SQL `CAST ( … AS <type> )` or a type
/// that a host stores as source text.
pub fn parse_value_type(input: &str) -> Result<crate::ast::ValueType, GqlError> {
    let tokens = lexer::tokenize(input)?;
    let mut parser = Parser::new(&tokens);
    let ty = parser.parse_value_type()?;
    if !parser.at_end() {
        return Err(parser.expected("end of input"));
    }
    Ok(ty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::{CommentKind, Span};

    #[test]
    fn parse_with_comments_preserves_comments() {
        let result = parse_with_comments("// find people\nMATCH (n) RETURN n").unwrap();
        assert_eq!(result.comments.len(), 1);
        assert_eq!(result.comments[0].kind, CommentKind::Line);
        assert_eq!(result.comments[0].text, " find people");
        assert_eq!(result.comments[0].span, Span { start: 0, end: 14 });
        // The AST should parse successfully.
        assert!(
            !result.program.session_activity.is_empty()
                || result.program.transaction_activity.is_some()
        );
    }

    #[test]
    fn parse_with_comments_block_comment() {
        let result = parse_with_comments("MATCH /* graph pattern */ (n) RETURN n").unwrap();
        assert_eq!(result.comments.len(), 1);
        assert_eq!(result.comments[0].kind, CommentKind::Block);
        assert_eq!(result.comments[0].text, " graph pattern ");
    }

    #[test]
    fn parse_with_comments_no_comments() {
        let result = parse_with_comments("MATCH (n) RETURN n").unwrap();
        assert!(result.comments.is_empty());
    }

    #[cfg(feature = "gleaph")]
    #[test]
    fn parse_retains_doc_comments_in_program_ast() {
        let program = parse("///   generated query   \nMATCH (n) RETURN n").unwrap();
        assert_eq!(program.doc_comments.len(), 1);
        assert_eq!(program.doc_comments[0].text, "generated query");
        assert_eq!(program.doc_comments[0].span, Span { start: 0, end: 24 });
    }

    #[cfg(feature = "gleaph")]
    #[test]
    fn parse_with_comments_also_populates_program_doc_comments() {
        let result = parse_with_comments("/// generated query\nMATCH (n) RETURN n").unwrap();
        assert_eq!(result.program.doc_comments.len(), 1);
        assert_eq!(result.comments[0].kind, CommentKind::Doc);
    }

    #[test]
    fn parse_without_comments_still_works() {
        // The original parse() should still work fine.
        let program = parse("// comment\nMATCH (n) RETURN n").unwrap();
        assert!(program.transaction_activity.is_some());
    }

    // ── Recursion-depth guard (stack-overflow DoS hardening) ─────────────
    //
    // A recursive-descent parser fed deeply nested input would otherwise
    // overflow the (wasm) stack and trap the canister. The guard converts that
    // into a bounded parse error. Each negative case uses far more nesting than
    // `Parser::MAX_RECURSION_DEPTH`.

    fn assert_depth_error(input: &str) {
        match parse(input) {
            Err(GqlError::Parse(msg)) => assert!(
                msg.contains("nesting depth"),
                "expected a nesting-depth error, got: {msg}"
            ),
            Err(other) => panic!("expected a nesting-depth parse error, got: {other:?}"),
            Ok(_) => panic!("deeply nested input should be rejected, not parsed"),
        }
    }

    #[test]
    fn deeply_nested_parentheses_are_rejected_not_overflowing() {
        let depth = 10_000;
        let input = format!("RETURN {}1{}", "(".repeat(depth), ")".repeat(depth));
        assert_depth_error(&input);
    }

    #[test]
    fn deeply_nested_not_chain_is_rejected_not_overflowing() {
        let input = format!("RETURN {}true", "NOT ".repeat(10_000));
        assert_depth_error(&input);
    }

    #[test]
    fn deeply_nested_subqueries_are_rejected_not_overflowing() {
        let input = format!(
            "RETURN {}1{}",
            "VALUE { RETURN ".repeat(2_000),
            " }".repeat(2_000)
        );
        // Either the subquery guard or the expression guard fires first; both
        // are nesting-depth errors.
        assert_depth_error(&input);
    }

    #[test]
    fn every_production_that_nests_or_chains_has_a_limit() {
        let deep = 50_000;
        for (before, open, middle, close, after) in [
            ("RETURN ", "", "1", " + 1", ""),
            ("RETURN ", "", "1", " * 1", ""),
            ("RETURN ", "", "'a'", " || 'a'", ""),
            ("RETURN ", "", "TRUE", " XOR TRUE", ""),
            ("RETURN ", "", "1", " IS NULL", ""),
            ("RETURN ", "", "x", ".a", ""),
            ("RETURN ", "- ", "1", "", ""),
            ("MATCH (x:", "!", "A", "", ") RETURN x"),
            ("MATCH (x:", "(", "A", ")", ") RETURN x"),
            ("MATCH (x)-/", "(", "A", ")", "/->(y) RETURN x"),
            ("RETURN 1 IS TYPED ", "", "INT", " LIST", ""),
            ("RETURN 1 IS TYPED ", "LIST<", "INT", ">", ""),
        ] {
            let text = |count| {
                let (open, close) = (open.repeat(count), close.repeat(count));
                format!("{before}{open}{middle}{close}{after}")
            };
            assert!(parse(&text(10)).is_ok(), "{}", text(10));
            assert_depth_error(&text(deep));
        }
    }

    #[test]
    fn a_long_chain_of_what_is_associative_is_not_deep() {
        let long = 20_000;
        for (before, link, between, after) in [
            ("RETURN ", "TRUE", " OR ", ""),
            ("RETURN ", "1 + x.a = 2", " AND ", ""),
            ("MATCH (x:", "A", "|", ") RETURN x"),
            ("MATCH (x:", "A", "&", ") RETURN x"),
            ("MATCH (x)-/", "A", " | ", "/->(y) RETURN x"),
            ("MATCH (x)-/", "A", " ", "/->(y) RETURN x"),
        ] {
            let chain = vec![link; long].join(between);
            assert!(
                parse(&format!("{before}{chain}{after}")).is_ok(),
                "{link}{between}"
            );
        }
        // The height of one expression is not that of the next.
        let items = vec!["1 + 1 + 1"; 1000].join(", ");
        assert!(parse(&format!("RETURN [{items}]")).is_ok());
    }

    #[test]
    fn moderately_nested_expression_still_parses() {
        // Comfortably below MAX_RECURSION_DEPTH: must not be falsely rejected.
        let depth = Parser::MAX_RECURSION_DEPTH / 4;
        let input = format!("RETURN {}1{}", "(".repeat(depth), ")".repeat(depth));
        assert!(
            parse(&input).is_ok(),
            "nesting below the limit must still parse"
        );
    }
}
