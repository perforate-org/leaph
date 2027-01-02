//! Functions in PL/pgSQL, which are made a list of values to compute, one after the other, and a
//! last one that the function comes to.
//!
//! No step is jumped over. What is done only where a condition holds is computed everywhere, as
//! `CASE WHEN condition THEN new ELSE old END`, and the condition is a value of its own: the path.
//! So what comes after an `IF` is there once, however many ways lead to it, and the whole is as
//! long as the text. `RETURN` and `RAISE EXCEPTION` are both an end of the path with what the
//! function comes to there: of all ends, one is reached.

mod settled;
mod turning;
mod writing;

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::chain::{balanced, height_of};

use self::writing::{
    Arms, Change, FOUND, Failure, Leap, Nulls, Records, Variable, Writing, expr, made, null, text,
};
use super::query::selected;
use super::reacting::{Frame, is_argv};
use super::routine::{first_of, is_lessened};
use super::{Kind, Parser, Symbol};
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Misroutine, Mistrigger, SqlError};
use crate::schema::{TriggerEvent, Version};
use crate::session::Caught;
use crate::syntax::ast::{
    Expr, ExprKind, Function, Negation, Operator, Program, Query, SelectItem, Spelling,
};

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
    "assert", "call", "close", "commit", "delete", "execute", "fetch", "get", "insert", "merge",
    "move", "open", "perform", "rollback", "update",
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
    /// `[DECLARE …] BEGIN …; END [;]`: the text of the function called `name` that `takes` values
    /// of these names and gives one of the type `returns`.
    pub(super) fn program(
        &mut self,
        name: &str,
        takes: Vec<(String, ValueType)>,
        returns: &ValueType,
    ) -> Result<Box<Query>, SqlError> {
        let begun = self.at();
        let writing = Writing::new((name.to_owned(), begun), takes, returns.clone());
        self.only_steps(writing)
            .map(|program| alone(program, begun))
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
        let mut program = self.only_steps(writing)?;
        let only_added_to = program.reads.clone();
        program.reads.clone_from(&self.mentions.tables);
        self.mentions.tables.extend(only_added_to);
        Ok(program)
    }

    /// All of a text, which `writing` is made.
    fn only_steps(&mut self, mut writing: Writing) -> Result<Program, SqlError> {
        let label = self.label_before()?;
        self.steps_of_block(&mut writing, label.as_ref())?;
        let at = self.at();
        let _said = self.eat_symbol(Symbol::Semicolon);
        if !matches!(self.kind(0), Kind::End) {
            return Err(self.trailing());
        }
        Ok(writing.finish(at))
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
        let outside = writing.count();
        let mut hidden = Vec::new();
        if self.eat("declare") {
            while !self.is_word(0, "begin") {
                if !self.eat("declare") {
                    hidden.extend(self.declared(writing, outside)?);
                }
            }
        }
        self.expect("begin")?;
        self.deeper(|parser| parser.steps_up_to(writing, &["end", "exception"]))?;
        if self.is_word(0, "exception") {
            return Err(self.unsupported(Construct::Clause));
        }
        let at = self.at();
        self.expect("end")?;
        self.end_label(label)?;
        if label.is_some() {
            writing.close(at);
        }
        writing.forget(outside, hidden, at);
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
        if self.is_word(0, "record") && matches!(self.kind(1), Kind::Symbol(Symbol::Semicolon)) {
            self.bump();
            self.bump();
            writing.declare_row(name);
            return Ok(None);
        }
        let change = if self.eat("constant") {
            Change::None
        } else {
            Change::Any
        };
        let value_type = self.type_of_value()?;
        let nulls = if self.eat("not") {
            self.expect("null")?;
            Nulls::None
        } else {
            Nulls::Any
        };
        let value = if self.eat("default") || self.at_assignment() {
            self.expr()?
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
            let variable = self.assigned(writing)?;
            if !self.at_assignment() {
                return Err(self.unsupported(Construct::Clause));
            }
            let value = self.expr()?;
            writing.assign(&variable, value);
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
            if self.is_any(&["next", "query"]) {
                return Err(self.unsupported(Construct::Clause));
            }
            if let Some(event) = writing.event() {
                let given = self.given_back(event)?;
                writing.give(given, at);
            } else {
                let value = made(self.expr()?, writing.returns());
                writing.end(value);
            }
        } else if self.eat("raise") {
            let failure = self.failure(at)?;
            writing.fail(failure, at);
        } else if writing.is_reacting() && self.is_any(CHANGES) {
            self.changed(writing)?;
        } else if writing.is_reacting() && self.eat("perform") {
            self.performed(writing)?;
        } else if self.is_any(&["select", "with"]) {
            self.selected_into(writing)?;
        } else if self.is_any(UNREAD) {
            return Err(self.unsupported(Construct::Statement));
        } else if !self.eat("null") {
            return Err(self.error("a statement"));
        }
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
        let name = self.name()?;
        let refused = |why| SqlError::Routine { at, why };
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
                let holds = self.expr()?;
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
            Some(self.expr()?)
        };
        let sought = sought.map(|sought| writing.once(sought));
        let mut arms = writing.arms();
        let mut ahead = Ahead::Some;
        self.expect("when")?;
        loop {
            if ahead == Ahead::Some {
                let holds = match &sought {
                    None => self.expr()?,
                    Some(sought) => {
                        let any = self.list(Self::expr)?;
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
                message: self.message(&said, at)?,
                ..Failure::new(RAISED, "", at)
            }
        } else if self.is_word(0, "using") {
            Failure::new(RAISED, RAISED, at)
        } else if self.is_symbol(Symbol::Semicolon) {
            return Err(self.unsupported(Construct::Clause));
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
            failure.state = match state_of(&state) {
                Some(state) => {
                    self.bump();
                    state
                }
                None => self.state(state)?,
            };
            return Ok(());
        }
        let value = made(self.expr()?, &TEXT);
        match option.as_str() {
            "message" => failure.message = value,
            "detail" => failure.detail = Some(value),
            "hint" => failure.hint = Some(value),
            _ => return Err(refused),
        }
        Ok(())
    }

    /// Moves past the text that says this `state`, if it is one.
    fn state(&mut self, state: String) -> Result<String, SqlError> {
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
        let variables = self.received_by(writing, into)?;
        self.next = begun;
        let query = self.query()?;
        if !is_lessened(&query) {
            return Err(SqlError::unsupported(Construct::Clause, query.at));
        }
        writing.fetch(first_of(query), &variables);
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

    /// The variables after the `INTO` that is the token of index `into`, which goes with them.
    fn received_by(&mut self, writing: &Writing, into: usize) -> Result<Vec<Variable>, SqlError> {
        self.next = into;
        self.bump();
        if self.is_word(0, "strict") {
            return Err(self.unsupported(Construct::Clause));
        }
        let variables = self.list(|parser| parser.assigned(writing))?;
        drop(self.tokens.drain(into..self.next));
        Ok(variables)
    }

    /// `SELECT …` after the word `PERFORM` that stands for its `SELECT`: nobody asks what it gives.
    fn performed(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let begun = self.next.saturating_sub(1);
        if let Some(token) = self.tokens.get_mut(begun) {
            token.kind = Kind::Word("select".to_owned());
        }
        self.next = begun;
        let query = self.query()?;
        // All of its rows are asked for what each of them does.
        let does = query.items.iter().any(SelectItem::has_call) && !query.from.is_empty();
        if does || !is_lessened(&query) || query.items.iter().any(|item| item.expr().is_none()) {
            return Err(SqlError::unsupported(Construct::Clause, query.at));
        }
        writing.perform(first_of(query));
        Ok(())
    }

    /// `INSERT …`, `UPDATE …` or `DELETE …`, `RETURNING … INTO name, …` if it returns anything.
    fn changed(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let begun = self.next;
        let at = self.at();
        let mut variables = Vec::new();
        if let Some(returning) = self.place_of("returning", begun) {
            let into = self.place_of("into", returning);
            let into = into.ok_or_else(|| no_destination(at))?;
            variables = self.received_by(writing, into)?;
            self.next = begun;
        }
        let others = std::mem::take(&mut self.mentions.tables);
        let Some(change) = self.change()? else {
            return Err(self.error("a statement"));
        };
        let own = std::mem::replace(&mut self.mentions.tables, others);
        if change.only_adds() {
            writing.add_to(own);
        } else {
            self.mentions.tables.extend(own);
        }
        let asks = self.tokens.iter().any(|token| is_found(&token.kind));
        writing.change(change, &variables, asks.then_some(()), at);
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
