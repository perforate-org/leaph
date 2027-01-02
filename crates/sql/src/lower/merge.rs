//! `MERGE`: the rows of its source and its table are joined once, and each is then changed as the
//! first `WHEN` that is so of it says.
//!
//! What is to be done is known of every row before any is changed, as SQL has it. Each `WHEN` is
//! an `UPDATE`, a `DELETE` or an `INSERT` of its own that takes its rows of those, and what these
//! return is what the statement does.

use leaph_gql::Value;
use leaph_gql::ast::{AsideStatement, CmpOp, Expr, ExprKind, SimpleQueryStatement};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::aside::{self, Held, Holder};
use super::dml::{self, Changed};
use super::expr::{Scope, compare};
use super::function::call;
use super::returning::{Returning, Rows, each};
use super::shown::Look;
use super::subquery::collected;
use super::table::{Column, Row, Table};
use super::{
    Called, Nest, Selected, filter_statement, linear, return_item, returning_items, variable,
};
use crate::error::{Location, SqlError};
use crate::syntax::ast as sql;

/// The function that says what was done to a row, and the column that it reads.
pub(super) const MERGE_ACTION: &str = "merge_action";

/// The statements that do `merge`, and what it returns, which is `returned`; they end in `rows`.
pub(super) fn merge(
    merge: &sql::Merge,
    returned: &sql::Returned,
    nest: Nest<'_>,
    rows: Rows,
) -> Result<Changed, SqlError> {
    let (mut before, joined) = aside::of(&merge.rows, nest)?;
    if merge.meeting == sql::Meeting::Again {
        before.push(unrepeated(&joined, nest));
    }
    let nest = Nest {
        merged: Some(&joined),
        ..nest
    };
    // Something is returned of each row, so that they are counted.
    let one = sql::Returned {
        items: vec![sql::SelectItem::Expr {
            expr: sql::Expr {
                kind: sql::ExprKind::Literal(Value::Bool(true)),
                at: Location::START,
            },
            alias: None,
        }],
        ..sql::Returned::default()
    };
    let items = if returned.is_empty() { &one } else { returned };
    let n = nest.tally.take();
    let prefix = format!("__m{n}_");
    let mut done = Vec::with_capacity(merge.arms.len());
    let mut columns = Vec::new();
    for (index, arm) in merge.arms.iter().enumerate() {
        let changed = dml::change(arm, items, nest, Rows::Each)?;
        let ended = changed.ending(|selected| selected.number(&prefix));
        let (statements, held) = aside::held(ended, format!("{prefix}w{index}"), &prefix);
        before.extend(statements);
        done.push(variable(held.variable));
        columns = held.columns;
    }
    let all = Held {
        holder: Holder::Variable,
        variable: format!("{prefix}done"),
        columns,
    };
    let of_each = each(all.variable.clone(), done);
    let (of_all, columns) = all.rows(n);
    let returning = if returned.is_empty() {
        Returning::nothing(rows)
    } else {
        let every = (of_all.clone(), columns);
        let every = [Table::derived(String::new(), every, Row::Whole, n)];
        let every = Selected::lower(&[sql::SelectItem::Star], &Called::AsWritten, |_| {
            Scope::new(&every)
        })?;
        Returning::columns(every)
    };
    Ok(Changed {
        before,
        parts: vec![of_each, of_all],
        returning,
    })
}

/// The statement that refuses a row of the table that is changed for two of `joined`.
fn unrepeated(joined: &Held, nest: Nest<'_>) -> SimpleQueryStatement {
    let n = nest.tally.take();
    let (of_each, columns) = joined.rows(n);
    let read = |name: &str| {
        let mut columns = columns.iter();
        let column = columns.find(|column| column.name == name);
        column.map_or_else(
            || Expr::new(ExprKind::Literal(Value::Null)),
            |column| column.read.clone(),
        )
    };
    let is_met = compare(read(sql::MERGED_ARM), CmpOp::Lt, Expr::int(0));
    let rows = collected(read(sql::MERGED_ROW));
    let refused = call(PostgresFunction::Unrepeated.name(), vec![rows]);
    let name = format!("__u{n}");
    let refused = return_item(Expr::new(refused), name.clone());
    let body = linear(
        vec![of_each, filter_statement(is_met)],
        Some(returning_items(vec![refused])),
    );
    SimpleQueryStatement::Aside(AsideStatement {
        span: Span::DUMMY,
        variable: name,
        body: Box::new(body),
    })
}

/// The statement that binds each row of `merged`, with number `n`, and what reads it: the columns
/// of the source, and those that `*` leaves out, among them that `action` is done.
pub(super) fn rows(
    merged: &Held,
    action: sql::MergeAction,
    n: usize,
) -> (SimpleQueryStatement, Vec<Column>, Vec<Column>) {
    let (each, columns) = merged.rows(n);
    let (mut own, columns): (Vec<_>, Vec<_>) = columns
        .into_iter()
        .partition(|column| column.name.starts_with(sql::OF_MERGE));
    own.push(Column {
        name: MERGE_ACTION.to_owned(),
        read: Expr::new(ExprKind::Literal(Value::Text(action.name().to_owned()))),
        look: Look::PLAIN,
    });
    (each, columns, own)
}
