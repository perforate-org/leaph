//! `pg_typeof(value)`: the name that `PostgreSQL` has for the type of a value.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType, WhenClause};
use leaph_gql::spelling::Kind;
use leaph_gql::token::Span;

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
#[must_use]
pub fn type_name(value_type: &ValueType) -> Option<String> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only these have names of their own, or are of those that have"
    )]
    match value_type {
        ValueType::Enumerated(of) => Some(of.name().to_owned()),
        // An array of arrays is of the type of what is in these.
        ValueType::List { element_type, .. } => {
            let element = type_name(element_type)?;
            Some([element.trim_end_matches("[]"), "[]"].concat())
        }
        value_type => Kind::declared(value_type).map(|kind| kind.to_string()),
    }
}
