//! SQL front end for the leaph planner.
//!
//! SQL and GQL are equal entry points to the same data: a vertex label reads as a table whose
//! columns are the label's properties, and an edge label the schema knows reads as a table of
//! its edges, whatever columns are asked for when it declares none. This crate parses SQL
//! (PostgreSQL's syntax, cut down to what it lowers), lowers it to the GQL AST of [`leaph_gql`], and hands that to
//! [`leaph_gql_planner`], so both languages share one planner and every host executes one kind
//! of plan.
//!
//! Every table has the column `_id`, and an edge table `_src` and `_dst` as well: the
//! `ELEMENT_ID`s of the element and of an edge's endpoints, kept by the database, so they are
//! read and never written, and no table declares a column of these names. A table may declare a
//! column called `id`, which is then a property like any other, in GQL too, where
//! `ELEMENT_ID(v)` reads what `_id` does. In a declared vertex table that does not, and in an
//! edge table, `id` is another name of `_id`. So is `ctid`, PostgreSQL's place of a row, unless a
//! table declares a column of that name. A vertex label with no declared columns reads `id`
//! as a property. The columns `src` and `dst` of an edge table read what a new edge names its
//! endpoints by: the primary key of the one label the endpoint may have, whatever it is called,
//! and the element id where there is none or there are several labels.
//!
//! The host describes its labels through [`PropertySchema`], the same trait the GQL type checker
//! reads.
//!
//! Names of labels and columns match the catalog without regard to ASCII case, quoted or not, so
//! `FROM person` reads the label `Person`: a graph never holds two labels, or two declared
//! columns of one label, that differ only in case (the host refuses them), and a name that
//! matches more than one is [`SqlError::AmbiguousName`]. A name the catalog does not hold, such
//! as a property no schema declares, is read as written. GQL itself keeps names as written.
//!
//! ```
//! use leaph_gql::type_check::NoSchema;
//!
//! let plan = leaph_sql::plan("SELECT p.name FROM person AS p WHERE p.age > 30", &NoSchema, None)?;
//! assert!(!plan.ops().is_empty());
//! # Ok::<(), leaph_sql::SqlError>(())
//! ```
//!
//! A SQL/PGQ graph table reads one row per match of a GQL pattern:
//!
//! ```
//! use leaph_gql::type_check::NoSchema;
//!
//! let plan = leaph_sql::plan(
//!     "SELECT t.who, count(*) AS friends \
//!      FROM GRAPH_TABLE (social MATCH (a:person)-[:knows]->(b:person) \
//!                        COLUMNS (a.name AS who, b.name AS friend)) AS t \
//!      GROUP BY t.who",
//!     &NoSchema,
//!     None,
//! )?;
//! assert!(!plan.ops().is_empty());
//! # Ok::<(), leaph_sql::SqlError>(())
//! ```
//!
//! What is lowered so far: `SELECT` over labels (`graph.label` names the graph) joined by
//! commas, `CROSS JOIN` and `[NATURAL] [INNER | LEFT | RIGHT | FULL] JOIN`, with `ON` or `USING` and
//! in parentheses or not, or over one
//! `GRAPH_TABLE ( [graph [,]] MATCH … [SEARCH …] COLUMNS ( … ) )`, whose Gleaph `SEARCH` ranks
//! the matches by a vector index, or a vector and a text index fused, as it does in GQL; with
//! `WHERE`, `DISTINCT [ON]`, `GROUP BY` over any expressions, with `ROLLUP`, `CUBE`,
//! `GROUPING SETS` and `GROUPING(…)`, `HAVING`, `ORDER BY`, `LIMIT` and `OFFSET`, the aggregates `count`, `sum`, `avg`, `min`, `max`, `bool_and`, `bool_or`,
//! `stddev`, `variance` and their like, `bit_and`, `bit_or`, `bit_xor`, `array_agg`, `string_agg`,
//! those of JSON and, `WITHIN GROUP (ORDER BY …)`, `percentile_cont`, `percentile_disc` and `mode`; any of the others and the window functions `OVER` a
//! window, which `WINDOW` may name, with frames of `ROWS`, `RANGE` and `GROUPS`; `CASE`, `CAST`, `LIKE` and comparisons with `ANY`
//! or `ALL` of an array (both with the `cypher` feature), `IS [NOT] DISTINCT FROM`, comparisons of
//! tuples such as `(a, b) > (1, 2)`, `BETWEEN [SYMMETRIC]`, `SIMILAR TO`, `OVERLAPS`, the slices
//! `a[1:2]` of arrays and their `&&`, `@>` and `<@`, the paths of `doc @? '$.a'`, `doc @@ '$.a > 1'`
//! and `jsonb_path_query(…)`, the operators of the bits of integers, `^`,
//! `date - date` and `date + 7`, strings between `$$`, and `EXISTS`, `IN`, `ANY`, `ALL`, `ARRAY` and scalar
//! subqueries, which `HAVING`, `ORDER BY` and the select list may ask of each group too. `FETCH
//! FIRST n ROWS ONLY` is `LIMIT n`, `TABLE t` is `SELECT * FROM t`, and `FOR UPDATE` and its like
//! are read and lock nothing: a host must make transactions serializable. In `FROM` there may be `[LATERAL]` queries, `(VALUES …)` and functions such as
//! `unnest(…) [WITH ORDINALITY]`, `generate_series(…)` of integers or of times and `jsonb_to_recordset(…) AS t (column type, …)`; a function that
//! makes a document takes a whole row, `to_jsonb(t)`. A row is also the text that `SELECT t` and
//! `row(a, b)` show, is compared by its values, `t = u`, `t IS NULL` and `ORDER BY t`, and
//! `(t).a` is one of them. `WITH` may name queries, one of
//! `WITH RECURSIVE` may read
//! itself once in the second of two that `UNION [ALL]` puts together, and before a whole statement
//! an `INSERT`, `UPDATE`, `DELETE` or `MERGE`, which is made once and whose `RETURNING` is read by the
//! name; `UNION`, `INTERSECT` and
//! `EXCEPT` put queries together. `INSERT` of `VALUES` or of a query, `UPDATE`
//! and `DELETE` are on one
//! vertex label, where `DELETE` takes the label off and deletes only a vertex left with none, or
//! on one edge label, where `INSERT` names each edge's endpoints in `src` and `dst` by the key
//! of their label ([`PropertySchema::node_key`]) or else by their `id`, and fails unless every
//! row's endpoints exist; `OVERRIDING` says what becomes of the value given to a column that the
//! host numbers itself. Each of the three may end in `RETURNING`, which reads the rows as
//! `INSERT` and `UPDATE` leave them and as they were before `DELETE`, while a subquery in it reads
//! the tables as they were before the statement.
//! `UPDATE … FROM` and `DELETE … USING` join the label with other tables: a row is changed once,
//! by the first of those beside it. `SET` gives a column a value or its `DEFAULT`, or several
//! columns a row, `(a, b) = (SELECT …)`; its values, those of `VALUES` and the `WHERE` of a change
//! may ask subqueries.
//! `MERGE` joins its source with the table once, says of each row which `WHEN` it is of, and is
//! then one of the three for each; it fails where a row of the table is met twice.
//! `CREATE TABLE`, `CREATE EDGE TABLE`, `ALTER TABLE … ADD | DROP COLUMN`, `DROP TABLE`, the
//! like for indexes, sequences, views and the types of `CREATE TYPE … AS ENUM` and `CREATE DOMAIN`, and `COMMENT ON`
//! those lower to a [`schema::SchemaChange`] for the host to apply (see [`lower`]), and `GRANT`
//! and `REVOKE` of `SELECT`, `INSERT`, `UPDATE` and `DELETE` on tables, or on those of their rows that a
//! `WHERE` tells, to a [`granting::Granting`].
//! Everything else is refused with
//! [`SqlError::Unsupported`] rather than planned with a meaning SQL does not give it.
//!
//! A value of an enumerated type ([`Views::enumeration`]) is the text of its label. What goes by
//! which is less reads the place of that among the labels, and no more is known of the type in
//! what a statement lowers to.
//!
//! A call of a function that `CREATE FUNCTION … LANGUAGE sql` has declared ([`Views::routines`]) is
//! the expression that its query comes to, with what the call gives in the place of what the
//! function takes: nothing is called when the statement runs.
//! One in PL/pgSQL is the same: each of its steps is a value that what comes after reads, and what
//! is done only where a condition holds is a `CASE`. What a trigger does to a row before it is
//! written is one such expression too, a [`schema::Reaction`], for the host to compute of each row.
//!
//! A function may be several statements of SQL, each done after the one before it, and what is
//! `OUT` in what it takes is what it gives. `CALL` is the query that calls a function of what the
//! procedure takes, with a column for each value that it gives or with none, and a `DO` that has
//! variables calls one that nobody declares ([`Verb::Call`], [`Verb::Do`]). What needs a
//! transaction of its own or declares something is done by no procedure yet.
//!
//! One that changes tables is no expression. A query whose items call such, or whose only table is
//! of one, is [`Lowered::Calls`]: a query of what each row gives them, the [`schema::Stage`]s that
//! the host goes through for those rows, and a query of what came of it. Each row goes through all
//! of them before the next one does, which a host need not keep to where no stage reads what
//! another changes ([`Calls::looks_at`]). A call of such a one anywhere else in a statement is
//! refused, as what it does would depend on how the statement is planned.
//!
//! Joined tables bind one after another, in the order that seems to read the fewest rows and not
//! always the one written, by one `MATCH` each (`OPTIONAL MATCH` for a `LEFT JOIN`, an
//! `OPTIONAL CALL` where it adds several tables, and a `CALL` for a `FULL JOIN`), and each
//! condition of `ON` and `WHERE` is checked by the first `MATCH` that has bound every table it
//! reads, since the planner plans each `MATCH` on its own.
//!
//! The tables in which PostgreSQL tells of its own, `pg_catalog` and `information_schema`, are in
//! [`catalog`]: whether a statement reads those, the graph's or both is what its [`Source`] tells.
//!
//! What a client that holds a connection says of its session, such as `BEGIN` and `SET`, means
//! nothing to a planner: [`Session`] reads it, and [`split`] takes a text of several statements
//! apart. What a statement asks of the session, such as `current_database()`, the host gives as
//! the parameter of a [`Setting`]. `COPY` between a table and what a client sends or is sent is a
//! [`CopyStatement`], which gives the statements that find and add the rows.

mod aims;
mod calls;
pub mod catalog;
mod copying;
mod domain;
mod error;
pub mod granting;
mod label;
mod literal;
mod locks;
mod lower;
mod numbering;
mod routine;
pub mod schema;
mod session;
mod sets;
mod syntax;
mod views;

pub use aims::{Aims, Doing, Fed, OnCommit};
pub use calls::{Calls, Given};
pub use copying::{
    CopyColumns, CopyHeader, CopyLayout, CopyMarks, CopyQuotes, CopyStatement, CopyWay,
};
pub use domain::Domain;
pub use error::{
    Amiss, Among, Clause, Construct, Flank, Location, Miscall, Misrecursion, Misroutine, Misrow,
    Missteps, Mistrigger, Miswindow, Position, Sought, SqlError, Unreadable,
};
pub use locks::{Hold, Lock, LockAct, Term, Turn};
pub use lower::type_name::type_name;
pub use numbering::Recall;
pub use routine::{
    Argument, Language, OnNull, Param, Passing, Returns, Routine, RoutineKind, Row, Rows,
};
pub use session::{
    Access, Block, Discarded, Handler, Heeded, Held, Level, Motion, Next, Outcome, Owned, Passed,
    PlanFormat, Session, Setting, Step, Tending, count, split,
};
pub use views::{Knowledge, Mentions, Naming, Place, Placed, View, Views};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use leaph_gql::ast::{GqlProgram, Statement, StatementBlock, TransactionActivity, ValueType};
use leaph_gql::token::Span;
use leaph_gql::type_check::types::is_integer_vt;
use leaph_gql::type_check::{
    PropertySchema, Type, guess_parameter_types_with_schema,
    infer_statement_block_output_types_with_parameters,
};
use leaph_gql_planner::PhysicalPlan;
use leaph_gql_planner::stats::GraphStats;

/// What one SQL statement does.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Lowered {
    /// Reads or writes data.
    Gql {
        /// The GQL statement that does the same.
        statement: Statement,
        /// What SQL calls each column that the statement returns, in their order. SQL may call
        /// several the same, which GQL never does: the statement then names them apart.
        columns: Vec<String>,
        /// Whose tables it reads.
        source: Source,
    },
    /// Calls functions that do something to tables.
    Calls(Box<Calls>),
    /// Changes the schema.
    Schema(schema::SchemaChange),
    /// Says who may do what.
    Granting(granting::Granting),
}

/// Whose tables a statement reads.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum Source {
    /// Those of the graph, or none.
    Own,
    /// Those of [`catalog`], or the functions that know of them: the host runs the statement over
    /// rows that it makes for it, and by [`catalog::SystemSchema`].
    System,
    /// Those of the graph and these of [`catalog`], whose rows the host gives as the
    /// [parameter](catalog::SystemTable::parameter) of each. Such a statement may call the
    /// functions that know of them, [`CatalogFunction`](leaph_gql::postgres::CatalogFunction), and
    /// read none of the tables: what they say is for the host to have as well.
    Both(Vec<&'static catalog::SystemTable>),
}

/// One SQL statement that parsed, whose names may mean anything yet.
///
/// A host that reads its catalog only once it knows what a statement is, or that lowers one
/// again by a newer catalog, keeps this rather than the text.
#[derive(Debug)]
pub struct Parsed {
    whole: syntax::ast::Whole,
    rows: lower::returning::Rows,
    /// Its parameters by their names, without their `$`, with the types that a client has said.
    parameters: BTreeMap<String, Option<ValueType>>,
    /// Whose tables it is known to ask, whatever the names in it mean.
    source: Option<Source>,
    /// What it sets of the connection.
    sets: Vec<Set>,
    /// The locks that it takes or gives back.
    locks: Vec<Lock>,
    /// What it asks of the numbers that sequences gave to the connection.
    recalls: Vec<Recall>,
    /// What the functions that it calls do.
    called: Effect,
    /// What it says of tables and columns.
    mentions: Mentions,
    /// What it changes.
    aims: Aims,
}

/// What `set_config` in a statement sets of the connection that it is sent on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Set {
    /// The setting, as it is written.
    pub name: String,
    /// What it is set to.
    pub to: SetTo,
    /// Which settings it is about.
    pub of: SetOf,
    /// How long it is set to that.
    pub term: SetFor,
}

/// How long a setting has the value that `set_config` gives it, as its last argument says.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum SetFor {
    /// So long.
    Said(Term),
    /// For the transaction if the parameter of this name is true, and for the connection if not.
    Parameter(String),
}

/// Whether a setting that there is not makes the statement that sets it an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum SetOf {
    /// It does.
    Any,
    /// It does nothing: `SELECT set_config(name, …) FROM pg_settings WHERE name = …`.
    Known,
}

/// The value that a setting is given.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetTo {
    /// This text.
    Text(String),
    /// The parameter of this name.
    Parameter(String),
    /// What it is at first, as NULL says.
    First,
}

/// What a statement is for, which its names have no say in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Effect {
    /// It reads.
    Reads,
    /// It adds, changes or removes rows, takes a number of a sequence, or notifies somebody.
    Writes,
    /// It changes the schema.
    Defines,
    /// It says who may do what.
    Grants,
}

/// What a statement says to do, as PostgreSQL names it once it is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verb {
    /// Any query, also one that begins with `WITH` or `VALUES`.
    Select,
    /// `INSERT`
    Insert,
    /// `UPDATE`
    Update,
    /// `DELETE`
    Delete,
    /// `MERGE`
    Merge,
    /// `CREATE TABLE`, of an edge table too.
    CreateTable,
    /// `CREATE TABLE … AS` or `SELECT … INTO`, whose table begins with these rows. PostgreSQL says
    /// `SELECT` and how many there are, unless they are to be none.
    CreateTableAs(schema::Filling),
    /// `CREATE MATERIALIZED VIEW`, of which PostgreSQL says the same.
    CreateMaterializedView(schema::Filling),
    /// `REFRESH MATERIALIZED VIEW`
    RefreshMaterializedView,
    /// `ALTER MATERIALIZED VIEW`
    AlterMaterializedView,
    /// `DROP MATERIALIZED VIEW`
    DropMaterializedView,
    /// `ALTER TABLE`
    AlterTable,
    /// `DROP TABLE`
    DropTable,
    /// `CREATE INDEX`
    CreateIndex,
    /// `DROP INDEX`
    DropIndex,
    /// `CREATE SEQUENCE`
    CreateSequence,
    /// `ALTER SEQUENCE`
    AlterSequence,
    /// `DROP SEQUENCE`
    DropSequence,
    /// `CREATE VIEW`
    CreateView,
    /// `DROP VIEW`
    DropView,
    /// `CREATE TYPE`
    CreateType,
    /// `ALTER TYPE`
    AlterType,
    /// `CREATE CAST`
    CreateCast,
    /// `DROP TYPE`
    DropType,
    /// `CREATE DOMAIN`
    CreateDomain,
    /// `ALTER DOMAIN`
    AlterDomain,
    /// `DROP DOMAIN`
    DropDomain,
    /// `CREATE FUNCTION`
    CreateFunction,
    /// `CREATE PROCEDURE`
    CreateProcedure,
    /// `DROP FUNCTION`
    DropFunction,
    /// `DROP PROCEDURE`
    DropProcedure,
    /// `DROP ROUTINE`
    DropRoutine,
    /// `CALL`
    Call,
    /// `DO`
    Do,
    /// `CREATE TRIGGER`
    CreateTrigger,
    /// `DROP TRIGGER`
    DropTrigger,
    /// `CREATE SCHEMA`
    CreateSchema,
    /// `ALTER SCHEMA`
    AlterSchema,
    /// `DROP SCHEMA`
    DropSchema,
    /// `COMMENT ON`
    Comment,
    /// `ALTER INDEX`
    AlterIndex,
    /// `ALTER VIEW`
    AlterView,
    /// `TRUNCATE`
    Truncate,
    /// `GRANT`
    Grant,
    /// `REVOKE`
    Revoke,
}

impl Verb {
    /// Whether what does it is a query, which changes something only if it calls what does.
    #[must_use]
    pub const fn is_query(self) -> bool {
        matches!(self, Self::Select | Self::Call | Self::Do)
    }
}

impl fmt::Display for Verb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Select => "SELECT",
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
            Self::Merge => "MERGE",
            Self::CreateTable => "CREATE TABLE",
            Self::CreateTableAs(_) => "CREATE TABLE AS",
            Self::CreateMaterializedView(_) => "CREATE MATERIALIZED VIEW",
            Self::RefreshMaterializedView => "REFRESH MATERIALIZED VIEW",
            Self::AlterMaterializedView => "ALTER MATERIALIZED VIEW",
            Self::DropMaterializedView => "DROP MATERIALIZED VIEW",
            Self::AlterTable => "ALTER TABLE",
            Self::DropTable => "DROP TABLE",
            Self::CreateIndex => "CREATE INDEX",
            Self::DropIndex => "DROP INDEX",
            Self::CreateSequence => "CREATE SEQUENCE",
            Self::AlterSequence => "ALTER SEQUENCE",
            Self::DropSequence => "DROP SEQUENCE",
            Self::CreateView => "CREATE VIEW",
            Self::DropView => "DROP VIEW",
            Self::CreateType => "CREATE TYPE",
            Self::AlterType => "ALTER TYPE",
            Self::CreateCast => "CREATE CAST",
            Self::DropType => "DROP TYPE",
            Self::CreateDomain => "CREATE DOMAIN",
            Self::AlterDomain => "ALTER DOMAIN",
            Self::DropDomain => "DROP DOMAIN",
            Self::CreateFunction => "CREATE FUNCTION",
            Self::CreateProcedure => "CREATE PROCEDURE",
            Self::DropFunction => "DROP FUNCTION",
            Self::DropProcedure => "DROP PROCEDURE",
            Self::DropRoutine => "DROP ROUTINE",
            Self::Call => "CALL",
            Self::Do => "DO",
            Self::CreateTrigger => "CREATE TRIGGER",
            Self::DropTrigger => "DROP TRIGGER",
            Self::CreateSchema => "CREATE SCHEMA",
            Self::AlterSchema => "ALTER SCHEMA",
            Self::DropSchema => "DROP SCHEMA",
            Self::Comment => "COMMENT",
            Self::AlterIndex => "ALTER INDEX",
            Self::AlterView => "ALTER VIEW",
            Self::Truncate => "TRUNCATE TABLE",
            Self::Grant => "GRANT",
            Self::Revoke => "REVOKE",
        })
    }
}

impl Parsed {
    /// The one statement that `sql` holds.
    ///
    /// # Errors
    ///
    /// [`SqlError::Syntax`] when `sql` does not parse, [`SqlError::Unsupported`] for a form
    /// this crate gives no meaning to, and [`SqlError::StatementCount`] when it holds other
    /// than one statement.
    pub fn of(sql: &str) -> Result<Self, SqlError> {
        Self::with_views(sql, &views::NoViews)
    }

    /// The same, where `views` say which names stand for queries: for a host that finds one of
    /// its views among [`Mentions::tables`].
    ///
    /// # Errors
    ///
    /// Those of [`Self::of`], and [`SqlError::IntoQuery`] when it changes a view.
    pub fn with_views(sql: &str, views: &dyn Views) -> Result<Self, SqlError> {
        let script = syntax::script(sql, views)?;
        let found = script.statements.len();
        let Ok([whole]) = <[_; 1]>::try_from(script.statements) else {
            return Err(SqlError::StatementCount { found });
        };
        // What the host knows of the numbers is from before: none that the statement itself draws.
        let draws =
            script.effect == Effect::Writes || whole.asides.iter().any(syntax::ast::Aside::changes);
        let (at, recalls): (Vec<_>, Vec<_>) = script.recalls.into_iter().unzip();
        if let (true, Some(at)) = (draws, at.first()) {
            return Err(SqlError::unsupported(Construct::Function, *at));
        }
        let sets = sets::of(&whole, &script.setters)?;
        let (at, locks): (Vec<_>, Vec<_>) = script.locks.into_iter().unzip();
        let _each_once = sets::once(&whole, &at)?;
        Ok(Self {
            whole,
            rows: lower::returning::Rows::Any,
            parameters: script.parameters,
            source: script.source,
            sets,
            locks,
            recalls,
            called: script.effect,
            mentions: script.mentions,
            aims: script.aims,
        })
    }

    /// It, where a change to data ends in one row for each row of the table that it changed,
    /// also when it returns nothing: for a host that says how many there were. Such a `DELETE`
    /// may name NULL for the host to delete, which is nothing.
    #[must_use]
    pub fn by_row(self) -> Self {
        Self {
            rows: lower::returning::Rows::Each,
            ..self
        }
    }

    /// What it changes, as far as it says so itself.
    #[must_use]
    pub const fn aims(&self) -> &Aims {
        &self.aims
    }

    /// What it does to which tables, for a host that has something done after that whether or not
    /// there were rows: an `INSERT … ON CONFLICT DO UPDATE` does two things.
    #[must_use]
    pub fn doings(&self) -> Vec<Doing> {
        let asides = self.whole.asides.iter().filter_map(|aside| match aside {
            syntax::ast::Aside::Change(change) => Some(change),
            syntax::ast::Aside::Query(_) => None,
        });
        let mut doings: Vec<_> = asides.flat_map(|change| change.doings()).collect();
        if let syntax::ast::Statement::Change(change) = &self.whole.statement {
            doings.extend(change.doings());
        }
        doings
    }

    /// What it says to do.
    #[must_use]
    pub const fn verb(&self) -> Verb {
        match &self.whole.statement {
            syntax::ast::Statement::Query(_) | syntax::ast::Statement::Calls(_) => Verb::Select,
            syntax::ast::Statement::Change(change) => match &**change {
                syntax::ast::Change::Insert(_) => Verb::Insert,
                syntax::ast::Change::Update(_) => Verb::Update,
                syntax::ast::Change::Delete(_) => Verb::Delete,
                syntax::ast::Change::Merge(_) => Verb::Merge,
            },
            syntax::ast::Statement::CreateTable(_) | syntax::ast::Statement::LikeTable(_) => {
                Verb::CreateTable
            }
            syntax::ast::Statement::FillTable(fill) if fill.view.is_some() => {
                Verb::CreateMaterializedView(fill.rows)
            }
            syntax::ast::Statement::FillTable(fill) => Verb::CreateTableAs(fill.rows),
            syntax::ast::Statement::RefreshView(_) => Verb::RefreshMaterializedView,
            syntax::ast::Statement::DropMaterializedView(_) => Verb::DropMaterializedView,
            syntax::ast::Statement::AlterTable(_) => Verb::AlterTable,
            syntax::ast::Statement::DropTable(_) => Verb::DropTable,
            syntax::ast::Statement::CreateIndex(_) => Verb::CreateIndex,
            syntax::ast::Statement::DropIndex(_) => Verb::DropIndex,
            syntax::ast::Statement::CreateSequence(_) => Verb::CreateSequence,
            syntax::ast::Statement::AlterSequence(_) => Verb::AlterSequence,
            syntax::ast::Statement::DropSequence(_) => Verb::DropSequence,
            syntax::ast::Statement::CreateView(_) => Verb::CreateView,
            syntax::ast::Statement::DropView(_) => Verb::DropView,
            syntax::ast::Statement::CreateType(_) => Verb::CreateType,
            syntax::ast::Statement::AlterType(alter) => match alter.change() {
                schema::TypeChange::Cast => Verb::CreateCast,
                schema::TypeChange::Add { .. }
                | schema::TypeChange::RenameLabel { .. }
                | schema::TypeChange::Rename(_)
                | schema::TypeChange::Move(_) => Verb::AlterType,
            },
            syntax::ast::Statement::DropType(_) => Verb::DropType,
            syntax::ast::Statement::CreateDomain(_) => Verb::CreateDomain,
            syntax::ast::Statement::AlterDomain(_) => Verb::AlterDomain,
            syntax::ast::Statement::DropDomain(_) => Verb::DropDomain,
            syntax::ast::Statement::Invoke(invoke) => match invoke.of {
                syntax::ast::Invoked::Procedure => Verb::Call,
                syntax::ast::Invoked::Block => Verb::Do,
            },
            syntax::ast::Statement::CreateFunction(create) => {
                match create.declared.routine.kind() {
                    RoutineKind::Function => Verb::CreateFunction,
                    RoutineKind::Procedure => Verb::CreateProcedure,
                }
            }
            syntax::ast::Statement::DropFunction(drop) => match drop.kind() {
                Some(RoutineKind::Function) => Verb::DropFunction,
                Some(RoutineKind::Procedure) => Verb::DropProcedure,
                None => Verb::DropRoutine,
            },
            syntax::ast::Statement::CreateTrigger(_) => Verb::CreateTrigger,
            syntax::ast::Statement::DropTrigger(_) => Verb::DropTrigger,
            syntax::ast::Statement::CreateSchema(_) => Verb::CreateSchema,
            syntax::ast::Statement::DropSchema(_) => Verb::DropSchema,
            syntax::ast::Statement::Comment(_) => Verb::Comment,
            syntax::ast::Statement::Rename(rename) => match rename.of {
                schema::Relation::Table => Verb::AlterTable,
                schema::Relation::Index => Verb::AlterIndex,
                schema::Relation::Sequence => Verb::AlterSequence,
                schema::Relation::View => Verb::AlterView,
                schema::Relation::MaterializedView => Verb::AlterMaterializedView,
                schema::Relation::Domain => Verb::AlterDomain,
                schema::Relation::Schema => Verb::AlterSchema,
            },
            syntax::ast::Statement::Truncate(_) => Verb::Truncate,
            syntax::ast::Statement::Grant(grant) => match grant.action {
                granting::Action::Grant => Verb::Grant,
                granting::Action::Revoke => Verb::Revoke,
            },
        }
    }

    /// What it sets of the connection, for a host that holds one to see to once it has answered;
    /// the values are among the answer.
    #[must_use]
    pub fn sets(&self) -> &[Set] {
        &self.sets
    }

    /// The locks that it takes or gives back, for a host to see to before it asks the statement, in
    /// this order.
    #[must_use]
    pub fn locks(&self) -> &[Lock] {
        &self.locks
    }

    /// The numbers that it asks for of those that sequences gave to the connection, for a host that
    /// holds one to give it.
    #[must_use]
    pub fn recalls(&self) -> &[Recall] {
        &self.recalls
    }

    /// The table that it makes of the rows of a query, which a host does in steps.
    #[must_use]
    pub const fn fills(&self) -> Option<&schema::FillTable> {
        let syntax::ast::Statement::FillTable(fill) = &self.whole.statement else {
            return None;
        };
        Some(fill)
    }

    /// The view that it makes, before anything is known of what that reads.
    #[must_use]
    pub const fn shows(&self) -> Option<&schema::CreateView> {
        let syntax::ast::Statement::CreateView(view) = &self.whole.statement else {
            return None;
        };
        Some(view)
    }

    /// The table that it makes like others, which a host does in steps.
    #[must_use]
    pub const fn likens(&self) -> Option<&schema::LikeTable> {
        let syntax::ast::Statement::LikeTable(like) = &self.whole.statement else {
            return None;
        };
        Some(like)
    }

    /// What it says of tables and columns, before anything is known of either.
    #[must_use]
    pub const fn mentions(&self) -> &Mentions {
        &self.mentions
    }

    /// What it is for.
    #[must_use]
    pub fn effect(&self) -> Effect {
        match self.verb() {
            Verb::Select | Verb::Call | Verb::Do
                if !self.whole.asides.iter().any(syntax::ast::Aside::changes) =>
            {
                self.called
            }
            Verb::Select
            | Verb::Call
            | Verb::Do
            | Verb::Insert
            | Verb::Update
            | Verb::Delete
            | Verb::Merge => Effect::Writes,
            Verb::CreateTable
            | Verb::CreateTableAs(_)
            | Verb::CreateMaterializedView(_)
            | Verb::RefreshMaterializedView
            | Verb::AlterMaterializedView
            | Verb::DropMaterializedView
            | Verb::AlterTable
            | Verb::DropTable
            | Verb::CreateIndex
            | Verb::DropIndex
            | Verb::CreateSequence
            | Verb::AlterSequence
            | Verb::DropSequence
            | Verb::CreateView
            | Verb::DropView
            | Verb::CreateType
            | Verb::AlterType
            | Verb::CreateCast
            | Verb::DropType
            | Verb::CreateDomain
            | Verb::AlterDomain
            | Verb::DropDomain
            | Verb::CreateFunction
            | Verb::CreateProcedure
            | Verb::DropFunction
            | Verb::DropProcedure
            | Verb::DropRoutine
            | Verb::CreateTrigger
            | Verb::DropTrigger
            | Verb::CreateSchema
            | Verb::AlterSchema
            | Verb::DropSchema
            | Verb::Comment
            | Verb::AlterIndex
            | Verb::AlterView
            | Verb::Truncate => Effect::Defines,
            Verb::Grant | Verb::Revoke => Effect::Grants,
        }
    }

    /// Whether it answers with rows: a query does, and a change with `RETURNING`.
    #[must_use]
    pub const fn returns(&self) -> bool {
        match &self.whole.statement {
            syntax::ast::Statement::Query(_) | syntax::ast::Statement::Calls(_) => true,
            syntax::ast::Statement::Change(change) => !change.returning().is_empty(),
            syntax::ast::Statement::Invoke(invoke) => match invoke.gives {
                syntax::ast::Answers::Row => true,
                syntax::ast::Answers::Nothing => false,
            },
            syntax::ast::Statement::CreateTable(_)
            | syntax::ast::Statement::FillTable(_)
            | syntax::ast::Statement::LikeTable(_)
            | syntax::ast::Statement::AlterTable(_)
            | syntax::ast::Statement::DropTable(_)
            | syntax::ast::Statement::CreateIndex(_)
            | syntax::ast::Statement::DropIndex(_)
            | syntax::ast::Statement::CreateSequence(_)
            | syntax::ast::Statement::AlterSequence(_)
            | syntax::ast::Statement::DropSequence(_)
            | syntax::ast::Statement::CreateView(_)
            | syntax::ast::Statement::DropView(_)
            | syntax::ast::Statement::RefreshView(_)
            | syntax::ast::Statement::DropMaterializedView(_)
            | syntax::ast::Statement::CreateType(_)
            | syntax::ast::Statement::AlterType(_)
            | syntax::ast::Statement::DropType(_)
            | syntax::ast::Statement::CreateDomain(_)
            | syntax::ast::Statement::AlterDomain(_)
            | syntax::ast::Statement::DropDomain(_)
            | syntax::ast::Statement::CreateFunction(_)
            | syntax::ast::Statement::DropFunction(_)
            | syntax::ast::Statement::CreateTrigger(_)
            | syntax::ast::Statement::DropTrigger(_)
            | syntax::ast::Statement::CreateSchema(_)
            | syntax::ast::Statement::DropSchema(_)
            | syntax::ast::Statement::Comment(_)
            | syntax::ast::Statement::Rename(_)
            | syntax::ast::Statement::Truncate(_)
            | syntax::ast::Statement::Grant(_) => false,
        }
    }

    /// What it does by the names in `schema`: see [`lower`].
    ///
    /// # Errors
    ///
    /// The lowering errors of [`SqlError`].
    pub fn lower(&self, schema: &dyn PropertySchema) -> Result<Lowered, SqlError> {
        if let Some(lowered) = lower::beside_data(&self.whole.statement, schema)? {
            return Ok(lowered);
        }
        let stated = lower::statement(
            &self.whole,
            schema,
            (self.rows, self.source.clone()),
            &self.mentions.fields,
        )?;
        Ok(stated.lowered)
    }

    /// What it takes and gives, by what is declared in `schema`.
    ///
    /// # Errors
    ///
    /// The lowering errors of [`SqlError`].
    pub fn shape(&self, schema: &dyn PropertySchema) -> Result<Shape, SqlError> {
        if matches!(self.effect(), Effect::Defines | Effect::Grants) {
            return Ok(Shape::default());
        }
        let stated = lower::statement(
            &self.whole,
            schema,
            (self.rows, self.source.clone()),
            &self.mentions.fields,
        )?;
        let told = self.parameters.iter().filter_map(|(name, said)| {
            let said = said.as_ref()?;
            Some((name.clone(), Type::from_value_type(said)))
        });
        let told = told.collect();
        let (mut parameters, columns, types) = match stated.lowered {
            Lowered::Gql {
                statement,
                columns,
                source,
            } => {
                let (parameters, types) = inferred(statement, (schema, &source), told);
                (parameters, columns, types)
            }
            Lowered::Calls(calls) => {
                let parameters = calls.parameters(schema, told);
                let types = calls.columns.iter().map(|_| Type::Unknown).collect();
                (parameters, calls.columns, types)
            }
            Lowered::Schema(_) | Lowered::Granting(_) => return Ok(Shape::default()),
        };
        for lock in &self.locks {
            if !lock.keys.is_empty() {
                let keys = Self::of(&lock.keys)?.shape(schema)?;
                parameters.extend(keys.parameters);
            }
        }
        for name in self.parameters.keys() {
            let _known = parameters.entry(name.clone()).or_insert(Type::Unknown);
        }
        let looks = stated.headings.into_iter().map(lower::Heading::into_look);
        let columns = columns.into_iter().zip(types.into_iter().zip(looks));
        let columns = columns.map(|(name, (inferred, look))| Column {
            name,
            system: look.shown.own(),
            value_type: column_type(inferred, look.value_type),
        });
        // Those of the session are for the host to know.
        parameters.retain(|name, _| self.parameters.contains_key(name));
        Ok(Shape {
            parameters,
            columns: columns.collect(),
        })
    }
}

/// The types of the parameters of `statement`, where those are `told` which are known, and of what
/// it returns: it reads tables of `schema`, or those of its source.
pub(crate) fn inferred(
    statement: Statement,
    (schema, source): (&dyn PropertySchema, &Source),
    told: BTreeMap<String, Type>,
) -> (BTreeMap<String, Type>, Vec<Type>) {
    let schema = match source {
        Source::Own | Source::Both(_) => schema,
        Source::System => &catalog::SystemSchema,
    };
    let program = program(statement);
    let parameters = guess_parameter_types_with_schema(&program, schema, told);
    let block = program.transaction_activity.as_ref();
    let block = block.and_then(|activity| activity.body.as_ref());
    let types = block.map(|block| {
        infer_statement_block_output_types_with_parameters(block, schema, &parameters)
    });
    let types = types.into_iter().flatten().map(|(_, of)| of);
    (parameters, types.collect())
}

/// The type of a column that is `inferred` of the GQL, and that SQL has `said`.
///
/// What SQL says goes where nothing is known otherwise or the GQL gives one of several types, and
/// for integers: a literal is of 32 bits in SQL, where that is enough, and of 64 in GQL.
fn column_type(inferred: Type, said: Option<ValueType>) -> Type {
    let Some(said) = said else {
        return inferred;
    };
    match inferred {
        Type::Unknown | Type::Union(_) => Type::from_value_type(&said),
        Type::NonNull(inner) => Type::NonNull(Box::new(column_type(*inner, Some(said)))),
        Type::Scalar(ValueType::Int64 { .. }) if is_integer_vt(&said) => {
            Type::from_value_type(&said)
        }
        Type::TypedList(entry) => {
            let ValueType::List { element_type, .. } = said else {
                return Type::TypedList(entry);
            };
            Type::TypedList(Box::new(column_type(*entry, Some(*element_type))))
        }
        inferred @ (Type::Scalar(_)
        | Type::Never
        | Type::Node(_)
        | Type::Edge(_)
        | Type::Path(_)
        | Type::Record(_)) => inferred,
    }
}

/// What a statement takes and gives, as far as it can be told before the statement runs.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Shape {
    /// The type that each parameter `$n` is used as, by the `n`: [`Type::Unknown`] where nothing
    /// is known of it.
    pub parameters: BTreeMap<String, Type>,
    /// Each column that the statement returns.
    pub columns: Vec<Column>,
}

/// A column that a statement returns.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Column {
    /// What SQL calls it.
    pub name: String,
    /// The type of its values.
    pub value_type: Type,
    /// The type that PostgreSQL has them of, where that is one of its system tables which
    /// `value_type` does not tell: `name` is a text there, and `int2vector` a list.
    pub system: Option<catalog::ColumnType>,
}

/// Lowers one SQL statement: a query or a change to data to the GQL statement that means the
/// same, DDL to the change it makes to the schema, and `GRANT` and `REVOKE` to what they say.
///
/// # Errors
///
/// Every error of [`Parsed::of`] and [`Parsed::lower`].
pub fn lower(sql: &str, schema: &dyn PropertySchema) -> Result<Lowered, SqlError> {
    Parsed::of(sql)?.lower(schema)
}

/// Lowers one SQL statement that reads or writes data to the GQL statement that means the same.
///
/// # Errors
///
/// Every error of [`lower`], [`SqlError::SchemaStatement`] for a statement that changes the
/// schema, [`SqlError::GrantStatement`] for one that says who may do what, and
/// [`SqlError::DuplicateColumn`] when SQL calls two columns the same, as only
/// [`lower`] tells those apart.
pub fn to_gql(sql: &str, schema: &dyn PropertySchema) -> Result<Statement, SqlError> {
    match lower(sql, schema)? {
        Lowered::Gql {
            source: Source::System | Source::Both(_),
            ..
        } => Err(SqlError::MixedSources),
        Lowered::Gql {
            statement, columns, ..
        } => {
            let mut called = BTreeSet::new();
            match columns
                .into_iter()
                .find(|name| !called.insert(name.clone()))
            {
                Some(name) => Err(SqlError::DuplicateColumn(name)),
                None => Ok(statement),
            }
        }
        // It is no one statement.
        Lowered::Calls(_) => {
            let at = Location::START;
            Err(SqlError::unsupported(Construct::Function, at))
        }
        Lowered::Schema(_) => Err(SqlError::SchemaStatement),
        Lowered::Granting(_) => Err(SqlError::GrantStatement),
    }
}

/// Lowers one SQL statement to a GQL program holding the statement, for a host whose GQL
/// pipeline (authorization, validation, planning, execution) starts from a parsed program.
///
/// # Errors
///
/// Every error of [`to_gql`].
pub fn to_program(sql: &str, schema: &dyn PropertySchema) -> Result<GqlProgram, SqlError> {
    to_gql(sql, schema).map(program)
}

/// A GQL program of one statement, as [`to_program`] gives it: for a host that lowered with
/// [`lower`] and runs the statement as a program.
#[must_use]
pub fn program(statement: Statement) -> GqlProgram {
    GqlProgram {
        span: Span::DUMMY,
        session_activity: Vec::new(),
        transaction_activity: Some(TransactionActivity {
            span: Span::DUMMY,
            start: None,
            body: Some(StatementBlock {
                span: Span::DUMMY,
                first: statement,
                next: Vec::new(),
            }),
            end: None,
        }),
        doc_comments: Vec::new(),
    }
}

/// Plans one SQL statement with the GQL planner.
///
/// # Errors
///
/// Every error of [`to_gql`], and [`SqlError::Plan`] when the planner rejects the lowered
/// statement.
pub fn plan(
    sql: &str,
    schema: &dyn PropertySchema,
    stats: Option<&dyn GraphStats>,
) -> Result<PhysicalPlan, SqlError> {
    let statement = to_gql(sql, schema)?;
    Ok(leaph_gql_planner::build_statement_plan_with_schema(
        &statement, stats, schema,
    )?)
}
