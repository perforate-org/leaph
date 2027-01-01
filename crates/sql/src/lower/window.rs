//! Window functions: what is made of the rows around each row.
//!
//! GQL has no words for one, so that `function(…) OVER (…)` is a variable that a
//! [`WindowStatement`] binds after all rows are there and before any is returned. Those over rows
//! that are parted and ordered alike are one statement, and one that is written twice is one
//! variable.

mod carried;

use std::cell::RefCell;

use leaph_gql::ast::{
    Expr, ExprKind, FrameUnit, OrderByClause, SimpleQueryStatement, ValueType, WindowFrame,
    WindowFunction, WindowItem, WindowStatement,
};
use leaph_gql::token::Span;
use leaph_gql_planner::for_each_immediate_child_expr;

pub(super) use self::carried::{Carried, Carrying};
use super::day::midnight;
use super::expr::Scope;
use super::function::{float, is_aggregate};
use super::tally::Tally;
use super::{has_aggregate, variable};
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Miswindow, Position, SqlError};
use crate::literal;
use crate::syntax::ast as sql;

/// Where a window function may be called.
#[derive(Clone, Copy)]
pub(super) enum Windowing<'a> {
    /// Not where the expression is.
    Nowhere,
    /// Not there, which is within another.
    Within,
    /// There, and it is one of these.
    Here(&'a Windows<'a>),
}

impl Windowing<'_> {
    /// Where one may be within the arguments of a function of several rows.
    pub(super) const fn inside(self) -> Self {
        match self {
            Self::Nowhere => Self::Nowhere,
            Self::Within | Self::Here(_) => Self::Within,
        }
    }
}

/// The windows of a query, and what is made of them.
pub(super) struct Windows<'a> {
    /// Those that `WINDOW` names.
    named: Vec<(&'a str, Written<'a>)>,
    /// What numbers the variables.
    tally: &'a Tally,
    /// What binds the variables.
    statements: RefCell<Vec<WindowStatement>>,
}

/// A window as it is written, with what it has of the one that it names.
#[derive(Clone, Copy)]
struct Written<'a> {
    /// `PARTITION BY`.
    partition_by: &'a [sql::Expr],
    /// `ORDER BY`.
    order_by: &'a [sql::OrderKey],
    /// The frame, when it says so.
    frame: Option<&'a WindowFrame<sql::Expr>>,
}

/// A window in GQL.
struct Window {
    /// What the rows of a part are alike in.
    partition_by: Vec<Expr>,
    /// Their order.
    order_by: Option<OrderByClause>,
    /// Those that go into the value of each.
    frame: WindowFrame,
}

impl<'a> Windows<'a> {
    /// The windows of `query`, whose tables `scope` has, and nothing made of them yet.
    pub(super) fn of(
        query: &'a sql::Query,
        scope: Scope<'_>,
        tally: &'a Tally,
    ) -> Result<Self, SqlError> {
        let mut windows = Self {
            named: Vec::with_capacity(query.windows.len()),
            tally,
            statements: RefCell::new(Vec::new()),
        };
        for (name, spec) in &query.windows {
            if windows.named(name).is_some() {
                let why = Miswindow::Twice(name.clone());
                return Err(SqlError::Window { at: spec.at, why });
            }
            let written = windows.written(spec)?;
            // One that nothing is made of may read no more than another.
            let _window = scope.window(&written)?;
            windows.named.push((name, written));
        }
        Ok(windows)
    }

    /// The window that is called `name`.
    fn named(&self, name: &str) -> Option<Written<'a>> {
        let mut named = self.named.iter();
        named.find(|(own, _)| *own == name).map(|(_, own)| *own)
    }

    /// The window that is `spec`, which may be like one of those with a name.
    fn written<'w>(&self, spec: &'w sql::WindowSpec) -> Result<Written<'w>, SqlError>
    where
        'a: 'w,
    {
        let refused = |why| SqlError::Window { at: spec.at, why };
        let mut written = Written {
            partition_by: &spec.partition_by,
            order_by: &spec.order_by,
            frame: spec.frame.as_ref(),
        };
        if let Some((name, at)) = &spec.like {
            let like = self.named(name);
            let like = like.ok_or_else(|| no_window(name, *at))?;
            if !spec.partition_by.is_empty() {
                return Err(refused(Miswindow::Partition(name.clone())));
            }
            if !spec.order_by.is_empty() && !like.order_by.is_empty() {
                return Err(refused(Miswindow::Order(name.clone())));
            }
            if like.frame.is_some() {
                return Err(refused(Miswindow::Framed(name.clone())));
            }
            written.partition_by = like.partition_by;
            if spec.order_by.is_empty() {
                written.order_by = like.order_by;
            }
        }
        if let Some(frame) = written.frame {
            check(frame, written.order_by).map_err(refused)?;
        }
        Ok(written)
    }

    /// The variable that is `function` of the rows of `window`.
    fn bind(&self, window: Window, function: WindowFunction) -> Expr {
        let mut statements = self.statements.borrow_mut();
        let is_alike = |statement: &&mut WindowStatement| {
            statement.partition_by == window.partition_by && statement.order_by == window.order_by
        };
        let is_it = |item: &&WindowItem| item.function == function && item.frame == window.frame;
        let mut alike = statements.iter_mut().find(is_alike);
        let known = alike.as_ref().and_then(|own| own.items.iter().find(is_it));
        if let Some(known) = known {
            return variable(known.variable.clone());
        }
        let name = format!("{OWN}{}", self.tally.take());
        let item = WindowItem {
            variable: name.clone(),
            function,
            frame: window.frame,
        };
        if let Some(alike) = &mut alike {
            alike.items.push(item);
        } else {
            statements.push(WindowStatement {
                span: Span::DUMMY,
                partition_by: window.partition_by,
                order_by: window.order_by,
                items: vec![item],
            });
        }
        variable(name)
    }

    /// Whether nothing is made of any.
    pub(super) fn is_empty(&self) -> bool {
        self.statements.borrow().is_empty()
    }

    /// Whether what is made of them reads what is made of groups of rows.
    pub(super) fn has_aggregate(&self) -> bool {
        self.statements.borrow().iter().any(|statement| {
            let mut has = false;
            let keys = statement.order_by.iter().flat_map(|order| &order.items);
            let mut seen = |expr: &Expr| has = has || has_aggregate(expr);
            statement.partition_by.iter().for_each(&mut seen);
            keys.for_each(|key| seen(&key.expr));
            for item in &statement.items {
                item.function.for_each(&mut seen);
                if let WindowFunction::Aggregate(aggregate) = &item.function {
                    for_each_immediate_child_expr(aggregate, &mut seen);
                }
            }
            has
        })
    }

    /// Has all of them read what `read` makes of each expression, but for the aggregates among
    /// the functions: of these `within` makes others.
    pub(super) fn try_map(
        &mut self,
        read: impl Fn(&Expr) -> Result<Expr, SqlError>,
        within: impl Fn(&Expr) -> Result<Expr, SqlError>,
    ) -> Result<(), SqlError> {
        for statement in self.statements.get_mut() {
            for key in &mut statement.partition_by {
                *key = read(key)?;
            }
            let order_by = statement.order_by.iter_mut();
            for key in order_by.flat_map(|order| &mut order.items) {
                key.expr = read(&key.expr)?;
            }
            for item in &mut statement.items {
                item.function = if let WindowFunction::Aggregate(aggregate) = &item.function {
                    WindowFunction::Aggregate(within(aggregate)?)
                } else {
                    let same = |aggregate: &Expr| Ok(aggregate.clone());
                    item.function.try_map(&read, same)?
                };
            }
        }
        Ok(())
    }

    /// The statements that bind the variables.
    pub(super) fn into_statements(self) -> impl Iterator<Item = SimpleQueryStatement> {
        let statements = self.statements.into_inner().into_iter();
        statements.map(SimpleQueryStatement::Window)
    }
}

/// What the variables that a window statement binds begin with.
const OWN: &str = "__w";

/// Whether `name` is of a variable that a window statement binds.
fn is_own(name: &str) -> bool {
    let number = name.strip_prefix(OWN);
    number.is_some_and(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// That there is no window called `name`, as `at` has it.
fn no_window(name: &str, at: Location) -> SqlError {
    SqlError::NoWindow {
        name: name.to_owned(),
        at,
    }
}

/// Refuses `expr` when a window function is in it, which `at` cannot have.
pub(super) fn refuse(expr: &Expr, at: Location) -> Result<(), SqlError> {
    if reads(expr, &is_own) {
        let why = Miswindow::Place(Some(Position::GroupBy));
        return Err(SqlError::Window { at, why });
    }
    Ok(())
}

/// Whether `expr` reads a variable whose name `is_it`.
pub(super) fn reads(expr: &Expr, is_it: &dyn Fn(&str) -> bool) -> bool {
    let mut does = matches!(&expr.kind, ExprKind::Variable(name) if is_it(name));
    for_each_immediate_child_expr(expr, |child| does = does || reads(child, is_it));
    does
}

/// Refuses a `frame` of rows in the order of `order_by` that has no meaning.
fn check(frame: &WindowFrame<sql::Expr>, order_by: &[sql::OrderKey]) -> Result<(), Miswindow> {
    match frame.unit {
        FrameUnit::Groups if order_by.is_empty() => Err(Miswindow::Groups),
        FrameUnit::Range if has_offset(frame) && order_by.len() != 1 => Err(Miswindow::Range),
        FrameUnit::Groups | FrameUnit::Range | FrameUnit::Rows => Ok(()),
    }
}

/// Whether a bound of `frame` is so far from the row.
fn has_offset(frame: &WindowFrame<sql::Expr>) -> bool {
    let mut has = false;
    frame.for_each_expr(|_| has = true);
    has
}

impl Scope<'_> {
    /// `written` in GQL.
    fn window(self, written: &Written<'_>) -> Result<Window, SqlError> {
        let keys = written.order_by.iter().map(|key| &key.expr);
        let mut all = written.partition_by.iter().chain(keys);
        all.try_for_each(|key| Self::fit_groups(key, Position::Window))?;
        let partition_by = written.partition_by.iter().map(|key| self.expr(key));
        let partition_by = partition_by.collect::<Result<_, _>>()?;
        let by_distance = written
            .frame
            .filter(|frame| frame.unit == FrameUnit::Range && has_offset(frame))
            .and(written.order_by.first())
            .and_then(|key| self.type_of(&key.expr));
        let mut items = self.sorting(written.order_by)?;
        if by_distance == Some(ValueType::Date) {
            // So much before a date is a timestamp.
            for item in &mut items {
                item.expr = midnight(item.expr.clone());
            }
        }
        let distance = match by_distance {
            Some(key) if leaph_gql::type_check::types::is_temporal_vt(&key) => ValueType::Duration,
            Some(key) => key,
            None => ColumnType::Int8.value_type(),
        };
        let constant = Scope::new(&[]);
        let is_counted = written
            .frame
            .is_some_and(|frame| frame.unit != FrameUnit::Range);
        let frame = written.frame.map(|frame| {
            frame.try_map(|offset| {
                let offset = constant.expr(offset)?;
                Ok::<_, SqlError>(if is_counted {
                    literal::beside(offset, &distance)
                } else {
                    literal::said(offset, &distance)
                })
            })
        });
        Ok(Window {
            partition_by,
            order_by: (!items.is_empty()).then_some(OrderByClause {
                span: Span::DUMMY,
                items,
            }),
            frame: frame.transpose()?.unwrap_or(WindowFrame::standard()),
        })
    }

    /// `function(…) OVER window`.
    pub(super) fn over(self, over: &sql::Over, call: &sql::Expr) -> Result<ExprKind, SqlError> {
        let refused = |why| SqlError::Window { at: call.at, why };
        let windows = match self.windowing() {
            Windowing::Nowhere => return Err(refused(Miswindow::Place(None))),
            Windowing::Within => return Err(refused(Miswindow::Nested)),
            Windowing::Here(windows) => windows,
        };
        let sql::Over { function, window } = over;
        let is_whole =
            function.order_by.is_empty() && matches!(function.duplicates, sql::Duplicates::All);
        if !is_whole {
            return Err(SqlError::unsupported(Construct::Window, call.at));
        }
        let written = match window {
            sql::Window::Named(name, at) => {
                let named = windows.named(name);
                named.ok_or_else(|| no_window(name, *at))?
            }
            sql::Window::Written(spec) => windows.written(spec)?,
        };
        let inside = self.in_window();
        let mut window = inside.window(&written)?;
        if let Some(ranked) = Ranked::named(&function.name) {
            if function.filter.is_some() {
                return Err(SqlError::unsupported(Construct::Window, call.at));
            }
            if !ranked.goes_by_frame() {
                window.frame = WindowFrame::standard();
            }
            let made = ranked.of(inside.shifted(ranked, function, call.at)?);
            let made = made.ok_or_else(|| SqlError::unsupported(Construct::Function, call.at))?;
            return Ok(windows.bind(window, made).kind);
        }
        if !is_aggregate(&function.name) {
            return Err(refused(Miswindow::NoFunction(function.name.clone())));
        }
        let made = Expr::new(inside.function_here(function, call)?);
        let bind = |aggregate| windows.bind(window, WindowFunction::Aggregate(aggregate));
        aggregated(made, bind)
            .map(|made| made.kind)
            .ok_or_else(|| SqlError::unsupported(Construct::Window, call.at))
    }

    /// The arguments of `function`, which is `ranked`. The third is taken beside the first.
    fn shifted(
        self,
        ranked: Ranked,
        function: &sql::Function,
        at: Location,
    ) -> Result<Vec<Expr>, SqlError> {
        let mut values = Vec::with_capacity(function.args.len());
        let mut first = None;
        for argument in &function.args {
            let sql::Argument::Value(value) = argument else {
                return Err(SqlError::unsupported(Construct::Function, at));
            };
            let place = values.len();
            values.push(match first {
                Some(first) if place == 2 => self.beside(value, first)?,
                _ if ranked.counts_at(place) => {
                    literal::beside(self.expr(value)?, &ColumnType::Int4.value_type())
                }
                _ => self.expr(value)?,
            });
            first = first.or(Some(value));
        }
        Ok(values)
    }
}

/// `made`, with the aggregate that it is, or that is made something else of, as `bind` has it.
/// `None` where what is made of it goes by the row beside.
fn aggregated(made: Expr, bind: impl FnOnce(Expr) -> Expr) -> Option<Expr> {
    if let ExprKind::Cast { expr, target } = made.kind {
        return aggregated(*expr, bind).map(|made| literal::cast(made, target));
    }
    let ExprKind::FunctionCall {
        name,
        args,
        distinct,
    } = made.kind
    else {
        return Some(bind(made));
    };
    let mut args = args.into_iter();
    let first = aggregated(args.next()?, bind)?;
    let rest: Vec<_> = args.collect();
    if rest.iter().any(|value| reads(value, &|_| true)) {
        return None;
    }
    let args = std::iter::once(first).chain(rest).collect();
    Some(Expr::new(ExprKind::FunctionCall {
        name,
        args,
        distinct,
    }))
}

/// A function of windows alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ranked {
    /// `row_number()`
    RowNumber,
    /// `rank()`
    Rank,
    /// `dense_rank()`
    DenseRank,
    /// `percent_rank()`
    PercentRank,
    /// `cume_dist()`
    CumeDist,
    /// `ntile(buckets)`
    Ntile,
    /// `lag(value [, offset [, default]])`
    Lag,
    /// `lead(value [, offset [, default]])`
    Lead,
    /// `first_value(value)`
    FirstValue,
    /// `last_value(value)`
    LastValue,
    /// `nth_value(value, nth)`
    NthValue,
}

impl Ranked {
    /// The function called `name` (already folded).
    pub(super) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "row_number" => Self::RowNumber,
            "rank" => Self::Rank,
            "dense_rank" => Self::DenseRank,
            "percent_rank" => Self::PercentRank,
            "cume_dist" => Self::CumeDist,
            "ntile" => Self::Ntile,
            "lag" => Self::Lag,
            "lead" => Self::Lead,
            "first_value" => Self::FirstValue,
            "last_value" => Self::LastValue,
            "nth_value" => Self::NthValue,
            _ => return None,
        })
    }

    /// The type of what it gives, unless that is one of the values that it is of.
    pub(super) fn given(self) -> Option<ValueType> {
        let column = match self {
            Self::RowNumber | Self::Rank | Self::DenseRank => ColumnType::Int8,
            Self::Ntile => ColumnType::Int4,
            Self::PercentRank | Self::CumeDist => return Some(float()),
            Self::Lag | Self::Lead | Self::FirstValue | Self::LastValue | Self::NthValue => {
                return None;
            }
        };
        Some(column.value_type())
    }

    /// Whether its argument at `place` is a count of rows or of groups of them.
    const fn counts_at(self, place: usize) -> bool {
        matches!(
            (self, place),
            (Self::Ntile, 0) | (Self::NthValue | Self::Lag | Self::Lead, 1)
        )
    }

    /// Which of `arguments` it gives one of, if it does.
    pub(super) fn among(self, arguments: &[sql::Argument]) -> impl Iterator<Item = &sql::Expr> {
        let is_shift = matches!(self, Self::Lag | Self::Lead);
        let places = arguments.iter().enumerate().filter(move |(place, _)| {
            self.given().is_none() && (*place == 0 || (*place == 2 && is_shift))
        });
        places.filter_map(|(_, argument)| match argument {
            sql::Argument::Value(value) => Some(value),
            sql::Argument::Star => None,
        })
    }

    /// Whether it is of the frame of a row, and not of all rows of the part.
    const fn goes_by_frame(self) -> bool {
        matches!(self, Self::FirstValue | Self::LastValue | Self::NthValue)
    }

    /// It of `values`, or `None` when the count of them does not fit.
    fn of(self, values: Vec<Expr>) -> Option<WindowFunction> {
        let mut values = values.into_iter();
        let (first, second, third) = (values.next(), values.next(), values.next());
        if values.next().is_some() {
            return None;
        }
        Some(match (self, first, second, third) {
            (Self::RowNumber, None, None, None) => WindowFunction::RowNumber,
            (Self::Rank, None, None, None) => WindowFunction::Rank,
            (Self::DenseRank, None, None, None) => WindowFunction::DenseRank,
            (Self::PercentRank, None, None, None) => WindowFunction::PercentRank,
            (Self::CumeDist, None, None, None) => WindowFunction::CumeDist,
            (Self::Ntile, Some(buckets), None, None) => WindowFunction::Ntile(buckets),
            (Self::FirstValue, Some(value), None, None) => WindowFunction::FirstValue(value),
            (Self::LastValue, Some(value), None, None) => WindowFunction::LastValue(value),
            (Self::NthValue, Some(value), Some(nth), None) => {
                WindowFunction::NthValue { value, nth }
            }
            (Self::Lag, Some(value), offset, default) => WindowFunction::Lag {
                value,
                offset,
                default,
            },
            (Self::Lead, Some(value), offset, default) => WindowFunction::Lead {
                value,
                offset,
                default,
            },
            _ => return None,
        })
    }
}
