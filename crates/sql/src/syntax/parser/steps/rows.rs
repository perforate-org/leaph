//! What a function in PL/pgSQL gives that gives rows: `RETURN NEXT`, `RETURN QUERY` and `RETURN`.

use leaph_gql::Value;

use super::writing::{Gives, Of, Writing, null, read, yes};
use crate::error::{Construct, Giver, Location, Misroutine, SqlError};
use crate::routine::Rows;
use crate::syntax::ast::{Expr, ExprKind, Yield};
use crate::syntax::parser::{Kind, Parser, Symbol};
use crate::views::Knowledge;

impl Parser<'_> {
    /// What comes after a `RETURN` `at` this place that gives rows or ends what does, if it is one
    /// of those.
    pub(super) fn returned_rows(
        &mut self,
        writing: &mut Writing,
        at: Location,
    ) -> Result<bool, SqlError> {
        let here = self.at();
        let refused = |why| Err(SqlError::Routine { at: here, why });
        let by = if self.is_word(0, "next") {
            Giver::Next
        } else if self.is_word(0, "query") {
            Giver::Query
        } else {
            Giver::Return
        };
        let Some((of, rows)) = writing.gives().map(|gives| (gives.of(), gives.rows())) else {
            return if by == Giver::Return {
                Ok(false)
            } else if writing.is_reacting() {
                Err(self.unsupported(Construct::Trigger))
            } else {
                Err(SqlError::Routine {
                    at,
                    why: Misroutine::NoSet(by),
                })
            };
        };
        let is_last =
            |parser: &Self, place| matches!(parser.kind(place), Kind::Symbol(Symbol::Semicolon));
        if (by, of, rows) == (Giver::Return, Of::Variables, Rows::First) {
            self.returned(writing, at)?;
            return Ok(true);
        }
        match (by, rows) {
            (Giver::Return, Rows::All) if is_last(self, 0) => writing.end(yes(at)),
            (Giver::Return, Rows::All) => return refused(Misroutine::Set),
            (Giver::Return, Rows::First) => {
                self.returned_row(writing, (by, at), of)?;
                writing.end(yes(at));
            }
            (_, Rows::First) => {
                let why = Misroutine::NoSet(by);
                return Err(SqlError::Routine { at, why });
            }
            (Giver::Next, Rows::All) => {
                self.bump();
                self.returned_row(writing, (by, at), of)?;
            }
            (Giver::Query, Rows::All) => {
                self.bump();
                if self.is_word(0, "execute") {
                    return Err(self.unsupported(Construct::Statement));
                }
                let mut query = self.query()?;
                writing.call_in_query(&mut query)?;
                writing.give_query(at, query);
            }
        }
        Ok(true)
    }

    /// One row, which is the variables that are its columns or what is said.
    fn returned_row(
        &mut self,
        writing: &mut Writing,
        by: (Giver, Location),
        of: Of,
    ) -> Result<(), SqlError> {
        let at = self.at();
        let is_last = |place| matches!(self.kind(place), Kind::Symbol(Symbol::Semicolon));
        let (is_none, is_word) = (is_last(0), is_last(1));
        if of == Of::Variables {
            if !is_none {
                let why = Misroutine::Told;
                return Err(SqlError::Routine { at, why });
            }
            if writing.is_out_hidden() {
                // What it comes to is not what the name stands for here.
                return Err(self.unsupported(Construct::Function));
            }
            let values = columns_of(writing, |name| read(name, at));
            writing.give_values(by, values);
            return Ok(());
        }
        if is_none {
            return Err(self.error("an expression"));
        }
        if of == Of::Values {
            let value = self.valued(writing)?;
            writing.give_values(by, vec![value]);
            return Ok(());
        }
        if is_word
            && let Kind::Word(name) | Kind::Quoted(name) = self.kind(0)
            && writing.row(name).is_some()
        {
            let record = Yield::Record(name.clone());
            self.bump();
            writing.give_by(by, record);
            return Ok(());
        }
        let refused = self.unsupported(Construct::Clause);
        let value = self.valued(writing)?;
        // Before the tables are known, a variable that is a row of one is not seen to be.
        let is_unknown = self.views.knowledge() == Knowledge::Nothing;
        if is_unknown || matches!(value.kind, ExprKind::Literal(Value::Null)) {
            let values = columns_of(writing, |_| null(at));
            writing.give_values(by, values);
            return Ok(());
        }
        let is_name = is_word && matches!(value.kind, ExprKind::Column { .. });
        Err(if is_name || matches!(value.kind, ExprKind::Literal(_)) {
            let why = Misroutine::NoComposite;
            SqlError::Routine { at, why }
        } else {
            refused
        })
    }
}

/// What `value` has for the name of each column of the rows that a function gives.
fn columns_of(writing: &Writing, value: impl Fn(&str) -> Expr) -> Vec<Expr> {
    let columns = writing.gives().map(Gives::columns);
    let columns = columns.into_iter().flatten();
    columns.map(|(name, _)| value(name)).collect()
}
