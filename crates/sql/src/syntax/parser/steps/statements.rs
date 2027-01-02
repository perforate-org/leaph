//! Functions that are several statements of SQL, or one that changes a table.
//!
//! Each is done after the one before it, and the last gives what the function does.

use leaph_gql::ast::ValueType;

use super::writing::{Comes, Receiving, Strict, Variable, Writing, null, read};
use crate::error::{Construct, Location, Misroutine, Misrow, SqlError};
use crate::lower::spelt;
use crate::routine::{RoutineKind, Rows};
use crate::syntax::ast::{Expr, SelectItem};
use crate::syntax::parser::steps::CHANGES;
use crate::syntax::parser::{Kind, Parser, Symbol};
use crate::views::Knowledge;

/// Whether what a statement gives is what the function does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// Another comes after it.
    Before,
    /// It is the last.
    Last,
}

impl Parser<'_> {
    /// `statement; …`, which is all that there is.
    pub(super) fn statements(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        loop {
            while self.eat_symbol(Symbol::Semicolon) {}
            let at = self.at();
            if matches!(self.kind(0), Kind::End) {
                return writing.answer_with(Vec::new(), at);
            }
            let turn = self.turn();
            if turn == Turn::Before || *writing.comes() == Comes::Nothing {
                self.passed(writing)?;
            } else {
                self.answered(writing, at)?;
                let _said = self.eat_symbol(Symbol::Semicolon);
                return Ok(());
            }
            if !matches!(self.kind(0), Kind::End | Kind::Symbol(Symbol::Semicolon)) {
                return Err(self.trailing());
            }
        }
    }

    /// Whether another statement comes after the next.
    fn turn(&self) -> Turn {
        let is_end = |kind: &Kind| matches!(kind, Kind::Symbol(Symbol::Semicolon));
        let rest = self.tokens.iter().skip(self.next).map(|token| &token.kind);
        let mut after = rest.skip_while(|kind| !is_end(kind));
        let next = after.find(|kind| !is_end(kind));
        if next.is_some_and(|kind| *kind != Kind::End) {
            Turn::Before
        } else {
            Turn::Last
        }
    }

    /// A statement whose rows nobody asks for.
    fn passed(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        if self.at_query() {
            let query = self.query()?;
            Self::done(writing, query)
        } else if self.is_any(CHANGES) {
            self.one_change(writing, (&[], Strict::Any))
        } else if self.is_word(0, "call") {
            self.calls(writing)
        } else {
            Err(self.not_done())
        }
    }

    /// `CALL procedure(value, …)`, which is to give nothing: there is no variable to have that.
    fn calls(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let refused = self.unsupported(Construct::Function);
        let called = self.procedure()?;
        if called.ways.is_empty() && self.views.knowledge() == Knowledge::Nothing {
            return Ok(());
        }
        if !called.ways.is_empty() && !called.gives_nothing() {
            return Err(refused);
        }
        Self::done(writing, Self::query_of(called))
    }

    /// Why the statement that comes next is none of a function.
    fn not_done(&mut self) -> SqlError {
        let refused = self.unsupported(Construct::Function);
        match self.statement() {
            Err(why @ SqlError::Syntax { .. }) => why,
            Ok(_) | Err(_) => refused,
        }
    }

    /// The last statement, `at` this place, whose rows are what the function gives.
    fn answered(&mut self, writing: &mut Writing, at: Location) -> Result<(), SqlError> {
        let (types, rows) = writing.wants();
        if rows == Rows::All {
            if !self.at_query() {
                return Err(self.not_done());
            }
            let mut query = self.query()?;
            writing.call_in_query(&mut query)?;
            writing.give_query(at, query);
            return Ok(());
        }
        let variables: Vec<_> = (0_usize..)
            .zip(types)
            .map(|(place, of)| Variable::own(format!("\u{1}answer{place}"), of))
            .collect();
        for one in &variables {
            let _none = writing.declare(one.clone(), null(at));
        }
        if self.at_query() {
            let mut query = self.query()?;
            fit(writing, query.items.iter().map(SelectItem::expr), at)?;
            writing.call_in_query(&mut query)?;
            let by = Receiving::Each(variables.clone());
            Self::received(writing, query, (&by, Strict::Any))?;
        } else if self.is_any(CHANGES) {
            if self.place_of("returning", self.next).is_none() {
                let why = Misroutine::Final {
                    declared: writing.declared(),
                };
                return Err(SqlError::Routine { at, why });
            }
            self.one_change(writing, (&variables, Strict::Any))?;
        } else {
            return Err(self.not_done());
        }
        let values = variables.iter().map(|one| read(&one.name, at));
        writing.answer_with(values.collect(), at)
    }
}

/// Refuses `items` if they are not as many as the function that is `writing` gives.
fn fit<'e>(
    writing: &Writing,
    items: impl Iterator<Item = Option<&'e Expr>>,
    at: Location,
) -> Result<(), SqlError> {
    let Some(items) = items.collect::<Option<Vec<_>>>() else {
        return Ok(());
    };
    let (types, _) = writing.wants();
    if items.len() == types.len() {
        return Ok(());
    }
    let declared = writing.declared();
    let why = if writing.gives_value() {
        Misroutine::Returned { declared, of: None }
    } else if items.len() > types.len() {
        let why = Misrow::Many;
        Misroutine::Row { declared, why }
    } else {
        let why = Misrow::Few;
        Misroutine::Row { declared, why }
    };
    Err(SqlError::Routine { at, why })
}

impl Writing {
    /// The types of what it gives, and how many rows of that.
    fn wants(&self) -> (Vec<ValueType>, Rows) {
        match self.gives() {
            Some(gives) => {
                let types = gives.columns().iter().map(|(_, of)| of.clone());
                (types.collect(), gives.rows())
            }
            None => (vec![self.returns().clone()], Rows::First),
        }
    }

    /// The name of the type that it says it returns.
    fn declared(&self) -> String {
        if self.gives_value() {
            spelt(self.returns())
        } else {
            "record".to_owned()
        }
    }

    /// Whether it gives a value and no row: what a procedure gives is a row, also where that is of
    /// one value.
    fn gives_value(&self) -> bool {
        self.gives().is_none() && self.kind() == RoutineKind::Function
    }
}
