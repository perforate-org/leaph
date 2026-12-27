//! Several values that are compared as one: `(a, b) < (c, d)`, and whether two are the same.

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, Expr, ExprKind};
use leaph_gql::chain::balanced;
use leaph_gql::postgres::PostgresFunction;

use super::expr::{Scope, compare, is_read};
use super::function::call;
use super::row::{Fields, where_found};
use crate::error::{Construct, SqlError};
use crate::label::ranked;
use crate::syntax::ast as sql;

/// What is looked for among the rows of a subquery: `values op ANY (SELECT …)`.
pub(super) struct Sought {
    values: Vec<Expr>,
    op: CmpOp,
}

impl Sought {
    /// How many values a row is to have.
    pub(super) const fn width(&self) -> usize {
        self.values.len()
    }

    /// Whether the row of `items` is one of those looked for. An index may find a row by an item
    /// that is on the left.
    pub(super) fn is_met_by(&self, items: Vec<Expr>) -> Expr {
        if self.op == CmpOp::Eq {
            return compared(items.into_iter().zip(self.values.iter().cloned()), self.op);
        }
        compared(self.values.iter().cloned().zip(items), self.op)
    }
}

impl Scope<'_> {
    /// `value op ANY (…)`.
    pub(super) fn sought(self, value: &sql::Expr, op: CmpOp) -> Result<Sought, SqlError> {
        let values = entries(value).iter().map(|value| self.asked(value));
        let values = values.collect::<Result<Vec<_>, _>>()?;
        if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
            refuse_nested(value)?;
            for entry in entries(value) {
                self.refuse_labels(entry)?;
            }
        }
        Ok(Sought { values, op })
    }

    /// `left op right`.
    ///
    /// Rows are compared by another function, so that what is in `right` takes little of the stack.
    pub(super) fn compared(
        self,
        left: &sql::Expr,
        op: CmpOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        if self.fields(left)?.is_some() || self.fields(right)?.is_some() {
            return self.compared_by_fields(left, op, right);
        }
        if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
            refuse_nested(left)?;
            refuse_nested(right)?;
            self.refuse_row(left)?;
            self.refuse_row(right)?;
        }
        let (left, right) = self.sides(left, op, right)?;
        Ok(ExprKind::Compare {
            left: Box::new(left),
            op,
            right: Box::new(right),
        })
    }

    /// `left` and `right`, each beside the other, as `op` compares them: where it goes by which is
    /// less, labels are their places.
    fn sides(
        self,
        left: &sql::Expr,
        op: CmpOp,
        right: &sql::Expr,
    ) -> Result<(Expr, Expr), SqlError> {
        let sides = (self.beside(left, right)?, self.beside(right, left)?);
        if matches!(op, CmpOp::Eq | CmpOp::Ne) {
            return Ok(sides);
        }
        let of = self.common_of([left, right]);
        Ok((ranked(sides.0, of.as_ref()), ranked(sides.1, of.as_ref())))
    }

    /// The same where one of them is a row.
    fn compared_by_fields(
        self,
        left: &sql::Expr,
        op: CmpOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let is_same = match op {
            CmpOp::Eq => Some(sql::Negation::Plain),
            CmpOp::Ne => Some(sql::Negation::Negated),
            CmpOp::Lt | CmpOp::Le | CmpOp::Gt | CmpOp::Ge => None,
        };
        if is_same.is_none() {
            refuse_nested(left)?;
            refuse_nested(right)?;
        }
        match (self.fields(left)?, self.fields(right)?) {
            (Some(Fields::Stated(_)), Some(Fields::Stated(_))) => {
                if is_same.is_none() {
                    for entry in entries(left).iter().chain(entries(right)) {
                        self.refuse_row(entry)?;
                    }
                }
                Ok(compared(self.pairs(left, op, right)?, op).kind)
            }
            // In the row of a table what is NULL is the same as what else is.
            (Some(ours), Some(theirs)) => {
                let refused = || SqlError::unsupported(Construct::Expression, left.at);
                let is_same = is_same.ok_or_else(refused)?;
                let is_distinct = either(
                    self.pairs(left, CmpOp::Eq, right)?
                        .map(is_distinct)
                        .collect(),
                );
                let whole = match is_same {
                    sql::Negation::Plain => Expr::new(ExprKind::Not(Box::new(is_distinct))),
                    sql::Negation::Negated => is_distinct,
                };
                Ok(where_found([ours, theirs], whole).kind)
            }
            (Some(Fields::Read { .. }), None) | (None, Some(Fields::Read { .. }))
                if is_same.is_some() =>
            {
                Ok(ExprKind::Compare {
                    left: Box::new(self.beside(left, right)?),
                    op,
                    right: Box::new(self.beside(right, left)?),
                })
            }
            (Some(_), None) | (None, Some(_) | None) => {
                Err(SqlError::unsupported(Construct::Expression, left.at))
            }
        }
    }

    /// The values of two rows side by side, as `op` compares them.
    fn pairs(
        self,
        left: &sql::Expr,
        op: CmpOp,
        right: &sql::Expr,
    ) -> Result<impl DoubleEndedIterator<Item = (Expr, Expr)> + use<>, SqlError> {
        let (Some(ours), Some(theirs)) = (self.fields(left)?, self.fields(right)?) else {
            return Err(SqlError::unsupported(Construct::Expression, left.at));
        };
        let (ours, theirs) = (ours.all(), theirs.all());
        if ours.len() != theirs.len() {
            return Err(SqlError::unsupported(Construct::Expression, right.at));
        }
        let pairs = ours.iter().zip(theirs);
        let pairs = pairs.map(|(ours, theirs)| self.sides(ours, op, theirs));
        Ok(pairs.collect::<Result<Vec<_>, _>>()?.into_iter())
    }

    /// `value IS [NOT] NULL`, which a row is where each of its values is.
    pub(super) fn is_null(
        self,
        value: &sql::Expr,
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        let is = |value: &sql::Expr| {
            let value = Box::new(self.expr(value)?);
            Ok(match negation {
                sql::Negation::Plain => ExprKind::IsNull(value),
                sql::Negation::Negated => ExprKind::IsNotNull(value),
            })
        };
        let Some(fields) = self.fields(value)? else {
            return is(value);
        };
        let each = fields.all().iter().map(|field| is(field).map(Expr::new));
        let each = each.collect::<Result<_, SqlError>>()?;
        Ok(joined(each, ExprKind::And).kind)
    }

    /// `tuple [NOT] IN (list)`.
    pub(super) fn tuple_in(
        self,
        tuple: &sql::Expr,
        list: &[sql::Expr],
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        let mut any = Vec::with_capacity(list.len());
        for other in list {
            let pairs: Vec<_> = self.pairs(tuple, CmpOp::Eq, other)?.collect();
            // It is written once for each of the list.
            if list.len() > 1 && !pairs.iter().all(|(own, _)| is_read(own)) {
                return Err(SqlError::unsupported(Construct::Expression, tuple.at));
            }
            any.push(compared(pairs.into_iter(), CmpOp::Eq));
        }
        let any = either(any);
        Ok(match negation {
            sql::Negation::Plain => any.kind,
            sql::Negation::Negated => ExprKind::Not(Box::new(any)),
        })
    }

    /// `left IS [NOT] DISTINCT FROM right`.
    pub(super) fn is_distinct(
        self,
        left: &sql::Expr,
        right: &sql::Expr,
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        let any = match (self.fields(left)?, self.fields(right)?) {
            (Some(Fields::Stated(_)), _) | (_, Some(Fields::Stated(_))) | (Some(_), Some(_)) => {
                either(
                    self.pairs(left, CmpOp::Eq, right)?
                        .map(is_distinct)
                        .collect(),
                )
            }
            (Some(Fields::Read { .. }) | None, None) | (None, Some(Fields::Read { .. })) => {
                is_distinct((self.beside(left, right)?, self.beside(right, left)?))
            }
        };
        Ok(match negation {
            sql::Negation::Plain => any.kind,
            sql::Negation::Negated => ExprKind::Not(Box::new(any)),
        })
    }
}

/// Whether one value is another than the other, where NULL is one too.
fn is_distinct((one, other): (Expr, Expr)) -> Expr {
    Expr::new(call(PostgresFunction::Distinct.name(), vec![one, other]))
}

/// The values of `value`, which is one of its own unless it is a tuple.
pub(super) fn entries(value: &sql::Expr) -> &[sql::Expr] {
    if let sql::ExprKind::Tuple(entries) = &value.kind {
        entries
    } else {
        std::slice::from_ref(value)
    }
}

/// Refuses `tuple` where one of its values has within it what is written twice. It is so itself,
/// and those one in another would be four times, and so on.
fn refuse_nested(tuple: &sql::Expr) -> Result<(), SqlError> {
    let is_twice = |expr: &sql::Expr| {
        matches!(
            expr.kind,
            sql::ExprKind::Tuple(_) | sql::ExprKind::Between { .. }
        )
    };
    if entries(tuple).iter().any(|entry| entry.any(&is_twice)) {
        return Err(SqlError::unsupported(Construct::Expression, tuple.at));
    }
    Ok(())
}

/// Whether the values on the left of `pairs` are, as one, `op` those on the right.
///
/// Of `a < b` and the like the first two that are not the same decide: `(a, b) < (c, d)` is
/// `a <= c AND (a < c OR b < d)`, by the first part of which an index may find a row.
fn compared(mut pairs: impl DoubleEndedIterator<Item = (Expr, Expr)>, op: CmpOp) -> Expr {
    let or_same = match op {
        CmpOp::Eq => {
            let all = pairs.map(|(left, right)| compare(left, op, right));
            return joined(all.collect(), ExprKind::And);
        }
        CmpOp::Ne => {
            let any = pairs.map(|(left, right)| compare(left, op, right));
            return either(any.collect());
        }
        CmpOp::Lt | CmpOp::Le => CmpOp::Le,
        CmpOp::Gt | CmpOp::Ge => CmpOp::Ge,
    };
    let strictly = if or_same == CmpOp::Le {
        CmpOp::Lt
    } else {
        CmpOp::Gt
    };
    let last = pairs.next_back();
    let last = last.map(|(left, right)| compare(left, op, right));
    let first = |later: Option<Expr>, (left, right): (Expr, Expr)| {
        let is_past = compare(left.clone(), strictly, right.clone());
        let or_later = either(std::iter::once(is_past).chain(later).collect());
        let is_there = compare(left, or_same, right);
        Some(joined(vec![is_there, or_later], ExprKind::And))
    };
    let all = pairs.rfold(last, first);
    joined(all.into_iter().collect(), ExprKind::And)
}

/// Whether any of `parts` holds.
fn either(parts: Vec<Expr>) -> Expr {
    joined(parts, ExprKind::Or)
}

/// `parts` with `by` between each two.
fn joined(parts: Vec<Expr>, by: fn(Box<Expr>, Box<Expr>) -> ExprKind) -> Expr {
    let both = |left, right| Expr::new(by(Box::new(left), Box::new(right)));
    let nothing = || Expr::new(ExprKind::Literal(Value::Bool(true)));
    balanced(parts, both).unwrap_or_else(nothing)
}
