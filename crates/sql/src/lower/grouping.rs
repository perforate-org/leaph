//! Several groupings of the same rows, and which of them a group is of (`GROUPING`).

use std::cell::Cell;
use std::collections::BTreeSet;

use leaph_gql::Value;
use leaph_gql::ast::{
    BinaryOp, Expr, ExprKind, GroupByClause, GroupingSet, LetBinding, LetStatement,
    SimpleQueryStatement, WhenClause,
};
use leaph_gql::token::Span;

use super::function::GROUPING;
use super::subquery::literal;
use super::tally::Tally;
use super::{Asked, Read, try_within, variable};
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// `group_by`, whose keys are `keys`: each once.
pub(super) fn clause(keys: Vec<Expr>, group_by: &sql::GroupBy) -> GroupByClause {
    let mut items = Vec::new();
    let places: Vec<_> = keys
        .into_iter()
        .map(|key| {
            items
                .iter()
                .position(|item| *item == key)
                .unwrap_or_else(|| {
                    items.push(key);
                    items.len().saturating_sub(1)
                })
        })
        .collect();
    let mut known = BTreeSet::new();
    let sets = group_by.sets.iter().flatten().filter_map(|set| {
        let items = set.iter().filter_map(|key| places.get(*key));
        let items: BTreeSet<_> = items
            .filter_map(|place| u32::try_from(*place).ok())
            .collect();
        let is_new = known.insert(items.clone());
        let is_made = is_new || matches!(group_by.duplicates, sql::Duplicates::All);
        is_made.then(|| GroupingSet {
            items: items.into_iter().collect(),
        })
    });
    let sets = sets.collect();
    GroupByClause {
        span: Span::DUMMY,
        items,
        sets,
    }
}

/// What the rows are grouped by, told apart from what the rows of a group are.
///
/// Where there are several groupings each key is bound to a variable before, to be NULL in the
/// groups of those that lack it. The same is so of a number beside it, which is no NULL
/// otherwise as the key may be: this is what `GROUPING` asks.
pub(super) struct Told {
    /// What the variables begin with.
    prefix: String,
    keys: Vec<Key>,
    /// Whether there are several.
    is_several: Several,
}

/// Whether there are several groupings.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Several {
    /// No more than one, by all keys.
    One,
    /// Some that may lack keys.
    Sets,
}

/// One of the keys.
struct Key {
    expr: Expr,
    /// Whether `GROUPING` is asked of it.
    is_asked: Cell<bool>,
}

impl Told {
    /// That of `group_by`, whose variables `tally` numbers.
    pub(super) fn of(group_by: Option<&mut GroupByClause>, tally: &Tally) -> Self {
        let mut told = Self {
            prefix: String::new(),
            keys: Vec::new(),
            is_several: Several::One,
        };
        let Some(group_by) = group_by else {
            return told;
        };
        let keys = group_by.items.iter().cloned();
        told.keys = keys
            .map(|expr| Key {
                expr,
                is_asked: Cell::new(false),
            })
            .collect();
        if !group_by.sets.is_empty() {
            told.is_several = Several::Sets;
            told.prefix = format!("__s{}_", tally.take());
            let items = group_by.items.iter_mut().enumerate();
            items.for_each(|(place, item)| *item = told.key(place));
        }
        told
    }

    /// The variable of the key at `place`.
    fn key(&self, place: usize) -> Expr {
        variable(format!("{}{place}", self.prefix))
    }

    /// The name of the one that is NULL where that key is not grouped by.
    fn mark(&self, place: usize) -> String {
        format!("{}m{place}", self.prefix)
    }

    /// Has what is `selected` of the groups, sorted by, made windows of, left by `having` and
    /// `asked` of them read the variables.
    pub(super) fn read(
        &self,
        read: Read<'_, '_>,
        having: Option<&mut Expr>,
        asked: &mut Asked<'_>,
    ) -> Result<(), SqlError> {
        let Read {
            selected,
            order_by,
            windows,
            chosen,
        } = read;
        let items = selected.items.iter_mut().map(|item| &mut item.expr);
        let sorted = order_by.into_iter().flat_map(|order| &mut order.items);
        let sorted = sorted.map(|key| &mut key.expr);
        for expr in items.chain(sorted).chain(having) {
            *expr = self.expr(expr)?;
        }
        let within = |aggregate: &Expr| try_within(aggregate, |expr| self.expr(expr));
        windows.try_map(|expr| self.expr(expr), within)?;
        chosen.try_map(|key| self.expr(key))?;
        asked.carrying.try_map(|expr| self.expr(expr))
    }

    /// `expr`, which is of a group. The values of an aggregate are of its rows.
    fn expr(&self, expr: &Expr) -> Result<Expr, SqlError> {
        if let ExprKind::FunctionCall { name, args, .. } = &expr.kind
            && matches!(name.parts.as_slice(), [name] if name == GROUPING)
        {
            return self.grouping(args);
        }
        let place = self.keys.iter().position(|key| key.expr == *expr);
        match (place, self.is_several) {
            (Some(place), Several::Sets) => Ok(self.key(place)),
            (Some(_), Several::One) => Ok(expr.clone()),
            (None, _) if matches!(expr.kind, ExprKind::Aggregate { .. }) => Ok(expr.clone()),
            (None, _) => try_within(expr, |child| self.expr(child)),
        }
    }

    /// `GROUPING(keys)`: a bit for each, the last the lowest, that is set where the group is of a
    /// grouping without it.
    fn grouping(&self, keys: &[Expr]) -> Result<Expr, SqlError> {
        let mut all = None;
        for (key, bit) in keys.iter().rev().zip(0_u32..) {
            let place = self.keys.iter().position(|own| own.expr == *key);
            let place = place.ok_or(SqlError::Grouping)?;
            // PostgreSQL has no more than 31 either, for the number to fit.
            let bit = 1_i32.checked_shl(bit).filter(|bit| *bit > 0);
            let bit = i64::from(bit.ok_or(SqlError::Grouping)?);
            if self.is_several == Several::One {
                continue;
            }
            if let Some(key) = self.keys.get(place) {
                key.is_asked.set(true);
            }
            let is_lacked = ExprKind::IsNull(Box::new(variable(self.mark(place))));
            let own = Expr::new(ExprKind::CaseSearched {
                when_clauses: vec![WhenClause {
                    span: Span::DUMMY,
                    condition: Expr::new(is_lacked),
                    result: literal(Value::Int64(bit)),
                }],
                else_clause: Some(Box::new(literal(Value::Int64(0)))),
            });
            all = Some(match all {
                None => own,
                Some(all) => Expr::new(ExprKind::BinaryOp {
                    left: Box::new(own),
                    op: BinaryOp::Add,
                    right: Box::new(all),
                }),
            });
        }
        Ok(all.unwrap_or_else(|| literal(Value::Int64(0))))
    }

    /// The statement that binds the variables, for `group_by` to group by them, if there are any.
    pub(super) fn into_statement(
        self,
        group_by: Option<&mut GroupByClause>,
    ) -> Option<SimpleQueryStatement> {
        let group_by = group_by.filter(|_| self.is_several == Several::Sets)?;
        let mut bindings = Vec::new();
        let mut bind = |variable: Expr, value: Expr| {
            if let ExprKind::Variable(variable) = variable.kind {
                bindings.push(LetBinding {
                    span: Span::DUMMY,
                    variable,
                    value,
                });
            }
        };
        for (place, key) in self.keys.iter().enumerate() {
            bind(self.key(place), key.expr.clone());
            if !key.is_asked.get() {
                continue;
            }
            let mark = variable(self.mark(place));
            bind(mark.clone(), literal(Value::Int64(0)));
            let beside = u32::try_from(group_by.items.len()).ok()?;
            group_by.items.push(mark);
            let own = u32::try_from(place).ok()?;
            for set in &mut group_by.sets {
                if set.items.contains(&own) {
                    set.items.push(beside);
                }
            }
        }
        Some(SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings,
        }))
    }
}
