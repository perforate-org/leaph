//! Functions that are queries: how they are declared, and the queries that calls of them stand
//! for.

use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::ValueType;

use super::query::{every_row_of, selected};
use super::spoken::is_by_name;
use super::steps::Gives;
use super::{Kind, Mentions, Parser, Symbol, Token};
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Misroutine, Mistrigger, Sought, SqlError};
use crate::routine::{Language, NUMBERED, OnNull, Param, Returns, Routine, Row, Rows};
use crate::schema::{self, DropFunction, OnView, Signature, Volatility};
use crate::syntax::ast::{
    Called, CreateFunction, DerivedRows, Expr, ExprKind, FormulaDef, Function, Giving, Limit, Name,
    Ordinality, Over, Program, Qualifier, Query, Reach, SelectItem, Spelling, TableRef,
    TableSource, Ties, Type, Way, Window, WindowSpec,
};
use crate::views::{Knowledge, Naming, Placed};

/// What begins the words that say more of a value than its type.
const AFTER_TYPE: &[&str] = &["default"];

/// What is returned that is no row that the function says itself.
const NO_ROW: &[&str] = &["record"];

/// What the function is given whose query is read.
pub(super) struct Takes {
    /// How many values.
    count: usize,
    when: When,
}

/// When a function does what it does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    /// Whenever it is read.
    Read,
    /// Where it is called, which something says that has a name.
    Called,
}

/// What a function takes, by the names that it has for that.
fn by_names(params: &[Param]) -> Vec<(String, ValueType)> {
    let named = params.iter().filter_map(|param| {
        let name = param.name()?.to_owned();
        Some((name, param.value_type().clone()))
    });
    named.collect()
}

/// What a name is of.
pub(super) enum TypeOr {
    /// A type.
    Value(ValueType),
    /// A table, as the host calls it.
    Table(String),
}

/// What `CREATE FUNCTION` says of a function beside what it takes and gives.
#[derive(Default)]
struct Options {
    language: Option<(String, Location)>,
    volatility: Option<Volatility>,
    on_null: Option<OnNull>,
    body: Option<Does>,
}

/// How it is said what a function does.
enum Does {
    /// In the statement.
    Here(Body),
    /// In this text, which is yet to be read.
    Text(Token),
}

/// What a function does.
struct Body {
    query: Box<Query>,
    /// What says so, as the host keeps it.
    kept: String,
    /// It as the statement writes it.
    written: String,
}

/// Notes `value` as what is said in the place of `option`, which is to be said once.
fn said<T>(option: &mut Option<T>, value: T, at: Location) -> Result<(), SqlError> {
    if option.replace(value).is_some() {
        let why = Misroutine::Twice;
        return Err(SqlError::Routine { at, why });
    }
    Ok(())
}

/// Whether `query` says itself how many rows it gives in a way that there is less of: it says
/// nothing, or a number.
pub(super) fn is_lessened(query: &Query) -> bool {
    query.limit.as_ref().is_none_or(|limit| {
        limit.ties == Ties::Left && matches!(limit.count.kind, ExprKind::Literal(Value::Int64(0..)))
    })
}

/// `query`, of whose rows only the first is asked for.
pub(super) fn first_of(query: Box<Query>) -> Box<Query> {
    at_most(1, query)
}

/// `query`, of whose rows only so `many` are asked for.
pub(super) fn at_most(many: i64, mut query: Box<Query>) -> Box<Query> {
    let asks_less = query.limit.as_ref().is_some_and(
        |limit| matches!(limit.count.kind, ExprKind::Literal(Value::Int64(own)) if own < many),
    );
    if asks_less || query.values().is_some() {
        return query;
    }
    query.limit = Some(Limit {
        count: Expr {
            kind: ExprKind::Literal(Value::Int64(many)),
            at: query.at,
        },
        ties: Ties::Left,
    });
    query
}

/// `query`, which gives what `returns` says.
fn returning(query: Box<Query>, returns: &Returns) -> Result<Box<Query>, SqlError> {
    let is_told = query.items.iter().all(|item| item.expr().is_some());
    let query = match returns.value_type().filter(|_| is_told) {
        Some(value_type) => valued(query, value_type)?,
        // What each column is made is told where it is known what they are.
        None => query,
    };
    Ok(match returns.rows() {
        Rows::First => first_of(query),
        Rows::All => query,
    })
}

/// `query`, whose only value is made one of the type `returns`.
fn valued(mut query: Box<Query>, returns: &ValueType) -> Result<Box<Query>, SqlError> {
    let refused = SqlError::unsupported(Construct::Function, query.at);
    let Some(SelectItem::Expr { expr, .. }) = query.items.pop() else {
        return Err(refused);
    };
    let at = expr.at;
    let kind = ExprKind::Cast(Box::new(expr), Type::Value(returns.clone()));
    query.items.push(SelectItem::Expr {
        expr: Expr { kind, at },
        alias: None,
    });
    Ok(query)
}

/// What gives each of the values that `routine` takes, where a call gives so many and calls them
/// these `names`: nothing if it cannot be called so.
fn given(routine: &Routine, names: &[Option<String>]) -> Option<Vec<Option<usize>>> {
    let params = routine.params();
    let mut given = vec![None; params.len()];
    for (argument, name) in names.iter().enumerate() {
        let place = match name {
            Some(name) => params.iter().position(|param| param.name() == Some(name))?,
            None => argument,
        };
        let place = given.get_mut(place).filter(|place| place.is_none())?;
        *place = Some(argument);
    }
    let mut all = given.iter().zip(params);
    all.all(|(given, param)| given.is_some() || param.default().is_some())
        .then_some(given)
}

impl Parser<'_> {
    /// Whether `[OR REPLACE] FUNCTION` comes next, after `CREATE`.
    pub(super) fn at_function(&self) -> bool {
        let is_replaced = self.is_word(0, "or") && self.is_word(1, "replace");
        self.is_word(if is_replaced { 2 } else { 0 }, "function")
    }

    /// `[OR REPLACE] FUNCTION name ( … ) RETURNS type …`, after `CREATE`.
    pub(super) fn create_function(&mut self) -> Result<CreateFunction, SqlError> {
        let there = if self.eat("or") {
            self.expect("replace")?;
            OnView::Replace
        } else {
            OnView::Refuse
        };
        self.expect("function")?;
        let at = self.at();
        let name = self.new_name()?.folded;
        let (params, defaults) = self.params()?;
        self.expect("returns")?;
        let returns = self.returns()?;
        self.takes = Some(Takes {
            count: params.len(),
            when: When::Read,
        });
        let options = self.function_options()?;
        let refused = |why| SqlError::Routine { at, why };
        match &options.language {
            Some((language, _)) if matches!(language.as_str(), "sql" | "plpgsql") => {}
            Some((language, _)) => return Err(refused(Misroutine::Language(language.clone()))),
            None if !matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) => {
                return Err(self.trailing());
            }
            None if matches!(options.body, Some(Does::Here(_))) => {}
            None => return Err(refused(Misroutine::NoLanguage)),
        }
        let is_in_steps = matches!(&options.language, Some((said, _)) if said == "plpgsql");
        let language = if is_in_steps {
            Language::Plpgsql
        } else {
            Language::Sql
        };
        if *returns.row() == Row::Trigger {
            let refused = |why| Err(SqlError::Trigger { at, why });
            if language == Language::Sql {
                return refused(Mistrigger::Query);
            }
            if !params.is_empty() {
                return refused(Mistrigger::Takes);
            }
        }
        if *returns.row() == Row::Void && language == Language::Sql {
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        let body = match options.body.ok_or_else(|| refused(Misroutine::NoBody))? {
            Does::Here(_) if is_in_steps => return Err(refused(Misroutine::Inline)),
            Does::Here(body) => body,
            Does::Text(token) => self.body_of(&token, |parser| match language {
                Language::Sql => parser.only_query(),
                Language::Plpgsql => parser.only_program(Placed::name(&name), (&params, &returns)),
            })?,
        };
        if returns.rows() == Rows::First && !is_lessened(&body.query) {
            return Err(SqlError::unsupported(Construct::Function, body.query.at));
        }
        let on_null = options.on_null.unwrap_or_default();
        Ok(CreateFunction {
            declared: schema::CreateFunction {
                routine: Routine::new(name, params, returns, on_null, body.kept)
                    .written_in(language),
                volatility: options.volatility.unwrap_or_default(),
                written: body.written,
                there,
            },
            defaults,
            query: body.query,
            at,
        })
    }

    /// `[IF EXISTS] name [( … )], … [CASCADE | RESTRICT]`, after `DROP FUNCTION`.
    pub(super) fn drop_function(&mut self) -> Result<DropFunction, SqlError> {
        let missing = self.if_exists();
        let functions = self.list(Self::signature)?;
        Ok(DropFunction {
            functions,
            missing,
            dependents: self.dependents(),
        })
    }

    /// `name [( … )]`, a function that there is.
    pub(super) fn signature(&mut self) -> Result<Signature, SqlError> {
        let name = self.host_name(Naming::Called)?.folded;
        let takes = if self.is_symbol(Symbol::Open) {
            let (params, _) = self.params()?;
            let types = params.iter().map(|param| param.value_type().clone());
            Some(types.collect())
        } else {
            None
        };
        Ok(Signature { name, takes })
    }

    /// `( [IN] [name] type [{DEFAULT | =} value], … )`: what a function takes, and what each is by
    /// default.
    fn params(&mut self) -> Result<(Vec<Param>, Vec<Option<Expr>>), SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let mut params: Vec<Param> = Vec::new();
        let mut defaults: Vec<Option<Expr>> = Vec::new();
        if self.eat_symbol(Symbol::Close) {
            return Ok((params, defaults));
        }
        loop {
            let at = self.at();
            if self.is_any(&["out", "inout", "variadic"]) {
                return Err(self.unsupported(Construct::Function));
            }
            let _said = self.eat("in");
            let name = if self.is_type_alone() {
                None
            } else {
                Some(self.catalog_name()?.folded)
            };
            if let Some(name) = &name
                && params.iter().any(|param| param.name() == Some(name))
            {
                let why = Misroutine::Named(name.clone());
                return Err(SqlError::Routine { at, why });
            }
            let param = Param::new(name, self.type_of_value()?);
            if self.eat("default") || self.eat_symbol(Symbol::Eq) {
                let FormulaDef { value, written } = self.written(Self::expr)?;
                params.push(param.or(written));
                defaults.push(Some(value));
            } else if defaults.last().is_some_and(Option::is_some) {
                let why = Misroutine::Needed;
                return Err(SqlError::Routine { at, why });
            } else {
                params.push(param);
                defaults.push(None);
            }
            if !self.eat_symbol(Symbol::Comma) {
                break;
            }
        }
        self.expect_symbol(Symbol::Close, ")")?;
        Ok((params, defaults))
    }

    /// `type`, `SETOF type` or `TABLE ( name type, … )`: what a function gives.
    fn returns(&mut self) -> Result<Returns, SqlError> {
        if self.is_word(0, "table") && matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            self.bump();
            self.bump();
            let mut columns: Vec<(String, ValueType)> = Vec::new();
            loop {
                let at = self.at();
                let name = self.catalog_name()?.folded;
                if columns.iter().any(|(column, _)| *column == name) {
                    let why = Misroutine::Named(name);
                    return Err(SqlError::Routine { at, why });
                }
                columns.push((name, self.type_of_value()?));
                if !self.eat_symbol(Symbol::Comma) {
                    break;
                }
            }
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(Returns::new(Row::Columns(columns), Rows::All));
        }
        let rows = if self.eat("setof") {
            Rows::All
        } else {
            Rows::First
        };
        if self.is_any(NO_ROW) || rows == Rows::All && self.is_any(&["trigger", "void"]) {
            return Err(self.unsupported(Construct::Function));
        }
        if self.eat("trigger") {
            return Ok(Returns::new(Row::Trigger, rows));
        }
        if self.eat("void") {
            return Ok(Returns::new(Row::Void, rows));
        }
        let row = match self.type_or_table()? {
            TypeOr::Value(value_type) => Row::Value(value_type),
            TypeOr::Table(table) => {
                let _new = self.mentions.tables.insert(table.clone());
                Row::Table(table)
            }
        };
        Ok(Returns::new(row, rows))
    }

    /// The type of a value, or a table that the host has if there is no such type.
    pub(super) fn type_or_table(&mut self) -> Result<TypeOr, SqlError> {
        let first = self.next;
        // A token is taken by whoever reads it, and this may be read as a table.
        let name: Vec<_> = self.tokens.iter().skip(first).take(3).cloned().collect();
        match self.type_of_value() {
            Ok(value_type) => Ok(TypeOr::Value(value_type)),
            Err(why @ SqlError::NoType { .. }) => {
                let after = std::mem::replace(&mut self.next, first);
                for (token, own) in self.tokens.iter_mut().skip(first).zip(name) {
                    *token = own;
                }
                match self.table_there() {
                    Ok(table) if self.next == after => Ok(TypeOr::Table(table)),
                    Ok(_) | Err(_) => Err(why),
                }
            }
            Err(why) => Err(why),
        }
    }

    /// `[schema.]table`, as the host calls it, whose rows are of a type of its name.
    fn table_there(&mut self) -> Result<String, SqlError> {
        let named = self.graph_and_label()?;
        self.table_called(named)
    }

    /// The same of the table `named`.
    fn table_called(&mut self, named: (Option<String>, Name)) -> Result<String, SqlError> {
        let label = self.placed_table(named)?.label.folded;
        let _new = self.mentions.types.insert(label.clone());
        Ok(label)
    }

    /// The columns of `table`, if the host has one that it calls that: none where it says nothing.
    fn columns_of(&self, table: &str) -> Option<Vec<(String, ValueType)>> {
        let columns = self.views.columns(table);
        columns.or_else(|| (self.views.knowledge() == Knowledge::Nothing).then(Vec::new))
    }

    /// How many tokens the name takes that comes next, whose parts a `.` comes between, if `%` and
    /// the `word` come after it.
    pub(super) fn is_copied(&self, word: &str) -> Option<usize> {
        let mut after = 1_usize;
        while matches!(self.kind(after), Kind::Symbol(Symbol::Dot)) {
            after = after.saturating_add(2);
        }
        let is_it = matches!(self.kind(after), Kind::Symbol(Symbol::Percent))
            && self.is_word(after.saturating_add(1), word);
        is_it.then_some(after)
    }

    /// Moves past `%` and the word after it.
    pub(super) fn copied(&mut self) {
        self.bump();
        self.bump();
    }

    /// The columns of `[schema.]table`, which the host has.
    pub(super) fn columns_there(&mut self) -> Result<Vec<(String, ValueType)>, SqlError> {
        let first = self.next;
        let table = self.table_there()?;
        let columns = self.columns_of(&table);
        columns.ok_or_else(|| SqlError::UnknownTable(self.kept_since(first)))
    }

    /// The type of `[schema.]table.column`, before `%TYPE`.
    fn type_of_column(&mut self, parts: usize) -> Result<ValueType, SqlError> {
        let at = self.at();
        let named = if parts > 3 {
            let schema = self.catalog_name()?.folded;
            self.expect_symbol(Symbol::Dot, ".")?;
            (Some(schema), self.catalog_name()?)
        } else {
            (None, self.catalog_name()?)
        };
        self.expect_symbol(Symbol::Dot, ".")?;
        let (schema, said) = (named.0.clone(), named.1.folded.clone());
        let column = self.name()?;
        let label = self.table_called(named)?;
        let Some(columns) = self.columns_of(&label) else {
            let said = schema.into_iter().chain([said]).collect::<Vec<_>>();
            return Err(SqlError::UnknownTable(said.join(".")));
        };
        let mut columns = columns.into_iter();
        let found = columns.find(|(own, _)| own.eq_ignore_ascii_case(&column));
        let value_type = match found {
            Some((_, value_type)) => value_type,
            None if self.views.knowledge() == Knowledge::Nothing => ColumnType::Text.value_type(),
            None => {
                return Err(SqlError::UnknownColumn {
                    table: Some(said),
                    column,
                    sought: Sought::Within,
                    at: Some(at),
                });
            }
        };
        self.copied();
        Ok(value_type)
    }

    /// The rows of the function that is called `name`, as a table, of the `schema` if that is said, whose `(`
    /// comes next, if the host has one of that name. The call begins at `at`, with the token of
    /// index `begun`.
    pub(super) fn routine_table(
        &mut self,
        named: (Option<&str>, &Name),
        begun: (Location, usize),
    ) -> Result<Option<TableRef>, SqlError> {
        let Some(call) = self.routine(named, begun)? else {
            return Ok(None);
        };
        let ExprKind::Routine(called) = call.kind else {
            return Ok(None);
        };
        let numbers = self.ordinality();
        let rows = DerivedRows::Routine(called);
        let mut table = self.derived_table(begun.0, rows, Reach::Lateral)?;
        table.alias = table.alias.or_else(|| Some(named.1.folded.clone()));
        Ok(Some(match numbers {
            Ordinality::Numbered => numbered(table),
            Ordinality::Plain => table,
        }))
    }

    /// Whether a type comes next and not the name of a value before its type.
    fn is_type_alone(&self) -> bool {
        match self.kind(1) {
            Kind::Symbol(_) | Kind::End => true,
            Kind::Word(word) if AFTER_TYPE.contains(&word.as_str()) => true,
            Kind::Word(next) => {
                let words: &[(&str, &[&str])] = &[
                    ("double", &["precision"]),
                    ("character", &["varying"]),
                    ("char", &["varying"]),
                    ("national", &["character", "char"]),
                    ("bit", &["varying"]),
                    ("time", &["with", "without"]),
                    ("timestamp", &["with", "without"]),
                ];
                let mut words = words.iter();
                words.any(|(first, rest)| self.is_word(0, first) && rest.contains(&next.as_str()))
            }
            Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Other(_) => false,
        }
    }

    /// The type of a value that a function takes or gives.
    pub(super) fn type_of_value(&mut self) -> Result<ValueType, SqlError> {
        if let Some(parts) = self.is_copied("type").filter(|parts| *parts > 1) {
            return self.type_of_column(parts);
        }
        let refused = self.unsupported(Construct::Type);
        match self.postfix_type()? {
            Type::Value(value_type) => Ok(value_type),
            Type::Domain(_) | Type::Object(_) | Type::Objects(_) => Err(refused),
        }
    }

    /// What is said of a function after what it returns, in any order.
    fn function_options(&mut self) -> Result<Options, SqlError> {
        let mut options = Options::default();
        loop {
            let at = self.at();
            if self.eat("language") {
                let (Kind::Word(name) | Kind::Quoted(name) | Kind::Text(name)) = self.bump() else {
                    return Err(SqlError::Syntax {
                        at,
                        expected: "a language",
                        found: self.next_text(),
                    });
                };
                said(&mut options.language, (name, at), at)?;
            } else if self.eat("immutable") {
                said(&mut options.volatility, Volatility::Immutable, at)?;
            } else if self.eat("stable") {
                said(&mut options.volatility, Volatility::Stable, at)?;
            } else if self.eat("volatile") {
                said(&mut options.volatility, Volatility::Volatile, at)?;
            } else if self.eat("strict") {
                said(&mut options.on_null, OnNull::Null, at)?;
            } else if self.eat("returns") {
                self.expect("null")?;
                self.on_null_input()?;
                said(&mut options.on_null, OnNull::Null, at)?;
            } else if self.eat("called") {
                self.on_null_input()?;
                said(&mut options.on_null, OnNull::Called, at)?;
            } else if self.eat("parallel") {
                // It is for whoever runs it to see what can be done at once.
                if !self.eat("safe") && !self.eat("restricted") && !self.eat("unsafe") {
                    return Err(self.error("SAFE, RESTRICTED or UNSAFE"));
                }
            } else if self.eat("cost") {
                if !matches!(self.bump(), Kind::Number(_)) {
                    return Err(SqlError::Syntax {
                        at,
                        expected: "a number",
                        found: self.next_text(),
                    });
                }
            } else if self.is_word(0, "security") && self.is_word(1, "invoker")
                || self.is_word(0, "not") && self.is_word(1, "leakproof")
            {
                self.bump();
                self.bump();
            } else if self.is_any(&[
                "security",
                "external",
                "leakproof",
                "set",
                "rows",
                "support",
                "transform",
                "window",
            ]) {
                return Err(self.unsupported(Construct::Function));
            } else if self.is_any(&["as", "return", "begin"]) {
                let body = self.function_body()?;
                said(&mut options.body, body, at)?;
            } else {
                return Ok(options);
            }
        }
    }

    /// `ON NULL INPUT`
    fn on_null_input(&mut self) -> Result<(), SqlError> {
        self.expect("on")?;
        self.expect("null")?;
        self.expect("input")
    }

    /// `AS 'query'`, `RETURN value` or `BEGIN ATOMIC query; END`.
    fn function_body(&mut self) -> Result<Does, SqlError> {
        let begun = self.next;
        if self.eat("return") {
            let first = self.next;
            let at = self.at();
            let expr = self.expr()?;
            let kept = format!("SELECT {}", self.kept_since(first));
            let written = self.written_since(begun).unwrap_or_default().to_owned();
            let item = SelectItem::Expr { expr, alias: None };
            return Ok(Does::Here(Body {
                query: selected(vec![item], Vec::new(), at),
                kept,
                written,
            }));
        }
        if self.eat("begin") {
            self.expect("atomic")?;
            let (query, kept) = self.only_query()?;
            self.expect("end")?;
            let written = self.written_since(begun).unwrap_or_default().to_owned();
            return Ok(Does::Here(Body {
                query,
                kept,
                written,
            }));
        }
        self.expect("as")?;
        let token = self.tokens.get(self.next).cloned();
        let token = token.filter(|token| matches!(token.kind, Kind::Text(_)));
        let token = token.ok_or_else(|| self.error("the text of a function"))?;
        let refused = self.unsupported(Construct::Function);
        self.bump();
        if self.is_symbol(Symbol::Comma) {
            return Err(refused);
        }
        Ok(Does::Text(token))
    }

    /// What the function does that says so in the text that `token` is, which `read` reads.
    fn body_of(
        &mut self,
        token: &Token,
        read: impl FnOnce(&mut Parser<'_>) -> Result<(Box<Query>, String), SqlError>,
    ) -> Result<Body, SqlError> {
        let Kind::Text(text) = &token.kind else {
            return Err(self.error("the text of a function"));
        };
        let literal = self.sql.get(token.start..token.end).unwrap_or_default();
        let before = literal.find(text).unwrap_or_default();
        let before = literal.get(..before).unwrap_or_default();
        let start = before.chars().fold(token.at, Location::after);
        let count = self.takes.as_ref().map_or(0, |takes| takes.count);
        let (query, kept, mut mentions) = self.deeper(|outside| {
            let mut parser = Parser::new(text, outside.views)?;
            for token in &mut parser.tokens {
                token.at = token.at.within(start);
            }
            parser.depth = outside.depth;
            parser.takes = Some(Takes {
                count,
                when: When::Read,
            });
            parser.writers = std::mem::take(&mut outside.writers);
            let (query, kept) = read(&mut parser)?;
            if !matches!(parser.kind(0), Kind::End) {
                return Err(parser.trailing());
            }
            let is_of_session = !parser.setters.is_empty()
                || !parser.locks.is_empty()
                || !parser.recalls.is_empty();
            if is_of_session {
                return Err(SqlError::unsupported(Construct::Function, start));
            }
            outside.writers = parser.writers;
            Ok((query, kept, parser.mentions))
        })?;
        let own = &mut self.mentions;
        own.tables.append(&mut mentions.tables);
        own.types.append(&mut mentions.types);
        own.routines.append(&mut mentions.routines);
        own.words.append(&mut mentions.words);
        own.fields.append(&mut mentions.fields);
        own.all = own.all.or(mentions.all);
        Ok(Body {
            query,
            kept,
            written: text.clone(),
        })
    }

    /// The only query of a function, and that as the host keeps it.
    fn only_query(&mut self) -> Result<(Box<Query>, String), SqlError> {
        let refused = self.unsupported(Construct::Function);
        if !self.at_query() {
            let other = self.statement();
            return Err(match other {
                Err(why @ SqlError::Syntax { .. }) => why,
                Ok(_) | Err(_) => refused,
            });
        }
        let first = self.next;
        let query = self.query()?;
        let kept = self.kept_since(first);
        // Another statement may come before the one that gives what the function does.
        if self.eat_symbol(Symbol::Semicolon) && self.at_query() {
            return Err(refused);
        }
        let is_of_session =
            !self.setters.is_empty() || !self.locks.is_empty() || !self.recalls.is_empty();
        if is_of_session {
            return Err(refused);
        }
        Ok((query, kept))
    }

    /// What the function called `name` does, which says so in PL/pgSQL, and that as the host keeps
    /// it.
    fn only_program(
        &mut self,
        name: &str,
        (params, returns): (&[Param], &Returns),
    ) -> Result<(Box<Query>, String), SqlError> {
        if *returns.row() == Row::Trigger {
            let query = self.unmet_program(name)?;
            return Ok((query, self.kept_since(0)));
        }
        let tokens = self.tokens.clone();
        let words = self.mentions.words.clone();
        let mut query = self.steps_of(name, (params, returns))?;
        if Way::does(&query).is_some_and(Program::changes) {
            self.tokens = tokens;
            self.next = 0;
            self.mentions = Mentions {
                words,
                ..Mentions::default()
            };
            self.wait();
            query = self.steps_of(name, (params, returns))?;
        }
        Ok((query, self.kept_since(0)))
    }

    /// Has the function that is read do nothing unless it is called.
    fn wait(&mut self) {
        if let Some(takes) = &mut self.takes {
            takes.when = When::Called;
        }
    }

    /// Whether it does.
    pub(super) fn is_waiting(&self) -> bool {
        let takes = self.takes.as_ref();
        takes.is_some_and(|takes| takes.when == When::Called)
    }

    /// The query of the steps of a function called `name`, which takes `params`.
    fn steps_of(
        &mut self,
        name: &str,
        (params, returns): (&[Param], &Returns),
    ) -> Result<Box<Query>, SqlError> {
        let at = self.at();
        let columns = if let Row::Table(table) = returns.row() {
            self.columns_of(table)
                .ok_or_else(|| SqlError::UnknownTable(Placed::name(table).to_owned()))?
        } else {
            Vec::new()
        };
        let takes = by_names(params);
        match (Gives::new(returns, columns), returns.row()) {
            (None, Row::Value(value_type)) => self.program(name, takes, value_type),
            (None, Row::Void) => self.program_of_nothing(name, takes),
            (None, _) => Err(self.unsupported(Construct::Function)),
            (Some(gives), _) => {
                let program = self.program_of_rows(name, takes, gives)?;
                let source = TableSource::Derived {
                    rows: DerivedRows::Given(Box::new(program)),
                    reach: Reach::Lateral,
                    columns: Vec::new(),
                };
                let alias = Some(name.to_owned());
                Ok(every_row_of(TableRef { at, source, alias }, at))
            }
        }
    }

    /// What reads the value that is the number `name` of those that the function takes whose query
    /// is read, and that stands `at` there.
    pub(super) fn taken(&self, name: String, at: Location) -> Result<ExprKind, SqlError> {
        let count = self.takes.as_ref().map_or(0, |takes| takes.count);
        let number = name
            .parse()
            .ok()
            .filter(|number| (1..=count).contains(number));
        if number.is_none() {
            return Err(SqlError::NoParameter { name, at });
        }
        Ok(ExprKind::Column {
            table: Some(Qualifier::implied(NUMBERED)),
            column: Name::quoted(&format!("{NUMBERED}{name}")),
        })
    }

    /// The call of the function that is called `name`, of the `schema` if that is said, whose `(`
    /// comes next, if the host has one of that name. The call begins at `at`, with the token of
    /// index `begun`.
    pub(super) fn routine(
        &mut self,
        (schema, name): (Option<&str>, &Name),
        (at, begun): (Location, usize),
    ) -> Result<Option<Expr>, SqlError> {
        let Some((label, own)) = self.placed(schema, name, Naming::Called) else {
            return Ok(None);
        };
        let routines = self.views.routines(&label.folded);
        let _new = self.mentions.routines.insert(label.folded);
        let is_ours =
            || schema.is_none() && (!self.is_called_by_names() || is_by_name(&name.folded));
        if routines.is_empty() && is_ours() {
            return Ok(None);
        }
        if schema.is_none() && !routines.is_empty() {
            self.is_bare(begun, own);
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let mut names = Vec::new();
        let mut args = Vec::new();
        if !self.eat_symbol(Symbol::Close) {
            args = self.list(|parser| {
                let name = if parser.is_given_by_name() {
                    let name = parser.catalog_name()?.folded;
                    parser.bump();
                    Some(name)
                } else if names.last().is_some_and(Option::is_some) {
                    return Err(parser.error("the name of an argument"));
                } else {
                    None
                };
                names.push(name);
                parser.expr()
            })?;
            self.expect_symbol(Symbol::Close, ")")?;
        }
        let mut ways = Vec::new();
        for routine in routines {
            if *routine.returns().row() == Row::Trigger {
                let why = Mistrigger::Called;
                return Err(SqlError::Trigger { at, why });
            }
            if let Some(given) = given(&routine, &names) {
                ways.push(self.way(routine, given)?);
            }
        }
        let said = match schema.filter(|_| ways.is_empty()) {
            Some(schema) => format!("{schema}.{}", name.folded),
            None => name.folded.clone(),
        };
        let function = Function::plain(at, Spelling::Call, &said, args);
        let kind = ExprKind::Routine(Box::new(Called { function, ways }));
        Ok(Some(Expr { kind, at }))
    }

    /// Whether an argument of the call whose `(` comes next is given by its name.
    fn is_called_by_names(&self) -> bool {
        let mut depth = 0_usize;
        let tokens = self.tokens.iter().skip(self.next);
        let mut within = tokens.map_while(|token| {
            if matches!(token.kind, Kind::Symbol(Symbol::Open)) {
                depth = depth.saturating_add(1);
            } else if matches!(token.kind, Kind::Symbol(Symbol::Close)) {
                depth = depth.saturating_sub(1);
            }
            (depth > 0).then_some((depth, &token.kind))
        });
        within.any(|(depth, kind)| depth == 1 && matches!(kind, Kind::Symbol(Symbol::Arrow)))
    }

    /// `routine`, each of whose values is given by the argument at one of the places in `given`.
    fn way(&mut self, routine: Routine, given: Vec<Option<usize>>) -> Result<Way, SqlError> {
        let places = given.into_iter().zip(routine.params());
        let given = places.map(|(argument, param)| match (argument, param.default()) {
            (Some(argument), _) => Ok(Giving::Argument(argument)),
            (None, default) => self.inside(default.unwrap_or("NULL"), |parser| {
                parser.expr().map(Giving::Default)
            }),
        });
        let given = given.collect::<Result<_, _>>()?;
        if let Row::Table(table) = routine.returns().row() {
            // Its columns are read, though what the function does may not read its rows.
            let _new = self.mentions.types.insert(table.clone());
            let _new = self.mentions.tables.insert(table.clone());
        }
        // What it does to a table it only does where it is called.
        let text = format!("{} {}", routine.name(), routine.query());
        let is_known = self.writers.contains(&text);
        let when = if is_known { When::Called } else { When::Read };
        let mut query = self.queried(&routine, when)?;
        if !is_known && Way::does(&query).is_some_and(Program::changes) {
            let _new = self.writers.insert(text);
            query = self.queried(&routine, When::Called)?;
        }
        Ok(Way {
            query: returning(query, routine.returns())?,
            routine,
            given,
        })
    }

    /// The query that `routine` is, which does `when` what it does.
    fn queried(&mut self, routine: &Routine, when: When) -> Result<Box<Query>, SqlError> {
        let count = routine.params().len();
        let (query, mut words, all) = self.inside(routine.query(), |parser| {
            parser.takes = Some(Takes { count, when });
            let query = match (routine.language(), routine.returns().row()) {
                (
                    Language::Plpgsql,
                    Row::Value(_) | Row::Columns(_) | Row::Table(_) | Row::Void,
                ) => {
                    let name = Placed::name(routine.name());
                    parser.steps_of(name, (routine.params(), routine.returns()))?
                }
                (Language::Sql | Language::Plpgsql, _) => parser.query()?,
            };
            let words = std::mem::take(&mut parser.mentions.words);
            Ok((query, words, parser.mentions.all))
        })?;
        self.mentions.words.append(&mut words);
        self.mentions.all = self.mentions.all.or(all);
        Ok(query)
    }
}

/// The rows of `table` and the number of each:
/// `(SELECT *, row_number() OVER () AS ordinality FROM table) AS table`
fn numbered(table: TableRef) -> TableRef {
    let TableRef { at, source, alias } = table;
    let TableSource::Derived {
        rows,
        reach,
        columns,
    } = source
    else {
        return TableRef { at, source, alias };
    };
    let first = TableRef {
        at,
        source: TableSource::Derived {
            rows,
            reach,
            columns: Vec::new(),
        },
        alias: alias.clone(),
    };
    let mut query = every_row_of(first, at);
    let number = ExprKind::Over(Box::new(Over {
        function: Function::plain(at, Spelling::Call, "row_number", Vec::new()),
        window: Window::Written(Box::new(WindowSpec {
            at,
            like: None,
            partition_by: Vec::new(),
            order_by: Vec::new(),
            frame: None,
        })),
    }));
    query.items.push(SelectItem::Expr {
        expr: Expr { kind: number, at },
        alias: Some("ordinality".to_owned()),
    });
    TableRef {
        at,
        source: TableSource::Derived {
            rows: DerivedRows::Query(Arc::from(query)),
            reach,
            columns,
        },
        alias,
    }
}
