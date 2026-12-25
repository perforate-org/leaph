//! What SQL shows by another value than the one it is: an object of the system tables by its name.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};
use leaph_gql::postgres::{CatalogFunction, PostgresFunction};

use super::expr::Scope;
use super::function::{call, texts};
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, SqlError};
use crate::literal;
use crate::syntax::ast as sql;
use crate::syntax::ast::Registry;

/// How SQL shows a value, where that is not what the value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown {
    /// As it is.
    Plain,
    /// The `oid` of an object of this kind, by its name.
    Object(Registry),
    /// An array whose places are counted from 0, with spaces between its entries.
    Vector,
}

/// What is known of the values of a column.
#[derive(Clone, Debug)]
pub(crate) struct Look {
    /// How SQL shows them.
    pub(crate) shown: Shown,
    /// The type that they say they are of.
    pub(crate) value_type: Option<ValueType>,
}

impl Look {
    /// That of values of which nothing is known.
    pub(crate) const PLAIN: Self = Self {
        shown: Shown::Plain,
        value_type: None,
    };
}

impl Shown {
    /// What SQL shows of `value`, which it shows so.
    pub(crate) fn of(self, value: Expr) -> Expr {
        match self {
            Self::Plain => value,
            Self::Object(registry) => Expr::new(call(outward(registry).name(), vec![value])),
            Self::Vector => {
                let between = Expr::new(ExprKind::Literal(Value::Text(String::from(" "))));
                let texts = PostgresFunction::ArrayToString.name();
                Expr::new(call(texts, vec![value, between]))
            }
        }
    }

    /// How a column of the system tables is shown.
    pub(crate) const fn column(column: ColumnType) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others are shown as they are"
        )]
        match column {
            ColumnType::Function => Self::Object(Registry::Function),
            ColumnType::Type => Self::Object(Registry::Type),
            ColumnType::Int2Vector | ColumnType::ObjectVector => Self::Vector,
            _ => Self::Plain,
        }
    }
}

impl Scope<'_> {
    /// What is known of what `sql` gives.
    pub(crate) fn look(self, sql: &sql::Expr) -> Look {
        Look {
            shown: self.shown(sql),
            value_type: self.type_of(sql),
        }
    }

    /// How SQL shows what `sql` gives.
    pub(crate) fn shown(self, sql: &sql::Expr) -> Shown {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what is computed is shown as it is"
        )]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.shown(inner),
            sql::ExprKind::Cast(_, sql::Type::Object(registry)) => Shown::Object(*registry),
            sql::ExprKind::Column { table, column } => self
                .owner(table.as_ref(), column)
                .map_or(Shown::Plain, |owner| owner.shown(column)),
            sql::ExprKind::Case { whens, .. } => whens
                .first()
                .map_or(Shown::Plain, |(_, then)| self.shown(then)),
            sql::ExprKind::Function(function) => self.shown_of(function),
            _ => Shown::Plain,
        }
    }

    /// How SQL shows what `function` gives.
    pub(super) fn shown_of(self, function: &sql::Function) -> Shown {
        match (function.name.as_str(), function.args.first()) {
            ("to_regclass", _) => Shown::Object(Registry::Class),
            ("to_regtype", _) => Shown::Object(Registry::Type),
            ("coalesce", Some(sql::Argument::Value(first))) => self.shown(first),
            _ => Shown::Plain,
        }
    }

    /// `sql`, or the name of the object that it is.
    pub(super) fn named(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        let value = self.expr(sql)?;
        Ok(match self.shown(sql) {
            shown @ Shown::Object(_) => shown.of(value),
            Shown::Plain | Shown::Vector => value,
        })
    }

    /// Whether `sql` is an array whose places are counted from 0, which a cast leaves so.
    pub(super) fn is_vector(self, sql: &sql::Expr) -> bool {
        if let sql::ExprKind::Paren(inner)
        | sql::ExprKind::Cast(inner, sql::Type::Value(ValueType::List { .. })) = &sql.kind
        {
            return self.is_vector(inner);
        }
        self.shown(sql) == Shown::Vector
    }

    /// `inner` as a `target`.
    pub(super) fn cast(
        self,
        inner: &sql::Expr,
        target: &sql::Type,
        at: Location,
    ) -> Result<ExprKind, SqlError> {
        match target {
            sql::Type::Value(target) => {
                let shown = self.shown(inner);
                let value = self.expr(inner)?;
                if shown != Shown::Plain && matches!(target, ValueType::String { .. }) {
                    return Ok(shown.of(value).kind);
                }
                Ok(ExprKind::Cast {
                    expr: Box::new(value),
                    target: target.clone(),
                })
            }
            sql::Type::Object(registry) => {
                let is_object = self.type_of(inner) == Some(ColumnType::Object.value_type());
                let value = self.expr(inner)?;
                if is_object {
                    return Ok(value.kind);
                }
                Ok(object(value, *registry).kind)
            }
            sql::Type::Objects(registry) => {
                let value = literal::said(self.expr(inner)?, &texts());
                let names = if let ExprKind::ListLiteral(names) = value.kind {
                    names
                } else if let ExprKind::Literal(Value::List(names)) = value.kind {
                    let names = names.into_iter().map(ExprKind::Literal);
                    names.map(Expr::new).collect()
                } else {
                    return Err(SqlError::unsupported(Construct::Expression, at));
                };
                let names = names.into_iter().map(|name| object(name, *registry));
                Ok(ExprKind::ListLiteral(names.collect()))
            }
        }
    }

    /// The type of what a cast to `target` gives.
    pub(super) fn cast_type(target: &sql::Type) -> ValueType {
        match target {
            sql::Type::Value(target) => target.clone(),
            sql::Type::Object(_) => ColumnType::Object.value_type(),
            sql::Type::Objects(_) => ColumnType::Objects.value_type(),
        }
    }

    /// `value`, which is compared with what is shown as `shown`: the object of that kind which it
    /// names, where it is a text.
    pub(super) fn beside_shown(value: Expr, shown: Shown) -> Expr {
        match (&value.kind, shown) {
            (ExprKind::Literal(Value::Text(_)), Shown::Object(registry)) => object(value, registry),
            _ => value,
        }
    }
}

/// The `oid` of the object of the kind of `registry` that `name` names.
fn object(name: Expr, registry: Registry) -> Expr {
    let function = match registry {
        Registry::Class => CatalogFunction::ClassNamed,
        Registry::Type => CatalogFunction::TypeNamed,
        Registry::Namespace => CatalogFunction::NamespaceNamed,
        Registry::Function => CatalogFunction::FunctionNamed,
    };
    Expr::new(call(function.name(), vec![name]))
}

/// What gives the name of an object of the kind of `registry`.
const fn outward(registry: Registry) -> CatalogFunction {
    match registry {
        Registry::Class => CatalogFunction::ClassName,
        Registry::Type => CatalogFunction::TypeName,
        Registry::Namespace => CatalogFunction::NamespaceName,
        Registry::Function => CatalogFunction::FunctionName,
    }
}
