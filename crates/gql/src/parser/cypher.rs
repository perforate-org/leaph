//! openCypher as a second source language.
//!
//! A Cypher query reads into the GQL AST that means the same, so it type-checks, plans and runs
//! exactly as that GQL does. Clause by clause:
//!
//! | Cypher | GQL |
//! |---|---|
//! | `MATCH`, `OPTIONAL MATCH` (with `WHERE`) | the same, in `DIFFERENT EDGES` mode |
//! | `WITH items [ORDER BY] [SKIP] [LIMIT] [WHERE c]` | `RETURN items … NEXT FILTER c` |
//! | `UNWIND list AS x` | `FOR x IN list` |
//! | `RETURN [DISTINCT] items [ORDER BY] [SKIP] [LIMIT]` | the same |
//! | `UNION [ALL]` | the same |
//! | `CREATE pattern` | `INSERT pattern` |
//! | `MERGE pattern [ON MATCH SET …] [ON CREATE SET …]` | the same (the `cypher` extension) |
//! | `SET n.p = v`, `n = map`, `n += {…}`, `n:A:B` | `SET` items, one per property or label |
//! | `REMOVE n.p`, `n:A:B` | `REMOVE` items, one per property or label |
//! | `[DETACH] DELETE` | the same |
//! | `SEARCH` (with the `gleaph` feature) | the same |
//!
//! Inside patterns `:A:B` is `:A&B`, `-[r*1..3]->` is `-[r]->{1,3}`, `--` is `-`, and
//! `shortestPath(…)` is `ANY SHORTEST …`. Cypher function names GQL spells differently are
//! renamed (`toUpper` is `UPPER`, `collect` is `COLLECT_LIST`, `toInteger(x)` is
//! `CAST(x AS INT)`). Everything else is refused with an error naming it, rather than read with a
//! meaning Cypher does not give it.

mod functions;

use crate::ast::{
    CompositeQueryExpr, Expr, ExprKind, FilterStatement, ForStatement, GqlProgram, InsertStatement,
    IsOrColon, LinearQueryStatement, MatchMode, MatchModeEdgeKeyword, NextStatement, RemoveItem,
    RemoveStatement, ResultStatement, SetItem, SetOp, SetStatement, SimpleQueryStatement,
    Statement, StatementBlock, TransactionActivity,
};
use crate::error::GqlError;
use crate::lexer::{self, Language};
use crate::token::Token;

use super::helpers::Parser;

/// Parses an openCypher query into the GQL program that means the same.
///
/// # Errors
///
/// [`GqlError::Parse`] when `input` is not a Cypher query this crate reads, including the
/// Cypher constructs it refuses (such as `CALL` and `FOREACH`).
pub fn parse_cypher(input: &str) -> Result<GqlProgram, GqlError> {
    let tokens = functions::rewrite(lexer::tokenize_cypher(input)?)?;
    let mut parser = Parser::with_language(&tokens, Language::Cypher);
    let start = parser.save();
    let block = parser.parse_cypher_query()?;
    if !parser.at_end() {
        return Err(parser.expected("a Cypher clause or end of input"));
    }
    let span = parser.span_since(start);
    Ok(GqlProgram {
        span,
        session_activity: Vec::new(),
        transaction_activity: Some(TransactionActivity {
            span,
            start: None,
            body: Some(block),
            end: None,
        }),
        #[cfg(feature = "gleaph")]
        doc_comments: Vec::new(),
    })
}

/// A Cypher construct this crate refuses, named in its error.
#[derive(Clone, Copy, Debug)]
enum Refused {
    Call,
    Foreach,
    LoadCsv,
    Use,
}

impl Refused {
    /// The construct a clause keyword begins, if it is one this crate refuses.
    fn at(parser: &Parser<'_>) -> Option<Self> {
        [
            ("CALL", Self::Call),
            ("FOREACH", Self::Foreach),
            ("LOAD", Self::LoadCsv),
            ("USE", Self::Use),
        ]
        .into_iter()
        .find(|(keyword, _)| parser.at_keyword(keyword))
        .map(|(_, refused)| refused)
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Call => "CALL (procedures and subqueries)",
            Self::Foreach => "FOREACH",
            Self::LoadCsv => "LOAD CSV",
            Self::Use => "USE",
        }
    }
}

/// The clauses of one query part: the clauses up to a `WITH`, a `RETURN` or the end.
struct Part {
    start: usize,
    clauses: Vec<SimpleQueryStatement>,
}

impl Part {
    fn new(start: usize) -> Self {
        Self {
            start,
            clauses: Vec::new(),
        }
    }

    fn finish(self, parser: &Parser<'_>, result: Option<ResultStatement>) -> LinearQueryStatement {
        LinearQueryStatement {
            span: parser.span_since(self.start),
            at_schema: None,
            prefix_bindings: Vec::new(),
            parts: self.clauses,
            result,
        }
    }

    fn modifies_data(&self) -> bool {
        self.clauses
            .iter()
            .any(SimpleQueryStatement::is_data_modification)
    }
}

impl Parser<'_> {
    /// Parses a Cypher query: single queries joined by `UNION [ALL]`, where a single query's
    /// `WITH`s chain its parts with `NEXT`.
    fn parse_cypher_query(&mut self) -> Result<StatementBlock, GqlError> {
        let start = self.save();
        let mut parts = self.parse_cypher_single_query()?;
        if !self.at_keyword("UNION") {
            let mut parts = parts.into_iter();
            let first = parts
                .next()
                .ok_or_else(|| self.expected("a Cypher clause"))?;
            let next = parts
                .map(|part| NextStatement {
                    span: part.span,
                    yield_items: None,
                    statement: query(part),
                })
                .collect();
            return Ok(StatementBlock {
                span: self.span_since(start),
                first: query(first),
                next,
            });
        }
        let left = self.single_part(parts.drain(..))?;
        let mut rest = Vec::new();
        while self.eat_keyword("UNION") {
            let op = if self.eat_keyword("ALL") {
                SetOp::UnionAll
            } else {
                SetOp::Union
            };
            let right = self.parse_cypher_single_query()?;
            rest.push((op, self.single_part(right)?));
        }
        Ok(StatementBlock {
            span: self.span_since(start),
            first: Statement::Query(Box::new(CompositeQueryExpr {
                span: self.span_since(start),
                left,
                rest,
            })),
            next: Vec::new(),
        })
    }

    /// The one part of a single query joined by `UNION`: GQL's set operators join linear
    /// queries, which a `WITH` would split.
    fn single_part(
        &self,
        parts: impl IntoIterator<Item = LinearQueryStatement>,
    ) -> Result<LinearQueryStatement, GqlError> {
        let mut parts = parts.into_iter();
        match (parts.next(), parts.next()) {
            (Some(part), None) => Ok(part),
            _ => Err(self.error("unsupported Cypher construct: WITH inside a UNION branch")),
        }
    }

    /// Parses a single query into its parts, one per `WITH` and one for the end.
    fn parse_cypher_single_query(&mut self) -> Result<Vec<LinearQueryStatement>, GqlError> {
        let mut done = Vec::new();
        let mut part = Part::new(self.save());
        loop {
            if let Some(refused) = Refused::at(self) {
                return Err(self.error(format!(
                    "unsupported Cypher construct: {}",
                    refused.describe()
                )));
            }
            if self.eat_keyword("RETURN") {
                let result = ResultStatement::Return(Box::new(self.parse_return_statement()?));
                done.push(part.finish(self, Some(result)));
                return Ok(done);
            }
            if self.eat_keyword("WITH") {
                let projection = self.parse_return_statement()?;
                done.push(part.finish(self, Some(ResultStatement::Return(Box::new(projection)))));
                part = Part::new(self.save());
                if self.eat_keyword("WHERE") {
                    let condition = self.parse_expr()?;
                    part.clauses
                        .push(SimpleQueryStatement::Filter(FilterStatement {
                            span: self.span_since(part.start),
                            where_keyword: true,
                            condition,
                        }));
                }
                continue;
            }
            match self.parse_cypher_clause()? {
                Some(clause) => part.clauses.push(clause),
                None => break,
            }
        }
        if part.clauses.is_empty() {
            return Err(self.expected("a Cypher clause"));
        }
        if !part.modifies_data() {
            return Err(self.error("a Cypher query that changes no data must end with RETURN"));
        }
        done.push(part.finish(self, None));
        Ok(done)
    }

    /// Parses one reading or updating clause, or returns `None` at anything else.
    fn parse_cypher_clause(&mut self) -> Result<Option<SimpleQueryStatement>, GqlError> {
        if self.at_keyword("MATCH")
            || (self.at_keyword("OPTIONAL") && self.at_keyword_ahead(1, "MATCH"))
        {
            let mut statement = self.parse_match_statement()?;
            // A Cypher MATCH never binds one relationship twice unless it says otherwise.
            statement
                .pattern
                .match_mode
                .get_or_insert(MatchMode::DifferentEdges {
                    keyword: MatchModeEdgeKeyword::Relationships,
                });
            return Ok(Some(SimpleQueryStatement::Match(statement)));
        }
        if self.at_keyword("UNWIND") {
            return self.parse_unwind().map(Some);
        }
        #[cfg(feature = "gleaph")]
        if self.at_keyword("SEARCH") {
            return Ok(Some(SimpleQueryStatement::Search(
                self.parse_search_statement()?,
            )));
        }
        if self.at_keyword("CREATE") {
            let start = self.save();
            self.advance();
            let patterns = self.parse_insert_graph_pattern()?;
            return Ok(Some(SimpleQueryStatement::Insert(InsertStatement {
                span: self.span_since(start),
                graph_name: None,
                patterns,
            })));
        }
        if self.at_keyword("MERGE") {
            return Ok(Some(SimpleQueryStatement::Merge(
                self.parse_merge_statement()?,
            )));
        }
        if self.at_keyword("SET") {
            return self.parse_cypher_set().map(Some);
        }
        if self.at_keyword("REMOVE") {
            return self.parse_cypher_remove().map(Some);
        }
        if self.at_keyword("DELETE") || self.at_keyword("DETACH") {
            return Ok(Some(SimpleQueryStatement::Delete(
                self.parse_delete_statement()?,
            )));
        }
        Ok(None)
    }

    /// Parses `UNWIND list AS x`, GQL's `FOR x IN list`.
    fn parse_unwind(&mut self) -> Result<SimpleQueryStatement, GqlError> {
        let start = self.save();
        self.expect_keyword("UNWIND")?;
        let list = self.parse_expr()?;
        self.expect_keyword("AS")?;
        let variable = self.expect_ident()?;
        Ok(SimpleQueryStatement::For(ForStatement {
            span: self.span_since(start),
            variable,
            list,
            ordinality: None,
        }))
    }

    /// Parses `SET item, …`, where `n += {k: v, …}` sets each listed property and `n:A:B` adds
    /// each label.
    fn parse_cypher_set(&mut self) -> Result<SimpleQueryStatement, GqlError> {
        let start = self.save();
        self.expect_keyword("SET")?;
        let mut items = Vec::new();
        loop {
            self.parse_cypher_set_item(&mut items)?;
            if !self.eat_token(&Token::Comma) {
                break;
            }
        }
        Ok(SimpleQueryStatement::Set(SetStatement {
            span: self.span_since(start),
            items,
        }))
    }

    pub(super) fn parse_cypher_set_item(
        &mut self,
        items: &mut Vec<SetItem>,
    ) -> Result<(), GqlError> {
        let start = self.save();
        let variable = self.expect_ident()?;
        if self.eat_token(&Token::Dot) {
            let property = self.expect_ident()?;
            self.expect_token(&Token::Eq)?;
            let value = self.parse_expr()?;
            items.push(SetItem::Property {
                span: self.span_since(start),
                variable,
                property,
                value,
            });
        } else if self.eat_token(&Token::Eq) {
            let value = self.parse_expr()?;
            items.push(SetItem::AllProperties {
                span: self.span_since(start),
                variable,
                value,
            });
        } else if self.at_token(&Token::Plus) && self.peek_ahead(1) == Some(&Token::Eq) {
            self.advance();
            self.advance();
            let value = self.parse_expr()?;
            for (property, value) in map_entries(value)
                .ok_or_else(|| self.error("SET … += takes a map literal, such as {name: 'x'}"))?
            {
                items.push(SetItem::Property {
                    span: self.span_since(start),
                    variable: variable.clone(),
                    property,
                    value,
                });
            }
        } else if self.at_token(&Token::Colon) {
            for label in self.parse_cypher_labels()? {
                items.push(SetItem::Label {
                    span: self.span_since(start),
                    variable: variable.clone(),
                    label,
                    is_or_colon: IsOrColon::Colon,
                });
            }
        } else {
            return Err(self.expected("'.', '=', '+=' or ':' after the variable of a SET item"));
        }
        Ok(())
    }

    /// Parses `REMOVE item, …`, where `n:A:B` removes each label.
    fn parse_cypher_remove(&mut self) -> Result<SimpleQueryStatement, GqlError> {
        let start = self.save();
        self.expect_keyword("REMOVE")?;
        let mut items = Vec::new();
        loop {
            let item_start = self.save();
            let variable = self.expect_ident()?;
            if self.eat_token(&Token::Dot) {
                items.push(RemoveItem::Property {
                    span: self.span_since(item_start),
                    variable,
                    property: self.expect_ident()?,
                });
            } else if self.at_token(&Token::Colon) {
                for label in self.parse_cypher_labels()? {
                    items.push(RemoveItem::Label {
                        span: self.span_since(item_start),
                        variable: variable.clone(),
                        label,
                        is_or_colon: IsOrColon::Colon,
                    });
                }
            } else {
                return Err(self.expected("'.' or ':' after the variable of a REMOVE item"));
            }
            if !self.eat_token(&Token::Comma) {
                break;
            }
        }
        Ok(SimpleQueryStatement::Remove(RemoveStatement {
            span: self.span_since(start),
            items,
        }))
    }

    /// Parses `:A:B…`, the labels a `SET` or `REMOVE` item names.
    fn parse_cypher_labels(&mut self) -> Result<Vec<String>, GqlError> {
        let mut labels = Vec::new();
        while self.eat_token(&Token::Colon) {
            labels.push(self.expect_ident()?);
        }
        Ok(labels)
    }
}

/// A query statement of one linear query.
fn query(part: LinearQueryStatement) -> Statement {
    Statement::Query(Box::new(CompositeQueryExpr {
        span: part.span,
        left: part,
        rest: Vec::new(),
    }))
}

/// The entries of a map literal, or `None` for any other expression.
fn map_entries(expr: Expr) -> Option<Vec<(String, Expr)>> {
    match expr.kind {
        ExprKind::RecordLiteral(entries) | ExprKind::RecordConstructor(entries) => Some(entries),
        _ => None,
    }
}
