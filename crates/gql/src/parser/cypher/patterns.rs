//! The patterns that Cypher writes among its expressions.

use crate::ast::{
    AggregateFunc, CompositeQueryExpr, Expr, ExprKind, GraphPattern, LinearQueryStatement,
    MatchStatement, PathPattern, PathPatternExpr, ResultStatement, ReturnBody, ReturnItem,
    ReturnStatement, SetQuantifier, SimpleQueryStatement,
};
use crate::error::GqlError;
use crate::token::Token;

use super::super::helpers::Parser;

impl Parser<'_> {
    /// Parses what a pattern means among expressions: `(a)-->(b)`, whether there is such a path,
    /// and `[(a)-->(b) WHERE … | x]`, the list of what `x` is for each. Nothing where neither
    /// begins.
    pub(in super::super) fn try_parse_cypher_pattern(
        &mut self,
        start: usize,
    ) -> Result<Option<Expr>, GqlError> {
        if !self.is_cypher() {
            return Ok(None);
        }
        if self.at_path_from(0) {
            let pattern = self.parse_cypher_path(start)?;
            let kind = ExprKind::ExistsPattern(Box::new(pattern));
            let span = self.span_since(start);
            return Ok(Some(Expr { span, kind }));
        }
        if self.at_token(&Token::LBracket) && (self.at_path_from(1) || self.at_named_path_from(1)) {
            return self.parse_pattern_comprehension(start).map(Some);
        }
        Ok(None)
    }

    /// Whether a name, `=` and a path are so many tokens from here.
    fn at_named_path_from(&self, apart: usize) -> bool {
        let name = self.peek_ahead(apart);
        matches!(name, Some(Token::Ident(_) | Token::QuotedIdent(_)))
            && self.peek_ahead(apart.saturating_add(1)) == Some(&Token::Eq)
            && self.at_path_from(apart.saturating_add(2))
    }

    /// Whether a node and an edge are so many tokens from here, which an expression in parentheses
    /// and what goes on after it are not.
    fn at_path_from(&self, apart: usize) -> bool {
        if self.peek_ahead(apart) != Some(&Token::LParen) {
            return false;
        }
        let mut open = 0_usize;
        let mut at = apart;
        while let Some(token) = self.peek_ahead(at) {
            at = at.saturating_add(1);
            match token {
                Token::LParen => open = open.saturating_add(1),
                Token::RParen => open = open.saturating_sub(1),
                _ => {}
            }
            if open == 0 {
                break;
            }
        }
        match self.peek_ahead(at) {
            Some(
                Token::MinusLeftBracket
                | Token::LeftArrowBracket
                | Token::RightArrow
                | Token::LeftArrow
                | Token::LeftMinusRight,
            ) => true,
            // `--` is the same sign for the lexer as `-` is.
            Some(Token::Minus) => {
                self.length_ahead(at) > 1
                    && self.peek_ahead(at.saturating_add(1)) == Some(&Token::LParen)
            }
            _ => false,
        }
    }

    /// Parses a path, which a `|` does not go on, as a pattern of its own.
    fn parse_cypher_path(&mut self, start: usize) -> Result<GraphPattern, GqlError> {
        let match_mode = self.parse_match_mode()?;
        let variable = self.try_parse_path_variable_decl();
        let expr = PathPatternExpr::Term(self.parse_path_term()?);
        let span = self.span_since(start);
        let path = PathPattern {
            span,
            variable,
            prefix: None,
            expr,
            extensions: Vec::new(),
        };
        Ok(GraphPattern {
            span,
            match_mode,
            paths: vec![path],
            keep: None,
            where_clause: None,
        })
    }

    /// Parses `[path [WHERE condition] | entry]` into the query that collects the entries.
    fn parse_pattern_comprehension(&mut self, start: usize) -> Result<Expr, GqlError> {
        self.expect_token(&Token::LBracket)?;
        let inner = self.save();
        let mut pattern = self.parse_cypher_path(inner)?;
        if self.eat_keyword("WHERE") {
            pattern.where_clause = Some(self.parse_expr()?);
        }
        self.expect_token(&Token::Pipe)?;
        let entry = self.parse_expr()?;
        let span = self.span_since(inner);
        self.expect_token(&Token::RBracket)?;
        let all = Expr {
            span,
            kind: ExprKind::Aggregate {
                func: AggregateFunc::Collect,
                expr: Some(Box::new(entry)),
                expr2: None,
                distinct: false,
                order_by: None,
                filter: None,
            },
        };
        let item = ReturnItem {
            span,
            expr: all,
            alias: None,
        };
        let result = ReturnStatement {
            span,
            set_quantifier: SetQuantifier::All,
            body: ReturnBody::Items {
                items: vec![item],
                group_by: None,
                having: None,
                order_by: None,
                limit: None,
                offset: None,
            },
        };
        let left = LinearQueryStatement {
            span,
            at_schema: None,
            prefix_bindings: Vec::new(),
            parts: vec![SimpleQueryStatement::Match(MatchStatement {
                span,
                optional: false,
                graph_name: None,
                pattern,
                yield_items: None,
            })],
            result: Some(ResultStatement::Return(Box::new(result))),
        };
        let query = CompositeQueryExpr {
            span,
            left,
            rest: Vec::new(),
        };
        Ok(Expr {
            span: self.span_since(start),
            kind: ExprKind::ValueSubquery(Box::new(query)),
        })
    }
}
