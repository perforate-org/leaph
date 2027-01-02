//! What a trigger does once a statement is over, as stages that are each done for many rows at
//! once.
//!
//! What a function does to a table parts its steps: those before it are computed, what they come
//! to is put down, and those after it go on from that. What is put down is a record for each row
//! that the trigger is called for, whose fields are the columns of `OLD` and `NEW`, the variables
//! of the function and where its text has led so far. So a statement within a function is one in
//! GQL that has a list of such records: `FOR row IN $rows`, and then what it is without a function
//! around it, which finds the names of that in the scope around its own.
//!
//! Only what a later stage reads is put down.

mod calling;
mod outermost;

pub(super) use self::calling::check;
pub(super) use self::outermost::calls;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::iter;

use leaph_gql::Value;
use leaph_gql::ast::{
    Expr, ExprKind, LetBinding, LetStatement, ResultStatement, SimpleQueryStatement, Statement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{collect_expr_variables, linear_query_referenced_variables};

use super::aside::{Field as HeldField, Held, Holder};
use super::expr::{Scope, nullable};
use super::recursive::Around;
use super::returning::{Rows, each_of};
use super::shown::Look;
use super::steps::{Bound, Computing, Names, fit};
use super::subquery::Subqueries;
use super::table::{Column, Naming, Table};
use super::tally::Tally;
use super::{Nest, dml, linear, return_item, returning_items, variable};
use crate::catalog::ColumnType;
use crate::error::{Construct, SqlError};
use crate::schema::{
    Act, Ask, Reaction, Reckoning, Series, Stage, TRIGGERED_ROW, TRIGGERED_ROWS, TRIGGERED_TABLES,
    Turns, Version,
};
use crate::syntax::ast as sql;
use crate::syntax::ast::ROW_NUMBER;

/// The record of a row.
const RECORD: &str = "__row";

/// What the names begin with of the values that are computed on the way.
const COMPUTED: &str = "__p";

/// How long a text is taken to be of which so much may be made.
const LENGTH: usize = 1 << 20;

/// What the fields begin with that are the variables of the function that is called first.
const OWN: &str = "own.";

/// What those begin with of each that it calls, before the number of the call.
const WITHIN: &str = "own.\u{1}c";

/// What is before the number of what a call gives.
const GIVEN: &str = "\u{1}$";

/// A stage before it is known what of it is read.
enum Made {
    /// It computes these fields, each of these values, after what is bound.
    Reckon(Vec<LetBinding>, Vec<(String, Expr)>),
    /// The same, which asks the graph for it.
    Look(Vec<SimpleQueryStatement>, Vec<(String, Expr)>),
    /// It changes the graph.
    Change(Box<Ask>),
    /// It does these for as long as the first of the fields is true, all of which each turn reads
    /// as the one before left them.
    Loop(Vec<String>, Vec<Self>),
}

impl Made {
    /// What computes these `fields`, which ask for what is `asking`.
    fn of(asking: Subqueries<'_>, fields: Vec<(String, Expr)>) -> Self {
        let parts = asking.into_calls();
        if parts.is_empty() {
            Self::Reckon(Vec::new(), fields)
        } else {
            Self::Look(parts, fields)
        }
    }
}

/// What is the same of all functions whose stages are made together.
struct Shared<'a> {
    schema: &'a dyn PropertySchema,
    tally: Tally,
    /// The tables of all rows as they were and as they are, if a trigger has them.
    all: Vec<Held>,
    /// What is refused where something of it cannot be.
    construct: Construct,
    /// How many calls there are so far.
    calls: Cell<usize>,
    /// The fields that are to be computed whether or not anything reads them, as they may be errors.
    told: RefCell<BTreeSet<String>>,
    /// The tables that the functions read which are called.
    looks_at: RefCell<BTreeSet<String>>,
}

/// What is known of a row as far as the steps of a function are taken.
struct Steps<'a> {
    shared: &'a Shared<'a>,
    /// The function.
    sql: &'a sql::Expr,
    program: &'a sql::Program,
    /// What its fields begin with.
    prefix: String,
    /// What has the variables, and then the row as it was and as it is.
    names: Names<'a>,
    made: Vec<Made>,
}

/// What a function comes to, and the field that has it unless it is always the same.
type Last<'l> = (&'l sql::Expr, String);

/// Whether `read` is the same wherever it stands: no row says what it is.
fn is_fixed(read: &Expr) -> bool {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "any other may read what is known of a row"
    )]
    match &read.kind {
        ExprKind::Literal(_) | ExprKind::Parameter(_) => true,
        ExprKind::Cast { expr, .. } => is_fixed(expr),
        _ => false,
    }
}

impl<'a> Shared<'a> {
    /// What the steps of a function that `construct` is the whole of have in common, where a trigger
    /// has `all` rows.
    fn new(schema: &'a dyn PropertySchema, all: Vec<Held>, construct: Construct) -> Self {
        Self {
            schema,
            tally: Tally::of(None, &BTreeSet::new(), LENGTH),
            all,
            construct,
            calls: Cell::new(0),
            told: RefCell::default(),
            looks_at: RefCell::default(),
        }
    }

    fn nest<'n>(&'n self, outer: Option<&'n Scope<'n>>) -> Nest<'n> {
        Nest {
            schema: self.schema,
            tally: &self.tally,
            outer,
            naming: Naming::AsWritten,
            around: &Around::Nothing,
            asides: &self.all,
            merged: None,
        }
    }
}

impl Steps<'_> {
    /// What the field is called that the variable `name` is.
    fn own(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }

    /// What the field is called that is the column `name` of the variable `record`.
    fn of_record(&self, record: &str, name: &str) -> String {
        self.own(&format!("{record}\u{1}.{name}"))
    }

    /// The field that has `carried`.
    fn field_of(&self, carried: &sql::Carried) -> String {
        match &carried.record {
            None => self.own(&carried.name),
            Some(sql::Record::Of(version)) => Reaction::variable(*version, &carried.name),
            Some(sql::Record::Own(record)) => self.of_record(record, &carried.name),
        }
    }

    /// Whether `read` is the same for as long as this function goes on: no row says what it is, or
    /// it is what this was given or what another gave that it called.
    fn is_kept(&self, read: &Expr) -> bool {
        let is_others = |name: &str| {
            name.contains(GIVEN) || name.starts_with(WITHIN) && !name.starts_with(&self.prefix)
        };
        is_fixed(read) || matches!(&read.kind, ExprKind::Variable(name) if is_others(name))
    }

    /// Takes `steps`, and has the value that the function comes to after the `last`, if it is
    /// there, and the fields that are `carried` on whatever they are: what reads that value.
    fn all(
        &mut self,
        steps: &[sql::Step],
        last: Option<Last<'_>>,
        carried: &[sql::Carried],
    ) -> Result<Option<Expr>, SqlError> {
        let mut first = 0_usize;
        for (place, step) in steps.iter().enumerate() {
            if !step.changes() {
                continue;
            }
            let before = (first, steps.get(first..place).unwrap_or_default());
            first = place.saturating_add(1);
            match step {
                sql::Step::Change {
                    path,
                    change,
                    names,
                    count,
                } => {
                    let _last = self.reckon(before, None, &[])?;
                    self.change(change, path.as_ref(), (names, count.as_ref()))?;
                }
                sql::Step::Call { path, call, gives } => {
                    let _last = self.reckon(before, None, &[])?;
                    self.call(call, path.as_ref(), gives)?;
                }
                sql::Step::Loop {
                    again,
                    carried,
                    records,
                    steps,
                } => {
                    let _last = self.reckon(before, None, carried)?;
                    self.find(again, records, steps)?;
                    let of_records = self.names.carried(again, records);
                    let carried = [carried.as_slice(), of_records.as_slice()].concat();
                    self.turn(again, &carried, (steps, records))?;
                }
                sql::Step::Attempt { .. }
                | sql::Step::Give { .. }
                | sql::Step::Bind { .. }
                | sql::Step::Fetch { .. }
                | sql::Step::Collect { .. }
                | sql::Step::Take { .. }
                | sql::Step::Forget(_) => {}
            }
        }
        let after = steps.get(first..).unwrap_or_default();
        self.reckon((first, after), last, carried)
    }

    /// Has the columns be known that `records` have by the end of a turn of the loop that goes on
    /// for as long as `again` is true, whose turns take `steps`, and puts down what they are before.
    fn find(
        &mut self,
        again: &str,
        records: &[String],
        steps: &[sql::Step],
    ) -> Result<(), SqlError> {
        if records.is_empty() {
            return Ok(());
        }
        if !self.names.is_found(again) {
            let (names, made) = (self.names.clone(), std::mem::take(&mut self.made));
            let _last = self.all(steps, None, &[])?;
            self.made = made;
            let after = std::mem::replace(&mut self.names, names);
            self.names.find(again, records, &after);
        }
        let mut fields = Vec::new();
        for one in self.names.carried(again, records) {
            let read = self.names.column(one.record.as_ref(), &one.name)?.read;
            let field = self.field_of(&one);
            if !matches!(&read.kind, ExprKind::Variable(own) if *own == field) {
                fields.push((field, read));
            }
        }
        self.made.push(Made::Reckon(Vec::new(), fields));
        Ok(())
    }

    /// Takes the `steps` of a loop, which something is changed by, for as long as `again` is true:
    /// what is `carried` goes on from turn to turn, and so do the `records` among that.
    fn turn(
        &mut self,
        again: &str,
        carried: &[sql::Carried],
        (steps, records): (&[sql::Step], &[String]),
    ) -> Result<(), SqlError> {
        for one in carried {
            let mut column = self.names.column(one.record.as_ref(), &one.name)?;
            if let Some(value_type) = &one.value_type {
                column.look.value_type = Some(nullable(value_type));
            }
            column.read = variable(self.field_of(one));
            self.names.give(one.record.as_ref(), vec![column])?;
        }
        self.names.forget(steps, records);
        let after = self.names.clone();
        let before = std::mem::take(&mut self.made);
        let _last = self.all(steps, None, carried)?;
        let made = std::mem::replace(&mut self.made, before);
        self.names = after;
        let fields =
            iter::once(self.own(again)).chain(carried.iter().map(|one| self.field_of(one)));
        self.made.push(Made::Loop(fields.collect(), made));
        Ok(())
    }

    /// Has the names that `steps` give, the first of which is the one of number `first`; the
    /// value that the function comes to, after the last; and the fields that are `carried` on: what
    /// reads that value.
    fn reckon(
        &mut self,
        (first, steps): (usize, &[sql::Step]),
        last: Option<Last<'_>>,
        carried: &[sql::Carried],
    ) -> Result<Option<Expr>, SqlError> {
        let asks = steps.iter().any(sql::Step::has_call);
        let asks = asks || last.as_ref().is_some_and(|(last, _)| last.has_call());
        let names = Names::new(&self.program.name, Vec::new(), None);
        let mut names = std::mem::replace(&mut self.names, names);
        let asking = Subqueries::new(self.shared.nest(None));
        let mut bound = if asks {
            Bound::Before(&asking)
        } else {
            Bound::Here(Vec::new())
        };
        for (place, step) in (first..).zip(steps) {
            let computing = Computing {
                computed: format!("{COMPUTED}{place}"),
                bound: &mut bound,
                asking: Some(&asking),
                sql: self.sql,
            };
            names.step(step, computing)?;
        }
        let mut fields = Vec::new();
        let last = last.map(|(last, field)| {
            fit(last)?;
            let value = names.scope(Some(&asking)).expr(last);
            let mut value = value.map_err(|why| names.of_record(why))?;
            if !is_fixed(&value) {
                let read = variable(field.clone());
                fields.push((field, std::mem::replace(&mut value, read)));
            }
            Ok::<_, SqlError>(value)
        });
        let last = last.transpose()?;
        for table in names.tables() {
            let of = table.name().to_owned();
            let mut all = Version::ALL.into_iter();
            let version = all.find(|one| self.program.gives.is_some() && one.name() == of);
            let is_own = of == self.program.name;
            table.settle(|name, read| {
                let field = match version {
                    _ if is_own => self.own(name),
                    Some(version) => Reaction::variable(version, name),
                    None => self.of_record(&of, name),
                };
                let is_it = matches!(&read.kind, ExprKind::Variable(own) if *own == field);
                let is_carried = || carried.iter().any(|one| self.field_of(one) == field);
                if name != ROW_NUMBER
                    && name != sql::CALLED
                    && !is_it
                    && (!self.is_kept(read) || is_carried())
                {
                    let value = std::mem::replace(read, variable(field.clone()));
                    fields.push((field, value));
                }
            });
        }
        let made = match bound {
            Bound::Here(bindings) => Made::Reckon(bindings, fields),
            Bound::Before(_) => Made::Look(asking.into_calls(), fields),
        };
        self.names = names;
        self.made.push(made);
        Ok(last)
    }

    /// Does `change` where `path` is true, and has its `names` and the `count` from then on.
    fn change(
        &mut self,
        change: &sql::Change,
        path: Option<&String>,
        (names, count): (&[String], Option<&String>),
    ) -> Result<(), SqlError> {
        let path = path.map(|path| self.path_of(path)).transpose()?.flatten();
        let scope = self.names.scope(None);
        let nest = self.shared.nest(Some(&scope));
        self.shared.tally.read_own()?;
        let changed = dml::change(change, change.returning(), nest, Rows::Any)?;
        let ended = changed.ending(|selected| selected.number("__r"));
        if !ended.before.is_empty() {
            // What is asked beside the rows that it returns is not told apart by what they are of.
            return Err(SqlError::unsupported(self.shared.construct, self.sql.at));
        }
        let act = match change {
            sql::Change::Insert(insert) if change.only_adds() => {
                let table = Table::changed(&insert.table, self.shared.schema)?;
                match table.vertex_label() {
                    Some(label) => Act::Add(label.clone()),
                    None => Act::Change,
                }
            }
            sql::Change::Insert(_)
            | sql::Change::Update(_)
            | sql::Change::Delete(_)
            | sql::Change::Merge(_) => Act::Change,
        };
        let gives: Vec<_> = names.iter().map(|name| self.own(name)).collect();
        let mut ask = ask(ended.body.left.parts, ended.body.left.result, act);
        ask.path = path;
        ask.count = count.map(|count| self.own(count));
        ask.gives = gives;
        ask.doings = change.doings();
        let found = names.iter().zip(ended.headings.into_iter().skip(1));
        let found = found.map(|(name, heading)| (name, heading.look));
        let whole = Look {
            value_type: Some(ColumnType::Int8.value_type()),
            ..Look::PLAIN
        };
        let found = found.chain(count.map(|count| (count, whole)));
        let found = found.map(|(name, look)| Column {
            name: name.clone(),
            read: variable(self.own(name)),
            look,
        });
        let found = found.collect();
        if let Some(table) = self.names.tables().first_mut() {
            table.give(found);
        }
        self.made.push(Made::Change(Box::new(ask)));
        Ok(())
    }

    /// The field that the variable `path` is, whose value is known to be a truth, or nothing if it is
    /// true in any case.
    fn path_of(&mut self, path: &str) -> Result<Option<String>, SqlError> {
        let read = self.names.column(None, path)?.read;
        if read.kind == ExprKind::Literal(Value::Bool(true)) {
            return Ok(None);
        }
        if let ExprKind::Variable(field) = read.kind {
            return Ok(Some(field));
        }
        let field = self.own(path);
        self.made
            .push(Made::Reckon(Vec::new(), vec![(field.clone(), read)]));
        Ok(Some(field))
    }
}

/// The stages that were `made`, each without what nothing reads: neither one of these nor what is
/// `read` after them, which has all that is read before them then.
fn kept(mut made: Vec<Made>, read: &mut BTreeSet<String>) -> Vec<Stage> {
    let mut stages = Vec::with_capacity(made.len());
    while let Some(made) = made.pop() {
        let mut needed = |fields: Vec<(String, Expr)>| {
            let fields = fields.into_iter().filter(|(name, _)| read.remove(name));
            fields.collect::<Vec<_>>()
        };
        let stage = match made {
            Made::Reckon(bindings, fields) => {
                let fields = needed(fields);
                if bindings.is_empty() && fields.is_empty() {
                    continue;
                }
                Stage::Reckon(reckoning(
                    bindings,
                    Expr::new(ExprKind::RecordLiteral(fields)),
                ))
            }
            Made::Look(parts, fields) => {
                let (names, values): (Vec<_>, Vec<_>) = needed(fields).into_iter().unzip();
                let number = variable(TRIGGERED_ROW.to_owned());
                let items = iter::once(number).chain(values).enumerate();
                let items = items.map(|(n, value)| return_item(value, format!("__r{n}")));
                let result = returning_items(items.collect());
                let mut ask = ask(parts, Some(result), Act::Look);
                ask.gives = names;
                Stage::Ask(Box::new(ask))
            }
            Made::Change(ask) => {
                for name in ask.gives.iter().chain(&ask.count) {
                    let _was_read = read.remove(name);
                }
                read.extend(ask.path.clone());
                Stage::Ask(ask)
            }
            Made::Loop(carried, made) => {
                let again = carried.first().cloned().unwrap_or_default();
                read.extend(carried);
                // Another turn may come after, or none at all.
                let after = read.clone();
                let stages = kept(made, read);
                read.extend(after);
                Stage::Loop(Turns { again, stages })
            }
        };
        match &stage {
            Stage::Reckon(reckoning) => read.extend(reckoning.reads.iter().cloned()),
            Stage::Ask(ask) => read.extend(ask.reads.iter().cloned()),
            // It is known already.
            Stage::Loop(_) => {}
        }
        stages.push(stage);
    }
    stages.reverse();
    stages
}

/// The statement of `parts` and `result` for a list of records.
fn ask(parts: Vec<SimpleQueryStatement>, result: Option<ResultStatement>, act: Act) -> Ask {
    let mut body = linear(parts, result);
    let named = linear_query_referenced_variables(&body.left);
    let reads: BTreeSet<_> = named
        .iter()
        .filter(|name| is_field(name))
        .cloned()
        .collect();
    let fields = reads.iter().map(|name| {
        let value = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(variable(RECORD.to_owned())),
            property: name.clone(),
        });
        bound(name.clone(), value)
    });
    let rows = Expr::new(ExprKind::Parameter(TRIGGERED_ROWS.to_owned()));
    let before = iter::once(each_of(RECORD.to_owned(), rows)).chain(bind(fields.collect()));
    let before: Vec<_> = before.collect();
    body.left.parts.splice(..0, before);
    Ask {
        statement: Statement::Query(Box::new(body)),
        act,
        path: None,
        reads,
        gives: Vec::new(),
        count: None,
        doings: Vec::new(),
    }
}

/// Whether `name` is that of a field of a record.
fn is_field(name: &str) -> bool {
    name == TRIGGERED_ROW
        || ["own.", "old.", "new."]
            .iter()
            .any(|of| name.starts_with(of))
}

const fn bound(variable: String, value: Expr) -> LetBinding {
    LetBinding {
        span: Span::DUMMY,
        variable,
        value,
    }
}

/// `LET` of `bindings`, if there are any.
fn bind(bindings: Vec<LetBinding>) -> Option<SimpleQueryStatement> {
    (!bindings.is_empty()).then_some(SimpleQueryStatement::Let(LetStatement {
        span: Span::DUMMY,
        bindings,
    }))
}

/// What computes `value` after `bindings`.
fn reckoning(bindings: Vec<LetBinding>, mut value: Expr) -> Reckoning {
    if !bindings.is_empty() {
        value = Expr::new(ExprKind::LetIn {
            bindings,
            expr: Box::new(value),
        });
    }
    let read = collect_expr_variables(&value).into_iter();
    Reckoning {
        reads: read.filter(|name| is_field(name)).collect(),
        value,
    }
}

/// The table that has the variables of `program`, before any is there, and the number of the row.
/// If that depends on something, `is_called` is whether the function is called at all.
fn variables(program: &sql::Program, is_called: Option<Expr>) -> Table {
    let number = Column {
        name: ROW_NUMBER.to_owned(),
        read: variable(TRIGGERED_ROW.to_owned()),
        look: Look::PLAIN,
    };
    let is_called = is_called.map(|read| Column {
        name: sql::CALLED.to_owned(),
        read,
        look: Look {
            value_type: Some(ColumnType::Truth.value_type()),
            ..Look::PLAIN
        },
    });
    let columns = iter::once(number).chain(is_called).collect();
    Table::of_columns(program.name.clone(), columns)
}

/// What the function `sql` does for a row of these `columns` that is `rows`, as it was and as it
/// is, where `when` is true.
pub(super) fn series(
    (sql, when): (&sql::Expr, Option<Expr>),
    (columns, rows): (&[(String, leaph_gql::ast::ValueType)], [Table; 2]),
    schema: &dyn PropertySchema,
) -> Result<Series, SqlError> {
    let sql::ExprKind::Program(program) = &sql.kind else {
        return Err(SqlError::unsupported(Construct::Trigger, sql.at));
    };
    let all = TRIGGERED_TABLES.into_iter().map(|table| Held {
        holder: Holder::Parameter(Cell::new(false)),
        variable: table.to_owned(),
        columns: columns
            .iter()
            .map(|(name, value_type)| HeldField {
                name: name.clone(),
                held_by: name.clone(),
                look: Look {
                    value_type: Some(value_type.clone()),
                    ..Look::PLAIN
                },
            })
            .collect(),
    });
    let shared = Shared::new(schema, all.collect(), Construct::Trigger);
    let mut steps = Steps {
        shared: &shared,
        sql,
        program,
        prefix: OWN.to_owned(),
        names: Names::new(
            &program.name,
            iter::once(variables(program, None)).chain(rows).collect(),
            None,
        ),
        made: Vec::new(),
    };
    let last = steps.own(ROW_NUMBER);
    let _goes_on = steps.all(&program.steps, Some((&program.value, last.clone())), &[])?;
    let made = steps.made;
    if shared.tally.clone().into_source() != crate::Source::Own {
        return Err(SqlError::unsupported(Construct::Trigger, sql.at));
    }
    let tables = Version::ALL.into_iter().zip(&shared.all);
    let tables: Vec<_> = tables
        .filter(|(_, table)| table.is_read())
        .map(|(version, _)| version)
        .collect();
    let mut read = shared.told.take();
    let _new = read.insert(last);
    let stages = kept(made, &mut read);
    let when = when.map(|when| reckoning(Vec::new(), when));
    read.extend(when.iter().flat_map(|when| when.reads.iter().cloned()));
    let fields = Version::ALL.into_iter().flat_map(|version| {
        let names = columns.iter().map(|(name, _)| name);
        names.map(move |name| (version, name.clone()))
    });
    let reads = fields.filter(|(version, name)| read.contains(&Reaction::variable(*version, name)));
    let mut looks_at = shared.looks_at.take();
    looks_at.extend(program.reads.iter().cloned());
    Ok(Series {
        reads: reads.collect(),
        tables,
        when,
        looks_at,
        stages,
    })
}
