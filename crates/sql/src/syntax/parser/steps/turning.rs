//! Loops in PL/pgSQL, and what goes out of them.
//!
//! A loop is one step: those within it, which are taken again for as long as a name says so. Its
//! path begins anew with each turn, so what goes out of it says so in names that it carries on, and
//! the path after it is what these say.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, CmpOp, ValueType};

use super::writing::{
    Change, Columns, Failure, Hidden, Leap, Nulls, Receiving, Variable, Writing, expr, made, null,
    read,
};
use super::{Kind, Parser, Symbol, call, is_found};
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Misroutine, SqlError};
use crate::syntax::ast::{Expr, ExprKind, Negation, Operator};

/// `<<`, before the name of a loop or a block, which an expression has for what shifts bits.
const BEFORE: Symbol = Symbol::Infix("int8shl");

/// `>>`, after it.
const AFTER: Symbol = Symbol::Infix("int8shr");

/// Which way a loop counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Up,
    /// `REVERSE`
    Down,
}

/// The names of the number that a loop has reached, the last that it may and how far it goes at
/// once.
struct Count {
    counter: String,
    last: String,
    by: String,
    way: Way,
}

/// `left operator right`
fn binary(left: Expr, operator: Operator, right: Expr) -> Expr {
    let at = left.at;
    expr(
        ExprKind::Binary(Box::new(left), operator, Box::new(right)),
        at,
    )
}

/// The number `value`, of eight bytes.
const fn number(value: i64, at: Location) -> Expr {
    expr(ExprKind::Literal(Value::Int64(value)), at)
}

fn eight_bytes() -> ValueType {
    ColumnType::Int8.value_type()
}

impl Count {
    /// Whether the first number is one that the loop has.
    fn first(&self, at: Location) -> Expr {
        let within = match self.way {
            Way::Up => CmpOp::Le,
            Way::Down => CmpOp::Ge,
        };
        let within = Operator::Compare(within);
        binary(read(&self.counter, at), within, read(&self.last, at))
    }

    /// Goes on with the next number, if the loop has that.
    fn go_on(&self, writing: &mut Writing, at: Location) {
        // The last is so far from the ends of what eight bytes hold that nothing goes past them.
        let (within, back, on) = match self.way {
            Way::Up => (CmpOp::Le, BinaryOp::Sub, BinaryOp::Add),
            Way::Down => (CmpOp::Ge, BinaryOp::Add, BinaryOp::Sub),
        };
        let (back, on) = (Operator::Arithmetic(back), Operator::Arithmetic(on));
        let counter = || read(&self.counter, at);
        let least = binary(read(&self.last, at), back, read(&self.by, at));
        let more = binary(counter(), Operator::Compare(within), least);
        writing.count_on(
            &self.counter,
            more,
            binary(counter(), on, read(&self.by, at)),
        );
    }
}

impl Parser<'_> {
    /// Whether `<<name>>` comes next.
    pub(super) fn at_label(&self) -> bool {
        self.is_symbol(BEFORE)
    }

    /// `<<name>>`, if it comes next.
    pub(super) fn label_before(&mut self) -> Result<Option<String>, SqlError> {
        if !self.at_label() {
            return Ok(None);
        }
        self.bump();
        let name = self.label()?;
        self.expect_symbol(AFTER, ">>")?;
        Ok(Some(name))
    }

    /// `[name]` after the `END` of what is called `label`.
    pub(super) fn end_label(&mut self, label: Option<&String>) -> Result<(), SqlError> {
        let is_name = matches!(self.kind(0), Kind::Word(_) | Kind::Quoted(_));
        if !is_name || self.is_any(&["case", "if", "loop"]) {
            return Ok(());
        }
        let at = self.at();
        let said = self.label()?;
        if label == Some(&said) {
            return Ok(());
        }
        let label = label.cloned();
        let why = Misroutine::EndLabel { label, said };
        Err(SqlError::Routine { at, why })
    }

    /// What is called `label`: a loop or a block.
    pub(super) fn labelled(
        &mut self,
        writing: &mut Writing,
        label: Option<&String>,
    ) -> Result<(), SqlError> {
        let at = self.at();
        if self.is_any(&["begin", "declare"]) {
            return self.deeper(|parser| parser.steps_of_block(writing, label));
        }
        let yes = || expr(ExprKind::Literal(Value::Bool(true)), at);
        if self.eat("loop") {
            writing.turn(label.cloned(), yes());
            self.turns(writing)?;
        } else if self.eat("while") {
            writing.turn(label.cloned(), yes());
            let holds = self.valued(writing)?;
            self.expect("loop")?;
            writing.turn_while(holds);
            self.turns(writing)?;
        } else if self.eat("for") {
            return self.each_of(writing, label);
        } else if self.eat("foreach") {
            return self.each_entry(writing, label);
        } else {
            return Err(self.error("a loop or a block"));
        }
        self.end_label(label)?;
        writing.turned(at);
        Ok(())
    }

    /// `step; … END LOOP`
    fn turns(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        self.deeper(|parser| parser.steps_up_to(writing, &["end"]))?;
        self.expect("end")?;
        self.expect("loop")
    }

    /// `name IN …` after `FOR`.
    fn each_of(&mut self, writing: &mut Writing, label: Option<&String>) -> Result<(), SqlError> {
        let begun = self.next;
        let ahead = self.place_of("in", begun);
        let ahead = ahead.ok_or_else(|| self.error("IN"))?;
        let refused = self.unsupported(Construct::Statement);
        let end = self.place_of("loop", ahead).ok_or(refused)?;
        let is_counted = self.tokens.get(ahead..end).is_some_and(|tokens| {
            let mut tokens = tokens.iter();
            tokens.any(|token| token.kind == Kind::Symbol(Symbol::DotDot))
        });
        if is_counted {
            return self.each_number(writing, label);
        }
        let by = self.receiving(writing)?;
        self.expect("in")?;
        if !self.is_any(&["select", "with", "values"]) && !self.is_symbol(Symbol::Open) {
            // A cursor, or `EXECUTE`.
            return Err(self.unsupported(Construct::Statement));
        }
        if let Some(token) = self.tokens.get_mut(end) {
            // It could be what a table is called.
            token.kind = Kind::Symbol(Symbol::Semicolon);
        }
        let mut query = self.query()?;
        writing.call_in_query(&mut query)?;
        let at = query.at;
        self.expect_symbol(Symbol::Semicolon, "LOOP")?;
        let rows = writing.collect(query);
        let count = call("cardinality", vec![read(&rows, at)], at);
        let count = Self::places(writing, count);
        let counter = count.counter.clone();
        let first = self.entries(writing, label, &count, at, |writing, place| {
            writing.take(&by, &rows, place);
            Vec::new()
        })?;
        match &by {
            // It stays what the last turn had.
            Receiving::Row(_) => writing.take(&by, &rows, read(&counter, at)),
            Receiving::Each(variables) => writing.keep_where(&first, variables, at),
        }
        Ok(())
    }

    /// What has a row: the names before the `IN` of a loop that goes through several, or after
    /// `INTO`.
    pub(super) fn receiving(&mut self, writing: &Writing) -> Result<Receiving, SqlError> {
        if let Kind::Word(name) | Kind::Quoted(name) = self.kind(0)
            && !matches!(self.kind(1), Kind::Symbol(Symbol::Dot))
            && let Some(columns) = writing.row(name)
        {
            let by = match columns {
                Columns::Known(columns) => Receiving::Each(columns.clone()),
                Columns::Given(_) => Receiving::Row(name.clone()),
            };
            self.bump();
            return Ok(by);
        }
        let at = self.at();
        if let Kind::Word(name) | Kind::Quoted(name) = self.kind(0)
            && self.is_word(1, "in")
            && writing.variable(name).is_none()
        {
            let why = Misroutine::NoRow;
            return Err(SqlError::Routine { at, why });
        }
        let variables = self.list(|parser| parser.assigned(writing))?;
        Ok(Receiving::Each(variables))
    }

    /// `name [, …] IN ARRAY value LOOP …` after `FOREACH`.
    fn each_entry(
        &mut self,
        writing: &mut Writing,
        label: Option<&String>,
    ) -> Result<(), SqlError> {
        let variables = self.list(|parser| parser.assigned(writing))?;
        let [variable] = variables.as_slice() else {
            return Err(self.unsupported(Construct::Clause));
        };
        if self.is_word(0, "slice") {
            return Err(self.unsupported(Construct::Clause));
        }
        self.expect("in")?;
        self.expect("array")?;
        let at = self.at();
        let array = self.valued(writing)?;
        self.expect("loop")?;
        let array = writing.once(array);
        let missing = ExprKind::IsNull(Box::new(read(&array, at)), Negation::Plain);
        let message = "FOREACH expression must not be null";
        writing.fail_where(expr(missing, at), Failure::new("22004", message, at));
        let depth = call("array_ndims", vec![read(&array, at)], at);
        let deep = binary(depth, Operator::Compare(CmpOp::Gt), number(1, at));
        let message = "FOREACH over an array of arrays is not supported yet";
        writing.fail_where(deep, Failure::new("0A000", message, at));
        let count = call("cardinality", vec![read(&array, at)], at);
        let count = Self::places(writing, count);
        self.entries(writing, label, &count, at, |writing, place| {
            let place = made(place, &ColumnType::Int4.value_type());
            let (array, place) = (Box::new(read(&array, at)), Box::new(place));
            writing.assign(variable, expr(ExprKind::Element(array, place), at));
            Vec::new()
        })?;
        Ok(())
    }

    /// The count of the places from 1 to `last`.
    fn places(writing: &mut Writing, last: Expr) -> Count {
        let at = last.at;
        let last = writing.here(made(last, &eight_bytes()), null(at));
        let last = writing.named(last, Some(eight_bytes()));
        Count {
            counter: writing.named(number(1, at), Some(eight_bytes())),
            last,
            by: writing.named(number(1, at), Some(eight_bytes())),
            way: Way::Up,
        }
    }

    /// The turns of a loop called `label` after its `LOOP`, one for each number of `count`, each of
    /// which begins with what `begin` makes of the number, and gives what it hides: the name of
    /// whether there was any.
    fn entries(
        &mut self,
        writing: &mut Writing,
        label: Option<&String>,
        count: &Count,
        at: Location,
        begin: impl FnOnce(&mut Writing, Expr) -> Vec<Hidden>,
    ) -> Result<String, SqlError> {
        let first = writing.once(count.first(at));
        writing.turn(label.cloned(), read(&first, at));
        let outside = writing.count();
        let hidden = begin(writing, read(&count.counter, at));
        self.turns(writing)?;
        self.end_label(label)?;
        writing.forget(outside, hidden, at);
        writing.turn_over();
        count.go_on(writing, at);
        writing.turned(at);
        if self.tokens.iter().any(|token| is_found(&token.kind)) {
            writing.find(read(&first, at));
        }
        Ok(first)
    }

    /// `name IN [REVERSE] from .. to [BY by] LOOP …` after `FOR`.
    fn each_number(
        &mut self,
        writing: &mut Writing,
        label: Option<&String>,
    ) -> Result<(), SqlError> {
        let at = self.at();
        let name = self.name()?;
        self.expect("in")?;
        let way = if self.eat("reverse") {
            Way::Down
        } else {
            Way::Up
        };
        let from = self.valued(writing)?;
        let from = Self::bound(writing, from, "lower bound");
        self.expect_symbol(Symbol::DotDot, "..")?;
        let last = self.valued(writing)?;
        let last = Self::bound(writing, last, "upper bound");
        let by = if self.eat("by") {
            let by = self.valued(writing)?;
            let by = Self::bound(writing, by, "BY value");
            let none = Operator::Compare(CmpOp::Le);
            let none = binary(read(&by, at), none, number(0, at));
            let message = "BY value of FOR loop must be greater than zero";
            writing.fail_where(none, Failure::new("22023", message, at));
            by
        } else {
            writing.named(number(1, at), Some(eight_bytes()))
        };
        self.expect("loop")?;
        let count = Count {
            counter: from,
            last,
            by,
            way,
        };
        let variable = Variable {
            record: None,
            name,
            value_type: ColumnType::Int4.value_type(),
            change: Change::Any,
            nulls: Nulls::Any,
        };
        self.entries(writing, label, &count, at, |writing, number| {
            writing.declare(variable, number).into_iter().collect()
        })?;
        Ok(())
    }

    /// The name of `value`, the one that is called `what` of a loop that counts, which may not be
    /// null.
    fn bound(writing: &mut Writing, value: Expr, what: &str) -> String {
        let at = value.at;
        if let ExprKind::Literal(Value::Int64(told)) = value.kind
            && i32::try_from(told).is_ok()
        {
            return writing.named(value, Some(eight_bytes()));
        }
        let value = made(value, &ColumnType::Int4.value_type());
        let value = writing.tried(made(value, &eight_bytes()), Some(eight_bytes()));
        let value = writing.here(value, null(at));
        let name = writing.named(value, Some(eight_bytes()));
        let missing = ExprKind::IsNull(Box::new(read(&name, at)), Negation::Plain);
        let message = format!("{what} of FOR loop cannot be null");
        writing.fail_where(expr(missing, at), Failure::new("22004", &message, at));
        name
    }

    /// `[label] [WHEN condition]` after `EXIT` or `CONTINUE`, which is `at` this place.
    pub(super) fn leap(
        &mut self,
        writing: &mut Writing,
        leap: Leap,
        at: Location,
    ) -> Result<(), SqlError> {
        let label = if self.is_word(0, "when") || self.is_symbol(Symbol::Semicolon) {
            (None, at)
        } else {
            let at = self.at();
            (Some(self.label()?), at)
        };
        if self.eat("when") {
            let holds = self.valued(writing)?;
            return writing.leap_where(leap, label, holds);
        }
        writing.leap(leap, label)
    }
}
