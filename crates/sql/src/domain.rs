//! What a host tells of its domains, and the values that are cast to them.
//!
//! A value of a domain is one of the type below it, and is read as such: only what makes one asks
//! whether it keeps to the rules.

use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, LetBinding, ObjectName, ValueType};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use crate::schema::Nullability;
use crate::syntax::ast as sql;

/// What a value is called in the rules of a domain.
pub(crate) const VALUE: &str = "value";

/// A type of the host's that is another and rules that its values keep to.
#[derive(Clone, Debug, PartialEq)]
pub struct Domain {
    name: String,
    value_type: ValueType,
    nullability: Nullability,
    checks: Vec<(String, String)>,
}

impl Domain {
    /// The domain that the host calls `name`, of values of `value_type` that may be null as
    /// `nullability` says. One that is of another domain is of the type below that, and has its
    /// rules too.
    #[must_use]
    pub const fn new(name: String, value_type: ValueType, nullability: Nullability) -> Self {
        Self {
            name,
            value_type,
            nullability,
            checks: Vec::new(),
        }
    }

    /// The same, whose values also keep to the rule called `constraint`, which is `written` as
    /// [`Formula::written`](crate::schema::Formula::written) has it. They are asked for in the
    /// order that they are added in.
    #[must_use]
    pub fn checking(mut self, constraint: String, written: String) -> Self {
        self.checks.push((constraint, written));
        self
    }

    /// The type below it.
    pub(crate) const fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// Its name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The names of its rules, and each as written.
    pub(crate) fn checks(&self) -> &[(String, String)] {
        &self.checks
    }
}

/// A domain whose rules are read.
#[derive(Clone, Debug)]
pub(crate) struct Ruled {
    domain: Domain,
    checks: Arc<[sql::Expr]>,
}

impl PartialEq for Ruled {
    /// The rules are what the domain says that they are.
    fn eq(&self, other: &Self) -> bool {
        self.domain == other.domain
    }
}

impl Ruled {
    /// `domain`, whose rules are read as `checks`, one for each.
    pub(crate) fn new(domain: Domain, checks: Vec<sql::Expr>) -> Self {
        Self {
            domain,
            checks: checks.into(),
        }
    }

    /// The domain.
    pub(crate) const fn domain(&self) -> &Domain {
        &self.domain
    }

    /// The rules, each as an expression that calls a value [`VALUE`].
    pub(crate) fn checks(&self) -> &[sql::Expr] {
        &self.checks
    }

    /// `value`, which is of the type below the domain, where it keeps to the rules, of which
    /// `checks` say the same of the variable [`VALUE`].
    pub(crate) fn keeping(&self, value: Expr, checks: Vec<Expr>) -> Expr {
        let name = || text(self.domain.name.clone());
        let value = match self.domain.nullability {
            Nullability::NotNull => call(PostgresFunction::Present, vec![value, name()]),
            Nullability::Nullable => value,
        };
        if checks.is_empty() {
            return value;
        }
        let names = self.domain.checks.iter();
        let names = names.map(|(name, _)| text(name.clone())).collect();
        let variable = Expr::new(ExprKind::Variable(VALUE.to_owned()));
        let list = |entries| Expr::new(ExprKind::ListLiteral(entries));
        let args = vec![variable, name(), list(names), list(checks)];
        Expr::new(ExprKind::LetIn {
            bindings: vec![LetBinding {
                span: Span::DUMMY,
                variable: VALUE.to_owned(),
                value,
            }],
            expr: Box::new(call(PostgresFunction::Keeping, args)),
        })
    }
}

fn text(text: String) -> Expr {
    Expr::new(ExprKind::Literal(Value::Text(text)))
}

fn call(function: PostgresFunction, args: Vec<Expr>) -> Expr {
    Expr::new(ExprKind::FunctionCall {
        name: ObjectName::simple(function.name()),
        args,
        distinct: false,
    })
}
