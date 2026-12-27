//! What is made of the values of an enumerated type by its order.

use leaph_gql::Value;
use leaph_gql::ast::{Enumeration, Expr, ExprKind, ValueType};
use leaph_gql::postgres::PostgresFunction;

use super::expr::Scope;
use super::function::{EXTREMES, array_of, call};
use crate::error::{Construct, SqlError};
use crate::label::{all, place, within};
use crate::syntax::ast as sql;

/// A function of an enumerated type, of which its argument says no more.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OfType {
    /// `enum_first(value)`: the least label.
    First,
    /// `enum_last(value)`: the greatest.
    Last,
    /// `enum_range(value)`: all of them; `enum_range(first, last)`: those from one to another, or
    /// from or to the end where one is NULL.
    Range,
}

impl OfType {
    /// The one called `name` (already folded).
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "enum_first" => Self::First,
            "enum_last" => Self::Last,
            "enum_range" => Self::Range,
            _ => return None,
        })
    }

    /// The type of what it gives of what is of the type `declared`.
    pub(super) fn given(self, declared: ValueType) -> ValueType {
        match self {
            Self::First | Self::Last => declared,
            Self::Range => array_of(declared),
        }
    }
}

impl Scope<'_> {
    /// `of_type` of what `function`, which `call` is of, has as its arguments.
    pub(super) fn labels(
        self,
        of_type: OfType,
        function: &sql::Function,
        at: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, at.at);
        let args = function.args.iter().map(|arg| match arg {
            sql::Argument::Value(value) => Ok(value),
            sql::Argument::Star => Err(refused()),
        });
        let args = args.collect::<Result<Vec<_>, _>>()?;
        let declared = args.iter().find_map(|arg| self.type_of(arg));
        let Some(ValueType::Enumerated(of)) = declared else {
            return Err(refused());
        };
        let label = |label: Option<&String>| {
            ExprKind::Literal(label.map_or(Value::Null, |label| Value::Text(label.clone())))
        };
        let count = i64::try_from(of.labels().len()).map_err(|_| refused())?;
        Ok(match (of_type, args.as_slice()) {
            (OfType::First, [_]) => label(of.labels().first()),
            (OfType::Last, [_]) => label(of.labels().last()),
            (OfType::Range, [_]) => all(&of).kind,
            (OfType::Range, [first, last]) => {
                let end = |arg, none| {
                    let place = place(self.expr(arg)?, &of);
                    let none = Expr::new(ExprKind::Literal(Value::Int64(none)));
                    Ok::<_, SqlError>(Expr::new(ExprKind::Coalesce(vec![place, none])))
                };
                let ends = vec![all(&of), end(first, 1)?, end(last, count)?];
                call(PostgresFunction::Slice.name(), ends)
            }
            _ => return Err(refused()),
        })
    }

    /// Refuses `sql` where it is a label, whose place among others is not that of its text.
    pub(super) fn refuse_labels(self, sql: &sql::Expr) -> Result<(), SqlError> {
        if self
            .type_of(sql)
            .as_ref()
            .is_some_and(|of| within(of).is_some())
        {
            return Err(SqlError::unsupported(Construct::Expression, sql.at));
        }
        Ok(())
    }

    /// The enumerated type of the values of which `function` gives the least or the greatest: it is
    /// of their places, and gives one.
    pub(super) fn extreme_of(self, function: &sql::Function) -> Option<Box<Enumeration>> {
        if !EXTREMES.contains(&function.name.as_str()) {
            return None;
        }
        match self.known_given_by(function).beside() {
            Some(ValueType::Enumerated(of)) => Some(of),
            Some(_) | None => None,
        }
    }
}
