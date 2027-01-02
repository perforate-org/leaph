//! What a function in PL/pgSQL is made while it is read.

use std::collections::BTreeSet;

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, ValueType};
use leaph_gql::chain::balanced;

use super::TEXT;
use super::settled::Told;
use crate::catalog::ColumnType;
use crate::error::Location;
use crate::schema::{Timing, TriggerEvent, Version};
use crate::syntax::ast::{
    Branch, Change as Changing, Expr, ExprKind, Function, Name, Negation, Operator, Program,
    Qualifier, Query, ROW_NUMBER, SelectItem, Spelling, Step, Type,
};

/// Whether a query of `SELECT … INTO` gave a row: every function begins with one that is false.
pub(super) const FOUND: &str = "found";

/// What the names begin with that no text can say.
const OWN: char = '\u{1}';

/// What may become of a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    /// It may be given another value.
    Any,
    /// `CONSTANT`
    None,
}

/// Whether a variable may be NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Nulls {
    /// It may.
    Any,
    /// `NOT NULL`
    None,
}

/// What a function has a name for.
#[derive(Clone, Debug)]
pub(super) struct Variable {
    /// The row that it is a column of, if it is one.
    pub(super) record: Option<Version>,
    pub(super) name: String,
    pub(super) value_type: ValueType,
    pub(super) change: Change,
    pub(super) nulls: Nulls,
}

impl Variable {
    /// What it is now.
    fn read(&self, at: Location) -> Expr {
        let Some(record) = self.record else {
            return read(&self.name, at);
        };
        let table = Some(Qualifier::implied(record.name()));
        let column = Name::quoted(&self.name);
        expr(ExprKind::Column { table, column }, at)
    }
}

/// The rows that a function of a trigger is called for.
pub(super) struct Records {
    timing: Timing,
    event: TriggerEvent,
    /// The columns of each, in order, if the table is known.
    columns: Option<Vec<(String, ValueType)>>,
    /// Those of `NEW` that it gives a value.
    gives: Vec<String>,
}

impl Records {
    /// Those of a table that has these `columns`, to which this is done or was.
    pub(super) const fn new(
        (timing, event): (Timing, TriggerEvent),
        columns: Option<Vec<(String, ValueType)>>,
    ) -> Self {
        Self {
            timing,
            event,
            columns,
            gives: Vec::new(),
        }
    }
}

/// Where a step is done.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Path {
    /// Wherever the function is called.
    Always,
    /// Nowhere: the function has come to its end before.
    Never,
    /// Where the value of this name is true, which is never NULL.
    Where(String),
}

/// An end of the function.
struct End {
    path: Path,
    /// What it comes to there.
    value: Expr,
    /// How many steps come before.
    after: usize,
}

/// The ways of `IF` or `CASE`, of which one is gone.
pub(super) struct Arms {
    /// What leads to them.
    all: Path,
    /// Where the one begins that is read.
    begun: Path,
    /// Where those end that were read before.
    ends: Vec<Path>,
    /// Whether each of them goes on to its end.
    passage: Passage,
}

/// Whether what comes after some steps is done wherever they are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Passage {
    Whole,
    Parted,
}

/// A function as far as it is read.
pub(super) struct Writing {
    name: String,
    steps: Vec<Step>,
    ends: Vec<End>,
    path: Path,
    variables: Vec<Variable>,
    /// How many names have been made.
    made: usize,
    returns: ValueType,
    /// What a trigger calls it for, if one does.
    records: Option<Records>,
    /// The tables that it adds rows to, whatever there is.
    added_to: BTreeSet<String>,
    /// What is known before it is called.
    told: Told,
}

/// An error that a function ends with.
pub(super) struct Failure {
    pub(super) state: String,
    pub(super) message: Expr,
    pub(super) detail: Option<Expr>,
    pub(super) hint: Option<Expr>,
}

/// An expression `at` this place.
pub(super) const fn expr(kind: ExprKind, at: Location) -> Expr {
    Expr { kind, at }
}

/// This `text`.
pub(super) fn text(text: &str, at: Location) -> Expr {
    expr(ExprKind::Literal(Value::Text(text.to_owned())), at)
}

/// NULL.
pub(super) const fn null(at: Location) -> Expr {
    expr(ExprKind::Literal(Value::Null), at)
}

const fn yes(at: Location) -> Expr {
    expr(ExprKind::Literal(Value::Bool(true)), at)
}

const fn no(at: Location) -> Expr {
    expr(ExprKind::Literal(Value::Bool(false)), at)
}

/// The value called `name`.
pub(super) fn read(name: &str, at: Location) -> Expr {
    let column = Name::quoted(name);
    let table = None;
    expr(ExprKind::Column { table, column }, at)
}

/// `value` as one of the type `target`.
pub(super) fn made(value: Expr, target: &ValueType) -> Expr {
    let at = value.at;
    let target = Type::Value(target.clone());
    expr(ExprKind::Cast(Box::new(value), target), at)
}

/// What the type `of` is called, if its texts have so many letters at most.
fn bounded(of: &ValueType) -> Option<String> {
    if let ValueType::Varchar { max_length, .. } = of {
        return max_length.map(|most| format!("character varying({most})"));
    }
    let ValueType::Char { length, .. } = of else {
        return None;
    };
    Some(format!("character({})", length.unwrap_or(1)))
}

/// `CASE WHEN test THEN result … ELSE otherwise END`
fn choice(whens: Vec<Branch>, otherwise: Expr, at: Location) -> Expr {
    let otherwise = Some(Box::new(otherwise));
    let operand = None;
    let case = ExprKind::Case {
        operand,
        whens,
        otherwise,
    };
    expr(case, at)
}

/// The same of one `test`.
fn either(test: Expr, result: Expr, otherwise: Expr) -> Expr {
    let at = test.at;
    choice(vec![Branch { at, test, result }], otherwise, at)
}

/// `left AND right`
fn both(left: Expr, right: Expr) -> Expr {
    let at = left.at;
    let (left, right) = (Box::new(left), Box::new(right));
    expr(ExprKind::Binary(left, Operator::And, right), at)
}

impl Failure {
    /// The one with `state` that says `message`, `at` this place.
    pub(super) fn new(state: &str, message: &str, at: Location) -> Self {
        Self {
            state: state.to_owned(),
            message: text(message, at),
            detail: None,
            hint: None,
        }
    }

    /// What fails with it.
    fn raised(self, at: Location) -> Expr {
        let or_null = |said: Option<Expr>| said.unwrap_or_else(|| null(at));
        let said = [
            text(&self.state, at),
            self.message,
            or_null(self.detail),
            or_null(self.hint),
        ];
        expr(ExprKind::Raise(Box::new(said)), at)
    }
}

impl Writing {
    /// Nothing yet of the function called `name` that gives a value of the type `returns`.
    pub(super) fn new(
        (name, at): (String, Location),
        takes: Vec<(String, ValueType)>,
        returns: ValueType,
    ) -> Self {
        let mut writing = Self {
            name,
            steps: Vec::new(),
            ends: Vec::new(),
            path: Path::Always,
            variables: Vec::new(),
            made: 0,
            returns,
            records: None,
            added_to: BTreeSet::new(),
            told: Told::default(),
        };
        writing.begin(FOUND.to_owned(), ColumnType::Truth.value_type(), no(at));
        for (name, value_type) in takes {
            let value = read(&name, at);
            writing.begin(name, value_type, value);
        }
        writing
    }

    /// The same of a function that a trigger calls for these `records`: what it gives is whether
    /// it goes on with the row.
    pub(super) fn reacting(named: (String, Location), records: Records) -> Self {
        let mut writing = Self::new(named, Vec::new(), ColumnType::Truth.value_type());
        writing.records = Some(records);
        writing
    }

    /// Has a variable called `name`, which is this `text` at first.
    pub(super) fn begin_as(&mut self, name: &str, said: &str, at: Location) {
        self.begin(name.to_owned(), TEXT, text(said, at));
        self.told.tell(name, Some(said.to_owned()));
    }

    /// Whether `holds` does wherever the function is called so, if that is known.
    pub(super) fn is_settled(&self, holds: &Expr) -> Option<bool> {
        self.told.truth(holds)
    }

    /// Notes that it only adds rows to `tables`, whatever there is, where it does not read them
    /// elsewhere.
    pub(super) fn add_to(&mut self, tables: BTreeSet<String>) {
        self.added_to.extend(tables);
    }

    /// Whether a trigger calls it.
    pub(super) const fn is_reacting(&self) -> bool {
        self.records.is_some()
    }

    /// What is done to the row that a trigger calls it for, if one does.
    pub(super) fn event(&self) -> Option<TriggerEvent> {
        self.records.as_ref().map(|records| records.event)
    }

    /// The column `name` of `record`, or nothing if that has none. Of a table that is not known it
    /// is any.
    pub(super) fn field(&self, record: Version, name: &str) -> Option<Variable> {
        let mut own = name;
        let value_type = match &self.records.as_ref()?.columns {
            None => ColumnType::Text.value_type(),
            Some(columns) => {
                let (column, value_type) = columns
                    .iter()
                    .find(|(column, _)| column.eq_ignore_ascii_case(name))?;
                own = column;
                value_type.clone()
            }
        };
        Some(Variable {
            record: Some(record),
            name: own.to_owned(),
            value_type,
            change: Change::Any,
            nulls: Nulls::Any,
        })
    }

    /// Ends the path with the row `record` as what is to be written, or with none.
    pub(super) fn give(&mut self, record: Option<Version>, at: Location) {
        let Some(records) = &self.records else {
            return;
        };
        let event = records.event;
        if records.timing == Timing::After {
            // Nobody asks for it: the row is written.
            self.end(yes(at));
            return;
        }
        let goes_on = match record.filter(|record| event.has(*record)) {
            None => no(at),
            Some(record) => {
                if event == TriggerEvent::Update && record == Version::Old {
                    self.restore(at);
                }
                yes(at)
            }
        };
        self.end(goes_on);
    }

    /// Has every column of `NEW` be what it is of `OLD`.
    fn restore(&mut self, at: Location) {
        let columns = self.records.as_ref().and_then(|one| one.columns.clone());
        for (name, _) in columns.unwrap_or_default() {
            let [old, new] = [Version::Old, Version::New].map(|of| self.field(of, &name));
            if let (Some(old), Some(new)) = (old, new) {
                let value = self.here(old.read(at), new.read(at));
                self.set(&new, value);
            }
        }
    }

    /// Has a variable called `name`, which is `value` at first.
    pub(super) fn begin(&mut self, name: String, value_type: ValueType, value: Expr) {
        self.put(&name, Some(value_type.clone()), value);
        self.variables.push(Variable {
            record: None,
            name,
            value_type,
            change: Change::Any,
            nulls: Nulls::Any,
        });
    }

    /// The type of what the function gives.
    pub(super) const fn returns(&self) -> &ValueType {
        &self.returns
    }

    /// The variable called `name`, the last that is declared so.
    pub(super) fn variable(&self, name: &str) -> Option<&Variable> {
        self.variables.iter().rev().find(|one| one.name == name)
    }

    /// How many variables there are.
    pub(super) const fn count(&self) -> usize {
        self.variables.len()
    }

    /// Whether one called `name` is declared after the first `count`.
    pub(super) fn is_declared_after(&self, count: usize, name: &str) -> bool {
        let mut own = self.variables.iter().skip(count);
        own.any(|one| one.name == name)
    }

    /// What `name` stands for is `value` from here on.
    fn put(&mut self, name: &str, value_type: Option<ValueType>, value: Expr) {
        self.told.tell(name, None);
        self.steps.push(Step::Bind {
            record: None,
            name: name.to_owned(),
            value_type,
            value,
        });
    }

    /// `variable` is `value` from here on.
    fn set(&mut self, variable: &Variable, value: Expr) {
        if variable.record == Some(Version::New)
            && let Some(records) = &mut self.records
            && records.event.has(Version::New)
            && !records.gives.contains(&variable.name)
        {
            records.gives.push(variable.name.clone());
        }
        self.steps.push(Step::Bind {
            record: variable.record,
            name: variable.name.clone(),
            value_type: Some(variable.value_type.clone()),
            value,
        });
    }

    /// A name that nothing has yet.
    fn name(&mut self) -> String {
        self.made = self.made.saturating_add(1);
        format!("{OWN}{}", self.made)
    }

    /// The name of `value`, which is computed here.
    fn named(&mut self, value: Expr, value_type: Option<ValueType>) -> String {
        let name = self.name();
        self.put(&name, value_type, value);
        name
    }

    /// The name of `value`, which is computed here, and nowhere that the path does not lead.
    pub(super) fn once(&mut self, value: Expr) -> String {
        let at = value.at;
        let told = self.told.text(&value).map(str::to_owned);
        let value = self.here(value, null(at));
        let name = self.named(value, None);
        self.told.tell(&name, told);
        name
    }

    /// `value` where the path leads, and `otherwise` elsewhere.
    fn here(&self, value: Expr, otherwise: Expr) -> Expr {
        match &self.path {
            Path::Always => value,
            Path::Never => otherwise,
            Path::Where(path) => either(read(path, value.at), value, otherwise),
        }
    }

    /// Where `holds` holds of what the path leads to.
    fn within(&mut self, holds: Expr) -> Path {
        if self.path == Path::Never {
            return Path::Never;
        }
        let at = holds.at;
        let holds = self.here(either(holds, yes(at), no(at)), no(at));
        Path::Where(self.named(holds, Some(ColumnType::Truth.value_type())))
    }

    /// Goes where `holds` holds: the path is that, and what is given is the rest of it.
    fn part(&mut self, holds: Expr) -> Path {
        let at = holds.at;
        let taken = self.within(holds);
        let rest = match &taken {
            Path::Always => Path::Never,
            Path::Never => self.path.clone(),
            Path::Where(taken) => {
                let taken = Box::new(read(taken, at));
                let others = expr(ExprKind::Not(taken), at);
                let rest = match &self.path {
                    Path::Where(path) => both(read(path, at), others),
                    Path::Always | Path::Never => others,
                };
                Path::Where(self.named(rest, Some(ColumnType::Truth.value_type())))
            }
        };
        self.path = taken;
        rest
    }

    /// Where any of `paths` leads, no two of which lead to the same.
    fn joined(&mut self, paths: Vec<Path>, at: Location) -> Path {
        let mut names = Vec::new();
        for path in paths {
            match path {
                Path::Always => return Path::Always,
                Path::Never => {}
                Path::Where(name) => names.push(name),
            }
        }
        if let [name] = names.as_mut_slice() {
            return Path::Where(std::mem::take(name));
        }
        let names = names.iter().map(|name| read(name, at)).collect();
        let any = balanced(names, |left, right| {
            let (left, right) = (Box::new(left), Box::new(right));
            expr(ExprKind::Binary(left, Operator::Or, right), at)
        });
        any.map_or(Path::Never, |any| {
            Path::Where(self.named(any, Some(ColumnType::Truth.value_type())))
        })
    }

    /// Begins `IF` or `CASE`.
    pub(super) fn arms(&self) -> Arms {
        Arms {
            all: self.path.clone(),
            begun: self.path.clone(),
            ends: Vec::new(),
            passage: Passage::Whole,
        }
    }

    /// Goes the way of `arms` that is gone where `holds` holds: what is given is where the others
    /// are.
    pub(super) fn enter(&mut self, arms: &mut Arms, holds: Expr) -> Rest {
        let rest = self.part(holds);
        arms.begun = self.path.clone();
        Rest(rest)
    }

    /// Comes to the end of the one that is gone, and to where the others are.
    pub(super) fn leave(&mut self, arms: &mut Arms, Rest(rest): Rest) {
        let end = std::mem::replace(&mut self.path, rest);
        if end != arms.begun {
            arms.passage = Passage::Parted;
        }
        arms.ends.push(end);
        arms.begun = self.path.clone();
    }

    /// Comes to the end of the last, which is `at` this place, and goes on.
    pub(super) fn meet(&mut self, mut arms: Arms, at: Location) {
        self.leave(&mut arms, Rest(Path::Never));
        self.path = match arms.passage {
            Passage::Whole => arms.all,
            Passage::Parted => self.joined(arms.ends, at),
        };
    }

    /// Ends the path with `value`, which is of the type that the function gives.
    pub(super) fn end(&mut self, value: Expr) {
        let path = std::mem::replace(&mut self.path, Path::Never);
        if path != Path::Never {
            let after = self.steps.len();
            self.ends.push(End { path, value, after });
        }
    }

    /// Ends the path with `failure`.
    pub(super) fn fail(&mut self, failure: Failure, at: Location) {
        let raised = made(failure.raised(at), &self.returns);
        self.end(raised);
    }

    /// `value` as one of the type `of`: the path ends where that has no room for all of a text.
    fn shortened(&mut self, of: &ValueType, value: Expr) -> Expr {
        let Some(called) = bounded(of).filter(|_| self.path != Path::Never) else {
            return made(value, of);
        };
        let at = value.at;
        let text = ColumnType::Text.value_type();
        let value = self.here(made(value, &text), null(at));
        let whole = self.named(value, Some(text));
        let short = || made(read(&whole, at), of);
        // Spaces at its end are no loss.
        let [left, right] = [short(), read(&whole, at)].map(|value| {
            let function = Function::plain(at, Spelling::Call, "rtrim", vec![value]);
            Box::new(expr(ExprKind::Function(function), at))
        });
        let differs = ExprKind::Binary(left, Operator::Compare(CmpOp::Ne), right);
        let rest = self.part(expr(differs, at));
        let message = format!("value too long for type {called}");
        self.fail(Failure::new("22001", &message, at), at);
        self.path = rest;
        short()
    }

    /// `value` as one that `variable` may have: the path ends where it may not.
    fn fitted(&mut self, variable: &Variable, value: Expr) -> Expr {
        let value = self.shortened(&variable.value_type, value);
        if variable.nulls == Nulls::Any || self.path == Path::Never {
            return value;
        }
        let at = value.at;
        let value = self.here(value, null(at));
        let name = self.named(value, Some(variable.value_type.clone()));
        let missing = ExprKind::IsNull(Box::new(read(&name, at)), Negation::Plain);
        let rest = self.part(expr(missing, at));
        let message = format!(
            "null value cannot be assigned to variable \"{}\" declared NOT NULL",
            variable.name
        );
        self.fail(Failure::new("22004", &message, at), at);
        self.path = rest;
        read(&name, at)
    }

    /// Gives `variable` the `value`.
    pub(super) fn assign(&mut self, variable: &Variable, value: Expr) {
        let at = value.at;
        let value = self.fitted(variable, value);
        let value = self.here(value, variable.read(at));
        self.set(variable, value);
    }

    /// Has `variable`, which is `value` at first. What is given is what another of that name is,
    /// which it hides.
    pub(super) fn declare(&mut self, variable: Variable, value: Expr) -> Option<Hidden> {
        let at = value.at;
        let value = self.fitted(&variable, value);
        let value = self.here(value, made(null(at), &variable.value_type));
        let other = self.variable(&variable.name).cloned();
        let hidden = other.map(|other| Hidden {
            value: self.named(read(&other.name, at), Some(other.value_type.clone())),
            variable: other,
        });
        self.put(&variable.name, Some(variable.value_type.clone()), value);
        self.variables.push(variable);
        hidden
    }

    /// Has only the first `count` variables, of which some were `hidden`.
    pub(super) fn forget(&mut self, count: usize, hidden: Vec<Hidden>, at: Location) {
        self.variables.truncate(count);
        for Hidden { variable, value } in hidden {
            self.put(&variable.name, Some(variable.value_type), read(&value, at));
        }
    }

    /// Gives `variables` what the first row of `query` has, in this order, or NULL where there is
    /// none.
    pub(super) fn fetch(&mut self, query: Box<Query>, variables: &[Variable]) {
        let at = query.at;
        let names = self.asked(query, variables.len());
        for (variable, name) in variables.iter().zip(&names) {
            self.assign(variable, read(name, at));
        }
    }

    /// Asks for the first row of `query`, which has so many values: the names of these.
    fn asked(&mut self, mut query: Box<Query>, width: usize) -> Vec<String> {
        let at = query.at;
        if self.path == Path::Never {
            return Vec::new();
        }
        if let Path::Where(path) = &self.path {
            let path = read(path, at);
            query.filter = Some(match query.filter.take() {
                Some(own) => both(path, own),
                None => path,
            });
        }
        query.items.push(SelectItem::Expr {
            expr: yes(at),
            alias: None,
        });
        let names: Vec<_> = (0..width).map(|_| self.name()).collect();
        let found = self.name();
        self.steps.push(Step::Fetch {
            names: names.iter().chain([&found]).cloned().collect(),
            query,
        });
        // A parameter of that name is another.
        if !self.is_declared_after(1, FOUND) {
            let is_there = ExprKind::IsNull(Box::new(read(&found, at)), Negation::Negated);
            let value = self.here(expr(is_there, at), read(FOUND, at));
            self.put(FOUND, Some(ColumnType::Truth.value_type()), value);
        }
        names
    }

    /// Asks for what the first row of `query` has, and lets go of it.
    pub(super) fn perform(&mut self, query: Box<Query>) {
        let width = query.items.len();
        let _given = self.asked(query, width);
    }

    /// Does `change`, the first row that it returns what `variables` are from then on, in this
    /// order, or NULL where it returns none; `asks` is that somebody asks whether it did anything.
    pub(super) fn change(
        &mut self,
        mut change: Changing,
        variables: &[Variable],
        asks: Option<()>,
        at: Location,
    ) {
        let path = match &self.path {
            Path::Never => return,
            Path::Always => None,
            Path::Where(path) => Some(path.clone()),
        };
        let asks = asks.filter(|()| !self.is_declared_after(1, FOUND));
        let count = (asks.is_some() || !variables.is_empty()).then(|| self.name());
        let returned = change.returning_mut();
        if count.is_some() {
            let number = SelectItem::Expr {
                expr: read(ROW_NUMBER, at),
                alias: None,
            };
            returned.items.insert(0, number);
        }
        let names: Vec<_> = variables.iter().map(|_| self.name()).collect();
        self.steps.push(Step::Change {
            path,
            change: Box::new(change),
            names: names.clone(),
            count: count.clone(),
        });
        let Some(count) = count else {
            return;
        };
        let more_than = |least: i64| {
            let least = Box::new(expr(ExprKind::Literal(Value::Int64(least)), at));
            let over = Operator::Compare(CmpOp::Gt);
            expr(
                ExprKind::Binary(Box::new(read(&count, at)), over, least),
                at,
            )
        };
        if asks.is_some() {
            let value = self.here(more_than(0), read(FOUND, at));
            self.put(FOUND, Some(ColumnType::Truth.value_type()), value);
        }
        if variables.is_empty() {
            return;
        }
        let rest = self.part(more_than(1));
        let mut failure = Failure::new("P0003", "query returned more than one row", at);
        let hint = "Make sure the query returns a single row, or use LIMIT 1.";
        failure.hint = Some(text(hint, at));
        self.fail(failure, at);
        self.path = rest;
        for (variable, name) in variables.iter().zip(&names) {
            self.assign(variable, read(name, at));
        }
    }

    /// The whole, whose text ends `at`.
    pub(super) fn finish(mut self, at: Location) -> Program {
        let message = if self.is_reacting() {
            "control reached end of trigger procedure without RETURN"
        } else {
            "control reached end of function without RETURN"
        };
        self.fail(Failure::new("2F005", message, at), at);
        let mut steps = Vec::with_capacity(self.steps.len());
        let mut ends = self.ends.into_iter().peekable();
        let (mut whens, mut last) = (Vec::new(), null(at));
        let mut left = self.steps.into_iter().enumerate().peekable();
        'steps: loop {
            let place = left.peek().map(|(place, _)| *place);
            while let Some(end) = ends.next_if(|end| place.is_none_or(|place| end.after <= place)) {
                let Path::Where(path) = end.path else {
                    // Nothing that is left is done.
                    last = end.value;
                    break 'steps;
                };
                let at = end.value.at;
                let mut value = end.value;
                if place.is_some() {
                    // What it reads may be another by the last step.
                    self.made = self.made.saturating_add(1);
                    let name = format!("{OWN}{}", self.made);
                    steps.push(Step::Bind {
                        record: None,
                        name: name.clone(),
                        value_type: Some(self.returns.clone()),
                        value: either(read(&path, at), value, null(at)),
                    });
                    value = read(&name, at);
                }
                whens.push(Branch {
                    at,
                    test: read(&path, at),
                    result: value,
                });
            }
            let Some((_, step)) = left.next() else {
                break;
            };
            steps.push(step);
        }
        let value = if whens.is_empty() {
            last
        } else {
            choice(whens, last, at)
        };
        Program {
            name: self.name,
            returns: self.returns,
            steps,
            value,
            reads: self.added_to,
            gives: self.records.map(|records| records.gives),
        }
    }
}

/// Where the ways of [`Arms`] are that are not gone yet.
pub(super) struct Rest(Path);

/// A variable that another of its name hides, and what its value is called meanwhile.
pub(super) struct Hidden {
    variable: Variable,
    value: String,
}
