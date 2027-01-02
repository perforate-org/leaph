//! `RETURNING`: the rows that a change to a table gives back.
//!
//! A change ends in the rows it changed, as GQL has it, where each is asked for: `INSERT` of
//! several rows, which one GQL `INSERT` adds at once, then tells them apart again with a `FOR`
//! over what it added, and `DELETE` reads what it is to return before it takes the rows away.
//!
//! What is asked of other rows is asked of those that were there before the statement, while the
//! row that is given back is as the change leaves it. Such a change is therefore done aside: it
//! ends in all there is to read of its rows, and a query of those gives back what is asked for.

use leaph_gql::ast::{
    AsideStatement, CompositeQueryExpr, Expr, ExprKind, ForStatement, LetBinding, LetStatement,
    ReturnItem, SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql_planner::linear_query_referenced_variables;

use super::expr::Scope;
use super::subquery::Subqueries;
use super::table::{Kept, Table};
use super::window::reads;
use super::{Called, Heading, Nest, Selected, linear, return_item, returning_items, variable};
use crate::error::{Construct, Position, SqlError};
use crate::syntax::ast as sql;

/// The rows that a change ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rows {
    /// Whatever it takes to make the change.
    Any,
    /// One for each row of the table that is changed.
    Each,
}

/// What the names begin with of the variables that hold what rows were before a change.
const WAS: &str = "__was";

/// Whether the variable `name` holds what a row was before it is changed.
pub(super) fn is_of_before(name: &str) -> bool {
    name.starts_with(WAS)
}

/// What becomes of the rows that a change returns.
pub(crate) enum Fate {
    /// They are new.
    Added,
    /// They have other values than before.
    Changed,
    /// They are no more.
    Gone,
    /// They are new, or those that this one reads have other values.
    #[cfg(feature = "cypher")]
    Met(Box<Table>),
}

impl Fate {
    /// The rows of `table` as they were, of what is `kept` of them, and as they are then.
    fn sides(&self, table: &Table, kept: &mut Kept) -> Result<[Table; 2], SqlError> {
        let now = table.clone();
        Ok(match self {
            Self::Added => [table.without_row()?, now],
            Self::Changed => [table.kept(kept)?, now],
            Self::Gone => [now, table.without_row()?],
            #[cfg(feature = "cypher")]
            Self::Met(there) => [there.kept(kept)?, now],
        })
    }
}

/// What a change gives back.
pub(crate) struct Returning {
    /// What that is.
    given: Back,
    /// What the rows were before the change, as far as it is read, and the variables that hold it.
    was: Vec<(String, Expr)>,
}

/// What the rows that a change ends in give back.
enum Back {
    /// Nothing, after rows that are these.
    Nothing(Rows),
    /// These columns of each row that is changed.
    Columns(Selected),
    /// These items of each row that is changed, to the query that gives back what is asked for.
    Asked(Vec<ReturnItem>, Query),
}

/// What gives back the columns of rows that a change has ended in.
pub(crate) struct Query {
    /// The variable that holds the list of those rows.
    held: String,
    /// What binds each of them, and asks for what the columns read.
    parts: Vec<SimpleQueryStatement>,
    /// The columns.
    selected: Selected,
}

/// A change with what it gives back.
pub(crate) struct Ended {
    /// What is done before the body, which need not be the change itself.
    pub(crate) before: Vec<SimpleQueryStatement>,
    /// What gives the rows.
    pub(crate) body: CompositeQueryExpr,
    /// What SQL calls each column.
    pub(crate) headings: Vec<Heading>,
}

impl Returning {
    /// `items` of each row of `changed`, read of it, the first of `tables`, and of the others; or
    /// `rows` when there are no items.
    pub(super) fn of(
        returned: &sql::Returned,
        rows: Rows,
        (changed, fate, tables): (&sql::TableRef, &Fate, &[Table]),
        nest: Nest<'_>,
    ) -> Result<Self, SqlError> {
        let items = &returned.items;
        if items.is_empty() {
            return Ok(Self::nothing(rows));
        }
        let around = Scope::nested(tables, nest.outer);
        let mut exprs = items.iter().filter_map(sql::SelectItem::expr);
        exprs.try_for_each(|expr| around.fit_rows(expr, Position::Returning))?;
        let mut before = Kept::by(WAS.to_owned());
        let sides = sides(returned, tables, |table| fate.sides(table, &mut before))?;
        let mut given = if items.iter().any(sql::SelectItem::has_call) {
            Back::asked(items, (tables, &sides), nest)?
        } else {
            let around = Scope::nested(&sides, nest.outer);
            Back::Columns(Selected::lower(items, &Called::AsWritten, |_| {
                Scope::nested(tables, Some(&around))
            })?)
        };
        if let Back::Columns(selected) | Back::Asked(_, Query { selected, .. }) = &given
            && selected.has_aggregate()
        {
            return Err(SqlError::unsupported(Construct::Function, changed.at));
        }
        let items = given.items();
        let is_read = |held: &String| {
            items
                .iter()
                .any(|item| reads(&item.expr, &|own| own == held))
        };
        let was = before.only(is_read);
        Ok(Self { given, was })
    }

    /// Nothing, after rows that are these.
    pub(super) const fn nothing(rows: Rows) -> Self {
        Self::by(Back::Nothing(rows))
    }

    /// These columns of each row.
    pub(super) const fn columns(selected: Selected) -> Self {
        Self::by(Back::Columns(selected))
    }

    const fn by(given: Back) -> Self {
        Self {
            given,
            was: Vec::new(),
        }
    }

    /// The statement that binds what the rows were before the change, if that is read.
    pub(super) fn was(&mut self) -> Option<SimpleQueryStatement> {
        let was = std::mem::take(&mut self.was).into_iter();
        let was = was.map(|(variable, value)| LetBinding {
            span: Span::DUMMY,
            variable,
            value,
        });
        let was: Vec<_> = was.collect();
        (!was.is_empty()).then(|| bind(was))
    }

    /// What it reads.
    pub(crate) fn values(&mut self) -> impl Iterator<Item = &mut Expr> {
        self.given.items().iter_mut().map(|item| &mut item.expr)
    }

    /// The rows that the change is to end in.
    pub(crate) const fn rows(&self) -> Rows {
        match &self.given {
            Back::Nothing(rows) => *rows,
            Back::Columns(_) | Back::Asked(..) => Rows::Each,
        }
    }

    /// The statement that keeps what is to be returned of rows that go, if anything is.
    pub(crate) fn kept(&mut self) -> Option<SimpleQueryStatement> {
        let bindings = self.values().enumerate().map(|(n, value)| {
            let bound = format!("__returned{n}");
            LetBinding {
                span: Span::DUMMY,
                variable: bound.clone(),
                value: std::mem::replace(value, variable(bound)),
            }
        });
        let bindings: Vec<LetBinding> = bindings.collect();
        (!bindings.is_empty()).then(|| bind(bindings))
    }

    /// The change that `parts` make, ended in what it returns once that is `called` as it is to
    /// be.
    pub(crate) fn ending(
        self,
        parts: Vec<SimpleQueryStatement>,
        called: impl FnOnce(&mut Selected),
    ) -> Ended {
        let (aside, parts, mut selected) = match self.given {
            Back::Nothing(_) => {
                return Ended {
                    before: Vec::new(),
                    body: linear(parts, None),
                    headings: Vec::new(),
                };
            }
            Back::Columns(selected) => (None, parts, selected),
            Back::Asked(items, query) => {
                let change = AsideStatement {
                    span: Span::DUMMY,
                    variable: query.held,
                    body: Box::new(linear(parts, Some(returning_items(items)))),
                };
                let aside = SimpleQueryStatement::Aside(change);
                (Some(aside), query.parts, query.selected)
            }
        };
        called(&mut selected);
        Ended {
            before: aside.into_iter().collect(),
            body: linear(parts, Some(returning_items(selected.items))),
            headings: selected.names,
        }
    }
}

/// The tables that `returned` calls the rows of the first of `tables` by, as they were and as they
/// are, which `fate` tells. One that is called so already is meant before these.
fn sides(
    returned: &sql::Returned,
    tables: &[Table],
    fate: impl FnOnce(&Table) -> Result<[Table; 2], SqlError>,
) -> Result<Vec<Table>, SqlError> {
    let is_taken = |name: &String| {
        let name = sql::Qualifier::implied(name);
        tables.iter().any(|table| table.is_named(&name))
    };
    let [old, new] = [&returned.old, &returned.new];
    let same = old.as_ref().filter(|_| old == new);
    let taken = [old, new].into_iter().flatten().find(|name| is_taken(name));
    if let Some(twice) = same.or(taken) {
        return Err(SqlError::DuplicateTable(twice.clone()));
    }
    let named =
        |said: &Option<String>, plain: &str| said.clone().unwrap_or_else(|| plain.to_owned());
    // A table that says no columns of its own has none of these.
    let sides = tables.first().and_then(|table| fate(table).ok());
    let sides =
        sides.map(|[was, is]| vec![was.called(named(old, "old")), is.called(named(new, "new"))]);
    Ok(sides.unwrap_or_default())
}

impl Back {
    /// `items`, which ask for more than is in the rows of `tables`.
    fn asked(
        items: &[sql::SelectItem],
        (tables, sides): (&[Table], &[Table]),
        nest: Nest<'_>,
    ) -> Result<Self, SqlError> {
        let n = nest.tally.take();
        let mut kept = Kept::by(format!("__k{n}"));
        let mut kept_of = |tables: &[Table]| {
            let tables = tables.iter().map(|table| table.kept(&mut kept));
            tables.collect::<Result<Vec<Table>, _>>()
        };
        let (tables, sides) = (kept_of(tables)?, kept_of(sides)?);
        let around = Scope::nested(&sides, nest.outer);
        let asking = Subqueries::new(nest);
        let selected = Selected::lower(items, &Called::AsWritten, |_| {
            Scope::nested(&tables, Some(&around)).lowering(&asking)
        })?;
        let asks = linear(
            asking.into_calls(),
            Some(returning_items(selected.items.clone())),
        );
        let read = linear_query_referenced_variables(&asks.left);
        let row = format!("__d{n}");
        let kept = kept.read(|name| read.contains(name));
        let bindings = kept.iter().map(|(name, _)| LetBinding {
            span: Span::DUMMY,
            variable: name.clone(),
            value: Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(variable(row.clone())),
                property: name.clone(),
            }),
        });
        let bindings = bind(bindings.collect());
        let held = format!("__w{n}");
        let mut parts = vec![each_of(row, variable(held.clone())), bindings];
        parts.extend(asks.left.parts);
        let kept = kept
            .into_iter()
            .map(|(name, value)| return_item(value, name));
        let query = Query {
            held,
            parts,
            selected,
        };
        Ok(Self::Asked(kept.collect(), query))
    }

    /// The items that the change returns.
    fn items(&mut self) -> &mut [ReturnItem] {
        match self {
            Self::Nothing(_) => &mut [],
            Self::Columns(selected) => &mut selected.items,
            Self::Asked(items, _) => items,
        }
    }
}

/// `LET` of `bindings`.
const fn bind(bindings: Vec<LetBinding>) -> SimpleQueryStatement {
    SimpleQueryStatement::Let(LetStatement {
        span: Span::DUMMY,
        bindings,
    })
}

/// What the rows that an `INSERT` adds bind to, and what tells them apart afterwards.
pub(crate) enum Added {
    /// Each to a name of its own.
    Apart,
    /// The only one to the variable of the table.
    Alone,
}

impl Added {
    /// How `count` rows are bound that are to be told apart as `rows` says.
    pub(crate) const fn of(count: usize, rows: Rows) -> Self {
        match (count, rows) {
            (1, Rows::Each) => Self::Alone,
            _ => Self::Apart,
        }
    }

    /// The variable of row `n`: `of_table`, or else `prefix` and the number.
    pub(crate) fn variable(&self, n: usize, of_table: &str, prefix: &str) -> String {
        match self {
            Self::Apart => format!("{prefix}{n}"),
            Self::Alone => of_table.to_owned(),
        }
    }
}

/// `FOR variable IN [entries]`: a row for each of `entries`.
pub(crate) fn each(variable: String, entries: Vec<Expr>) -> SimpleQueryStatement {
    each_of(variable, Expr::new(ExprKind::ListLiteral(entries)))
}

/// `FOR variable IN list`: a row for each entry of `list`.
pub(crate) const fn each_of(variable: String, list: Expr) -> SimpleQueryStatement {
    SimpleQueryStatement::For(ForStatement {
        span: Span::DUMMY,
        variable,
        list,
        ordinality: None,
    })
}
