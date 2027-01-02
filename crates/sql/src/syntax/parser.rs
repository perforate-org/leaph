//! SQL tokens as a tree, by recursive descent.
//!
//! The grammar is PostgreSQL's, cut down to the forms in [`super::ast`]. A form PostgreSQL has
//! but this front end does not lower is refused here, at the place it begins, with
//! [`SqlError::Unsupported`] and the [`Construct`] it is; anything else that does not parse is a
//! [`SqlError::Syntax`] error.

mod aiming;
mod asked;
mod block;
mod change;
mod copying;
mod ddl;
mod domain;
mod enumeration;
mod explaining;
mod filling;
mod grant;
mod grouping;
mod keywords;
mod listed;
mod merge;
mod numbering;
mod prepared;
mod query;
mod reacting;
mod renaming;
mod routine;
mod session;
mod spoken;
mod steps;
mod storing;
mod tending;
mod view;
mod window;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use leaph_decimal::Decimal;
use leaph_gql::ast::{BinaryOp, CmpOp, Keyword, TruthValue, UnaryOp, ValueType};
use leaph_gql::chain::{MAX_HEIGHT, balanced, height_of};
use leaph_gql::postgres::{CatalogFunction, Drawn, PostgresFunction};
use leaph_gql::{GqlError, Value};
use leaph_gql_eval::cast::eval_cast_expr;

use self::enumeration::Spelt;
use self::listed::is_expanding;
use self::query::{Common, Size};
use self::routine::Takes;
use super::ast::{
    Argument, Branch, Change, Duplicates, Expr, ExprKind, Function, LetterCase, Name, Negation,
    Operator, Ordering, Over, Place, Qualifier, Quantity, Registry, Spelling, Statement, Symmetry,
    Type, Whole, contrary,
};
use super::lexer::{self, Kind, Symbol, Token};
use crate::aims::Aims;
use crate::catalog::OWN_SCHEMA;
use crate::copying::CopyStatement;
use crate::error::{self, Construct, Location, SqlError};
use crate::locks::{self, Lock, LockAct};
use crate::session::Session;
use crate::views::{Known, Mentions, NoViews, Views};
use crate::{Effect, Recall, Source, sets};

/// Functions that are called by their name alone, without `( )`.
const CALLED: &[&str] = &[
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "localtime",
    "localtimestamp",
    "session_user",
    "user",
];

/// Those of them that take in `( )` how many digits of a second they tell, and the type of that.
const CLOCKS: &[(&str, &str)] = &[
    ("current_time", "timetz"),
    ("current_timestamp", "timestamptz"),
    ("localtime", "time"),
    ("localtimestamp", "timestamp"),
];

/// Words that are names, and never an alias unless `AS` comes before them: `UPDATE t SET` has none.
const APART: &[&str] = &["over", "set"];

/// Words that are never a name unless quoted, so that a clause keyword is never read as an
/// alias: PostgreSQL's reserved words.
const RESERVED: &[&str] = &[
    "all",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "between",
    "both",
    "case",
    "cast",
    "check",
    "collate",
    "column",
    "constraint",
    "create",
    "cross",
    "default",
    "desc",
    "distinct",
    "do",
    "else",
    "end",
    "except",
    "exists",
    "false",
    "fetch",
    "for",
    "foreign",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "ilike",
    "in",
    "inner",
    "intersect",
    "into",
    "is",
    "join",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "natural",
    "not",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "similar",
    "some",
    "table",
    "tablesample",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "using",
    "values",
    "when",
    "where",
    "window",
    "with",
];

/// Clause keywords that may follow a statement in PostgreSQL but are not lowered.
const CLAUSES: &[&str] = &[
    "fetch",
    "for",
    "from",
    "into",
    "lock",
    "on",
    "tablesample",
    "using",
    "window",
];

/// The schema where PostgreSQL has what is its own.
const SYSTEM: &str = "pg_catalog";

/// The token after the last one: [`Kind::End`].
static END: Kind = Kind::End;

/// The statement about a session that `sql` is, if it is one.
pub(crate) fn session(sql: &str) -> Result<Option<Session>, SqlError> {
    alone(sql, Parser::session)
}

/// The `COPY` that `sql` is, if it is one.
pub(crate) fn copy(sql: &str) -> Result<Option<CopyStatement>, SqlError> {
    alone(sql, Parser::copy)
}

/// What `read` finds in `sql`, which then holds nothing else.
fn alone<'s, T>(
    sql: &'s str,
    read: impl FnOnce(&mut Parser<'s>) -> Result<Option<T>, SqlError>,
) -> Result<Option<T>, SqlError> {
    let mut parser = Parser::new(sql, &NoViews)?;
    while parser.eat_symbol(Symbol::Semicolon) {}
    let found = read(&mut parser)?;
    while parser.eat_symbol(Symbol::Semicolon) {}
    if found.is_some() && !matches!(parser.kind(0), Kind::End) {
        return Err(parser.trailing());
    }
    Ok(found)
}

/// Where `condition`, the text of a condition of one row, names `column` of it, by its bytes.
pub(crate) fn naming(condition: &str, column: &str) -> Result<Vec<Range<usize>>, SqlError> {
    let mut parser = Parser::new(condition, &NoViews)?;
    let read = parser.expr()?;
    if !matches!(parser.kind(0), Kind::End) {
        return Err(parser.trailing());
    }
    let is_named = |place: usize| {
        read.any(&|expr: &Expr| {
            let ExprKind::Column { table, column: of } = &expr.kind else {
                return false;
            };
            // What says whose it is comes before it, each name with a dot.
            let before = table
                .as_ref()
                .map_or(0, |table| if table.schema.is_some() { 4 } else { 2 });
            let first = place.checked_sub(before);
            let first = first.and_then(|first| parser.tokens.get(first));
            of.names(column) && first.is_some_and(|first| first.at == expr.at)
        })
    };
    let tokens = parser.tokens.iter().enumerate();
    let named = tokens.filter(|(place, _)| is_named(*place));
    Ok(named.map(|(_, token)| token.start..token.end).collect())
}

/// How many tokens `sql` has, up to where it stops being SQL.
pub(crate) fn count(sql: &str) -> usize {
    let found =
        lexer::tokens(sql).filter(|token| matches!(token, Ok(token) if token.kind != Kind::End));
    found.count()
}

/// The statements of `sql` as they are written there, each with the semicolon that ends it.
pub(crate) fn split(sql: &str) -> Result<Vec<&str>, SqlError> {
    let mut statements = Vec::new();
    let (mut first, mut within) = (None, Within::default());
    for token in lexer::tokens(sql) {
        let token = token?;
        within = within.after(&token.kind);
        match token.kind {
            Kind::Symbol(Symbol::Semicolon) if within.is_apart() => {
                let whole = first.take().and_then(|start| sql.get(start..token.end));
                statements.extend(whole);
            }
            Kind::End => {
                let whole = first.take().and_then(|start| sql.get(start..token.start));
                statements.extend(whole.map(str::trim_end));
            }
            Kind::Word(_)
            | Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_) => first = first.or(Some(token.start)),
        }
    }
    Ok(statements)
}

/// Where a token is in a statement, as far as a semicolon after it may not end that: within the
/// `BEGIN ATOMIC … END` of a function or a procedure it ends one of the statements there.
#[derive(Clone, Copy, Default)]
enum Within {
    /// Before the statement begins.
    #[default]
    Apart,
    /// After `CREATE`, or `CREATE OR REPLACE`.
    Create,
    /// In what declares a function or a procedure.
    Routine,
    /// After its `BEGIN`.
    Begun,
    /// After its `BEGIN ATOMIC`, and in as many `CASE … END`.
    Atomic(usize),
    /// In any other statement.
    Other,
}

impl Within {
    /// Where the token after one of this `kind` is.
    fn after(self, kind: &Kind) -> Self {
        let word = match kind {
            Kind::Word(word) => word.as_str(),
            Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => "",
        };
        let is_end = matches!(kind, Kind::Symbol(Symbol::Semicolon));
        match (self, word) {
            (Self::Atomic(0), "end") => Self::Other,
            (Self::Atomic(cases), "end") => Self::Atomic(cases.saturating_sub(1)),
            (Self::Atomic(cases), "case") => Self::Atomic(cases.saturating_add(1)),
            (Self::Atomic(_), _) => self,
            _ if is_end => Self::Apart,
            (Self::Apart, "create") | (Self::Create, "or" | "replace") => Self::Create,
            (Self::Create, "function" | "procedure") | (Self::Routine, _) if word != "begin" => {
                Self::Routine
            }
            (Self::Routine, _) => Self::Begun,
            (Self::Begun, "atomic") => Self::Atomic(0),
            (Self::Begun, _) => Self::Routine,
            (Self::Apart | Self::Create | Self::Other, _) => Self::Other,
        }
    }

    /// Whether a semicolon there ends the whole statement.
    const fn is_apart(self) -> bool {
        matches!(self, Self::Apart)
    }
}

/// What a text holds.
#[derive(Debug)]
pub(crate) struct Script {
    /// Its statements, which semicolons separate.
    pub(crate) statements: Vec<Whole>,
    /// Its parameters by their names, without their `$`, with the types that a client has said.
    pub(crate) parameters: BTreeMap<String, Option<ValueType>>,
    /// Whose tables a call or a type in it asks for, if one does.
    pub(crate) source: Option<Source>,
    /// Where `set_config` is called.
    pub(crate) setters: Vec<Location>,
    /// What it does with locks, and where.
    pub(crate) locks: Vec<(Location, Lock)>,
    /// What it asks of the numbers that sequences gave to the connection, and where.
    pub(crate) recalls: Vec<(Location, Recall)>,
    /// What the functions that it calls do.
    pub(crate) effect: Effect,
    /// What it says of tables and columns.
    pub(crate) mentions: Mentions,
    /// What it changes.
    pub(crate) aims: Aims,
}

/// What `sql` holds, where `views` say which names stand for queries.
pub(crate) fn script(sql: &str, views: &dyn Views) -> Result<Script, SqlError> {
    let mut parser = Parser::new(sql, views)?;
    let parameters = parser.parameters();
    let mut statements = Vec::new();
    loop {
        while parser.eat_symbol(Symbol::Semicolon) {}
        if matches!(parser.kind(0), Kind::End) {
            return Ok(Script {
                statements,
                parameters,
                source: parser.source,
                setters: parser.setters,
                locks: parser.locks,
                recalls: parser.recalls,
                effect: parser.effect,
                mentions: parser.mentions,
                aims: parser.aims,
            });
        }
        statements.push(parser.whole()?);
        if !matches!(parser.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
            return Err(parser.trailing());
        }
    }
}

/// The state of parsing one text.
struct Parser<'s> {
    /// The text, for the GQL inside `GRAPH_TABLE`.
    sql: &'s str,
    /// Its tokens, ending with [`Kind::End`].
    tokens: Vec<Token>,
    /// The index of the next token.
    next: usize,
    /// How many expressions the next token is inside.
    depth: usize,
    /// How high the trees are of what the innermost of them has parsed.
    height: usize,
    /// How much of the text there is so far, counting again what `WITH` names where it is read.
    size: Size,
    /// Whose tables a call or a type asks for, if one does.
    source: Option<Source>,
    /// Where `set_config` is called.
    setters: Vec<Location>,
    /// What is done with locks, and where.
    locks: Vec<(Location, Lock)>,
    /// What is asked of the numbers that sequences gave to the connection, and where.
    recalls: Vec<(Location, Recall)>,
    /// What the functions do that are called: one that asks a sequence for a number writes.
    effect: Effect,
    /// What is said of tables and columns.
    mentions: Mentions,
    /// What is changed.
    aims: Aims,
    /// Where the `INSERT` that was read last begins and its rows do, and what comes after them.
    added: Option<[usize; 3]>,
    /// The queries that the names of the host stand for.
    views: &'s dyn Views,
    /// The columns that the text of a view knows of tables.
    known: Known,
    /// Whose the names are that say nothing of their schema.
    names: Names,
    /// What the function is given whose query is read, if it is one's.
    takes: Option<Takes>,
    /// The texts of the functions that are known to do something to a table.
    writers: BTreeSet<String>,
    /// How many texts of the host have been read.
    texts: u32,
    /// What the statement calls the table that it makes, and what the host does.
    made: Option<(String, Name)>,
    /// The table that the query so far is to make.
    into: Option<filling::Into>,
    /// The queries that `WITH` names, those of the innermost last.
    named: Vec<Common>,
    /// How many of them `RECURSIVE` lets read themselves.
    recursions: usize,
    /// How many functions have been read whose values nobody can tell before.
    drawn: usize,
    /// The calls of the select list that is read which give rows of several columns, if one is.
    listed: Option<Vec<listed::Listed>>,
}

/// How many texts of the host a statement may have read: what one names may name others, so that
/// a short statement could have more of them read than there is time for.
const MOST_TEXTS: u32 = 1 << 14;

/// How many lines there are, for all that is told of where something is, from one of them to the
/// next.
const APART_BY: u32 = 1 << 17;

/// What a name is of that says nothing of its schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Names {
    /// What the host finds for whoever asks.
    Asked,
    /// The schema `public`, in what the host keeps.
    Kept,
}

impl<'s> Parser<'s> {
    /// The parser of `sql`, before its first token.
    fn new(sql: &'s str, views: &'s dyn Views) -> Result<Self, SqlError> {
        let tokens = lexer::tokens(sql).collect::<Result<Vec<_>, _>>()?;
        let words = tokens.iter().filter_map(|token| match &token.kind {
            Kind::Word(word) | Kind::Quoted(word) => Some(word.clone()),
            Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => None,
        });
        let mentions = Mentions {
            words: words.collect(),
            ..Mentions::default()
        };
        Ok(Self {
            sql,
            tokens,
            mentions,
            aims: Aims::default(),
            added: None,
            views,
            known: Known::new(),
            names: Names::Asked,
            takes: None,
            writers: BTreeSet::new(),
            texts: 0,
            made: None,
            next: 0,
            depth: 0,
            height: 0,
            source: None,
            setters: Vec::new(),
            locks: Vec::new(),
            recalls: Vec::new(),
            effect: Effect::Reads,
            size: Size::default(),
            named: Vec::new(),
            recursions: 0,
            drawn: 0,
            listed: None,
            into: None,
        })
    }

    /// The parameters in the text by their names, without their `$`, with the types that a client
    /// has said.
    fn parameters(&self) -> BTreeMap<String, Option<ValueType>> {
        let names = self.tokens.iter().filter_map(|token| {
            if let Kind::Parameter(name) = &token.kind {
                Some((name.clone(), self.views.parameter(name)))
            } else {
                None
            }
        });
        names.collect()
    }
}

/// How tight an operator binds, from the loosest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    /// `||`, `->`, `~` and whatever PostgreSQL gives no place of its own.
    Other,
    /// `+` and `-`
    Sum,
    /// `*`, `/` and `%`
    Product,
    /// `^`
    Power,
    /// `AT TIME ZONE`
    Zone,
}

/// What an operator between two values is.
#[derive(Clone, Copy)]
enum Infix {
    /// One that has a meaning of its own.
    Operator(Operator),
    /// The function of this name.
    Called(&'static str),
    /// `AT TIME ZONE`
    InZone,
}

impl Parser<'_> {
    /// How deep expressions may nest. The limit of `leaph_gql` is the same.
    const MAX_DEPTH: usize = 32;

    /// What `parse` reads, one level deeper. The parser is a recursion, and so is every pass over
    /// what it returns: a text that nests without end must not use up the stack.
    fn deeper<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, SqlError>,
    ) -> Result<T, SqlError> {
        if self.depth >= Self::MAX_DEPTH {
            return Err(SqlError::TooDeep { at: self.at() });
        }
        self.depth = self.depth.saturating_add(1);
        self.size.reach(self.depth);
        let parsed = self.beside(|parser| {
            let parsed = parse(parser)?;
            parser.grow(1)?;
            Ok(parsed)
        });
        self.depth = self.depth.saturating_sub(1);
        parsed
    }

    /// What `parse` reads, whose tree is not on top of what was read before.
    fn beside<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, SqlError>,
    ) -> Result<T, SqlError> {
        let before = std::mem::take(&mut self.height);
        let parsed = parse(self);
        self.height = self.height.max(before);
        parsed
    }

    /// Counts what makes the tree of an expression higher by `levels`.
    fn grow(&mut self, levels: usize) -> Result<(), SqlError> {
        self.height = self.height.saturating_add(levels);
        if self.height > MAX_HEIGHT {
            return Err(SqlError::TooDeep { at: self.at() });
        }
        Ok(())
    }

    // ---- Tokens ----

    /// The kind of the token `ahead` places after the next one.
    fn kind(&self, ahead: usize) -> &Kind {
        self.next
            .checked_add(ahead)
            .and_then(|index| self.tokens.get(index))
            .map_or(&END, |token| &token.kind)
    }

    /// Where the next token begins.
    fn at(&self) -> Location {
        self.tokens
            .get(self.next)
            .or_else(|| self.tokens.last())
            .map_or(Location::START, |token| token.at)
    }

    /// Moves past the next token, returning its kind.
    fn bump(&mut self) -> Kind {
        let kind = self.tokens.get_mut(self.next).map_or(Kind::End, |token| {
            std::mem::replace(&mut token.kind, Kind::End)
        });
        self.next = self.next.saturating_add(1);
        kind
    }

    /// Whether the token `ahead` places after the next one is the keyword `word`.
    fn is_word(&self, ahead: usize, word: &str) -> bool {
        matches!(self.kind(ahead), Kind::Word(found) if found == word)
    }

    /// Whether the next token is one of `words`.
    fn is_any(&self, words: &[&str]) -> bool {
        matches!(self.kind(0), Kind::Word(found) if words.contains(&found.as_str()))
    }

    /// Moves past the keyword `word` if it comes next.
    fn eat(&mut self, word: &str) -> bool {
        let found = self.is_word(0, word);
        if found {
            self.bump();
        }
        found
    }

    /// Moves past the keyword `word`, which must come next.
    fn expect(&mut self, word: &'static str) -> Result<(), SqlError> {
        if self.eat(word) {
            Ok(())
        } else {
            Err(self.error(word))
        }
    }

    /// Whether the next token is `symbol`.
    fn is_symbol(&self, symbol: Symbol) -> bool {
        matches!(self.kind(0), Kind::Symbol(found) if *found == symbol)
    }

    /// Moves past `symbol` if it comes next.
    fn eat_symbol(&mut self, symbol: Symbol) -> bool {
        let found = self.is_symbol(symbol);
        if found {
            self.bump();
        }
        found
    }

    /// Moves past `symbol`, which must come next; `shown` is how an error names it.
    fn expect_symbol(&mut self, symbol: Symbol, shown: &'static str) -> Result<(), SqlError> {
        if self.eat_symbol(symbol) {
            Ok(())
        } else {
            Err(self.error(shown))
        }
    }

    /// A syntax error at the next token, which is not `expected`.
    fn error(&self, expected: &'static str) -> SqlError {
        SqlError::Syntax {
            at: self.at(),
            expected,
            found: self.next_text(),
        }
    }

    /// The next token as it is written.
    fn next_text(&self) -> String {
        let written = self
            .tokens
            .get(self.next)
            .filter(|token| token.kind != Kind::End)
            .and_then(|token| self.sql.get(token.start..token.end));
        written.unwrap_or(error::END).to_owned()
    }

    /// An [`SqlError::Unsupported`] for the construct that begins at the next token.
    fn unsupported(&self, construct: Construct) -> SqlError {
        SqlError::unsupported(construct, self.at())
    }

    /// The error for a token after a complete statement.
    fn trailing(&self) -> SqlError {
        if self.is_any(CLAUSES) {
            self.unsupported(Construct::Clause)
        } else {
            self.error("the end of the statement")
        }
    }

    /// Whether the next token can be a name where a clause may come instead.
    fn at_name(&self) -> bool {
        self.at_any_name() && !self.is_any(APART)
    }

    /// Whether the next token can be a name: an unreserved word or a quoted name.
    fn at_any_name(&self) -> bool {
        match self.kind(0) {
            Kind::Word(word) => !RESERVED.contains(&word.as_str()),
            Kind::Quoted(_) => true,
            Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => false,
        }
    }

    /// A name, which must come next.
    fn name(&mut self) -> Result<String, SqlError> {
        if !self.at_any_name() {
            return Err(self.error("a name"));
        }
        match self.bump() {
            Kind::Word(name) | Kind::Quoted(name) => Ok(name),
            Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => Err(self.error("a name")),
        }
    }

    /// The name after `AS` in a `SELECT` list, which may be any word, also a reserved one.
    fn label(&mut self) -> Result<String, SqlError> {
        if let Some(Token {
            kind: Kind::Word(word),
            ..
        }) = self.tokens.get(self.next)
        {
            let word = word.clone();
            self.bump();
            return Ok(word);
        }
        self.name()
    }

    /// A name the catalog resolves, which must come next, with its spelling as written.
    fn catalog_name(&mut self) -> Result<Name, SqlError> {
        let at = Some(self.at());
        let start = match self.tokens.get(self.next) {
            Some(Token {
                kind: Kind::Word(_),
                start,
                ..
            }) => Some(*start),
            _ => None,
        };
        let folded = self.name()?;
        // Folding changes only ASCII letters, so the written name is as long as the folded one.
        let written = start
            .and_then(|start| Some((start, start.checked_add(folded.len())?)))
            .and_then(|(start, end)| self.sql.get(start..end))
            .map_or_else(|| folded.clone(), str::to_owned);
        Ok(Name {
            folded,
            written,
            at,
        })
    }

    /// `item, item, …`, at least one.
    fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<T, SqlError>,
    ) -> Result<Vec<T>, SqlError> {
        let mut items = vec![item(self)?];
        while self.eat_symbol(Symbol::Comma) {
            items.push(item(self)?);
        }
        Ok(items)
    }

    // ---- Statements ----

    /// One statement, with what `WITH` names before it.
    fn whole(&mut self) -> Result<Whole, SqlError> {
        let first = self.next;
        let mut asides = Vec::new();
        let statement = if self.is_word(0, "with") {
            self.with(Some(&mut asides), |parser| {
                parser.deeper(|parser| match parser.change()? {
                    Some(change) => Ok(Statement::Change(Box::new(change))),
                    None => Ok(Statement::Query(parser.query()?)),
                })
            })?
        } else {
            self.statement()?
        };
        let whole = Whole {
            asides,
            statement,
            length: self.sql.len(),
        };
        self.aims.fed = self.fed(&whole, first);
        let whole = self.made_table(whole, first)?;
        self.called(whole)
    }

    /// `INSERT …`, `UPDATE …`, `DELETE …` or `MERGE …`, if one comes next.
    fn change(&mut self) -> Result<Option<Change>, SqlError> {
        Ok(if self.is_word(0, "insert") {
            Some(Change::Insert(self.insert()?))
        } else if self.is_word(0, "update") {
            Some(Change::Update(self.update()?))
        } else if self.is_word(0, "delete") {
            Some(Change::Delete(self.delete()?))
        } else if self.is_word(0, "merge") {
            Some(Change::Merge(self.merge()?))
        } else {
            None
        })
    }

    /// One statement that does not begin with `WITH`.
    pub(super) fn statement(&mut self) -> Result<Statement, SqlError> {
        if self.at_query() {
            Ok(Statement::Query(self.query()?))
        } else if let Some(change) = self.change()? {
            Ok(Statement::Change(Box::new(change)))
        } else if self.is_word(0, "create") {
            self.create()
        } else if self.is_word(0, "alter") {
            self.alters()
        } else if self.is_word(0, "drop") {
            self.drops()
        } else if self.eat("comment") {
            Ok(Statement::Comment(self.comment()?))
        } else if self.eat("refresh") {
            Ok(Statement::RefreshView(self.refresh_view()?))
        } else if self.eat("truncate") {
            Ok(Statement::Truncate(self.truncate()?))
        } else if self.is_word(0, "grant") {
            Ok(Statement::Grant(self.grant()?))
        } else if self.is_word(0, "revoke") {
            Ok(Statement::Grant(self.revoke()?))
        } else if self.is_word(0, "call") {
            self.calls_procedure()
        } else if self.eat("do") {
            self.does_block()
        } else if self.is_word(0, "table") {
            Err(self.unsupported(Construct::QueryBody))
        } else if self.is_any(STATEMENTS) {
            Err(self.unsupported(Construct::Statement))
        } else {
            Err(self.error("a statement"))
        }
    }

    // ---- Expressions, from the loosest operator to the tightest ----

    /// A value expression.
    fn expr(&mut self) -> Result<Expr, SqlError> {
        self.deeper(|parser| parser.joined("or", Operator::Or, Self::and))
    }

    /// `… word …`, any number of what `part` reads joined by the operator `op`, which `word` is.
    fn joined(
        &mut self,
        word: &str,
        op: Operator,
        part: impl Fn(&mut Self) -> Result<Expr, SqlError>,
    ) -> Result<Expr, SqlError> {
        let first = self.beside(&part)?;
        if !self.is_word(0, word) {
            return Ok(first);
        }
        let mut parts = vec![first];
        while self.eat(word) {
            parts.push(self.beside(&part)?);
        }
        self.grow(height_of(parts.len()))?;
        balanced(parts, |left, right| {
            let at = left.at;
            binary(left, (at, op), right)
        })
        .ok_or_else(|| self.error("an expression"))
    }

    /// `… AND …`
    fn and(&mut self) -> Result<Expr, SqlError> {
        self.joined("and", Operator::And, Self::not)
    }

    /// `NOT …`
    fn not(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        if self.eat("not") {
            let inner = self.deeper(Self::not)?;
            return Ok(Expr {
                kind: ExprKind::Not(Box::new(inner)),
                at,
            });
        }
        self.is()
    }

    /// `… IS [NOT] NULL | TRUE | FALSE | UNKNOWN` or `… IS [NOT] DISTINCT FROM …`
    fn is(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.comparison()?;
        let mut at = self.at();
        while self.eat("is") {
            self.grow(1)?;
            let negation = if self.eat("not") {
                Negation::Negated
            } else {
                Negation::Plain
            };
            let inner = Box::new(left);
            let kind = if self.eat("null") {
                ExprKind::IsNull(inner, negation)
            } else if self.eat("true") {
                ExprKind::IsTruth(inner, TruthValue::True, negation)
            } else if self.eat("false") {
                ExprKind::IsTruth(inner, TruthValue::False, negation)
            } else if self.eat("unknown") {
                ExprKind::IsTruth(inner, TruthValue::Unknown, negation)
            } else if self.eat("json") {
                self.is_json(*inner, negation)?
            } else if self.eat("distinct") {
                self.expect("from")?;
                ExprKind::IsDistinct(inner, Box::new(self.comparison()?), negation)
            } else {
                return Err(self.error("NULL, TRUE, FALSE, UNKNOWN, JSON or DISTINCT FROM"));
            };
            left = Expr { kind, at };
            at = self.at();
        }
        Ok(left)
    }

    /// `… = … ` and the other comparisons, which do not chain.
    fn comparison(&mut self) -> Result<Expr, SqlError> {
        let left = self.predicate()?;
        let Some((Infix::Operator(Operator::Compare(op)), _)) = self.symbol_operator() else {
            return Ok(left);
        };
        let at = self.at();
        self.bump();
        if let Some(quantity) = self.quantity() {
            return self.quantified(left, (at, op), quantity);
        }
        let right = self.predicate()?;
        Ok(binary(left, (at, Operator::Compare(op)), right))
    }

    /// `… [NOT] BETWEEN … AND …`, `… [NOT] IN (…)`
    fn predicate(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.operation(Level::Other)?;
        while let Some(negation) = self.at_predicate() {
            left = self.predicated(left, negation)?;
        }
        if self.is_word(0, "overlaps") && matches!(left.kind, ExprKind::Tuple(_)) {
            return self.overlapping(left);
        }
        Ok(left)
    }

    /// Whether `[NOT] BETWEEN`, `IN` or `LIKE` comes next, and whether with the `NOT`.
    fn at_predicate(&self) -> Option<Negation> {
        const WORDS: &[&str] = &["between", "in", "like", "ilike", "similar"];
        if self.is_any(WORDS) {
            return Some(Negation::Plain);
        }
        let is_negated = self.is_word(0, "not")
            && matches!(self.kind(1), Kind::Word(word) if WORDS.contains(&word.as_str()));
        is_negated.then_some(Negation::Negated)
    }

    /// What [`at_predicate`](Self::at_predicate) has found after `left`.
    fn predicated(&mut self, left: Expr, negation: Negation) -> Result<Expr, SqlError> {
        let at = self.at();
        if negation == Negation::Negated {
            self.bump();
        }
        let kind = if self.eat("between") {
            let symmetry = if self.eat("symmetric") {
                Symmetry::Symmetric
            } else {
                self.eat("asymmetric");
                Symmetry::Ordered
            };
            let low = self.operation(Level::Other)?;
            self.expect("and")?;
            let high = self.operation(Level::Other)?;
            ExprKind::Between {
                expr: Box::new(left),
                low: Box::new(low),
                high: Box::new(high),
                symmetry,
                negation,
            }
        } else if self.eat("in") {
            self.is_in(Box::new(left), negation)?
        } else if self.eat("similar") {
            self.similar((at, left), negation)?
        } else {
            self.like(left, negation)?
        };
        self.grow(1)?;
        Ok(Expr { kind, at })
    }

    /// `( list | query )` after `left [NOT] IN`.
    fn is_in(&mut self, left: Box<Expr>, negation: Negation) -> Result<ExprKind, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        if self.at_query() {
            return self.found(left, CmpOp::Eq, negation);
        }
        let list = self.list(Self::expr)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(ExprKind::InList(left, list, negation))
    }

    /// What operators that bind as `least` does or tighter make of what they are between, each of
    /// a level from the left. One function reads all levels, so that what is in parentheses takes
    /// little of the stack.
    fn operation(&mut self, least: Level) -> Result<Expr, SqlError> {
        let mut left = self.unary()?;
        let mut at = self.at();
        while let Some((level, op, negation)) = self.infix(least)? {
            left = self.operated((left, at), (level, op), negation)?;
            at = self.at();
        }
        Ok(left)
    }

    /// `left op …`, where `op` is at `at` and the right side is of what binds tighter than the `level` of `op`.
    fn operated(
        &mut self,
        (left, at): (Expr, Location),
        (level, op): (Level, Infix),
        negation: Negation,
    ) -> Result<Expr, SqlError> {
        self.grow(1)?;
        // `OPERATOR(pg_catalog.=)` has another place than `=`, and means the same.
        if let Infix::Operator(Operator::Compare(op)) = op
            && let Some(quantity) = self.quantity()
        {
            return self.quantified(left, (at, op), quantity);
        }
        let right = match level {
            Level::Other => self.operation(Level::Sum)?,
            Level::Sum => self.operation(Level::Product)?,
            Level::Product => self.operation(Level::Power)?,
            Level::Power => self.operation(Level::Zone)?,
            Level::Zone => self.unary()?,
        };
        let made = match op {
            Infix::Operator(op) => binary(left, (at, op), right),
            Infix::Called(name) => operated(at, name, vec![left, right]),
            Infix::InZone => operated(at, "timezone", vec![right, left]),
        };
        if negation == Negation::Plain {
            return Ok(made);
        }
        self.grow(1)?;
        Ok(Expr {
            kind: ExprKind::Not(Box::new(made)),
            at,
        })
    }

    /// The operator that comes next, if it binds as `least` does or tighter.
    fn infix(&mut self, least: Level) -> Result<Option<(Level, Infix, Negation)>, SqlError> {
        let mut zone = ["at", "time", "zone"].iter().enumerate();
        if zone.all(|(ahead, word)| self.is_word(ahead, word)) {
            for _ in 0..3 {
                self.bump();
            }
            return Ok(Some((Level::Zone, Infix::InZone, Negation::Plain)));
        }
        let level = match self.kind(0) {
            Kind::Symbol(Symbol::Power) => Level::Power,
            Kind::Symbol(Symbol::Star | Symbol::Slash | Symbol::Percent) => Level::Product,
            Kind::Symbol(Symbol::Plus | Symbol::Minus) => Level::Sum,
            Kind::Other(_) if least == Level::Other => {
                return Err(self.unsupported(Construct::Expression));
            }
            Kind::Word(_)
            | Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => Level::Other,
        };
        if level < least {
            return Ok(None);
        }
        let op = if level == Level::Other {
            self.operator()?
        } else {
            let op = self.symbol_operator();
            self.bump();
            op
        };
        Ok(op.map(|(op, negation)| (level, op, negation)))
    }

    /// The operator that comes next if it is one that PostgreSQL gives no place of its own among
    /// the others, or if it is written `OPERATOR(pg_catalog.…)`, which has the place of those.
    fn operator(&mut self) -> Result<Option<(Infix, Negation)>, SqlError> {
        if self.is_word(0, "operator") && matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            self.bump();
            self.bump();
            if self.at_name() {
                if self.name()? != SYSTEM {
                    return Err(self.unsupported(Construct::Expression));
                }
                self.expect_symbol(Symbol::Dot, ".")?;
            }
            let op = self.symbol_operator();
            let op = op.ok_or_else(|| self.unsupported(Construct::Expression))?;
            self.bump();
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(Some(op));
        }
        let op = self.symbol_operator().filter(|(op, _)| {
            !matches!(
                op,
                Infix::Operator(Operator::Compare(_) | Operator::Arithmetic(_) | Operator::Modulo)
            )
        });
        if op.is_some() {
            self.bump();
        }
        Ok(op)
    }

    /// The operator that the next symbol is, if it is one.
    fn symbol_operator(&self) -> Option<(Infix, Negation)> {
        let Kind::Symbol(symbol) = self.kind(0) else {
            return None;
        };
        let op = match *symbol {
            Symbol::Matches(case, negation) => {
                return Some((Infix::Operator(Operator::Matches(case)), negation));
            }
            Symbol::Infix(name) => return Some((Infix::Called(name), Negation::Plain)),
            Symbol::Power => return Some((Infix::Called("power"), Negation::Plain)),
            Symbol::Json(function) => Operator::Json(function),
            Symbol::Concat => Operator::Concat,
            Symbol::Plus => Operator::Arithmetic(BinaryOp::Add),
            Symbol::Minus => Operator::Arithmetic(BinaryOp::Sub),
            Symbol::Star => Operator::Arithmetic(BinaryOp::Mul),
            Symbol::Slash => Operator::Arithmetic(BinaryOp::Div),
            Symbol::Percent => Operator::Modulo,
            Symbol::Eq => Operator::Compare(CmpOp::Eq),
            Symbol::NotEq => Operator::Compare(CmpOp::Ne),
            Symbol::Lt => Operator::Compare(CmpOp::Lt),
            Symbol::LtEq => Operator::Compare(CmpOp::Le),
            Symbol::Gt => Operator::Compare(CmpOp::Gt),
            Symbol::GtEq => Operator::Compare(CmpOp::Ge),
            Symbol::Open
            | Symbol::Close
            | Symbol::OpenArray
            | Symbol::CloseArray
            | Symbol::Comma
            | Symbol::Dot
            | Symbol::DotDot
            | Symbol::Semicolon
            | Symbol::Prefix(_)
            | Symbol::Colon
            | Symbol::Arrow
            | Symbol::Cast => return None,
        };
        Some((Infix::Operator(op), Negation::Plain))
    }

    /// `-…`, `+…`
    fn unary(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        let op = if self.eat_symbol(Symbol::Minus) {
            UnaryOp::Neg
        } else if self.eat_symbol(Symbol::Plus) {
            UnaryOp::Pos
        } else if let Some(name) = self.prefix() {
            return self.prefixed(name);
        } else {
            let primary = self.primary()?;
            return self.postfixed(primary);
        };
        let inner = self.deeper(Self::unary)?;
        let is_least = matches!(
            &inner.kind,
            ExprKind::Literal(Value::Decimal(n)) if *n == least_contrary()
        );
        Ok(Expr {
            kind: if op == UnaryOp::Neg && is_least {
                ExprKind::Literal(Value::Int64(i64::MIN))
            } else {
                ExprKind::Unary(op, Box::new(inner))
            },
            at,
        })
    }

    /// The name of the function that the operator which comes next is before a number, if it is one.
    fn prefix(&self) -> Option<&'static str> {
        let Kind::Symbol(symbol) = self.kind(0) else {
            return None;
        };
        if let Symbol::Prefix(name) = symbol {
            return Some(name);
        }
        let is_not = *symbol == Symbol::Matches(LetterCase::Sensitive, Negation::Plain);
        is_not.then_some("int8not")
    }

    /// The function called `name` of what is after the operator that it is, which binds as tight as
    /// one of [`Level::Other`].
    fn prefixed(&mut self, name: &'static str) -> Result<Expr, SqlError> {
        let at = self.at();
        self.bump();
        let inner = self.deeper(|parser| parser.operation(Level::Sum))?;
        Ok(operated(at, name, vec![inner]))
    }

    /// `primary` and what comes right after it: `::type`, `[place]`, `[first:last]`, `COLLATE …`,
    /// and `.column` after the name of a row in parentheses.
    fn postfixed(&mut self, mut primary: Expr) -> Result<Expr, SqlError> {
        let begun = primary.at;
        loop {
            let mut at = begun;
            let place = self.at();
            let kind = if self.eat_symbol(Symbol::Cast) {
                if !matches!(primary.kind, ExprKind::Literal(Value::Text(_))) {
                    at = place;
                }
                let target = self.postfix_type()?;
                cast(primary, target)
            } else if self.eat_symbol(Symbol::OpenArray) {
                self.at_place(primary)?
            } else if matches!(primary.kind, ExprKind::Paren(_)) && self.is_symbol(Symbol::Dot) {
                if matches!(self.kind(1), Kind::Symbol(Symbol::Star)) {
                    // It is several values, which only a list of them has a place for.
                    return Ok(primary);
                }
                self.bump();
                self.field_of(primary)?
            } else if self.eat("collate") {
                self.collation()?;
                continue;
            } else {
                return Ok(primary);
            };
            self.grow(1)?;
            primary = Expr { kind, at };
        }
    }

    /// `place]` or `first:last]` after `array[`.
    fn at_place(&mut self, array: Expr) -> Result<ExprKind, SqlError> {
        let at = array.at;
        let (first, last) = match self.part()? {
            Place::One(place) => return Ok(ExprKind::Element(Box::new(array), Box::new(place))),
            Place::Range(first, last) => (first, last),
        };
        if self.is_symbol(Symbol::OpenArray) {
            // It is of the arrays within.
            return Err(self.unsupported(Construct::Expression));
        }
        let name = PostgresFunction::Slice.name();
        let function = Function::plain(at, Spelling::Slice, name, vec![array, first, last]);
        Ok(ExprKind::Function(function))
    }

    /// `place]` or `first:last]` after `[`: the first is 1 and the last the greatest one where
    /// they are not said.
    fn part(&mut self) -> Result<Place, SqlError> {
        let at = self.at();
        let end = |place: i64| {
            let kind = ExprKind::Literal(Value::Int64(place));
            Expr { kind, at }
        };
        let first = if self.is_symbol(Symbol::Colon) {
            end(1)
        } else {
            self.expr()?
        };
        if !self.eat_symbol(Symbol::Colon) {
            self.expect_symbol(Symbol::CloseArray, "]")?;
            return Ok(Place::One(first));
        }
        let last = if self.is_symbol(Symbol::CloseArray) {
            end(i64::from(i32::MAX))
        } else {
            self.expr()?
        };
        self.expect_symbol(Symbol::CloseArray, "]")?;
        Ok(Place::Range(first, last))
    }

    /// The collation after `COLLATE`, which must be the one there is: texts are in the order of
    /// their code points.
    fn collation(&mut self) -> Result<(), SqlError> {
        let at = self.at();
        // `default` is a word that is no name otherwise.
        let mut name = self.label()?;
        if name == SYSTEM && self.eat_symbol(Symbol::Dot) {
            name = self.label()?;
        }
        if ["default", "C", "POSIX", "ucs_basic"].contains(&name.as_str()) {
            Ok(())
        } else {
            Err(SqlError::unsupported(Construct::Expression, at))
        }
    }

    /// A literal, parameter, column, call or parenthesised expression.
    ///
    /// What may hold an expression in turn is read by a function of its own, so that a nested
    /// one takes little of the stack.
    fn primary(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        let kind = match self.kind(0) {
            Kind::Number(_) | Kind::Text(_) | Kind::Parameter(_) => self.given(),
            Kind::Symbol(Symbol::Open) => self.parenthesised(),
            Kind::Word(word) => match word.as_str() {
                "null" | "true" | "false" => self.given(),
                "exists" | "cast" if matches!(self.kind(1), Kind::Symbol(Symbol::Open)) => {
                    self.called_by_word()
                }
                "case" => {
                    self.bump();
                    self.case()
                }
                "array" | "row" => self.array_or_row(),
                // The words of a join.
                "left" | "right" if matches!(self.kind(1), Kind::Symbol(Symbol::Open)) => {
                    let name = self.label()?;
                    return self.call(name, at);
                }
                word if TYPED.contains(&word) && self.is_typed_text() => return self.typed_text(),
                _ => return self.named(at),
            },
            Kind::Quoted(_) => return self.named(at),
            Kind::Symbol(_) | Kind::End => Err(self.error("an expression")),
            Kind::Other(_) => Err(self.unsupported(Construct::Expression)),
        };
        kind.map(|kind| Expr { kind, at })
    }

    /// A literal or a parameter.
    fn given(&mut self) -> Result<ExprKind, SqlError> {
        let at = self.at();
        Ok(match self.bump() {
            Kind::Number(text) => ExprKind::Literal(number(&text)?),
            Kind::Text(text) => ExprKind::Literal(Value::Text(text)),
            Kind::Parameter(name) if self.takes.is_some() => self.taken(name, at)?,
            Kind::Parameter(name) => match self.views.parameter(&name) {
                Some(said) => ExprKind::Given(name, said),
                None => ExprKind::Parameter(name),
            },
            Kind::Word(word) => ExprKind::Literal(match word.as_str() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => Value::Null,
            }),
            Kind::Quoted(_) | Kind::Symbol(_) | Kind::Other(_) | Kind::End => {
                return Err(self.error("an expression"));
            }
        })
    }

    /// `( expression )`, `( expression, … )` or `( query )`
    fn parenthesised(&mut self) -> Result<ExprKind, SqlError> {
        self.bump();
        if self.at_query() {
            return self.subquery().map(ExprKind::Subquery);
        }
        let inner = self.expr()?;
        if self.eat_symbol(Symbol::Comma) {
            let mut entries = vec![inner];
            entries.extend(self.list(Self::expr)?);
            return self.tuple(entries);
        }
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(ExprKind::Paren(Box::new(inner)))
    }

    /// The rest of `( … )` after its `entries`.
    fn tuple(&mut self, entries: Vec<Expr>) -> Result<ExprKind, SqlError> {
        self.expect_symbol(Symbol::Close, ")")?;
        // What is less goes by the later ones only where those before are the same.
        self.grow(entries.len().saturating_mul(2))?;
        Ok(ExprKind::Tuple(entries))
    }

    /// `EXISTS ( query )` or `CAST ( expression AS type )`
    fn called_by_word(&mut self) -> Result<ExprKind, SqlError> {
        let is_cast = self.is_word(0, "cast");
        self.bump();
        self.bump();
        if !is_cast {
            return self.subquery().map(ExprKind::Exists);
        }
        let inner = self.expr()?;
        self.expect("as")?;
        let target = self.cast_type()?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(cast(inner, target))
    }

    /// `ARRAY [ … ]`, `ARRAY ( query )` or `ROW ( … )`.
    fn array_or_row(&mut self) -> Result<ExprKind, SqlError> {
        if self.is_word(0, "array") {
            if matches!(self.kind(1), Kind::Symbol(Symbol::OpenArray)) {
                self.bump();
                return self.array();
            }
            if matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
                self.bump();
                self.bump();
                return self.subquery().map(ExprKind::Rows);
            }
        } else if matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            self.bump();
            self.bump();
            let entries = if self.is_symbol(Symbol::Close) {
                Vec::new()
            } else {
                self.list(Self::expr)?
            };
            return self.tuple(entries);
        }
        Err(self.unsupported(Construct::Expression))
    }

    /// `type 'text'`, which is where the text is.
    fn typed_text(&mut self) -> Result<Expr, SqlError> {
        let target = self.postfix_type()?;
        let at = self.at();
        let kind = ExprKind::Literal(Value::Text(self.quoted()?));
        let kind = cast(Expr { kind, at }, target);
        Ok(Expr { kind, at })
    }

    /// `'text'`
    fn quoted(&mut self) -> Result<String, SqlError> {
        let Kind::Text(text) = self.bump() else {
            return Err(self.error("a text"));
        };
        Ok(text)
    }

    /// `[…]` after `ARRAY`: its entries, which may be such arrays without that word.
    fn array(&mut self) -> Result<ExprKind, SqlError> {
        self.bump();
        let mut entries = Vec::new();
        if !self.is_symbol(Symbol::CloseArray) {
            entries = self.list(Self::entry)?;
        }
        self.expect_symbol(Symbol::CloseArray, "]")?;
        Ok(ExprKind::Array(entries))
    }

    /// An entry of an array.
    fn entry(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        if self.is_symbol(Symbol::OpenArray) {
            let kind = self.deeper(Self::array)?;
            return Ok(Expr { kind, at });
        }
        self.expr()
    }

    /// Whether a text comes after the name of a type, which is next, and after `with[out] time
    /// zone` if that is a part of it.
    fn is_typed_text(&self) -> bool {
        let is_time = matches!(self.kind(0), Kind::Word(word) if word.starts_with("time"));
        let digits = [1, 2, 3].map(|place| self.kind(place));
        let is_precise = is_time
            && matches!(
                digits,
                [
                    Kind::Symbol(Symbol::Open),
                    Kind::Number(_),
                    Kind::Symbol(Symbol::Close)
                ]
            );
        let next = if is_precise { 4_usize } else { 1 };
        let after = |words: usize| next.saturating_add(words);
        let is_zoned = is_time
            && (self.is_word(next, "with") || self.is_word(next, "without"))
            && self.is_word(after(1), "time")
            && self.is_word(after(2), "zone");
        matches!(
            self.kind(if is_zoned { after(3) } else { next }),
            Kind::Text(_)
        )
    }

    /// The `ANY`, `SOME` or `ALL` that is next, before `(`.
    fn quantity(&self) -> Option<Quantity> {
        let quantity = if self.is_any(&["any", "some"]) {
            Quantity::Any
        } else if self.is_word(0, "all") {
            Quantity::All
        } else {
            return None;
        };
        matches!(self.kind(1), Kind::Symbol(Symbol::Open)).then_some(quantity)
    }

    /// Whether `left` is `op` with any that the query finds which is next, or the contrary.
    fn found(
        &mut self,
        left: Box<Expr>,
        op: CmpOp,
        negation: Negation,
    ) -> Result<ExprKind, SqlError> {
        let (drawn, at) = (self.drawn, self.at());
        let query = self.subquery()?;
        if self.drawn == drawn || matches!(left.kind, ExprKind::Tuple(_)) {
            return Ok(ExprKind::InQuery(left, op, query, negation));
        }
        // It finds the same rows, whatever is looked for among them.
        let rows = ExprKind::Rows(query);
        let rows = Box::new(Expr { kind: rows, at });
        let kind = Self::compared(at, (left, op, Quantity::Any, rows))?;
        Ok(match negation {
            Negation::Plain => kind,
            Negation::Negated => ExprKind::Not(Box::new(Expr { kind, at })),
        })
    }

    /// `ANY | SOME | ALL ( array | SELECT … )` after `left op`, the operator of which is at `place`.
    fn quantified(
        &mut self,
        left: Expr,
        (place, op): (Location, CmpOp),
        quantity: Quantity,
    ) -> Result<Expr, SqlError> {
        let at = self.at();
        self.bump();
        self.bump();
        let left = Box::new(left);
        let kind = if self.at_query() {
            // It is so of all where the contrary is of none.
            let (op, negation) = match quantity {
                Quantity::Any => (op, Negation::Plain),
                Quantity::All => (contrary(op), Negation::Negated),
            };
            self.found(left, op, negation)?
        } else {
            let array = Box::new(self.expr()?);
            self.expect_symbol(Symbol::Close, ")")?;
            Self::compared(at, (left, op, quantity, array))?
        };
        Ok(Expr { kind, at: place })
    }

    /// `left op quantity (array)`, the last part of which is at `at`.
    #[cfg(feature = "cypher")]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "without the `cypher` feature this fails"
    )]
    fn compared(
        _at: Location,
        (left, op, quantity, array): (Box<Expr>, CmpOp, Quantity, Box<Expr>),
    ) -> Result<ExprKind, SqlError> {
        Ok(ExprKind::Quantified {
            left,
            test: super::ast::Test::Compare(op),
            quantity,
            array,
        })
    }

    /// GQL has no such expression outside its `cypher` dialect.
    #[cfg(not(feature = "cypher"))]
    fn compared(
        at: Location,
        _: (Box<Expr>, CmpOp, Quantity, Box<Expr>),
    ) -> Result<ExprKind, SqlError> {
        Err(SqlError::unsupported(Construct::Expression, at))
    }

    /// `[NOT] LIKE | ILIKE pattern [ESCAPE escape]` after `left`, or `ANY | SOME | ALL ( array |
    /// SELECT … )` in the place of the pattern.
    #[cfg(feature = "cypher")]
    fn like(&mut self, left: Expr, negation: Negation) -> Result<ExprKind, SqlError> {
        let case = if self.eat("ilike") {
            LetterCase::Insensitive
        } else {
            self.bump();
            LetterCase::Sensitive
        };
        if let Some(quantity) = self.quantity() {
            let at = self.at();
            self.bump();
            self.bump();
            let kind = if self.at_query() {
                ExprKind::Rows(self.subquery()?)
            } else {
                let array = self.expr()?;
                self.expect_symbol(Symbol::Close, ")")?;
                array.kind
            };
            return Ok(ExprKind::Quantified {
                left: Box::new(left),
                test: super::ast::Test::Like(case, negation),
                quantity,
                array: Box::new(Expr { kind, at }),
            });
        }
        let pattern = self.operation(Level::Other)?;
        let escape = self
            .eat("escape")
            .then(|| self.operation(Level::Other))
            .transpose()?;
        Ok(ExprKind::Like {
            expr: Box::new(left),
            pattern: Box::new(pattern),
            escape: escape.map(Box::new),
            case,
            negation,
        })
    }

    /// `LIKE` without the `cypher` dialect, which alone gives GQL a `LIKE`: refused.
    #[cfg(not(feature = "cypher"))]
    fn like(&mut self, _left: Expr, _negation: Negation) -> Result<ExprKind, SqlError> {
        Err(self.unsupported(Construct::Expression))
    }

    /// The rest of `CASE … END`, whose `CASE` has been read.
    fn case(&mut self) -> Result<ExprKind, SqlError> {
        let operand = if self.is_word(0, "when") {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        let mut whens = Vec::new();
        while self.is_word(0, "when") {
            let at = self.at();
            self.bump();
            let test = self.expr()?;
            self.expect("then")?;
            let result = self.expr()?;
            whens.push(Branch { at, test, result });
        }
        if whens.is_empty() {
            return Err(self.error("when"));
        }
        let otherwise = self.eat("else").then(|| self.expr()).transpose()?;
        self.expect("end")?;
        Ok(ExprKind::Case {
            operand,
            whens,
            otherwise: otherwise.map(Box::new),
        })
    }

    /// The type of `CAST ( … AS <type> )`: every token up to the `)` that closes the cast.
    fn cast_type(&mut self) -> Result<Type, SqlError> {
        if let Some(target) = self.object_type() {
            return Ok(target);
        }
        let first = self.next;
        let mut depth = 0_usize;
        while !matches!(self.kind(0), Kind::End) {
            match self.kind(0) {
                Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                Kind::Symbol(Symbol::Close) if depth == 0 => break,
                Kind::Symbol(Symbol::Close) => depth = depth.saturating_sub(1),
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_)
                | Kind::End => {}
            }
            self.bump();
        }
        self.stated(first)
    }

    /// The schema that PostgreSQL has its own types in, if it is said of the type that comes next.
    pub(super) fn type_schema(&mut self) {
        if matches!(self.kind(0), Kind::Word(name) | Kind::Quoted(name) if name == SYSTEM)
            && matches!(self.kind(1), Kind::Symbol(Symbol::Dot))
        {
            self.bump();
            self.bump();
        }
    }

    /// The type of an object of the system tables, or of an array of them, if one comes next. Any
    /// type may be said to be of the schema that PostgreSQL has its own in.
    fn object_type(&mut self) -> Option<Type> {
        self.type_schema();
        let (Kind::Word(name) | Kind::Quoted(name)) = self.kind(0) else {
            return None;
        };
        let registry = match name.to_ascii_lowercase().as_str() {
            "regclass" => Registry::Class,
            "regtype" => Registry::Type,
            "regnamespace" => Registry::Namespace,
            "regproc" => Registry::Function,
            "regprocedure" => Registry::Procedure,
            _ => return None,
        };
        self.source = Some(Source::System);
        self.bump();
        if self.is_symbol(Symbol::OpenArray)
            && matches!(self.kind(1), Kind::Symbol(Symbol::CloseArray))
        {
            self.bump();
            self.bump();
            return Some(Type::Objects(registry));
        }
        Some(Type::Object(registry))
    }

    /// The type after `::`: a name, its `( … )` if any, and the words some type names take
    /// (`double precision`, `timestamp with time zone`).
    pub(super) fn postfix_type(&mut self) -> Result<Type, SqlError> {
        if let Some(target) = self.object_type() {
            return Ok(target);
        }
        let first = self.next;
        self.name()?;
        if self.eat_symbol(Symbol::Dot) {
            self.name()?;
        }
        // `character varying (5)` has its length after both words.
        let _varying = self.eat("varying");
        if self.is_symbol(Symbol::Open) {
            let mut depth = 0_usize;
            loop {
                match self.bump() {
                    Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                    Kind::Symbol(Symbol::Close) => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    Kind::End => return Err(self.error(")")),
                    Kind::Word(_)
                    | Kind::Quoted(_)
                    | Kind::Text(_)
                    | Kind::Number(_)
                    | Kind::Parameter(_)
                    | Kind::Symbol(_)
                    | Kind::Other(_) => {}
                }
            }
        }
        while self.is_any(&["precision", "time", "zone"])
            || self.is_any(&["with", "without"]) && self.is_word(1, "time")
        {
            self.bump();
        }
        // The standard writes an array of one dimension with a word.
        let most = if self.eat("array") {
            1
        } else {
            Self::MAX_DEPTH
        };
        let mut dimensions = 0..most;
        while self.is_symbol(Symbol::OpenArray) {
            if dimensions.next().is_none() {
                return Err(SqlError::TooDeep { at: self.at() });
            }
            self.bump();
            if matches!(self.kind(0), Kind::Number(_)) {
                self.bump();
            }
            self.expect_symbol(Symbol::CloseArray, "]")?;
        }
        self.stated(first)
    }

    /// The type written in the tokens from index `first` up to the next token.
    fn stated(&mut self, first: usize) -> Result<Type, SqlError> {
        let at = self
            .tokens
            .get(first)
            .map_or(Location::START, |token| token.at);
        let text = self.written_since(first).ok_or(SqlError::Syntax {
            at,
            expected: "a type",
            found: self.next_text(),
        })?;
        let text = in_brackets(text).unwrap_or_else(|| text.to_owned());
        // GQL reads `public.mood` as a type of a host, whichever schema it is of.
        if let Some(declared) = self.declared_type((&text, first), Spelt::Whole)? {
            return Ok(declared);
        }
        match value_type(&text) {
            Ok(found) => Ok(Type::Value(found)),
            Err(source) => {
                let declared = self.declared_type((&text, first), Spelt::Either)?;
                declared.ok_or_else(|| self.no_type(&text, at, source))
            }
        }
    }

    /// That `text`, which is `at`, is no type: for `source` if it begins with the name of one.
    fn no_type(&self, text: &str, at: Location, source: GqlError) -> SqlError {
        let named = Parser::new(text, self.views).and_then(|mut parser| parser.name());
        // A type that takes no number in parentheses, or that is not written like this.
        let is_type = |name: &String| {
            value_type(name).is_ok()
                || self.views.enumeration(name).is_some()
                || self.views.domain(name).is_some()
        };
        let Some(name) = named.ok().filter(|name| !is_type(name)) else {
            return SqlError::Type { at, source };
        };
        let brackets = if text.ends_with(']') { "[]" } else { "" };
        let name = name + brackets;
        SqlError::NoType { name, at }
    }

    /// The same, which is to be no domain.
    fn value_type(&mut self, first: usize) -> Result<ValueType, SqlError> {
        let refused = self.unsupported(Construct::Type);
        if let Type::Value(value_type) = self.stated(first)? {
            return Ok(value_type);
        }
        Err(refused)
    }

    /// What `read` makes of `text`, which the host has for something that the statement names: all
    /// that it says counts for the whole.
    fn inside<T>(
        &mut self,
        text: &str,
        read: impl FnOnce(&mut Parser<'_>) -> Result<T, SqlError>,
    ) -> Result<T, SqlError> {
        self.deeper(|outside| {
            let at = outside.at();
            let mut parser = Parser::new(text, outside.views)?;
            if outside.texts >= MOST_TEXTS {
                return Err(SqlError::TooDeep { at });
            }
            // What is known of a query is kept by where it is, which is nowhere else then.
            parser.texts = outside.texts.saturating_add(1);
            let lines = parser.texts.saturating_mul(APART_BY);
            for token in &mut parser.tokens {
                token.at = token.at.below(lines);
            }
            parser.depth = outside.depth;
            parser.names = Names::Kept;
            parser.size = outside.size;
            parser.recursions = outside.recursions;
            parser.writers = std::mem::take(&mut outside.writers);
            let found = read(&mut parser)?;
            if !matches!(parser.kind(0), Kind::End) {
                return Err(parser.trailing());
            }
            outside.source = outside.source.take().or(parser.source);
            outside.size = parser.size;
            outside.writers = parser.writers;
            outside.recursions = parser.recursions;
            outside.texts = parser.texts;
            outside.drawn = outside.drawn.saturating_add(parser.drawn);
            if parser.effect == Effect::Writes {
                outside.effect = Effect::Writes;
            }
            outside.mentions.tables.append(&mut parser.mentions.tables);
            outside.mentions.types.append(&mut parser.mentions.types);
            let routines = &mut outside.mentions.routines;
            routines.append(&mut parser.mentions.routines);
            outside.mentions.fields.append(&mut parser.mentions.fields);
            Ok(found)
        })
    }

    /// Notes that the token of index `first` is a name of the host that says nothing of its
    /// `schema`.
    fn is_bare(&mut self, first: usize, schema: String) {
        let token = self.tokens.get(first);
        let bare = token.map(|token| (token.start, schema));
        self.mentions.bare.extend(bare);
    }

    /// What is written in the tokens from index `first` up to the next token, for the host to keep:
    /// a name that says nothing of its schema is of the first of them.
    fn kept_since(&self, first: usize) -> String {
        let last = self
            .next
            .checked_sub(1)
            .and_then(|last| self.tokens.get(last));
        let written = self.tokens.get(first).zip(last);
        written.map_or_else(String::new, |(first, last)| {
            let is_elsewhere = |schema: &str| schema != OWN_SCHEMA;
            let written = first.start..last.end;
            self.mentions.spelt((self.sql, written), is_elsewhere)
        })
    }

    /// What is written in the tokens from index `first` up to the next token.
    fn written_since(&self, first: usize) -> Option<&str> {
        let last = self.tokens.get(self.next.checked_sub(1)?)?;
        let text = self.sql.get(self.tokens.get(first)?.start..last.end)?;
        (!text.is_empty()).then_some(text)
    }

    /// What the function `name` tells, of the type `timed`, in as many digits of a second as `( … )`
    /// says, which comes next.
    fn clock(&mut self, name: &str, timed: &str, at: Location) -> Result<Expr, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let Kind::Number(digits) = self.kind(0).clone() else {
            return Err(self.error("a number of digits"));
        };
        self.bump();
        self.expect_symbol(Symbol::Close, ")")?;
        let target = value_type(&format!("{timed}({digits})"));
        let target = target.map_err(|source| SqlError::Type { at, source })?;
        Ok(Expr {
            kind: ExprKind::Cast(Box::new(called(name, at)), Type::Value(target)),
            at,
        })
    }

    /// A column `[[schema.]table.]column` or a call `name(…)`, beginning at `at`.
    fn named(&mut self, at: Location) -> Result<Expr, SqlError> {
        let is_quoted = matches!(self.kind(0), Kind::Quoted(_));
        let begun = self.next;
        let first = self.catalog_name()?;
        let timed = CLOCKS.iter().find(|(name, _)| *name == first.folded);
        if let Some((_, timed)) = timed.filter(|_| !is_quoted && self.is_symbol(Symbol::Open)) {
            return self.clock(&first.folded, timed, at);
        }
        if self.is_symbol(Symbol::Open) {
            if let Some(called) = self.routine((None, &first), (at, begun))? {
                return Ok(called);
            }
            return self.call(first.folded, at);
        }
        let is_called = !is_quoted && CALLED.contains(&first.folded.as_str());
        if is_called && !self.is_symbol(Symbol::Dot) {
            return Ok(called(&first.folded, at));
        }
        let kind = if self.eat_symbol(Symbol::Dot) {
            if self.eat_symbol(Symbol::Star) {
                let kind = ExprKind::Row(Qualifier {
                    schema: None,
                    table: first.folded,
                    at: first.at,
                });
                return Ok(Expr { kind, at });
            }
            let column = self.catalog_name()?;
            if self.is_symbol(Symbol::Open) {
                if let Some(called) = self.routine((Some(&first.folded), &column), (at, begun))? {
                    return Ok(called);
                }
                // Where PostgreSQL has the functions of its own.
                return if first.folded == SYSTEM || is_expanding(&first.folded, &column.folded) {
                    self.call(column.folded, at)
                } else {
                    Err(SqlError::unsupported(Construct::Function, at))
                };
            }
            let (schema, table, column) = if self.eat_symbol(Symbol::Dot) {
                (Some(first.folded), column.folded, self.catalog_name()?)
            } else {
                (None, first.folded, column)
            };
            if self.is_symbol(Symbol::Dot) {
                return Err(SqlError::unsupported(Construct::Expression, at));
            }
            ExprKind::Column {
                table: Some(Qualifier {
                    schema,
                    table,
                    at: Some(at),
                }),
                // The whole of it is what names the column.
                column: Name {
                    at: Some(at),
                    ..column
                },
            }
        } else {
            ExprKind::Column {
                table: None,
                column: first,
            }
        };
        Ok(Expr { kind, at })
    }

    /// The call of `name`, whose `(` comes next.
    fn call(&mut self, name: String, at: Location) -> Result<Expr, SqlError> {
        if let Some(asked) = self.asked(&name, at)? {
            return Ok(asked);
        }
        if KEPT.contains(&name.as_str()) {
            let kind = self.converted(&name, at)?;
            return Ok(Expr { kind, at });
        }
        if let Some(listed) = self.listed(&name, at)? {
            return Ok(listed);
        }
        if name == "random" && !matches!(self.kind(1), Kind::Symbol(Symbol::Close)) {
            return self.random_between(at);
        }
        let function = self.function(name, at)?;
        let kind = if self.eat("over") {
            let window = self.window()?;
            ExprKind::Over(Box::new(Over { function, window }))
        } else {
            ExprKind::Function(function)
        };
        Ok(Expr { kind, at })
    }

    /// `(value)` after the name of the type `name`, as PostgreSQL also writes `value::name`.
    fn converted(&mut self, name: &str, at: Location) -> Result<ExprKind, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let value = self.expr()?;
        self.expect_symbol(Symbol::Close, ")")?;
        let target = value_type(name).map_err(|source| SqlError::Type { at, source })?;
        Ok(cast(value, Type::Value(target)))
    }

    /// What `act` comes to, by the parameter that says so. The names of its lock come next.
    fn lock(&mut self, act: LockAct, at: Location) -> Result<Expr, SqlError> {
        let mut keys = Vec::new();
        if act != LockAct::ReleaseAll {
            loop {
                let first = self.next;
                let _read = self.expr()?;
                keys.push(self.written_since(first).unwrap_or_default().to_owned());
                if keys.len() == 2 || !self.eat_symbol(Symbol::Comma) {
                    break;
                }
            }
        }
        self.expect_symbol(Symbol::Close, ")")?;
        let keys = if keys.is_empty() {
            String::new()
        } else {
            locks::query(&keys)
        };
        let number = self.locks.len().saturating_add(1);
        let parameter = format!("session.lock.{number}");
        let kind = ExprKind::Parameter(parameter.clone());
        let lock = Lock {
            parameter,
            act,
            keys,
        };
        self.locks.push((at, lock));
        Ok(Expr { kind, at })
    }

    /// The call of `name` with its arguments, whose `(` comes next.
    fn function(&mut self, name: String, at: Location) -> Result<Function, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        if let Some(numbering) = self.numbering(&name, at)? {
            return Ok(numbering);
        }
        if let Some(drawn) = Drawn::named(&name) {
            self.drawn = self.drawn.saturating_add(1);
            if drawn.is_change() {
                self.effect = Effect::Writes;
            }
        }
        if let Some(function) = CatalogFunction::named(&name) {
            self.source = Some(Source::System);
            if function == CatalogFunction::SetSetting {
                self.setters.push(at);
            }
        }
        if let Some(act) = LockAct::named(&name) {
            let done = self.lock(act, at)?;
            return Ok(Function::plain(at, Spelling::Call, &name, vec![done]));
        }
        if let Some((name, args)) = self.spoken(&name)? {
            return Ok(Function::plain(at, Spelling::Call, name, args));
        }
        let duplicates = if self.eat("distinct") {
            Duplicates::Distinct
        } else {
            self.eat("all");
            Duplicates::All
        };
        let mut args = Vec::new();
        let mut order_by = Vec::new();
        if !self.eat_symbol(Symbol::Close) {
            loop {
                if self.is_given_by_name() {
                    let rest = self.by_name(&name, args.len())?;
                    args.extend(rest.into_iter().map(Argument::Value));
                    self.expect_symbol(Symbol::Close, ")")?;
                    break;
                }
                if self.eat_symbol(Symbol::Star) {
                    args.push(Argument::Star);
                } else {
                    args.push(Argument::Value(self.expr()?));
                }
                if self.eat_symbol(Symbol::Comma) {
                    continue;
                }
                order_by = self.order_by()?;
                self.expect_symbol(Symbol::Close, ")")?;
                break;
            }
        }
        if CatalogFunction::named(&name) == Some(CatalogFunction::SetSetting)
            && let [_, _, Argument::Value(is_local)] = args.as_mut_slice()
        {
            sets::told(is_local);
        }
        let ordering = if self.is_word(0, "within") && self.is_word(1, "group") {
            self.bump();
            self.bump();
            if !order_by.is_empty() {
                return Err(SqlError::unsupported(Construct::Function, at));
            }
            self.expect_symbol(Symbol::Open, "(")?;
            order_by = self.order_by()?;
            self.expect_symbol(Symbol::Close, ")")?;
            Ordering::Group
        } else {
            Ordering::Arguments
        };
        let filter = if self.eat("filter") {
            self.expect_symbol(Symbol::Open, "(")?;
            self.expect("where")?;
            let filter = self.expr()?;
            self.expect_symbol(Symbol::Close, ")")?;
            Some(Box::new(filter))
        } else {
            None
        };
        Ok(Function {
            spelling: Spelling::Call,
            at,
            name,
            duplicates,
            args,
            order_by,
            ordering,
            filter,
        })
    }
}

/// The call of the function `name`, which takes no `( )`.
fn called(name: &str, at: Location) -> Expr {
    Expr {
        kind: ExprKind::Function(Function::plain(at, Spelling::Call, name, Vec::new())),
        at,
    }
}

/// `left op right`, the operator of which is at `at`.
fn binary(left: Expr, (at, op): (Location, Operator), right: Expr) -> Expr {
    Expr {
        kind: ExprKind::Binary(Box::new(left), op, Box::new(right)),
        at,
    }
}

/// What an operator at `at` makes of `args`: the function called `name` does.
fn operated(at: Location, name: &str, args: Vec<Expr>) -> Expr {
    let function = Function::plain(at, Spelling::Operator, name, args);
    Expr {
        kind: ExprKind::Function(function),
        at,
    }
}

/// The type that PostgreSQL calls `text`: `…[]` is a list, whose size, if one is given, PostgreSQL
/// does not hold to either.
fn value_type(text: &str) -> Result<ValueType, GqlError> {
    let text = &*unquoted(text);
    if let Some(element) = element_of(text) {
        return Ok(ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(value_type(element)?),
            max_length: None,
        });
    }
    // GQL has no spelling for one of months and seconds both. Six digits of a second are all that
    // PostgreSQL has.
    let is_whole = |text: &str| text.trim_end().eq_ignore_ascii_case("interval");
    if is_whole(text) || text.strip_suffix("(6)").is_some_and(is_whole) {
        return Ok(ValueType::Duration);
    }
    leaph_gql::parser::parse_value_type(&gql_type(text))
}

/// `text`, a type, without the quotes about its name if it is one that PostgreSQL has. Its `"char"`
/// is not `char`.
fn unquoted(text: &str) -> Cow<'_, str> {
    let named = text.strip_prefix('"').and_then(|rest| rest.split_once('"'));
    match named {
        Some((name, rest)) if KEPT.contains(&name.strip_prefix('_').unwrap_or(name)) => {
            Cow::Owned(format!("{name}{rest}"))
        }
        Some(_) | None => Cow::Borrowed(text),
    }
}

/// What the entries of an array are where PostgreSQL calls it `text`, which may be the name that it
/// keeps the array by: `_int4` is `int4[]`.
fn element_of(text: &str) -> Option<&str> {
    let kept = text.strip_prefix('_');
    if let Some(element) = kept.filter(|name| KEPT.contains(&&*name.to_ascii_lowercase())) {
        return Some(element);
    }
    let (element, size) = text.strip_suffix(']')?.rsplit_once('[')?;
    let is_size = size.trim().chars().all(|digit| digit.is_ascii_digit());
    is_size.then(|| element.trim_end())
}

/// `text[]` for the `text ARRAY` or `text ARRAY[4]` of the standard, which has one dimension.
fn in_brackets(text: &str) -> Option<String> {
    let sized = element_of(text).unwrap_or(text);
    let (entry, word) = sized.rsplit_once(char::is_whitespace)?;
    word.eq_ignore_ascii_case("array")
        .then(|| [entry.trim_end(), "[]"].concat())
}

/// How GQL spells the type that PostgreSQL calls `text`; `interval` stays that.
fn gql_spelling(text: &str) -> String {
    let text = &*unquoted(text);
    element_of(text).map_or_else(
        || gql_type(text).into_owned(),
        |element| format!("LIST<{}>", gql_spelling(element)),
    )
}

/// What begins the statements of PostgreSQL that are not read as one of a graph.
const STATEMENTS: &[&str] = &[
    "abort",
    "analyze",
    "begin",
    "checkpoint",
    "close",
    "cluster",
    "commit",
    "copy",
    "deallocate",
    "declare",
    "discard",
    "end",
    "execute",
    "explain",
    "fetch",
    "import",
    "listen",
    "load",
    "lock",
    "move",
    "notify",
    "prepare",
    "reassign",
    "refresh",
    "reindex",
    "release",
    "reset",
    "rollback",
    "savepoint",
    "security",
    "set",
    "show",
    "start",
    "unlisten",
    "vacuum",
];

/// The names that PostgreSQL keeps its types by, among those that are read here.
const KEPT: &[&str] = &[
    "bool",
    "bpchar",
    "bytea",
    "cidr",
    "date",
    "float4",
    "float8",
    "inet",
    "int2",
    "int4",
    "int8",
    "interval",
    "json",
    "jsonb",
    "jsonpath",
    "name",
    "numeric",
    "oid",
    "text",
    "time",
    "timestamp",
    "timestamptz",
    "timetz",
    "tsquery",
    "tsvector",
    "uuid",
    "varchar",
    "vector",
];

/// Names of types that a text may come after, which is then of the type.
const TYPED: &[&str] = &[
    "bigint",
    "bool",
    "boolean",
    "bytea",
    "cidr",
    "date",
    "float4",
    "float8",
    "inet",
    "int",
    "int2",
    "int4",
    "int8",
    "integer",
    "interval",
    "json",
    "jsonb",
    "numeric",
    "real",
    "smallint",
    "text",
    "time",
    "timestamp",
    "timestamptz",
    "timetz",
    "tsquery",
    "tsvector",
    "uuid",
    "vector",
];

/// The name of the row that `expr` may be, if it is a name in parentheses.
fn row_in_parentheses(expr: &Expr) -> Option<Qualifier> {
    let ExprKind::Paren(inner) = &expr.kind else {
        return None;
    };
    if let ExprKind::Column {
        table: None,
        column,
    } = &inner.kind
    {
        let table = column.folded.clone();
        return Some(Qualifier {
            schema: None,
            table,
            at: column.at,
        });
    }
    if let ExprKind::Row(table) = &inner.kind {
        return Some(table.clone());
    }
    if let ExprKind::Column {
        table:
            Some(Qualifier {
                schema: None,
                table,
                at,
            }),
        column,
    } = &inner.kind
    {
        return Some(Qualifier {
            schema: Some(table.clone()),
            table: column.folded.clone(),
            at: *at,
        });
    }
    row_in_parentheses(inner)
}

/// `inner` as a `target`. PostgreSQL has words of its own for some types, which GQL does not read:
/// a literal is taken for what it says at once, if it says a value. Another stays as it is spelt, to
/// be told of.
fn cast(inner: Expr, target: Type) -> ExprKind {
    if let ExprKind::Literal(literal) = &inner.kind
        && let Type::Value(value_type) = &target
        && let Value::Text(spelt) = literal
        && let Some(said) = leaph_gql::spelling::read(spelt, value_type)
        && eval_cast_expr(Value::Text(spelt.clone()), value_type).is_ok()
    {
        let is_whole = matches!(said, Value::Duration(..));
        let kind = ExprKind::Literal(said);
        if is_whole {
            return kind;
        }
        let at = inner.at;
        return ExprKind::Cast(Box::new(Expr { kind, at }), target);
    }
    if let ExprKind::Literal(_) = &inner.kind
        && let Type::Domain(of) = &target
    {
        // It is taken for what the type below reads in it, which it is cast to later.
        let at = inner.at;
        let read = cast(inner, Type::Value(of.domain().value_type().clone()));
        if let ExprKind::Cast(value, _) = read {
            return ExprKind::Cast(value, target);
        }
        return ExprKind::Cast(Box::new(Expr { kind: read, at }), target);
    }
    ExprKind::Cast(Box::new(inner), target)
}

/// The GQL spelling of the PostgreSQL type `text`, where the two differ: PostgreSQL's `int8`
/// is 64 bits where GQL's is 8, and `int` and `float` have PostgreSQL's widths.
fn gql_type(text: &str) -> Cow<'_, str> {
    if let Some(timed) = timed(text) {
        return Cow::Owned(timed);
    }
    let words: Vec<String> = text
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    Cow::Borrowed(match words.join(" ").as_str() {
        "int2" | "smallint" => "INT16",
        "int" | "int4" | "integer" => "INT32",
        "int8" | "bigint" => "INT64",
        "float4" | "real" => "FLOAT32",
        "float" | "float8" | "double precision" => "FLOAT64",
        // PostgreSQL keeps names, and one letter of `"char"`, in types of their own.
        // A path is the text that spells it, and what a text is searched by is known by its name.
        "text" | "name" | "\"char\"" | "bpchar" | "jsonpath" | "regconfig" | "regdictionary" => {
            "STRING"
        }
        "oid" => "UINT32",
        "bytea" => "BYTES",
        "jsonb" => "JSON",
        // GQL's bare `TIME` is of another type than the times without a zone are.
        "time" => "TIME WITHOUT TIME ZONE",
        "timestamptz" => "TIMESTAMP WITH TIME ZONE",
        "timetz" => "TIME WITH TIME ZONE",
        _ => text,
    })
}

/// How GQL spells `text`, a type of times that says how many digits of a second it keeps. More than
/// six are six, as in PostgreSQL.
fn timed(text: &str) -> Option<String> {
    let (name, rest) = text.split_once('(')?;
    let (digits, zone) = rest.split_once(')')?;
    let digits = digits.trim().parse::<u8>().ok()?.min(6);
    let zone: Vec<_> = zone
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let name = name.trim().to_ascii_lowercase();
    let (name, zone) = match (name.as_str(), zone.join(" ").as_str()) {
        ("timestamptz", "") | ("timestamp", "with time zone") => ("TIMESTAMP", "WITH"),
        ("timestamp", "" | "without time zone") => ("TIMESTAMP", "WITHOUT"),
        ("timetz", "") | ("time", "with time zone") => ("TIME", "WITH"),
        ("time", "" | "without time zone") => ("TIME", "WITHOUT"),
        _ => return None,
    };
    Some(format!("{name}({digits}) {zone} TIME ZONE"))
}

/// A number literal as a GQL value.
///
/// One with a fraction or an exponent, or that is more than an integer, is a decimal, as in
/// PostgreSQL. One with a fraction or an exponent and more digits than a decimal is a `Float64`.
fn number(text: &str) -> Result<Value, SqlError> {
    let refused = || SqlError::Number(text.to_owned());
    if let Ok(integer) = text.parse::<i64>() {
        return Ok(Value::Int64(integer));
    }
    if let Ok(decimal) = text.parse::<Decimal>() {
        return Ok(Value::Decimal(decimal));
    }
    if !text.contains(['.', 'e', 'E']) {
        return Err(refused());
    }
    text.parse().map(Value::Float64).map_err(|_| refused())
}

/// The least integer without its sign, which is more than the greatest one.
fn least_contrary() -> Decimal {
    Decimal::from(i64::MIN.unsigned_abs())
}
