//! The rows that an `UPDATE` or a `DELETE` changes.
//!
//! They are bound as those of a `SELECT` from the table and from what `FROM` or `USING` joins it
//! with. A row is changed once, however many rows of the others are beside it: the first of these
//! is the one that is read.

use leaph_gql::ast::{Expr, SimpleQueryStatement};
use leaph_gql_planner::map_immediate_children_expr;

use super::Nest;
use super::distinct::Firsts;
use super::expr::{EACH, Scope};
use super::from::From;
use super::returning::is_of_before;
use super::subquery::Subqueries;
use super::table::Table;
use super::window::reads;
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// The rows of a table that a statement changes, and those beside them.
pub(super) struct Aim<'q, 'n> {
    /// What binds them.
    from: From<'q>,
    /// The table and then those that it is joined with.
    tables: Vec<Table>,
    /// How often each row of the table is among them.
    meeting: sql::Meeting,
    /// What is asked for the values that are set.
    asking: Subqueries<'n>,
    /// Where the statement is lowered.
    nest: Nest<'n>,
}

impl<'q, 'n> Aim<'q, 'n> {
    /// The rows of `table` with those of `others` that `filter` accepts.
    pub(super) fn at(
        table: Table,
        others: &'q [sql::FromItem],
        filter: Option<&'q sql::Expr>,
        nest: Nest<'n>,
    ) -> Result<Self, SqlError> {
        let from = From::changed(table, others, filter, nest)?;
        let mut tables = from.tables.clone();
        tables.sort_by_key(Table::place);
        Ok(Self {
            from,
            tables,
            meeting: match others {
                [] => sql::Meeting::Once,
                [item] if item.is_merged() => sql::Meeting::Once,
                _ => sql::Meeting::Again,
            },
            asking: Subqueries::new(nest),
            nest,
        })
    }

    /// The table and those that it is joined with.
    pub(super) fn tables(&self) -> &[Table] {
        &self.tables
    }

    /// What the values that are set may read.
    pub(super) fn scope(&self) -> Scope<'_> {
        Scope::nested(&self.tables, self.nest.outer).lowering(&self.asking)
    }

    /// The statements that bind each row of the table to `own`, its variable, once; the values
    /// `before` it is changed, and what is read of the others `after`, are read of the first of
    /// the rows beside it.
    pub(super) fn into_rows<'e>(
        self,
        own: &str,
        before: impl Iterator<Item = &'e mut Expr>,
        after: impl Iterator<Item = &'e mut Expr>,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let calls = self.asking.into_calls();
        let parts = self.from.into_parts(self.nest, calls, None)?;
        if self.meeting == sql::Meeting::Once {
            return Ok(parts);
        }
        let mut firsts = Firsts::of(self.nest.tally.take());
        for value in before {
            *value = firsts.keep(value.clone());
        }
        for value in after {
            *value = of_others(value, own, &mut firsts);
        }
        Ok(firsts.into_statements(parts, own))
    }
}

/// `expr`, with what it reads of others than the variable `own` kept by `firsts`.
fn of_others(expr: &Expr, own: &str, firsts: &mut Firsts) -> Expr {
    let stays = |name: &str| name == own || name == EACH || is_of_before(name);
    if !reads(expr, &|name| !stays(name)) {
        return expr.clone();
    }
    if !reads(expr, &stays) {
        return firsts.keep(expr.clone());
    }
    map_immediate_children_expr(expr, |child| of_others(child, own, firsts))
}
