//! The rows that a function in PL/pgSQL gives: those of each step that gives some, in their order.

use std::iter;

use leaph_gql::Value;
use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, LetBinding, LetStatement, LinearQueryStatement, SetOp,
    SimpleQueryStatement, ValueType,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::{Bound, Names, binding, fit, listed, property, record};
use crate::error::{Giver, Location, Misgiven, Misroutine, SqlError};
use crate::lower::expr::{Scope, nullable};
use crate::lower::fitting::is_kept_as;
use crate::lower::function::call;
use crate::lower::returning::each_of;
use crate::lower::routine::{of_literal, spelt};
use crate::lower::shown::Look;
use crate::lower::subquery::{Subqueries, field};
use crate::lower::table::{Column, Presence};
use crate::lower::trigger::either;
use crate::lower::{
    Nest, derived, filter_statement as filter, linear, return_item, returning_items, variable,
};
use crate::syntax::ast as sql;

/// The rows that a function gives.
#[derive(Clone)]
pub(super) struct Parts {
    /// What the variables that have their values begin with.
    prefix: String,
    /// What their columns are called, and the type of each.
    columns: Vec<(String, ValueType)>,
    /// What gives some of them each.
    all: Vec<LinearQueryStatement>,
}

/// A row that a step gives: what reads each value, and the type of that, if it is known.
type Given = Vec<(Expr, Option<ValueType>)>;

/// What gives some rows: the step and where it is, the name of what is true where it does, and the
/// rows.
type Giving<'g> = ((Giver, Location), Option<&'g str>, &'g sql::Yield);

fn nothing() -> Expr {
    Expr::new(ExprKind::Literal(Value::Null))
}

/// `LET` with these `bindings`.
const fn bound(bindings: Vec<LetBinding>) -> SimpleQueryStatement {
    SimpleQueryStatement::Let(LetStatement {
        span: Span::DUMMY,
        bindings,
    })
}

/// The statement that binds the rows that `program`, which is called `at` this place, gives, number
/// `n` of the subqueries, and their columns.
pub(in crate::lower) fn given_rows(
    program: &sql::Program,
    (nest, at): (Nest<'_>, Location),
    n: usize,
) -> Result<derived::Bound, SqlError> {
    let asking = Subqueries::new(nest);
    let outer = Scope::nested(&[], nest.outer).lowering(&asking);
    let parts = Parts {
        prefix: format!("__d{n}_"),
        columns: program.rows.clone().unwrap_or_default(),
        all: Vec::new(),
    };
    // What the steps are computed for, where one of them cannot be.
    let sql = sql::Expr {
        kind: sql::ExprKind::Literal(Value::Null),
        at,
    };
    let mut own = Bound::Before(&asking);
    let prefix = format!("__g{n}_");
    let mut names = Names::of(
        program,
        (&prefix, &mut own),
        (Some(&outer), Some(parts)),
        &sql,
    )?;
    fit(&program.value)?;
    let holds = names.scope(Some(&asking)).expr(&program.value);
    let holds = holds.map_err(|why| names.of_record(why))?;
    if !matches!(holds.kind, ExprKind::Literal(Value::Bool(true))) {
        // It is an error where it is not true.
        let name = format!("{prefix}ok");
        own.push(binding(name.clone(), holds));
        asking.ask(filter(variable(name)));
    }
    let parts = names.gives.take();
    drop(names);
    let parts = parts.map(Parts::together);
    let (rows, columns) = parts.unwrap_or_else(|| (bound(Vec::new()), Vec::new()));
    let mut all = asking.into_calls();
    all.push(rows);
    let items = columns.iter().filter_map(|column: &Column| {
        let ExprKind::Variable(name) = &column.read.kind else {
            return None;
        };
        Some(return_item(column.read.clone(), name.clone()))
    });
    let items = returning_items(items.collect());
    let body = linear(all, Some(items));
    Ok((crate::lower::call(body, Presence::Required), columns))
}

/// The statement that binds the rows of the `list` whose steps are around it, number `n` of the
/// subqueries, and their `columns`.
pub(in crate::lower) fn listed_rows(
    (list, columns): (&str, &[(String, ValueType)]),
    nest: Nest<'_>,
    n: usize,
) -> Result<derived::Bound, SqlError> {
    let around = Scope::nested(&[], nest.outer);
    let (rows, _) = around.column(None, &sql::Name::quoted(list))?;
    let each = format!("__d{n}");
    let columns = columns.iter().enumerate();
    let columns = columns.map(|(place, (name, value_type))| Column {
        name: name.clone(),
        read: property(&each, field(place)),
        look: Look {
            value_type: Some(nullable(value_type)),
            ..Look::PLAIN
        },
    });
    let columns = columns.collect();
    Ok((each_of(each, rows), columns))
}

impl Parts {
    /// What gives rows of these `columns`, which come to the end of a list.
    pub(super) const fn of_list(columns: Vec<(String, ValueType)>) -> Self {
        Self {
            prefix: String::new(),
            columns,
            all: Vec::new(),
        }
    }

    /// What the variable is called that has column `place`.
    fn variable(&self, place: usize) -> String {
        format!("{}{place}", self.prefix)
    }

    /// What the variable is called that has each row of the list that comes next.
    fn each(&self) -> String {
        format!("{}r{}", self.prefix, self.all.len())
    }

    /// Adds the rows that `parts` bind, each of which is this `row`, where `path` is true.
    fn add(&mut self, path: Option<Expr>, parts: Vec<SimpleQueryStatement>, row: Given) {
        let columns = row.into_iter().zip(&self.columns).enumerate();
        let items = columns.map(|(place, ((value, own), (_, wanted)))| {
            return_item(made(value, own.as_ref(), wanted), self.variable(place))
        });
        let items = returning_items(items.collect());
        // Nothing is asked for where it is not given.
        let parts = path.map(filter).into_iter().chain(parts);
        self.all.push(linear(parts.collect(), Some(items)).left);
    }

    /// What binds all of them, and their columns.
    fn together(mut self) -> derived::Bound {
        if self.all.is_empty() {
            let never = Expr::new(ExprKind::Literal(Value::Bool(false)));
            let row = self.columns.iter().map(|_| (nothing(), None)).collect();
            self.add(Some(never), Vec::new(), row);
        }
        let columns = self.columns.iter().enumerate();
        let columns = columns.map(|(place, (name, value_type))| Column {
            name: name.clone(),
            read: variable(self.variable(place)),
            look: Look {
                value_type: Some(nullable(value_type)),
                ..Look::PLAIN
            },
        });
        let columns = columns.collect();
        let mut all = self.all.into_iter();
        let first = all.next();
        let all = CompositeQueryExpr {
            span: Span::DUMMY,
            left: first.unwrap_or_else(|| linear(Vec::new(), None).left),
            rest: all.map(|part| (SetOp::UnionAll, part)).collect(),
        };
        (crate::lower::call(all, Presence::Required), columns)
    }

    /// Refuses a row that the step `by` gives unless it has the columns that it is to have:
    /// `types` are those of its values, where they are known.
    fn fit(
        &self,
        (by, at): (Giver, Location),
        types: &[Option<ValueType>],
    ) -> Result<(), SqlError> {
        let refused = |why| {
            let why = Misroutine::Given { by, why };
            SqlError::Routine { at, why }
        };
        if types.len() != self.columns.len() {
            return Err(refused(Misgiven::Count {
                given: types.len(),
                wanted: self.columns.len(),
            }));
        }
        for (place, (own, (name, wanted))) in (1..).zip(types.iter().zip(&self.columns)) {
            if let Some(own) = own.as_ref().filter(|own| !is_kept_as(own, wanted)) {
                return Err(refused(Misgiven::Column {
                    name: name.clone(),
                    place,
                    declared: spelt(wanted),
                    of: spelt(own),
                }));
            }
        }
        Ok(())
    }
}

/// `value`, of the type `own` if that is known, as one of the type `wanted`.
fn made(value: Expr, own: Option<&ValueType>, wanted: &ValueType) -> Expr {
    let wanted = nullable(wanted);
    if own.map(nullable).as_ref() == Some(&wanted) {
        return value;
    }
    Expr::new(ExprKind::Cast {
        expr: Box::new(value),
        target: wanted,
    })
}

impl Names<'_> {
    /// The columns of the rows that the list `name` has, each as a field of `row`.
    fn of_list(&self, name: &str, row: &str) -> Option<Given> {
        let (_, columns) = self.lists.iter().find(|(list, _)| list == name)?;
        let columns = columns.iter().enumerate();
        let columns = columns.map(|(place, (_, look))| {
            let value = property(row, field(place));
            (value, look.value_type.clone())
        });
        Some(columns.collect())
    }

    /// What one row has that the step `by` gives of these values or this record.
    fn one_row(
        &self,
        by: (Giver, Location),
        rows: &sql::Yield,
        asking: Option<&Subqueries<'_>>,
    ) -> Result<Option<Given>, SqlError> {
        let row = match rows {
            sql::Yield::Query(_) | sql::Yield::Rows(_) => return Ok(None),
            sql::Yield::Values(values) => {
                // Each has been made what the column is of.
                let columns = self.gives.iter().flat_map(|gives| &gives.columns);
                let scope = self.scope(asking);
                let values = values.iter().zip(columns);
                let values =
                    values.map(|(value, (_, own))| Ok((scope.expr(value)?, Some(own.clone()))));
                values.collect::<Result<Vec<_>, SqlError>>()?
            }
            sql::Yield::Record(name) => {
                let columns = self.record(name).iter();
                let columns = columns.map(|one| (one.read.clone(), one.look.value_type.clone()));
                let columns: Vec<_> = columns.collect();
                self.fitting(by, &columns)?;
                columns
            }
        };
        Ok(Some(row))
    }

    /// Refuses `row` unless it has the columns that the function is to give.
    fn fitting(&self, by: (Giver, Location), row: &Given) -> Result<(), SqlError> {
        let types: Vec<_> = row.iter().map(|(_, own)| own.clone()).collect();
        self.gives
            .as_ref()
            .map_or(Ok(()), |gives| gives.fit(by, &types))
    }

    /// Gives the rows of a step that is in no loop.
    pub(super) fn give_rows(
        &mut self,
        (by, path, rows): Giving<'_>,
        asking: Option<&Subqueries<'_>>,
    ) -> Result<(), SqlError> {
        let path = self.path(path)?;
        let (parts, row) = match rows {
            sql::Yield::Values(_) | sql::Yield::Record(_) => {
                let row = self.one_row(by, rows, asking)?;
                (Vec::new(), row.unwrap_or_default())
            }
            sql::Yield::Query(query) => {
                let Some(asking) = asking else {
                    return Ok(());
                };
                let (rows, columns) = asking.every_row(query, self.scope(Some(asking)))?;
                let literals = query.items.iter().map(sql::SelectItem::expr);
                let literals = literals.map(|item| item.and_then(of_literal));
                let literals = literals.chain(iter::repeat(None));
                let row = columns.into_iter().zip(literals);
                let row = row.map(|(column, literal)| {
                    let own = column.look.value_type.or(literal);
                    (column.read, own)
                });
                let row: Vec<_> = row.collect();
                self.fitting(by, &row)?;
                (vec![rows], row)
            }
            sql::Yield::Rows(name) => {
                let list = self.column(None, name)?.read;
                let gives = self.gives.as_ref();
                let each = gives.map_or_else(String::new, Parts::each);
                let row = match self.of_list(name, &each) {
                    Some(row) => {
                        self.fitting(by, &row)?;
                        row
                    }
                    None => self.of_each(&each),
                };
                (vec![each_of(each, list)], row)
            }
        };
        if let Some(gives) = &mut self.gives {
            gives.add(path, parts, row);
        }
        Ok(())
    }

    /// What reads the value of the function's own name `path`, if it is given.
    fn path(&self, path: Option<&str>) -> Result<Option<Expr>, SqlError> {
        let path = path.map(|path| self.column(None, path));
        Ok(path.transpose()?.map(|column| column.read))
    }

    /// What `row` has, which is one that a loop gave.
    fn of_each(&self, row: &str) -> Given {
        let columns = self.gives.iter().flat_map(|gives| &gives.columns);
        let columns = columns.enumerate();
        let columns = columns.map(|(place, _)| (property(row, field(place)), None));
        columns.collect()
    }

    /// Adds the rows of a step to the end of `list`, in a loop.
    pub(super) fn add_to<'s>(
        &mut self,
        (list, computed): (&str, String),
        (by, path, rows): Giving<'_>,
        (bound, asking): (&mut Bound<'s>, Option<&'s Subqueries<'s>>),
    ) -> Result<(), SqlError> {
        let path = self.path(path)?;
        let before = self.column(None, list)?.read;
        let (function, more) = if let Some(row) = self.one_row(by, rows, asking)? {
            let columns = self.gives.iter().flat_map(|gives| &gives.columns);
            let fields = row.into_iter().zip(columns).enumerate();
            let fields = fields.map(|(place, ((value, own), (_, wanted)))| {
                (field(place), made(value, own.as_ref(), wanted))
            });
            (PostgresFunction::Appended, record(fields.collect()))
        } else {
            let sql::Yield::Rows(name) = rows else {
                return Ok(());
            };
            if let Some(row) = self.of_list(name, "") {
                self.fitting(by, &row)?;
            }
            (PostgresFunction::Catenated, self.column(None, name)?.read)
        };
        let mut all = Expr::new(call(function.name(), vec![before.clone(), more]));
        if let Some(path) = path {
            all = either(path, all, before);
        }
        bound.push(binding(computed.clone(), all));
        self.give(None, vec![listed(list, computed)])
    }
}
