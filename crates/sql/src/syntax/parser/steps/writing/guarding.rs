//! What a block with `EXCEPTION` is made: no error leaves it on the way.
//!
//! Within it, each value that may turn out to be none is computed as `attempt(value)`, which comes
//! to the value or to what is told of the error. The path ends where it is an error, as it does at
//! `RAISE`, and what came is what a name of the block has from there on. Where it ended so is where
//! the steps after `EXCEPTION` begin. So the variables are there what they were when it failed, as
//! in PostgreSQL.

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::chain::balanced;
use leaph_gql::postgres::Attempted;

use super::super::TEXT;
use super::{Around, Failure, Path, Use, Writing, expr, made, no, null, read, yes};
use crate::catalog::ColumnType;
use crate::error::Location;
use crate::syntax::ast::{Expr, ExprKind, Negation, Operator, Step, Type};

/// The name of what is told of an error.
#[derive(Clone)]
pub(in super::super) struct Said(String);

impl Said {
    /// What it has as this `field`.
    pub(in super::super) fn read(&self, field: Attempted, at: Location) -> Expr {
        told(&self.0, field, at)
    }
}

/// What the name `came` has as this `field`.
fn told(came: &str, field: Attempted, at: Location) -> Expr {
    expr(ExprKind::Told(came.to_owned(), field), at)
}

/// A block with `EXCEPTION` whose steps before that are read.
pub(super) struct Guard {
    /// The name of whether the path ended with an error.
    failed: String,
    said: Said,
    use_of: Use,
}

/// Where a block has been left without an error.
pub(in super::super) struct Passed(Path);

/// Whether `value` is one wherever it is computed: no error comes of it.
fn is_safe(value: &Expr) -> bool {
    let is_text = |value: &Expr| matches!(value.bare().kind, ExprKind::Literal(Value::Text(_)));
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "any other may be of what it makes nothing of"
    )]
    match &value.kind {
        ExprKind::Literal(_) | ExprKind::Column { .. } | ExprKind::Told(..) => true,
        ExprKind::Paren(inner) | ExprKind::Not(inner) | ExprKind::IsNull(inner, _) => {
            is_safe(inner)
        }
        ExprKind::Binary(left, Operator::And | Operator::Or, right) => {
            is_safe(left) && is_safe(right)
        }
        // A text may be to say a value of the type of the other.
        ExprKind::Binary(left, Operator::Compare(_), right) => [left, right]
            .iter()
            .all(|one| is_safe(one) && !is_text(one)),
        ExprKind::Case {
            operand: None,
            whens,
            otherwise,
        } => {
            let whens = whens.iter().flat_map(|when| [&when.test, &when.result]);
            whens.chain(otherwise.as_deref()).all(is_safe)
        }
        // Everything has a text.
        ExprKind::Cast(inner, Type::Value(target)) => *target == TEXT && is_safe(inner),
        _ => false,
    }
}

impl Writing {
    /// Begins the steps of a block whose errors are caught, which is `at` this place.
    pub(in super::super) fn guard(&mut self, at: Location) {
        let failed = self.named(no(at), Some(ColumnType::Truth.value_type()));
        let said = Said(self.named(null(at), None));
        self.around.push(Around::Guarded(Guard {
            failed,
            said,
            use_of: Use::None,
        }));
    }

    /// Comes to the end of these steps, and goes where they failed: what is given is what is told
    /// of the error there, and where they did not.
    pub(in super::super) fn caught(&mut self) -> Option<(Said, Passed)> {
        let Some(Around::Guarded(guard)) = self.around.pop() else {
            return None;
        };
        let failed = match guard.use_of {
            Use::Some => Path::Where(guard.failed),
            Use::None => Path::Never,
        };
        let passed = std::mem::replace(&mut self.path, failed);
        Some((guard.said, Passed(passed)))
    }

    /// Goes on both from here and from where the block was left without an error.
    pub(in super::super) fn resume(&mut self, Passed(passed): Passed, at: Location) {
        let path = std::mem::replace(&mut self.path, Path::Never);
        self.path = self.joined(vec![passed, path], at);
    }

    /// Whether an error is caught here.
    pub(in super::super) fn is_guarded(&self) -> bool {
        let mut around = self.around.iter();
        around.any(|around| matches!(around, Around::Guarded(_)))
    }

    /// Ends the path with the error that `came` tells of, if it is caught here.
    fn catch(&mut self, came: Expr, at: Location) {
        let is_guard = |around: &Around| matches!(around, Around::Guarded(_));
        let place = self.around.iter().rposition(is_guard);
        let Some(place) = place.filter(|_| self.path != Path::Never) else {
            return;
        };
        let Some(Around::Guarded(guard)) = self.around.get_mut(place) else {
            return;
        };
        guard.use_of = Use::Some;
        let (failed, Said(said)) = (guard.failed.clone(), guard.said.clone());
        let came = self.here(came, read(&said, at));
        self.put(&said, None, came);
        self.flag(&failed, yes, at);
        self.go_out(place.saturating_add(1), at);
        self.path = Path::Never;
    }

    /// Ends the path with what nobody catches, of which this is `said`.
    fn raise(&mut self, said: [Expr; 4], at: Location) {
        let raised = expr(ExprKind::Raise(Box::new(said)), at);
        self.stop(made(raised, &self.returns));
    }

    /// Ends the path with `failure`.
    pub(in super::super) fn fail(&mut self, failure: Failure, at: Location) {
        let said = failure.said(at);
        if !self.is_guarded() {
            self.raise(said, at);
            return;
        }
        // What is to be said may fail itself, which is caught as well then.
        let raised = expr(ExprKind::Raise(Box::new(said)), at);
        self.catch(expr(ExprKind::Attempt(Box::new(raised)), at), at);
    }

    /// Fails again with what was `said`.
    pub(in super::super) fn fail_again(&mut self, said: &Said, at: Location) {
        if self.is_guarded() {
            self.catch(read(&said.0, at), at);
            return;
        }
        let all = [
            Attempted::State,
            Attempted::Message,
            Attempted::Detail,
            Attempted::Hint,
        ];
        self.raise(all.map(|field| said.read(field, at)), at);
    }

    /// Whether `value` is a cast that leaves what it is of as it is.
    fn is_as_it_was(&self, value: &Expr) -> bool {
        let ExprKind::Cast(inner, Type::Value(target)) = &value.kind else {
            return false;
        };
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "any other may be of another type"
        )]
        match &inner.kind {
            ExprKind::Literal(Value::Null) => true,
            ExprKind::Literal(Value::Int64(number)) => {
                let is_four = *target == ColumnType::Int4.value_type();
                let is_eight = *target == ColumnType::Int8.value_type();
                is_eight || is_four && i32::try_from(*number).is_ok()
            }
            ExprKind::Column {
                table: None,
                column,
            } => {
                let own = self.variable(&column.folded);
                own.is_some_and(|own| own.value_type == *target)
            }
            _ => false,
        }
    }

    /// `value`, of this type if that is said, where an error that comes of it is caught: the path
    /// ends there.
    pub(in super::super) fn tried(&mut self, value: Expr, value_type: Option<ValueType>) -> Expr {
        let is_tried = self.path != Path::Never && self.is_guarded();
        if !is_tried || is_safe(&value) || self.is_as_it_was(&value) {
            return value;
        }
        let at = value.at;
        let value = self.here(value, null(at));
        let (own, came) = (self.name(), self.name());
        self.steps.push(Step::Attempt {
            came: came.clone(),
            name: own.clone(),
            value_type,
            value,
        });
        let state = Box::new(told(&came, Attempted::State, at));
        let rest = self.part(expr(ExprKind::IsNull(state, Negation::Negated), at));
        self.catch(read(&came, at), at);
        self.path = rest;
        read(&own, at)
    }
}

/// Whether any of `all` holds.
pub(in super::super) fn any(all: Vec<Expr>, at: Location) -> Expr {
    let any = balanced(all, |left, right| {
        let (left, right) = (Box::new(left), Box::new(right));
        expr(ExprKind::Binary(left, Operator::Or, right), at)
    });
    any.unwrap_or_else(|| no(at))
}
