//! SQL value expressions as GQL expressions.

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, BinaryOp, CmpOp, Expr, ExprKind, Keyword, ObjectName, ValueType, WhenClause,
};
use leaph_gql::json::{JsonFunction, JsonResult};
use leaph_gql::token::Span;
use leaph_gql::type_check::types::is_temporal_vt;

use super::subquery::Subqueries;
use super::table::Table;
use crate::error::{Construct, SqlError};
use crate::literal;
use crate::session::Setting;
use crate::syntax::ast as sql;

/// The name of an element of a list in the predicate on it. It is never free in an expression that
/// is lowered: one inside it is out of its scope there.
#[cfg(feature = "cypher")]
const EACH: &str = "__each";

/// The tables an expression may read columns from.
#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    /// The tables in `FROM` that are visible here, in order.
    tables: &'a [Table],
    /// The scope of the query this one is a subquery of: its tables are visible here too,
    /// behind this query's own.
    outer: Option<&'a Scope<'a>>,
    /// Where the subqueries of an expression here are lowered; `None` where SQL may have one
    /// but this front end does not lower it.
    subqueries: Option<&'a Subqueries<'a>>,
}

impl<'a> Scope<'a> {
    /// A scope over `tables`.
    pub(crate) fn new(tables: &'a [Table]) -> Self {
        Self::nested(tables, None)
    }

    /// A scope over `tables`, inside `outer` when it is a subquery's.
    pub(crate) fn nested(tables: &'a [Table], outer: Option<&'a Scope<'a>>) -> Self {
        Self {
            tables,
            outer,
            subqueries: None,
        }
    }

    /// This scope, lowering the subqueries of its expressions into `subqueries`.
    pub(crate) fn lowering(self, subqueries: &'a Subqueries<'a>) -> Self {
        Self {
            subqueries: Some(subqueries),
            ..self
        }
    }

    /// The tables in scope, in order.
    pub(crate) fn tables(self) -> &'a [Table] {
        self.tables
    }

    /// The table that `qualifier` names, here or else in an enclosing query.
    pub(crate) fn table(self, qualifier: String) -> Result<&'a Table, SqlError> {
        match self.tables.iter().find(|table| table.name() == qualifier) {
            Some(table) => Ok(table),
            None => match self.outer {
                Some(outer) => outer.table(qualifier),
                None => Err(SqlError::NoTable { name: qualifier }),
            },
        }
    }

    /// The column `column` of the table `table` names, or else, unqualified, of the one table
    /// that can have it: a table of this query, or else one of an enclosing query; with its
    /// name as the table spells it.
    pub(crate) fn column(
        self,
        table: Option<&String>,
        column: &sql::Name,
    ) -> Result<(Expr, String), SqlError> {
        self.owner(table, column)?.column(column)
    }

    /// The table that [`Scope::column`] reads `column` from.
    fn owner(self, table: Option<&String>, column: &sql::Name) -> Result<&'a Table, SqlError> {
        if let Some(table) = table {
            return self.table(table.clone());
        }
        let mut candidates = self.tables.iter().filter(|table| table.may_have(column));
        match (candidates.next(), candidates.next()) {
            (Some(table), None) => Ok(table),
            (Some(_), Some(_)) => Err(SqlError::AmbiguousColumn(column.written.clone())),
            (None, _) => {
                let outer = self.outer.and_then(|outer| outer.owner(None, column).ok());
                if let Some(table) = outer.filter(|table| table.may_have(column)) {
                    return Ok(table);
                }
                match self.tables {
                    [table] => Ok(table),
                    _ => Err(SqlError::NoTable {
                        name: column.written.clone(),
                    }),
                }
            }
        }
    }

    /// Where the subquery at `at` is lowered.
    fn subqueries(self, at: &sql::Expr) -> Result<&'a Subqueries<'a>, SqlError> {
        self.subqueries
            .ok_or_else(|| SqlError::unsupported(Construct::Subquery, at.at))
    }

    /// `sql` as a condition that only needs to hold: as [`Scope::expr`], except that
    /// `value IN (SELECT …)` becomes a semi-join, which never has to tell false from unknown.
    pub(crate) fn condition(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        if let sql::ExprKind::InQuery(value, query, sql::Negation::Plain) = &sql.kind {
            let value = self.expr(value)?;
            return Ok(Expr::new(
                self.subqueries(sql)?.semi_join(value, query, self)?,
            ));
        }
        self.expr(sql)
    }

    /// `sql` as a GQL expression.
    pub(crate) fn expr(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        let kind = match &sql.kind {
            sql::ExprKind::Column { table, column } => {
                return self.column(table.as_ref(), column).map(|(expr, _)| expr);
            }
            sql::ExprKind::Literal(value) => ExprKind::Literal(value.clone()),
            sql::ExprKind::Parameter(name) => ExprKind::Parameter(name.clone()),
            sql::ExprKind::Paren(inner) => ExprKind::Paren(self.boxed(inner)?),
            sql::ExprKind::Not(inner) => ExprKind::Not(self.boxed(inner)?),
            sql::ExprKind::Unary(op, inner) => ExprKind::UnaryOp {
                op: *op,
                expr: self.boxed(inner)?,
            },
            sql::ExprKind::Binary(left, op, right) => self.binary(left, *op, right)?,
            sql::ExprKind::IsNull(inner, sql::Negation::Plain) => {
                ExprKind::IsNull(self.boxed(inner)?)
            }
            sql::ExprKind::IsNull(inner, sql::Negation::Negated) => {
                ExprKind::IsNotNull(self.boxed(inner)?)
            }
            sql::ExprKind::IsTruth(inner, value, negation) => ExprKind::IsTruth {
                expr: self.boxed(inner)?,
                value: *value,
                negated: matches!(negation, sql::Negation::Negated),
            },
            sql::ExprKind::Array(entries) => {
                let entries = entries.iter().map(|entry| self.expr(entry));
                ExprKind::ListLiteral(entries.collect::<Result<_, _>>()?)
            }
            sql::ExprKind::InList(inner, list, negation) => ExprKind::InList {
                expr: self.boxed(inner)?,
                list: list
                    .iter()
                    .map(|item| self.beside(item, inner))
                    .collect::<Result<_, _>>()?,
                negated: matches!(negation, sql::Negation::Negated),
            },
            sql::ExprKind::Between {
                expr,
                low,
                high,
                negation,
            } => {
                let ends = (self.beside(low, expr)?, self.beside(high, expr)?);
                // Without a list to hold it, what is computed is written twice.
                #[cfg(not(feature = "cypher"))]
                if expr.any(&|sql| matches!(sql.kind, sql::ExprKind::Between { .. })) {
                    return Err(SqlError::unsupported(Construct::Expression, sql.at));
                }
                let within = between(self.expr(expr)?, ends);
                match negation {
                    sql::Negation::Plain => within,
                    sql::Negation::Negated => ExprKind::Not(Box::new(Expr::new(ExprKind::Paren(
                        Box::new(Expr::new(within)),
                    )))),
                }
            }
            sql::ExprKind::Function(function) => self.function(function, sql)?,
            sql::ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => self.case(operand.as_deref(), whens, otherwise.as_deref())?,
            sql::ExprKind::Cast(inner, target) => ExprKind::Cast {
                expr: self.boxed(inner)?,
                target: target.clone(),
            },
            sql::ExprKind::Exists(query) => self.subqueries(sql)?.exists(query, self)?,
            sql::ExprKind::InQuery(value, query, negation) => {
                let value = self.expr(value)?;
                self.subqueries(sql)?
                    .in_query(value, query, *negation, self)?
            }
            sql::ExprKind::Subquery(query) => self.subqueries(sql)?.scalar(query, self)?,
            #[cfg(feature = "cypher")]
            sql::ExprKind::Quantified {
                left,
                op,
                quantity,
                array,
            } => self.quantified((left, *op), *quantity, array)?,
            #[cfg(feature = "cypher")]
            sql::ExprKind::Like {
                expr,
                pattern,
                escape,
                case,
                negation,
            } => self.like(expr, pattern, escape.as_deref(), *case, *negation)?,
        };
        Ok(Expr::new(kind))
    }

    /// `left op right`.
    fn binary(
        self,
        left: &sql::Expr,
        op: sql::Operator,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let both = || Ok((self.boxed(left)?, self.boxed(right)?));
        match op {
            sql::Operator::Arithmetic(op) => self.arithmetic(left, op, right),
            sql::Operator::Compare(op) => Ok(ExprKind::Compare {
                left: Box::new(self.beside(left, right)?),
                op,
                right: Box::new(self.beside(right, left)?),
            }),
            sql::Operator::Modulo => both().map(|(left, right)| ExprKind::Mod(left, right)),
            sql::Operator::And => both().map(|(left, right)| ExprKind::And(left, right)),
            sql::Operator::Or => both().map(|(left, right)| ExprKind::Or(left, right)),
            sql::Operator::Concat => {
                let left_said = Box::new(self.beside_json(left, right)?);
                let right_said = Box::new(self.beside_json(right, left)?);
                Ok(ExprKind::Concat(left_said, right_said))
            }
            sql::Operator::Json(function) => {
                let mut right = self.expr(right)?;
                if matches!(function, JsonFunction::Extract | JsonFunction::ExtractText) {
                    right = literal::said(right, &texts());
                }
                Ok(json(function, vec![self.expr(left)?, right]))
            }
        }
    }

    /// `left op right`, where a date that an interval is added to or taken from is the timestamp
    /// of its midnight, as PostgreSQL has it: GQL keeps it a date.
    fn arithmetic(
        self,
        left: &sql::Expr,
        op: BinaryOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let (mut from, mut to) = (self.expr(left)?, self.expr(right)?);
        if self.is_moved(left, op, right) {
            from = midnight(from);
        } else if op == BinaryOp::Add && self.is_moved(right, op, left) {
            to = midnight(to);
        }
        Ok(ExprKind::BinaryOp {
            left: Box::new(from),
            op,
            right: Box::new(to),
        })
    }

    /// Whether `when op by` is a date and an interval that is added to it or taken from it.
    fn is_moved(self, when: &sql::Expr, op: BinaryOp, by: &sql::Expr) -> bool {
        matches!(op, BinaryOp::Add | BinaryOp::Sub)
            && self.type_of(by) == Some(ValueType::Duration)
            && self.type_of(when) == Some(ValueType::Date)
    }

    /// `CASE [operand] WHEN … THEN … [ELSE …] END`.
    fn case(
        self,
        operand: Option<&sql::Expr>,
        whens: &[(sql::Expr, sql::Expr)],
        otherwise: Option<&sql::Expr>,
    ) -> Result<ExprKind, SqlError> {
        let when_clauses = whens
            .iter()
            .map(|(condition, result)| {
                Ok(WhenClause {
                    span: Span::DUMMY,
                    condition: self.expr(condition)?,
                    result: self.expr(result)?,
                })
            })
            .collect::<Result<_, SqlError>>()?;
        let else_clause = otherwise.map(|e| self.boxed(e)).transpose()?;
        Ok(match operand {
            Some(operand) => ExprKind::CaseSimple {
                operand: self.boxed(operand)?,
                when_clauses,
                else_clause,
            },
            None => ExprKind::CaseSearched {
                when_clauses,
                else_clause,
            },
        })
    }

    /// `sql`, which is compared with `other`: a quoted literal is of the type of that.
    fn beside(self, sql: &sql::Expr, other: &sql::Expr) -> Result<Expr, SqlError> {
        let value = self.expr(sql)?;
        Ok(match self.type_of(other) {
            Some(declared) => literal::beside(value, &declared),
            None => value,
        })
    }

    /// `sql`, which is put together with `other`: a quoted literal is a document if that is one.
    fn beside_json(self, sql: &sql::Expr, other: &sql::Expr) -> Result<Expr, SqlError> {
        if self.type_of(other) == Some(ValueType::Json) {
            return self.beside(sql, other);
        }
        self.expr(sql)
    }

    /// The type that `sql` says it is of, without whether it may be null: that of a cast, of a
    /// column, or of a date or a time that is so much earlier or later.
    fn type_of(self, sql: &sql::Expr) -> Option<ValueType> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what else is computed says no type of its own"
        )]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.type_of(inner),
            sql::ExprKind::Literal(Value::Duration(..)) => Some(ValueType::Duration),
            sql::ExprKind::Cast(_, target) => Some(nullable(target)),
            sql::ExprKind::Column { table, column } => {
                let owner = self.owner(table.as_ref(), column).ok()?;
                owner.type_of(column).map(nullable)
            }
            sql::ExprKind::Binary(_, sql::Operator::Json(function), _) => Some(result(*function)),
            sql::ExprKind::Binary(left, op, right) => {
                let gives = matches!(op, sql::Operator::Arithmetic(_) | sql::Operator::Concat);
                if gives && self.type_of(left) == Some(ValueType::Json) {
                    return Some(ValueType::Json);
                }
                let sql::Operator::Arithmetic(op @ (BinaryOp::Add | BinaryOp::Sub)) = op else {
                    return None;
                };
                let (when, by) = match self.type_of(right)? {
                    ValueType::Duration => (self.type_of(left)?, ValueType::Duration),
                    other if *op == BinaryOp::Add => (other, self.type_of(left)?),
                    _ => return None,
                };
                (by == ValueType::Duration && (is_temporal_vt(&when) || when == by))
                    .then(|| moved(when))
            }
            sql::ExprKind::Function(function) => {
                let said = match Called::named(&function.name)? {
                    Called::Scalar(Scalar::Said(say)) => say(),
                    Called::Scalar(Scalar::Json(function)) => return Some(result(function)),
                    Called::JsonAggregate(_) => return Some(ValueType::Json),
                    _ => return None,
                };
                match said {
                    ExprKind::Cast { target, .. } => Some(target),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `sql` lowered and boxed.
    fn boxed(self, sql: &sql::Expr) -> Result<Box<Expr>, SqlError> {
        self.expr(sql).map(Box::new)
    }

    /// `left op ANY | ALL (array)`: GQL's predicate over a list, which the `cypher` dialect
    /// defines.
    #[cfg(feature = "cypher")]
    fn quantified(
        self,
        (left, op): (&sql::Expr, CmpOp),
        quantity: sql::Quantity,
        array: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        use leaph_gql::ast::ListQuantifier;
        let left = self.boxed(left)?;
        let right = Box::new(Expr::new(ExprKind::Variable(String::from(EACH))));
        Ok(ExprKind::ListPredicate {
            quantifier: match quantity {
                sql::Quantity::Any => ListQuantifier::Any,
                sql::Quantity::All => ListQuantifier::All,
            },
            variable: String::from(EACH),
            list: self.boxed(array)?,
            predicate: Box::new(Expr::new(ExprKind::Compare { left, op, right })),
        })
    }

    /// `expr [NOT] LIKE | ILIKE pattern [ESCAPE escape]`: GQL's string predicate, which the
    /// `cypher` dialect defines.
    #[cfg(feature = "cypher")]
    fn like(
        self,
        expr: &sql::Expr,
        pattern: &sql::Expr,
        escape: Option<&sql::Expr>,
        case: sql::LetterCase,
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        use leaph_gql::ast::StringPredicateKind;
        Ok(ExprKind::StringPredicate {
            expr: self.boxed(expr)?,
            kind: match case {
                sql::LetterCase::Sensitive => StringPredicateKind::Like,
                sql::LetterCase::Insensitive => StringPredicateKind::ILike,
            },
            pattern: self.boxed(pattern)?,
            negated: matches!(negation, sql::Negation::Negated),
            escape: escape.map(|escape| self.boxed(escape)).transpose()?,
        })
    }

    /// A function call: the aggregates and the scalar functions GQL has under the same name.
    fn function(self, function: &sql::Function, call: &sql::Expr) -> Result<ExprKind, SqlError> {
        let refused = || SqlError::unsupported(Construct::Function, call.at);
        let called = Called::named(&function.name).ok_or_else(refused)?;
        let args = function
            .args
            .iter()
            .map(|arg| match arg {
                sql::Argument::Star => Ok(Argument::Star),
                sql::Argument::Value(value) => self.expr(value).map(Argument::Value),
            })
            .collect::<Result<Vec<_>, _>>()?;
        match called {
            Called::Aggregate(func) => {
                let (func, expr) = match (func, args.as_slice()) {
                    (AggregateFunc::Count, [Argument::Star]) => (AggregateFunc::CountStar, None),
                    (func, [Argument::Value(value)]) => (func, Some(Box::new(value.clone()))),
                    _ => return Err(refused()),
                };
                self.aggregate(function, func, expr)
            }
            Called::JsonAggregate(aggregate) => {
                let (each, whole) = match aggregate {
                    JsonAggregate::Array => (JsonFunction::OrNull, JsonFunction::Aggregated),
                    JsonAggregate::Object => {
                        (JsonFunction::BuildArray, JsonFunction::AggregatedPairs)
                    }
                };
                let values = args.into_iter().map(|argument| match argument {
                    Argument::Value(value) => Ok(value),
                    Argument::Star => Err(refused()),
                });
                let values = values.collect::<Result<Vec<_>, _>>()?;
                if values.len() != aggregate.arguments() {
                    return Err(refused());
                }
                let each = Box::new(Expr::new(json(each, values)));
                let all = self.aggregate(function, AggregateFunc::Collect, Some(each))?;
                Ok(json(whole, vec![Expr::new(all)]))
            }
            Called::Scalar(scalar) => {
                if function.filter.is_some()
                    || matches!(function.duplicates, sql::Duplicates::Distinct)
                {
                    return Err(refused());
                }
                let values = args
                    .into_iter()
                    .map(|argument| match argument {
                        Argument::Value(value) => Ok(value),
                        Argument::Star => Err(refused()),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                scalar.apply(values).ok_or_else(refused)
            }
        }
    }

    /// `func` of `expr`, over the rows and the values that `function` says.
    fn aggregate(
        self,
        function: &sql::Function,
        func: AggregateFunc,
        expr: Option<Box<Expr>>,
    ) -> Result<ExprKind, SqlError> {
        let filter = function.filter.as_deref();
        Ok(ExprKind::Aggregate {
            func,
            expr,
            expr2: None,
            distinct: matches!(function.duplicates, sql::Duplicates::Distinct),
            order_by: None,
            filter: filter.map(|filter| self.boxed(filter)).transpose()?,
        })
    }
}

/// Whether the function called `name` (already folded) is an aggregate.
pub(crate) fn is_aggregate(name: &str) -> bool {
    matches!(
        Called::named(name),
        Some(Called::Aggregate(_) | Called::JsonAggregate(_))
    )
}

/// One argument of a call, lowered.
enum Argument {
    /// `*`, as in `count(*)`.
    Star,
    /// A value.
    Value(Expr),
}

/// A function this front end lowers.
#[derive(Clone, Copy)]
enum Called {
    /// An aggregate.
    Aggregate(AggregateFunc),
    /// An aggregate that makes a JSON document.
    JsonAggregate(JsonAggregate),
    /// A scalar function.
    Scalar(Scalar),
}

/// An aggregate that makes a JSON document of what it collects.
#[derive(Clone, Copy)]
enum JsonAggregate {
    /// `jsonb_agg(value)`
    Array,
    /// `jsonb_object_agg(key, value)`
    Object,
}

impl JsonAggregate {
    /// How many arguments it takes.
    const fn arguments(self) -> usize {
        match self {
            Self::Array => 1,
            Self::Object => 2,
        }
    }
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
    /// What the session or the clock says.
    Said(fn() -> ExprKind),
    /// A function of one number.
    Unary(fn(Box<Expr>) -> ExprKind),
    /// A function of two numbers.
    Binary(fn(Box<Expr>, Box<Expr>) -> ExprKind),
    /// A function of JSON documents.
    Json(JsonFunction),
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
            "version" => Self::Scalar(Scalar::Said(|| setting(Setting::Version))),
            "current_database" | "current_catalog" => {
                Self::Scalar(Scalar::Said(|| setting(Setting::Database)))
            }
            "current_schema" => Self::Scalar(Scalar::Said(|| setting(Setting::Schema))),
            "current_user" | "current_role" | "session_user" | "user" => {
                Self::Scalar(Scalar::Said(|| ExprKind::SessionUser))
            }
            "now" | "current_timestamp" | "transaction_timestamp" => {
                Self::Scalar(Scalar::Said(|| {
                    said(ExprKind::CurrentTimestamp, zoned_datetime())
                }))
            }
            "localtimestamp" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentLocalTimestamp, ValueType::Timestamp)
            })),
            "current_date" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentDate, ValueType::Date)
            })),
            "current_time" => {
                Self::Scalar(Scalar::Said(|| said(ExprKind::CurrentTime, zoned_time())))
            }
            "localtime" => Self::Scalar(Scalar::Said(|| {
                said(ExprKind::CurrentLocalTime, local_time())
            })),
            "abs" => Self::Scalar(Scalar::Unary(ExprKind::Abs)),
            "ceil" | "ceiling" => Self::Scalar(Scalar::Unary(ExprKind::Ceil)),
            "floor" => Self::Scalar(Scalar::Unary(ExprKind::Floor)),
            "sqrt" => Self::Scalar(Scalar::Unary(ExprKind::Sqrt)),
            "exp" => Self::Scalar(Scalar::Unary(ExprKind::Exp)),
            "ln" => Self::Scalar(Scalar::Unary(ExprKind::Ln)),
            "log10" => Self::Scalar(Scalar::Unary(ExprKind::Log10)),
            "mod" => Self::Scalar(Scalar::Binary(ExprKind::Mod)),
            "power" | "pow" => Self::Scalar(Scalar::Binary(ExprKind::Power)),
            "jsonb_agg" | "json_agg" => Self::JsonAggregate(JsonAggregate::Array),
            "jsonb_object_agg" | "json_object_agg" => Self::JsonAggregate(JsonAggregate::Object),
            name => Self::Scalar(Scalar::Json(JsonFunction::named(name)?)),
        })
    }
}

impl Scalar {
    /// The call with `values`, or `None` when the count of arguments does not fit.
    fn apply(self, values: Vec<Expr>) -> Option<ExprKind> {
        match self {
            Self::Coalesce if !values.is_empty() => Some(ExprKind::Coalesce(values)),
            Self::Said(say) => values.is_empty().then(say),
            Self::Coalesce => None,
            Self::Json(function) => Some(json(function, values)),
            Self::Upper | Self::Lower | Self::NullIf | Self::Unary(_) | Self::Binary(_) => {
                let mut values = values.into_iter();
                let first = Box::new(values.next()?);
                let second = values.next();
                match (self, second, values.next()) {
                    (Self::Upper, None, None) => Some(ExprKind::Upper(first)),
                    (Self::Lower, None, None) => Some(ExprKind::Lower(first)),
                    (Self::NullIf, Some(second), None) => {
                        Some(ExprKind::NullIf(first, Box::new(second)))
                    }
                    (Self::Unary(make), None, None) => Some(make(first)),
                    (Self::Binary(make), Some(second), None) => Some(make(first, Box::new(second))),
                    _ => None,
                }
            }
        }
    }
}

/// `function` of `arguments`, of which a quoted literal is a list of texts, `{a,b}`, where only
/// that is wanted.
fn json(function: JsonFunction, arguments: Vec<Expr>) -> ExprKind {
    let takes_texts = matches!(
        function,
        JsonFunction::ExistsAny
            | JsonFunction::ExistsAll
            | JsonFunction::DeletePath
            | JsonFunction::Set
    );
    let arguments = arguments.into_iter().enumerate();
    let args = arguments.map(|(place, argument)| {
        if place == 1 && takes_texts {
            literal::said(argument, &texts())
        } else {
            argument
        }
    });
    ExprKind::FunctionCall {
        name: ObjectName::simple(function.name()),
        args: args.collect(),
        distinct: false,
    }
}

/// The type of what `function` gives.
fn result(function: JsonFunction) -> ValueType {
    match function.result() {
        JsonResult::Document => ValueType::Json,
        JsonResult::Text => text(),
        JsonResult::Truth => ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        },
        JsonResult::Count => ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        },
    }
}

/// `text`
const fn text() -> ValueType {
    ValueType::String {
        min_length: None,
        max_length: None,
    }
}

/// `text[]`
fn texts() -> ValueType {
    ValueType::List {
        keyword: Keyword::new("LIST"),
        element_type: Box::new(text()),
        max_length: None,
    }
}

/// Whether `value` is read and not computed.
#[cfg(feature = "cypher")]
fn is_read(value: &Expr) -> bool {
    if let ExprKind::Paren(inner) | ExprKind::PropertyAccess { expr: inner, .. } = &value.kind {
        return is_read(inner);
    }
    matches!(
        value.kind,
        ExprKind::Variable(_) | ExprKind::Literal(_) | ExprKind::Parameter(_)
    )
}

/// Whether `value` is from `low` to `high`.
///
/// A column, which an index may be read by, is compared with each. What is computed is computed
/// once where the `cypher` dialect has predicates on lists, as the one element of one: were it
/// written twice, one inside another would be written four times, and so on.
fn between(value: Expr, (low, high): (Expr, Expr)) -> ExprKind {
    let within = |value: Expr| {
        ExprKind::And(
            Box::new(compare(value.clone(), CmpOp::Ge, low)),
            Box::new(compare(value, CmpOp::Le, high)),
        )
    };
    #[cfg(feature = "cypher")]
    if !is_read(&value) {
        let each = Expr::new(ExprKind::Variable(String::from(EACH)));
        return ExprKind::ListPredicate {
            quantifier: leaph_gql::ast::ListQuantifier::Any,
            variable: String::from(EACH),
            list: Box::new(Expr::new(ExprKind::ListLiteral(vec![value]))),
            predicate: Box::new(Expr::new(within(each))),
        };
    }
    within(value)
}

/// `left op right`.
pub(crate) fn compare(left: Expr, op: CmpOp, right: Expr) -> Expr {
    Expr::new(ExprKind::Compare {
        left: Box::new(left),
        op,
        right: Box::new(right),
    })
}

/// `declared` without its `NOT NULL`.
fn nullable(declared: &ValueType) -> ValueType {
    if let ValueType::NotNull(inner) = declared {
        return nullable(inner);
    }
    declared.clone()
}

/// What a `when` is that an interval is added to.
fn moved(when: ValueType) -> ValueType {
    if when == ValueType::Date {
        return ValueType::Timestamp;
    }
    when
}

/// The midnight that `date` starts with.
fn midnight(date: Expr) -> Expr {
    Expr::new(ExprKind::Cast {
        expr: Box::new(date),
        target: ValueType::Timestamp,
    })
}

/// `kind`, which the clock or the session says, as SQL has it: a `target`.
fn said(kind: ExprKind, target: ValueType) -> ExprKind {
    ExprKind::Cast {
        expr: Box::new(Expr::new(kind)),
        target,
    }
}

/// What the host says of `setting`.
fn setting(setting: Setting) -> ExprKind {
    said(ExprKind::Parameter(setting.parameter().to_owned()), text())
}

/// `TIMESTAMP WITH TIME ZONE`
fn zoned_datetime() -> ValueType {
    ValueType::ZonedDateTime {
        keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
    }
}

/// `TIME WITH TIME ZONE`
fn zoned_time() -> ValueType {
    ValueType::ZonedTime {
        keyword: Keyword::new("TIME WITH TIME ZONE"),
    }
}

/// `TIME WITHOUT TIME ZONE`
fn local_time() -> ValueType {
    ValueType::LocalTime {
        keyword: Keyword::new("TIME WITHOUT TIME ZONE"),
    }
}
