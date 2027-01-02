//! What a function in PL/pgSQL does about errors: `EXCEPTION`, and what it asks of the one that
//! was caught.

use leaph_gql::Value;
use leaph_gql::ast::CmpOp;
use leaph_gql::postgres::Attempted;

use super::writing::{Change, Failure, Nulls, Said, Variable, Writing, any, expr, null, text};
use super::{Kind, NO_HANDLER, Parser, Symbol, TEXT, call};
use crate::error::{Construct, Location, SqlError};
use crate::session::Caught;
use crate::syntax::ast::{Expr, ExprKind, Negation, Operator};
use crate::syntax::lexer::Token;

/// Where the steps of a block end.
const ENDS: &[&str] = &["when", "end"];

/// What `GET DIAGNOSTICS` is of.
enum Asked {
    /// The last statement.
    Last,
    /// The error that was caught, if one was.
    Error(Option<Said>),
}

/// Whether the state of what was `said` is one of those that `caught` names.
fn is_one_of(caught: &[Caught], said: &Said, at: Location) -> Expr {
    let state = || said.read(Attempted::State, at);
    let equals = |left: Expr, said: &str| {
        let (left, right) = (Box::new(left), Box::new(text(said, at)));
        expr(
            ExprKind::Binary(left, Operator::Compare(CmpOp::Eq), right),
            at,
        )
    };
    let all = caught.iter().flat_map(|caught| match caught {
        Caught::Others => {
            let all = Caught::BUT_OTHERS.map(|state| text(state, at)).into();
            let state = Box::new(state());
            vec![expr(ExprKind::InList(state, all, Negation::Negated), at)]
        }
        Caught::States(states) => {
            let each = states.iter().map(|said| match Caught::class_of(said) {
                Some(class) => {
                    let two = expr(ExprKind::Literal(Value::Int32(2)), at);
                    equals(call("left", vec![state(), two], at), class)
                }
                None => equals(state(), said),
            });
            each.collect()
        }
    });
    any(all.collect(), at)
}

impl Parser<'_> {
    /// Whether the block whose steps come next has `EXCEPTION`.
    pub(super) fn is_catching(&self) -> bool {
        let words = self.tokens.iter().skip(self.next);
        let words = words.map(|token| match &token.kind {
            Kind::Word(word) => word.as_str(),
            Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => "",
        });
        let mut within = 0_usize;
        let mut before = "";
        for word in words {
            match word {
                "exception" if within == 0 && before != "raise" => return true,
                "end" if within == 0 => return false,
                "end" => within = within.saturating_sub(1),
                // `END IF` is no other.
                "begin" | "case" | "if" | "loop" if before != "end" => {
                    within = within.saturating_add(1);
                }
                _ => {}
            }
            before = word;
        }
        false
    }

    /// `WHEN error [OR error]… THEN …; …` after `EXCEPTION`, which is `at` this place.
    pub(super) fn handlers(&mut self, writing: &mut Writing, at: Location) -> Result<(), SqlError> {
        let Some((said, passed)) = writing.caught() else {
            return Err(self.error("END"));
        };
        let outside = writing.count();
        let mut hidden = Vec::new();
        for (name, value) in [
            ("sqlstate", Attempted::State),
            ("sqlerrm", Attempted::Message),
        ] {
            let is_it = |token: &Token| matches!(&token.kind, Kind::Word(word) if word == name);
            if !self.tokens.iter().any(is_it) {
                continue;
            }
            let variable = Variable {
                record: None,
                name: name.to_owned(),
                value_type: TEXT,
                change: Change::None,
                nulls: Nulls::Any,
            };
            hidden.extend(writing.declare(variable, said.read(value, at)));
        }
        writing.handle(said.clone());
        let mut arms = writing.arms();
        self.expect("when")?;
        loop {
            let at = self.at();
            let mut caught = vec![self.caught()?];
            while self.eat("or") {
                caught.push(self.caught()?);
            }
            self.expect("then")?;
            let holds = is_one_of(&caught, &said, at);
            let _ahead = self.one_way((writing, &mut arms), holds, ENDS)?;
            if !self.eat("when") {
                break;
            }
        }
        writing.fail_again(&said, at);
        let end = self.at();
        writing.meet(arms, end);
        writing.handled();
        writing.forget(outside, hidden, end);
        writing.resume(passed, end);
        Ok(())
    }

    /// `[CURRENT | STACKED] DIAGNOSTICS variable { = | := } item [, …]` after `GET`.
    pub(super) fn diagnosed(&mut self, writing: &mut Writing) -> Result<(), SqlError> {
        let at = self.at();
        let asked = if self.eat("stacked") {
            Asked::Error(writing.handling().cloned())
        } else {
            let _said = self.eat("current");
            Asked::Last
        };
        self.expect("diagnostics")?;
        if matches!(asked, Asked::Error(None)) {
            let message = "GET STACKED DIAGNOSTICS cannot be used outside an exception handler";
            writing.fail(Failure::new(NO_HANDLER, message, at), at);
        }
        loop {
            let at = self.at();
            let variable = self.assigned(writing)?;
            if !self.at_assignment() {
                return Err(self.error("="));
            }
            let value = self.item(writing, &asked, at)?;
            writing.assign(&variable, value);
            if !self.eat_symbol(Symbol::Comma) {
                return Ok(());
            }
        }
    }

    /// What may be asked of what is `asked`.
    fn item(&mut self, writing: &Writing, asked: &Asked, at: Location) -> Result<Expr, SqlError> {
        let refused = self.unsupported(Construct::Clause);
        let Asked::Error(said) = asked else {
            self.expect("row_count")?;
            return writing.rows(at).ok_or(refused);
        };
        let all = [
            ("returned_sqlstate", Attempted::State),
            ("message_text", Attempted::Message),
            ("pg_exception_detail", Attempted::Detail),
            ("pg_exception_hint", Attempted::Hint),
        ];
        let item = all.into_iter().find(|(item, _)| self.is_word(0, item));
        let (_, field) = item.ok_or(refused)?;
        self.bump();
        let Some(said) = said else {
            return Ok(null(at));
        };
        Ok(call(
            "coalesce",
            vec![said.read(field, at), text("", at)],
            at,
        ))
    }
}
