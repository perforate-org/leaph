//! The first row of each of several groups, as `DISTINCT ON` keeps it, and the rows beside the last,
//! as `FETCH FIRST … WITH TIES` does.

use leaph_gql::ast::{
    BinaryOp, CmpOp, Expr, ExprKind, GroupByClause, OrderByClause, ReturnItem,
    SimpleQueryStatement, WindowFrame, WindowFunction, WindowItem, WindowStatement,
};
use leaph_gql::token::Span;

use super::expr::compare;
use super::from::named;
use super::tally::Tally;
use super::{return_item, variable};
use crate::error::SqlError;
use crate::label::change_ranked;

/// Which of its rows a query gives, where the numbers of these are to be known for that.
pub(super) struct Chosen {
    /// What `DISTINCT ON` gives the first row of each of.
    keys: Vec<Expr>,
    /// The part of the rows that is given with those beside its last.
    part: Option<Part>,
}

/// So many of the rows, and those that are sorted beside the last of them.
pub(super) struct Part {
    /// How many.
    pub(super) count: Expr,
    /// How many are left out before.
    pub(super) offset: Expr,
}

impl Chosen {
    /// The first row for each value of `keys`, if there are any, and this `part` of those.
    pub(super) const fn new(keys: Vec<Expr>, part: Option<Part>) -> Self {
        Self { keys, part }
    }

    /// Whether the number of no row is to be known.
    pub(super) const fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.part.is_none()
    }

    /// Has the keys read what `read` makes of each.
    pub(super) fn try_map(
        &mut self,
        read: impl Fn(&Expr) -> Result<Expr, SqlError>,
    ) -> Result<(), SqlError> {
        for key in &mut self.keys {
            *key = read(key)?;
        }
        Ok(())
    }

    /// The statements that leave these of the rows that have `items`, sorted by `order_by`; `tally`
    /// tells their variables from others.
    pub(super) fn into_statements(
        self,
        order_by: Option<&OrderByClause>,
        items: &[ReturnItem],
        tally: &Tally,
    ) -> Vec<SimpleQueryStatement> {
        let mut statements = Vec::new();
        if !self.keys.is_empty() {
            statements.extend(first_of_each(self.keys, order_by, items, tally.take()));
        }
        if let Some(part) = self.part {
            statements.extend(part.with_ties(order_by, items, tally.take()));
        }
        statements
    }
}

impl Part {
    /// The statements that leave it, and those beside its last, of rows that have `items`, sorted by
    /// `order_by`; `n` tells their variables from others.
    fn with_ties(
        self,
        order_by: Option<&OrderByClause>,
        items: &[ReturnItem],
        n: usize,
    ) -> [SimpleQueryStatement; 2] {
        let (number, rank) = (format!("__f{n}"), format!("__f{n}_beside"));
        let numbers = [
            (number.clone(), WindowFunction::RowNumber),
            (rank.clone(), WindowFunction::Rank),
        ];
        let Self { count, offset } = self;
        let last = Expr::new(ExprKind::BinaryOp {
            left: Box::new(offset.clone()),
            op: BinaryOp::Add,
            right: Box::new(count.clone()),
        });
        let conditions = [
            compare(count, CmpOp::Gt, Expr::int(0)),
            compare(variable(number), CmpOp::Gt, offset),
            compare(variable(rank), CmpOp::Le, last),
        ];
        [
            numbered(Vec::new(), sorted(order_by, items), numbers.to_vec()),
            super::filter_statement(
                super::all(conditions.to_vec()).unwrap_or_else(|| Expr::int(1)),
            ),
        ]
    }
}

/// `order_by` as it is read before the rows are returned, when what they have is not named yet as
/// `items` say.
fn sorted(order_by: Option<&OrderByClause>, items: &[ReturnItem]) -> Option<OrderByClause> {
    let mut order_by = order_by.cloned();
    for key in order_by.iter_mut().flat_map(|order_by| &mut order_by.items) {
        change_ranked(&mut key.expr, |key| {
            if let Some(item) = items.iter().find(|item| is_named(item, key)) {
                *key = item.expr.clone();
            }
        });
    }
    order_by
}

/// The statement that binds each variable of `numbers` to the number that it says of a row among
/// those alike in `keys`, sorted by `order_by`.
fn numbered(
    keys: Vec<Expr>,
    order_by: Option<OrderByClause>,
    numbers: Vec<(String, WindowFunction)>,
) -> SimpleQueryStatement {
    let items = numbers.into_iter().map(|(variable, function)| WindowItem {
        variable,
        function,
        frame: WindowFrame::standard(),
    });
    SimpleQueryStatement::Window(WindowStatement {
        span: Span::DUMMY,
        partition_by: keys,
        order_by,
        items: items.collect(),
    })
}

/// The statements that leave the first row for each value of `keys`, by what `order_by` puts
/// first of rows that have `items`; `n` tells its variable from others.
fn first_of_each(
    keys: Vec<Expr>,
    order_by: Option<&OrderByClause>,
    items: &[ReturnItem],
    n: usize,
) -> [SimpleQueryStatement; 2] {
    let number = format!("__f{n}");
    let numbers = vec![(number.clone(), WindowFunction::RowNumber)];
    let is_first = compare(variable(number), CmpOp::Eq, Expr::int(1));
    [
        numbered(keys, sorted(order_by, items), numbers),
        super::filter_statement(is_first),
    ]
}

/// What is read of the first of the rows of each group, which are told from others by a number.
pub(super) struct Firsts {
    /// The number.
    n: usize,
    /// The values and the variables that they are bound to.
    values: Vec<(Expr, String)>,
}

impl Firsts {
    /// Nothing yet of the groups of number `n`.
    pub(super) const fn of(n: usize) -> Self {
        Self {
            n,
            values: Vec::new(),
        }
    }

    /// `value` as it is read of the first row.
    pub(super) fn keep(&mut self, value: Expr) -> Expr {
        let name = format!("__f{}_{}", self.n, self.values.len());
        self.values.push((value, name.clone()));
        variable(name)
    }

    /// `parts` and what leaves the first of their rows for each value of `key`, which is bound to
    /// `name`, and binds what is read of it.
    pub(super) fn into_statements(
        self,
        mut parts: Vec<SimpleQueryStatement>,
        name: &str,
    ) -> Vec<SimpleQueryStatement> {
        let key = variable(name.to_owned());
        if self.values.is_empty() {
            // Which of the rows it is makes no difference.
            let item = return_item(key.clone(), name.to_owned());
            let keys = GroupByClause {
                sets: Vec::new(),
                span: Span::DUMMY,
                items: vec![key],
            };
            return vec![super::groups_of(parts, vec![item], (Some(keys), None))];
        }
        parts.extend(first_of_each(vec![key], None, &[], self.n));
        parts.extend(named(self.values));
        parts
    }
}

/// Whether `key` is the name of `item`.
fn is_named(item: &ReturnItem, key: &Expr) -> bool {
    matches!(&key.kind, ExprKind::Variable(name) if item.alias.as_ref() == Some(name))
}
