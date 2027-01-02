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

use std::collections::BTreeSet;
use std::iter;

use leaph_gql::ast::{
    Expr, ExprKind, LetBinding, LetStatement, ResultStatement, SimpleQueryStatement, Statement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{collect_expr_variables, linear_query_referenced_variables};

use super::aside::{Field as HeldField, Held};
use super::expr::Scope;
use super::recursive::Around;
use super::returning::{Rows, each_of};
use super::shown::Look;
use super::steps::{Bound, fit};
use super::subquery::Subqueries;
use super::table::{Column, Naming, Table};
use super::tally::Tally;
use super::{Nest, dml, linear, return_item, returning_items, variable};
use crate::error::{Construct, SqlError};
use crate::schema::{
    Act, Ask, Reaction, Reckoning, Series, Stage, TRIGGERED_ROW, TRIGGERED_ROWS, TRIGGERED_TABLES,
    Version,
};
use crate::syntax::ast as sql;
use crate::syntax::ast::ROW_NUMBER;

/// The record of a row.
const RECORD: &str = "__row";

/// What the names begin with of the values that are computed on the way.
const COMPUTED: &str = "__p";

/// How long a text is taken to be of which so much may be made.
const LENGTH: usize = 1 << 20;

/// What the field is called that the variable `name` is.
fn own(name: &str) -> String {
    format!("own.{name}")
}

/// A stage before it is known what of it is read.
enum Made {
    /// It computes these fields, each of these values, after what is bound.
    Reckon(Vec<LetBinding>, Vec<(String, Expr)>),
    /// The same, which asks the graph for it.
    Look(Vec<SimpleQueryStatement>, Vec<(String, Expr)>),
    /// It changes the graph.
    Change(Box<Ask>),
}

/// What is known of a row as far as the steps are taken.
struct Steps<'a> {
    /// The function.
    sql: &'a sql::Expr,
    program: &'a sql::Program,
    schema: &'a dyn PropertySchema,
    tally: Tally,
    /// The tables of all rows as they were and as they are.
    all: [Held; 2],
    /// What has the variables, and then the row as it was and as it is.
    tables: Vec<Table>,
    made: Vec<Made>,
}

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

impl Steps<'_> {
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

    /// Has the names that `steps` give, the first of which is the one of number `first`; and the
    /// value that the function comes to, after the last.
    fn reckon(
        &mut self,
        (first, steps): (usize, &[sql::Step]),
        last: Option<&sql::Expr>,
    ) -> Result<(), SqlError> {
        let asks = steps.iter().any(|step| match step {
            sql::Step::Bind { value, .. } => value.has_call(),
            sql::Step::Fetch { .. } | sql::Step::Change { .. } => true,
        });
        let asks = asks || last.is_some_and(sql::Expr::has_call);
        let mut tables = std::mem::take(&mut self.tables);
        let asking = Subqueries::new(self.nest(None));
        let mut bound = if asks {
            Bound::Before(&asking)
        } else {
            Bound::Here(Vec::new())
        };
        for (place, step) in (first..).zip(steps) {
            let inside = Scope::nested(&tables, None).lowering(&asking);
            let name = format!("{COMPUTED}{place}");
            let (of, found) = inside.step((step, name), &mut bound, self.sql)?;
            let of = of
                .as_ref()
                .map_or(self.program.name.as_str(), |of| of.name());
            if let Some(table) = tables.iter_mut().find(|table| table.name() == of) {
                table.give(found);
            }
        }
        let mut fields = Vec::new();
        if let Some(last) = last {
            fit(last)?;
            let value = Scope::nested(&tables, None).lowering(&asking).expr(last)?;
            if !is_fixed(&value) {
                fields.push((own(ROW_NUMBER), value));
            }
        }
        for (table, of) in tables
            .iter_mut()
            .zip([None, Some(Version::Old), Some(Version::New)])
        {
            table.settle(|name, read| {
                let field = of.map_or_else(|| own(name), |of| Reaction::variable(of, name));
                let is_it = matches!(&read.kind, ExprKind::Variable(own) if *own == field);
                if name != ROW_NUMBER && !is_it && !is_fixed(read) {
                    let value = std::mem::replace(read, variable(field.clone()));
                    fields.push((field, value));
                }
            });
        }
        let made = match bound {
            Bound::Here(bindings) => Made::Reckon(bindings, fields),
            Bound::Before(_) => Made::Look(asking.into_calls(), fields),
        };
        self.tables = tables;
        self.made.push(made);
        Ok(())
    }

    /// Does `change` where `path` is true, and has its `names` and the `count` from then on.
    fn change(
        &mut self,
        change: &sql::Change,
        path: Option<&String>,
        (names, count): (&[String], Option<&String>),
    ) -> Result<(), SqlError> {
        let scope = Scope::nested(&self.tables, None);
        let nest = self.nest(Some(&scope));
        self.tally.read_own()?;
        let changed = dml::change(change, change.returning(), nest, Rows::Any)?;
        let ended = changed.ending(|selected| selected.number("__r"));
        if !ended.before.is_empty() {
            // What is asked beside the rows that it returns is not told apart by what they are of.
            return Err(SqlError::unsupported(Construct::Trigger, self.sql.at));
        }
        let act = match change {
            sql::Change::Insert(insert) if change.only_adds() => {
                let table = Table::changed(&insert.table, self.schema)?;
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
        let path = path.map(|path| own(path));
        let gives: Vec<_> = names.iter().map(|name| own(name)).collect();
        let mut ask = ask(ended.body.left.parts, ended.body.left.result, act);
        ask.path = path;
        ask.count = count.map(|count| own(count));
        ask.gives = gives;
        ask.doings = change.doings();
        let found = names.iter().zip(ended.headings.into_iter().skip(1));
        let found = found.map(|(name, heading)| (name, heading.look));
        let whole = Look {
            value_type: Some(crate::catalog::ColumnType::Int8.value_type()),
            ..Look::PLAIN
        };
        let found = found.chain(count.map(|count| (count, whole)));
        let found = found.map(|(name, look)| Column {
            name: name.clone(),
            read: variable(own(name)),
            look,
        });
        let found = found.collect();
        if let Some(table) = self.tables.first_mut() {
            table.give(found);
        }
        self.made.push(Made::Change(Box::new(ask)));
        Ok(())
    }

    /// The stages that were made, each without what nothing reads.
    fn into_stages(mut self) -> Vec<Stage> {
        let mut read = BTreeSet::from([own(ROW_NUMBER)]);
        let mut stages = Vec::with_capacity(self.made.len());
        while let Some(made) = self.made.pop() {
            let mut kept = |fields: Vec<(String, Expr)>| {
                let fields = fields.into_iter().filter(|(name, _)| read.remove(name));
                fields.collect::<Vec<_>>()
            };
            let stage = match made {
                Made::Reckon(bindings, fields) => {
                    let fields = kept(fields);
                    if bindings.is_empty() && fields.is_empty() {
                        continue;
                    }
                    Stage::Reckon(reckoning(
                        bindings,
                        Expr::new(ExprKind::RecordLiteral(fields)),
                    ))
                }
                Made::Look(parts, fields) => {
                    let (names, values): (Vec<_>, Vec<_>) = kept(fields).into_iter().unzip();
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
            };
            read.extend(match &stage {
                Stage::Reckon(reckoning) => reckoning.reads.iter().cloned(),
                Stage::Ask(ask) => ask.reads.iter().cloned(),
            });
            stages.push(stage);
        }
        stages.reverse();
        stages
    }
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
    let tables = TRIGGERED_TABLES
        .iter()
        .filter(|table| named.contains(**table));
    let tables = tables.map(|table| {
        let value = Expr::new(ExprKind::Parameter((*table).to_owned()));
        bound((*table).to_owned(), value)
    });
    let fields = reads.iter().map(|name| {
        let value = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(variable(RECORD.to_owned())),
            property: name.clone(),
        });
        bound(name.clone(), value)
    });
    let rows = Expr::new(ExprKind::Parameter(TRIGGERED_ROWS.to_owned()));
    let before = bind(tables.collect())
        .into_iter()
        .chain(iter::once(each_of(RECORD.to_owned(), rows)))
        .chain(bind(fields.collect()));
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
    let all = TRIGGERED_TABLES.map(|table| Held {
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
    let number = Column {
        name: ROW_NUMBER.to_owned(),
        read: variable(TRIGGERED_ROW.to_owned()),
        look: Look::PLAIN,
    };
    let names = Table::of_columns(program.name.clone(), vec![number]);
    let mut steps = Steps {
        sql,
        program,
        schema,
        tally: Tally::of(None, &BTreeSet::new(), LENGTH),
        all,
        tables: iter::once(names).chain(rows).collect(),
        made: Vec::new(),
    };
    let mut first = 0_usize;
    for (place, step) in program.steps.iter().enumerate() {
        if let sql::Step::Change {
            path,
            change,
            names,
            count,
        } = step
        {
            let before = program.steps.get(first..place).unwrap_or_default();
            steps.reckon((first, before), None)?;
            steps.change(change, path.as_ref(), (names, count.as_ref()))?;
            first = place.saturating_add(1);
        }
    }
    let after = program.steps.get(first..).unwrap_or_default();
    steps.reckon((first, after), Some(&program.value))?;
    if steps.tally.clone().into_source() != crate::Source::Own {
        return Err(SqlError::unsupported(Construct::Trigger, sql.at));
    }
    let stages = steps.into_stages();
    let when = when.map(|when| reckoning(Vec::new(), when));
    let read = stages.iter().flat_map(|stage| match stage {
        Stage::Reckon(reckoning) => &reckoning.reads,
        Stage::Ask(ask) => &ask.reads,
    });
    let read: BTreeSet<_> = read
        .chain(when.iter().flat_map(|when| &when.reads))
        .collect();
    let fields = Version::ALL.into_iter().flat_map(|version| {
        let names = columns.iter().map(|(name, _)| name);
        names.map(move |name| (version, name.clone()))
    });
    let reads = fields.filter(|(version, name)| read.contains(&Reaction::variable(*version, name)));
    let is_read = |table: &str| {
        stages.iter().any(|stage| match stage {
            Stage::Reckon(_) => false,
            Stage::Ask(ask) => matches!(&ask.statement, Statement::Query(query)
                if linear_query_referenced_variables(&query.left).contains(table)),
        })
    };
    let tables = Version::ALL.into_iter().zip(TRIGGERED_TABLES);
    let tables = tables.filter(|(_, table)| is_read(table));
    Ok(Series {
        reads: reads.collect(),
        tables: tables.map(|(version, _)| version).collect(),
        when,
        looks_at: program.reads.clone(),
        stages,
    })
}
