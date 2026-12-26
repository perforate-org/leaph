//! Rows as documents: `to_jsonb(t)` of a table's row, and `jsonb_to_record` of a document.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType, WhenClause};
use leaph_gql::json::JsonFunction;
use leaph_gql::token::Span;
use leaph_gql::value::json::Json;

use super::expr::Scope;
use super::function::json;
use super::shown::{Look, Shown};
use super::table::{Column, Table};
use crate::error::SqlError;
use crate::syntax::ast as sql;

impl<'a> Scope<'a> {
    /// The table whose row `sql` is: `t.*`, or `t` where that is no column.
    pub(super) fn row_of(self, sql: &sql::Expr) -> Result<Option<&'a Table>, SqlError> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else is a row")]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.row_of(inner),
            sql::ExprKind::Row(table) => self.table(table).map(Some),
            sql::ExprKind::Column {
                table: None,
                column,
            } => {
                let is_column = match self.owner(None, column) {
                    Ok(owner) => owner.may_have(column),
                    Err(error) => matches!(error, SqlError::AmbiguousColumn(_)),
                };
                let table = sql::Qualifier {
                    schema: None,
                    table: column.folded.clone(),
                };
                Ok(if is_column {
                    None
                } else {
                    self.table(&table).ok()
                })
            }
            _ => Ok(None),
        }
    }

    /// The object of the columns of a row of `table`, or NULL where a join has found none.
    pub(super) fn document(table: &Table) -> Result<Expr, SqlError> {
        if let Some(value) = table.itself() {
            return Ok(value.read.clone());
        }
        let mut fields = Vec::new();
        for Column { name, read, look } in table.all_columns()? {
            fields.push(Expr::new(ExprKind::Literal(Value::Text(name))));
            fields.push(match look.shown {
                shown @ Shown::Object(_) => shown.of(read),
                Shown::Plain | Shown::Own(_) => read,
            });
        }
        let whole = Expr::new(json(JsonFunction::BuildObject, fields));
        Ok(match table.found() {
            None => whole,
            Some(found) => Expr::new(ExprKind::CaseSearched {
                when_clauses: vec![WhenClause {
                    span: Span::DUMMY,
                    condition: Expr::new(ExprKind::IsNotNull(Box::new(found))),
                    result: whole,
                }],
                else_clause: None,
            }),
        })
    }
}

/// The column `name` of type `value_type` of the object `row`.
pub(super) fn field(row: Expr, name: &sql::Name, value_type: &ValueType) -> Column {
    let key = Expr::new(ExprKind::Literal(Value::Text(name.folded.clone())));
    let value = |function| Expr::new(json(function, vec![row, key]));
    let cast = |value| {
        Expr::new(ExprKind::Cast {
            expr: Box::new(value),
            target: value_type.clone(),
        })
    };
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "a column of any other type is read as a text"
    )]
    let read = match value_type {
        ValueType::Json => {
            let null = Expr::new(ExprKind::Literal(Value::Json(Json::null())));
            let part = value(JsonFunction::Get);
            Expr::new(ExprKind::NullIf(Box::new(part), Box::new(null)))
        }
        ValueType::List { .. } => cast(value(JsonFunction::FieldEntries)),
        _ => cast(value(JsonFunction::GetText)),
    };
    Column {
        name: name.folded.clone(),
        read,
        look: Look {
            value_type: Some(value_type.clone()),
            ..Look::PLAIN
        },
    }
}
