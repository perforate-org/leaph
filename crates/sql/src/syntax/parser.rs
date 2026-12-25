//! SQL tokens as a tree, by recursive descent.
//!
//! The grammar is PostgreSQL's, cut down to the forms in [`super::ast`]. A form PostgreSQL has
//! but this front end does not lower is refused here, at the place it begins, with
//! [`SqlError::Unsupported`] and the [`Construct`] it is; anything else that does not parse is a
//! [`SqlError::Syntax`] error.

mod session;

use std::collections::BTreeSet;

use leaph_decimal::Decimal;
use leaph_gql::ast::{
    BinaryOp, CmpOp, Keyword, NullOrder, SetQuantifier, SortDirection, TruthValue, UnaryOp,
    ValueType,
};
use leaph_gql::chain::{MAX_HEIGHT, balanced, height_of};
use leaph_gql::{GqlError, Value};

use super::ast::{
    AlterAction, AlterTable, ColumnDef, ColumnKey, CreateTable, DefaultDef, DropTable, TableShape,
};
use super::ast::{
    Argument, Delete, DerivedRows, Duplicates, Expr, ExprKind, FromItem, Function, Insert,
    InsertRows, Join, JoinKind, Name, Negation, Operator, OrderKey, Quantity, Query, SelectItem,
    Statement, TableRef, TableSource, Update,
};
#[cfg(feature = "cypher")]
use super::ast::{ConflictAction, OnConflict};
use super::lexer::{self, Kind, Symbol, Token};
use crate::error::{Construct, Location, SqlError};
use crate::literal;
use crate::schema::{
    Generated, Mode, Nullability, OnDelete, OnExisting, OnMissing, Storage, Uniqueness,
};
use crate::session::Session;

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

/// Words that are never a name unless quoted, so that a clause keyword is never read as an
/// alias. PostgreSQL's reserved words, with `set` (so `UPDATE t SET` has no alias).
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
    "over",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "set",
    "similar",
    "some",
    "table",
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

/// Words after a column's type that end it: the constraints this front end reads.
const TYPE_ENDS: &[&str] = &["not", "null", "primary", "unique", "default", "storage"];

/// Column constraints this front end does not read.
const COLUMN_CONSTRAINTS: &[&str] = &["check", "collate", "constraint", "generated", "references"];

/// The keyword that opens a graph table.
const GRAPH_TABLE: &str = "graph_table";

/// The token after the last one: [`Kind::End`].
static END: Kind = Kind::End;

/// The statement about a session that `sql` is, if it is one.
pub(crate) fn session(sql: &str) -> Result<Option<Session>, SqlError> {
    let mut parser = Parser::new(sql)?;
    while parser.eat_symbol(Symbol::Semicolon) {}
    let found = parser.session()?;
    while parser.eat_symbol(Symbol::Semicolon) {}
    if found.is_some() && !matches!(parser.kind(0), Kind::End) {
        return Err(parser.trailing());
    }
    Ok(found)
}

/// The statements of `sql` as they are written there.
pub(crate) fn split(sql: &str) -> Result<Vec<&str>, SqlError> {
    let mut statements = Vec::new();
    let mut first = None;
    for token in lexer::tokens(sql)? {
        if matches!(token.kind, Kind::End | Kind::Symbol(Symbol::Semicolon)) {
            let whole = first.take().and_then(|start| sql.get(start..token.start));
            statements.extend(whole.map(str::trim_end));
        } else {
            first = first.or(Some(token.start));
        }
    }
    Ok(statements)
}

/// The statements of `sql`, separated by semicolons, and the names of the parameters in it.
pub(crate) fn statements(sql: &str) -> Result<(Vec<Statement>, BTreeSet<String>), SqlError> {
    let mut parser = Parser::new(sql)?;
    let parameters = parser.parameters();
    let mut found = Vec::new();
    loop {
        while parser.eat_symbol(Symbol::Semicolon) {}
        if matches!(parser.kind(0), Kind::End) {
            return Ok((found, parameters));
        }
        found.push(parser.statement()?);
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
}

impl<'s> Parser<'s> {
    /// The parser of `sql`, before its first token.
    fn new(sql: &'s str) -> Result<Self, SqlError> {
        Ok(Self {
            sql,
            tokens: lexer::tokens(sql)?,
            next: 0,
            depth: 0,
            height: 0,
        })
    }

    /// The names of the parameters in the text, without their `$`.
    fn parameters(&self) -> BTreeSet<String> {
        let names = self.tokens.iter().filter_map(|token| {
            if let Kind::Parameter(name) = &token.kind {
                Some(name.clone())
            } else {
                None
            }
        });
        names.collect()
    }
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
            found: describe(self.kind(0)),
        }
    }

    /// An [`SqlError::Unsupported`] for the construct that begins at the next token.
    fn unsupported(&self, construct: Construct) -> SqlError {
        SqlError::unsupported(construct, self.at())
    }

    /// The error for a token after a complete statement.
    fn trailing(&self) -> SqlError {
        if self.is_any(&["union", "intersect", "except"]) {
            self.unsupported(Construct::QueryBody)
        } else if self.is_any(CLAUSES) {
            self.unsupported(Construct::Clause)
        } else {
            self.error("the end of the statement")
        }
    }

    /// Whether the next token can be a name: an unreserved word or a quoted name.
    fn at_name(&self) -> bool {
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
        if !self.at_name() {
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
        Ok(Name { folded, written })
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

    /// One statement.
    fn statement(&mut self) -> Result<Statement, SqlError> {
        if self.is_word(0, "select") {
            Ok(Statement::Query(Box::new(self.query()?)))
        } else if self.is_word(0, "insert") {
            Ok(Statement::Insert(self.insert()?))
        } else if self.is_word(0, "update") {
            Ok(Statement::Update(self.update()?))
        } else if self.is_word(0, "delete") {
            Ok(Statement::Delete(self.delete()?))
        } else if self.is_word(0, "create") {
            Ok(Statement::CreateTable(self.create_table()?))
        } else if self.is_word(0, "alter") {
            Ok(Statement::AlterTable(self.alter_table()?))
        } else if self.is_word(0, "drop") {
            Ok(Statement::DropTable(self.drop_table()?))
        } else if self.is_word(0, "with") {
            Err(self.unsupported(Construct::With))
        } else if self.is_any(&["values", "table"]) || self.is_symbol(Symbol::Open) {
            Err(self.unsupported(Construct::QueryBody))
        } else if self.is_any(STATEMENTS) {
            Err(self.unsupported(Construct::Statement))
        } else {
            Err(self.error("a statement"))
        }
    }

    // ---- Schema ----

    /// `CREATE [EDGE] TABLE [IF NOT EXISTS] name ( element, … ) [ON DELETE …] [STRICT]`, where an
    /// element is a column, `PRIMARY KEY ( column )`, or in an edge table `FROM label TO label`.
    fn create_table(&mut self) -> Result<CreateTable, SqlError> {
        self.expect("create")?;
        let edge = self.eat("edge");
        if !self.is_word(0, "table") {
            return Err(self.unsupported(Construct::Statement));
        }
        self.expect("table")?;
        let existing = if self.eat("if") {
            self.expect("not")?;
            self.expect("exists")?;
            OnExisting::Keep
        } else {
            OnExisting::Refuse
        };
        let name = self.catalog_name()?;
        self.expect_symbol(Symbol::Open, "(")?;
        let mut connections = Vec::new();
        let mut columns = Vec::new();
        let mut primary_key = None;
        loop {
            if edge && self.is_word(0, "from") {
                self.bump();
                let from = self.catalog_name()?;
                self.expect("to")?;
                connections.push((from, self.catalog_name()?));
            } else if self.is_word(0, "primary") {
                let key_at = self.at();
                self.bump();
                self.expect("key")?;
                self.expect_symbol(Symbol::Open, "(")?;
                let key = self.catalog_name()?;
                if !self.is_symbol(Symbol::Close) {
                    return Err(self.unsupported(Construct::Constraint));
                }
                self.bump();
                primary_key = Some((key, key_at));
            } else if self.is_any(&[
                "constraint",
                "unique",
                "check",
                "foreign",
                "exclude",
                "like",
            ]) {
                return Err(self.unsupported(Construct::Constraint));
            } else {
                columns.push(self.column_def()?);
            }
            if !self.eat_symbol(Symbol::Comma) {
                break;
            }
        }
        self.expect_symbol(Symbol::Close, ")")?;
        let on_delete = if self.eat("on") {
            self.expect("delete")?;
            if self.eat("cascade") {
                OnDelete::Cascade
            } else {
                self.expect("no")?;
                self.expect("action")?;
                OnDelete::NoAction
            }
        } else {
            OnDelete::NoAction
        };
        let mode = if self.eat("strict") {
            Mode::Strict
        } else {
            Mode::Open
        };
        let shape = if edge {
            if connections.is_empty() {
                return Err(self.error("FROM label TO label"));
            }
            TableShape::Edge {
                connections,
                on_delete,
            }
        } else if matches!(on_delete, OnDelete::Cascade) {
            return Err(self.unsupported(Construct::Clause));
        } else {
            TableShape::Vertex
        };
        Ok(CreateTable {
            name,
            existing,
            shape,
            columns,
            primary_key,
            mode,
        })
    }

    /// `name type [constraint …]`, where a constraint is `NOT NULL`, `NULL`, `PRIMARY KEY`,
    /// `UNIQUE`, `DEFAULT expr`, `GENERATED … AS IDENTITY` or `STORAGE INLINE`.
    fn column_def(&mut self) -> Result<ColumnDef, SqlError> {
        let at = self.at();
        let name = self.catalog_name()?;
        let (value_type, generated) = self.column_type()?;
        let mut column = ColumnDef {
            at,
            name,
            value_type,
            nullability: match generated {
                Some(_) => Nullability::NotNull,
                None => Nullability::Nullable,
            },
            key: ColumnKey::Plain,
            uniqueness: Uniqueness::Shared,
            default: generated.map(DefaultDef::Generated),
            storage: Storage::Record,
        };
        loop {
            if self.eat("not") {
                self.expect("null")?;
                column.nullability = Nullability::NotNull;
            } else if self.eat("null") {
                column.nullability = Nullability::Nullable;
            } else if self.eat("primary") {
                self.expect("key")?;
                column.key = ColumnKey::Primary;
            } else if self.eat("unique") {
                column.uniqueness = Uniqueness::Unique;
            } else if self.is_word(0, "default") {
                if column.default.is_some() {
                    return Err(self.unsupported(Construct::Constraint));
                }
                self.bump();
                column.default = Some(self.default_value()?);
            } else if self.eat("storage") {
                if self.eat("inline") {
                    column.storage = Storage::Inline;
                } else {
                    return Err(self.error("INLINE"));
                }
            } else if self.is_word(0, "generated") {
                if column.default.is_some() {
                    return Err(self.unsupported(Construct::Constraint));
                }
                column.default = Some(DefaultDef::Generated(self.identity(&column.value_type)?));
                column.nullability = Nullability::NotNull;
            } else if self.is_any(COLUMN_CONSTRAINTS) {
                return Err(self.unsupported(Construct::Constraint));
            } else {
                return Ok(column);
            }
        }
    }

    /// `GENERATED {ALWAYS | BY DEFAULT} AS IDENTITY [(option …)]` of a column of `value_type`. A
    /// column computed from others is not supported.
    fn identity(&mut self, value_type: &ValueType) -> Result<Generated, SqlError> {
        self.expect("generated")?;
        let generated = if self.eat("always") {
            Generated::Always
        } else {
            self.expect("by")?;
            self.expect("default")?;
            Generated::Serial
        };
        self.expect("as")?;
        if self.is_symbol(Symbol::Open) || !self.eat("identity") {
            return Err(self.unsupported(Construct::Constraint));
        }
        if self.eat_symbol(Symbol::Open) {
            while !self.eat_symbol(Symbol::Close) {
                self.identity_option(value_type)?;
            }
        }
        Ok(generated)
    }

    /// One option of the sequence of an identity column of `value_type`, as tools write them out:
    /// what the sequence does anyway, or how it is kept, which is up to the host. Any other is not
    /// supported.
    fn identity_option(&mut self, value_type: &ValueType) -> Result<(), SqlError> {
        let refused = self.unsupported(Construct::Constraint);
        if self.eat("sequence") {
            self.expect("name")?;
            let _name = self.catalog_name()?;
            if self.eat_symbol(Symbol::Dot) {
                let _name = self.catalog_name()?;
            }
            return Ok(());
        }
        if self.eat("no") {
            let is_known = self.eat("minvalue") || self.eat("maxvalue") || self.eat("cycle");
            return is_known.then_some(()).ok_or(refused);
        }
        let wanted = if self.eat("cache") {
            None
        } else if self.eat("increment") {
            self.eat("by");
            Some(1)
        } else if self.eat("start") {
            self.eat("with");
            Some(1)
        } else if self.eat("minvalue") {
            Some(1)
        } else if self.eat("maxvalue") {
            Some(if matches!(value_type, ValueType::Int16 { .. }) {
                i16::MAX.into()
            } else if matches!(value_type, ValueType::Int32 { .. }) {
                i32::MAX.into()
            } else {
                i64::MAX
            })
        } else {
            return Err(refused);
        };
        let Kind::Number(number) = self.bump() else {
            return Err(refused);
        };
        let is_so = wanted.is_none_or(|wanted| number.parse() == Ok(wanted));
        is_so.then_some(()).ok_or(refused)
    }

    /// The value after `DEFAULT`: a new UUID, which the host generates, or an expression.
    fn default_value(&mut self) -> Result<DefaultDef, SqlError> {
        let generated = if self.is_word(0, "gen_random_uuid") || self.is_word(0, "uuidv4") {
            Some(Generated::RandomUuid)
        } else if self.is_word(0, "uuidv7") {
            Some(Generated::TimelyUuid)
        } else {
            None
        };
        if let Some(generated) = generated
            && matches!(self.kind(1), Kind::Symbol(Symbol::Open))
            && matches!(self.kind(2), Kind::Symbol(Symbol::Close))
        {
            self.bump();
            self.bump();
            self.bump();
            return Ok(DefaultDef::Generated(generated));
        }
        Ok(DefaultDef::Value(self.concat()?))
    }

    /// A column's type: every token up to its first constraint or the `,` or `)` after it; a
    /// `serial` type is the integer type of its width, generated from a sequence.
    fn column_type(&mut self) -> Result<(ValueType, Option<Generated>), SqlError> {
        let at = self.at();
        let serial = match self.kind(0) {
            Kind::Word(word) => match word.as_str() {
                "smallserial" | "serial2" => Some("INT16"),
                "serial" | "serial4" => Some("INT32"),
                "bigserial" | "serial8" => Some("INT64"),
                _ => None,
            },
            Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => None,
        };
        if let Some(integer) = serial {
            self.bump();
            let value_type = leaph_gql::parser::parse_value_type(integer)
                .map_err(|source| SqlError::Type { at, source })?;
            return Ok((value_type, Some(Generated::Serial)));
        }
        let first = self.next;
        let mut depth = 0_usize;
        loop {
            match self.kind(0) {
                Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                Kind::Symbol(Symbol::Close | Symbol::Comma) if depth == 0 => break,
                Kind::Symbol(Symbol::Close) => depth = depth.saturating_sub(1),
                Kind::Word(word)
                    if depth == 0
                        && (TYPE_ENDS.contains(&word.as_str())
                            || COLUMN_CONSTRAINTS.contains(&word.as_str())) =>
                {
                    break;
                }
                Kind::End => break,
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
            self.bump();
        }
        Ok((self.value_type(first)?, None))
    }

    /// `ALTER TABLE name ADD [COLUMN] column | DROP [COLUMN] [IF EXISTS] name`.
    fn alter_table(&mut self) -> Result<AlterTable, SqlError> {
        self.expect("alter")?;
        if !self.is_word(0, "table") {
            return Err(self.unsupported(Construct::Statement));
        }
        self.expect("table")?;
        let name = self.catalog_name()?;
        let action = if self.eat("add") {
            self.eat("column");
            if self.is_any(&["constraint", "primary", "unique", "check", "foreign"]) {
                return Err(self.unsupported(Construct::Constraint));
            }
            AlterAction::AddColumn(self.column_def()?)
        } else if self.eat("drop") {
            self.eat("column");
            let missing = self.if_exists()?;
            AlterAction::DropColumn(self.catalog_name()?, missing)
        } else {
            return Err(self.unsupported(Construct::Clause));
        };
        if self.is_symbol(Symbol::Comma) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(AlterTable { name, action })
    }

    /// `DROP TABLE [IF EXISTS] name`.
    fn drop_table(&mut self) -> Result<DropTable, SqlError> {
        self.expect("drop")?;
        if !self.is_word(0, "table") {
            return Err(self.unsupported(Construct::Statement));
        }
        self.expect("table")?;
        let missing = self.if_exists()?;
        let name = self.catalog_name()?;
        if self.is_symbol(Symbol::Comma) || self.is_any(&["cascade", "restrict"]) {
            return Err(self.unsupported(Construct::Clause));
        }
        Ok(DropTable { name, missing })
    }

    /// `IF EXISTS` or nothing.
    fn if_exists(&mut self) -> Result<OnMissing, SqlError> {
        if self.eat("if") {
            self.expect("exists")?;
            Ok(OnMissing::Ignore)
        } else {
            Ok(OnMissing::Refuse)
        }
    }

    /// `SELECT …` with its `ORDER BY`, `LIMIT` and `OFFSET`.
    fn query(&mut self) -> Result<Query, SqlError> {
        let at = self.at();
        self.expect("select")?;
        let quantifier = if self.eat("distinct") {
            if self.is_word(0, "on") {
                return Err(self.unsupported(Construct::DistinctOn));
            }
            SetQuantifier::Distinct
        } else if self.eat("all") {
            SetQuantifier::All
        } else {
            SetQuantifier::None
        };
        let items = self.list(Self::select_item)?;
        let from = if self.eat("from") {
            self.list(Self::joined_tables)?
        } else {
            Vec::new()
        };
        let filter = self.eat("where").then(|| self.expr()).transpose()?;
        let group_by = if self.eat("group") {
            self.expect("by")?;
            if self.is_any(&["rollup", "cube", "grouping"]) && self.is_any_open_after() {
                return Err(self.unsupported(Construct::Clause));
            }
            self.list(Self::expr)?
        } else {
            Vec::new()
        };
        let having = self.eat("having").then(|| self.expr()).transpose()?;
        let order_by = if self.eat("order") {
            self.expect("by")?;
            self.list(Self::order_key)?
        } else {
            Vec::new()
        };
        let mut limit = None;
        let mut offset = None;
        loop {
            if limit.is_none() && self.eat("limit") {
                limit = Some(if self.eat("all") {
                    None
                } else {
                    Some(self.expr()?)
                });
            } else if offset.is_none() && self.eat("offset") {
                offset = Some(self.expr()?);
                if !self.eat("rows") {
                    self.eat("row");
                }
            } else {
                break;
            }
        }
        Ok(Query {
            at,
            quantifier,
            items,
            from,
            filter,
            group_by,
            having,
            order_by,
            limit: limit.flatten(),
            offset,
        })
    }

    /// The `SELECT …)` of a subquery whose `(` is already read.
    fn subquery(&mut self) -> Result<Query, SqlError> {
        if !self.is_word(0, "select") {
            return Err(self.unsupported(Construct::Subquery));
        }
        let query = self.query()?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(query)
    }

    /// Whether `(` follows the next token, as after `ROLLUP` or `GROUPING SETS`.
    fn is_any_open_after(&self) -> bool {
        matches!(self.kind(1), Kind::Symbol(Symbol::Open)) || self.is_word(1, "sets")
    }

    /// One item of a select list.
    fn select_item(&mut self) -> Result<SelectItem, SqlError> {
        if self.eat_symbol(Symbol::Star) {
            return Ok(SelectItem::Star);
        }
        if self.at_name()
            && matches!(self.kind(1), Kind::Symbol(Symbol::Dot))
            && matches!(self.kind(2), Kind::Symbol(Symbol::Star))
        {
            let table = self.name()?;
            self.bump();
            self.bump();
            return Ok(SelectItem::TableStar(table));
        }
        let expr = self.expr()?;
        let alias = if self.eat("as") {
            Some(self.label()?)
        } else {
            self.alias()?
        };
        Ok(SelectItem::Expr { expr, alias })
    }

    /// `[AS] alias`, if one comes next.
    fn alias(&mut self) -> Result<Option<String>, SqlError> {
        if self.eat("as") || self.at_name() {
            self.name().map(Some)
        } else {
            Ok(None)
        }
    }

    /// One `ORDER BY` key.
    fn order_key(&mut self) -> Result<OrderKey, SqlError> {
        let expr = self.expr()?;
        let direction = if self.eat("asc") {
            Some(SortDirection::Asc)
        } else if self.eat("desc") {
            Some(SortDirection::Desc)
        } else if self.is_word(0, "using") {
            return Err(self.unsupported(Construct::Clause));
        } else {
            None
        };
        let nulls = if self.eat("nulls") {
            if self.eat("first") {
                Some(NullOrder::First)
            } else {
                self.expect("last")?;
                Some(NullOrder::Last)
            }
        } else {
            None
        };
        Ok(OrderKey {
            expr,
            direction,
            nulls,
        })
    }

    /// A `FROM` item and the tables joined to it.
    fn joined_tables(&mut self) -> Result<FromItem, SqlError> {
        let first = self.table_ref()?;
        let mut joins = Vec::new();
        loop {
            let at = self.at();
            let kind = if self.eat("cross") {
                self.expect("join")?;
                let table = self.table_ref()?;
                joins.push(Join {
                    kind: JoinKind::Inner,
                    table,
                    on: None,
                });
                continue;
            } else if self.is_any(&["natural", "right", "full"]) {
                return Err(self.unsupported(Construct::Join));
            } else if self.eat("left") {
                self.eat("outer");
                self.expect("join")?;
                JoinKind::Left
            } else if self.eat("inner") {
                self.expect("join")?;
                JoinKind::Inner
            } else if self.eat("join") {
                JoinKind::Inner
            } else {
                return Ok(FromItem { first, joins });
            };
            let table = self.table_ref()?;
            let on = if self.eat("on") {
                Some(self.expr()?)
            } else if self.is_word(0, "using") {
                return Err(self.unsupported(Construct::Join));
            } else {
                None
            };
            if matches!(kind, JoinKind::Left) && on.is_none() {
                return Err(SqlError::unsupported(Construct::Join, at));
            }
            joins.push(Join { kind, table, on });
        }
    }

    /// A table: `[graph.]label [[AS] alias]` or `GRAPH_TABLE ( … ) [[AS] alias]`.
    fn table_ref(&mut self) -> Result<TableRef, SqlError> {
        let at = self.at();
        let source =
            if self.is_word(0, GRAPH_TABLE) && matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
                self.graph_table()?
            } else if self.is_symbol(Symbol::Open) {
                return self.derived_table();
            } else if self.is_any(&["lateral", "only"]) {
                return Err(self.unsupported(Construct::TableFactor));
            } else {
                let first = self.catalog_name()?;
                let (graph, label) = if self.eat_symbol(Symbol::Dot) {
                    (Some(first.folded), self.catalog_name()?)
                } else {
                    (None, first)
                };
                if self.is_symbol(Symbol::Dot) || self.is_symbol(Symbol::Open) {
                    return Err(SqlError::unsupported(Construct::TableFactor, at));
                }
                TableSource::Named { graph, label }
            };
        let alias = self.alias()?;
        if self.is_symbol(Symbol::Open) {
            return Err(SqlError::unsupported(Construct::TableFactor, at));
        }
        Ok(TableRef { at, source, alias })
    }

    /// `( SELECT … | VALUES (…), … ) [AS] alias [(column, …)]`.
    fn derived_table(&mut self) -> Result<TableRef, SqlError> {
        let at = self.at();
        self.expect_symbol(Symbol::Open, "(")?;
        let rows = if self.eat("values") {
            let rows = self.rows(Self::expr)?;
            self.expect_symbol(Symbol::Close, ")")?;
            DerivedRows::Values(rows)
        } else if self.is_word(0, "select") {
            DerivedRows::Query(Box::new(self.deeper(Self::subquery)?))
        } else {
            return Err(self.unsupported(Construct::TableFactor));
        };
        let alias = self.alias()?;
        let columns = if alias.is_some() && self.eat_symbol(Symbol::Open) {
            let columns = self.list(Self::catalog_name)?;
            self.expect_symbol(Symbol::Close, ")")?;
            columns
        } else {
            Vec::new()
        };
        Ok(TableRef {
            at,
            source: TableSource::Derived { rows, columns },
            alias,
        })
    }

    /// `(…), …`, whose entries `parse` reads.
    fn rows<T>(
        &mut self,
        parse: impl Fn(&mut Self) -> Result<T, SqlError>,
    ) -> Result<Vec<Vec<T>>, SqlError> {
        self.list(|parser| {
            parser.expect_symbol(Symbol::Open, "(")?;
            let row = parser.list(&parse)?;
            parser.expect_symbol(Symbol::Close, ")")?;
            Ok(row)
        })
    }

    /// `GRAPH_TABLE ( … )`: the GQL between the parentheses, parsed by `leaph-gql`.
    fn graph_table(&mut self) -> Result<TableSource, SqlError> {
        let at = self.at();
        let open = self.next.saturating_add(1);
        let mut depth = 0_usize;
        let mut close = None;
        for (index, token) in self.tokens.iter().enumerate().skip(open) {
            match token.kind {
                Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                Kind::Symbol(Symbol::Close) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        close = Some(index);
                        break;
                    }
                }
                Kind::End => break,
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
        }
        let start = |index: usize| self.tokens.get(index).map(|token| token.start);
        let operand = close
            .and_then(|close| {
                let from = start(open)?.checked_add(1)?;
                self.sql.get(from..start(close)?)
            })
            .ok_or(SqlError::Syntax {
                at,
                expected: "the ) that closes GRAPH_TABLE",
                found: String::from("the end"),
            })?;
        let table = leaph_gql::parser::parse_graph_table(operand)?;
        self.next = close.map_or(self.tokens.len(), |close| close.saturating_add(1));
        Ok(TableSource::Graph(Box::new(table)))
    }

    /// `INSERT INTO [graph.]label [AS alias] [(columns)] VALUES (…), … | SELECT … [RETURNING …]`.
    fn insert(&mut self) -> Result<Insert, SqlError> {
        self.expect("insert")?;
        self.expect("into")?;
        let at = self.at();
        let first = self.catalog_name()?;
        let (graph, label) = if self.eat_symbol(Symbol::Dot) {
            (Some(first.folded), self.catalog_name()?)
        } else {
            (None, first)
        };
        let alias = self.eat("as").then(|| self.name()).transpose()?;
        let table = TableRef {
            at,
            source: TableSource::Named { graph, label },
            alias,
        };
        let is_query = self.is_symbol(Symbol::Open) && self.is_word(1, "select");
        let columns = if !is_query && self.eat_symbol(Symbol::Open) {
            let columns = self.list(Self::catalog_name)?;
            self.expect_symbol(Symbol::Close, ")")?;
            columns
        } else {
            Vec::new()
        };
        let rows = if self.is_word(0, "with") {
            return Err(self.unsupported(Construct::QueryBody));
        } else if self.eat_symbol(Symbol::Open) {
            InsertRows::Query(Box::new(self.subquery()?))
        } else if self.is_word(0, "select") {
            InsertRows::Query(Box::new(self.query()?))
        } else if columns.is_empty() && self.eat("default") {
            self.expect("values")?;
            InsertRows::Values(vec![Vec::new()])
        } else {
            self.expect("values")?;
            InsertRows::Values(self.rows(|parser| {
                let is_given = !parser.eat("default");
                is_given.then(|| parser.expr()).transpose()
            })?)
        };
        #[cfg(feature = "cypher")]
        let conflict = self.is_word(0, "on").then(|| self.conflict()).transpose()?;
        Ok(Insert {
            table,
            columns,
            rows,
            #[cfg(feature = "cypher")]
            conflict,
            returning: self.returning()?,
        })
    }

    /// `UPDATE table SET column = value, … [WHERE …] [RETURNING …]`.
    fn update(&mut self) -> Result<Update, SqlError> {
        self.expect("update")?;
        let table = self.table_ref()?;
        self.expect("set")?;
        let assignments = self.list(Self::assignment)?;
        let filter = self.eat("where").then(|| self.expr()).transpose()?;
        Ok(Update {
            table,
            assignments,
            filter,
            returning: self.returning()?,
        })
    }

    /// `column = value`
    fn assignment(&mut self) -> Result<(Name, Expr), SqlError> {
        if self.is_symbol(Symbol::Open) {
            return Err(self.unsupported(Construct::Clause));
        }
        let column = self.catalog_name()?;
        if self.is_symbol(Symbol::Dot) {
            return Err(self.unsupported(Construct::Clause));
        }
        self.expect_symbol(Symbol::Eq, "=")?;
        Ok((column, self.expr()?))
    }

    /// `ON CONFLICT [(column)] DO {NOTHING | UPDATE SET column = value, … [WHERE …]}`. A
    /// constraint by its name, more than one column and a condition on them are not supported.
    #[cfg(feature = "cypher")]
    fn conflict(&mut self) -> Result<OnConflict, SqlError> {
        let at = self.at();
        self.expect("on")?;
        self.expect("conflict")?;
        let mut key = None;
        if self.eat_symbol(Symbol::Open) {
            key = Some(self.catalog_name()?);
            if !self.eat_symbol(Symbol::Close) {
                return Err(self.unsupported(Construct::Clause));
            }
        }
        if !self.eat("do") {
            return Err(self.unsupported(Construct::Clause));
        }
        let action = if self.eat("nothing") {
            ConflictAction::Nothing
        } else {
            self.expect("update")?;
            self.expect("set")?;
            ConflictAction::Update {
                assignments: self.list(Self::assignment)?,
                filter: self.eat("where").then(|| self.expr()).transpose()?,
            }
        };
        Ok(OnConflict { at, key, action })
    }

    /// `RETURNING item, …`, if it comes next.
    fn returning(&mut self) -> Result<Vec<SelectItem>, SqlError> {
        if self.eat("returning") {
            self.list(Self::select_item)
        } else {
            Ok(Vec::new())
        }
    }

    /// `DELETE FROM table [WHERE …] [RETURNING …]`.
    fn delete(&mut self) -> Result<Delete, SqlError> {
        self.expect("delete")?;
        self.expect("from")?;
        let table = self.table_ref()?;
        let filter = self.eat("where").then(|| self.expr()).transpose()?;
        Ok(Delete {
            table,
            filter,
            returning: self.returning()?,
        })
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
        balanced(parts, |left, right| binary(left, op, right))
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

    /// `… IS [NOT] NULL | TRUE | FALSE | UNKNOWN`
    fn is(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.comparison()?;
        while self.eat("is") {
            self.grow(1)?;
            let negation = if self.eat("not") {
                Negation::Negated
            } else {
                Negation::Plain
            };
            let at = left.at;
            let inner = Box::new(left);
            let kind = if self.eat("null") {
                ExprKind::IsNull(inner, negation)
            } else if self.eat("true") {
                ExprKind::IsTruth(inner, TruthValue::True, negation)
            } else if self.eat("false") {
                ExprKind::IsTruth(inner, TruthValue::False, negation)
            } else if self.eat("unknown") {
                ExprKind::IsTruth(inner, TruthValue::Unknown, negation)
            } else if self.is_word(0, "distinct") {
                return Err(self.unsupported(Construct::Expression));
            } else {
                return Err(self.error("NULL, TRUE, FALSE or UNKNOWN"));
            };
            left = Expr { kind, at };
        }
        Ok(left)
    }

    /// `… = … ` and the other comparisons, which do not chain.
    fn comparison(&mut self) -> Result<Expr, SqlError> {
        let left = self.predicate()?;
        let op = match self.kind(0) {
            Kind::Symbol(Symbol::Eq) => CmpOp::Eq,
            Kind::Symbol(Symbol::NotEq) => CmpOp::Ne,
            Kind::Symbol(Symbol::Lt) => CmpOp::Lt,
            Kind::Symbol(Symbol::LtEq) => CmpOp::Le,
            Kind::Symbol(Symbol::Gt) => CmpOp::Gt,
            Kind::Symbol(Symbol::GtEq) => CmpOp::Ge,
            Kind::Word(_)
            | Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => return Ok(left),
        };
        self.bump();
        if let Some(quantity) = self.quantity() {
            return self.quantified(left, op, quantity);
        }
        let right = self.predicate()?;
        Ok(binary(left, Operator::Compare(op), right))
    }

    /// `… [NOT] BETWEEN … AND …`, `… [NOT] IN (…)`
    fn predicate(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.concat()?;
        loop {
            let negated = self.is_word(0, "not")
                && matches!(self.kind(1), Kind::Word(word)
                    if ["between", "in", "like", "ilike", "similar"].contains(&word.as_str()));
            let negation = if negated {
                self.bump();
                Negation::Negated
            } else {
                Negation::Plain
            };
            let at = left.at;
            let kind = if self.eat("between") {
                let low = self.concat()?;
                self.expect("and")?;
                let high = self.concat()?;
                ExprKind::Between {
                    expr: Box::new(left),
                    low: Box::new(low),
                    high: Box::new(high),
                    negation,
                }
            } else if self.eat("in") {
                self.expect_symbol(Symbol::Open, "(")?;
                if self.is_word(0, "select") {
                    let query = self.query()?;
                    self.expect_symbol(Symbol::Close, ")")?;
                    ExprKind::InQuery(Box::new(left), Box::new(query), negation)
                } else {
                    if self.is_any(&["with", "values"]) {
                        return Err(self.unsupported(Construct::Subquery));
                    }
                    let list = self.list(Self::expr)?;
                    self.expect_symbol(Symbol::Close, ")")?;
                    ExprKind::InList(Box::new(left), list, negation)
                }
            } else if self.is_any(&["like", "ilike"]) {
                self.like(left, negation)?
            } else if self.is_word(0, "similar") {
                return Err(self.unsupported(Construct::Expression));
            } else {
                return Ok(left);
            };
            self.grow(1)?;
            left = Expr { kind, at };
        }
    }

    /// `… || …`, `… -> …`
    fn concat(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.additive()?;
        loop {
            let op = if let Kind::Symbol(Symbol::Json(function)) = self.kind(0) {
                Some(Operator::Json(*function))
            } else {
                self.is_symbol(Symbol::Concat).then_some(Operator::Concat)
            };
            if let Some(op) = op {
                self.bump();
                self.grow(1)?;
                let right = self.additive()?;
                left = binary(left, op, right);
            } else if matches!(self.kind(0), Kind::Other(other) if *other != ']') {
                return Err(self.unsupported(Construct::Expression));
            } else {
                return Ok(left);
            }
        }
    }

    /// `… + …`, `… - …`
    fn additive(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.multiplicative()?;
        loop {
            let op = if self.eat_symbol(Symbol::Plus) {
                BinaryOp::Add
            } else if self.eat_symbol(Symbol::Minus) {
                BinaryOp::Sub
            } else {
                return Ok(left);
            };
            self.grow(1)?;
            let right = self.multiplicative()?;
            left = binary(left, Operator::Arithmetic(op), right);
        }
    }

    /// `… * …`, `… / …`
    fn multiplicative(&mut self) -> Result<Expr, SqlError> {
        let mut left = self.unary()?;
        loop {
            let op = if self.eat_symbol(Symbol::Star) {
                BinaryOp::Mul
            } else if self.eat_symbol(Symbol::Slash) {
                BinaryOp::Div
            } else if self.eat_symbol(Symbol::Percent) {
                self.grow(1)?;
                let right = self.unary()?;
                left = binary(left, Operator::Modulo, right);
                continue;
            } else {
                return Ok(left);
            };
            self.grow(1)?;
            let right = self.unary()?;
            left = binary(left, Operator::Arithmetic(op), right);
        }
    }

    /// `-…`, `+…`
    fn unary(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        let op = if self.eat_symbol(Symbol::Minus) {
            UnaryOp::Neg
        } else if self.eat_symbol(Symbol::Plus) {
            UnaryOp::Pos
        } else {
            let mut primary = self.primary()?;
            while self.eat_symbol(Symbol::Cast) {
                self.grow(1)?;
                let target = self.postfix_type()?;
                primary = Expr {
                    kind: cast(primary, target),
                    at,
                };
            }
            return Ok(primary);
        };
        let inner = self.deeper(Self::unary)?;
        Ok(Expr {
            kind: ExprKind::Unary(op, Box::new(inner)),
            at,
        })
    }

    /// A literal, parameter, column, call or parenthesised expression.
    fn primary(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        let kind = match self.kind(0) {
            Kind::Number(_) | Kind::Text(_) | Kind::Parameter(_) => match self.bump() {
                Kind::Number(text) => ExprKind::Literal(number(&text)?),
                Kind::Text(text) => ExprKind::Literal(Value::Text(text)),
                Kind::Parameter(name) => ExprKind::Parameter(name),
                Kind::Word(_) | Kind::Quoted(_) | Kind::Symbol(_) | Kind::Other(_) | Kind::End => {
                    return Err(self.error("an expression"));
                }
            },
            Kind::Symbol(Symbol::Open) => {
                if matches!(self.kind(1), Kind::Word(word)
                    if ["select", "with", "values"].contains(&word.as_str()))
                {
                    self.bump();
                    ExprKind::Subquery(Box::new(self.subquery()?))
                } else {
                    self.bump();
                    let inner = self.expr()?;
                    if self.is_symbol(Symbol::Comma) {
                        return Err(SqlError::unsupported(Construct::Expression, at));
                    }
                    self.expect_symbol(Symbol::Close, ")")?;
                    ExprKind::Paren(Box::new(inner))
                }
            }
            Kind::Word(word) => match word.as_str() {
                "null" => {
                    self.bump();
                    ExprKind::Literal(Value::Null)
                }
                "true" | "false" => {
                    let truth = word == "true";
                    self.bump();
                    ExprKind::Literal(Value::Bool(truth))
                }
                "exists" if matches!(self.kind(1), Kind::Symbol(Symbol::Open)) => {
                    self.bump();
                    self.bump();
                    ExprKind::Exists(Box::new(self.subquery()?))
                }
                "case" => {
                    self.bump();
                    self.case()?
                }
                "cast" if matches!(self.kind(1), Kind::Symbol(Symbol::Open)) => {
                    self.bump();
                    self.bump();
                    let inner = self.expr()?;
                    self.expect("as")?;
                    let target = self.cast_type()?;
                    self.expect_symbol(Symbol::Close, ")")?;
                    cast(inner, target)
                }
                "array" if matches!(self.kind(1), Kind::Other('[')) => {
                    self.bump();
                    self.array()?
                }
                "array" | "row" => {
                    return Err(self.unsupported(Construct::Expression));
                }
                word if TYPED.contains(&word) && self.is_typed_text() => {
                    let target = self.postfix_type()?;
                    let at = self.at();
                    let Kind::Text(text) = self.bump() else {
                        return Err(self.error("a text"));
                    };
                    let kind = ExprKind::Literal(Value::Text(text));
                    cast(Expr { kind, at }, target)
                }
                _ => return self.named(at),
            },
            Kind::Quoted(_) => return self.named(at),
            Kind::Symbol(_) | Kind::Other(']') | Kind::End => {
                return Err(self.error("an expression"));
            }
            Kind::Other(_) => return Err(self.unsupported(Construct::Expression)),
        };
        Ok(Expr { kind, at })
    }

    /// `[…]` after `ARRAY`: its entries, which may be such arrays without that word.
    fn array(&mut self) -> Result<ExprKind, SqlError> {
        self.bump();
        let mut entries = Vec::new();
        if !matches!(self.kind(0), Kind::Other(']')) {
            entries = self.list(Self::entry)?;
        }
        if !matches!(self.kind(0), Kind::Other(']')) {
            return Err(self.error("]"));
        }
        self.bump();
        Ok(ExprKind::Array(entries))
    }

    /// An entry of an array.
    fn entry(&mut self) -> Result<Expr, SqlError> {
        let at = self.at();
        if matches!(self.kind(0), Kind::Other('[')) {
            let kind = self.deeper(Self::array)?;
            return Ok(Expr { kind, at });
        }
        self.expr()
    }

    /// Whether a text comes after the name of a type, which is next, and after `with[out] time
    /// zone` if that is a part of it.
    fn is_typed_text(&self) -> bool {
        let is_zoned = matches!(self.kind(0), Kind::Word(word) if word.starts_with("time"))
            && (self.is_word(1, "with") || self.is_word(1, "without"))
            && self.is_word(2, "time")
            && self.is_word(3, "zone");
        matches!(self.kind(if is_zoned { 4 } else { 1 }), Kind::Text(_))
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

    /// `ANY | SOME | ALL ( array | SELECT … )` after `left op`.
    fn quantified(&mut self, left: Expr, op: CmpOp, quantity: Quantity) -> Result<Expr, SqlError> {
        let at = self.at();
        self.bump();
        self.bump();
        let place = left.at;
        let left = Box::new(left);
        let kind = if self.is_any(&["select", "with", "values"]) {
            // The others are not an `IN`.
            let negation = match (quantity, op) {
                (Quantity::Any, CmpOp::Eq) => Negation::Plain,
                (Quantity::All, CmpOp::Ne) => Negation::Negated,
                _ => return Err(SqlError::unsupported(Construct::Subquery, at)),
            };
            ExprKind::InQuery(left, Box::new(self.subquery()?), negation)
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
            op,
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

    /// `[NOT] LIKE | ILIKE pattern [ESCAPE escape]` after `left`.
    #[cfg(feature = "cypher")]
    fn like(&mut self, left: Expr, negation: Negation) -> Result<ExprKind, SqlError> {
        use super::ast::LetterCase;
        let case = if self.eat("ilike") {
            LetterCase::Insensitive
        } else {
            self.bump();
            LetterCase::Sensitive
        };
        let pattern = self.concat()?;
        let escape = self.eat("escape").then(|| self.concat()).transpose()?;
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
        while self.eat("when") {
            let condition = self.expr()?;
            self.expect("then")?;
            whens.push((condition, self.expr()?));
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
    fn cast_type(&mut self) -> Result<ValueType, SqlError> {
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
        self.value_type(first)
    }

    /// The type after `::`: a name, its `( … )` if any, and the words some type names take
    /// (`double precision`, `timestamp with time zone`).
    fn postfix_type(&mut self) -> Result<ValueType, SqlError> {
        let first = self.next;
        self.name()?;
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
        while self.is_any(&["precision", "varying", "with", "without", "time", "zone"]) {
            self.bump();
        }
        let mut dimensions = 0..Self::MAX_DEPTH;
        while matches!(self.kind(0), Kind::Other('[')) {
            if dimensions.next().is_none() {
                return Err(SqlError::TooDeep { at: self.at() });
            }
            self.bump();
            if matches!(self.kind(0), Kind::Number(_)) {
                self.bump();
            }
            if !matches!(self.bump(), Kind::Other(']')) {
                return Err(self.error("]"));
            }
        }
        self.value_type(first)
    }

    /// The value type written in the tokens from index `first` up to the next token.
    fn value_type(&self, first: usize) -> Result<ValueType, SqlError> {
        let at = self
            .tokens
            .get(first)
            .map_or(Location::START, |token| token.at);
        let start = |index: usize| self.tokens.get(index).map(|token| token.start);
        let text = start(first)
            .zip(start(self.next))
            .and_then(|(from, to)| self.sql.get(from..to))
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or(SqlError::Syntax {
                at,
                expected: "a type",
                found: describe(self.kind(0)),
            })?;
        value_type(text).map_err(|source| SqlError::Type { at, source })
    }

    /// A column `[table.]column` or a call `name(…)`, beginning at `at`.
    fn named(&mut self, at: Location) -> Result<Expr, SqlError> {
        let is_quoted = matches!(self.kind(0), Kind::Quoted(_));
        let first = self.catalog_name()?;
        if self.is_symbol(Symbol::Open) {
            return self.call(first.folded, at);
        }
        let is_called = !is_quoted && CALLED.contains(&first.folded.as_str());
        if is_called && !self.is_symbol(Symbol::Dot) {
            let function = Function {
                name: first.folded,
                duplicates: Duplicates::All,
                args: Vec::new(),
                filter: None,
            };
            let kind = ExprKind::Function(function);
            return Ok(Expr { kind, at });
        }
        let kind = if self.eat_symbol(Symbol::Dot) {
            let column = self.catalog_name()?;
            if self.is_symbol(Symbol::Open) {
                // Where PostgreSQL has the functions of its own.
                return if first.folded == "pg_catalog" {
                    self.call(column.folded, at)
                } else {
                    Err(SqlError::unsupported(Construct::Function, at))
                };
            }
            if self.is_symbol(Symbol::Dot) {
                return Err(SqlError::unsupported(Construct::Expression, at));
            }
            ExprKind::Column {
                table: Some(first.folded),
                column,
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
        self.expect_symbol(Symbol::Open, "(")?;
        let duplicates = if self.eat("distinct") {
            Duplicates::Distinct
        } else {
            self.eat("all");
            Duplicates::All
        };
        let mut args = Vec::new();
        if !self.eat_symbol(Symbol::Close) {
            loop {
                if self.eat_symbol(Symbol::Star) {
                    args.push(Argument::Star);
                } else {
                    args.push(Argument::Value(self.expr()?));
                }
                if self.eat_symbol(Symbol::Comma) {
                    continue;
                }
                if self.is_word(0, "order") {
                    return Err(SqlError::unsupported(Construct::Function, at));
                }
                self.expect_symbol(Symbol::Close, ")")?;
                break;
            }
        }
        if self.is_word(0, "within") {
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        let filter = if self.eat("filter") {
            self.expect_symbol(Symbol::Open, "(")?;
            self.expect("where")?;
            let filter = self.expr()?;
            self.expect_symbol(Symbol::Close, ")")?;
            Some(Box::new(filter))
        } else {
            None
        };
        if self.is_word(0, "over") {
            return Err(SqlError::unsupported(Construct::Window, at));
        }
        Ok(Expr {
            kind: ExprKind::Function(Function {
                name,
                duplicates,
                args,
                filter,
            }),
            at,
        })
    }
}

/// `left op right`, beginning where `left` does.
fn binary(left: Expr, op: Operator, right: Expr) -> Expr {
    let at = left.at;
    Expr {
        kind: ExprKind::Binary(Box::new(left), op, Box::new(right)),
        at,
    }
}

/// The type that PostgreSQL calls `text`: `…[]` is a list, whose size, if one is given, PostgreSQL
/// does not hold to either.
fn value_type(text: &str) -> Result<ValueType, GqlError> {
    if let Some((element, _size)) = text
        .strip_suffix(']')
        .and_then(|text| text.rsplit_once('['))
        .filter(|(_, size)| size.trim().chars().all(|digit| digit.is_ascii_digit()))
    {
        return Ok(ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(value_type(element.trim_end())?),
            max_length: None,
        });
    }
    // GQL has no spelling for one of months and seconds both.
    if text.eq_ignore_ascii_case("interval") {
        return Ok(ValueType::Duration);
    }
    leaph_gql::parser::parse_value_type(gql_type(text))
}

/// What begins the statements of PostgreSQL that are not read as one of a graph.
const STATEMENTS: &[&str] = &[
    "abort",
    "analyze",
    "begin",
    "call",
    "checkpoint",
    "close",
    "cluster",
    "comment",
    "commit",
    "copy",
    "deallocate",
    "declare",
    "discard",
    "do",
    "end",
    "execute",
    "explain",
    "fetch",
    "grant",
    "import",
    "listen",
    "load",
    "lock",
    "merge",
    "move",
    "notify",
    "prepare",
    "reassign",
    "refresh",
    "reindex",
    "release",
    "reset",
    "revoke",
    "rollback",
    "savepoint",
    "security",
    "set",
    "show",
    "start",
    "truncate",
    "unlisten",
    "vacuum",
];

/// Names of types that a text may come after, which is then of the type.
const TYPED: &[&str] = &[
    "bigint",
    "bool",
    "boolean",
    "bytea",
    "date",
    "float4",
    "float8",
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
    "uuid",
];

/// `inner` as a `target`. PostgreSQL has words of its own for some types, which GQL does not read:
/// a literal is taken for what it says at once.
fn cast(inner: Expr, target: ValueType) -> ExprKind {
    if let ExprKind::Literal(literal) = &inner.kind
        && let Value::Text(spelt) = literal
        && let Some(said) = literal::read(spelt, &target)
    {
        let is_whole = matches!(said, Value::Duration(..));
        let kind = ExprKind::Literal(said);
        if is_whole {
            return kind;
        }
        let at = inner.at;
        return ExprKind::Cast(Box::new(Expr { kind, at }), target);
    }
    ExprKind::Cast(Box::new(inner), target)
}

/// The GQL spelling of the PostgreSQL type `text`, where the two differ: PostgreSQL's `int8`
/// is 64 bits where GQL's is 8, and `int` and `float` have PostgreSQL's widths.
fn gql_type(text: &str) -> &str {
    let words: Vec<String> = text
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    match words.join(" ").as_str() {
        "int2" | "smallint" => "INT16",
        "int" | "int4" | "integer" => "INT32",
        "int8" | "bigint" => "INT64",
        "float4" | "real" => "FLOAT32",
        "float" | "float8" | "double precision" => "FLOAT64",
        "text" => "STRING",
        "bytea" => "BYTES",
        "jsonb" => "JSON",
        "timestamptz" => "TIMESTAMP WITH TIME ZONE",
        "timetz" => "TIME WITH TIME ZONE",
        _ => text,
    }
}

/// A number literal as a GQL value.
///
/// One with a fraction or an exponent is a decimal, as in PostgreSQL, or a `Float64` where it has
/// more digits than a decimal.
fn number(text: &str) -> Result<Value, SqlError> {
    let refused = || SqlError::Number(text.to_owned());
    if let Ok(integer) = text.parse::<i64>() {
        return Ok(Value::Int64(integer));
    }
    if !text.contains(['.', 'e', 'E']) {
        return Err(refused());
    }
    if let Ok(decimal) = text.parse::<Decimal>() {
        return Ok(Value::Decimal(decimal));
    }
    text.parse().map(Value::Float64).map_err(|_| refused())
}

/// How an error shows the token `kind`.
fn describe(kind: &Kind) -> String {
    match kind {
        Kind::Word(word) => word.clone(),
        Kind::Quoted(name) => format!("\"{name}\""),
        Kind::Text(text) => format!("'{text}'"),
        Kind::Number(text) => text.clone(),
        Kind::Parameter(name) => format!("${name}"),
        Kind::Symbol(symbol) => String::from(match symbol {
            Symbol::Open => "(",
            Symbol::Close => ")",
            Symbol::Comma => ",",
            Symbol::Dot => ".",
            Symbol::Semicolon => ";",
            Symbol::Star => "*",
            Symbol::Plus => "+",
            Symbol::Minus => "-",
            Symbol::Slash => "/",
            Symbol::Percent => "%",
            Symbol::Eq => "=",
            Symbol::NotEq => "<>",
            Symbol::Lt => "<",
            Symbol::LtEq => "<=",
            Symbol::Gt => ">",
            Symbol::GtEq => ">=",
            Symbol::Concat => "||",
            Symbol::Cast => "::",
            Symbol::Json(function) => lexer::operator(*function),
        }),
        Kind::Other(c) => c.to_string(),
        Kind::End => String::from("the end"),
    }
}
