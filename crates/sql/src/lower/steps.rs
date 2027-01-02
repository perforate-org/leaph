//! What a function in PL/pgSQL comes to: each of its steps reads what those before it gave.

mod given;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use leaph_gql::Value;
use leaph_gql::ast::{
    Expr, ExprKind, FixpointRows, FixpointStatement, LetBinding, ResultStatement,
    SimpleQueryStatement, ValueType,
};
use leaph_gql::postgres::{Attempted, PostgresFunction};
use leaph_gql::token::Span;

use self::given::Parts;
pub(super) use self::given::{given_rows, listed_rows};
use super::expr::{Scope, nullable};
use super::function::{call, gives_rows};
use super::returning::each_of;
use super::routine::{is_read, of_literal};
use super::shown::Look;
use super::subquery::{Subqueries, field, is_aggregated};
use super::table::{Column, Presence, Table};
use super::trigger::either;
use super::{filter_statement as filter, linear, return_item, returning_items, variable};
use crate::error::{Construct, Misroutine, Position, SqlError};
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

/// Whether `value` is made of several rows, or several are made of it.
pub(crate) fn is_of_rows(value: &sql::Expr) -> bool {
    is_aggregated(value) || gives_rows(value) || matches!(value.kind, sql::ExprKind::Over(_))
}

/// Refuses `value` if it is one of several rows, which there are none of.
pub(super) fn fit(value: &sql::Expr) -> Result<(), SqlError> {
    match value.find(&is_of_rows) {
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
    /// The rows that it gives, if it gives rows.
    gives: Option<Parts>,
    /// The columns that records have by the end of a turn, for each loop by the name that says
    /// whether it goes on: a loop in another is taken more often than once.
    found: Rc<RefCell<Found>>,
}

/// The columns of records, for each of some loops.
type Found = BTreeMap<String, Vec<(String, Vec<(String, Look)>)>>;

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
        | sql::Step::Attempt { .. }
        | sql::Step::Bind { .. }
        | sql::Step::Fetch { .. }
        | sql::Step::Call { .. }
        | sql::Step::Change { .. }
        | sql::Step::Collect { .. }
        | sql::Step::Give { .. }
        | sql::Step::Forget(_) => Vec::new(),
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

/// What reads the list called `name`, which is bound to `computed`.
fn listed(name: &str, computed: String) -> Column {
    Column {
        name: name.to_owned(),
        read: variable(computed),
        look: Look::PLAIN,
    }
}

/// The record `name`, of these `columns`. It is its name that says which: a variable of the
/// function may be called the same as one of them.
fn row_called(name: String, columns: Vec<Column>) -> Table {
    Table::of_columns(name, columns).listed(Presence::Required)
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
    pub(super) fn new(own: &'a str, tables: Vec<Table>, outer: Option<&'a Scope<'a>>) -> Self {
        Self {
            own,
            tables,
            lists: Vec::new(),
            outer,
            gives: None,
            found: Rc::default(),
        }
    }

    /// The same, where steps give rows of these `columns`, each to the end of a list.
    pub(super) fn giving(self, columns: Vec<(String, ValueType)>) -> Self {
        Self {
            gives: Some(Parts::of_list(columns)),
            ..self
        }
    }

    /// Has the list `name`, which `read` reads, have rows of these `columns`.
    pub(super) fn have_list(
        &mut self,
        (name, read): (&str, Expr),
        columns: &[(String, ValueType)],
    ) -> Result<(), SqlError> {
        let columns = columns.iter().map(|(name, value_type)| {
            let look = Look {
                value_type: Some(nullable(value_type)),
                ..Look::PLAIN
            };
            (name.clone(), look)
        });
        self.lists.push((name.to_owned(), columns.collect()));
        let column = Column {
            name: name.to_owned(),
            read,
            look: Look::PLAIN,
        };
        self.give(None, vec![column])
    }

    /// Those that the steps of `program` give, and the `parts` of the rows that it gives, inside
    /// `outer`. What is bound once is bound in `bound` by names that begin with `prefix`.
    fn of(
        program: &'a sql::Program,
        (prefix, bound): (&str, &mut Bound<'a>),
        (outer, parts): (Option<&'a Scope<'a>>, Option<Parts>),
        sql: &sql::Expr,
    ) -> Result<Self, SqlError> {
        let own = Table::of_columns(program.name.clone(), Vec::new());
        let mut names = Self::new(&program.name, vec![own], outer);
        names.gives = parts;
        let asking = outer.and_then(|outer| outer.asking());
        for (place, step) in program.steps.iter().enumerate() {
            let computing = Computing {
                computed: format!("{prefix}s{place}"),
                bound,
                asking,
                sql,
            };
            names.step(step, computing)?;
        }
        Ok(names)
    }

    /// The scope of them.
    pub(super) fn scope<'s>(&'s self, asking: Option<&'s Subqueries<'s>>) -> Scope<'s> {
        Scope::nested(&self.tables, self.outer).asking_in(asking)
    }

    /// The tables, the one of the function's own names first.
    pub(super) const fn tables(&mut self) -> &mut Vec<Table> {
        &mut self.tables
    }

    /// Has no record that `steps`, which are of a loop, have a row of a list be, but for these
    /// `records`: what it is from the turn before is not carried on.
    pub(super) fn forget(&mut self, steps: &[sql::Step], records: &[String]) {
        for record in taken(steps) {
            if !records.iter().any(|one| one == record) {
                self.tables.retain(|table| table.name() != record);
            }
        }
    }

    /// The columns of the record that is called `name`, if it has any yet.
    fn record(&self, name: &str) -> &[Column] {
        let mut tables = self.tables.iter().skip(1);
        let table = tables.find(|table| table.name() == name);
        table.and_then(Table::computed).unwrap_or_default()
    }

    /// `why`, which is told of a record if that is where a column was sought.
    pub(super) fn of_record(&self, why: SqlError) -> SqlError {
        let SqlError::UnknownColumn {
            table: Some(record),
            column,
            at: Some(at),
            ..
        } = &why
        else {
            return why;
        };
        if !self.tables.iter().skip(1).any(|one| one.name() == record) {
            return why;
        }
        let (record, field, at) = (record.clone(), column.clone(), *at);
        let why = Misroutine::NoField { record, field };
        SqlError::Routine { at, why }
    }

    /// Whether the columns are known that records have by the end of a turn of the loop that
    /// `again` is the name of.
    pub(super) fn is_found(&self, again: &str) -> bool {
        self.found.borrow().contains_key(again)
    }

    /// Notes that `records` have the columns by then that they have `after` it.
    pub(super) fn find(&self, again: &str, records: &[String], after: &Names<'_>) {
        let found = records.iter().map(|record| {
            let columns = after.record(record).iter();
            let columns = columns.map(|column| (column.name.clone(), column.look.clone()));
            (record.clone(), columns.collect())
        });
        let found = found.collect();
        self.found.borrow_mut().insert(again.to_owned(), found);
    }

    /// The columns of `records` that go on from turn to turn of that loop, each of which they have
    /// from here on.
    pub(super) fn carried(&mut self, again: &str, records: &[String]) -> Vec<sql::Carried> {
        let found = self.found.borrow().get(again).cloned().unwrap_or_default();
        for (record, columns) in found {
            let mut own = self.record(&record).to_vec();
            for (name, look) in columns {
                if !own.iter().any(|column| column.name == name) {
                    let read = Expr::new(ExprKind::Literal(Value::Null));
                    own.push(Column { name, read, look });
                }
            }
            self.tables.retain(|table| table.name() != record);
            self.tables.push(row_called(record, own));
        }
        let carried = records.iter().flat_map(|record| {
            self.record(record).iter().map(|column| sql::Carried {
                record: Some(sql::Record::Own(record.clone())),
                name: column.name.clone(),
                value_type: None,
            })
        });
        carried.collect()
    }

    /// Has `found` of the function's own names, or of `row`.
    pub(super) fn give(
        &mut self,
        row: Option<&sql::Record>,
        found: Vec<Column>,
    ) -> Result<(), SqlError> {
        let of = row.map_or(self.own, sql::Record::name);
        if let Some(table) = self.tables.iter_mut().find(|table| table.name() == of) {
            table.give(found);
        } else if let Some(sql::Record::Own(name)) = row {
            self.tables.push(row_called(name.clone(), found));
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
    pub(super) fn column(&self, row: Option<&sql::Record>, name: &str) -> Result<Column, SqlError> {
        let of = row.map_or(self.own, sql::Record::name);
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

    /// Has none of its own variables be called one of these `names` from here on.
    fn forget_own(&mut self, names: &[String]) {
        let mut tables = self.tables.iter_mut();
        if let Some(own) = tables.find(|table| table.name() == self.own) {
            own.forget(names);
        }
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
                let value = (value, value_type.as_ref());
                self.bind((record.as_ref(), name), value, (computed, bound, asking))
            }
            sql::Step::Attempt {
                came,
                name,
                value_type,
                value,
            } => {
                let value = (value, value_type.as_ref());
                self.attempt((came, name), value, (computed, bound, asking))
            }
            sql::Step::Forget(names) => {
                self.forget_own(names);
                Ok(())
            }
            sql::Step::Fetch { names, query } if let Some(values) = query.values() => {
                let values = names.iter().zip(values);
                self.values(values, query.filter.as_ref(), (&computed, bound, asking))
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
            sql::Step::Call { .. } | sql::Step::Change { .. } => {
                Err(SqlError::unsupported(Construct::Statement, sql.at))
            }
            sql::Step::Collect { rows, query } => {
                let (list, columns) = self.list_of(query, asking, sql)?;
                self.lists.push((rows.clone(), columns));
                bound.push(binding(computed.clone(), list));
                self.give(None, vec![listed(rows, computed)])
            }
            sql::Step::Take {
                by,
                path,
                rows,
                place,
            } => {
                let place = self.scope(asking).expr(place)?;
                let row = self.row_of(rows, place)?;
                bound.push(binding(computed.clone(), row));
                self.take(by, path.as_deref(), (rows, &computed))
            }
            sql::Step::Give {
                by,
                into,
                path,
                rows,
            } => {
                let given = (*by, path.as_deref(), rows);
                match into {
                    Some(list) => self.add_to((list, computed), given, (bound, asking)),
                    None => self.give_rows(given, asking),
                }
            }
            sql::Step::Loop {
                again,
                carried,
                records,
                steps,
            } => {
                let turning = Turning {
                    again,
                    carried,
                    records,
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

    /// Has the name `name` of `record`, or of the function's own, be `value`, of this type if that
    /// is said.
    fn bind<'s>(
        &mut self,
        (record, name): (Option<&sql::Record>, &str),
        value: (&sql::Expr, Option<&ValueType>),
        (computed, bound, asking): (String, &mut Bound<'s>, Option<&'s Subqueries<'s>>),
    ) -> Result<(), SqlError> {
        fit(value.0)?;
        let (mut read, look) = self.value(value, asking)?;
        if !is_read(&read) {
            let value = variable(computed.clone());
            bound.push(binding(computed, std::mem::replace(&mut read, value)));
        }
        let name = name.to_owned();
        self.give(record, vec![Column { name, read, look }])
    }

    /// Computes `value`, of this type if that is said, or what there is to tell of the error that
    /// comes of it: the name `came` has whichever it is, and `name` has the value.
    fn attempt<'s>(
        &mut self,
        (came, name): (&str, &str),
        value: (&sql::Expr, Option<&ValueType>),
        (computed, bound, asking): (String, &mut Bound<'s>, Option<&'s Subqueries<'s>>),
    ) -> Result<(), SqlError> {
        fit(value.0)?;
        let (read, look) = self.value(value, asking)?;
        let attempt = call(PostgresFunction::Attempt.name(), vec![read]);
        bound.push(binding(computed.clone(), Expr::new(attempt)));
        let value = Column {
            name: name.to_owned(),
            read: property(&computed, Attempted::Value.name().to_owned()),
            look,
        };
        let came = Column {
            name: came.to_owned(),
            read: variable(computed),
            look: Look::PLAIN,
        };
        self.give(None, vec![value, came])
    }

    /// What reads `value`, and what is known of it: that it is of this type, if that is said.
    fn value<'s>(
        &'s self,
        (value, value_type): (&sql::Expr, Option<&ValueType>),
        asking: Option<&'s Subqueries<'s>>,
    ) -> Result<(Expr, Look), SqlError> {
        let inside = self.scope(asking);
        let own = value_type.map(nullable);
        let own = own.or_else(|| inside.said_type(value));
        let look = Look {
            value_type: own.or_else(|| of_literal(value)),
            ..Look::PLAIN
        };
        let read = inside.expr(value);
        Ok((read.map_err(|why| self.of_record(why))?, look))
    }

    /// Gives each of the function's own names its one of `values`, or NULL where `filter` is not
    /// true.
    fn values<'v, 's>(
        &mut self,
        values: impl Iterator<Item = (&'v String, &'v sql::Expr)>,
        filter: Option<&sql::Expr>,
        (computed, bound, asking): (&str, &mut Bound<'s>, Option<&'s Subqueries<'s>>),
    ) -> Result<(), SqlError> {
        let holds = match filter {
            Some(filter) => {
                let holds = self.scope(asking).truth(filter, Position::Where)?;
                let name = format!("{computed}_w");
                bound.push(binding(name.clone(), holds));
                Some(variable(name))
            }
            None => None,
        };
        let mut columns = Vec::with_capacity(values.size_hint().0);
        for (place, (name, value)) in values.enumerate() {
            let (mut read, look) = self.value((value, None), asking)?;
            if let Some(holds) = &holds {
                let nothing = Expr::new(ExprKind::Literal(Value::Null));
                read = either(holds.clone(), read, nothing);
            }
            if !is_read(&read) {
                let own = format!("{computed}_f{place}");
                let value = variable(own.clone());
                bound.push(binding(own, std::mem::replace(&mut read, value)));
            }
            let name = name.clone();
            columns.push(Column { name, read, look });
        }
        self.give(None, columns)
    }

    /// Takes `steps`, those of a loop that computes what begins with `computed`.
    fn steps<'s>(
        &mut self,
        (steps, computed): (&[sql::Step], &str),
        bound: &mut Bound<'s>,
        asking: Option<&'s Subqueries<'s>>,
        sql: &sql::Expr,
    ) -> Result<(), SqlError> {
        for (place, step) in steps.iter().enumerate() {
            let computing = Computing {
                computed: format!("{computed}_s{place}"),
                bound,
                asking,
                sql,
            };
            self.step(step, computing)?;
        }
        Ok(())
    }

    /// The list of all rows of `query`, and what its columns are called and known for.
    fn list_of<'s>(
        &'s self,
        query: &sql::Query,
        asking: Option<&'s Subqueries<'s>>,
        sql: &sql::Expr,
    ) -> Result<(Expr, Vec<(String, Look)>), SqlError> {
        let inside = self.scope(asking);
        inside.subqueries(sql)?.all_rows(query, inside)
    }

    /// The row of the list `rows` that is at this `place`.
    fn row_of(&self, rows: &str, place: Expr) -> Result<Expr, SqlError> {
        let list = self.column(None, rows)?.read;
        let row = call(PostgresFunction::Element.name(), vec![list, place]);
        Ok(Expr::new(row))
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
            for other in before {
                if !columns.iter().any(|column| column.name == other.name) {
                    let read = Expr::new(ExprKind::Literal(Value::Null));
                    columns.push(Column {
                        read,
                        ..other.clone()
                    });
                }
            }
            for column in &mut columns {
                let other = before.iter().find(|other| other.name == column.name);
                let other = other.map(|other| other.read.clone());
                let other = other.unwrap_or_else(|| Expr::new(ExprKind::Literal(Value::Null)));
                let read = std::mem::replace(&mut column.read, other.clone());
                column.read = either(path.clone(), read, other);
            }
        }
        self.tables.push(row_called(record.clone(), columns));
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
            asking: around,
            sql,
        } = computing;
        if !turning.records.is_empty() && !self.is_found(turning.again) {
            let mut after = self.clone();
            let apart = around.map(Subqueries::apart);
            let mut own = match &apart {
                Some(apart) => Bound::Before(apart),
                None => Bound::Here(Vec::new()),
            };
            let steps = (turning.steps, computed.as_str());
            after.steps(steps, &mut own, apart.as_ref(), sql)?;
            self.find(turning.again, turning.records, &after);
        }
        let of_records = self.carried(turning.again, turning.records);
        let carried = [turning.carried, of_records.as_slice()].concat();
        let name = |place: usize| format!("{computed}_v{place}");
        let turn = format!("{computed}_t");
        self.forget(turning.steps, turning.records);
        let mut inside = self.clone();
        let mut first = Vec::with_capacity(carried.len());
        let mut after = Vec::with_capacity(carried.len());
        for (place, one) in carried.iter().enumerate() {
            let record = one.record.as_ref();
            let mut column = self.column(record, &one.name)?;
            if let Some(value_type) = &one.value_type {
                column.look.value_type = Some(nullable(value_type));
            }
            first.push((name(place), column.read));
            column.read = property(&turn, name(place));
            inside.give(record, vec![column.clone()])?;
            after.push((record, column));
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
        let steps = (turning.steps, computed.as_str());
        inside.steps(steps, &mut own, asked, sql)?;
        let next = carried.iter().enumerate().map(|(place, one)| {
            let column = inside.column(one.record.as_ref(), &one.name)?;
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
    records: &'a [String],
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
        let names = Names::of(program, (&prefix, &mut bound), (Some(&self), None), sql)?;
        fit(&program.value)?;
        let inside = names.scope(self.asking());
        let value = inside.expr(&program.value);
        let mut value = value.map_err(|why| names.of_record(why))?;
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
