//! What a function in PL/pgSQL is made while it is read.

mod calling;
mod giving;
mod guarding;

use std::collections::BTreeSet;

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, ValueType};
use leaph_gql::chain::balanced;
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;

pub(in super::super) use self::calling::is_query;
pub(super) use self::calling::is_writing;
pub(in super::super) use self::giving::Gives;
pub(super) use self::giving::Of;
use self::guarding::Guard;
pub(super) use self::guarding::{Said, any};
use super::TEXT;
use super::settled::Told;
use crate::catalog::ColumnType;
use crate::error::{Construct, Giver, Location, Misroutine, SqlError};
use crate::routine::RoutineKind;
use crate::schema::{Timing, TriggerEvent, Version};
use crate::syntax::ast::{
    Branch, Carried, Change as Changing, Expr, ExprKind, Function, Name, Negation, Operator, Place,
    Program, Qualifier, Query, ROW_NUMBER, Record, SelectItem, Spelling, Step, Taken, Type,
};

/// Whether a query of `SELECT … INTO` gave a row: every function begins with one that is false.
pub(super) const FOUND: &str = "found";

/// How many rows the last statement gave or changed, in a function that asks for that.
const ROWS: &str = "\u{1}rows";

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
    pub(super) record: Option<Record>,
    pub(super) name: String,
    pub(super) value_type: ValueType,
    pub(super) change: Change,
    pub(super) nulls: Nulls,
}

impl Variable {
    /// One called `name` that nobody declares.
    pub(super) const fn own(name: String, value_type: ValueType) -> Self {
        Self {
            record: None,
            name,
            value_type,
            change: Change::Any,
            nulls: Nulls::Any,
        }
    }

    /// The column `field` of the variable `record`, of which nothing else is known.
    pub(super) fn untold(record: String, field: String) -> Self {
        Self {
            record: Some(Record::Own(record)),
            name: field,
            value_type: TEXT,
            change: Change::Any,
            nulls: Nulls::Any,
        }
    }

    /// What it is now.
    fn read(&self, at: Location) -> Expr {
        let Some(record) = &self.record else {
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

/// What a function comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Comes {
    /// What its steps say, or the rows that they give.
    Value,
    /// Nothing (`void`), which is the text that is empty.
    Nothing,
    /// What the variable of this name has (`OUT`).
    Out(String),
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
    /// What the steps are in that are read, the outermost first.
    around: Vec<Around>,
    /// What it comes to within a loop, if it has come to an end there.
    given: Option<Given>,
    /// The variables that are rows.
    rows: Vec<Row>,
    /// What is told of the errors that are being handled, the last caught last.
    handling: Vec<Said>,
    /// What rows it gives, if it gives rows.
    gives: Option<Gives>,
    /// The list that all of these come to, if they come to one.
    list: Option<String>,
    /// What it comes to.
    comes: Comes,
    /// What it is of.
    kind: RoutineKind,
    /// How many variables it has before its text begins.
    own: usize,
    /// Whether its text has the word that says if the last statement did anything.
    asks: Option<()>,
}

/// A variable that is a row.
struct Row {
    name: String,
    columns: Columns,
}

/// What columns a variable has that is a row.
#[derive(Clone, Debug)]
pub(super) enum Columns {
    /// Those of a table, each of which is a variable.
    Known(Vec<Variable>),
    /// Those of whatever row it is given last (`RECORD`).
    Given(Stays),
}

/// How long a row of any columns is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stays {
    /// Only in the turn of the loop that goes through such rows.
    Turn,
    /// Whoever is the next to give it another.
    Whole,
}

/// What `EXIT` goes out of.
enum Around {
    Loop(Turning),
    /// A block that has a name.
    Block {
        label: String,
        /// The name of whether the path ended on going out of it.
        left: String,
        use_of: Use,
    },
    /// The steps of a block with `EXCEPTION` that come before that.
    Guarded(Guard),
}

/// Whether anything gives a name another value than its first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    None,
    Some,
}

/// A loop of which the steps are read.
struct Turning {
    label: Option<String>,
    /// The steps before it.
    before: Vec<Step>,
    /// What leads to it.
    path: Path,
    /// The name of whether there is another turn.
    again: String,
    /// The name of whether the path ended on going out of more than it.
    gone: String,
    use_of: Use,
    /// The list that the rows come to which its steps give, if they give any.
    list: Option<String>,
}

/// What a function comes to within a loop, and the name of whether it has.
struct Given {
    value: String,
    ended: String,
}

/// Where `EXIT` and `CONTINUE` go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Leap {
    /// Past the end.
    Exit,
    /// To the next turn.
    Continue,
}

/// An error that a function ends with.
pub(super) struct Failure {
    pub(super) state: Expr,
    /// What is said where there is no message.
    pub(super) called: String,
    pub(super) message: Option<Expr>,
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

/// This number.
const fn number(number: i64, at: Location) -> Expr {
    expr(ExprKind::Literal(Value::Int64(number)), at)
}

pub(super) const fn yes(at: Location) -> Expr {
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
            state: text(state, at),
            called: message.to_owned(),
            message: None,
            detail: None,
            hint: None,
        }
    }

    /// That of a query which gives more rows than one.
    fn several(at: Location) -> Self {
        let hint = "Make sure the query returns a single row, or use LIMIT 1.";
        Self {
            hint: Some(text(hint, at)),
            ..Self::new("P0003", "query returned more than one row", at)
        }
    }

    /// What there is to say of it.
    fn said(self, at: Location) -> [Expr; 4] {
        let or_null = |said: Option<Expr>| said.unwrap_or_else(|| null(at));
        [
            self.state,
            self.message.unwrap_or_else(|| text(&self.called, at)),
            or_null(self.detail),
            or_null(self.hint),
        ]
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
            around: Vec::new(),
            given: None,
            rows: Vec::new(),
            handling: Vec::new(),
            gives: None,
            list: None,
            comes: Comes::Value,
            kind: RoutineKind::Function,
            own: 0,
            asks: None,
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
            record: Some(Record::Of(record)),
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

    /// What it is of.
    pub(super) const fn kind(&self) -> RoutineKind {
        self.kind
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
        if variable.record == Some(Record::Of(Version::New))
            && let Some(records) = &mut self.records
            && records.event.has(Version::New)
            && !records.gives.contains(&variable.name)
        {
            records.gives.push(variable.name.clone());
        }
        self.steps.push(Step::Bind {
            record: variable.record.clone(),
            name: variable.name.clone(),
            value_type: Some(variable.value_type.clone()),
            value,
        });
    }

    /// A name that nothing has yet.
    pub(super) fn name(&mut self) -> String {
        self.made = self.made.saturating_add(1);
        format!("{OWN}{}", self.made)
    }

    /// The name of `value`, which is computed here.
    pub(super) fn named(&mut self, value: Expr, value_type: Option<ValueType>) -> String {
        let name = self.name();
        self.put(&name, value_type, value);
        name
    }

    /// The name of `value`, which is computed here, and nowhere that the path does not lead.
    pub(super) fn once(&mut self, value: Expr) -> String {
        let at = value.at;
        let told = self.told.text(&value).map(str::to_owned);
        let value = self.tried(value, None);
        let value = self.here(value, null(at));
        let name = self.named(value, None);
        self.told.tell(&name, told);
        name
    }

    /// `value` where the path leads, and `otherwise` elsewhere.
    pub(super) fn here(&self, value: Expr, otherwise: Expr) -> Expr {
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
        let truth = Some(ColumnType::Truth.value_type());
        let holds = self.tried(either(holds, yes(at), no(at)), truth);
        let holds = self.here(holds, no(at));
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
        let truth = Some(ColumnType::Truth.value_type());
        let before = self.path.clone();
        let holds = self.tried(holds, truth);
        if self.path != before {
            arms.passage = Passage::Parted;
        }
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
        let value = self.tried(value, Some(self.returns.clone()));
        self.stop(value);
    }

    /// The same of a value, or an error, that nobody here catches.
    fn stop(&mut self, value: Expr) {
        if self.is_turning() {
            self.end_in_loop(value);
            return;
        }
        let path = std::mem::replace(&mut self.path, Path::Never);
        if path != Path::Never {
            let after = self.steps.len();
            self.ends.push(End { path, value, after });
        }
    }

    /// Ends the path with `failure` where `holds` does.
    pub(super) fn fail_where(&mut self, holds: Expr, failure: Failure) {
        let at = holds.at;
        let rest = self.part(holds);
        self.fail(failure, at);
        self.path = rest;
    }

    /// The same where it does not, or where nobody knows.
    pub(super) fn fail_unless(&mut self, holds: Expr, failure: Failure) {
        let at = holds.at;
        self.fail_where(either(holds, no(at), yes(at)), failure);
    }

    /// `value` as one of the type `of`: the path ends where that has no room for all of a text.
    fn shortened(&mut self, of: &ValueType, value: Expr) -> Expr {
        let Some(called) = bounded(of).filter(|_| self.path != Path::Never) else {
            return self.tried(made(value, of), Some(of.clone()));
        };
        let at = value.at;
        let text = ColumnType::Text.value_type();
        let value = self.tried(made(value, &text), Some(text.clone()));
        let value = self.here(value, null(at));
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

    /// Gives the column `field` of the variable `record`, which is a row of any columns, the
    /// `value`, as one of the type that it is of.
    pub(super) fn assign_field(&mut self, record: String, field: String, value: Expr) {
        let at = value.at;
        let column = || {
            let table = Some(Qualifier::implied(&record));
            let column = Name {
                at: Some(at),
                ..Name::quoted(&field)
            };
            expr(ExprKind::Column { table, column }, at)
        };
        let value = ExprKind::Alike(Box::new(value), Box::new(column()));
        let value = self.tried(expr(value, at), None);
        let value = self.here(value, column());
        self.steps.push(Step::Bind {
            record: Some(Record::Own(record)),
            name: field,
            value_type: None,
            value,
        });
    }

    /// Gives the part of `variable` that is at `places` the `value`.
    pub(super) fn assign_part(
        &mut self,
        variable: &Variable,
        (places, place): (Vec<Place>, Location),
        value: Expr,
    ) -> Result<(), SqlError> {
        let at = value.at;
        let whole = variable.read(at);
        let refused = || SqlError::unsupported(Construct::Expression, place);
        let (name, args) = if variable.value_type == ValueType::Json {
            // Anything is a document by its text.
            let value = self.shortened(&ValueType::Json, made(value, &TEXT));
            let mut args = vec![whole, value];
            for place in places {
                let Place::One(place) = place else {
                    return Err(refused());
                };
                args.push(made(place, &TEXT));
            }
            (JsonFunction::Assigned.name(), args)
        } else {
            let ValueType::List { element_type, .. } = &variable.value_type else {
                return Err(refused());
            };
            let counted = |place| made(place, &ColumnType::Int4.value_type());
            let mut places = places.into_iter();
            match (places.next(), places.next()) {
                (Some(Place::One(place)), None) => {
                    let value = self.shortened(element_type, value);
                    let name = PostgresFunction::Assigned.name();
                    (name, vec![whole, counted(place), value])
                }
                (Some(Place::Range(first, last)), None) => {
                    let name = PostgresFunction::RangeAssigned.name();
                    let value = self.shortened(&variable.value_type, value);
                    (name, vec![whole, counted(first), counted(last), value])
                }
                // It has none that are arrays.
                _ => return Err(refused()),
            }
        };
        let function = Function::plain(at, Spelling::Call, name, args);
        let value = expr(ExprKind::Function(function), at);
        let value = self.tried(value, Some(variable.value_type.clone()));
        let value = self.here(value, variable.read(at));
        self.set(variable, value);
        Ok(())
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
        let gone = self.variables.drain(count.min(self.variables.len())..);
        let gone: Vec<_> = gone.map(|variable| variable.name).collect();
        if !gone.is_empty() {
            self.steps.push(Step::Forget(gone));
        }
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
        if self.is_guarded() && query.values().is_some() {
            return self.computed(*query);
        }
        self.narrow(&mut query);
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
        self.tell_found(
            || {
                let found = Box::new(read(&found, at));
                expr(ExprKind::IsNull(found, Negation::Negated), at)
            },
            at,
        );
        names
    }

    /// Notes whether the last statement gave a row, which is the only one.
    fn tell_found(&mut self, is_there: impl Fn() -> Expr, at: Location) {
        self.tell_rows(either(is_there(), number(1, at), number(0, at)));
        self.find(is_there());
    }

    /// The names of the values of `query`, which computes them of no rows.
    fn computed(&mut self, query: Query) -> Vec<String> {
        let at = query.at;
        let holds = query
            .filter
            .map(|holds| self.once(either(holds, yes(at), no(at))));
        let is_there = || {
            holds
                .as_ref()
                .map_or_else(|| yes(at), |holds| read(holds, at))
        };
        let mut names = Vec::with_capacity(query.items.len());
        for item in query.items {
            if let SelectItem::Expr { expr: value, .. } = item {
                let value = match &holds {
                    Some(holds) => either(read(holds, at), value, null(at)),
                    None => value,
                };
                names.push(self.once(value));
            }
        }
        self.tell_found(is_there, at);
        names
    }

    /// Has the function know how many rows its last statement gave or changed.
    pub(super) fn count_rows_told(&mut self, at: Location) {
        self.begin(
            ROWS.to_owned(),
            ColumnType::Int8.value_type(),
            number(0, at),
        );
    }

    /// Says what it comes to.
    pub(super) fn come_to(&mut self, comes: Comes) {
        self.comes = comes;
    }

    /// Says what its text is of, which begins here.
    pub(super) const fn be(&mut self, kind: RoutineKind) {
        self.kind = kind;
        self.own = self.variables.len();
    }

    /// What it comes to.
    pub(super) const fn comes(&self) -> &Comes {
        &self.comes
    }

    /// Ends the path with these `values`, which are those of its row.
    pub(super) fn answer_with(&mut self, values: Vec<Expr>, at: Location) -> Result<(), SqlError> {
        if self.comes == Comes::Nothing {
            return Ok(());
        }
        if self.gives.is_some() {
            self.give_values((Giver::Return, at), values);
            self.end(yes(at));
            return Ok(());
        }
        let value = values.into_iter().next();
        let why = Misroutine::NoBody;
        self.end(value.ok_or(SqlError::Routine { at, why })?);
        Ok(())
    }

    /// Why `RETURN` says no value, if it is not to.
    pub(super) fn without_value(&self) -> Option<Misroutine> {
        match self.comes {
            Comes::Value => self.gives_out().map(|()| Misroutine::Out),
            Comes::Nothing if self.kind == RoutineKind::Procedure => Some(Misroutine::Returning),
            Comes::Nothing => Some(Misroutine::Void),
            Comes::Out(_) => Some(Misroutine::Out),
        }
    }

    /// Whether another variable has the name here of one that it comes to.
    pub(super) fn is_out_hidden(&self) -> bool {
        let one = match &self.comes {
            Comes::Out(name) => Some(name),
            Comes::Value | Comes::Nothing => None,
        };
        let columns = self.gives().filter(|gives| gives.of() == Of::Variables);
        let columns = columns.into_iter().flat_map(Gives::columns);
        let mut names = one.into_iter().chain(columns.map(|(name, _)| name));
        names.any(|name| self.is_declared_after(self.own, name))
    }

    /// Ends the path with what it comes to without a value that is said: nothing if it does not.
    pub(super) fn come_out(&mut self, at: Location) -> Option<()> {
        let value = match &self.comes {
            Comes::Value => {
                self.gives_out()?;
                if self.path != Path::Never {
                    let gives = self.gives.as_ref().into_iter().flat_map(Gives::columns);
                    let values = gives.map(|(name, _)| read(name, at)).collect();
                    self.give_values((Giver::Return, at), values);
                }
                yes(at)
            }
            Comes::Nothing => text("", at),
            Comes::Out(name) => read(name, at),
        };
        self.end(value);
        Some(())
    }

    /// Notes that it asks whether its last statement did anything.
    pub(super) const fn ask_found(&mut self) {
        self.asks = Some(());
    }

    /// How many that are, if it knows.
    pub(super) fn rows(&self, at: Location) -> Option<Expr> {
        self.is_telling_rows().then(|| read(ROWS, at))
    }

    /// Whether it is to know.
    pub(super) fn is_telling_rows(&self) -> bool {
        self.variable(ROWS).is_some()
    }

    /// Notes that they are `count`.
    fn tell_rows(&mut self, count: Expr) {
        if self.is_telling_rows() {
            let at = count.at;
            let count = self.here(count, read(ROWS, at));
            self.put(ROWS, Some(ColumnType::Int8.value_type()), count);
        }
    }

    /// Begins to handle an error, of which this is `said`.
    pub(super) fn handle(&mut self, said: Said) {
        self.handling.push(said);
    }

    /// Is done with that.
    pub(super) fn handled(&mut self) {
        let _said = self.handling.pop();
    }

    /// What is told of the error that is being handled.
    pub(super) fn handling(&self) -> Option<&Said> {
        self.handling.last()
    }

    /// Has `query` find nothing where the path does not lead.
    fn narrow(&self, query: &mut Query) {
        if let Path::Where(path) = &self.path {
            let path = read(path, query.at);
            query.filter = Some(match query.filter.take() {
                Some(own) => both(path, own),
                None => path,
            });
        }
    }

    /// Asks for what the first row of `query` has, and lets go of it.
    pub(super) fn perform(&mut self, query: Box<Query>) {
        let width = query.items.len();
        let _given = self.asked(query, width);
    }

    /// Does `change`, the first row that it returns what `variables` are from then on, in this
    /// order, or NULL where it returns none, and an error where it returns more than they are for;
    /// `asks` is that somebody asks whether it did anything.
    pub(super) fn change(
        &mut self,
        mut change: Changing,
        (variables, more): (&[Variable], Strict),
        asks: Option<()>,
        at: Location,
    ) {
        let path = match &self.path {
            Path::Never => return,
            Path::Always => None,
            Path::Where(path) => Some(path.clone()),
        };
        let asks = asks.filter(|()| !self.is_declared_after(1, FOUND));
        let asked = asks.is_some() || self.is_telling_rows();
        let count = (asked || !variables.is_empty()).then(|| self.name());
        let returned = change.returning_mut();
        if count.is_some() {
            let told = SelectItem::Expr {
                expr: read(ROW_NUMBER, at),
                alias: None,
            };
            returned.items.insert(0, told);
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
            let least = Box::new(number(least, at));
            let over = Operator::Compare(CmpOp::Gt);
            expr(
                ExprKind::Binary(Box::new(read(&count, at)), over, least),
                at,
            )
        };
        self.tell_rows(read(&count, at));
        if asks.is_some() {
            let value = self.here(more_than(0), read(FOUND, at));
            self.put(FOUND, Some(ColumnType::Truth.value_type()), value);
        }
        if variables.is_empty() {
            return;
        }
        if more == Strict::One {
            let rest = self.part(more_than(1));
            self.fail(Failure::several(at), at);
            self.path = rest;
        }
        for (variable, name) in variables.iter().zip(&names) {
            self.assign(variable, read(name, at));
        }
    }

    /// Whether the steps are in a loop.
    fn is_turning(&self) -> bool {
        let mut around = self.around.iter();
        around.any(|around| matches!(around, Around::Loop(_)))
    }

    /// Has a variable called `name` that is a row of any columns.
    pub(super) fn declare_row(&mut self, name: String, stays: Stays) {
        let columns = Columns::Given(stays);
        self.rows.push(Row { name, columns });
    }

    /// Has one that is a row of a table which has these `columns`, all NULL at first.
    pub(super) fn declare_row_of(
        &mut self,
        name: String,
        columns: Vec<(String, ValueType)>,
        at: Location,
    ) {
        let columns = columns.into_iter().map(|(column, value_type)| Variable {
            record: Some(Record::Own(name.clone())),
            name: column,
            value_type,
            change: Change::Any,
            nulls: Nulls::Any,
        });
        let columns: Vec<_> = columns.collect();
        for column in &columns {
            self.set(column, made(null(at), &column.value_type));
        }
        let columns = Columns::Known(columns);
        self.rows.push(Row { name, columns });
    }

    /// The columns of the row called `name`, if a variable is one.
    pub(super) fn row(&self, name: &str) -> Option<&Columns> {
        let row = self.rows.iter().find(|row| row.name == name);
        row.map(|row| &row.columns)
    }

    /// How many variables are rows.
    pub(super) const fn count_rows(&self) -> usize {
        self.rows.len()
    }

    /// Has only the first `count` of them.
    pub(super) fn forget_rows(&mut self, count: usize) {
        self.rows.truncate(count);
    }

    /// Gives the flag `name` the truth `value` where the path leads.
    fn flag(&mut self, name: &str, value: fn(Location) -> Expr, at: Location) {
        let value = self.here(value(at), read(name, at));
        self.put(name, Some(ColumnType::Truth.value_type()), value);
    }

    /// Begins a block called `label`.
    pub(super) fn open(&mut self, label: String, at: Location) {
        let left = self.named(no(at), Some(ColumnType::Truth.value_type()));
        self.around.push(Around::Block {
            label,
            left,
            use_of: Use::None,
        });
    }

    /// Comes to the end of that, which is `at` this place.
    pub(super) fn close(&mut self, at: Location) {
        if let Some(Around::Block {
            left,
            use_of: Use::Some,
            ..
        }) = self.around.pop()
        {
            let path = std::mem::replace(&mut self.path, Path::Never);
            self.path = self.joined(vec![path, Path::Where(left)], at);
        }
    }

    /// Begins a loop called `label`, whose first turn is where `first` is true.
    pub(super) fn turn(&mut self, label: Option<String>, first: Expr) {
        let at = first.at;
        let first = self.here(first, no(at));
        let again = self.named(first, Some(ColumnType::Truth.value_type()));
        let gone = self.name();
        let path = self.path.clone();
        if path != Path::Never {
            self.path = Path::Always;
        }
        self.around.push(Around::Loop(Turning {
            label,
            before: std::mem::take(&mut self.steps),
            path,
            again,
            gone,
            use_of: Use::None,
            list: None,
        }));
    }

    /// The innermost loop, if that is the innermost that the steps are in.
    fn turning(&self) -> Option<&Turning> {
        match self.around.last() {
            Some(Around::Loop(turning)) => Some(turning),
            Some(Around::Block { .. } | Around::Guarded(_)) | None => None,
        }
    }

    /// Goes out of the loop that has just begun a turn where `holds` does not hold.
    pub(super) fn turn_while(&mut self, holds: Expr) {
        let at = holds.at;
        let rest = self.part(holds);
        let taken = std::mem::replace(&mut self.path, rest);
        if let Some(again) = self.turning().map(|turning| turning.again.clone()) {
            self.flag(&again, no, at);
        }
        self.path = taken;
    }

    /// Comes to the end of a turn, wherever that led.
    pub(super) fn turn_over(&mut self) {
        if self.turning().is_some_and(|one| one.path != Path::Never) {
            self.path = Path::Always;
        }
    }

    /// Has the number called `counter` be `next` and the loop go on if `more` is true, at the end
    /// of a turn that does not go out of it.
    pub(super) fn count_on(&mut self, counter: &str, more: Expr, next: Expr) {
        let Some(again) = self.turning().map(|turning| turning.again.clone()) else {
            return;
        };
        let at = more.at;
        let more = both(read(&again, at), more);
        self.put(&again, Some(ColumnType::Truth.value_type()), more);
        let next = either(read(&again, at), next, read(counter, at));
        self.put(counter, Some(ColumnType::Int8.value_type()), next);
    }

    /// Ends the path with `value` as what the function comes to, in a loop or several.
    fn end_in_loop(&mut self, value: Expr) {
        if self.path == Path::Never {
            return;
        }
        let at = value.at;
        let (into, ended) = match &self.given {
            Some(given) => (given.value.clone(), given.ended.clone()),
            None => (self.name(), self.name()),
        };
        let value = self.here(value, read(&into, at));
        self.put(&into, Some(self.returns.clone()), value);
        self.flag(&ended, yes, at);
        self.given = Some(Given { value: into, ended });
        self.go_out(0, at);
        self.path = Path::Never;
    }

    /// Goes out of each loop after the first `count` that the steps are in, and on from there.
    fn go_out(&mut self, count: usize, at: Location) {
        let mut flags = Vec::new();
        for around in self.around.iter_mut().skip(count) {
            if let Around::Loop(turning) = around {
                turning.use_of = Use::Some;
                flags.push((turning.again.clone(), turning.gone.clone()));
            }
        }
        for (again, gone) in flags {
            self.flag(&again, no, at);
            self.flag(&gone, yes, at);
        }
    }

    /// Goes to the end of what is called `label`, or of the innermost loop, or to its next turn.
    pub(super) fn leap(
        &mut self,
        leap: Leap,
        (label, at): (Option<String>, Location),
    ) -> Result<(), SqlError> {
        let refused = |why| SqlError::Routine { at, why };
        let place = self.around.iter().rposition(|around| match around {
            Around::Loop(turning) => label.is_none() || turning.label == label,
            Around::Block { label: own, .. } => label.as_ref() == Some(own),
            Around::Guarded(_) => false,
        });
        let (Some(place), Some(found)) =
            (place, place.and_then(|place| self.around.get_mut(place)))
        else {
            return Err(refused(match (label, leap) {
                (Some(label), _) => Misroutine::NoLabel(label),
                (None, Leap::Exit) => Misroutine::NoLoop("exit"),
                (None, Leap::Continue) => Misroutine::NoLoop("continue"),
            }));
        };
        let flag: Option<(String, fn(Location) -> Expr)> = match (found, leap) {
            (Around::Loop(turning), Leap::Exit) => Some((turning.again.clone(), no)),
            (Around::Loop(_), Leap::Continue) | (Around::Guarded(_), _) => None,
            (Around::Block { left, use_of, .. }, Leap::Exit) => {
                *use_of = Use::Some;
                Some((left.clone(), yes))
            }
            (Around::Block { label, .. }, Leap::Continue) => {
                return Err(refused(Misroutine::NoTurns(label.clone())));
            }
        };
        if self.path == Path::Never {
            return Ok(());
        }
        self.go_out(place.saturating_add(1), at);
        if let Some((name, value)) = flag {
            self.flag(&name, value, at);
        }
        self.path = Path::Never;
        Ok(())
    }

    /// The same where `holds` does.
    pub(super) fn leap_where(
        &mut self,
        leap: Leap,
        (label, at): (Option<String>, Location),
        holds: Expr,
    ) -> Result<(), SqlError> {
        let rest = self.part(holds);
        self.leap(leap, (label, at))?;
        self.path = rest;
        Ok(())
    }

    /// Comes to the end of the innermost loop, which is `at` this place.
    pub(super) fn turned(&mut self, at: Location) {
        let Some(Around::Loop(turning)) = self.around.pop() else {
            return;
        };
        let steps = std::mem::replace(&mut self.steps, turning.before);
        self.path = turning.path;
        if self.path == Path::Never {
            return;
        }
        let truth = || Some(ColumnType::Truth.value_type());
        let gone = (turning.use_of == Use::Some).then_some(turning.gone);
        if let Some(gone) = &gone {
            self.put(gone, truth(), no(at));
        }
        let given = if self.is_turning() {
            None
        } else {
            self.given.take()
        };
        if let Some(list) = &turning.list {
            self.put(list, None, null(at));
        }
        if let Some(given) = &given {
            let nothing = made(null(at), &self.returns);
            self.put(&given.value, Some(self.returns.clone()), nothing);
            self.put(&given.ended, truth(), no(at));
        }
        let carried = self.carried(&steps);
        let records = self.stays(&steps);
        self.steps.push(Step::Loop {
            again: turning.again,
            carried,
            records,
            steps,
        });
        if let Some(gone) = gone {
            let stays = expr(ExprKind::Not(Box::new(read(&gone, at))), at);
            let stays = self.here(stays, no(at));
            self.path = Path::Where(self.named(stays, truth()));
        }
        if let Some(given) = given {
            self.ends.push(End {
                path: Path::Where(given.ended),
                value: read(&given.value, at),
                after: self.steps.len(),
            });
        }
        if let Some(list) = turning.list {
            self.give_list(list, at);
        }
    }

    /// Whether `name`, of `record` if that is one, had a value before the steps that are read.
    fn is_there(&self, record: Option<&Record>, name: &str) -> bool {
        if matches!(record, Some(Record::Of(_))) {
            return true;
        }
        let given = self.given.iter();
        let given = given.flat_map(|given| [&given.value, &given.ended]);
        let mut kept = given.chain(self.around.iter().filter_map(|around| match around {
            Around::Loop(turning) => Some(&turning.gone),
            Around::Block { .. } | Around::Guarded(_) => None,
        }));
        if record.is_none() && kept.any(|kept| kept == name) {
            return true;
        }
        let before = self.around.iter().filter_map(|around| match around {
            Around::Loop(turning) => Some(&turning.before),
            Around::Block { .. } | Around::Guarded(_) => None,
        });
        let mut before = before.chain([&self.steps]).flatten();
        if let Some(Record::Own(record)) = record
            && matches!(self.row(record), Some(Columns::Given(_)))
        {
            return before.any(|step| has_row(step, record));
        }
        before.any(|step| gives(step).any(|own| own.record.as_ref() == record && own.name == name))
    }

    /// What `steps` give a value that had one before.
    fn carried(&self, steps: &[Step]) -> Vec<Carried> {
        let mut carried: Vec<Carried> = Vec::new();
        // All columns of these go on.
        let whole = self.stays(steps);
        let is_of_whole = |one: &Carried| match &one.record {
            Some(Record::Own(record)) => whole.contains(record),
            Some(Record::Of(_)) | None => false,
        };
        let given = steps.iter().flat_map(gives);
        for given in given.filter(|one| !is_of_whole(one)) {
            let is_same = |one: &Carried| one.record == given.record && one.name == given.name;
            if !carried.iter().any(is_same) && self.is_there(given.record.as_ref(), &given.name) {
                carried.push(given);
            }
        }
        carried
    }

    /// The records that `steps` give a row and that are asked for after that turn.
    fn stays(&self, steps: &[Step]) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for step in steps {
            let more = match step {
                Step::Take {
                    by: Taken::Record(name),
                    ..
                } => vec![name.clone()],
                Step::Loop { records, .. } => records.clone(),
                Step::Take { .. }
                | Step::Attempt { .. }
                | Step::Bind { .. }
                | Step::Fetch { .. }
                | Step::Call { .. }
                | Step::Change { .. }
                | Step::Collect { .. }
                | Step::Give { .. }
                | Step::Forget(_) => Vec::new(),
            };
            for name in more {
                let stays = matches!(self.row(&name), Some(Columns::Given(Stays::Whole)));
                if stays && !all.contains(&name) {
                    all.push(name);
                }
            }
        }
        all
    }

    /// Asks for all rows of `query`: the name of the list of them.
    pub(super) fn collect(&mut self, mut query: Box<Query>) -> String {
        let rows = self.name();
        if self.path != Path::Never {
            self.narrow(&mut query);
            self.steps.push(Step::Collect {
                rows: rows.clone(),
                query,
            });
        }
        rows
    }

    /// Gives `by` the first row of `query`, or NULL for each column where there is none. If it is
    /// `strict`, there has to be one row, and the query gives no more than two.
    pub(super) fn receive(&mut self, by: &Receiving, query: Box<Query>, strict: Strict) {
        let at = query.at;
        let (rows, count) = self.counted(query);
        let is = |than, number| is_count(&count, (than, number), at);
        if strict == Strict::One {
            let none = Failure::new("P0002", "query returned no rows", at);
            self.fail_where(is(CmpOp::Eq, 0), none);
            self.fail_where(is(CmpOp::Gt, 1), Failure::several(at));
        }
        self.tell_rows(read(&count, at));
        self.find(is(CmpOp::Gt, 0));
        self.take(by, &rows, number(1, at));
    }

    /// Asks for all rows of `query`, and for nothing that they have: the name of the list of them.
    pub(super) fn perform_all(&mut self, query: Box<Query>) -> String {
        let at = query.at;
        let (rows, count) = self.counted(query);
        self.tell_rows(read(&count, at));
        self.find(is_count(&count, (CmpOp::Gt, 0), at));
        rows
    }

    /// Asks for all rows of `query`: the names of the list of them and of how many there are.
    fn counted(&mut self, query: Box<Query>) -> (String, String) {
        let at = query.at;
        let rows = self.collect(query);
        let count = Function::plain(at, Spelling::Call, "cardinality", vec![read(&rows, at)]);
        let count = self.once(expr(ExprKind::Function(count), at));
        (rows, count)
    }

    /// Leaves `variables` what they are where the one called `holds` is true, and makes them NULL
    /// elsewhere.
    pub(super) fn keep_where(&mut self, holds: &str, variables: &[Variable], at: Location) {
        for variable in variables {
            let kept = either(read(holds, at), variable.read(at), null(at));
            self.assign(variable, kept);
        }
    }

    /// Has [`FOUND`] be whether `is_there`: what was asked for last, or a turn of a loop.
    /// A parameter of that name is another.
    pub(super) fn find(&mut self, is_there: Expr) {
        if !self.is_declared_after(1, FOUND) {
            let at = is_there.at;
            let value = self.here(is_there, read(FOUND, at));
            self.put(FOUND, Some(ColumnType::Truth.value_type()), value);
        }
    }

    /// Has `by` have the row of `rows` that is at this `place`, from 1.
    pub(super) fn take(&mut self, by: &Receiving, rows: &str, place: Expr) {
        if self.path == Path::Never {
            return;
        }
        let at = place.at;
        let rows = rows.to_owned();
        match by {
            Receiving::Row(name) => {
                let by = Taken::Record(name.clone());
                let path = match &self.path {
                    Path::Where(path) => Some(path.clone()),
                    Path::Always | Path::Never => None,
                };
                self.steps.push(Step::Take {
                    by,
                    path,
                    rows,
                    place,
                });
            }
            Receiving::Each(variables) => {
                let names: Vec<_> = variables.iter().map(|_| self.name()).collect();
                let by = Taken::Each(names.clone());
                self.steps.push(Step::Take {
                    by,
                    path: None,
                    rows,
                    place,
                });
                for (variable, name) in variables.iter().zip(&names) {
                    self.assign(variable, read(name, at));
                }
            }
        }
    }

    /// The whole, whose text ends `at`.
    pub(super) fn finish(mut self, at: Location) -> Program {
        let message = if self.is_reacting() {
            "control reached end of trigger procedure without RETURN"
        } else {
            "control reached end of function without RETURN"
        };
        // Nothing comes after these that could go by a name.
        let last_end = self.ends.last().map_or(0, |end| end.after);
        while self.steps.len() > last_end && matches!(self.steps.last(), Some(Step::Forget(_))) {
            let _last = self.steps.pop();
        }
        if self.gives_any_number() {
            self.end(yes(at));
        } else if self.come_out(at).is_none() {
            self.fail(Failure::new("2F005", message, at), at);
        }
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
            rows: self.gives.map(Gives::into_columns),
            list: self.list,
        }
    }
}

/// How many rows a query has to have whose first a variable has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Strict {
    /// Any number.
    Any,
    /// `STRICT`
    One,
}

/// Whether what the name `count` has is to the number as `than` says.
fn is_count(count: &str, (than, number): (CmpOp, i64), at: Location) -> Expr {
    let number = Box::new(self::number(number, at));
    let count = Box::new(read(count, at));
    let kind = ExprKind::Binary(count, Operator::Compare(than), number);
    expr(kind, at)
}

/// Where the ways of [`Arms`] are that are not gone yet.
pub(super) struct Rest(Path);

/// A variable that another of its name hides, and what its value is called meanwhile.
pub(super) struct Hidden {
    variable: Variable,
    value: String,
}

/// What has each row that a loop goes through.
pub(super) enum Receiving {
    /// A variable of this name that is a row of any columns.
    Row(String),
    /// These, one value each.
    Each(Vec<Variable>),
}

/// Whether the variable `record` is a row of any columns after `step` that it was none before.
fn has_row(step: &Step, record: &str) -> bool {
    match step {
        Step::Take {
            by: Taken::Record(name),
            ..
        } => name == record,
        Step::Loop { records, .. } => records.iter().any(|name| name == record),
        Step::Take { .. }
        | Step::Attempt { .. }
        | Step::Bind { .. }
        | Step::Fetch { .. }
        | Step::Call { .. }
        | Step::Change { .. }
        | Step::Collect { .. }
        | Step::Give { .. }
        | Step::Forget(_) => false,
    }
}

/// What `step` gives a value.
fn gives(step: &Step) -> impl Iterator<Item = Carried> {
    let named = |name: &String| Carried {
        record: None,
        name: name.clone(),
        value_type: None,
    };
    let given = match step {
        Step::Bind {
            record,
            name,
            value_type,
            ..
        } => vec![Carried {
            record: record.clone(),
            name: name.clone(),
            value_type: value_type.clone(),
        }],
        Step::Attempt {
            came,
            name,
            value_type,
            ..
        } => {
            let value = Carried {
                record: None,
                name: name.clone(),
                value_type: value_type.clone(),
            };
            vec![named(came), value]
        }
        Step::Fetch { names, .. } => names.iter().map(named).collect(),
        Step::Change { names, count, .. } => names.iter().chain(count).map(named).collect(),
        Step::Call { gives, .. } => vec![named(gives.name())],
        Step::Loop { carried, .. } => carried.clone(),
        Step::Collect { rows, .. } => vec![named(rows)],
        Step::Take { by, .. } => match by {
            Taken::Record(_) => Vec::new(),
            Taken::Each(names) => names.iter().map(named).collect(),
        },
        Step::Give { into, .. } => into.iter().map(named).collect(),
        Step::Forget(_) => Vec::new(),
    };
    given.into_iter()
}
