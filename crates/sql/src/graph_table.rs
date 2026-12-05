//! `GRAPH_TABLE ( … )` cut out of SQL text and parsed as GQL.
//!
//! `sqlparser` does not know SQL/PGQ, and the operand of `GRAPH_TABLE` is GQL pattern syntax
//! anyway. So the SQL is tokenized once with `sqlparser`'s tokenizer (which knows where strings,
//! quoted names and comments end), each `GRAPH_TABLE ( … )` operand is parsed by
//! [`leaph_gql::parser::parse_graph_table`], and its tokens are replaced by `graph_table(<n>)`, a
//! table function `sqlparser` parses and the lowering recognises by name and index.

use leaph_gql::ast::GraphTable;
use sqlparser::ast::{
    Expr as SqlExpr, FunctionArg, FunctionArgExpr, ObjectName, ObjectNamePart, TableFunctionArgs,
    Value as SqlValue,
};
use sqlparser::dialect::Dialect;
use sqlparser::parser::ParserError;
use sqlparser::tokenizer::{Location, Token, TokenWithSpan, Tokenizer};

use crate::error::SqlError;

/// The keyword that opens a graph table, and the name of the table function that stands in for it.
const GRAPH_TABLE: &str = "graph_table";

/// The graph tables a statement holds, indexed by the argument of their stand-in.
pub(crate) struct GraphTables {
    /// The graph tables, in the order they appear.
    tables: Vec<GraphTable>,
}

impl GraphTables {
    /// Tokenizes `sql` and cuts every `GRAPH_TABLE ( … )` out of it, returning the tokens for
    /// `sqlparser` with each graph table replaced by its stand-in.
    pub(crate) fn cut(
        dialect: &dyn Dialect,
        sql: &str,
    ) -> Result<(Vec<TokenWithSpan>, Self), SqlError> {
        let tokens = Tokenizer::new(dialect, sql)
            .tokenize_with_location()
            .map_err(ParserError::from)?;
        let mut found = Vec::new();
        let mut index = 0;
        while let Some(token) = tokens.get(index) {
            match opening(&tokens, index) {
                None => index = index.saturating_add(1),
                Some(open) => {
                    let close = closing(&tokens, open).ok_or_else(|| {
                        ParserError::ParserError(format!(
                            "GRAPH_TABLE at {} is not closed",
                            token.span.start
                        ))
                    })?;
                    found.push(Found {
                        keyword: index,
                        open,
                        close,
                    });
                    index = close.saturating_add(1);
                }
            }
        }
        if found.is_empty() {
            return Ok((tokens, Self { tables: Vec::new() }));
        }
        let offsets = Offsets::new(sql);
        let mut kept = Vec::with_capacity(tokens.len());
        let mut tables = Vec::with_capacity(found.len());
        let mut copied = 0;
        for (number, graph_table) in found.iter().enumerate() {
            let before = tokens
                .get(copied..graph_table.keyword)
                .ok_or(SqlError::Offset)?;
            kept.extend_from_slice(before);
            let start = offsets.after(&tokens, graph_table.open)?;
            let end = offsets.at(&tokens, graph_table.close)?;
            let operand = sql.get(start..end).ok_or(SqlError::Offset)?;
            tables.push(leaph_gql::parser::parse_graph_table(operand)?);
            kept.extend(graph_table.stand_in(&tokens, number)?);
            copied = graph_table.close.saturating_add(1);
        }
        kept.extend_from_slice(tokens.get(copied..).ok_or(SqlError::Offset)?);
        Ok((kept, Self { tables }))
    }

    /// The graph table that a `FROM` item standing in for one names, or `None` for any other
    /// `FROM` item.
    pub(crate) fn named(
        &self,
        name: &ObjectName,
        args: Option<&TableFunctionArgs>,
    ) -> Option<&GraphTable> {
        let [ObjectNamePart::Identifier(ident)] = name.0.as_slice() else {
            return None;
        };
        if ident.quote_style.is_some() || ident.value != GRAPH_TABLE {
            return None;
        }
        let Some(TableFunctionArgs {
            args,
            settings: None,
        }) = args
        else {
            return None;
        };
        let [FunctionArg::Unnamed(FunctionArgExpr::Expr(SqlExpr::Value(value)))] = args.as_slice()
        else {
            return None;
        };
        let SqlValue::Number(number, _) = &value.value else {
            return None;
        };
        number
            .parse::<usize>()
            .ok()
            .and_then(|index| self.tables.get(index))
    }
}

/// Where a `GRAPH_TABLE ( … )` sits in the token stream.
struct Found {
    /// The index of `GRAPH_TABLE`.
    keyword: usize,
    /// The index of its `(`.
    open: usize,
    /// The index of the `)` that closes it.
    close: usize,
}

impl Found {
    /// The tokens `graph_table(<number>)` that stand in for this graph table, located where the
    /// keyword and parentheses they replace were, so `sqlparser` reports errors in place.
    fn stand_in(
        &self,
        tokens: &[TokenWithSpan],
        number: usize,
    ) -> Result<[TokenWithSpan; 4], SqlError> {
        let span = |index: usize| {
            tokens
                .get(index)
                .map(|token| token.span)
                .ok_or(SqlError::Offset)
        };
        let (keyword, open, close) = (span(self.keyword)?, span(self.open)?, span(self.close)?);
        Ok([
            TokenWithSpan::new(Token::make_word(GRAPH_TABLE, None), keyword),
            TokenWithSpan::new(Token::LParen, open),
            TokenWithSpan::new(Token::Number(number.to_string(), false), open),
            TokenWithSpan::new(Token::RParen, close),
        ])
    }
}

/// The index of the `(` of the `GRAPH_TABLE (` that begins at `index`, if one does.
fn opening(tokens: &[TokenWithSpan], index: usize) -> Option<usize> {
    let Some(Token::Word(word)) = tokens.get(index).map(|token| &token.token) else {
        return None;
    };
    if word.quote_style.is_some() || !word.value.eq_ignore_ascii_case(GRAPH_TABLE) {
        return None;
    }
    let open = significant(tokens, index.saturating_add(1))?;
    matches!(
        tokens.get(open).map(|token| &token.token),
        Some(Token::LParen)
    )
    .then_some(open)
}

/// The index of the first token at or after `index` that is not whitespace or a comment.
fn significant(tokens: &[TokenWithSpan], index: usize) -> Option<usize> {
    let rest = tokens.get(index..)?;
    let skipped = rest
        .iter()
        .position(|token| !matches!(token.token, Token::Whitespace(_)))?;
    index.checked_add(skipped)
}

/// The index of the `)` that closes the `(` at `open`.
fn closing(tokens: &[TokenWithSpan], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if matches!(token.token, Token::LParen) {
            depth = depth.checked_add(1)?;
        } else if matches!(token.token, Token::RParen) {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// Byte offsets of the tokenizer's line and column locations.
struct Offsets<'a> {
    /// The text the locations point into.
    sql: &'a str,
    /// The byte offset at which each line starts.
    lines: Vec<usize>,
}

impl<'a> Offsets<'a> {
    /// The offsets of `sql`.
    fn new(sql: &'a str) -> Self {
        let lines = std::iter::once(0)
            .chain(sql.match_indices('\n').map(|(at, _)| at.saturating_add(1)))
            .collect();
        Self { sql, lines }
    }

    /// The byte offset of `location` (1-based line, 1-based column in characters).
    fn of(&self, location: Location) -> Result<usize, SqlError> {
        let line = usize::try_from(location.line)
            .ok()
            .and_then(|line| line.checked_sub(1))
            .and_then(|line| self.lines.get(line))
            .copied()
            .ok_or(SqlError::Offset)?;
        let column = usize::try_from(location.column)
            .ok()
            .and_then(|column| column.checked_sub(1))
            .ok_or(SqlError::Offset)?;
        let rest = self.sql.get(line..).ok_or(SqlError::Offset)?;
        rest.char_indices()
            .map(|(at, _)| at)
            .chain(std::iter::once(rest.len()))
            .nth(column)
            .and_then(|at| line.checked_add(at))
            .ok_or(SqlError::Offset)
    }

    /// The byte offset at which the token at `index` starts.
    fn at(&self, tokens: &[TokenWithSpan], index: usize) -> Result<usize, SqlError> {
        let token = tokens.get(index).ok_or(SqlError::Offset)?;
        self.of(token.span.start)
    }

    /// The byte offset just after the one-byte parenthesis at `index`.
    fn after(&self, tokens: &[TokenWithSpan], index: usize) -> Result<usize, SqlError> {
        self.at(tokens, index)?
            .checked_add(1)
            .ok_or(SqlError::Offset)
    }
}
