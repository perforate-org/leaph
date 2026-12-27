//! Which outer joins of a `FROM` are inner ones, as the query asks for what no missing row has.
//!
//! `a LEFT JOIN b ON … WHERE b.x = 5` keeps no row that joins none, so `b` may be read first, by an
//! index on `x` ([Galindo-Legaria and Rosenthal]). What rejects such rows is `WHERE`, and `ON` of a
//! join further out or, for the tables within it, of the join itself: it is not true where a column
//! is `NULL`.
//!
//! [Galindo-Legaria and Rosenthal]: https://dl.acm.org/doi/10.1145/244810.244812

use std::collections::BTreeSet;

use leaph_gql::ast::TruthValue;
use leaph_gql::type_check::PropertySchema;

use crate::lower::table::{Naming, Table};
#[cfg(feature = "cypher")]
use crate::syntax::ast::Quantity;
use crate::syntax::ast::{
    Argument, Expr, ExprKind, FromItem, Join, JoinCondition, JoinKind, Name, Negation, Operator,
    TableRef, TableSource,
};

/// The names of some tables of a `FROM`.
type Names<'q> = BTreeSet<&'q str>;

/// The tables of a `FROM`, by which a column without one is found.
pub(super) struct Columns<'q> {
    /// Each that is read by its name; `None` where there is one whose columns are not known here.
    tables: Option<Vec<(&'q str, Table)>>,
}

impl<'q> Columns<'q> {
    /// Those of the tables of `items`.
    pub(super) fn of(items: &'q [FromItem], schema: &dyn PropertySchema) -> Self {
        let mut all = Vec::new();
        for item in items {
            gather(item, &mut all);
        }
        let tables = all.into_iter().map(|table| {
            let read = Table::from_sql(table, schema, Naming::AsWritten).ok();
            named(table).zip(read)
        });
        Self {
            tables: tables.collect(),
        }
    }

    /// How each join of `item` joins, in order, where the query drops what has no row of the
    /// tables in `there`; and the tables that those within the first and within each other table
    /// have rows of, too.
    pub(super) fn joined(&self, item: &'q FromItem, there: &Names<'q>) -> Joins<'q> {
        let mut there = there.clone();
        let mut within = Vec::with_capacity(item.joins.len());
        for (nth, join) in item.joins.iter().enumerate().rev() {
            let kind = kind_of(join, &before(item, nth), &there);
            let on = match &join.condition {
                JoinCondition::On(on) => self.accepted(on),
                JoinCondition::All | JoinCondition::Using(_) | JoinCondition::Natural => {
                    Names::new()
                }
            };
            let of = |keeps: bool, meets: bool| {
                let above = keeps.then(|| there.iter().copied());
                let on = meets.then(|| on.iter().copied());
                let all = above.into_iter().flatten();
                all.chain(on.into_iter().flatten()).collect::<Names<'q>>()
            };
            // What is asked further out is asked of the side whose rows are all there, and `ON` of
            // the one whose rows are not where it is not met.
            let right = of(
                matches!(kind, JoinKind::Inner | JoinKind::Right),
                matches!(kind, JoinKind::Inner | JoinKind::Left),
            );
            there = of(
                matches!(kind, JoinKind::Inner | JoinKind::Left),
                matches!(kind, JoinKind::Inner | JoinKind::Right),
            );
            within.push((kind, right));
        }
        within.reverse();
        Joins {
            first: there,
            others: within,
        }
    }

    /// The tables of which a row is there wherever `condition` is true.
    pub(super) fn accepted(&self, condition: &'q Expr) -> Names<'q> {
        match &condition.kind {
            ExprKind::Paren(of) | ExprKind::IsTruth(of, TruthValue::True, Negation::Plain) => {
                self.accepted(of)
            }
            ExprKind::Binary(left, Operator::And, right) => {
                either(self.accepted(left), self.accepted(right))
            }
            ExprKind::Binary(left, Operator::Or, right) => {
                both(&self.accepted(left), &self.accepted(right))
            }
            ExprKind::IsNull(of, Negation::Negated)
            | ExprKind::IsTruth(of, TruthValue::False, Negation::Plain)
            // No value is in what has none.
            | ExprKind::InQuery(of, _, _, Negation::Plain) => self.known(of),
            #[cfg(feature = "cypher")]
            ExprKind::Quantified {
                left: of,
                quantity: Quantity::Any,
                ..
            } => self.known(of),
            _ => self.known(condition),
        }
    }

    /// The tables of which a row is there wherever `value` is not `NULL`.
    fn known(&self, value: &'q Expr) -> Names<'q> {
        match &value.kind {
            ExprKind::Column { table, column } => match table {
                Some(table) if table.schema.is_none() => Names::from([table.table.as_str()]),
                Some(_) => Names::new(),
                None => self.owner(column).into_iter().collect(),
            },
            ExprKind::Paren(of)
            | ExprKind::Not(of)
            | ExprKind::Unary(_, of)
            | ExprKind::Cast(of, _)
            | ExprKind::InList(of, _, _)
            | ExprKind::Between { expr: of, .. } => self.known(of),
            #[cfg(feature = "cypher")]
            ExprKind::Like {
                expr: of, pattern, ..
            } => either(self.known(of), self.known(pattern)),
            ExprKind::Binary(left, operator, right) => {
                let [left, right] = [left, right].map(|of| self.known(of));
                match operator {
                    Operator::Arithmetic(_)
                    | Operator::Modulo
                    | Operator::Compare(_)
                    | Operator::Json(_)
                    | Operator::Matches(_) => either(left, right),
                    // One of them may say it alone.
                    Operator::And | Operator::Or => both(&left, &right),
                    Operator::Concat => Names::new(),
                }
            }
            ExprKind::Function(function) if STRICT.contains(&function.name.as_str()) => {
                let values = function.args.iter().filter_map(|argument| match argument {
                    Argument::Value(value) => Some(self.known(value)),
                    Argument::Star => None,
                });
                values.fold(Names::new(), either)
            }
            _ => Names::new(),
        }
    }

    /// The table that `column` is of, if there is but one that may have it.
    fn owner(&self, column: &Name) -> Option<&'q str> {
        let mut owners = self.tables.iter().flatten();
        let owner = owners.find(|(_, table)| table.may_have(column))?;
        let is_only = !owners.any(|(_, table)| table.may_have(column));
        is_only.then_some(owner.0)
    }
}

/// How the tables of a `FROM` item are joined.
pub(super) struct Joins<'q> {
    /// The tables that those within the first are asked to have rows of.
    pub(super) first: Names<'q>,
    /// How each other joins, and the same of it.
    pub(super) others: Vec<(JoinKind, Names<'q>)>,
}

/// Functions that are `NULL` where any argument is.
const STRICT: &[&str] = &[
    "abs",
    "btrim",
    "date_trunc",
    "length",
    "lower",
    "round",
    "upper",
];

/// How `join` joins its table to those named `left`, where only the rows are kept that have one of
/// each table in `there`.
fn kind_of(join: &Join, left: &Names<'_>, there: &Names<'_>) -> JoinKind {
    let mut right = Vec::new();
    inside(&join.table, &mut right);
    let has_right = right
        .into_iter()
        .filter_map(named)
        .any(|name| there.contains(name));
    let has_left = !left.is_disjoint(there);
    match join.kind {
        JoinKind::Left if has_right => JoinKind::Inner,
        JoinKind::Right if has_left => JoinKind::Inner,
        // A column that both have is that of either then, and is read so.
        JoinKind::Full if !matches!(join.condition, JoinCondition::On(_)) => JoinKind::Full,
        JoinKind::Full if has_left && has_right => JoinKind::Inner,
        JoinKind::Full if has_left => JoinKind::Left,
        JoinKind::Full if has_right => JoinKind::Right,
        kind @ (JoinKind::Inner | JoinKind::Left | JoinKind::Right | JoinKind::Full) => kind,
    }
}

/// The names of the tables of `item` before those of its join `nth`.
fn before(item: &FromItem, nth: usize) -> Names<'_> {
    let mut all = Vec::new();
    inside(&item.first, &mut all);
    for join in item.joins.iter().take(nth) {
        inside(&join.table, &mut all);
    }
    all.into_iter().filter_map(named).collect()
}

/// Adds the tables of `item` to `all`.
fn gather<'q>(item: &'q FromItem, all: &mut Vec<&'q TableRef>) {
    inside(&item.first, all);
    for join in &item.joins {
        inside(&join.table, all);
    }
}

/// Adds `table`, or those that it joins, to `all`.
fn inside<'q>(table: &'q TableRef, all: &mut Vec<&'q TableRef>) {
    if let TableSource::Joined(item) = &table.source {
        gather(item, all);
    } else {
        all.push(table);
    }
}

/// The name that `table` is read by, where it says so.
fn named(table: &TableRef) -> Option<&str> {
    let label = if let TableSource::Named { label, .. } = &table.source {
        Some(label.folded.as_str())
    } else {
        None
    };
    table.alias.as_deref().or(label)
}

fn either<'q>(mut one: Names<'q>, mut other: Names<'q>) -> Names<'q> {
    one.append(&mut other);
    one
}

fn both<'q>(one: &Names<'q>, other: &Names<'q>) -> Names<'q> {
    one.intersection(other).copied().collect()
}
