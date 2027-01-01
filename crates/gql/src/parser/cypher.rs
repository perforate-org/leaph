//! openCypher as a second source language.
//!
//! A Cypher query reads into the GQL AST that means the same, so it type-checks, plans and runs
//! exactly as that GQL does. Clause by clause:
//!
//! | Cypher | GQL |
//! |---|---|
//! | `MATCH`, `OPTIONAL MATCH` (with `WHERE`) | the same, in `DIFFERENT EDGES` mode |
//! | `WITH items [ORDER BY] [SKIP] [LIMIT] [WHERE c]` | `RETURN items … NEXT FILTER c`, or `FILTER c RETURN items` where `c` reads what `items` leave out |
//! | `WITH *, x AS y` and `RETURN *, x AS y` | `LET y = x RETURN *` |
//! | `UNWIND list AS x` | `FOR x IN list` |
//! | `RETURN [DISTINCT] items [ORDER BY] [SKIP] [LIMIT]` | the same |
//! | `UNION [ALL]` | the same; a side that has a `WITH` is a `CALL { … }` |
//! | `CREATE pattern` | `INSERT pattern`, `SET n += $map` for a node or an edge that is given a map, and `LET p = PATH[…]` for a path that has a name |
//! | `MERGE pattern [ON MATCH SET …] [ON CREATE SET …]` | the same (the `cypher` extension) |
//! | `SET n.p = v`, `n = map`, `n += map`, `n:A:B` | `SET` items (`+=` is the `cypher` extension); a map that is not written out is its `properties` |
//! | `REMOVE n.p`, `n:A:B` | `REMOVE` items, one per property or label |
//! | `[DETACH] DELETE` | the same, after a `LET` for what is no variable |
//! | `SEARCH` (with the `gleaph` feature) | the same |
//!
//! Inside patterns `:A:B` is `:A&B`, `-[r*1..3]->` is `-[r]->{1,3}`, `--` is `-`, and
//! `shortestPath(…)` is `ANY SHORTEST …`. Cypher function names GQL spells differently are
//! renamed (`toUpper` is `UPPER`, `collect` is `COLLECT_LIST`, `type` is `LABEL`). `a < b < c` is
//! `a < b AND b < c`, `a % b` is `MOD(a, b)`, `a ^ b` is `POWER(a, b)` and `a =~ b` is
//! `regexp_like` of the whole of `a`. Words that are keywords of GQL alone are names. Everything
//! else is refused with an error naming it, rather than read with a
//! meaning Cypher does not give it.

mod functions;
mod names;
mod patterns;

use crate::ast::{
    CompositeQueryExpr, CypherFunction, Expr, ExprKind, FilterStatement, ForStatement, GqlProgram,
    InlineProcedureCall, InlineProcedureScope, InsertElement, InsertPathPattern, InsertStatement,
    IsOrColon, LetBinding, LetStatement, LinearQueryStatement, NextStatement, ObjectName,
    Overriding, PropertyMapWrite, RemoveItem, RemoveStatement, ResultStatement, ReturnBody,
    ReturnItem, ReturnStatement, SetItem, SetOp, SetQuantifier, SetStatement, SimpleQueryStatement,
    Statement, StatementBlock, TransactionActivity, YieldItem, for_each_immediate_child_expr,
};
use crate::error::GqlError;
use crate::lexer::{self, Language};
use crate::token::Token;

use super::helpers::Parser;
use super::placed;

/// How a name begins that no query is to have, as those do that the planner makes up.
const MADE_UP: &str = "__anon_";

/// The name of a new node or edge that the query has none for, which is given a map at `start`.
pub(super) fn given_a_map(start: usize) -> String {
    format!("{MADE_UP}m{start}")
}

/// Parses an openCypher query into the GQL program that means the same.
///
/// # Errors
///
/// [`GqlError::Parse`] when `input` is not a Cypher query this crate reads, including the
/// Cypher constructs it refuses (such as `CALL` and `FOREACH`). Its message ends with where the
/// text stops being Cypher.
pub fn parse_cypher(input: &str) -> Result<GqlProgram, GqlError> {
    // A `;` may end the one query there is.
    let query = input.trim_end();
    let query = query.strip_suffix(';').unwrap_or(query);
    let read = lexer::tokenize_cypher_or_misread(query).map_err(|misread| misread.placed(input))?;
    let tokens = functions::rewrite(read.tokens)?;
    let mut parser = Parser::with_language(&tokens, Language::Cypher);
    let start = parser.save();
    let block = placed(input, &mut parser, |parser| {
        let block = parser.parse_cypher_query()?;
        parser.end("a Cypher clause or end of input")?;
        Ok(block)
    })?;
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
        let parts = self.parse_cypher_single_query()?;
        if !self.at_keyword("UNION") {
            let is_write = parts.iter().any(|part| {
                let mut clauses = part.parts.iter();
                clauses.any(SimpleQueryStatement::is_data_modification)
            });
            let mut parts = parts.into_iter();
            let first = parts
                .next()
                .ok_or_else(|| self.expected("a Cypher clause"))?;
            let mut names = is_write.then(|| projected(&first)).flatten();
            let next = parts
                .map(|part| {
                    let after = is_write.then(|| projected(&part)).flatten();
                    NextStatement {
                        span: part.span,
                        yield_items: std::mem::replace(&mut names, after),
                        statement: query(part),
                    }
                })
                .collect();
            return Ok(StatementBlock {
                span: self.span_since(start),
                first: query(first),
                next,
            });
        }
        let left = nested(parts).ok_or_else(|| self.expected("a Cypher clause"))?;
        let mut rest = Vec::new();
        while self.eat_keyword("UNION") {
            let op = if self.eat_keyword("ALL") {
                SetOp::UnionAll
            } else {
                SetOp::Union
            };
            let right = self.parse_cypher_single_query()?;
            let right = nested(right).ok_or_else(|| self.expected("a Cypher clause"))?;
            rest.push((op, right));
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

    /// Parses a single query into its parts, each name in which stands for one thing.
    fn parse_cypher_single_query(&mut self) -> Result<Vec<LinearQueryStatement>, GqlError> {
        let parts = self.parse_cypher_parts()?;
        names::check(&parts)?;
        Ok(parts)
    }

    /// Parses a single query into its parts, one per `WITH` and one for the end.
    fn parse_cypher_parts(&mut self) -> Result<Vec<LinearQueryStatement>, GqlError> {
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
                let result = self.parse_cypher_projection(&mut part.clauses)?;
                done.push(part.finish(self, Some(ResultStatement::Return(Box::new(result)))));
                return Ok(done);
            }
            if self.eat_keyword("WITH") {
                let projection = self.parse_cypher_projection(&mut part.clauses)?;
                let start = self.save();
                let mut next = Vec::new();
                if self.eat_keyword("WHERE") {
                    let condition = self.parse_expr()?;
                    let clauses = if reads_before(&condition, &projection) {
                        &mut part.clauses
                    } else {
                        &mut next
                    };
                    clauses.push(SimpleQueryStatement::Filter(FilterStatement {
                        span: self.span_since(start),
                        where_keyword: true,
                        condition,
                    }));
                }
                done.push(part.finish(self, Some(ResultStatement::Return(Box::new(projection)))));
                part = Part {
                    start,
                    clauses: next,
                };
                continue;
            }
            if !self.parse_cypher_clause(&mut part.clauses)? {
                break;
            }
        }
        if self.peek().is_some() && !self.at_keyword("UNION") {
            return Err(self.expected("a Cypher clause or end of input"));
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

    /// Parses what follows `RETURN` or `WITH`, up to a `WHERE`. What GQL says in clauses of their
    /// own goes after `clauses`: the other items beside a `*`, and how its rows are ordered and
    /// counted.
    fn parse_cypher_projection(
        &mut self,
        clauses: &mut Vec<SimpleQueryStatement>,
    ) -> Result<ReturnStatement, GqlError> {
        let result = self.parse_return_statement()?;
        if !matches!(result.body, ReturnBody::Star) {
            return Ok(result);
        }
        let start = self.save();
        let mut bindings = Vec::new();
        while self.eat_token(&Token::Comma) {
            let item = self.parse_return_item()?;
            let variable = match (item.alias, &item.expr.kind) {
                (Some(alias), _) => alias,
                (None, ExprKind::Variable(_)) => continue,
                (None, _) => return Err(self.expected("AS after what is beside a '*'")),
            };
            bindings.push(LetBinding {
                span: item.span,
                variable,
                value: item.expr,
            });
        }
        if !bindings.is_empty() {
            clauses.push(SimpleQueryStatement::Let(LetStatement {
                span: self.span_since(start),
                bindings,
            }));
        }
        let paged = self.parse_order_by_and_page()?;
        clauses.extend(paged.order_by.map(SimpleQueryStatement::OrderBy));
        clauses.extend(paged.offset.map(SimpleQueryStatement::Offset));
        clauses.extend(paged.limit.map(SimpleQueryStatement::Limit));
        Ok(result)
    }

    /// Parses `[DETACH] DELETE` after `clauses`, where GQL binds what is no variable before.
    fn parse_cypher_delete(
        &mut self,
        clauses: &mut Vec<SimpleQueryStatement>,
    ) -> Result<(), GqlError> {
        let mut delete = self.parse_delete_statement()?;
        let mut bindings = Vec::new();
        for (number, item) in delete.items.iter_mut().enumerate() {
            if matches!(item.kind, ExprKind::Variable(_)) {
                continue;
            }
            let variable = format!("{MADE_UP}d{number}");
            let kind = std::mem::replace(&mut item.kind, ExprKind::Variable(variable.clone()));
            bindings.push(LetBinding {
                span: item.span,
                variable,
                value: Expr {
                    span: item.span,
                    kind,
                },
            });
        }
        if !bindings.is_empty() {
            clauses.push(SimpleQueryStatement::Let(LetStatement {
                span: delete.span,
                bindings,
            }));
        }
        clauses.push(SimpleQueryStatement::Delete(delete));
        Ok(())
    }

    /// Parses `CREATE` or `MERGE` after `clauses`, where GQL binds a path of what is inserted in a
    /// clause of its own.
    fn parse_cypher_insert(
        &mut self,
        clauses: &mut Vec<SimpleQueryStatement>,
    ) -> Result<(), GqlError> {
        let start = self.save();
        let mut bindings = Vec::new();
        let clause = if self.eat_keyword("CREATE") {
            let patterns = self.comma_list(|parser| {
                let path = parser.try_parse_path_variable_decl();
                let mut pattern = parser.parse_insert_path_pattern()?;
                bindings.extend(path.map(|path| bound_path(path, &mut pattern)));
                Ok(pattern)
            })?;
            SimpleQueryStatement::Insert(InsertStatement {
                span: self.span_since(start),
                graph_name: None,
                patterns,
                overriding: Overriding::Unsaid,
            })
        } else {
            self.expect_keyword("MERGE")?;
            let path = self.try_parse_path_variable_decl();
            let mut merge = self.parse_merge_after_keyword(start)?;
            bindings.extend(path.map(|path| bound_path(path, &mut merge.pattern)));
            SimpleQueryStatement::Merge(merge)
        };
        let items = std::mem::take(&mut self.maps);
        if !items.is_empty() && matches!(clause, SimpleQueryStatement::Merge(_)) {
            return Err(
                self.error("MERGE looks for properties that are written out, not for a map")
            );
        }
        clauses.push(clause);
        if !items.is_empty() {
            clauses.push(SimpleQueryStatement::Set(SetStatement {
                span: self.span_since(start),
                items,
            }));
        }
        if !bindings.is_empty() {
            clauses.push(SimpleQueryStatement::Let(LetStatement {
                span: self.span_since(start),
                bindings,
            }));
        }
        Ok(())
    }

    /// Parses one reading or updating clause after `clauses`, and whether there was one.
    fn parse_cypher_clause(
        &mut self,
        clauses: &mut Vec<SimpleQueryStatement>,
    ) -> Result<bool, GqlError> {
        if self.at_keyword("DELETE") || self.at_keyword("DETACH") {
            self.parse_cypher_delete(clauses)?;
            return Ok(true);
        }
        if self.at_keyword("CREATE") || self.at_keyword("MERGE") {
            self.parse_cypher_insert(clauses)?;
            return Ok(true);
        }
        let clause = self.parse_plain_clause()?;
        let is_there = clause.is_some();
        clauses.extend(clause);
        Ok(is_there)
    }

    /// Parses a clause that GQL says in one too, or returns `None` at anything else.
    fn parse_plain_clause(&mut self) -> Result<Option<SimpleQueryStatement>, GqlError> {
        if self.at_keyword("MATCH")
            || (self.at_keyword("OPTIONAL") && self.at_keyword_ahead(1, "MATCH"))
        {
            let statement = self.parse_match_statement()?;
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
        if self.at_keyword("SET") {
            return self.parse_cypher_set().map(Some);
        }
        if self.at_keyword("REMOVE") {
            return self.parse_cypher_remove().map(Some);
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

    /// Parses `SET item, …`, where `n += map` merges the map into the properties and `n:A:B`
    /// adds each label.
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
        // The element may be in parentheses.
        let variable = if self.eat_token(&Token::LParen) {
            let variable = self.expect_ident()?;
            self.expect_token(&Token::RParen)?;
            variable
        } else {
            self.expect_ident()?
        };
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
        } else if let Some(write) = self
            .eat_token(&Token::Eq)
            .then_some(PropertyMapWrite::Replace)
            .or_else(|| self.eat_merge_assign())
        {
            let value = mapped(self.parse_expr()?);
            items.push(SetItem::AllProperties {
                span: self.span_since(start),
                variable,
                value,
                write,
            });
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

/// The binding of `variable` to the path that `pattern` inserts, each part of which gets a name.
fn bound_path(variable: String, pattern: &mut InsertPathPattern) -> LetBinding {
    let parts = pattern.elements.iter_mut().enumerate();
    let elements = parts.map(|(at, part)| {
        let (span, name) = match part {
            InsertElement::Node(node) => (node.span, &mut node.variable),
            InsertElement::Edge(edge) => (edge.span, &mut edge.variable),
        };
        let name = name.get_or_insert_with(|| format!("{MADE_UP}{variable}_{at}"));
        Expr {
            span,
            kind: ExprKind::Variable(name.clone()),
        }
    });
    let elements = elements.collect();
    LetBinding {
        span: pattern.span,
        variable,
        value: Expr {
            span: pattern.span,
            kind: ExprKind::PathConstructor { elements },
        },
    }
}

/// `value` as a map: a map that is written out, or else the properties of what it is, which are its
/// own fields where it is a map.
fn mapped(value: Expr) -> Expr {
    if matches!(value.kind, ExprKind::RecordLiteral(_)) {
        return value;
    }
    Expr {
        span: value.span,
        kind: ExprKind::FunctionCall {
            name: ObjectName::simple(CypherFunction::Properties.name().to_owned()),
            args: vec![value],
            distinct: false,
        },
    }
}

/// Whether the condition of a `WITH`, which has `projection`, reads variables that it leaves out,
/// and none that it makes: such a condition is met before or after alike. Of a projection that
/// makes one row of several, only what tells those apart is there to be read.
fn reads_before(condition: &Expr, projection: &ReturnStatement) -> bool {
    let ReturnBody::Items {
        items,
        order_by: _,
        limit: None,
        offset: None,
        ..
    } = &projection.body
    else {
        return false;
    };
    let mut read = Vec::new();
    variables(condition, &mut read);
    let (mut is_left_out, mut is_made) = (false, false);
    for name in read {
        let mut named = items
            .iter()
            .filter_map(|item| match (&item.alias, &item.expr.kind) {
                (Some(alias), kind) => Some((alias, *kind == ExprKind::Variable(alias.clone()))),
                (None, ExprKind::Variable(own)) => Some((own, true)),
                (None, _) => None,
            });
        match named.find(|(own, _)| **own == name) {
            Some((_, is_same)) => is_made |= !is_same,
            None => is_left_out = true,
        }
    }
    let is_whole = projection.set_quantifier != SetQuantifier::Distinct
        && !items.iter().any(|item| has_aggregate(&item.expr));
    is_left_out && !is_made && (is_whole || reads_only(condition, items))
}

/// The names that the `WITH` at the end of `part` gives, if it says them all. A query that writes
/// is told them, as GQL has the elements that it leaves out stay known to what writes them later.
fn projected(part: &LinearQueryStatement) -> Option<Vec<YieldItem>> {
    let Some(ResultStatement::Return(result)) = &part.result else {
        return None;
    };
    let ReturnBody::Items { items, .. } = &result.body else {
        return None;
    };
    let named = items.iter().map(|item| {
        let name = match (&item.alias, &item.expr.kind) {
            (Some(alias), _) => alias.clone(),
            (None, ExprKind::Variable(name)) => name.clone(),
            (None, _) => return None,
        };
        Some(YieldItem {
            span: item.span,
            name,
            alias: None,
        })
    });
    named.collect()
}

/// Adds the variables in `expr` to `read`.
fn variables(expr: &Expr, read: &mut Vec<String>) {
    if let ExprKind::Variable(name) = &expr.kind {
        read.push(name.clone());
    }
    for_each_immediate_child_expr(expr, |child| variables(child, read));
}

/// Whether an aggregate is in `expr`.
fn has_aggregate(expr: &Expr) -> bool {
    let mut has = matches!(expr.kind, ExprKind::Aggregate { .. });
    for_each_immediate_child_expr(expr, |child| has |= has_aggregate(child));
    has
}

/// Whether `expr` is made of nothing but values and what `items` are.
fn reads_only(expr: &Expr, items: &[ReturnItem]) -> bool {
    if items.iter().any(|item| item.expr == *expr) {
        return true;
    }
    let mut is_so = !matches!(expr.kind, ExprKind::Variable(_));
    for_each_immediate_child_expr(expr, |child| is_so &= reads_only(child, items));
    is_so
}

/// `parts`, those of a single query, in one: what comes before a `WITH` is called for its rows, as
/// GQL's set operators join queries of one part.
fn nested(parts: Vec<LinearQueryStatement>) -> Option<LinearQueryStatement> {
    parts.into_iter().reduce(|before, mut part| {
        let call = InlineProcedureCall {
            span: before.span,
            optional: false,
            use_graph: None,
            scope: InlineProcedureScope::ImplicitAll,
            body: Box::new(CompositeQueryExpr {
                span: before.span,
                left: before,
                rest: Vec::new(),
            }),
        };
        let call = SimpleQueryStatement::InlineProcedureCall(call);
        part.parts.insert(0, call);
        part
    })
}

/// A query statement of one linear query.
fn query(part: LinearQueryStatement) -> Statement {
    Statement::Query(Box::new(CompositeQueryExpr {
        span: part.span,
        left: part,
        rest: Vec::new(),
    }))
}
