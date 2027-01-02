//! What a function in PL/pgSQL comes to: each of its steps reads what those before it gave.

use leaph_gql::Value;
use leaph_gql::ast::{
    Expr, ExprKind, FixpointRows, FixpointStatement, LetBinding, ResultStatement,
    SimpleQueryStatement,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::expr::{Scope, nullable};
use super::function::{call, gives_rows};
use super::returning::each_of;
use super::routine::{is_read, of_literal};
use super::shown::Look;
use super::subquery::{Subqueries, field, is_aggregated};
use super::table::{Column, Table};
use super::trigger::either;
use super::{filter_statement as filter, linear, return_item, returning_items, variable};
use crate::error::{Construct, SqlError};
use crate::schema::Version;
use crate::syntax::ast as sql;

/// How many functions may be around each other whose values are told apart: more than an
/// expression has levels.
const MOST_AROUND: usize = 1 << 12;

/// Where the values of the steps are bound that are computed once.
pub(super) enum Bound<'a> {
    /// Where the value is that they come to.
    Here(Vec<LetBinding>),
    /// Among what is asked for before the row is there that reads it.
    Before(&'a Subqueries<'a>),
}

impl Bound<'_> {
    fn push(&mut self, binding: LetBinding) {
        match self {
            Self::Here(bindings) => bindings.push(binding),
            Self::Before(asking) => asking.bind(binding),
        }
    }
}

/// Refuses `value` if it is one of several rows, which there are none of.
pub(super) fn fit(value: &sql::Expr) -> Result<(), SqlError> {
    let of_rows = value.find(&|one| {
        is_aggregated(one) || gives_rows(one) || matches!(one.kind, sql::ExprKind::Over(_))
    });
    match of_rows {
        Some(one) => Err(SqlError::unsupported(Construct::Function, one.at)),
        None => Ok(()),
    }
}

/// The names that the steps of a function gave so far, and what reads each.
#[derive(Clone)]
pub(super) struct Names<'a> {
    /// What the table of the function's own names is called.
    own: &'a str,
    /// It, and then the rows that are read by a name.
    tables: Vec<Table>,
    /// What the columns are called and known for of each list of rows.
    lists: Vec<(String, Vec<(String, Look)>)>,
    /// What encloses the function.
    outer: Option<&'a Scope<'a>>,
}

/// What a step computes, and where.
pub(super) struct Computing<'a, 'b> {
    /// The name of it.
    pub(super) computed: String,
    /// Where what is bound once is.
    pub(super) bound: &'b mut Bound<'a>,
    /// Where the subqueries of its expressions are lowered.
    pub(super) asking: Option<&'a Subqueries<'a>>,
    /// The function.
    pub(super) sql: &'b sql::Expr,
}

/// The records that `steps` have rows of a list be, also within loops.
fn taken(steps: &[sql::Step]) -> Vec<&str> {
    let taken = steps.iter().flat_map(|step| match step {
        sql::Step::Take {
            by: sql::Taken::Record(name),
            ..
        } => vec![name.as_str()],
        sql::Step::Loop { steps, .. } => taken(steps),
        sql::Step::Take { .. }
        | sql::Step::Bind { .. }
        | sql::Step::Fetch { .. }
        | sql::Step::Change { .. }
        | sql::Step::Collect { .. } => Vec::new(),
    });
    taken.collect()
}

/// `of.name`
fn property(of: &str, name: String) -> Expr {
    Expr::new(ExprKind::PropertyAccess {
        expr: Box::new(variable(of.to_owned())),
        property: name,
    })
}

/// The record of these `fields`.
fn record(fields: Vec<(String, Expr)>) -> Expr {
    Expr::new(ExprKind::RecordLiteral(fields))
}

const fn binding(variable: String, value: Expr) -> LetBinding {
    LetBinding {
        span: Span::DUMMY,
        variable,
        value,
    }
}

impl<'a> Names<'a> {
    /// Those of `tables`, the first of which is called `own` and has what the function gives a
    /// name to, inside `outer`.
    pub(super) const fn new(
        own: &'a str,
        tables: Vec<Table>,
        outer: Option<&'a Scope<'a>>,
    ) -> Self {
        Self {
            own,
            tables,
            lists: Vec::new(),
            outer,
        }
    }

    /// The scope of them.
    pub(super) fn scope<'s>(&'s self, asking: Option<&'s Subqueries<'s>>) -> Scope<'s> {
        Scope::nested(&self.tables, self.outer).asking_in(asking)
    }

    /// The tables, the one of the function's own names first.
    pub(super) const fn tables(&mut self) -> &mut Vec<Table> {
        &mut self.tables
    }

    /// Has no record that `steps`, which are of a loop, have a row of a list be: what it is from
    /// the turn before is not carried on.
    pub(super) fn forget(&mut self, steps: &[sql::Step]) {
        for record in taken(steps) {
            self.tables.retain(|table| table.name() != record);
        }
    }

    /// Has `found` of the function's own names, or of `row`.
    pub(super) fn give(
        &mut self,
        row: Option<Version>,
        found: Vec<Column>,
    ) -> Result<(), SqlError> {
        let of = row.as_ref().map_or(self.own, |of| of.name());
        if let Some(table) = self.tables.iter_mut().find(|table| table.name() == of) {
            table.give(found);
        } else {
            // The row that a trigger is for is another from here on.
            let named = sql::Qualifier::implied(of);
            let mut table = self.scope(None).table(&named)?.clone();
            table.give(found);
            self.tables.push(table);
        }
        Ok(())
    }

    /// The column called `name` of `row`, or else of the function's own.
    pub(super) fn column(&self, row: Option<Version>, name: &str) -> Result<Column, SqlError> {
        let of = row.as_ref().map_or(self.own, |of| of.name());
        let of = sql::Qualifier::implied(of);
        let scope = self.scope(None);
        let mut columns = scope.table(&of)?.computed().unwrap_or_default().iter();
        if let Some(found) = columns.find(|column| column.name == name) {
            return Ok(found.clone());
        }
        let (read, name) = scope.column(Some(&of), &sql::Name::quoted(name))?;
        let look = Look::PLAIN;
        Ok(Column { name, read, look })
    }

    /// Takes `step`.
    pub(super) fn step(
        &mut self,
        step: &sql::Step,
        computing: Computing<'_, '_>,
    ) -> Result<(), SqlError> {
        let Computing {
            computed,
            bound,
            asking,
            sql,
        } = computing;
        match step {
            sql::Step::Bind {
                record,
                name,
                value_type,
                value,
            } => {
                fit(value)?;
                let inside = self.scope(asking);
                let own = value_type.as_ref().map(nullable);
                let own = own.or_else(|| inside.said_type(value));
                let look = Look {
                    value_type: own.or_else(|| of_literal(value)),
                    ..Look::PLAIN
                };
                let mut read = inside.expr(value)?;
                if !is_read(&read) {
                    let value = variable(computed.clone());
                    bound.push(binding(computed, std::mem::replace(&mut read, value)));
                }
                let name = name.clone();
                self.give(*record, vec![Column { name, read, look }])
            }
            sql::Step::Fetch { names, query } => {
                let inside = self.scope(asking);
                let row = inside.subqueries(sql)?;
                let row = row.looked_row(query, names.len(), inside)?;
                let columns = names.iter().cloned().zip(row);
                let columns = columns.map(|(name, (read, look))| Column { name, read, look });
                let columns = columns.collect();
                self.give(None, columns)
            }
            // Only what comes after a statement does something to another table.
            sql::Step::Change { .. } => Err(SqlError::unsupported(Construct::Statement, sql.at)),
            sql::Step::Collect { rows, query } => {
                let inside = self.scope(asking);
                let (list, columns) = inside.subqueries(sql)?.all_rows(query, inside)?;
                bound.push(binding(computed.clone(), list));
                let list = Column {
                    name: rows.clone(),
                    read: variable(computed),
                    look: Look::PLAIN,
                };
                self.lists.push((rows.clone(), columns));
                self.give(None, vec![list])
            }
            sql::Step::Take {
                by,
                path,
                rows,
                place,
            } => {
                let list = self.column(None, rows)?.read;
                let place = self.scope(asking).expr(place)?;
                let row = call(PostgresFunction::Element.name(), vec![list, place]);
                bound.push(binding(computed.clone(), Expr::new(row)));
                self.take(by, path.as_deref(), (rows, &computed))
            }
            sql::Step::Loop {
                again,
                carried,
                steps,
            } => {
                let turning = Turning {
                    again,
                    carried,
                    steps,
                };
                let computing = Computing {
                    computed,
                    bound,
                    asking,
                    sql,
                };
                self.turn(&turning, computing)
            }
        }
    }

    /// Has `by` have the columns of the row of the list `rows` that `row` is, where what is called
    /// `path` is true.
    fn take(
        &mut self,
        by: &sql::Taken,
        path: Option<&str>,
        (rows, row): (&str, &str),
    ) -> Result<(), SqlError> {
        let mut lists = self.lists.iter();
        let columns = lists.find(|(name, _)| name == rows);
        let columns = columns.map(|(_, columns)| columns.iter());
        let columns = columns.unwrap_or_default().enumerate();
        let columns = columns.map(|(place, (name, look))| Column {
            name: name.clone(),
            read: property(row, field(place)),
            look: look.clone(),
        });
        let mut columns: Vec<_> = columns.collect();
        let record = match by {
            sql::Taken::Each(names) => {
                // What is more is left, and what is less is NULL.
                let nothing = Column {
                    name: String::new(),
                    read: Expr::new(ExprKind::Literal(Value::Null)),
                    look: Look::PLAIN,
                };
                columns.resize(names.len(), nothing);
                for (column, name) in columns.iter_mut().zip(names) {
                    column.name.clone_from(name);
                }
                return self.give(None, columns);
            }
            sql::Taken::Record(record) => record,
        };
        let before = self.tables.iter();
        let before = before.skip(1).position(|table| table.name() == record);
        let before = before.map(|place| self.tables.remove(place.saturating_add(1)));
        if let Some(path) = path {
            let path = self.column(None, path)?.read;
            let before = before.as_ref().and_then(Table::computed);
            let before = before.unwrap_or_default();
            for column in &mut columns {
                let other = before.iter().find(|other| other.name == column.name);
                let other = other.map(|other| other.read.clone());
                let other = other.unwrap_or_else(|| Expr::new(ExprKind::Literal(Value::Null)));
                let read = std::mem::replace(&mut column.read, other.clone());
                column.read = either(path.clone(), read, other);
            }
        }
        self.tables.push(Table::of_columns(record.clone(), columns));
        Ok(())
    }

    /// Takes the steps of a loop for as long as it goes on.
    ///
    /// What goes on from turn to turn is a record. Where nothing is asked of the graph, the whole
    /// is one expression. Else it is a statement of the rows that come of rows, so that many rows
    /// take each turn together.
    fn turn(
        &mut self,
        turning: &Turning<'_>,
        computing: Computing<'_, '_>,
    ) -> Result<(), SqlError> {
        let Computing {
            computed,
            bound,
            sql,
            ..
        } = computing;
        let name = |place: usize| format!("{computed}_v{place}");
        let turn = format!("{computed}_t");
        self.forget(turning.steps);
        let mut inside = self.clone();
        let mut first = Vec::with_capacity(turning.carried.len());
        let mut after = Vec::with_capacity(turning.carried.len());
        for (place, one) in turning.carried.iter().enumerate() {
            let mut column = self.column(one.record, &one.name)?;
            if let Some(value_type) = &one.value_type {
                column.look.value_type = Some(nullable(value_type));
            }
            first.push((name(place), column.read));
            column.read = property(&turn, name(place));
            inside.give(one.record, vec![column.clone()])?;
            after.push((one.record, column));
        }
        let goes_on = inside.column(None, turning.again)?.read;
        let apart = match bound {
            Bound::Before(asking) if turning.steps.iter().any(sql::Step::has_call) => {
                Some((*asking, asking.apart()))
            }
            Bound::Before(_) | Bound::Here(_) => None,
        };
        let asked = apart.as_ref().map(|(_, apart)| apart);
        let mut own = asked.map_or_else(|| Bound::Here(Vec::new()), Bound::Before);
        for (place, step) in turning.steps.iter().enumerate() {
            let computing = Computing {
                computed: format!("{computed}_s{place}"),
                bound: &mut own,
                asking: asked,
                sql,
            };
            inside.step(step, computing)?;
        }
        let next = turning.carried.iter().enumerate().map(|(place, one)| {
            let column = inside.column(one.record, &one.name)?;
            Ok((name(place), column.read))
        });
        let next = next.collect::<Result<Vec<_>, SqlError>>()?;
        let bindings = match own {
            Bound::Here(bindings) => bindings,
            Bound::Before(_) => Vec::new(),
        };
        let is_apart = apart.is_some();
        if let Some((asking, apart)) = apart {
            let newest = format!("{computed}_n");
            let mut parts = vec![each_of(turn, variable(newest.clone())), filter(goes_on)];
            parts.extend(apart.into_calls());
            asking.ask(SimpleQueryStatement::Fixpoint(FixpointStatement {
                span: Span::DUMMY,
                first: Box::new(linear(Vec::new(), Some(row_of(first)))),
                newest,
                step: Box::new(linear(parts, Some(row_of(next)))),
                kept: FixpointRows::Last,
            }));
        } else {
            let value = ExprKind::Iterate {
                variable: turn,
                init: Box::new(record(first)),
                condition: Box::new(goes_on),
                step: Box::new(within(bindings, record(next))),
            };
            bound.push(binding(computed.clone(), Expr::new(value)));
        }
        for (place, (of, mut column)) in after.into_iter().enumerate() {
            column.read = if is_apart {
                variable(name(place))
            } else {
                property(&computed, name(place))
            };
            self.give(of, vec![column])?;
        }
        Ok(())
    }
}

/// A loop.
struct Turning<'a> {
    again: &'a str,
    carried: &'a [sql::Carried],
    steps: &'a [sql::Step],
}

/// `RETURN` of these `values`, each by its name.
fn row_of(values: Vec<(String, Expr)>) -> ResultStatement {
    let values = values.into_iter();
    returning_items(
        values
            .map(|(name, value)| return_item(value, name))
            .collect(),
    )
}

/// `value`, which reads what `bindings` bind.
fn within(bindings: Vec<LetBinding>, value: Expr) -> Expr {
    if bindings.is_empty() {
        return value;
    }
    Expr::new(ExprKind::LetIn {
        bindings,
        expr: Box::new(value),
    })
}

impl Scope<'_> {
    /// What `program` comes to, which is the expression `sql`.
    pub(super) fn program(
        self,
        program: &sql::Program,
        sql: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let (mut bound, prefix) = if program.has_call() {
            let asking = self.subqueries(sql)?;
            (Bound::Before(asking), asking.name())
        } else {
            let prefixes = (0..MOST_AROUND).map(|nth| format!("__f{nth}_"));
            let mut free = prefixes.filter(|prefix| !self.reads(&|name| name.starts_with(prefix)));
            (Bound::Here(Vec::new()), free.next().unwrap_or_default())
        };
        let own = Table::of_columns(program.name.clone(), Vec::new());
        let mut names = Names::new(&program.name, vec![own], Some(&self));
        for (place, step) in program.steps.iter().enumerate() {
            let computing = Computing {
                computed: format!("{prefix}s{place}"),
                bound: &mut bound,
                asking: self.asking(),
                sql,
            };
            names.step(step, computing)?;
        }
        fit(&program.value)?;
        let inside = names.scope(self.asking());
        let mut value = inside.expr(&program.value)?;
        if let Some(gives) = &program.gives {
            let record = sql::Qualifier::implied(Version::New.name());
            let fields = gives.iter().map(|name| {
                let (read, _) = inside.column(Some(&record), &sql::Name::quoted(name))?;
                Ok((name.clone(), read))
            });
            let fields = ExprKind::RecordLiteral(fields.collect::<Result<_, SqlError>>()?);
            let nothing = Expr::new(ExprKind::Literal(Value::Null));
            value = either(value, Expr::new(fields), nothing);
        }
        Ok(match bound {
            Bound::Here(bindings) => within(bindings, value).kind,
            Bound::Before(_) => value.kind,
        })
    }
}
