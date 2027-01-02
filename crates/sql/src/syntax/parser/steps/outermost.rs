//! A query that is a statement of its own and calls functions which do something to a table.
//!
//! What it reads of tables is asked first, which gives a record for each of its rows: SQL has a
//! query see nothing of what it does itself. The functions are called for one record after the
//! other then, as they are where a function of a trigger calls them, and the rows that it gives
//! are made of the records last.

use leaph_gql::Value;
use leaph_gql::ast::SetQuantifier;

use super::super::query::selected;
use super::TEXT;
use super::writing::{Comes, Writing, is_query, is_writing, null, read};
use crate::error::{Construct, SqlError};
use crate::lower::{column_name, is_of_rows};
use crate::syntax::ast::{
    Calls, DerivedRows, Expr, ExprKind, Qualifier, Query, SelectItem, Statement, TableSource, Whole,
};
use crate::syntax::parser::Parser;

/// What the names of what only such a query has belongs to.
const NAME: &str = "\u{1}calls";

/// How much of what is given to a function is computed for each row before any is called.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Grain {
    /// Each column: the rest may be an error where no function is called.
    Column,
    /// As much as depends on nothing that is called: nothing less may be there of a group.
    Whole,
}

/// Whether `value` calls a function of the host's that sees what those before it did.
fn is_calling(value: &Expr) -> bool {
    value.any(&|one| matches!(one.kind, ExprKind::Routine(_)) && one.has_call())
}

/// Whether `value` is such a call, of one that does nothing itself.
fn is_looking(value: &Expr) -> bool {
    matches!(&value.kind, ExprKind::Routine(call) if !call.writes()) && value.has_call()
}

/// Whether `value` is there only as long as the row is.
fn is_of_row(value: &Expr) -> bool {
    matches!(value.kind, ExprKind::Column { .. } | ExprKind::Row(_))
        || is_query(value)
        || is_of_rows(value)
}

/// Whether the first rows that `query` reads are those of a function that does something.
fn is_of_call(query: &Query) -> bool {
    let first = query.from.first().map(|item| &item.first.source);
    let Some(TableSource::Derived { rows, .. }) = first else {
        return false;
    };
    matches!(rows, DerivedRows::Routine(call) if call.writes())
}

/// What `query` computes before any function is called, of which each row is a record.
struct Given {
    query: Box<Query>,
    grain: Grain,
    /// What is beside what `query` says, and what each is called.
    beside: Vec<(String, Expr)>,
}

impl Given {
    /// That of `query`, whose items that call something are `lifted`.
    fn new(mut query: Box<Query>, lifted: &[Option<String>]) -> Result<Self, SqlError> {
        let refused = |at| Err(SqlError::unsupported(Construct::Function, at));
        if !query.distinct_on.is_empty() || query.quantifier == SetQuantifier::Distinct {
            return refused(query.at);
        }
        let grouped = query.group_by.iter().flat_map(|group_by| &group_by.keys);
        for key in grouped.chain(query.order_by.iter().map(|key| &key.expr)) {
            if reads_lifted(key, &query.items, lifted) {
                return refused(key.at);
            }
        }
        let mut items = query.items.iter().filter_map(SelectItem::expr);
        let is_grouped = query.group_by.is_some()
            || query.having.is_some()
            || items.any(|item| item.any(&is_of_rows));
        let grain = if is_grouped {
            Grain::Whole
        } else {
            Grain::Column
        };
        query.quantifier = SetQuantifier::None;
        Ok(Self {
            query,
            grain,
            beside: Vec::new(),
        })
    }

    /// Has what `value` depends on of a row be computed before, and read by a name there.
    fn part(&mut self, value: &mut Expr, writing: &mut Writing) {
        let is_fixed = matches!(
            value.kind,
            ExprKind::Literal(_) | ExprKind::Parameter(_) | ExprKind::Given(..)
        );
        let is_whole = self.grain == Grain::Whole && !is_fixed && !is_calling(value);
        if is_whole || is_of_row(value) {
            let (name, at) = (writing.name(), value.at);
            let before = std::mem::replace(value, read(&name, at));
            self.beside.push((name, before));
            return;
        }
        for child in value.children_mut() {
            self.part(child, writing);
        }
    }

    /// The query, which computes all of that.
    fn finish(self) -> Box<Query> {
        let mut query = self.query;
        let beside = self.beside.into_iter();
        query
            .items
            .extend(beside.map(|(name, expr)| named(name, expr)));
        query
    }
}

/// Whether `key`, which rows are grouped or sorted by, is or may be one of `items` that is
/// `lifted`, and so not known before.
fn reads_lifted(key: &Expr, items: &[SelectItem], lifted: &[Option<String>]) -> bool {
    if let ExprKind::Literal(Value::Int64(position)) = key.kind {
        // How many a `*` is of is not known.
        let is_listed = items.iter().all(|item| item.expr().is_some());
        let place = usize::try_from(position).ok();
        let place = place.and_then(|place| place.checked_sub(1));
        let item = place.and_then(|place| lifted.get(place));
        return !is_listed || item.is_some_and(Option::is_some);
    }
    matches!(
        &key.kind,
        ExprKind::Column { table: None, column }
            if lifted.iter().flatten().any(|name| *name == column.folded)
    )
}

impl Parser<'_> {
    /// `whole`, where a query that calls a function which does something is what such a one does.
    pub(in super::super) fn called(&self, whole: Whole) -> Result<Whole, SqlError> {
        let Whole {
            asides,
            mut statement,
            length,
        } = whole;
        if asides.is_empty() {
            if let Statement::Query(query) = statement {
                statement = self.calls_of(query)?;
            } else if let Statement::Invoke(mut invoke) = statement {
                // Its procedure may be one that does something.
                if let Statement::Query(query) = invoke.does {
                    invoke.does = self.calls_of(query)?;
                }
                statement = Statement::Invoke(invoke);
            }
        }
        Ok(Whole {
            asides,
            statement,
            length,
        })
    }

    /// What `query` does.
    fn calls_of(&self, mut query: Box<Query>) -> Result<Statement, SqlError> {
        let at = query.at;
        let mut writing = Writing::new((NAME.to_owned(), at), Vec::new(), TEXT);
        writing.come_to(Comes::Nothing);
        let mut items = query.items.iter().filter_map(SelectItem::expr);
        let (given, answer) = if is_of_call(&query) {
            writing.call_in_query(&mut query)?;
            (None, query)
        } else if items.any(is_writing) {
            let mut items = query.items.iter().filter_map(SelectItem::expr);
            if items.any(|item| item.any(&is_looking)) {
                // One of these may see what another does for the row before.
                writing.add_to(self.mentions.tables.clone());
            }
            call_in_items(query, &mut writing)?
        } else {
            return Ok(Statement::Query(query));
        };
        Ok(Statement::Calls(Box::new(Calls {
            given,
            program: writing.finish(at),
            answer,
        })))
    }
}

/// Calls what is called in the items of `query`: what is given is what asks for what is read before,
/// if anything is, and the query that makes the answer of what is known of a row after.
fn call_in_items(
    mut query: Box<Query>,
    writing: &mut Writing,
) -> Result<(Option<Box<Query>>, Box<Query>), SqlError> {
    let at = query.at;
    let is_alone = query.values().is_some() && query.filter.is_none();
    let called = |item: &SelectItem| {
        let SelectItem::Expr { expr, alias } = item else {
            return None;
        };
        let is_lifted = is_alone || is_calling(expr);
        is_lifted.then(|| alias.clone().unwrap_or_else(|| column_name(expr)))
    };
    let names: Vec<_> = query.items.iter().map(called).collect();
    let mut given = None;
    let mut values = Vec::new();
    if is_alone {
        values.extend(
            std::mem::take(&mut query.items)
                .into_iter()
                .filter_map(value_of),
        );
    } else {
        let mut before = Given::new(query, &names)?;
        for (place, _) in names.iter().enumerate().filter(|(_, name)| name.is_some()) {
            let nothing = named(writing.name(), null(at));
            let item = before.query.items.get_mut(place);
            let item = item.map(|item| std::mem::replace(item, nothing));
            let Some(mut value) = item.and_then(value_of) else {
                continue;
            };
            let first = before.beside.len();
            before.part(&mut value, writing);
            values.push(value);
            // Something has its place, by which others may be named.
            if before.beside.len() > first
                && let Some(item) = before.query.items.get_mut(place)
            {
                let (name, part) = before.beside.remove(first);
                *item = named(name, part);
            }
        }
        given = Some(before.finish());
    }
    writing.call_in(&mut values.iter_mut().collect::<Vec<_>>())?;
    let mut values = values.into_iter();
    let items = names.into_iter().enumerate().map(|(place, name)| {
        let (Some(name), Some(value)) = (&name, name.as_ref().and_then(|_| values.next())) else {
            return SelectItem::TableStar(Qualifier::implied(&Calls::item(place)));
        };
        // What the rows after this one do is not to be seen.
        let (at, is_asking) = (value.at, value.has_call());
        let value = if is_asking {
            read(&writing.once(value), at)
        } else {
            value
        };
        named(name.clone(), value)
    });
    let answer = selected(items.collect(), Vec::new(), at);
    Ok((given, answer))
}

/// `expr AS alias`
const fn named(alias: String, expr: Expr) -> SelectItem {
    let alias = Some(alias);
    SelectItem::Expr { expr, alias }
}

/// The expression that `item` is.
fn value_of(item: SelectItem) -> Option<Expr> {
    match item {
        SelectItem::Expr { expr, .. } => Some(expr),
        SelectItem::Star | SelectItem::TableStar(_) => None,
    }
}
