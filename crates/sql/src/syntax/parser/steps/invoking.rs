//! `CALL` as a step of PL/pgSQL.

use leaph_gql::ast::ValueType;

use super::is_found;
use super::writing::{FOUND, Receiving, Strict, Variable, Writing, null, read};
use crate::catalog::ColumnType;
use crate::error::{Location, Misroutine, SqlError};
use crate::routine::{Passing, Row};
use crate::syntax::ast::{Called, ExprKind};
use crate::syntax::lexer::Token;
use crate::syntax::parser::{Kind, Parser, Symbol};
use crate::views::Knowledge;

impl Parser<'_> {
    /// `CALL procedure(value, …)`, where the variables in the places of what the procedure gives
    /// have that from then on. Whether a query found anything is as it was.
    pub(super) fn invoked_in(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let asks = self.tokens.iter().any(|token| is_found(&token.kind));
        let found = asks.then(|| {
            let truth = ColumnType::Truth.value_type();
            writing.named(read(FOUND, self.at()), Some(truth))
        });
        self.called_in(writing)?;
        if let Some(found) = found {
            writing.find(read(&found, self.at()));
        }
        Ok(())
    }

    /// The same, which says that it found something if the procedure gives anything.
    fn called_in(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let begun = self.next;
        let rest = self.tokens.iter().skip(begun);
        let is_end = |token: &&Token| !matches!(token.kind, Kind::Symbol(Symbol::Semicolon));
        let tokens: Vec<_> = rest.take_while(is_end).cloned().collect();
        let called = self.procedure()?;
        if called.ways.is_empty() && self.views.knowledge() == Knowledge::Nothing {
            return Ok(());
        }
        let after = self.next;
        let Some(places) = given_back(&called) else {
            return Self::done(writing, Self::query_of(called));
        };
        for (token, own) in self.tokens.iter_mut().skip(begun).zip(tokens) {
            *token = own;
        }
        let mut variables: Vec<Variable> = Vec::new();
        let mut fields = Vec::new();
        for Given { name, of, at } in places {
            let here = at.and_then(|at| {
                let mut tokens = self.tokens.iter().skip(begun);
                let place = tokens.position(|token| token.at == at)?;
                place.checked_add(begun)
            });
            let Some(here) = here else {
                let (at, why) = (called.function.at, Misroutine::Unwritable(name));
                return Err(SqlError::Routine { at, why });
            };
            self.next = here;
            let Some((record, field)) = self.field_given(writing)? else {
                variables.push(self.assigned(writing)?);
                continue;
            };
            let at = called.function.at;
            let own = Variable::own(format!("\u{1}given{}", fields.len()), of);
            let _other = writing.declare(own.clone(), null(at));
            fields.push((record, field, read(&own.name, at)));
            variables.push(own);
        }
        self.next = after;
        let mut query = Self::query_of(called);
        writing.call_in_query(&mut query)?;
        let by = Receiving::Each(variables);
        Self::received(writing, query, (&by, Strict::Any))?;
        for (record, field, value) in fields {
            writing.assign_field(record, field, value);
        }
        Ok(())
    }
}

/// What a procedure gives.
struct Given {
    name: String,
    of: ValueType,
    /// Where the variable is that is to have it, if there is one.
    at: Option<Location>,
}

/// Each value that the procedure of `called` gives: nothing if it gives none.
fn given_back(called: &Called) -> Option<Vec<Given>> {
    let way = called.ways.first()?;
    if *way.routine.returns().row() == Row::Void {
        return None;
    }
    let args: Vec<_> = called.function.exprs().collect();
    let places = way.routine.places();
    let given = places.iter().filter(|place| place.passing != Passing::In);
    let given = given.zip(&way.outs).map(|(place, argument)| {
        let argument = argument.and_then(|argument| args.get(argument));
        let variable = argument.filter(|one| matches!(one.kind, ExprKind::Column { .. }));
        let name = place.name.unwrap_or_default().to_owned();
        Given {
            name,
            of: place.value_type.clone(),
            at: variable.map(|variable| variable.at),
        }
    });
    Some(given.collect())
}
