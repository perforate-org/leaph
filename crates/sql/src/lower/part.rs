//! `UPDATE … SET column[place] = value`: a part of an array or a document is given a value, which
//! makes another of the whole.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::type_check::types::{is_integer_vt, is_numeric_vt};

use super::expr::{Scope, entry, nullable};
use super::function::{call, json, text};
use super::table::Table;
use crate::catalog::ColumnType;
use crate::error::{Construct, SqlError};
use crate::literal;
use crate::syntax::ast as sql;

impl Scope<'_> {
    /// `whole`, which the property of `table` is, with `value` in place of the part at `places`.
    pub(super) fn with_part(
        self,
        (table, property, whole): (&Table, &str, Expr),
        places: &[sql::Place],
        value: &sql::Expr,
    ) -> Result<Expr, SqlError> {
        let refused = |at| SqlError::unsupported(Construct::Expression, at);
        let declared = table.type_of_property(property);
        let declared = declared.ok_or_else(|| refused(value.at))?;
        if matches!(nullable(declared), ValueType::Json) {
            return self.with_field(whole, places, value);
        }
        let held = entry(declared).ok_or_else(|| refused(value.at))?;
        let place = |place| {
            Ok::<_, SqlError>(literal::beside(
                self.expr(place)?,
                &ColumnType::Int4.value_type(),
            ))
        };
        let made = match places {
            [sql::Place::One(at)] => {
                let own = self.known(value).beside();
                let is_number = own.is_some_and(|own| is_numeric_vt(&nullable(&own)));
                let value = literal::told(self.expr(value)?, held.clone());
                let value = if is_number && !is_integer_vt(&held) {
                    // Whoever keeps the whole looks at no number in it.
                    Expr::new(ExprKind::Cast {
                        expr: Box::new(value),
                        target: held,
                    })
                } else {
                    table.stored_as(&held, value)
                };
                call(
                    PostgresFunction::Assigned.name(),
                    vec![whole, place(at)?, value],
                )
            }
            [sql::Place::Range(first, last)] => {
                let values = table.stored_as(
                    declared,
                    literal::told(self.expr(value)?, nullable(declared)),
                );
                let given = vec![whole, place(first)?, place(last)?, values];
                call(PostgresFunction::RangeAssigned.name(), given)
            }
            // It has none that are arrays.
            _ => return Err(refused(value.at)),
        };
        Ok(Expr::new(made))
    }

    /// The document `whole` with `value` in place of what is at `places`.
    fn with_field(
        self,
        whole: Expr,
        places: &[sql::Place],
        value: &sql::Expr,
    ) -> Result<Expr, SqlError> {
        let is_quoted = matches!(&value.kind, sql::ExprKind::Literal(Value::Text(_)));
        let own = self.known(value).beside();
        if !is_quoted && own.is_some_and(|own| nullable(&own) != ValueType::Json) {
            return Err(SqlError::unsupported(Construct::Expression, value.at));
        }
        let value = literal::told(self.expr(value)?, ValueType::Json);
        let places = places.iter().map(|place| match place {
            sql::Place::One(place) => self.field(place),
            sql::Place::Range(first, _) => {
                Err(SqlError::unsupported(Construct::Expression, first.at))
            }
        });
        let given = [Ok(whole), Ok(value)].into_iter().chain(places);
        let given = given.collect::<Result<_, _>>()?;
        Ok(Expr::new(json(JsonFunction::Assigned, given)))
    }

    /// `place`, which says a field or a place of a document.
    pub(super) fn field(self, place: &sql::Expr) -> Result<Expr, SqlError> {
        let own = self.known(place).beside();
        if !(self.is_text(place) || own.as_ref().is_none_or(is_integer_vt)) {
            return Err(SqlError::unsupported(Construct::Expression, place.at));
        }
        Ok(literal::said(self.expr(place)?, &text()))
    }
}
