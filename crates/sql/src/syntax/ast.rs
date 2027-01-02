//! The SQL this front end reads, as a tree.
//!
//! Only the forms the lowering gives a meaning to have a place here; the parser refuses the
//! rest with [`SqlError::Unsupported`](crate::SqlError::Unsupported). Names are already folded
//! as PostgreSQL folds them, and operators and literals already use the GQL types they lower to.

use std::collections::BTreeSet;
use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{
    BinaryOp, CmpOp, FixpointRows, GraphTable, NullOrder, Overriding, SetOp, SetQuantifier,
    SortDirection, TruthValue, UnaryOp, ValueType, WindowFrame,
};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::{Attempted, Drawn};

use crate::aims::Doing;
use crate::domain::Ruled;
use crate::error::{Giver, Location, Misrecursion, SqlError};
use crate::lower::is_of_rows;
use crate::routine::{Routine, RoutineKind, Row, Rows};
use crate::schema::{Level, OnView, Timing, TriggerEvent, Version};

/// `[WITH …] statement`
#[derive(Debug)]
pub(crate) struct Whole {
    /// The changes that `WITH` names, in order, and the queries whose rows are to be the same
    /// wherever they are read. What it names of other queries stands where it is read.
    pub(crate) asides: Vec<Aside>,
    /// The statement.
    pub(crate) statement: Statement,
    /// How many bytes of text it is.
    pub(crate) length: usize,
}

/// What `WITH` names to be done once, before its statement.
#[derive(Debug)]
pub(crate) enum Aside {
    /// A change.
    Change(Box<Change>),
    /// A query.
    Query(Box<Query>),
}

impl Aside {
    /// Whether it changes a table.
    pub(crate) const fn changes(&self) -> bool {
        matches!(self, Self::Change(_))
    }
}

/// One statement.
#[derive(Debug)]
pub(crate) enum Statement {
    /// `SELECT …`
    Query(Box<Query>),
    /// The same of one that calls a function which does something to a table.
    Calls(Box<Calls>),
    /// `INSERT`, `UPDATE` or `DELETE`
    Change(Box<Change>),
    /// `CALL` or `DO`
    Invoke(Box<Invocation>),
    /// `CREATE [EDGE] TABLE …`
    CreateTable(CreateTable),
    /// `CREATE TABLE … AS …`, `SELECT … INTO …` or `CREATE MATERIALIZED VIEW …`
    FillTable(crate::schema::FillTable),
    /// `CREATE TABLE` with `LIKE` among its columns.
    LikeTable(crate::schema::LikeTable),
    /// `ALTER TABLE …`
    AlterTable(AlterTable),
    /// `DROP TABLE …`
    DropTable(Dropped),
    /// `CREATE INDEX …`
    CreateIndex(CreateIndex),
    /// `DROP INDEX …`
    DropIndex(Dropped),
    /// `CREATE SEQUENCE …`
    CreateSequence(CreateSequence),
    /// `ALTER SEQUENCE …`
    AlterSequence(AlterSequence),
    /// `DROP SEQUENCE …`
    DropSequence(Dropped),
    /// `CREATE VIEW …`
    CreateView(crate::schema::CreateView),
    /// `DROP VIEW …`
    DropView(Dropped),
    /// `REFRESH MATERIALIZED VIEW …`
    RefreshView(crate::schema::RefreshView),
    /// `DROP MATERIALIZED VIEW …`
    DropMaterializedView(Dropped),
    /// `CREATE TYPE …`
    CreateType(crate::schema::CreateType),
    /// `CREATE DOMAIN …`
    CreateDomain(Box<CreateDomain>),
    /// `ALTER DOMAIN …`
    AlterDomain(Box<AlterDomain>),
    /// `DROP DOMAIN …`
    DropDomain(Dropped),
    /// `CREATE FUNCTION`
    CreateFunction(Box<CreateFunction>),
    /// `DROP FUNCTION`
    DropFunction(crate::schema::DropFunction),
    /// `CREATE TRIGGER`
    CreateTrigger(Box<CreateTrigger>),
    /// `DROP TRIGGER`
    DropTrigger(crate::schema::DropTrigger),
    /// `CREATE SCHEMA`
    CreateSchema(crate::schema::CreateSchema),
    /// `DROP SCHEMA`
    DropSchema(Dropped),
    /// `ALTER TYPE …`
    AlterType(crate::schema::AlterType),
    /// `DROP TYPE …`
    DropType(Dropped),
    /// `COMMENT ON …`
    Comment(Comment),
    /// `ALTER … RENAME …`
    Rename(Rename),
    /// `TRUNCATE …`
    Truncate(Truncate),
    /// `GRANT …` or `REVOKE …`
    Grant(Grant),
}

/// A statement that does what a procedure does.
#[derive(Debug)]
pub(crate) struct Invocation {
    /// How it says which.
    pub(crate) of: Invoked,
    /// The query that does it, which is that of a call of a function: [`Statement::Query`] or
    /// [`Statement::Calls`].
    pub(crate) does: Statement,
    /// Whether the row of that is an answer.
    pub(crate) gives: Answers,
}

/// How a statement says what procedure it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Invoked {
    /// By its name (`CALL`).
    Procedure,
    /// With all that it does (`DO`).
    Block,
}

/// Whether a statement answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answers {
    /// With the row of what is `OUT`.
    Row,
    /// With nothing but that it is done.
    Nothing,
}

/// `ALTER … name RENAME part TO name`.
#[derive(Debug)]
pub(crate) struct Rename {
    /// What it is said to be.
    pub(crate) of: crate::schema::Relation,
    /// Its name.
    pub(crate) name: Name,
    /// What `IF EXISTS` asks when there is none.
    pub(crate) missing: crate::schema::OnMissing,
    /// What of it is renamed.
    pub(crate) part: RenamedPart,
    /// What that is to be called.
    pub(crate) to: Name,
}

/// What of a relation is renamed.
#[derive(Debug)]
pub(crate) enum RenamedPart {
    /// It itself.
    Whole,
    /// The schema that it is in.
    Schema,
    /// A column.
    Column(Name),
    /// A constraint.
    Constraint(Name),
}

/// `TRUNCATE name, … …`.
#[derive(Debug)]
pub(crate) struct Truncate {
    /// The tables.
    pub(crate) tables: Vec<Name>,
    /// What becomes of the sequences of their columns.
    pub(crate) numbers: crate::schema::Numbering,
    /// What to do about the tables that refer to them.
    pub(crate) dependents: crate::schema::Dependents,
}

/// `COMMENT ON … IS {'text' | NULL}`.
#[derive(Debug)]
pub(crate) struct Comment {
    /// What it is said of.
    pub(crate) on: Commented,
    /// What is said, or that nothing is.
    pub(crate) text: Option<String>,
}

/// What something is said of.
#[derive(Debug)]
pub(crate) enum Commented {
    /// `TABLE name`
    Table(Name),
    /// `COLUMN table.column`
    Column(Name, Name),
    /// `CONSTRAINT name ON table`
    Constraint {
        /// The table.
        table: Name,
        /// Its constraint.
        name: Name,
    },
    /// `INDEX name`
    Index(Name),
    /// `SEQUENCE name`
    Sequence(Name),
    /// `VIEW name`
    View(Name),
    /// `MATERIALIZED VIEW name`
    MaterializedView(Name),
    /// `TYPE name`
    Type(Name),
    /// `DOMAIN name`
    Domain(Name),
    /// `SCHEMA name`
    Schema(String),
    /// `FUNCTION name [( type, … )]`
    Function(crate::schema::Signature),
}

/// `CREATE [EDGE] TABLE [IF NOT EXISTS] name ( … ) [ON DELETE …] [STRICT]`.
#[derive(Debug)]
pub(crate) struct CreateTable {
    /// The table.
    pub(crate) name: Name,
    /// What `IF NOT EXISTS` asks of an existing table.
    pub(crate) existing: crate::schema::OnExisting,
    /// A vertex table, or an edge table with its endpoints.
    pub(crate) shape: TableShape,
    /// The columns, in order.
    pub(crate) columns: Vec<ColumnDef>,
    /// What the rows keep to, as the columns and then the table state it.
    pub(crate) constraints: Vec<ConstraintDef>,
    /// `STRICT` or not.
    pub(crate) mode: crate::schema::Mode,
}

/// The shape a `CREATE TABLE` gives its table.
#[derive(Debug)]
pub(crate) enum TableShape {
    /// `CREATE TABLE`: a vertex label.
    Vertex,
    /// `CREATE EDGE TABLE`: an edge label.
    Edge {
        /// The `FROM a TO b` pairs, in order.
        connections: Vec<(Name, Name)>,
        /// `ON DELETE`.
        on_delete: crate::schema::OnDelete,
    },
}

/// `name type [NOT NULL | NULL | DEFAULT … | STORAGE …] …`.
#[derive(Debug)]
pub(crate) struct ColumnDef {
    /// The column.
    pub(crate) name: Name,
    /// The type, in GQL's terms.
    pub(crate) value_type: ValueType,
    /// The domain that it is of, if it is of one.
    pub(crate) domain: Option<String>,
    /// `NOT NULL` or not.
    pub(crate) nullability: crate::schema::Nullability,
    /// `DEFAULT`, or the value a `serial` type gives.
    pub(crate) default: Option<DefaultDef>,
    /// `STORAGE INLINE` or the default.
    pub(crate) storage: crate::schema::Storage,
}

/// `CREATE DOMAIN name AS type …`.
#[derive(Debug)]
pub(crate) struct CreateDomain {
    /// The name.
    pub(crate) name: String,
    /// The type below it, which is no domain.
    pub(crate) value_type: ValueType,
    /// The domain that it is of, if it is of one.
    pub(crate) over: Option<String>,
    /// `NOT NULL` or not.
    pub(crate) nullability: crate::schema::Nullability,
    /// `DEFAULT`
    pub(crate) default: Option<DefaultDef>,
    /// The rules.
    pub(crate) checks: Vec<DomainCheck>,
}

/// `CREATE [OR REPLACE] FUNCTION name ( … ) RETURNS type LANGUAGE sql …`.
#[derive(Debug)]
pub(crate) struct CreateFunction {
    /// What it declares.
    pub(crate) declared: crate::schema::CreateFunction,
    /// What its values are where a call does not give them.
    pub(crate) defaults: Vec<Option<Expr>>,
    /// Its query.
    pub(crate) query: Box<Query>,
    /// Where its name is.
    pub(crate) at: Location,
}

/// `CREATE [OR REPLACE] TRIGGER name {BEFORE | AFTER} … ON table FOR EACH {ROW | STATEMENT} …`.
#[derive(Debug)]
pub(crate) struct CreateTrigger {
    /// The name.
    pub(crate) name: String,
    /// The table.
    pub(crate) table: Name,
    /// The columns of that, if there is one of that name.
    pub(crate) columns: Option<Vec<(String, ValueType)>>,
    /// What to do when the table has one of that name.
    pub(crate) there: OnView,
    /// When it does that, and for what.
    pub(crate) frame: Framing,
    /// What it does on each of its events.
    pub(crate) fires: Vec<Fires>,
    /// The condition of the rows that it is about.
    pub(crate) when: Option<FormulaDef>,
    /// What the host calls the function.
    pub(crate) function: String,
    /// Where that is named.
    pub(crate) called: Location,
    /// What that is given.
    pub(crate) arguments: Vec<String>,
}

/// When a trigger is called, and for what.
#[derive(Clone, Debug)]
pub(crate) struct Framing {
    /// Before the rows are written or after.
    pub(crate) timing: Timing,
    /// For each of them or for all at once.
    pub(crate) level: Level,
    /// What it calls the tables of all the rows as they were and as they are, if anything.
    pub(crate) tables: [Option<String>; 2],
}

/// What a trigger does on one event.
#[derive(Debug)]
pub(crate) struct Fires {
    /// The event.
    pub(crate) event: TriggerEvent,
    /// The columns that it is about, if not all.
    pub(crate) of: Vec<Name>,
    /// What is done, if the table and the function are there.
    pub(crate) program: Option<Expr>,
}

/// `[CONSTRAINT name] CHECK (…)` of a domain.
#[derive(Debug)]
pub(crate) struct DomainCheck {
    /// Where it is.
    pub(crate) at: Location,
    /// The name, when given.
    pub(crate) name: Option<String>,
    /// What has to hold.
    pub(crate) holds: FormulaDef,
}

/// `ALTER DOMAIN name …`.
#[derive(Debug)]
pub(crate) struct AlterDomain {
    /// The name.
    pub(crate) name: String,
    /// The type below it.
    pub(crate) value_type: ValueType,
    /// What becomes of it.
    pub(crate) action: DomainAction,
}

/// What an `ALTER DOMAIN` does.
#[derive(Debug)]
pub(crate) enum DomainAction {
    /// `SET DEFAULT …`, or `DROP DEFAULT` with `None`
    Default(Option<DefaultDef>),
    /// `{SET | DROP} NOT NULL`
    Nullability(crate::schema::Nullability),
    /// `ADD [CONSTRAINT name] CHECK (…)`
    AddCheck(DomainCheck),
    /// `DROP CONSTRAINT …`
    DropConstraint(crate::schema::DropConstraint),
}

/// `[CONSTRAINT name] rule [DEFERRABLE …]`.
#[derive(Debug)]
pub(crate) struct ConstraintDef {
    /// Where the rule is.
    pub(crate) at: Location,
    /// The name, when given.
    pub(crate) name: Option<String>,
    /// What the rows keep to.
    pub(crate) rule: RuleDef,
    /// The columns after `INCLUDE`, of a key.
    pub(crate) included: Vec<Name>,
    /// When they have to.
    pub(crate) checked: crate::schema::Checked,
    /// Which rows have to.
    pub(crate) binds: crate::schema::Binding,
}

impl ConstraintDef {
    /// Whether it is a primary key.
    pub(crate) const fn is_key(&self) -> bool {
        matches!(self.rule, RuleDef::Primary(_))
    }
}

/// What the rows of a table keep to, in columns that it names.
#[derive(Debug)]
pub(crate) enum RuleDef {
    /// `PRIMARY KEY (a, …)`
    Primary(Vec<Name>),
    /// `UNIQUE [NULLS [NOT] DISTINCT] (a, …)`
    Unique(Vec<Name>, crate::schema::Nulls),
    /// `FOREIGN KEY (a, …) REFERENCES …`
    References(ReferenceDef),
    /// `CHECK (condition)`
    Check(FormulaDef),
}

/// An expression over the columns of a row.
#[derive(Debug)]
pub(crate) struct FormulaDef {
    /// The expression.
    pub(crate) value: Expr,
    /// It as written.
    pub(crate) written: String,
}

/// `(a, …) REFERENCES table [(b, …)] [ON DELETE …] [ON UPDATE …]`.
#[derive(Debug)]
pub(crate) struct ReferenceDef {
    /// The columns.
    pub(crate) columns: Vec<Name>,
    /// The table that they name rows of.
    pub(crate) table: Name,
    /// The columns of that, or none for its primary key.
    pub(crate) keys: Vec<Name>,
    /// `ON DELETE`.
    pub(crate) on_delete: crate::schema::Action,
    /// `ON UPDATE`.
    pub(crate) on_update: crate::schema::Action,
}

/// The value a column takes when a row leaves it out.
#[derive(Debug)]
pub(crate) enum DefaultDef {
    /// `DEFAULT expr`, and that as written.
    Value(Expr, String),
    /// A value the host makes.
    Generated(crate::schema::Generated),
    /// The next number of a sequence of its own, which is said to count so, and to be called this.
    Numbered(Numbered, crate::schema::Options, Option<String>),
    /// The next number of the sequence of this name.
    Next(String),
    /// What the row's other columns come to: `GENERATED ALWAYS AS (expr) STORED`.
    Computed(FormulaDef),
}

/// How a column is said to have a sequence of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Numbered {
    /// By its type: `serial`.
    Serial,
    /// `GENERATED … AS IDENTITY`
    Identity(crate::schema::Giving),
}

/// `CREATE SEQUENCE [IF NOT EXISTS] name …`.
#[derive(Debug)]
pub(crate) struct CreateSequence {
    /// The name.
    pub(crate) name: String,
    /// What `IF NOT EXISTS` asks of an existing sequence.
    pub(crate) existing: crate::schema::OnExisting,
    /// The type of its numbers.
    pub(crate) value_type: ValueType,
    /// How it counts.
    pub(crate) options: crate::schema::Options,
    /// The table and the column that it belongs to.
    pub(crate) owner: Option<(Name, Name)>,
}

/// `ALTER SEQUENCE [IF EXISTS] name …`.
#[derive(Debug)]
pub(crate) struct AlterSequence {
    /// The name.
    pub(crate) name: String,
    /// What `IF EXISTS` asks of a missing sequence.
    pub(crate) missing: crate::schema::OnMissing,
    /// The changes.
    pub(crate) actions: Vec<SequenceAction>,
}

/// One change that an `ALTER SEQUENCE` makes.
#[derive(Debug)]
pub(crate) enum SequenceAction {
    /// `RESTART [WITH number]`
    Restart(Option<i64>),
    /// `[AS type] option … [RESTART [WITH number]]`
    Count(crate::schema::Recount),
    /// `OWNED BY {table.column | NONE}`
    Owner(Option<(Name, Name)>),
}

/// `ALTER TABLE name action, …`.
#[derive(Debug)]
pub(crate) struct AlterTable {
    /// The table.
    pub(crate) name: Name,
    /// What to do when there is none.
    pub(crate) missing: crate::schema::OnMissing,
    /// The changes, in order.
    pub(crate) actions: Vec<AlterAction>,
}

/// One change that an `ALTER TABLE` makes.
#[derive(Debug)]
pub(crate) enum AlterAction {
    /// `ADD [COLUMN] [IF NOT EXISTS] …`, with the constraints of the column.
    AddColumn(
        Box<ColumnDef>,
        Vec<ConstraintDef>,
        crate::schema::OnExisting,
    ),
    /// `DROP [COLUMN] [IF EXISTS] name [CASCADE]`
    DropColumn(Name, crate::schema::OnMissing, crate::schema::Dependents),
    /// `ADD [CONSTRAINT name] …`
    AddConstraint(ConstraintDef),
    /// `DROP CONSTRAINT …`
    DropConstraint(crate::schema::DropConstraint),
    /// `VALIDATE CONSTRAINT name`
    ValidateConstraint(String),
    /// `ADD [CONSTRAINT name] {PRIMARY KEY | UNIQUE} USING INDEX index`
    AdoptIndex(Location, crate::schema::AdoptIndex),
    /// `ALTER [COLUMN] name …`
    AlterColumn(Name, ColumnAction),
    /// What says how the rows are stored, or what is known of them, which changes no answer.
    Stored,
}

/// What an `ALTER COLUMN` declares.
#[derive(Debug)]
pub(crate) enum ColumnAction {
    /// `[SET DATA] TYPE type`, and the domain that it is of, if it is of one.
    Type(ValueType, Option<String>),
    /// `[SET DATA] TYPE type USING value`, of a value that is not the column cast to the type.
    Work(ValueType, Option<String>, FormulaDef),
    /// `{SET | DROP} NOT NULL`
    Nullability(crate::schema::Nullability),
    /// `SET DEFAULT …`, or `DROP DEFAULT` with `None`
    Default(Option<DefaultDef>),
    /// `ADD GENERATED … AS IDENTITY …`
    Identity(
        crate::schema::Giving,
        crate::schema::Options,
        Option<String>,
    ),
    /// `DROP IDENTITY`
    NoIdentity(crate::schema::OnMissing),
    /// `SET GENERATED …`
    Giving(crate::schema::Giving),
    /// `RESTART …`
    Restart(Option<i64>),
    /// `{SET option | RESTART …} …`
    Count(crate::schema::Recount),
}

/// `[IF EXISTS] name, … [CASCADE]`, after `DROP` and what they are.
#[derive(Debug)]
pub(crate) struct Dropped {
    /// The names.
    pub(crate) names: Vec<Name>,
    /// What `IF EXISTS` asks of a missing one.
    pub(crate) missing: crate::schema::OnMissing,
    /// What `CASCADE` asks of what needs them.
    pub(crate) dependents: crate::schema::Dependents,
}

/// What an index has of each row.
#[derive(Debug)]
pub(crate) enum IndexKeyDef {
    /// `column`
    Column(Name),
    /// `name(…)` or `(expr)`
    Computed(FormulaDef),
}

/// `key [operator class] [ASC | DESC] [NULLS {FIRST | LAST}]`.
#[derive(Debug)]
pub(crate) struct IndexColumnDef {
    /// What the index has of each row.
    pub(crate) key: IndexKeyDef,
    /// The way its values go.
    pub(crate) direction: crate::schema::Direction,
    /// Where its nulls are, if it says.
    pub(crate) nulls: Option<NullOrder>,
    /// What of a document it is, in an index of these.
    pub(crate) contents: crate::schema::Contents,
}

impl From<IndexKeyDef> for IndexColumnDef {
    /// `key`, with nothing said besides.
    fn from(key: IndexKeyDef) -> Self {
        Self {
            key,
            direction: crate::schema::Direction::default(),
            nulls: None,
            contents: crate::schema::Contents::default(),
        }
    }
}

/// `CREATE [UNIQUE] INDEX [IF NOT EXISTS] [name] ON table [USING method] (key, …)
/// [INCLUDE (column, …)] [WHERE condition]`.
#[derive(Debug)]
pub(crate) struct CreateIndex {
    /// The name, when given.
    pub(crate) name: Option<String>,
    /// The table.
    pub(crate) table: Name,
    /// How it finds rows.
    pub(crate) method: crate::schema::Method,
    /// The columns.
    pub(crate) columns: Vec<IndexColumnDef>,
    /// The columns it keeps beside those.
    pub(crate) included: Vec<Name>,
    /// `WHERE`.
    pub(crate) condition: Option<FormulaDef>,
    /// `UNIQUE` or not.
    pub(crate) uniqueness: crate::schema::Uniqueness,
    /// What `IF NOT EXISTS` asks of an existing index.
    pub(crate) existing: crate::schema::OnExisting,
}

/// `SELECT … [FROM …] [WHERE …] [GROUP BY …] [HAVING …] [ORDER BY …] [LIMIT …] [OFFSET …]`.
#[derive(Debug)]
pub(crate) struct Query {
    /// Where `SELECT` is.
    pub(crate) at: Location,
    /// `ALL`, `DISTINCT` or neither.
    pub(crate) quantifier: SetQuantifier,
    /// What `DISTINCT ON ( … )` keeps one row of each of.
    pub(crate) distinct_on: Vec<Expr>,
    /// The select list.
    pub(crate) items: Vec<SelectItem>,
    /// The `FROM` items, separated by commas.
    pub(crate) from: Vec<FromItem>,
    /// `WHERE`.
    pub(crate) filter: Option<Expr>,
    /// `GROUP BY`.
    pub(crate) group_by: Option<GroupBy>,
    /// `HAVING`.
    pub(crate) having: Option<Expr>,
    /// `WINDOW name AS ( … ), …`
    pub(crate) windows: Vec<(String, WindowSpec)>,
    /// The `ORDER BY` keys.
    pub(crate) order_by: Vec<OrderKey>,
    /// `LIMIT`.
    pub(crate) limit: Option<Limit>,
    /// `OFFSET`.
    pub(crate) offset: Option<Expr>,
}

/// `SELECT f(x), … FROM …` or `SELECT … FROM f(x)`, where the function does something to a table.
#[derive(Debug)]
pub(crate) struct Calls {
    /// What it reads before, if that is anything: what is done is done for each row of it.
    pub(crate) given: Option<Box<Query>>,
    /// What is done.
    pub(crate) program: Program,
    /// What gives the rows of the answer that come of one of those, of what is known of that after.
    /// What an item of [`Self::given`] gives as it is are the columns of a table that is called as
    /// [`Self::item`] says.
    pub(crate) answer: Box<Query>,
}

impl Calls {
    /// The name of the table of what the item at this place gives.
    pub(crate) fn item(place: usize) -> String {
        format!("\u{1}item{place}")
    }
}

impl Query {
    /// What it says of its rows and of what it makes of them, outside of its tables.
    pub(crate) fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let grouped = self.group_by.iter().flat_map(|group_by| &group_by.keys);
        let limit = self.limit.as_ref().map(|limit| &limit.count);
        let items = self.items.iter().filter_map(SelectItem::expr);
        items
            .chain(&self.distinct_on)
            .chain(&self.filter)
            .chain(grouped)
            .chain(&self.having)
            .chain(self.order_by.iter().map(|key| &key.expr))
            .chain(limit)
            .chain(&self.offset)
    }

    /// The values that it computes, if it is `SELECT value, …`, with a `WHERE` or without, and no
    /// more: it gives one row then, or none.
    pub(crate) fn values(&self) -> Option<Vec<&Expr>> {
        let is_alone = self.from.is_empty()
            && self.group_by.is_none()
            && self.having.is_none()
            && self.limit.is_none()
            && self.offset.is_none();
        let values = self.items.iter().map(SelectItem::expr);
        let values: Option<Vec<_>> = values.collect();
        let is_of_rows = |value: &&Expr| value.find(&is_of_rows).is_some();
        values.filter(|values| is_alone && !values.iter().any(is_of_rows))
    }

    /// The only value that it computes, if it is `SELECT value` and no more.
    pub(crate) fn value(&self) -> Option<&Expr> {
        let [SelectItem::Expr { expr, .. }] = self.items.as_slice() else {
            return None;
        };
        let is_alone = self.from.is_empty()
            && self.filter.is_none()
            && self.group_by.is_none()
            && self.having.is_none()
            && self.limit.is_none()
            && self.offset.is_none();
        is_alone.then_some(expr)
    }
}

/// How many rows a query gives at most.
#[derive(Debug)]
pub(crate) struct Limit {
    /// So many.
    pub(crate) count: Expr,
    /// Whether it also gives those that are sorted beside the last of them.
    pub(crate) ties: Ties,
}

/// Whether the rows that are sorted beside the last that a query gives are given too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ties {
    /// They are not (`LIMIT`, and `FETCH FIRST … ROWS ONLY`).
    Left,
    /// They are (`FETCH FIRST … ROWS WITH TIES`).
    Kept,
}

/// `GROUP BY [ALL | DISTINCT] …`
#[derive(Debug)]
pub(crate) struct GroupBy {
    /// The keys that are written, one after another.
    pub(crate) keys: Vec<Expr>,
    /// The places of the keys of each grouping; `None` for the one by all of them.
    pub(crate) sets: Option<Vec<Vec<usize>>>,
    /// Whether two groupings by the same keys are both made.
    pub(crate) duplicates: Duplicates,
}

/// One item of a select list.
#[derive(Debug)]
pub(crate) enum SelectItem {
    /// An expression, named by its alias when it has one.
    Expr {
        /// The expression.
        expr: Expr,
        /// `AS alias`.
        alias: Option<String>,
    },
    /// `*`
    Star,
    /// `table.*`
    TableStar(Qualifier),
}

impl SelectItem {
    /// What it is, unless it is all the columns of a table.
    pub(crate) const fn expr(&self) -> Option<&Expr> {
        match self {
            Self::Expr { expr, .. } => Some(expr),
            Self::Star | Self::TableStar(_) => None,
        }
    }

    /// Whether it [has a call](Expr::has_call).
    pub(crate) fn has_call(&self) -> bool {
        matches!(self, Self::Expr { expr, .. } if expr.has_call())
    }
}

/// A `FROM` item and the tables joined to it.
#[derive(Debug)]
pub(crate) struct FromItem {
    /// The first table.
    pub(crate) first: TableRef,
    /// The joined tables, in order.
    pub(crate) joins: Vec<Join>,
}

impl FromItem {
    /// Whether it is the rows that something is done to by a `MERGE`, and nothing else.
    pub(crate) fn is_merged(&self) -> bool {
        let source = &self.first.source;
        let is_merged = matches!(
            source,
            TableSource::Derived {
                rows: DerivedRows::Merged(_),
                ..
            }
        );
        is_merged && self.joins.is_empty()
    }
}

/// One joined table.
#[derive(Debug)]
pub(crate) struct Join {
    /// Whose rows it keeps that join none.
    pub(crate) kind: JoinKind,
    /// The table.
    pub(crate) table: TableRef,
    /// Which of its rows join which of those before.
    pub(crate) condition: JoinCondition,
}

/// Which rows of two tables join.
#[derive(Debug)]
pub(crate) enum JoinCondition {
    /// All: there is no `ON`.
    All,
    /// `ON condition`
    On(Expr),
    /// `USING (column, …)`: those with the same value in each, which are one column then.
    Using(Vec<Name>),
    /// `NATURAL`: as `USING` with every column that both have.
    Natural,
}

/// How a table joins.
#[derive(Debug, Clone, Copy)]
pub(crate) enum JoinKind {
    /// `[INNER] JOIN` or `CROSS JOIN`.
    Inner,
    /// `LEFT [OUTER] JOIN`.
    Left,
    /// `RIGHT [OUTER] JOIN`.
    Right,
    /// `FULL [OUTER] JOIN`.
    Full,
}

/// A table in `FROM`, or the table a change is aimed at.
#[derive(Debug)]
pub(crate) struct TableRef {
    /// Where it begins.
    pub(crate) at: Location,
    /// Where its rows come from.
    pub(crate) source: TableSource,
    /// `AS alias`.
    pub(crate) alias: Option<String>,
}

impl TableRef {
    /// The same once more, if it names a table.
    pub(crate) fn again(&self) -> Option<Self> {
        let TableSource::Named {
            graph,
            label,
            known,
        } = &self.source
        else {
            return None;
        };
        Some(Self {
            at: self.at,
            source: TableSource::Named {
                graph: graph.clone(),
                label: label.clone(),
                known: known.clone(),
            },
            alias: self.alias.clone(),
        })
    }
}

/// Where a table's rows come from.
#[derive(Debug)]
pub(crate) enum TableSource {
    /// `label` or `graph.label`.
    Named {
        /// The graph, when named.
        graph: Option<String>,
        /// The label.
        label: Name,
        /// The only columns that are known of it, if not all are.
        known: Option<Arc<[String]>>,
    },
    /// `GRAPH_TABLE ( … )`.
    Graph(Box<GraphTable>),
    /// `[LATERAL] ( … ) [AS] alias [(column, …)]`: rows of the statement's own.
    Derived {
        /// The rows.
        rows: DerivedRows,
        /// What they may be made of.
        reach: Reach,
        /// What the first of its columns are called, when it says so.
        columns: Vec<Name>,
    },
    /// `( table JOIN table … )`.
    Joined(Box<FromItem>),
}

/// What the rows of a derived table may read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Reach {
    /// No other table of its `FROM`.
    Alone,
    /// Those before it: `LATERAL`, and any function.
    Lateral,
    /// The same. It is called in the select list, so that no name but its own reads it.
    Listed,
}

/// One `ORDER BY` key.
#[derive(Debug)]
pub(crate) struct OrderKey {
    /// The key.
    pub(crate) expr: Expr,
    /// `ASC` or `DESC`.
    pub(crate) direction: Option<SortDirection>,
    /// `NULLS FIRST` or `NULLS LAST`.
    pub(crate) nulls: Option<NullOrder>,
}

/// A statement that changes the rows of a table.
#[derive(Debug)]
pub(crate) enum Change {
    /// `INSERT INTO … VALUES …`
    Insert(Insert),
    /// `UPDATE … SET …`
    Update(Update),
    /// `DELETE FROM …`
    Delete(Delete),
    /// `MERGE INTO …`
    Merge(Merge),
}

/// `RETURNING [WITH (OLD AS name, NEW AS name)] item, …`
#[derive(Debug, Default)]
pub(crate) struct Returned {
    /// What it returns: nothing without one.
    pub(crate) items: Vec<SelectItem>,
    /// What it calls each row as it was before the change, if not `old`.
    pub(crate) old: Option<String>,
    /// What it calls each row as the change leaves it, if not `new`.
    pub(crate) new: Option<String>,
}

impl Returned {
    /// Whether there is none.
    pub(crate) const fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl Change {
    /// Whether it only adds rows, of which none depends on what there is.
    pub(crate) fn only_adds(&self) -> bool {
        let Self::Insert(insert) = self else {
            return false;
        };
        #[cfg(feature = "cypher")]
        if insert.conflict.is_some() {
            return false;
        }
        let mut items = insert.returning.items.iter();
        !items.any(SelectItem::has_call)
            && matches!(&insert.rows, InsertRows::Values(rows)
                if !rows.iter().flatten().flatten().any(Expr::has_call))
    }

    /// What it does to which tables.
    pub(crate) fn doings(&self) -> Vec<Doing> {
        let doing = |table: &TableRef, event, set: &[Assignment]| {
            let TableSource::Named { label, .. } = &table.source else {
                return None;
            };
            let columns = set.iter().flat_map(Assignment::columns);
            Some(Doing {
                event,
                table: label.folded.clone(),
                columns: columns.map(|column| column.folded.clone()).collect(),
            })
        };
        match self {
            Self::Insert(insert) => {
                let added = doing(&insert.table, TriggerEvent::Insert, &[]);
                #[cfg(feature = "cypher")]
                if let Some(conflict) = &insert.conflict
                    && let ConflictAction::Update { assignments, .. } = &conflict.action
                {
                    let updated = doing(&insert.table, TriggerEvent::Update, assignments);
                    return added.into_iter().chain(updated).collect();
                }
                added.into_iter().collect()
            }
            Self::Update(update) => {
                let updated = doing(&update.table, TriggerEvent::Update, &update.assignments);
                updated.into_iter().collect()
            }
            Self::Delete(delete) => {
                let deleted = doing(&delete.table, TriggerEvent::Delete, &[]);
                deleted.into_iter().collect()
            }
            Self::Merge(merge) => merge.arms.iter().flat_map(Self::doings).collect(),
        }
    }

    /// `RETURNING`, to be another.
    pub(crate) const fn returning_mut(&mut self) -> &mut Returned {
        match self {
            Self::Insert(insert) => &mut insert.returning,
            Self::Update(update) => &mut update.returning,
            Self::Delete(delete) => &mut delete.returning,
            Self::Merge(merge) => &mut merge.returning,
        }
    }

    /// `RETURNING`: nothing without one.
    pub(crate) const fn returning(&self) -> &Returned {
        match self {
            Self::Insert(insert) => &insert.returning,
            Self::Update(update) => &update.returning,
            Self::Delete(delete) => &delete.returning,
            Self::Merge(merge) => &merge.returning,
        }
    }
}

/// `INSERT INTO table [(columns)] VALUES (…), … [RETURNING …]`.
#[derive(Debug)]
pub(crate) struct Insert {
    /// The table.
    pub(crate) table: TableRef,
    /// The columns named, if any.
    pub(crate) columns: Vec<Name>,
    /// `OVERRIDING {SYSTEM | USER} VALUE`.
    pub(crate) overriding: Overriding,
    /// What it adds.
    pub(crate) rows: InsertRows,
    /// `ON CONFLICT`.
    #[cfg(feature = "cypher")]
    pub(crate) conflict: Option<Box<OnConflict>>,
    /// `RETURNING`: nothing without one.
    pub(crate) returning: Returned,
}

/// `MERGE INTO table USING source ON condition WHEN … [RETURNING …]`.
#[derive(Debug)]
pub(crate) struct Merge {
    /// The rows that something is done to: the columns of the source, and then those whose names
    /// begin with [`OF_MERGE`], which say what and to which row of the table.
    pub(crate) rows: Aside,
    /// How often one row of the table may be among them.
    pub(crate) meeting: Meeting,
    /// What is done, each to those of the rows that it says; one at least. None says what it
    /// returns.
    pub(crate) arms: Vec<Change>,
    /// `RETURNING`: nothing without one.
    pub(crate) returning: Returned,
}

/// What the names begin with of the columns that a `MERGE` adds to those of its source.
pub(crate) const OF_MERGE: &str = "__merge_";

/// The id of the row of the table, if there is one.
pub(crate) const MERGED_ROW: &str = "__merge_row";

/// The number of what is done to the row, from 1 on, below zero where it changes one of the table
/// that the source has a row for.
pub(crate) const MERGED_ARM: &str = "__merge_arm";

/// That there is a row of the source.
pub(crate) const MERGED_SOURCE: &str = "__merge_source";

/// How often a change comes upon a row that it is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Meeting {
    /// Once at the most.
    Once,
    /// Any number of times.
    Again,
}

/// What a `MERGE` does to a row, as `merge_action()` calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MergeAction {
    /// `INSERT`
    Insert,
    /// `UPDATE`
    Update,
    /// `DELETE`
    Delete,
}

impl MergeAction {
    /// Its name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
        }
    }
}

/// What `SET` gives to columns.
#[derive(Debug)]
pub(crate) enum Assignment {
    /// A value to each: that of a row by default when it is `None`.
    Values(Vec<(Name, Option<Expr>)>),
    /// Those of the only row of a query, NULL when there is none.
    Row(Vec<Name>, Box<Query>),
    /// `column[place]… = value`: a value to a part of what one has.
    Part {
        /// The column.
        column: Name,
        /// Which part, each place within the one before.
        places: Vec<Place>,
        /// The value.
        value: Expr,
    },
}

/// Which part of an array or a document is set.
#[derive(Debug)]
pub(crate) enum Place {
    /// `[place]`
    One(Expr),
    /// `[first:last]`
    Range(Expr, Expr),
}

impl Assignment {
    /// The columns that it sets.
    fn columns(&self) -> impl Iterator<Item = &Name> {
        let (values, names, one) = match self {
            Self::Values(values) => (values.as_slice(), [].as_slice(), None),
            Self::Row(names, _) => ([].as_slice(), names.as_slice(), None),
            Self::Part { column, .. } => ([].as_slice(), [].as_slice(), Some(column)),
        };
        let values = values.iter().map(|(name, _)| name);
        values.chain(names).chain(one)
    }
}

/// `UPDATE table SET column = value, … [FROM …] [WHERE …] [RETURNING …]`.
#[derive(Debug)]
pub(crate) struct Update {
    /// The table.
    pub(crate) table: TableRef,
    /// What is set.
    pub(crate) assignments: Vec<Assignment>,
    /// `FROM`: what its rows are joined with.
    pub(crate) from: Vec<FromItem>,
    /// `WHERE`.
    pub(crate) filter: Option<Expr>,
    /// `RETURNING`: nothing without one.
    pub(crate) returning: Returned,
}

/// `DELETE FROM table [USING …] [WHERE …] [RETURNING …]`.
#[derive(Debug)]
pub(crate) struct Delete {
    /// The table.
    pub(crate) table: TableRef,
    /// `USING`: what its rows are joined with.
    pub(crate) using: Vec<FromItem>,
    /// `WHERE`.
    pub(crate) filter: Option<Expr>,
    /// `RETURNING`: nothing without one.
    pub(crate) returning: Returned,
}

/// A value expression and where it is.
#[derive(Debug)]
pub(crate) struct Expr {
    /// What it is.
    pub(crate) kind: ExprKind,
    /// Where the operator is that is between its parts, or where it begins if there is none.
    pub(crate) at: Location,
}

impl Expr {
    /// Where it begins, without the parentheses around it.
    pub(crate) fn start(&self) -> Location {
        let mut first = self;
        loop {
            match &first.kind {
                ExprKind::Paren(left)
                | ExprKind::Binary(left, ..)
                | ExprKind::IsNull(left, _)
                | ExprKind::IsTruth(left, ..)
                | ExprKind::IsDistinct(left, ..)
                | ExprKind::InList(left, ..)
                | ExprKind::InQuery(left, ..)
                | ExprKind::Between { expr: left, .. } => first = left,
                #[cfg(feature = "cypher")]
                ExprKind::Quantified { left, .. } | ExprKind::Like { expr: left, .. } => {
                    first = left;
                }
                ExprKind::Cast(inner, _) if inner.at < first.at => first = inner,
                _ => return first.at,
            }
        }
    }

    /// Whether `test` holds for this expression or one inside it, not looking into subqueries.
    pub(crate) fn any(&self, test: &impl Fn(&Self) -> bool) -> bool {
        test(self) || self.children().into_iter().any(|child| child.any(test))
    }

    /// The first that `test` holds for, of this expression and those inside it, not looking into
    /// subqueries.
    pub(crate) fn find(&self, test: &impl Fn(&Self) -> bool) -> Option<&Self> {
        if test(self) {
            return Some(self);
        }
        let mut children = self.children().into_iter();
        children.find_map(|child| child.find(test))
    }

    /// Whether a subquery is in this expression, or a function that gives each row a value of its
    /// own: a call before what reads it gives what either comes to.
    pub(crate) fn has_call(&self) -> bool {
        self.any(&|expr| {
            if let ExprKind::Function(function) = &expr.kind {
                return Drawn::named(&function.name).is_some();
            }
            if let ExprKind::Routine(call) = &expr.kind {
                return call.ways.iter().any(Way::has_call);
            }
            if let ExprKind::Program(program) = &expr.kind {
                return program.has_call();
            }
            matches!(
                expr.kind,
                ExprKind::Exists(_)
                    | ExprKind::InQuery(..)
                    | ExprKind::Subquery(_)
                    | ExprKind::Rows(_)
            )
        })
    }

    /// It, without the parentheses around it.
    pub(crate) fn bare(&self) -> &Self {
        let mut bare = self;
        while let ExprKind::Paren(inner) = &bare.kind {
            bare = inner;
        }
        bare
    }

    /// The expressions directly inside this one, outside subqueries.
    pub(crate) fn children(&self) -> Vec<&Self> {
        match &self.kind {
            ExprKind::Column { .. }
            | ExprKind::Row(_)
            | ExprKind::Literal(_)
            | ExprKind::Parameter(_)
            | ExprKind::Given(..)
            | ExprKind::Told(..)
            | ExprKind::Exists(_)
            | ExprKind::Subquery(_)
            | ExprKind::Program(_)
            | ExprKind::Rows(_) => Vec::new(),
            ExprKind::Attempt(value) => vec![value],
            ExprKind::Raise(said) => said.iter().collect(),
            ExprKind::Paren(inner)
            | ExprKind::Not(inner)
            | ExprKind::Unary(_, inner)
            | ExprKind::IsNull(inner, _)
            | ExprKind::IsTruth(inner, ..)
            | ExprKind::Cast(inner, _)
            | ExprKind::InQuery(inner, ..) => vec![&**inner],
            ExprKind::Binary(left, _, right)
            | ExprKind::Element(left, right)
            | ExprKind::Alike(left, right)
            | ExprKind::IsDistinct(left, right, _) => {
                vec![&**left, &**right]
            }
            ExprKind::Array(entries) | ExprKind::Tuple(entries) => entries.iter().collect(),
            ExprKind::InList(inner, list, _) => std::iter::once(&**inner).chain(list).collect(),
            ExprKind::Between {
                expr, low, high, ..
            } => vec![&**expr, &**low, &**high],
            ExprKind::Function(function) => function.exprs().collect(),
            ExprKind::Routine(call) => call.function.exprs().collect(),
            ExprKind::Over(over) => {
                let Over { function, window } = &**over;
                let mut exprs: Vec<_> = function.exprs().collect();
                if let Window::Written(spec) = window {
                    exprs.extend(&spec.partition_by);
                    exprs.extend(spec.order_by.iter().map(|key| &key.expr));
                }
                exprs
            }
            ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => operand
                .as_deref()
                .into_iter()
                .chain(whens.iter().flat_map(|when| [&when.test, &when.result]))
                .chain(otherwise.as_deref())
                .collect(),
            #[cfg(feature = "cypher")]
            ExprKind::Quantified { left, array, .. } => vec![&**left, &**array],
            #[cfg(feature = "cypher")]
            ExprKind::Like {
                expr,
                pattern,
                escape,
                ..
            } => [&**expr, &**pattern]
                .into_iter()
                .chain(escape.as_deref())
                .collect(),
        }
    }

    /// The expressions directly inside this one, outside subqueries, to have others stand for them.
    pub(crate) fn children_mut(&mut self) -> Vec<&mut Self> {
        match &mut self.kind {
            ExprKind::Column { .. }
            | ExprKind::Row(_)
            | ExprKind::Literal(_)
            | ExprKind::Parameter(_)
            | ExprKind::Given(..)
            | ExprKind::Told(..)
            | ExprKind::Exists(_)
            | ExprKind::Subquery(_)
            | ExprKind::Program(_)
            | ExprKind::Rows(_) => Vec::new(),
            ExprKind::Attempt(value) => vec![value],
            ExprKind::Raise(said) => said.iter_mut().collect(),
            ExprKind::Paren(inner)
            | ExprKind::Not(inner)
            | ExprKind::Unary(_, inner)
            | ExprKind::IsNull(inner, _)
            | ExprKind::IsTruth(inner, ..)
            | ExprKind::Cast(inner, _)
            | ExprKind::InQuery(inner, ..) => vec![&mut **inner],
            ExprKind::Binary(left, _, right)
            | ExprKind::Element(left, right)
            | ExprKind::Alike(left, right)
            | ExprKind::IsDistinct(left, right, _) => {
                vec![&mut **left, &mut **right]
            }
            ExprKind::Array(entries) | ExprKind::Tuple(entries) => entries.iter_mut().collect(),
            ExprKind::InList(inner, list, _) => std::iter::once(&mut **inner).chain(list).collect(),
            ExprKind::Between {
                expr, low, high, ..
            } => vec![&mut **expr, &mut **low, &mut **high],
            ExprKind::Function(function) => function.exprs_mut().collect(),
            ExprKind::Routine(call) => call.function.exprs_mut().collect(),
            ExprKind::Over(over) => {
                let Over { function, window } = &mut **over;
                let mut exprs: Vec<_> = function.exprs_mut().collect();
                if let Window::Written(spec) = window {
                    exprs.extend(&mut spec.partition_by);
                    exprs.extend(spec.order_by.iter_mut().map(|key| &mut key.expr));
                }
                exprs
            }
            ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => operand
                .as_deref_mut()
                .into_iter()
                .chain(
                    whens
                        .iter_mut()
                        .flat_map(|when| [&mut when.test, &mut when.result]),
                )
                .chain(otherwise.as_deref_mut())
                .collect(),
            #[cfg(feature = "cypher")]
            ExprKind::Quantified { left, array, .. } => vec![&mut **left, &mut **array],
            #[cfg(feature = "cypher")]
            ExprKind::Like {
                expr,
                pattern,
                escape,
                ..
            } => [&mut **expr, &mut **pattern]
                .into_iter()
                .chain(escape.as_deref_mut())
                .collect(),
        }
    }
}

/// A name the catalog resolves: a label or a column.
///
/// The catalog is matched without regard to ASCII case, since a graph never holds two labels
/// (or two declared columns of a label) that differ only in case; a name the catalog does not
/// hold, such as a property no schema declares, is read as written.
#[derive(Debug, Clone)]
pub(crate) struct Name {
    /// The name as SQL reads it: folded to lower case unless quoted.
    pub(crate) folded: String,
    /// The name as written.
    pub(crate) written: String,
    /// Where what names it begins, when the statement does.
    pub(crate) at: Option<Location>,
}

impl Name {
    /// `"name"`
    pub(crate) fn quoted(name: &str) -> Self {
        Self {
            folded: name.to_owned(),
            written: name.to_owned(),
            at: None,
        }
    }

    /// Whether `catalog`, a name the graph holds, is this name.
    pub(crate) fn names(&self, catalog: &str) -> bool {
        self.folded.eq_ignore_ascii_case(catalog)
    }
}

/// The table that a column is said to be of: `[schema.]table`.
#[derive(Debug, Clone)]
pub(crate) struct Qualifier {
    /// The schema, when named.
    pub(crate) schema: Option<String>,
    /// The name that the query reads the table by.
    pub(crate) table: String,
    /// Where it begins, when the statement names it.
    pub(crate) at: Option<Location>,
}

impl Qualifier {
    /// That called `table`, which the statement does not name there.
    pub(crate) fn implied(table: &str) -> Self {
        Self {
            schema: None,
            table: table.to_owned(),
            at: None,
        }
    }
}

/// What a cast makes of a value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Type {
    /// A value of GQL's.
    Value(ValueType),
    /// A value of a domain.
    Domain(Box<Ruled>),
    /// An object of the system tables, which a text names and whose `oid` it is.
    Object(Registry),
    /// An array of those.
    Objects(Registry),
}

/// A kind of object that the system tables have, by the type of PostgreSQL that is of its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Registry {
    /// `regclass`: a table, an index or a sequence.
    Class,
    /// `regtype`
    Type,
    /// `regnamespace`
    Namespace,
    /// `regproc`
    Function,
    /// `regprocedure`: a function too, whose name says what it takes.
    Procedure,
}

/// What a value expression is.
#[derive(Debug)]
pub(crate) enum ExprKind {
    /// `table.*` as one value: the row itself.
    Row(Qualifier),
    /// `column` or `[schema.]table.column`.
    Column {
        /// The table, when named.
        table: Option<Qualifier>,
        /// The column.
        column: Name,
    },
    /// A literal.
    Literal(Value),
    /// `$name`
    Parameter(String),
    /// The same, of a type that the client has said.
    Given(String, ValueType),
    /// `( expr )`
    Paren(Box<Expr>),
    /// `NOT expr`
    Not(Box<Expr>),
    /// `-expr` or `+expr`
    Unary(UnaryOp, Box<Expr>),
    /// `left op right`
    Binary(Box<Expr>, Operator, Box<Expr>),
    /// `expr IS [NOT] NULL`
    IsNull(Box<Expr>, Negation),
    /// `expr IS [NOT] TRUE | FALSE | UNKNOWN`
    IsTruth(Box<Expr>, TruthValue, Negation),
    /// `left IS [NOT] DISTINCT FROM right`
    IsDistinct(Box<Expr>, Box<Expr>, Negation),
    /// `expr [NOT] IN (list)`
    InList(Box<Expr>, Vec<Expr>, Negation),
    /// `expr [NOT] BETWEEN low AND high`
    Between {
        /// The value.
        expr: Box<Expr>,
        /// The lower bound.
        low: Box<Expr>,
        /// The upper bound.
        high: Box<Expr>,
        /// Whether the bounds may be the other way round.
        symmetry: Symmetry,
        /// `NOT BETWEEN` or not.
        negation: Negation,
    },
    /// A function call.
    Function(Function),
    /// A function of the rows around each row.
    Over(Box<Over>),
    /// A call of a function of the host's.
    Routine(Box<Called>),
    /// What a function in PL/pgSQL comes to.
    Program(Box<Program>),
    /// What fails with the state, the message, the detail and the hint that these are.
    Raise(Box<[Expr; 4]>),
    /// What came of computing a value: a record of what [`Attempted`] names.
    Attempt(Box<Expr>),
    /// The first as one of the type of the second, if that is known.
    Alike(Box<Expr>, Box<Expr>),
    /// What the one of this name has as this field.
    Told(String, Attempted),
    /// `CASE [operand] WHEN … THEN … [ELSE …] END`
    Case {
        /// The operand of a simple `CASE`; `None` for a searched one.
        operand: Option<Box<Expr>>,
        /// Each `WHEN` and its `THEN`.
        whens: Vec<Branch>,
        /// `ELSE`.
        otherwise: Option<Box<Expr>>,
    },
    /// `ARRAY[…]`
    Array(Vec<Expr>),
    /// `(a, b, …)` or `ROW(…)`: values that are compared as one.
    Tuple(Vec<Expr>),
    /// `array[place]`
    Element(Box<Expr>, Box<Expr>),
    /// `CAST(expr AS type)` or `expr::type`
    Cast(Box<Expr>, Type),
    /// `EXISTS (SELECT …)`
    Exists(Box<Query>),
    /// `expr op ANY (SELECT …)`, which `expr IN (SELECT …)` is with `=`, or not.
    InQuery(Box<Expr>, CmpOp, Box<Query>, Negation),
    /// `(SELECT …)` read as one value.
    Subquery(Box<Query>),
    /// `ARRAY(SELECT …)`: the values of all its rows.
    Rows(Box<Query>),
    /// `left test ANY | ALL (array)`, which is a list predicate of GQL's `cypher` dialect.
    #[cfg(feature = "cypher")]
    Quantified {
        /// The value compared with each element.
        left: Box<Expr>,
        /// What is asked of the two.
        test: Test,
        /// How many of them must hold.
        quantity: Quantity,
        /// The elements.
        array: Box<Expr>,
    },
    /// `expr [NOT] LIKE | ILIKE pattern [ESCAPE escape]`, which GQL defines in its `cypher`
    /// dialect.
    #[cfg(feature = "cypher")]
    Like {
        /// The text matched.
        expr: Box<Expr>,
        /// The pattern.
        pattern: Box<Expr>,
        /// `ESCAPE`.
        escape: Option<Box<Expr>>,
        /// `LIKE` or `ILIKE`.
        case: LetterCase,
        /// `NOT LIKE` or not.
        negation: Negation,
    },
}

/// What is asked of a value and each element of an array.
#[cfg(feature = "cypher")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Test {
    /// `= <> < <= > >=`
    Compare(CmpOp),
    /// `[NOT] LIKE | ILIKE`
    Like(LetterCase, Negation),
}

/// Whether the bounds of a `BETWEEN` may be the other way round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Symmetry {
    /// `BETWEEN`
    Ordered,
    /// `BETWEEN SYMMETRIC`
    Symmetric,
}

/// How many elements of an array a comparison must hold for.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Quantity {
    /// `ANY` or `SOME`
    Any,
    /// `ALL`
    All,
}

/// `WHEN test THEN result`, of a `CASE`.
#[derive(Debug)]
pub(crate) struct Branch {
    /// Where `WHEN` is.
    pub(crate) at: Location,
    /// What decides whether it is this one.
    pub(crate) test: Expr,
    /// What it comes to.
    pub(crate) result: Expr,
}

/// Whether a match tells upper from lower case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LetterCase {
    /// `LIKE`, `~`
    Sensitive,
    /// `ILIKE`, `~*`
    Insensitive,
}

/// A binary operator.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Operator {
    /// `+ - * /`
    Arithmetic(BinaryOp),
    /// `%`
    Modulo,
    /// `= <> < <= > >=`
    Compare(CmpOp),
    /// `AND`
    And,
    /// `OR`
    Or,
    /// `||`
    Concat,
    /// `->`, `@>` and the other operators of JSON documents
    Json(JsonFunction),
    /// `~` and `~*`, which find a regular expression in a text
    Matches(LetterCase),
}

/// Whether a predicate is negated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Negation {
    /// `IS …`, `IN`, `BETWEEN`
    Plain,
    /// `IS NOT …`, `NOT IN`, `NOT BETWEEN`
    Negated,
}

/// `name([DISTINCT] args [ORDER BY …]) [FILTER (WHERE …)]`.
#[derive(Debug)]
pub(crate) struct Function {
    /// How it is written.
    pub(crate) spelling: Spelling,
    /// Where it stands.
    pub(crate) at: Location,
    /// The function's name.
    pub(crate) name: String,
    /// `DISTINCT` or not.
    pub(crate) duplicates: Duplicates,
    /// The arguments.
    pub(crate) args: Vec<Argument>,
    /// `ORDER BY`, by which an aggregate reads its values.
    pub(crate) order_by: Vec<OrderKey>,
    /// Where that is said.
    pub(crate) ordering: Ordering,
    /// `FILTER (WHERE …)`.
    pub(crate) filter: Option<Box<Expr>>,
}

/// Where an aggregate has its `ORDER BY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ordering {
    /// After its arguments: the order in which it reads their values.
    Arguments,
    /// `WITHIN GROUP (ORDER BY …)`: the values are what is ordered by, and the arguments are of
    /// the group.
    Group,
}

/// How a function is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spelling {
    /// By its name.
    Call,
    /// By an operator.
    Operator,
    /// `array[first:last]`
    Slice,
}

impl Function {
    /// The function called `name` of `args` and no more.
    pub(crate) fn plain(at: Location, spelling: Spelling, name: &str, args: Vec<Expr>) -> Self {
        Self {
            spelling,
            at,
            name: name.to_owned(),
            duplicates: Duplicates::All,
            args: args.into_iter().map(Argument::Value).collect(),
            order_by: Vec::new(),
            ordering: Ordering::Arguments,
            filter: None,
        }
    }

    /// The expressions that it is given.
    pub(crate) fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let args = self.args.iter().filter_map(|arg| match arg {
            Argument::Star => None,
            Argument::Value(value) => Some(value),
        });
        args.chain(self.order_by.iter().map(|key| &key.expr))
            .chain(self.filter.as_deref())
    }

    /// The same, to have others stand for them.
    pub(crate) fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        let args = self.args.iter_mut().filter_map(|arg| match arg {
            Argument::Star => None,
            Argument::Value(value) => Some(value),
        });
        args.chain(self.order_by.iter_mut().map(|key| &mut key.expr))
            .chain(self.filter.as_deref_mut())
    }
}

/// `function(…)`, where the host has functions of that name.
#[derive(Debug)]
pub(crate) struct Called {
    /// The call.
    pub(crate) function: Function,
    /// What it may be a call of, by how many values it gives and what it calls them.
    pub(crate) ways: Vec<Way>,
    /// What kind it is a call of.
    pub(crate) kind: RoutineKind,
    /// Whether what is called so is of the other kind, if anything is.
    pub(crate) other: Option<RoutineKind>,
}

impl Called {
    /// Whether it may do something to a table.
    pub(crate) fn writes(&self) -> bool {
        self.ways.iter().any(Way::writes)
    }

    /// Whether it gives nothing, whichever it is.
    pub(crate) fn gives_nothing(&self) -> bool {
        let mut ways = self.ways.iter();
        !self.ways.is_empty() && ways.all(|way| *way.routine.returns().row() == Row::Void)
    }

    /// Whether what it gives is a value, or several, and no row of columns.
    pub(crate) fn gives_values(&self) -> bool {
        let mut ways = self.ways.iter();
        ways.all(|way| way.routine.returns().value_type().is_some())
    }
}

/// A function of the host's, as it is called.
#[derive(Debug)]
pub(crate) struct Way {
    /// The function.
    pub(crate) routine: Routine,
    /// What each of its values is given by.
    pub(crate) given: Vec<Giving>,
    /// Its query, which gives no more rows than the function does.
    pub(crate) query: Box<Query>,
    /// The argument at the place of each value that it gives, where those have one.
    pub(crate) outs: Vec<Option<usize>>,
}

/// What gives a value that a function takes.
#[derive(Debug)]
pub(crate) enum Giving {
    /// The argument at this place.
    Argument(usize),
    /// What it is by default.
    Default(Expr),
}

impl Way {
    /// The value that its query computes, if that reads no table and it gives no more.
    pub(crate) fn value(&self) -> Option<&Expr> {
        match self.routine.returns().rows() {
            Rows::First => self.query.value(),
            Rows::All => None,
        }
    }

    /// What it does, if it says so in steps.
    pub(crate) fn program(&self) -> Option<&Program> {
        Self::does(&self.query)
    }

    /// What a function does whose text comes to this `query`, if it says so in steps.
    pub(crate) fn does(query: &Query) -> Option<&Program> {
        if let [item] = query.from.as_slice()
            && let TableSource::Derived {
                rows: DerivedRows::Given(program),
                ..
            } = &item.first.source
        {
            return Some(program);
        }
        let mut value = query.value()?;
        while let ExprKind::Cast(inner, _) = &value.kind {
            value = inner;
        }
        let ExprKind::Program(program) = &value.kind else {
            return None;
        };
        Some(program)
    }

    /// Whether it does something to a table.
    pub(crate) fn writes(&self) -> bool {
        self.program().is_some_and(Program::changes)
    }

    /// Whether what it gives is asked for before the row that reads it is.
    fn has_call(&self) -> bool {
        self.value().is_none_or(Expr::has_call)
            || self.given.iter().any(|given| match given {
                Giving::Argument(_) => false,
                Giving::Default(value) => value.has_call(),
            })
    }
}

/// What a function in PL/pgSQL does: steps that are all taken, and the value that it comes to.
#[derive(Debug)]
pub(crate) struct Program {
    /// The name of the function.
    pub(crate) name: String,
    /// The type of what it comes to.
    pub(crate) returns: ValueType,
    /// What is computed before, each of what came before it.
    pub(crate) steps: Vec<Step>,
    /// What it comes to.
    pub(crate) value: Expr,
    /// The tables that it reads.
    pub(crate) reads: BTreeSet<String>,
    /// The columns of `NEW` that it gives a value, if it is what a trigger calls: what it comes to
    /// is whether that goes on with the row.
    pub(crate) gives: Option<Vec<String>>,
    /// The columns of the rows that it gives, if it gives rows: what it comes to is TRUE then, or
    /// an error.
    pub(crate) rows: Option<Vec<(String, ValueType)>>,
    /// The name of the list that all of these come to, if they come to one.
    pub(crate) list: Option<String>,
}

/// Rows that a function gives.
#[derive(Debug)]
pub(crate) enum Yield {
    /// Those of a query.
    Query(Box<Query>),
    /// One of these values.
    Values(Vec<Expr>),
    /// One that is the record of this name.
    Record(String),
    /// Those of the list of this name.
    Rows(String),
}

/// The name of the number that tells the row from others that a trigger calls a function for: no
/// text can say it.
pub(crate) const ROW_NUMBER: &str = "\u{1}row";

/// The name of whether a function is called at all that does something to a table: what calls it is
/// as often a part of what is not done.
pub(crate) const CALLED: &str = "\u{1}called";

/// What gives names to values. From there on a name is what the last gives that gives it.
#[derive(Debug)]
pub(crate) enum Step {
    /// `name` is `value`.
    Bind {
        /// The row of which it is a column, if it is one.
        record: Option<Record>,
        /// The name.
        name: String,
        /// The type of the value, unless it is for that to say.
        value_type: Option<ValueType>,
        /// The value.
        value: Expr,
    },
    /// A value is computed, or the error that comes of it.
    Attempt {
        /// The name of what came: a record of what [`Attempted`] names.
        came: String,
        /// The name of the value, which is NULL where it is none.
        name: String,
        /// The type of the value, unless it is for that to say.
        value_type: Option<ValueType>,
        /// The value.
        value: Expr,
    },
    /// What the only row of a query has, which gives no more, or NULL where it has none.
    Fetch {
        /// The names of its values, in order.
        names: Vec<String>,
        /// The query.
        query: Box<Query>,
    },
    /// Something is done to a table.
    Change {
        /// The name of what is true where it is done, if it is not done everywhere.
        path: Option<String>,
        /// The change.
        change: Box<Change>,
        /// The names of what the first row has that it returns, in order, which are NULL where it
        /// returns none. Where it returns anything, [`ROW_NUMBER`] comes before.
        names: Vec<String>,
        /// The name of how many rows it returns, if that is asked for.
        count: Option<String>,
    },
    /// Steps that are taken again and again, for as long as the value of a name is true before.
    Loop {
        /// The name, which is one of `carried`.
        again: String,
        /// The names whose values the steps give, and that they or what comes after find as they
        /// were left.
        carried: Vec<Carried>,
        /// The records that [`Self::Take`] has be a row in there, and that go on from turn to turn
        /// as well.
        records: Vec<String>,
        /// The steps.
        steps: Vec<Self>,
    },
    /// All rows of a query, one of which [`Self::Take`] has each time.
    Collect {
        /// The name of the list of them.
        rows: String,
        /// The query.
        query: Box<Query>,
    },
    /// One of the rows that [`Self::Collect`] has found.
    Take {
        /// What has its values.
        by: Taken,
        /// The name of whether it is taken, if that is not always so.
        path: Option<String>,
        /// The name of the list of the rows.
        rows: String,
        /// Its place among them, from 1.
        place: Expr,
    },
    /// The function gives rows, after those that it gave before.
    Give {
        /// What gives them, and where that stands.
        by: (Giver, Location),
        /// The name of the list that they come to the end of, in a loop: the function gives those
        /// once that is done.
        into: Option<String>,
        /// The name of what is true where it gives them, if it does not give them everywhere.
        path: Option<String>,
        /// The rows.
        rows: Yield,
    },
    /// A function is called that does something to a table.
    Call {
        /// The name of what is true where it is called, if it is not called everywhere.
        path: Option<String>,
        /// The call.
        call: Box<Called>,
        /// What has what it gives.
        gives: Gains,
    },
    /// Nothing goes by these names from here on that a step before gave them.
    Forget(Vec<String>),
}

/// What has what a function gives that [`Step::Call`] calls.
#[derive(Clone, Debug)]
pub(crate) enum Gains {
    /// This name has the value, which is NULL where it is not called.
    Value(String),
    /// This name has the list of the rows.
    Rows(String),
}

impl Gains {
    /// The name.
    pub(crate) fn name(&self) -> &String {
        match self {
            Self::Value(name) | Self::Rows(name) => name,
        }
    }
}

/// A row whose columns steps give a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    /// One that a trigger is called for.
    Of(Version),
    /// The variable of this name.
    Own(String),
}

impl Record {
    /// What the function calls it.
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Of(version) => version.name(),
            Self::Own(name) => name,
        }
    }
}

/// What goes on from one turn of a [`Step::Loop`] to the next.
#[derive(Clone, Debug)]
pub(crate) struct Carried {
    /// The row of which it is a column, if it is one.
    pub(crate) record: Option<Record>,
    /// The name.
    pub(crate) name: String,
    /// The type of the value, unless it is for that to say.
    pub(crate) value_type: Option<ValueType>,
}

/// What has the values of a row that is taken.
#[derive(Debug)]
pub(crate) enum Taken {
    /// The record of this name, whose columns they are.
    Record(String),
    /// These names, each one of them, in order.
    Each(Vec<String>),
}

impl Step {
    /// Whether it does something to a table.
    pub(crate) fn changes(&self) -> bool {
        match self {
            Self::Attempt { .. }
            | Self::Bind { .. }
            | Self::Fetch { .. }
            | Self::Collect { .. }
            | Self::Take { .. }
            | Self::Give { .. }
            | Self::Forget(_) => false,
            Self::Call { .. } | Self::Change { .. } => true,
            Self::Loop { steps, .. } => steps.iter().any(Self::changes),
        }
    }

    /// Whether something is asked for before the row is there that reads what it gives.
    pub(crate) fn has_call(&self) -> bool {
        match self {
            Self::Attempt { value, .. }
            | Self::Bind { value, .. }
            | Self::Take { place: value, .. } => value.has_call(),
            Self::Fetch { query, .. } => query.values().is_none_or(|values| {
                let mut all = values.into_iter().chain(&query.filter);
                all.any(Expr::has_call)
            }),
            Self::Call { .. } | Self::Change { .. } | Self::Collect { .. } => true,
            Self::Loop { steps, .. } => steps.iter().any(Self::has_call),
            Self::Give { rows, .. } => match rows {
                Yield::Query(_) => true,
                Yield::Values(values) => values.iter().any(Expr::has_call),
                Yield::Record(_) | Yield::Rows(_) => false,
            },
            Self::Forget(_) => false,
        }
    }
}

impl Program {
    /// Whether it does something to a table.
    pub(crate) fn changes(&self) -> bool {
        self.steps.iter().any(Step::changes)
    }

    /// Whether something is asked for before the row is there that reads what it comes to.
    pub(crate) fn has_call(&self) -> bool {
        self.value.has_call() || self.steps.iter().any(Step::has_call)
    }
}

/// `function(…) OVER window`: what the function makes of the rows around each row.
#[derive(Debug)]
pub(crate) struct Over {
    /// The function.
    pub(crate) function: Function,
    /// The rows.
    pub(crate) window: Window,
}

/// What stands after `OVER`.
#[derive(Debug)]
pub(crate) enum Window {
    /// A window that the `WINDOW` clause names, and where it is named.
    Named(String, Location),
    /// `( … )`
    Written(Box<WindowSpec>),
}

/// `( [name] [PARTITION BY …] [ORDER BY …] [frame] )`
#[derive(Debug)]
pub(crate) struct WindowSpec {
    /// Where it begins.
    pub(crate) at: Location,
    /// The window of which it is one like, but for what follows, and where that is named.
    pub(crate) like: Option<(String, Location)>,
    /// `PARTITION BY`.
    pub(crate) partition_by: Vec<Expr>,
    /// `ORDER BY`.
    pub(crate) order_by: Vec<OrderKey>,
    /// The rows of a part that go into the value of one, when it says so.
    pub(crate) frame: Option<WindowFrame<Expr>>,
}

/// Whether an aggregate reads every value or each distinct value once.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Duplicates {
    /// Every value (`ALL`, the default).
    All,
    /// Each distinct value once (`DISTINCT`).
    Distinct,
}

/// One argument of a call.
#[derive(Debug)]
pub(crate) enum Argument {
    /// `*`, as in `count(*)`.
    Star,
    /// A value.
    Value(Expr),
}

/// The rows of a table that a statement makes for itself.
#[derive(Debug)]
pub(crate) enum DerivedRows {
    /// Those of a query, which may stand in several places by the name `WITH` gives it.
    Query(Arc<Query>),
    /// `VALUES (…), …`
    Values(Vec<Vec<Expr>>),
    /// Those of a query and of each that `UNION`, `INTERSECT` or `EXCEPT` puts to what is before.
    Combined(Box<Query>, Vec<(SetOp, Query)>),
    /// Those of a query that `WITH RECURSIVE` names and that reads itself.
    Recursive(Box<Recursive>),
    /// The newest rows of the [`Recursive`] query around it.
    Newest(Itself),
    /// The rows of what `WITH` names to be done once, by its place in [`Whole::asides`].
    Returned(usize),
    /// The rows of the [`Merge`] around it, to which this is done.
    Merged(MergeAction),
    /// What functions give, side by side: `unnest(…) [WITH ORDINALITY]`.
    Functions(Vec<Function>, Ordinality),
    /// What a function of the host's gives.
    Routine(Box<Called>),
    /// What a function in PL/pgSQL gives.
    Given(Box<Program>),
    /// Those of the list of this name, which have these columns.
    Listed(String, Vec<(String, ValueType)>),
    /// The objects of a document, whose fields are these columns:
    /// `jsonb_to_recordset(…) AS alias (column type, …)`.
    Records(Function, Vec<(Name, ValueType)>),
}

/// `WITH RECURSIVE name (columns) AS (first UNION [ALL] step)`
#[derive(Debug)]
pub(crate) struct Recursive {
    /// Which it is.
    pub(crate) number: usize,
    /// What the first of its columns are called, when it says so.
    pub(crate) columns: Vec<Name>,
    /// The rows that are there to begin with.
    pub(crate) first: Query,
    /// Those that come of the newest ones, which it reads by [`DerivedRows::Newest`].
    pub(crate) step: Query,
    /// `UNION` or `UNION ALL`.
    pub(crate) kept: FixpointRows,
}

/// Where a recursive query reads itself.
#[derive(Debug, Clone)]
pub(crate) struct Itself {
    /// The [`Recursive::number`] of the query, no other of the text having the same.
    pub(crate) number: usize,
    /// What it is called.
    pub(crate) name: String,
    /// Where it does.
    pub(crate) at: Location,
}

impl Itself {
    /// That it may not do so there, for the reason `why`.
    pub(crate) fn refused(&self, why: Misrecursion) -> SqlError {
        self.refused_at(self.at, why)
    }

    /// The same, for the reason `why` that is found `at` another place.
    pub(crate) fn refused_at(&self, at: Location, why: Misrecursion) -> SqlError {
        SqlError::Recursion {
            name: self.name.clone(),
            at,
            why,
        }
    }
}

/// Whether the rows of a function are numbered.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Ordinality {
    /// They are not.
    Plain,
    /// `WITH ORDINALITY`: by one more column.
    Numbered,
}

/// `ON CONFLICT [(key, …) [WHERE condition] | ON CONSTRAINT name] DO …`
#[cfg(feature = "cypher")]
#[derive(Debug)]
pub(crate) struct OnConflict {
    /// Where it stands.
    pub(crate) at: Location,
    /// The unique constraint to go by.
    pub(crate) key: Option<ConflictKey>,
    /// What becomes of a row that conflicts.
    pub(crate) action: ConflictAction,
}

/// Which unique constraint an `ON CONFLICT` goes by.
#[cfg(feature = "cypher")]
#[derive(Debug)]
pub(crate) enum ConflictKey {
    /// That of these, among the rows of which this is true.
    Keys(Vec<IndexKeyDef>, Option<FormulaDef>),
    /// The one of this name.
    Constraint(Name),
}

/// What becomes of a row that conflicts.
#[cfg(feature = "cypher")]
#[derive(Debug)]
pub(crate) enum ConflictAction {
    /// `DO NOTHING`
    Nothing,
    /// `DO UPDATE SET column = value, … [WHERE …]`
    Update {
        /// Each column and the value it is set to.
        assignments: Vec<Assignment>,
        /// `WHERE`.
        filter: Option<Expr>,
    },
}

/// The rows that an `INSERT` adds.
#[derive(Debug)]
pub(crate) enum InsertRows {
    /// `VALUES (…), …`, where a value may be left to its default.
    Values(Vec<Vec<Option<Expr>>>),
    /// Those of a query.
    Query(Box<Query>),
    /// These values, of each row that a query without a select list has.
    Each(Box<Query>, Vec<Option<Expr>>),
}

/// `GRANT …` or `REVOKE …`.
#[derive(Debug)]
pub(crate) struct Grant {
    /// Which of the two.
    pub(crate) action: crate::granting::Action,
    /// The privileges.
    pub(crate) privileges: Vec<PrivilegeDef>,
    /// What they are on.
    pub(crate) on: GrantOn,
    /// Whom they are for.
    pub(crate) whom: Vec<crate::granting::Grantee>,
}

/// One privilege that a `GRANT` names, with the columns that it names: none for all of them.
#[derive(Debug)]
pub(crate) enum PrivilegeDef {
    /// `ALL [PRIVILEGES]`: each of the others.
    All(Vec<Name>),
    /// `SELECT`
    Select(Vec<Name>),
    /// `INSERT`
    Insert(Vec<Name>),
    /// `UPDATE`
    Update(Vec<Name>),
    /// `DELETE`, which is of a whole row.
    Delete,
}

/// What a `GRANT` is on.
#[derive(Debug)]
pub(crate) enum GrantOn {
    /// `[TABLE] name, … [WHERE condition]`
    Tables(Vec<TableRef>, Option<Expr>),
    /// `ALL TABLES IN SCHEMA public`
    All,
}

/// What holds of two values that are not NULL where `op` does not.
pub(crate) const fn contrary(op: CmpOp) -> CmpOp {
    match op {
        CmpOp::Eq => CmpOp::Ne,
        CmpOp::Ne => CmpOp::Eq,
        CmpOp::Lt => CmpOp::Ge,
        CmpOp::Le => CmpOp::Gt,
        CmpOp::Gt => CmpOp::Le,
        CmpOp::Ge => CmpOp::Lt,
    }
}
