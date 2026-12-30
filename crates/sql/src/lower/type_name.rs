//! `pg_typeof(value)`: the name that `PostgreSQL` has for the type of a value.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType, WhenClause};
use leaph_gql::token::Span;
use leaph_gql::type_check::types::is_decimal_vt;

use super::expr::Scope;
use crate::error::{Construct, SqlError};
use crate::syntax::ast as sql;

/// The function that names it.
pub(super) const TYPE_OF: &str = "pg_typeof";

impl Scope<'_> {
    /// The name of the type of what `function`, which `call` is of, has as its argument. It is the
    /// same for each row, but what tells how many rows there are, such as an aggregate, still does.
    pub(super) fn type_name(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, call.at);
        let [sql::Argument::Value(value)] = function.args.as_slice() else {
            return Err(refused());
        };
        let known = matches!(
            value.kind,
            sql::ExprKind::Literal(Value::Null | Value::Text(_))
        );
        let name = if known {
            "unknown".to_owned()
        } else {
            let value_type = self.known(value).beside();
            value_type
                .as_ref()
                .and_then(type_name)
                .ok_or_else(refused)?
        };
        let name = Expr::new(ExprKind::Literal(Value::Text(name)));
        let is_null = Expr::new(ExprKind::IsNull(Box::new(self.expr(value)?)));
        Ok(ExprKind::CaseSearched {
            when_clauses: vec![WhenClause {
                span: Span::DUMMY,
                condition: is_null,
                result: name.clone(),
            }],
            else_clause: Some(Box::new(name)),
        })
    }
}

/// How `PostgreSQL` writes `value_type`, if it has one of its kind.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "PostgreSQL has none of the others"
)]
#[must_use]
pub fn type_name(value_type: &ValueType) -> Option<String> {
    let name = match value_type {
        ValueType::Enumerated(of) => of.name(),
        ValueType::Bool { .. } => "boolean",
        ValueType::String { .. } => "text",
        ValueType::Varchar { .. } => "character varying",
        ValueType::Char { .. } => "character",
        ValueType::Bytes { .. } => "bytea",
        ValueType::Uuid => "uuid",
        ValueType::Inet => "inet",
        ValueType::Cidr => "cidr",
        ValueType::TsVector => "tsvector",
        ValueType::TsQuery => "tsquery",
        ValueType::Json => "jsonb",
        ValueType::Int16 { .. } => "smallint",
        ValueType::Int32 { .. } => "integer",
        ValueType::Int64 { .. } => "bigint",
        ValueType::Uint32 { .. } => "oid",
        ValueType::Float32 { .. } => "real",
        ValueType::Float64 { .. } => "double precision",
        ValueType::Date => "date",
        ValueType::Time | ValueType::LocalTime { .. } => "time without time zone",
        ValueType::ZonedTime { .. } => "time with time zone",
        ValueType::Timestamp | ValueType::LocalDateTime { .. } => "timestamp without time zone",
        ValueType::ZonedDateTime { .. } => "timestamp with time zone",
        ValueType::Duration => "interval",
        // An array of arrays is of the type of what is in these.
        ValueType::List { element_type, .. } => {
            let element = type_name(element_type)?;
            let element = element.trim_end_matches("[]");
            return Some([element, "[]"].concat());
        }
        value_type if is_decimal_vt(value_type) => "numeric",
        _ => return None,
    };
    Some(name.to_owned())
}
