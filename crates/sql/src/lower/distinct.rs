//! The first row of each of several groups, as `DISTINCT ON` keeps it.

use leaph_gql::ast::{
    CmpOp, Expr, ExprKind, FilterStatement, GroupByClause, OrderByClause, ReturnItem,
    SimpleQueryStatement, WindowFrame, WindowFunction, WindowItem, WindowStatement,
};
use leaph_gql::token::Span;

use super::from::named;
use super::{return_item, variable};

/// The statements that leave the first row for each value of `keys`, by what `order_by` puts
/// first of rows that have `items`; `n` tells its variable from others.
pub(super) fn first_of_each(
    keys: Vec<Expr>,
    order_by: Option<&OrderByClause>,
    items: &[ReturnItem],
    n: usize,
) -> [SimpleQueryStatement; 2] {
    let mut order_by = order_by.cloned();
    for key in order_by.iter_mut().flat_map(|order_by| &mut order_by.items) {
        // The items have their names only once the rows are returned.
        if let Some(item) = items.iter().find(|item| is_named(item, &key.expr)) {
            key.expr = item.expr.clone();
        }
    }
    let number = format!("__f{n}");
    let window = WindowStatement {
        span: Span::DUMMY,
        partition_by: keys,
        order_by,
        items: vec![WindowItem {
            variable: number.clone(),
            function: WindowFunction::RowNumber,
            frame: WindowFrame::standard(),
        }],
    };
    let is_first = FilterStatement {
        span: Span::DUMMY,
        where_keyword: true,
        condition: Expr::new(ExprKind::Compare {
            left: Box::new(variable(number)),
            op: CmpOp::Eq,
            right: Box::new(Expr::int(1)),
        }),
    };
    [
        SimpleQueryStatement::Window(window),
        SimpleQueryStatement::Filter(is_first),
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
