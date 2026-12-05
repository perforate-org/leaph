//! SQL value expressions as GQL expressions.

use leaph_gql::Value;
use leaph_gql::ast::{AggregateFunc, BinaryOp, CmpOp, Expr, ExprKind, TruthValue, UnaryOp};
use sqlparser::ast::{
    BinaryOperator, DuplicateTreatment, Expr as SqlExpr, Function, FunctionArg, FunctionArgExpr,
    FunctionArguments, InTarget, ObjectNamePart, UnaryOperator, Value as SqlValue,
};

use super::name;
use super::table::Table;
use crate::error::{Construct, SqlError};

/// The tables an expression may read columns from.
#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    /// The tables in `FROM` that are visible here, in order.
    tables: &'a [Table],
}

impl<'a> Scope<'a> {
    /// A scope over `tables`.
    pub(crate) fn new(tables: &'a [Table]) -> Self {
        Self { tables }
    }

    /// The tables in scope, in order.
    pub(crate) fn tables(self) -> &'a [Table] {
        self.tables
    }

    /// The table that `qualifier` names.
    pub(crate) fn table(self, qualifier: String) -> Result<&'a Table, SqlError> {
        self.tables
            .iter()
            .find(|table| table.name() == qualifier)
            .ok_or(SqlError::NoTable { name: qualifier })
    }

    /// The unqualified column `column`, read from the one table that can have it.
    fn column(self, column: String) -> Result<Expr, SqlError> {
        let mut candidates = self.tables.iter().filter(|table| table.may_have(&column));
        match (candidates.next(), candidates.next()) {
            (Some(table), None) => table.column(column),
            (Some(_), Some(_)) => Err(SqlError::AmbiguousColumn(column)),
            (None, _) => match self.tables {
                [table] => table.column(column),
                _ => Err(SqlError::NoTable { name: column }),
            },
        }
    }

    /// `sql` as a GQL expression.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser's expression enum has dozens of variants; every form not lowered here is refused"
    )]
    pub(crate) fn expr(self, sql: &SqlExpr) -> Result<Expr, SqlError> {
        let kind = match sql {
            SqlExpr::Identifier(ident) => return self.column(name(ident)),
            SqlExpr::CompoundIdentifier(idents) => return self.compound(sql, idents),
            SqlExpr::Value(value) => match &value.value {
                SqlValue::Placeholder(placeholder) => match placeholder.strip_prefix('$') {
                    Some(parameter) => ExprKind::Parameter(parameter.to_owned()),
                    None => return Err(SqlError::unsupported(Construct::Literal, value)),
                },
                other => ExprKind::Literal(literal(other)?),
            },
            SqlExpr::Nested(inner) => ExprKind::Paren(self.boxed(inner)?),
            SqlExpr::BinaryOp { left, op, right } => self.binary(sql, left, op, right)?,
            SqlExpr::UnaryOp { op, expr } => match op {
                UnaryOperator::Not => ExprKind::Not(self.boxed(expr)?),
                UnaryOperator::Minus => ExprKind::UnaryOp {
                    op: UnaryOp::Neg,
                    expr: self.boxed(expr)?,
                },
                UnaryOperator::Plus => ExprKind::UnaryOp {
                    op: UnaryOp::Pos,
                    expr: self.boxed(expr)?,
                },
                _ => return Err(SqlError::unsupported(Construct::Expression, sql)),
            },
            SqlExpr::IsNull(inner) => ExprKind::IsNull(self.boxed(inner)?),
            SqlExpr::IsNotNull(inner) => ExprKind::IsNotNull(self.boxed(inner)?),
            SqlExpr::IsTrue(inner) => self.truth(inner, TruthValue::True, Negation::Plain)?,
            SqlExpr::IsNotTrue(inner) => self.truth(inner, TruthValue::True, Negation::Negated)?,
            SqlExpr::IsFalse(inner) => self.truth(inner, TruthValue::False, Negation::Plain)?,
            SqlExpr::IsNotFalse(inner) => {
                self.truth(inner, TruthValue::False, Negation::Negated)?
            }
            SqlExpr::IsUnknown(inner) => self.truth(inner, TruthValue::Unknown, Negation::Plain)?,
            SqlExpr::IsNotUnknown(inner) => {
                self.truth(inner, TruthValue::Unknown, Negation::Negated)?
            }
            SqlExpr::In {
                expr,
                target: InTarget::List(list),
                negated,
                global: false,
            } => ExprKind::InList {
                expr: self.boxed(expr)?,
                list: list
                    .iter()
                    .map(|item| self.expr(item))
                    .collect::<Result<_, _>>()?,
                negated: *negated,
            },
            SqlExpr::In { .. } | SqlExpr::Subquery(_) | SqlExpr::Exists { .. } => {
                return Err(SqlError::unsupported(Construct::Subquery, sql));
            }
            SqlExpr::Between {
                expr,
                negated,
                low,
                high,
            } => {
                let value = self.expr(expr)?;
                let within = ExprKind::And(
                    Box::new(compare(value.clone(), CmpOp::Ge, self.expr(low)?)),
                    Box::new(compare(value, CmpOp::Le, self.expr(high)?)),
                );
                if *negated {
                    ExprKind::Not(Box::new(Expr::new(ExprKind::Paren(Box::new(Expr::new(
                        within,
                    ))))))
                } else {
                    within
                }
            }
            SqlExpr::Function(function) => self.function(function)?,
            _ => return Err(SqlError::unsupported(Construct::Expression, sql)),
        };
        Ok(Expr::new(kind))
    }

    /// `sql` lowered and boxed.
    fn boxed(self, sql: &SqlExpr) -> Result<Box<Expr>, SqlError> {
        self.expr(sql).map(Box::new)
    }

    /// `table.column`.
    fn compound(self, sql: &SqlExpr, idents: &[sqlparser::ast::Ident]) -> Result<Expr, SqlError> {
        let [qualifier, column] = idents else {
            return Err(SqlError::unsupported(Construct::Expression, sql));
        };
        self.table(name(qualifier))?.column(name(column))
    }

    /// A binary operator.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser's operator enum covers every dialect; operators not lowered here are refused"
    )]
    fn binary(
        self,
        sql: &SqlExpr,
        left: &SqlExpr,
        op: &BinaryOperator,
        right: &SqlExpr,
    ) -> Result<ExprKind, SqlError> {
        let left = self.expr(left)?;
        let right = self.expr(right)?;
        let arithmetic = |op| ExprKind::BinaryOp {
            left: Box::new(left.clone()),
            op,
            right: Box::new(right.clone()),
        };
        let comparison = |op| ExprKind::Compare {
            left: Box::new(left.clone()),
            op,
            right: Box::new(right.clone()),
        };
        Ok(match op {
            BinaryOperator::Plus => arithmetic(BinaryOp::Add),
            BinaryOperator::Minus => arithmetic(BinaryOp::Sub),
            BinaryOperator::Multiply => arithmetic(BinaryOp::Mul),
            BinaryOperator::Divide => arithmetic(BinaryOp::Div),
            BinaryOperator::Eq => comparison(CmpOp::Eq),
            BinaryOperator::NotEq => comparison(CmpOp::Ne),
            BinaryOperator::Lt => comparison(CmpOp::Lt),
            BinaryOperator::LtEq => comparison(CmpOp::Le),
            BinaryOperator::Gt => comparison(CmpOp::Gt),
            BinaryOperator::GtEq => comparison(CmpOp::Ge),
            BinaryOperator::And => ExprKind::And(Box::new(left), Box::new(right)),
            BinaryOperator::Or => ExprKind::Or(Box::new(left), Box::new(right)),
            BinaryOperator::Xor => ExprKind::Xor(Box::new(left), Box::new(right)),
            BinaryOperator::StringConcat => ExprKind::Concat(Box::new(left), Box::new(right)),
            _ => return Err(SqlError::unsupported(Construct::Expression, sql)),
        })
    }

    /// `inner IS [NOT] TRUE | FALSE | UNKNOWN`.
    fn truth(
        self,
        inner: &SqlExpr,
        value: TruthValue,
        negation: Negation,
    ) -> Result<ExprKind, SqlError> {
        Ok(ExprKind::IsTruth {
            expr: self.boxed(inner)?,
            value,
            negated: matches!(negation, Negation::Negated),
        })
    }

    /// A function call: the aggregates and the scalar functions GQL has under the same name.
    fn function(self, function: &Function) -> Result<ExprKind, SqlError> {
        let Function {
            name: function_name,
            uses_odbc_syntax: false,
            parameters: FunctionArguments::None,
            args,
            within_group,
            filter,
            null_treatment: None,
            over,
        } = function
        else {
            return Err(SqlError::unsupported(Construct::Function, function));
        };
        if over.is_some() {
            return Err(SqlError::unsupported(Construct::Window, function));
        }
        if !within_group.is_empty() {
            return Err(SqlError::unsupported(Construct::Function, function));
        }
        let [ObjectNamePart::Identifier(ident)] = function_name.0.as_slice() else {
            return Err(SqlError::unsupported(Construct::Function, function));
        };
        let Some(called) = Called::named(&name(ident)) else {
            return Err(SqlError::unsupported(Construct::Function, function));
        };
        let arguments = self.arguments(function, args)?;
        match called {
            Called::Aggregate(func) => {
                let filter = filter.as_deref().map(|f| self.boxed(f)).transpose()?;
                let (func, expr) = match (func, arguments.values.as_slice()) {
                    (AggregateFunc::Count, [Argument::Star]) => (AggregateFunc::CountStar, None),
                    (func, [Argument::Value(value)]) => (func, Some(Box::new(value.clone()))),
                    _ => return Err(SqlError::unsupported(Construct::Function, function)),
                };
                Ok(ExprKind::Aggregate {
                    func,
                    expr,
                    expr2: None,
                    distinct: matches!(arguments.duplicates, Duplicates::Distinct),
                    order_by: None,
                    filter,
                })
            }
            Called::Scalar(scalar) => {
                if filter.is_some() || matches!(arguments.duplicates, Duplicates::Distinct) {
                    return Err(SqlError::unsupported(Construct::Function, function));
                }
                let values = arguments
                    .values
                    .into_iter()
                    .map(|argument| match argument {
                        Argument::Value(value) => Ok(value),
                        Argument::Star => Err(SqlError::unsupported(Construct::Function, function)),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                scalar
                    .apply(values)
                    .ok_or_else(|| SqlError::unsupported(Construct::Function, function))
            }
        }
    }

    /// The arguments of `function`.
    fn arguments(
        self,
        function: &Function,
        args: &FunctionArguments,
    ) -> Result<Arguments, SqlError> {
        let list = match args {
            FunctionArguments::List(list) if list.clauses.is_empty() => list,
            FunctionArguments::None
            | FunctionArguments::Subquery(_)
            | FunctionArguments::List(_) => {
                return Err(SqlError::unsupported(Construct::Function, function));
            }
        };
        let duplicates = match list.duplicate_treatment {
            None | Some(DuplicateTreatment::All) => Duplicates::All,
            Some(DuplicateTreatment::Distinct) => Duplicates::Distinct,
        };
        let values = list
            .args
            .iter()
            .map(|arg| match arg {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(value)) => {
                    self.expr(value).map(Argument::Value)
                }
                FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => Ok(Argument::Star),
                FunctionArg::Unnamed(
                    FunctionArgExpr::QualifiedWildcard(_) | FunctionArgExpr::WildcardWithOptions(_),
                )
                | FunctionArg::Named { .. }
                | FunctionArg::ExprNamed { .. } => {
                    Err(SqlError::unsupported(Construct::Function, function))
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(Arguments { duplicates, values })
    }
}

/// Whether a predicate is negated.
#[derive(Clone, Copy)]
enum Negation {
    /// `IS …`
    Plain,
    /// `IS NOT …`
    Negated,
}

/// Whether an aggregate reads every value or each distinct value once.
#[derive(Clone, Copy)]
enum Duplicates {
    /// Every value (`ALL`, the default).
    All,
    /// Each distinct value once (`DISTINCT`).
    Distinct,
}

/// One argument of a call.
enum Argument {
    /// `*`, as in `count(*)`.
    Star,
    /// A value.
    Value(Expr),
}

/// The arguments of a call.
struct Arguments {
    /// `DISTINCT` or not.
    duplicates: Duplicates,
    /// The arguments in order.
    values: Vec<Argument>,
}

/// A function this front end lowers.
#[derive(Clone, Copy)]
enum Called {
    /// An aggregate.
    Aggregate(AggregateFunc),
    /// A scalar function.
    Scalar(Scalar),
}

/// A scalar function GQL has under the same name.
#[derive(Clone, Copy)]
enum Scalar {
    /// `upper(text)`
    Upper,
    /// `lower(text)`
    Lower,
    /// `coalesce(value, …)`
    Coalesce,
    /// `nullif(value, value)`
    NullIf,
}

impl Called {
    /// The function called `name` (already folded).
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "count" => Self::Aggregate(AggregateFunc::Count),
            "sum" => Self::Aggregate(AggregateFunc::Sum),
            "avg" => Self::Aggregate(AggregateFunc::Avg),
            "min" => Self::Aggregate(AggregateFunc::Min),
            "max" => Self::Aggregate(AggregateFunc::Max),
            "upper" => Self::Scalar(Scalar::Upper),
            "lower" => Self::Scalar(Scalar::Lower),
            "coalesce" => Self::Scalar(Scalar::Coalesce),
            "nullif" => Self::Scalar(Scalar::NullIf),
            _ => return None,
        })
    }
}

impl Scalar {
    /// The call with `values`, or `None` when the count of arguments does not fit.
    fn apply(self, values: Vec<Expr>) -> Option<ExprKind> {
        match self {
            Self::Coalesce if !values.is_empty() => Some(ExprKind::Coalesce(values)),
            Self::Coalesce => None,
            Self::Upper | Self::Lower | Self::NullIf => {
                let mut values = values.into_iter();
                let first = Box::new(values.next()?);
                let second = values.next();
                match (self, second, values.next()) {
                    (Self::Upper, None, None) => Some(ExprKind::Upper(first)),
                    (Self::Lower, None, None) => Some(ExprKind::Lower(first)),
                    (Self::NullIf, Some(second), None) => {
                        Some(ExprKind::NullIf(first, Box::new(second)))
                    }
                    _ => None,
                }
            }
        }
    }
}

/// `left op right`.
fn compare(left: Expr, op: CmpOp, right: Expr) -> Expr {
    Expr::new(ExprKind::Compare {
        left: Box::new(left),
        op,
        right: Box::new(right),
    })
}

/// A SQL literal as a GQL value.
///
/// A number with a fraction or an exponent is a `Float64`, as the GQL lexer reads it, so the
/// same literal means the same in both languages.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser's value enum covers every dialect's literal forms; forms not lowered here are refused"
)]
fn literal(value: &SqlValue) -> Result<Value, SqlError> {
    Ok(match value {
        SqlValue::Number(text, _) => match text.parse::<i64>() {
            Ok(integer) => Value::Int64(integer),
            Err(_) if text.contains(['.', 'e', 'E']) => text
                .parse::<f64>()
                .map(Value::Float64)
                .map_err(|_| SqlError::Number(text.clone()))?,
            Err(_) => return Err(SqlError::Number(text.clone())),
        },
        SqlValue::SingleQuotedString(text) | SqlValue::EscapedStringLiteral(text) => {
            Value::Text(text.clone())
        }
        SqlValue::Boolean(truth) => Value::Bool(*truth),
        SqlValue::Null => Value::Null,
        _ => return Err(SqlError::unsupported(Construct::Literal, value)),
    })
}
