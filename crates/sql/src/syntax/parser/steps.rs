//! Functions in PL/pgSQL, which are made a list of values to compute, one after the other, and a
//! last one that the function comes to.
//!
//! No step is jumped over. What is done only where a condition holds is computed everywhere, as
//! `CASE WHEN condition THEN new ELSE old END`, and the condition is a value of its own: the path.
//! So what comes after an `IF` is there once, however many ways lead to it, and the whole is as
//! long as the text. `RETURN` and `RAISE EXCEPTION` are both an end of the path with what the
//! function comes to there: of all ends, one is reached.

mod catching;
mod invoking;
mod outermost;
mod rows;
mod settled;
mod statements;
mod turning;
mod writing;

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::chain::{balanced, height_of};

use self::writing::{
    Arms, Change, Columns, Comes, FOUND, Failure, Leap, Nulls, Receiving, Records, Stays, Strict,
    Variable, Writing, expr, made, null, text,
};
pub(super) use self::writing::{Gives, is_query};
use super::query::selected;
use super::reacting::{Frame, is_argv};
use super::routine::{TypeOr, at_most, first_of, is_lessened};
use super::{Kind, Parser, Symbol};
use crate::Effect;
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Misroutine, Mistrigger, SqlError};
use crate::routine::RoutineKind;
use crate::schema::{TriggerEvent, Version};
use crate::session::Caught;
use crate::syntax::ast::{
    Expr, ExprKind, Function, Negation, Operator, Program, Query, SelectItem, Spelling,
};
use crate::syntax::lexer::Token;
use crate::views::Knowledge;

/// What the text is of a function in steps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Text {
    /// A block of PL/pgSQL, of a routine of this kind.
    Block(RoutineKind),
    /// Statements of SQL, the last of which gives what a routine of this kind does.
    Statements(RoutineKind),
}

/// The name of a function and what it takes, by the names that it has for that.
type Named<'n> = (&'n str, Vec<(String, ValueType)>);

/// Whether another way of several may be taken.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ahead {
    /// It may.
    Some,
    /// One before it is taken, whatever there is.
    None,
}

/// What begins a step that is not read.
const UNREAD: &[&str] = &[
    "alter", "analyze", "close", "comment", "commit", "copy", "create", "drop", "execute", "fetch",
    "grant", "lock", "merge", "move", "notify", "open", "refresh", "reset", "revoke", "rollback",
    "set", "truncate", "vacuum",
];

/// What begins a step that may have a name.
const NAMED: &[&str] = &["begin", "declare", "for", "foreach", "loop", "while"];

/// Whether `kind` is the name of whether the last statement did anything.
fn is_found(kind: &Kind) -> bool {
    matches!(kind, Kind::Word(word) if word == FOUND)
}

/// What begins a step of a function that a trigger calls which does something to a table.
const CHANGES: &[&str] = &["insert", "update", "delete"];

/// The state of what `RAISE` says without one.
const RAISED: &str = "P0001";

/// The state of what is only for the steps after `EXCEPTION`.
const NO_HANDLER: &str = "0Z002";

/// A text as long as any.
const TEXT: ValueType = ValueType::String {
    min_length: None,
    max_length: None,
};

/// `function(args)`
fn call(name: &str, args: Vec<Expr>, at: Location) -> Expr {
    let function = Function::plain(at, Spelling::Call, name, args);
    expr(ExprKind::Function(function), at)
}

/// The query of what `program` comes to, whose text begins `at` this place.
fn alone(program: Program, at: Location) -> Box<Query> {
    let program = ExprKind::Program(Box::new(program));
    let item = SelectItem::Expr {
        expr: expr(program, at),
        alias: None,
    };
    selected(vec![item], Vec::new(), at)
}

impl Parser<'_> {
    /// The `text` of the function of this name that gives one value of the type `returns`:
    /// `[DECLARE …] BEGIN …; END [;]`, or statements.
    pub(super) fn program(
        &mut self,
        (name, takes): Named<'_>,
        returns: &ValueType,
        text: Text,
    ) -> Result<Box<Query>, SqlError> {
        let begun = self.at();
        let writing = Writing::new((name.to_owned(), begun), takes, returns.clone());
        self.read_alone(writing, text)
    }

    /// The same of one that gives nothing.
    pub(super) fn program_of_nothing(
        &mut self,
        (name, takes): Named<'_>,
        text: Text,
    ) -> Result<Box<Query>, SqlError> {
        let begun = self.at();
        let mut writing = Writing::new((name.to_owned(), begun), takes, TEXT);
        writing.come_to(Comes::Nothing);
        self.read_alone(writing, text)
    }

    /// The same of one that gives what the variable of this name has in the end, which is of the
    /// type.
    pub(super) fn program_of_one(
        &mut self,
        (name, takes): Named<'_>,
        (out, returns): &(String, ValueType),
        text: Text,
    ) -> Result<Box<Query>, SqlError> {
        let begun = self.at();
        let mut writing = Writing::new((name.to_owned(), begun), takes, returns.clone());
        if writing.variable(out).is_none() {
            let nothing = made(null(begun), returns);
            writing.begin(out.clone(), returns.clone(), nothing);
        }
        writing.come_to(Comes::Out(out.clone()));
        self.read_alone(writing, text)
    }

    /// The query of what the `text` comes to that `writing` is made.
    fn read_alone(&mut self, mut writing: Writing, text: Text) -> Result<Box<Query>, SqlError> {
        let begun = self.at();
        if self.is_waiting() {
            writing.wait(begun);
        }
        self.only_steps(writing, text)
            .map(|program| alone(program, begun))
    }

    /// The same of one that gives rows, as `gives` says: what gives those.
    pub(super) fn program_of_rows(
        &mut self,
        (name, takes): Named<'_>,
        gives: Gives,
        text: Text,
    ) -> Result<Program, SqlError> {
        let begun = self.at();
        let truth = ColumnType::Truth.value_type();
        let mut writing = Writing::new((name.to_owned(), begun), takes, truth);
        writing.give_rows(gives, begun);
        if self.is_waiting() {
            writing.wait(begun);
        }
        self.only_steps(writing, text)
    }

    /// The query of the same of one that a trigger calls, of which none is known.
    pub(super) fn unmet_program(&mut self, name: &str) -> Result<Box<Query>, SqlError> {
        let at = self.at();
        Ok(alone(self.reacting(name, Frame::of_none())?, at))
    }

    /// The same of one that a trigger calls in this `frame`.
    pub(super) fn reacting(&mut self, name: &str, frame: Frame) -> Result<Program, SqlError> {
        let at = self.at();
        self.count_arguments_from_one();
        let records = Records::new((frame.framing.timing, frame.event), frame.columns);
        let mut writing = Writing::reacting((name.to_owned(), at), records);
        for (name, told) in frame.told {
            writing.begin_as(name, &told, at);
        }
        let count = i64::try_from(frame.arguments.len()).unwrap_or(i64::MAX);
        let count = expr(ExprKind::Literal(Value::Int64(count)), at);
        let number = ColumnType::Int4.value_type();
        writing.begin("tg_nargs".to_owned(), number.clone(), made(count, &number));
        if self.tokens.iter().any(|token| is_argv(&token.kind)) {
            let arguments = frame.arguments.iter().map(|argument| text(argument, at));
            let arguments = expr(ExprKind::Array(arguments.collect()), at);
            let texts = ColumnType::Texts.value_type();
            writing.begin("tg_argv".to_owned(), texts.clone(), made(arguments, &texts));
        }
        self.only_steps(writing, Text::Block(RoutineKind::Function))
    }

    /// Computes `value` as far as its calls do something to a table, which they do here.
    fn valued(&mut self, writing: &mut Writing) -> Result<Expr, SqlError> {
        let mut value = self.expr()?;
        writing.call_in(&mut [&mut value])?;
        Ok(value)
    }

    /// All of a `text`, which `writing` is made.
    fn only_steps(&mut self, mut writing: Writing, text: Text) -> Result<Program, SqlError> {
        let is_row_count =
            |token: &Token| matches!(&token.kind, Kind::Word(word) if word == "row_count");
        if self.tokens.iter().any(is_row_count) {
            writing.count_rows_told(self.at());
        }
        if self.tokens.iter().any(|token| is_found(&token.kind)) {
            writing.ask_found();
        }
        match text {
            Text::Block(kind) => {
                writing.be(kind);
                let label = self.label_before()?;
                self.steps_of_block(&mut writing, label.as_ref())?;
            }
            Text::Statements(kind) => {
                writing.be(kind);
                self.statements(&mut writing)?;
            }
        }
        let at = self.at();
        let _said = self.eat_symbol(Symbol::Semicolon);
        if !matches!(self.kind(0), Kind::End) {
            return Err(self.trailing());
        }
        let is_reacting = writing.is_reacting();
        let mut program = writing.finish(at);
        if is_reacting || program.changes() {
            let only_added_to = program.reads.clone();
            program.reads.clone_from(&self.mentions.tables);
            self.mentions.tables.extend(only_added_to);
        }
        Ok(program)
    }

    /// `[DECLARE …] BEGIN …; END [label]` of a block that has this `label`, if it has one.
    fn steps_of_block(
        &mut self,
        writing: &mut Writing,
        label: Option<&String>,
    ) -> Result<(), SqlError> {
        if let Some(label) = label {
            writing.open(label.clone(), self.at());
        }
        let outside = (writing.count(), writing.count_rows());
        let mut hidden = Vec::new();
        if self.eat("declare") {
            while !self.is_word(0, "begin") {
                if !self.eat("declare") {
                    hidden.extend(self.declared(writing, outside.0)?);
                }
            }
        }
        self.expect("begin")?;
        if self.is_catching() {
            writing.guard(self.at());
        }
        self.deeper(|parser| parser.steps_up_to(writing, &["end", "exception"]))?;
        let at = self.at();
        if self.eat("exception") {
            self.deeper(|parser| parser.handlers(writing, at))?;
        }
        let at = self.at();
        self.expect("end")?;
        self.end_label(label)?;
        if label.is_some() {
            writing.close(at);
        }
        writing.forget(outside.0, hidden, at);
        writing.forget_rows(outside.1);
        Ok(())
    }

    /// `name [CONSTANT] type [NOT NULL] [{DEFAULT | := | =} value];` of a block that has the
    /// variables after the first `outside`, and what it hides.
    fn declared(
        &mut self,
        writing: &mut Writing,
        outside: usize,
    ) -> Result<Option<writing::Hidden>, SqlError> {
        let at = self.at();
        let name = self.name()?;
        let refused = |why| SqlError::Routine { at, why };
        if writing.is_declared_after(outside, &name) {
            return Err(refused(Misroutine::Redeclared(name)));
        }
        if self.is_any(&["alias", "cursor", "no", "scroll"]) {
            return Err(self.unsupported(Construct::Clause));
        }
        if writing.row(&name).is_some() {
            // Another variable of its name would be read for it.
            return Err(self.unsupported(Construct::Clause));
        }
        if self.eat("record") {
            self.ends_row()?;
            let stays = self.stays(&name);
            writing.declare_row(name, stays);
            return Ok(None);
        }
        if self.is_copied("rowtype").is_some() {
            let columns = self.columns_there()?;
            self.copied();
            self.ends_row()?;
            writing.declare_row_of(name, columns, at);
            return Ok(None);
        }
        let change = if self.eat("constant") {
            Change::None
        } else {
            Change::Any
        };
        let (first, of) = (self.next, self.at());
        let value_type = match self.type_of_variable(writing)? {
            TypeOr::Value(value_type) => value_type,
            TypeOr::Table(table) => {
                let columns = self.views.columns(&table);
                let none = || SqlError::NoType {
                    name: self.kept_since(first),
                    at: of,
                };
                let columns = columns.ok_or_else(none)?;
                self.ends_row()?;
                writing.declare_row_of(name, columns, at);
                return Ok(None);
            }
        };
        let nulls = if self.eat("not") {
            self.expect("null")?;
            Nulls::None
        } else {
            Nulls::Any
        };
        let value = if self.eat("default") || self.at_assignment() {
            self.valued(writing)?
        } else if nulls == Nulls::None {
            return Err(refused(Misroutine::Unset(name)));
        } else {
            null(at)
        };
        self.expect_symbol(Symbol::Semicolon, ";")?;
        let variable = Variable {
            record: None,
            name,
            value_type,
            change,
            nulls,
        };
        Ok(writing.declare(variable, value))
    }

    /// Moves past the end of what declares a row, which is given none there.
    fn ends_row(&mut self) -> Result<(), SqlError> {
        if matches!(
            self.kind(0),
            Kind::Word(_) | Kind::Symbol(Symbol::Colon | Symbol::Eq)
        ) {
            return Err(self.unsupported(Construct::Clause));
        }
        self.expect_symbol(Symbol::Semicolon, ";")
    }

    /// The type of a variable, or the table that it is a row of: `variable%TYPE` is that of
    /// another.
    fn type_of_variable(&mut self, writing: &Writing) -> Result<TypeOr, SqlError> {
        let (Kind::Word(name) | Kind::Quoted(name)) = self.kind(0) else {
            return self.type_or_table();
        };
        let at = self.at();
        let copied = self.is_copied("type");
        let found = match copied {
            Some(1) => writing.variable(name),
            Some(3) => {
                let (Kind::Word(field) | Kind::Quoted(field)) = self.kind(2) else {
                    return Err(self.error("a name"));
                };
                match writing.row(name) {
                    Some(Columns::Known(columns)) => columns.iter().find(|one| one.name == *field),
                    Some(Columns::Given(_)) | None => None,
                }
            }
            Some(_) | None => None,
        };
        let Some(value_type) = found.map(|found| found.value_type.clone()) else {
            if copied == Some(1) {
                let why = Misroutine::NoSuch(name.clone());
                return Err(SqlError::Routine { at, why });
            }
            return self.type_or_table();
        };
        while !self.eat_symbol(Symbol::Percent) {
            self.bump();
        }
        self.bump();
        Ok(TypeOr::Value(value_type))
    }

    /// How long the row called `name` is asked for that is declared here: only in the turns of
    /// loops that go through rows, unless anything else names it.
    fn stays(&self, name: &str) -> Stays {
        let is_name =
            |kind: &Kind| matches!(kind, Kind::Word(own) | Kind::Quoted(own) if own == name);
        let is = |kind: &Kind, word: &str| matches!(kind, Kind::Word(own) if own == word);
        // Whether each loop around goes through rows that it has.
        let mut around: Vec<Option<()>> = Vec::new();
        let mut next = None;
        let kinds: Vec<_> = self
            .tokens
            .iter()
            .skip(self.next)
            .map(|one| &one.kind)
            .collect();
        for (place, kind) in kinds.iter().enumerate() {
            let before = place.checked_sub(1).and_then(|place| kinds.get(place));
            let after = kinds.get(place.saturating_add(1));
            if is(kind, "loop") {
                if before.is_some_and(|before| is(before, "end")) {
                    let _ended = around.pop();
                } else {
                    around.push(next.take());
                }
            } else if is_name(kind) && before.is_some_and(|before| is(before, "for")) {
                next = Some(());
            } else if is_name(kind) && around.iter().all(Option::is_none) {
                let is_read = after.is_some_and(|after| **after == Kind::Symbol(Symbol::Dot));
                let is_given = before.is_some_and(|one| is(one, "into") || is(one, "strict"));
                if is_read || is_given {
                    return Stays::Whole;
                }
            }
        }
        Stays::Turn
    }

    /// Moves past `:=` or `=`, if that comes next.
    fn at_assignment(&mut self) -> bool {
        if self.is_symbol(Symbol::Colon) && matches!(self.kind(1), Kind::Symbol(Symbol::Eq)) {
            self.bump();
        }
        self.eat_symbol(Symbol::Eq)
    }

    /// `step; …` up to one of the words `ends`.
    fn steps_up_to(&mut self, writing: &mut Writing, ends: &[&str]) -> Result<(), SqlError> {
        while !self.is_any(ends) {
            self.written_step(writing)?;
            self.expect_symbol(Symbol::Semicolon, ";")?;
        }
        Ok(())
    }

    /// One step.
    fn written_step(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let at = self.at();
        let after = self.kind(1);
        if matches!(
            after,
            Kind::Symbol(Symbol::Eq | Symbol::Colon | Symbol::Dot | Symbol::OpenArray)
        ) {
            self.given_value(writing)?;
        } else if self.at_label() || self.is_any(NAMED) {
            let label = self.label_before()?;
            self.labelled(writing, label.as_ref())?;
        } else if self.eat("exit") {
            self.leap(writing, Leap::Exit, at)?;
        } else if self.eat("continue") {
            self.leap(writing, Leap::Continue, at)?;
        } else if self.eat("if") {
            self.ways_of_if(writing)?;
        } else if self.eat("case") {
            self.ways_of_case(writing, at)?;
        } else if self.eat("return") {
            if self.returned_rows(writing, at)? {
                return Ok(());
            }
            if let Some(event) = writing.event() {
                let given = self.given_back(event)?;
                writing.give(given, at);
            } else {
                self.returned(writing, at)?;
            }
        } else if self.eat("get") {
            self.diagnosed(writing)?;
        } else if self.eat("raise") {
            if self.is_symbol(Symbol::Semicolon)
                && let Some(said) = writing.handling().cloned()
            {
                writing.fail_again(&said, at);
                return Ok(());
            }
            let failure = self.failure(at)?;
            writing.fail(failure, at);
        } else if self.is_any(CHANGES) {
            self.changed(writing)?;
        } else if self.eat("assert") {
            self.asserted(writing, at)?;
        } else if self.eat("perform") {
            self.performed(writing)?;
        } else if self.is_word(0, "call") {
            self.invoked_in(writing)?;
        } else if self.is_any(&["select", "with"]) {
            self.selected_into(writing)?;
        } else if self.is_any(UNREAD) {
            return Err(self.unsupported(Construct::Statement));
        } else if !self.eat("null") {
            return Err(self.error("a statement"));
        }
        Ok(())
    }

    /// What a function comes to after its `RETURN`, which is `at` this place.
    fn returned(&mut self, writing: &mut Writing, at: Location) -> Result<(), SqlError> {
        let Some(why) = writing.without_value() else {
            let value = made(self.valued(writing)?, writing.returns());
            writing.end(value);
            return Ok(());
        };
        if !self.is_symbol(Symbol::Semicolon) {
            let at = self.at();
            return Err(SqlError::Routine { at, why });
        }
        if writing.is_out_hidden() {
            // What it comes to is not what the name stands for here.
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        writing.come_out(at);
        Ok(())
    }

    /// Which row comes next, if one does.
    pub(super) fn record(&self) -> Option<Version> {
        let mut all = Version::ALL.into_iter();
        all.find(|record| self.is_word(0, record.name()))
    }

    /// `NEW`, `OLD`, `NULL` or `COALESCE(NEW, OLD)`, after the `RETURN` of a function that a
    /// trigger calls.
    fn given_back(&mut self, event: TriggerEvent) -> Result<Option<Version>, SqlError> {
        let refused = self.unsupported(Construct::Trigger);
        if self.eat_symbol(Symbol::Open) {
            let given = self.deeper(|parser| parser.given_back(event))?;
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(given);
        }
        if self.eat("null") {
            return Ok(None);
        }
        if let Some(record) = self.record() {
            self.bump();
            return Ok(Some(record));
        }
        if !self.eat("coalesce") {
            return Err(refused);
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let records = self.list(|parser| {
            let record = parser
                .record()
                .ok_or_else(|| parser.unsupported(Construct::Trigger))?;
            parser.bump();
            Ok(record)
        })?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(records.into_iter().find(|record| event.has(*record)))
    }

    /// `variable := value`, where the variable may be one of a row (`row.column`), or a part of
    /// one (`variable[place]`).
    fn given_value(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        if let Some((record, field)) = self.field_given(writing)? {
            self.expect_assignment()?;
            let value = self.valued(writing)?;
            writing.assign_field(record, field, value);
            return Ok(());
        }
        let variable = self.assigned(writing)?;
        let at = self.at();
        let mut places = Vec::new();
        while self.eat_symbol(Symbol::OpenArray) {
            places.push(self.part()?);
        }
        self.expect_assignment()?;
        let value = self.valued(writing)?;
        if places.is_empty() || self.views.knowledge() == Knowledge::Nothing {
            writing.assign(&variable, value);
            return Ok(());
        }
        writing.assign_part(&variable, (places, at), value)
    }

    /// Moves past `:=` or `=`.
    fn expect_assignment(&mut self) -> Result<(), SqlError> {
        if self.at_assignment() {
            Ok(())
        } else {
            Err(self.unsupported(Construct::Clause))
        }
    }

    /// `record.field`, if that comes next, the one a variable that is a row of any columns.
    fn field_given(&mut self, writing: &Writing) -> Result<Option<(String, String)>, SqlError> {
        let (Kind::Word(name) | Kind::Quoted(name)) = self.kind(0) else {
            return Ok(None);
        };
        let is_of_any = matches!(writing.row(name), Some(Columns::Given(_)));
        if !is_of_any
            || !matches!(self.kind(1), Kind::Symbol(Symbol::Dot))
            || self.views.knowledge() == Knowledge::Nothing
        {
            return Ok(None);
        }
        let record = self.name()?;
        self.bump();
        Ok(Some((record, self.name()?)))
    }

    /// The name of a variable that may be given another value.
    fn assigned(&mut self, writing: &Writing) -> Result<Variable, SqlError> {
        let at = self.at();
        if let Some(record) = self.record().filter(|_| writing.is_reacting()) {
            let refused = self.unsupported(Construct::Trigger);
            self.bump();
            if !self.eat_symbol(Symbol::Dot) {
                return Err(refused);
            }
            let field = self.name()?;
            let found = writing.field(record, &field);
            let why = Mistrigger::NoField { record, field };
            return found.ok_or(SqlError::Trigger { at, why });
        }
        let refused = |why| SqlError::Routine { at, why };
        let whole = self.unsupported(Construct::Clause);
        let name = self.name()?;
        let is_of_row = self.is_symbol(Symbol::Dot);
        if is_of_row && self.views.knowledge() == Knowledge::Nothing {
            self.bump();
            return Ok(Variable::untold(name, self.name()?));
        }
        if let Some(columns) = writing.row(&name) {
            let Columns::Known(columns) = columns else {
                return Err(whole);
            };
            if !self.eat_symbol(Symbol::Dot) {
                return Err(whole);
            }
            let field = self.name()?;
            let found = columns
                .iter()
                .find(|one| one.name.eq_ignore_ascii_case(&field));
            let record = name;
            return found
                .cloned()
                .ok_or_else(|| refused(Misroutine::NoField { record, field }));
        }
        match writing.variable(&name) {
            None => Err(refused(Misroutine::NoVariable(name))),
            Some(variable) if variable.change == Change::None => {
                Err(refused(Misroutine::Constant(name)))
            }
            Some(variable) => Ok(variable.clone()),
        }
    }

    /// `condition THEN …; [ELSIF condition THEN …;]… [ELSE …;] END IF` after `IF`.
    fn ways_of_if(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        const ENDS: &[&str] = &["elsif", "elseif", "else", "end"];
        let mut arms = writing.arms();
        let mut ahead = Ahead::Some;
        loop {
            if ahead == Ahead::Some {
                let holds = self.valued(writing)?;
                self.expect("then")?;
                ahead = self.one_way((writing, &mut arms), holds, ENDS)?;
            } else {
                self.pass_up_to(ENDS);
            }
            if !self.eat("elsif") && !self.eat("elseif") {
                break;
            }
        }
        if self.eat("else") {
            self.last_way(writing, ahead)?;
        }
        let at = self.at();
        self.expect("end")?;
        self.expect("if")?;
        writing.meet(arms, at);
        Ok(())
    }

    /// The steps up to one of `ends` of the way that is taken where `holds` does, and whether any
    /// other is ahead.
    fn one_way(
        &mut self,
        (writing, arms): (&mut Writing, &mut Arms),
        holds: Expr,
        ends: &[&str],
    ) -> Result<Ahead, SqlError> {
        match writing.is_settled(&holds) {
            Some(false) => self.pass_up_to(ends),
            Some(true) => {
                self.deeper(|parser| parser.steps_up_to(writing, ends))?;
                return Ok(Ahead::None);
            }
            None => {
                let rest = writing.enter(arms, holds);
                self.deeper(|parser| parser.steps_up_to(writing, ends))?;
                writing.leave(arms, rest);
            }
        }
        Ok(Ahead::Some)
    }

    /// The steps after `ELSE`, which are taken where that way is `ahead`.
    fn last_way(&mut self, writing: &mut Writing, ahead: Ahead) -> Result<(), SqlError> {
        if ahead == Ahead::None {
            self.pass_up_to(&["end"]);
            return Ok(());
        }
        self.deeper(|parser| parser.steps_up_to(writing, &["end"]))
    }

    /// Moves past steps that are never taken, up to one of the words `ends` that is not within
    /// another of them. They were read when the function was made.
    fn pass_up_to(&mut self, ends: &[&str]) {
        let mut within = 0_usize;
        while !matches!(self.kind(0), Kind::End) && (within > 0 || !self.is_any(ends)) {
            if self.is_any(&["begin", "case", "if", "loop"]) {
                within = within.saturating_add(1);
            } else if self.eat("exit") || self.eat("continue") {
                // Its `WHEN` is of no `CASE`.
                while !matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
                    self.bump();
                }
                continue;
            } else if self.eat("end") {
                within = within.saturating_sub(1);
                if !self.is_any(&["case", "if", "loop"]) {
                    continue;
                }
            }
            self.bump();
        }
    }

    /// `[value] WHEN … THEN …; … [ELSE …;] END CASE` after `CASE`, which is `at` this place.
    fn ways_of_case(&mut self, writing: &mut Writing, at: Location) -> Result<(), SqlError> {
        const ENDS: &[&str] = &["when", "else", "end"];
        let sought = if self.is_word(0, "when") {
            None
        } else {
            Some(self.valued(writing)?)
        };
        let sought = sought.map(|sought| writing.once(sought));
        let mut arms = writing.arms();
        let mut ahead = Ahead::Some;
        self.expect("when")?;
        loop {
            if ahead == Ahead::Some {
                let holds = match &sought {
                    None => self.valued(writing)?,
                    Some(sought) => {
                        let any = self.list(|parser| parser.valued(writing))?;
                        let sought = Box::new(writing::read(sought, at));
                        expr(ExprKind::InList(sought, any, Negation::Plain), at)
                    }
                };
                self.expect("then")?;
                ahead = self.one_way((writing, &mut arms), holds, ENDS)?;
            } else {
                self.pass_up_to(ENDS);
            }
            if !self.eat("when") {
                break;
            }
        }
        if self.eat("else") {
            self.last_way(writing, ahead)?;
        } else if ahead == Ahead::Some {
            let mut failure = Failure::new("20000", "case not found", at);
            failure.hint = Some(text("CASE statement is missing ELSE part.", at));
            writing.fail(failure, at);
        }
        let at = self.at();
        self.expect("end")?;
        self.expect("case")?;
        writing.meet(arms, at);
        Ok(())
    }

    /// `[EXCEPTION] { 'text' [, value]… | name | SQLSTATE 'state' } [USING option = value, …]`
    /// after `RAISE`, which is `at` this place.
    fn failure(&mut self, at: Location) -> Result<Failure, SqlError> {
        if self.is_any(&["warning", "notice", "info", "log", "debug"]) {
            return Err(self.unsupported(Construct::Statement));
        }
        let _said = self.eat("exception");
        let mut failure = if let Kind::Text(said) = self.kind(0).clone() {
            self.bump();
            Failure {
                message: Some(self.message(&said, at)?),
                ..Failure::new(RAISED, "", at)
            }
        } else if self.is_word(0, "using") {
            Failure::new(RAISED, RAISED, at)
        } else if self.is_symbol(Symbol::Semicolon) {
            let message = "RAISE without parameters cannot be used outside an exception handler";
            Failure::new(NO_HANDLER, message, at)
        } else if self.eat("sqlstate") {
            let Kind::Text(state) = self.kind(0).clone() else {
                return Err(self.error("a state"));
            };
            let state = self.state(state)?;
            Failure::new(&state, &state, at)
        } else {
            let name = self.name()?;
            let Some(state) = state_of(&name) else {
                return Err(SqlError::NoCondition(name));
            };
            Failure::new(&state, &name, at)
        };
        if self.eat("using") {
            loop {
                self.said_of(&mut failure)?;
                if !self.eat_symbol(Symbol::Comma) {
                    break;
                }
            }
        }
        Ok(failure)
    }

    /// `option = value` after `USING`, as `failure` has it.
    fn said_of(&mut self, failure: &mut Failure) -> Result<(), SqlError> {
        let refused = self.unsupported(Construct::Clause);
        let Kind::Word(option) = self.kind(0).clone() else {
            return Err(self.error("an option"));
        };
        self.bump();
        if !self.at_assignment() {
            return Err(self.error("="));
        }
        if option == "errcode" {
            let Kind::Text(state) = self.kind(0).clone() else {
                return Err(self.unsupported(Construct::Clause));
            };
            let at = self.at();
            let called = state.clone();
            let state = match state_of(&state) {
                Some(state) => {
                    self.bump();
                    state
                }
                None => self.state(state)?,
            };
            failure.state = text(&state, at);
            failure.called = called;
            return Ok(());
        }
        let value = made(self.expr()?, &TEXT);
        match option.as_str() {
            "message" => failure.message = Some(value),
            "detail" => failure.detail = Some(value),
            "hint" => failure.hint = Some(value),
            _ => return Err(refused),
        }
        Ok(())
    }

    /// Moves past the text that says this `state`, if it is one.
    pub(super) fn state(&mut self, state: String) -> Result<String, SqlError> {
        let is_one = |letter: u8| letter.is_ascii_uppercase() || letter.is_ascii_digit();
        if state.len() != 5 || !state.bytes().all(is_one) {
            return Err(self.error("a state"));
        }
        self.bump();
        Ok(state)
    }

    /// `[, value]…` after `said`, each `%` of which is one of them, and `%%` is one of itself.
    fn message(&mut self, said: &str, at: Location) -> Result<Expr, SqlError> {
        let mut parts = Vec::new();
        let mut own = String::new();
        let mut letters = said.chars().peekable();
        while let Some(letter) = letters.next() {
            if letter != '%' || letters.next_if_eq(&'%').is_some() {
                own.push(letter);
                continue;
            }
            self.expect_symbol(Symbol::Comma, "a value for each %")?;
            let value = made(self.expr()?, &TEXT);
            parts.push(text(&std::mem::take(&mut own), at));
            parts.push(call("coalesce", vec![value, text("<NULL>", at)], at));
        }
        if self.is_symbol(Symbol::Comma) {
            return Err(self.error("a % for each value"));
        }
        if !own.is_empty() || parts.is_empty() {
            parts.push(text(&own, at));
        }
        self.grow(height_of(parts.len()))?;
        let whole = balanced(parts, |left, right| {
            let (left, right) = (Box::new(left), Box::new(right));
            expr(ExprKind::Binary(left, Operator::Concat, right), at)
        });
        Ok(whole.unwrap_or_else(|| text("", at)))
    }

    /// `SELECT … INTO name, …`, whose first row the variables have.
    fn selected_into(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let begun = self.next;
        let refused = if self.is_word(0, "select") {
            no_destination(self.at())
        } else {
            self.unsupported(Construct::Statement)
        };
        let into = self.place_of("into", begun).ok_or(refused)?;
        let (by, strict) = self.received_by(writing, into)?;
        self.next = begun;
        let mut query = self.query()?;
        writing.call_in_query(&mut query)?;
        Self::received(writing, query, (&by, strict))
    }

    /// Has what receives a row be the first of `query`.
    fn received(
        writing: &mut Writing,
        query: Box<Query>,
        (by, strict): (&Receiving, Strict),
    ) -> Result<(), SqlError> {
        if !is_lessened(&query) {
            return Err(SqlError::unsupported(Construct::Clause, query.at));
        }
        let is_told = query.items.iter().all(|item| item.expr().is_some());
        match by {
            Receiving::Each(variables)
                if strict == Strict::Any
                    && is_told
                    && variables.iter().all(|one| one.record.is_none()) =>
            {
                writing.fetch(first_of(query), variables);
            }
            Receiving::Each(_) | Receiving::Row(_) => {
                let many = match strict {
                    Strict::Any => 1,
                    Strict::One => 2,
                };
                writing.receive(by, at_most(many, query), strict);
            }
        }
        Ok(())
    }

    /// `condition [, message]` after `ASSERT`, which is `at` this place.
    fn asserted(&mut self, writing: &mut Writing, at: Location) -> Result<(), SqlError> {
        let holds = self.valued(writing)?;
        let mut failure = Failure::new("P0004", "assertion failed", at);
        if self.eat_symbol(Symbol::Comma) {
            let message = made(self.expr()?, &TEXT);
            let or = text(&failure.called, at);
            failure.message = Some(call("coalesce", vec![message, or], at));
        }
        writing.fail_unless(holds, failure);
        Ok(())
    }

    /// Where `word` is next in the statement whose token of index `begun` it comes after, outside
    /// of parentheses.
    fn place_of(&self, word: &str, begun: usize) -> Option<usize> {
        let mut open = 0_usize;
        let mut left = self.tokens.iter().enumerate().skip(begun);
        let found = left.find_map(|(place, token)| match &token.kind {
            Kind::Symbol(Symbol::Open) => {
                open = open.saturating_add(1);
                None
            }
            Kind::Symbol(Symbol::Close) => {
                open = open.saturating_sub(1);
                None
            }
            Kind::End | Kind::Symbol(Symbol::Semicolon) => Some(None),
            Kind::Word(own) if open == 0 && own == word => Some(Some(place)),
            Kind::Word(_)
            | Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_) => None,
        });
        found.flatten()
    }

    /// What is after the `INTO` that is the token of index `into`, which goes with it, and whether
    /// that is to have the only row.
    fn received_by(
        &mut self,
        writing: &Writing,
        into: usize,
    ) -> Result<(Receiving, Strict), SqlError> {
        self.next = into;
        self.bump();
        let strict = if self.eat("strict") {
            Strict::One
        } else {
            Strict::Any
        };
        let by = self.receiving(writing)?;
        drop(self.tokens.drain(into..self.next));
        Ok((by, strict))
    }

    /// `SELECT …` after the word `PERFORM` that stands for its `SELECT`: nobody asks what it gives.
    fn performed(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let begun = self.next.saturating_sub(1);
        if let Some(token) = self.tokens.get_mut(begun) {
            token.kind = Kind::Word("select".to_owned());
        }
        self.next = begun;
        let query = self.query()?;
        Self::done(writing, query)
    }

    /// Asks `query`, whose rows nobody asks for.
    fn done(writing: &mut Writing, mut query: Box<Query>) -> Result<(), SqlError> {
        writing.call_in_query(&mut query)?;
        // What is computed of a row may fail, and so all of them are asked for.
        let is_computed = query
            .items
            .iter()
            .filter_map(SelectItem::expr)
            .any(|expr| !matches!(expr.kind, ExprKind::Column { .. } | ExprKind::Literal(_)));
        let is_counted = writing.is_telling_rows() && !query.from.is_empty();
        let is_computed = is_computed && !query.from.is_empty();
        let has_first = is_lessened(&query) && !is_computed && !is_counted;
        let is_told = query.items.iter().all(|item| item.expr().is_some());
        if has_first && is_told {
            writing.perform(first_of(query));
        } else {
            let _rows = writing.perform_all(if has_first { first_of(query) } else { query });
        }
        Ok(())
    }

    /// `INSERT …`, `UPDATE …` or `DELETE …`, `RETURNING … INTO name, …` if it returns anything.
    fn changed(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let begun = self.next;
        let at = self.at();
        if writing.is_guarded() {
            return Err(self.unsupported(Construct::Statement));
        }
        let mut variables = Vec::new();
        if let Some(returning) = self.place_of("returning", begun) {
            let into = self.place_of("into", returning);
            let into = into.ok_or_else(|| no_destination(at))?;
            let refused = || SqlError::unsupported(Construct::Clause, at);
            let (Receiving::Each(each), Strict::Any) = self.received_by(writing, into)? else {
                return Err(refused());
            };
            variables = each;
            self.next = begun;
        }
        self.one_change(writing, (&variables, Strict::One))
    }

    /// The change that comes next, whose first row the variables have, which may be none.
    fn one_change(
        &mut self,
        writing: &mut Writing,
        into: (&[Variable], Strict),
    ) -> Result<(), SqlError> {
        let at = self.at();
        let others = std::mem::take(&mut self.mentions.tables);
        let Some(change) = self.change()? else {
            return Err(self.error("a statement"));
        };
        let own = std::mem::replace(&mut self.mentions.tables, others);
        self.effect = Effect::Writes;
        if change.only_adds() {
            writing.add_to(own);
        } else {
            self.mentions.tables.extend(own);
        }
        let asks = self.tokens.iter().any(|token| is_found(&token.kind));
        writing.change(change, into, asks.then_some(()), at);
        Ok(())
    }
}

/// What is refused of a statement `at` this place whose rows nothing has.
const fn no_destination(at: Location) -> SqlError {
    let why = Misroutine::NoDestination;
    SqlError::Routine { at, why }
}

/// The first state that PostgreSQL calls `name`, if it does.
fn state_of(name: &str) -> Option<String> {
    match Caught::named(name)? {
        Caught::Others => None,
        Caught::States(states) => states.into_iter().next(),
    }
}
