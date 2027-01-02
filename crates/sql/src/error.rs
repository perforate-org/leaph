//! Why a SQL statement could not be planned.

use std::fmt;

pub use leaph_gql::token::Location;
use leaph_gql_eval::scalar::ExprEvaluationError;
use leaph_gql_planner::PlannerError;

use crate::schema::{TriggerEvent, Version};

use crate::syntax::ast::Qualifier;

/// A SQL statement that could not be lowered or planned.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SqlError {
    /// The text is not SQL.
    #[error("syntax error {}", near(.found))]
    Syntax {
        /// Where the text stops being SQL.
        at: Location,
        /// What SQL has there.
        expected: &'static str,
        /// What the text has there.
        found: String,
    },
    /// The text holds no statement, or more than one.
    #[error("expected one SQL statement, found {found}")]
    StatementCount {
        /// How many statements the text holds.
        found: usize,
    },
    /// The statement uses a construct this front end does not lower yet.
    #[error("{construct} is not supported yet (at {at})")]
    Unsupported {
        /// What kind of construct it is.
        construct: Construct,
        /// Where the construct begins.
        at: Location,
    },
    /// The statement nests deeper, or chains more operators, than this front end follows.
    #[error("the expression at {at} is too deep")]
    TooDeep {
        /// Where it goes too deep.
        at: Location,
    },
    /// A query selects more columns than one may.
    #[error("a select list has at most {most} columns")]
    TooManyColumns {
        /// How many it may.
        most: usize,
    },
    /// A query reads more tables side by side than one may.
    #[error("a query joins at most {most} tables")]
    TooManyTables {
        /// How many it may.
        most: usize,
    },
    /// A query that `WITH RECURSIVE` names and that reads itself in a way no rows come of.
    #[error("{}", .why.of(.name))]
    Recursion {
        /// What it is called.
        name: String,
        /// Where it reads itself.
        at: Location,
        /// What is wrong with that.
        why: Misrecursion,
    },
    /// A change that `WITH` names, read by its name though it returns nothing.
    #[error("WITH query \"{0}\" does not have a RETURNING clause")]
    NoReturning(String),
    /// A change of a view, or of what `WITH` names.
    #[error("\"{0}\" is a query by name, whose rows cannot be changed")]
    IntoQuery(String),
    /// A type that neither SQL nor the host has.
    #[error("type \"{name}\" does not exist")]
    NoType {
        /// What it is called.
        name: String,
        /// Where.
        at: Location,
    },
    /// A schema that the host has not, or none that what has no schema of its own could go into.
    #[error("{}", no_schema(.0.as_deref()))]
    NoSchema(Option<String>),
    /// What a block is to go on from, by a name that nothing fails by.
    #[error("unrecognized exception condition \"{0}\"")]
    NoCondition(String),
    /// A label that a type is to have more than once.
    #[error("enum label \"{0}\" used more than once")]
    LabelTwice(String),
    /// A window function, or a window, where or as it cannot be.
    #[error("{why}")]
    Window {
        /// Where it begins.
        at: Location,
        /// What is wrong with it.
        why: Miswindow,
    },
    /// A window that `OVER` or another window names and no `WINDOW` clause does.
    #[error("window \"{name}\" does not exist")]
    NoWindow {
        /// What it is called.
        name: String,
        /// Where.
        at: Location,
    },
    /// A column the table's label does not declare.
    #[error("column {} does not exist", .sought.column(.table.as_deref(), .column))]
    UnknownColumn {
        /// The table, as the query names it; `None` when several could have had it.
        table: Option<String>,
        /// The column, as the query names it.
        column: String,
        /// How the query says which it means.
        sought: Sought,
        /// Where it does.
        at: Option<Location>,
    },
    /// An unqualified column that more than one table in scope can have.
    #[error("column reference \"{column}\" is ambiguous")]
    AmbiguousColumn {
        /// The column, as the query names it.
        column: String,
        /// Where it does.
        at: Option<Location>,
    },
    /// A column of `USING` that there is none of on one side of the join.
    #[error("column \"{column}\" specified in USING clause does not exist in {side} table")]
    Unjoined {
        /// The column.
        column: String,
        /// The side.
        side: Flank,
    },
    /// A column of `USING` that there are several of on one side of the join.
    #[error("common column name \"{column}\" appears more than once in {side} table")]
    JoinedTwice {
        /// The column.
        column: String,
        /// The side.
        side: Flank,
    },
    /// A name the catalog holds in more than one spelling that differ only in case.
    #[error("{0} names more than one label or column that differ only in case: quote it")]
    AmbiguousName(String),
    /// Two tables in `FROM` read by the same name.
    #[error("table name \"{0}\" specified more than once")]
    DuplicateTable(String),
    /// A derived table that names more columns than it has.
    #[error("the table has {columns} columns but {names} are named")]
    ColumnNames {
        /// How many it has.
        columns: usize,
        /// How many it names.
        names: usize,
    },
    /// An `ON CONFLICT` that goes by columns that rows may have all alike.
    #[error("there is no unique or exclusion constraint matching the ON CONFLICT specification")]
    NotUnique {
        /// The table.
        table: String,
        /// The columns.
        columns: Vec<String>,
    },
    /// An `ON CONFLICT ON CONSTRAINT` of a name that no unique constraint of the table has.
    #[error("constraint \"{name}\" for table \"{table}\" does not exist")]
    NoConstraint {
        /// The table.
        table: String,
        /// The name.
        name: String,
    },
    /// A row with a different number of values than the columns that it is for.
    #[error("{}", arity(*.columns, *.values))]
    InsertArity {
        /// How many columns are named, or the label declares.
        columns: usize,
        /// How many values the row holds.
        values: usize,
        /// Where the first value without a column is, or the first column without a value.
        at: Option<Location>,
    },
    /// An `UPDATE` that sets a list of columns to a row with a different number of values.
    #[error("number of columns does not match number of values")]
    AssignedArity {
        /// How many columns there are.
        columns: usize,
        /// How many values there are.
        values: usize,
        /// Where they are.
        at: Location,
    },
    /// Queries of a `UNION`, `INTERSECT` or `EXCEPT` with a different number of columns.
    #[error("each {operator} query must have the same number of columns")]
    SetArity {
        /// What is between them.
        operator: &'static str,
        /// Where the one that differs begins.
        at: Option<Location>,
    },
    /// Rows of `VALUES` with a different number of values.
    #[error("VALUES lists must all be the same length")]
    ValuesArity {
        /// Where the first that differs begins.
        at: Option<Location>,
    },
    /// A subquery with another number of columns than its place has it return.
    #[error("subquery {amiss}")]
    SubqueryArity {
        /// How it differs.
        amiss: Amiss,
        /// Where it is.
        at: Location,
    },
    /// A column that an `UPDATE` sets more than once.
    #[error("multiple assignments to same column \"{0}\"")]
    AssignedTwice(String),
    /// Two queries of one `WITH` by the same name.
    #[error("WITH query name \"{name}\" specified more than once")]
    NamedTwice {
        /// The name.
        name: String,
        /// Where it is given again.
        at: Location,
    },
    /// A `DISTINCT ON` of something that the rows are not sorted by first.
    #[error("SELECT DISTINCT ON expressions must match initial ORDER BY expressions")]
    Unsorted {
        /// Where that is.
        at: Location,
    },
    /// A function that there is none of for values of these types.
    #[error("function {name}({of}) does not exist")]
    Misapplied {
        /// The function.
        name: String,
        /// The types of the values, with commas between them.
        of: String,
        /// Where it is called.
        at: Location,
    },
    /// What is called so for values of these types is not of the kind that is called, or there is
    /// no such procedure.
    #[error("{}", .why.of(.name, .of))]
    Miscalled {
        /// The name.
        name: String,
        /// The types of the values, with commas between them.
        of: String,
        /// Where it is called.
        at: Location,
        /// What there is of that name.
        why: Miscall,
    },
    /// A function that there are several of for values of these types, none of which is nearer.
    #[error("function {name}({of}) is not unique")]
    Overloaded {
        /// The function.
        name: String,
        /// The types of the values, with commas between them.
        of: String,
        /// Where it is called.
        at: Location,
    },
    /// A value that a function reads by its number, and that it does not take.
    #[error("there is no parameter ${name}")]
    NoParameter {
        /// The number.
        name: String,
        /// Where it is read.
        at: Location,
    },
    /// A function that is declared as none can be.
    #[error("{why}")]
    Routine {
        /// Where that is.
        at: Location,
        /// What is wrong with it.
        why: Misroutine,
    },
    /// A trigger that is declared as none can be, or a function that only one may call.
    #[error("{why}")]
    Trigger {
        /// Where that is.
        at: Location,
        /// What is wrong with it.
        why: Mistrigger,
    },
    /// An operator that there is none of for values of these types.
    #[error("operator does not exist: {}{sign} {right}", before(.left.as_deref()))]
    NoOperator {
        /// The type of what is before it, unless it is before its only operand.
        left: Option<String>,
        /// The operator.
        sign: String,
        /// The type of what is after it.
        right: String,
        /// Where it is.
        at: Location,
    },
    /// A quoted literal that says no value of the type which it is to be of.
    #[error("{why}")]
    Unread {
        /// What is wrong with it.
        why: ExprEvaluationError,
        /// Where it is.
        at: Location,
    },
    /// An `ANY` or `ALL` of what is no array.
    #[error("op ANY/ALL (array) requires array on right side")]
    NoArray {
        /// Where the operator before it is.
        at: Location,
    },
    /// A value of another type than its place has a use for.
    #[error("argument of {} must be type {}, not type {of}", .place.holder(), .place.wanted())]
    Mistyped {
        /// The place.
        place: Position,
        /// The type of the value.
        of: String,
        /// Where the value begins.
        at: Location,
    },
    /// A number of rows that is another by the row.
    #[error("argument of {place} must not contain variables")]
    Varying {
        /// The place.
        place: Position,
        /// Where a column is read.
        at: Location,
    },
    /// A value that `CAST` makes nothing of its target of.
    #[error("cannot cast type {of} to {target}")]
    Uncastable {
        /// The type of the value.
        of: String,
        /// The type that it is to be of.
        target: String,
        /// Where it is told to be.
        at: Location,
    },
    /// A value of a type that the column which is to keep it has no use for.
    #[error("column \"{column}\" is of type {declared} but expression is of type {of}")]
    Misassigned {
        /// The name of the column.
        column: String,
        /// The type of the column.
        declared: String,
        /// The type of the value.
        of: String,
        /// Where the value begins, if the statement says it there.
        at: Option<Location>,
    },
    /// A default of a type that the column which it is of has no use for.
    #[error("column \"{column}\" is of type {declared} but default expression is of type {of}")]
    Misdefaulted {
        /// The name of the column.
        column: String,
        /// The type of the column.
        declared: String,
        /// The type of the default.
        of: String,
    },
    /// Values that are to be of one type, and of which two are of types that have none in common.
    #[error("{among} types {one} and {other} cannot be matched")]
    Unmatched {
        /// What they are among.
        among: Among,
        /// The type of the first of the two.
        one: String,
        /// That of the second.
        other: String,
        /// Where the second begins, if the statement says it there.
        at: Option<Location>,
    },
    /// Values that are to be of one type, and of which one does not become one of it though it is
    /// of much the same.
    #[error("{} could not convert type {of} to {target}", .among.part())]
    Unmade {
        /// What they are among.
        among: Among,
        /// The type of that one.
        of: String,
        /// The type that they are to be of.
        target: String,
        /// Where that one begins, if the statement says it there.
        at: Option<Location>,
    },
    /// An aggregate where the rows are not all there yet.
    #[error("aggregate functions are not allowed in {}", .place.clause())]
    EarlyAggregate {
        /// Where it is called.
        place: Position,
        /// Where that is.
        at: Location,
    },
    /// What has nothing to be read of where it is.
    #[error("cannot use {what} in {}", .place.one())]
    Unreadable {
        /// What that is.
        what: Unreadable,
        /// The expression that it is in.
        place: Position,
        /// Where that is.
        at: Location,
    },
    /// An aggregate of what another makes of the same rows.
    #[error("aggregate function calls cannot be nested")]
    NestedAggregate {
        /// Where the inner one is called.
        at: Location,
    },
    /// A number that is to be drawn from a greater one to a less.
    #[error("lower bound must be less than or equal to upper bound")]
    CrossedBounds,
    /// A statement that changes the schema, given where a query or a change to data is read.
    #[error("this statement changes the schema: read it with leaph_sql::lower")]
    SchemaStatement,
    /// A `GRANT` or a `REVOKE`, given where a query or a change to data is read.
    #[error("this statement says who may do what: read it with leaph_sql::lower")]
    GrantStatement,
    /// A sequence that is said to count as none can.
    #[error("{0}")]
    Sequence(Missteps),
    /// A declared column with the name of a column every table of its kind has.
    #[error("column {0} is part of every table of this kind and cannot be declared")]
    ImplicitColumn(String),
    /// A table with more than one primary key.
    #[error("multiple primary keys for table \"{table}\" are not allowed")]
    ManyKeys {
        /// The table.
        table: String,
        /// Where the second is stated.
        at: Location,
    },
    /// Two columns that are declared of one table, or given in one row, whose names differ at most in
    /// case.
    #[error("column \"{column}\" specified more than once")]
    RedeclaredColumn {
        /// The column, as it is named again.
        column: String,
        /// Where it is.
        at: Option<Location>,
    },
    /// A schema change aimed at a table the graph type does not declare.
    #[error("relation \"{0}\" does not exist")]
    UnknownTable(String),
    /// `CREATE TABLE` of a table the graph type already declares.
    #[error("table {0} is already declared")]
    TableExists(String),
    /// A write to a column every table of its kind has, which the database keeps.
    #[error("column {column} of {table} is kept by the database and cannot be written")]
    ImplicitColumnWrite {
        /// The table, as the query names it.
        table: String,
        /// The column.
        column: String,
    },
    /// An `INSERT` into an edge table that does not give both endpoints.
    #[error("INSERT into edge table {0} must give src and dst")]
    MissingEndpoint(String),
    /// An edge label the graph type declares undirected, which has no source and destination
    /// to show as `src` and `dst`.
    #[error("edge label {0} is undirected, so it cannot be read as a table")]
    UndirectedEdgeTable(String),
    /// A change aimed at a table that is not a vertex label.
    #[error("{0} is a graph table; only a vertex label can be changed")]
    NotLabel(String),
    /// A table that a column is said to be of and that is not in `FROM`.
    #[error("{}", no_table(.name, .alias.as_deref()))]
    NoTable {
        /// The name of it.
        name: String,
        /// What `FROM` calls it instead, if it is there by another name.
        alias: Option<String>,
        /// Where it is named.
        at: Option<Location>,
    },
    /// `SELECT *` without a `FROM`.
    #[error("SELECT * with no tables specified is not valid")]
    Nothing,
    /// A change aimed at a table in which PostgreSQL tells of its own.
    #[error("{0} is a system table, which no statement changes")]
    SystemTable(String),
    /// A statement that reads tables of the graph and asks the system, where only the graph is.
    #[error("the system tables are not asked beside other tables, as here")]
    MixedSources,
    /// All the columns of a table whose label declares none.
    #[error("relation \"{table}\" does not exist")]
    NoColumns {
        /// The table, as the query names it.
        table: String,
        /// Where it does.
        at: Option<Location>,
    },
    /// A number literal no GQL numeric value holds.
    #[error("number literal {0} is out of range")]
    Number(String),
    /// A `WHEN` of a `MERGE` after one of the same rows that has no condition.
    #[error("unreachable WHEN clause specified after unconditional WHEN clause")]
    Unreachable,
    /// `merge_action()` where nothing is merged.
    #[error("MERGE_ACTION() can only be used in the RETURNING list of a MERGE command")]
    MergeAction,
    /// `WITH TIES` where nothing says which rows are beside the last.
    #[error("WITH TIES cannot be specified without ORDER BY clause")]
    Ties,
    /// A column that may differ from row to row of a group, returned or sorted by for the group.
    #[error(
        "column \"{column}\" must appear in the GROUP BY clause or be used in an aggregate function"
    )]
    UngroupedColumn {
        /// The column, with its table.
        column: String,
        /// Where it is.
        at: Option<Location>,
    },
    /// `GROUPING` of what the rows are not grouped by.
    #[error("the arguments of GROUPING must be what GROUP BY of the same query names")]
    Grouping,
    /// An `ORDER BY` or `GROUP BY` position past the end of the select list.
    #[error("{clause} position {position} is not in select list")]
    Position {
        /// Which of these it is.
        clause: Clause,
        /// The position.
        position: i64,
        /// Where it is.
        at: Location,
    },
    /// The operand of a `GRAPH_TABLE ( … )` is not a graph pattern with columns.
    #[error("GRAPH_TABLE operand: {0}")]
    GraphTable(#[from] leaph_gql::GqlError),
    /// The type of a `CAST` is not one GQL has.
    #[error("type at {at}: {source}")]
    Type {
        /// Where the type begins.
        at: Location,
        /// Why GQL does not read it as a type.
        source: leaph_gql::GqlError,
    },
    /// A column of a graph table, by 1-based position, whose expression is neither a variable
    /// nor a property and that is not named with `AS`.
    #[error("graph table column {0} needs a name: write it with AS")]
    UnnamedColumn(usize),
    /// Two columns of one graph table, or of one select list, with the same name.
    #[error("two columns are named {0}: name one with AS")]
    DuplicateColumn(String),
    /// A `COPY` whose options do not go together, or say what there is not.
    #[error("{0}")]
    Copy(String),
    /// The GQL planner rejected the lowered statement.
    #[error(transparent)]
    Plan(#[from] PlannerError),
}

impl SqlError {
    /// An [`SqlError::Unsupported`] for the construct beginning at `at`.
    pub(crate) fn unsupported(construct: Construct, at: Location) -> Self {
        Self::Unsupported { construct, at }
    }

    /// Where in the statement it is, if that is known.
    #[must_use]
    pub fn at(&self) -> Option<Location> {
        if let Self::Syntax { at, .. }
        | Self::Unsupported { at, .. }
        | Self::TooDeep { at }
        | Self::Recursion { at, .. }
        | Self::Window { at, .. }
        | Self::Position { at, .. }
        | Self::Unsorted { at }
        | Self::NamedTwice { at, .. }
        | Self::Misapplied { at, .. }
        | Self::Miscalled { at, .. }
        | Self::Overloaded { at, .. }
        | Self::NoParameter { at, .. }
        | Self::Routine { at, .. }
        | Self::Trigger { at, .. }
        | Self::NoOperator { at, .. }
        | Self::NoArray { at }
        | Self::Unread { at, .. }
        | Self::Mistyped { at, .. }
        | Self::Varying { at, .. }
        | Self::NoType { at, .. }
        | Self::NoWindow { at, .. }
        | Self::ManyKeys { at, .. }
        | Self::EarlyAggregate { at, .. }
        | Self::Unreadable { at, .. }
        | Self::Uncastable { at, .. }
        | Self::NestedAggregate { at }
        | Self::AssignedArity { at, .. }
        | Self::SubqueryArity { at, .. }
        | Self::Type { at, .. } = self
        {
            return Some(*at);
        }
        if let Self::UnknownColumn { at, .. }
        | Self::AmbiguousColumn { at, .. }
        | Self::RedeclaredColumn { at, .. }
        | Self::NoTable { at, .. }
        | Self::NoColumns { at, .. }
        | Self::UngroupedColumn { at, .. }
        | Self::SetArity { at, .. }
        | Self::Unmatched { at, .. }
        | Self::Unmade { at, .. }
        | Self::Misassigned { at, .. }
        | Self::InsertArity { at, .. }
        | Self::ValuesArity { at } = self
        {
            return *at;
        }
        None
    }

    /// What else there is to say of it than that it is refused, if there is more: what was wanted
    /// in its place, or is not there.
    #[must_use]
    pub fn more(&self) -> Option<String> {
        if let Self::Syntax { expected, .. } = self {
            return Some(format!("SQL has {expected} here."));
        }
        if let Self::NoColumns { .. } = self {
            return Some("No table of that name declares its columns.".to_owned());
        }
        if let Self::NotUnique { table, columns } = self {
            let columns = columns.join(", ");
            return Some(format!("The table \"{table}\" has none on ({columns})."));
        }
        None
    }

    /// It, where a column is sought as `qualifier` has it read.
    pub(crate) fn read_of(mut self, qualifier: Option<&Qualifier>) -> Self {
        if let Self::UnknownColumn { sought, .. } = &mut self {
            *sought = qualifier.map_or(Sought::Alone, |_| Sought::Qualified);
        }
        self
    }
}

/// A side of a join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flank {
    /// What is before `JOIN`.
    Left,
    /// What is after it.
    Right,
}

impl fmt::Display for Flank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Left => "left",
            Self::Right => "right",
        })
    }
}

/// A place that has a use for values of one type only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Position {
    /// `WHERE`
    Where,
    /// `ON` after a `JOIN`
    JoinOn,
    /// `HAVING`
    Having,
    /// `FILTER (WHERE …)`
    Filter,
    /// `WHEN` of a `CASE` that has no value of its own
    When,
    /// `AND`
    And,
    /// `OR`
    Or,
    /// `NOT`
    Not,
    /// `IS [NOT] TRUE | FALSE | UNKNOWN`, as that is written
    Is(&'static str),
    /// `LIMIT`
    Limit,
    /// `OFFSET`
    Offset,
    /// `GROUP BY`
    GroupBy,
    /// The values that an `UPDATE` sets
    Update,
    /// `VALUES`
    Values,
    /// `RETURNING`
    Returning,
    /// `PARTITION BY` or `ORDER BY` of a window
    Window,
    /// `DEFAULT`
    Default,
    /// `CHECK`
    Check,
    /// `GENERATED ALWAYS AS (…)`
    Generation,
    /// `USING` of an `ALTER COLUMN`
    Transform,
    /// A key of an index that is no column
    IndexKey,
    /// `WHERE` of an index
    IndexPredicate,
    /// `WHEN` of a trigger
    TriggerWhen,
}

impl Position {
    /// The type that it wants.
    const fn wanted(self) -> &'static str {
        if matches!(self, Self::Limit | Self::Offset) {
            "bigint"
        } else {
            "boolean"
        }
    }

    /// The clause that has a value there.
    fn holder(self) -> String {
        if self == Self::TriggerWhen {
            "WHEN".to_owned()
        } else {
            self.to_string()
        }
    }

    /// The clause that it is, where that is told of for something else than a type.
    fn clause(self) -> String {
        if self == Self::JoinOn {
            "JOIN conditions".to_owned()
        } else {
            self.to_string()
        }
    }

    /// One that is there, where it is called by all that are.
    fn one(self) -> String {
        self.to_string().trim_end_matches('s').to_owned()
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Where => "WHERE",
            Self::JoinOn => "JOIN/ON",
            Self::Having => "HAVING",
            Self::Filter => "FILTER",
            Self::When => "CASE/WHEN",
            Self::And => "AND",
            Self::Or => "OR",
            Self::Not => "NOT",
            Self::Is(written) => written,
            Self::Limit => "LIMIT",
            Self::Offset => "OFFSET",
            Self::GroupBy => "GROUP BY",
            Self::Update => "UPDATE",
            Self::Values => "VALUES",
            Self::Returning => "RETURNING",
            Self::Window => "window definitions",
            Self::Default => "DEFAULT expressions",
            Self::Check => "check constraints",
            Self::Generation => "column generation expressions",
            Self::Transform => "transform expressions",
            Self::IndexKey => "index expressions",
            Self::IndexPredicate => "index predicates",
            Self::TriggerWhen => "trigger WHEN conditions",
        })
    }
}

/// What an expression may not hold that is kept with a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unreadable {
    /// A query.
    Subquery,
    /// A column of a row that is not there yet.
    Column,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Subquery => "subquery",
            Self::Column => "column reference",
        })
    }
}

/// What values are among that are to be of one type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Among {
    /// What a `CASE` may come to.
    Case,
    /// The entries of an `ARRAY[…]`.
    Array,
    /// The arguments of `coalesce`.
    Coalesce,
    /// Those of `greatest`.
    Greatest,
    /// Those of `least`.
    Least,
    /// A column of `VALUES`.
    Values,
    /// A column of two queries that this operator is between.
    Queries(&'static str),
}

impl Among {
    /// The one of them that is another than what it is told of with, if there is one.
    fn part(self) -> String {
        if self == Self::Case {
            "CASE/WHEN".to_owned()
        } else {
            self.to_string()
        }
    }
}

impl fmt::Display for Among {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Case => "CASE",
            Self::Array => "ARRAY",
            Self::Coalesce => "COALESCE",
            Self::Greatest => "GREATEST",
            Self::Least => "LEAST",
            Self::Values => "VALUES",
            Self::Queries(operator) => operator,
        })
    }
}

/// How many columns a subquery returns that its place has no use for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Amiss {
    /// Not one, where it stands for a value.
    Several,
    /// More than are compared with them.
    Many,
    /// Fewer than are compared with them.
    Few,
}

impl fmt::Display for Amiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Several => "must return only one column",
            Self::Many => "has too many columns",
            Self::Few => "has too few columns",
        })
    }
}

/// How a statement says which column it means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sought {
    /// By its name alone.
    Alone,
    /// By the names of its table and its own.
    Qualified,
    /// By its name, where the table is known: what is written to, or declared.
    Within,
}

impl Sought {
    /// `column` of `table` as people are told of it.
    fn column(self, table: Option<&str>, column: &str) -> String {
        match (self, table) {
            (Self::Qualified, Some(table)) => format!("{table}.{column}"),
            (Self::Within, Some(table)) => format!("\"{column}\" of relation \"{table}\""),
            (Self::Alone, _) | (_, None) => format!("\"{column}\""),
        }
    }
}

/// A clause that may name what is selected by its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Clause {
    /// `ORDER BY`
    OrderBy,
    /// `GROUP BY`
    GroupBy,
    /// `DISTINCT ON`
    DistinctOn,
}

impl fmt::Display for Clause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OrderBy => "ORDER BY",
            Self::GroupBy => "GROUP BY",
            Self::DistinctOn => "DISTINCT ON",
        })
    }
}

/// What is wrong with how a query that `WITH RECURSIVE` names reads itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Misrecursion {
    /// It is not `first UNION [ALL] step`.
    Form,
    /// It does so before its step, where there are no rows yet.
    First,
    /// It does so more than once.
    Twice,
    /// It does so within a subquery of an expression.
    Subquery,
    /// It does so where a `LEFT JOIN` may find no row.
    OuterJoin,
    /// It does so within `INTERSECT`.
    Intersect,
    /// It does so within `EXCEPT`.
    Except,
    /// Its step makes one value of the rows.
    Aggregate,
    /// It is no query, but a change.
    Changes,
}

impl Misrecursion {
    /// What is wrong, of the query called `name`.
    fn of(self, name: &str) -> String {
        let within = match self {
            Self::Form => {
                return format!(
                    "recursive query \"{name}\" does not have the form non-recursive-term \
                     UNION [ALL] recursive-term"
                );
            }
            Self::Aggregate => {
                return "aggregate functions are not allowed in a recursive query's recursive term"
                    .to_owned();
            }
            Self::Changes => {
                return format!(
                    "recursive query \"{name}\" must not contain data-modifying statements"
                );
            }
            Self::First => "within its non-recursive term",
            Self::Twice => "more than once",
            Self::Subquery => "within a subquery",
            Self::OuterJoin => "within an outer join",
            Self::Intersect => "within INTERSECT",
            Self::Except => "within EXCEPT",
        };
        format!("recursive reference to query \"{name}\" must not appear {within}")
    }
}

/// What is wrong with how a sequence is said to count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Missteps {
    /// Each number is the one before.
    Nowhere,
    /// This end is no number of its type.
    Type(i64),
    /// The least is not less than the greatest.
    Ends {
        /// The least.
        least: i64,
        /// The greatest.
        most: i64,
    },
    /// The first is not between these.
    Start {
        /// The first.
        start: i64,
        /// The least.
        least: i64,
        /// The greatest.
        most: i64,
    },
}

impl fmt::Display for Missteps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nowhere => f.write_str("INCREMENT must not be zero"),
            Self::Type(end) => write!(f, "{end} is out of range for the data type of the sequence"),
            Self::Ends { least, most } => {
                write!(f, "MINVALUE ({least}) must be less than MAXVALUE ({most})")
            }
            Self::Start { start, least, .. } if start < least => {
                write!(
                    f,
                    "START value ({start}) cannot be less than MINVALUE ({least})"
                )
            }
            Self::Start { start, most, .. } => {
                write!(
                    f,
                    "START value ({start}) cannot be greater than MAXVALUE ({most})"
                )
            }
        }
    }
}

/// What is wrong with a window, or with where a window function is called.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Miswindow {
    /// The function is called without `OVER`, and is no other.
    NoOver(String),
    /// The function with `OVER` is neither a window function nor an aggregate.
    NoFunction(String),
    /// It is called where the rows are not all there yet, in this clause if it is known in which.
    Place(Option<Position>),
    /// It is called within another.
    Nested,
    /// It is called within an aggregate that is no window function itself.
    Summed,
    /// Another window has the name.
    Twice(String),
    /// It says anew how the rows are parted, which the window that it names does.
    Partition(String),
    /// It says anew in which order the rows are, which the window that it names does.
    Order(String),
    /// The window that it names has a frame.
    Framed(String),
    /// Its frame begins after the last row of the part.
    Endless,
    /// Its frame ends before the first row of the part.
    Beginningless,
    /// Its frame begins at the row and ends before it.
    Before,
    /// Its frame begins after the row and ends before that.
    Backwards,
    /// Its frame begins after the row, and nothing says that it does not end there.
    Passed,
    /// Its frame counts groups of peers, and there is no order.
    Groups,
    /// Its frame is so far from the value of a column, and it is ordered by none or by several.
    Range,
}

impl fmt::Display for Miswindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOver(name) => write!(f, "window function {name} requires an OVER clause"),
            Self::NoFunction(name) => write!(
                f,
                "OVER specified, but {name} is not a window function nor an aggregate function"
            ),
            Self::Place(None) => f.write_str("window functions are not allowed here"),
            Self::Place(Some(place)) => {
                write!(f, "window functions are not allowed in {}", place.clause())
            }
            Self::Nested => f.write_str("window function calls cannot be nested"),
            Self::Summed => {
                f.write_str("aggregate function calls cannot contain window function calls")
            }
            Self::Twice(name) => write!(f, "window \"{name}\" is already defined"),
            Self::Partition(name) => {
                write!(
                    f,
                    "cannot override PARTITION BY clause of window \"{name}\""
                )
            }
            Self::Order(name) => {
                write!(f, "cannot override ORDER BY clause of window \"{name}\"")
            }
            Self::Framed(name) => {
                write!(
                    f,
                    "cannot copy window \"{name}\" because it has a frame clause"
                )
            }
            Self::Endless => f.write_str("frame start cannot be UNBOUNDED FOLLOWING"),
            Self::Beginningless => f.write_str("frame end cannot be UNBOUNDED PRECEDING"),
            Self::Before => {
                f.write_str("frame starting from current row cannot have preceding rows")
            }
            Self::Backwards => {
                f.write_str("frame starting from following row cannot have preceding rows")
            }
            Self::Passed => {
                f.write_str("frame starting from following row cannot end with current row")
            }
            Self::Groups => f.write_str("GROUPS mode requires an ORDER BY clause"),
            Self::Range => f.write_str(
                "RANGE with offset PRECEDING/FOLLOWING requires exactly one ORDER BY column",
            ),
        }
    }
}

/// A kind of SQL construct that is not lowered yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Construct {
    /// A statement other than a query.
    Statement,
    /// A `WITH` that changes a table, other than before a whole statement.
    With,
    /// What stands for a query and is none.
    QueryBody,
    /// A `RIGHT`, `FULL` or `NATURAL` join, or one of a graph table.
    Join,
    /// A `FROM` item other than a plain table name, `GRAPH_TABLE` or rows in parentheses, which
    /// no change can be of.
    TableFactor,
    /// A clause outside `SELECT … FROM … WHERE … GROUP BY … ORDER BY … LIMIT … OFFSET`.
    Clause,
    /// A subquery.
    Subquery,
    /// An expression form.
    Expression,
    /// A function.
    Function,
    /// A window (`OVER`).
    Window,
    /// A literal form.
    Literal,
    /// A table or column constraint, or something said of one, that is not given a meaning.
    Constraint,
    /// A primary key on an edge table, whose edges are identified by their `id`.
    EdgeKey,
    /// What a `GRANT` is of, when it is no privilege on the rows of tables.
    Privilege,
    /// A view of a query with parameters, or that takes numbers or locks.
    View,
    /// A type that is not enumerated.
    Type,
    /// `CREATE POLICY`, as a `GRANT` says itself which rows it is on.
    Policy,
    /// A trigger of anything but each row before it is written, or what one cannot do.
    Trigger,
}

impl fmt::Display for Construct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Statement => "this statement",
            Self::With => "WITH",
            Self::QueryBody => "this query body",
            Self::Join => "a join",
            Self::TableFactor => "this FROM item",
            Self::Clause => "this clause",
            Self::Subquery => "a subquery",
            Self::Expression => "this expression",
            Self::Function => "this function",
            Self::Window => "a window function",
            Self::Literal => "this literal",
            Self::Constraint => "this constraint",
            Self::EdgeKey => "a primary key on an edge table",
            Self::Privilege => {
                "a grant of anything but SELECT, INSERT, UPDATE and DELETE on tables"
            }
            Self::View => "a view that asks for what differs from one client to the next",
            Self::Type => "a type that is no ENUM",
            Self::Policy => "a policy, for which there is GRANT … ON table WHERE condition TO …,",
            Self::Trigger => "a trigger that does this",
        })
    }
}

/// What stands for the end of a text, where something else was expected.
pub(crate) const END: &str = "the end";

/// Where in the text something else was `found`.
fn near(found: &str) -> String {
    if found == END {
        "at end of input".to_owned()
    } else {
        format!("at or near \"{found}\"")
    }
}

/// The type `left` and the space after it, where there is one before an operator.
fn before(left: Option<&str>) -> String {
    left.map(|left| format!("{left} ")).unwrap_or_default()
}

/// What is wrong with the declaration of a function.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Misroutine {
    /// It does not say what it does.
    NoBody,
    /// It does not say which language that is in.
    NoLanguage,
    /// One of its steps returns something, and does not say to what.
    NoDestination,
    /// It says something twice.
    Twice,
    /// It takes two values of this name.
    Named(String),
    /// It needs a value after one that it does not.
    Needed,
    /// What it takes of the type `declared` is by default something of the type `of`.
    Defaulted {
        /// The name of the type that it takes.
        declared: String,
        /// That of the default.
        of: String,
    },
    /// It is written in a language of this name, which there is none of.
    Language(String),
    /// What it does gives `of`, or not one column if that is `None`, and it says that it returns
    /// `declared`.
    Returned {
        /// The name of the type that it says.
        declared: String,
        /// That of what it gives.
        of: Option<String>,
    },
    /// Its steps are not in a text (`AS '…'`).
    Inline,
    /// It gives a value to a variable of this name, which there is none of.
    NoVariable(String),
    /// It asks for the type of a variable of this name (`name%TYPE`), which there is none of.
    NoSuch(String),
    /// It gives one to, or reads, a column of the variable `record` that the rows of its table have none of.
    NoField {
        /// What it is called.
        record: String,
        /// The column.
        field: String,
    },
    /// It gives one to this variable, which is `CONSTANT`.
    Constant(String),
    /// A block declares two variables of this name.
    Redeclared(String),
    /// It does not say what this variable is at first, which is `NOT NULL`.
    Unset(String),
    /// `EXIT` or `CONTINUE`, which this is, is in no loop.
    NoLoop(&'static str),
    /// What is to have each row that a loop goes through is no variable.
    NoRow,
    /// It goes to what has this name, and is in nothing that does.
    NoLabel(String),
    /// It goes on with the next turn of a block, of this name, which has none.
    NoTurns(String),
    /// What `END` says the name `said` of is called `label`, if anything.
    EndLabel {
        /// What it is called where it begins.
        label: Option<String>,
        /// What it is called where it ends.
        said: String,
    },
    /// The rows that it gives are not those of `declared`.
    Row {
        /// The name of the type that it says.
        declared: String,
        /// What they are instead.
        why: Misrow,
    },
    /// The rows that one of its steps gives are not those that it says.
    Given {
        /// The step.
        by: Giver,
        /// What they are instead.
        why: Misgiven,
    },
    /// A step gives rows, and the function is not one that gives any number of them.
    NoSet(Giver),
    /// What gives nothing returns a value.
    Void,
    /// `RETURN` says what the function comes to, which gives rows by other steps.
    Set,
    /// `RETURN NEXT` says what it gives, which is what the columns of the function are then.
    Told,
    /// A step gives a value where the function gives rows of several.
    NoComposite,
    /// Neither `RETURNS` nor `OUT` says what it gives.
    NoResult,
    /// What it returns is not of this type, which is that of what is `OUT`.
    Result(String),
    /// A step returns a value, and what is `OUT` is what it comes to.
    Out,
    /// A procedure returns a value.
    Returning,
    /// Something is said of a procedure that only a function has.
    Attribute,
    /// What a procedure gives for this name of its own has no variable to go to.
    Unwritable(String),
    /// What a procedure is given is asked of a table.
    Asking,
    /// Its last statement gives nothing, and it says that it returns `declared`.
    Final {
        /// The name of the type that it says.
        declared: String,
    },
}

/// What there is of the name of what is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Miscall {
    /// No procedure that takes values of these types.
    NoProcedure,
    /// A procedure, and a function is called.
    Procedure,
    /// A function, and a procedure is called.
    Function,
}

impl Miscall {
    /// It of what is called `name` for values of the types `of`.
    fn of(self, name: &str, of: &str) -> String {
        match self {
            Self::NoProcedure => format!("procedure {name}({of}) does not exist"),
            Self::Procedure => format!("{name}({of}) is a procedure"),
            Self::Function => format!("{name}({of}) is not a procedure"),
        }
    }
}

/// The step of a function that gives rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Giver {
    /// `RETURN`
    Return,
    /// `RETURN NEXT`
    Next,
    /// `RETURN QUERY`
    Query,
}

/// What is wrong with the rows that a step of a function gives.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Misgiven {
    /// They have another number of columns.
    Count {
        /// How many they have.
        given: usize,
        /// How many they are to have.
        wanted: usize,
    },
    /// A column has values of another type.
    Column {
        /// What the function calls it: nothing if it does not.
        name: String,
        /// Its place, from 1.
        place: usize,
        /// The name of the type that it is to be of.
        declared: String,
        /// That of the type that it is of.
        of: String,
    },
}

impl fmt::Display for Misgiven {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count { given, wanted } => write!(
                f,
                "Number of returned columns ({given}) does not match expected column count \
                 ({wanted})."
            ),
            Self::Column {
                name,
                place,
                declared,
                of,
            } => write!(
                f,
                "Returned type {of} does not match expected type {declared} in column \"{name}\" \
                 (position {place})."
            ),
        }
    }
}

/// What is wrong with a trigger.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mistrigger {
    /// It names an event twice.
    Twice,
    /// It is to be of the view of this name.
    OnView(String),
    /// The function of this name that it calls is not one of triggers.
    Other(String),
    /// Something else calls one.
    Called,
    /// The function of triggers is a query.
    Query,
    /// The function of triggers takes values.
    Takes,
    /// Its condition reads the `record` that there is none of on this `event`.
    Absent {
        /// What is done to the rows.
        event: TriggerEvent,
        /// What there is not then.
        record: Version,
    },
    /// Its condition reads a row, where it is called for none.
    AbsentAtAll,
    /// It names a row by something else than `OLD` and `NEW`.
    NoRowNamed,
    /// It names the table of all rows that are this twice.
    TableTwice(Version),
    /// It names a table of all rows before there is one.
    TableBefore,
    /// It names a table of rows that there are none of on its event.
    TableAbsent(Version),
    /// It names a table of all rows that several events are done to.
    TableOfSeveral,
    /// It names a table of all rows where it is about some columns.
    TableOfColumns,
    /// It names both of those tables the same.
    TablesAlike,
    /// The `record` has no column called `field`.
    NoField {
        /// The row.
        record: Version,
        /// The name.
        field: String,
    },
}

impl fmt::Display for Mistrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Twice => f.write_str("duplicate trigger events specified"),
            Self::OnView(name) => write!(f, "\"{name}\" is a view"),
            Self::Other(name) => write!(f, "function {name} must return type trigger"),
            Self::Called => f.write_str("trigger functions can only be called as triggers"),
            Self::Query => f.write_str("SQL functions cannot return type trigger"),
            Self::Takes => f.write_str("trigger functions cannot have declared arguments"),
            Self::Absent { event, record } => write!(
                f,
                "{} trigger's WHEN condition cannot reference {} values",
                event.name(),
                record.name().to_ascii_uppercase()
            ),
            Self::AbsentAtAll => {
                f.write_str("statement trigger's WHEN condition cannot reference column values")
            }
            Self::NoRowNamed => {
                f.write_str("ROW variable naming in the REFERENCING clause is not supported")
            }
            Self::TableTwice(version) => {
                let version = version.name().to_ascii_uppercase();
                write!(f, "{version} TABLE cannot be specified multiple times")
            }
            Self::TableBefore => {
                f.write_str("transition table name can only be specified for an AFTER trigger")
            }
            Self::TableAbsent(Version::Old) => {
                f.write_str("OLD TABLE can only be specified for a DELETE or UPDATE trigger")
            }
            Self::TableAbsent(Version::New) => {
                f.write_str("NEW TABLE can only be specified for an INSERT or UPDATE trigger")
            }
            Self::TableOfSeveral => f.write_str(
                "transition tables cannot be specified for triggers with more than one event",
            ),
            Self::TableOfColumns => {
                f.write_str("transition tables cannot be specified for triggers with column lists")
            }
            Self::TablesAlike => {
                f.write_str("OLD TABLE name and NEW TABLE name cannot be the same")
            }
            Self::NoField { record, field } => {
                write!(f, "record \"{}\" has no field \"{field}\"", record.name())
            }
        }
    }
}

/// What is wrong with the rows that a function gives.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Misrow {
    /// They have too many columns.
    Many,
    /// They have too few.
    Few,
    /// A column has values of another type.
    Column {
        /// Its place, from 1.
        place: usize,
        /// The name of the type that it is to be of.
        declared: String,
        /// That of the type that it is of.
        of: String,
    },
}

impl fmt::Display for Misroutine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBody => f.write_str("no function body specified"),
            Self::NoLanguage => f.write_str("no language specified"),
            Self::NoDestination => f.write_str("query has no destination for result data"),
            Self::Defaulted { declared, of } => {
                write!(
                    f,
                    "argument of DEFAULT must be type {declared}, not type {of}"
                )
            }
            Self::Twice => f.write_str("conflicting or redundant options"),
            Self::Named(name) => write!(f, "parameter name \"{name}\" used more than once"),
            Self::Needed => f.write_str(
                "input parameters after one with a default value must also have defaults",
            ),
            Self::Language(name) => write!(f, "language \"{name}\" does not exist"),
            Self::Inline => f.write_str("inline SQL function body only valid for language SQL"),
            Self::NoVariable(name) => write!(f, "\"{name}\" is not a known variable"),
            Self::NoSuch(name) => write!(f, "variable \"{name}\" does not exist"),
            Self::NoField { record, field } => {
                write!(f, "record \"{record}\" has no field \"{field}\"")
            }
            Self::Constant(name) => write!(f, "variable \"{name}\" is declared CONSTANT"),
            Self::Redeclared(name) => write!(f, "duplicate declaration at or near \"{name}\""),
            Self::Unset(name) => write!(
                f,
                "variable \"{name}\" must have a default value, since it's declared NOT NULL"
            ),
            Self::NoLoop("exit") => {
                f.write_str("EXIT cannot be used outside a loop, unless it has a label")
            }
            Self::NoLoop(_) => f.write_str("CONTINUE cannot be used outside a loop"),
            Self::NoRow => f.write_str(
                "loop variable of loop over rows must be a record variable or list of scalar \
                 variables",
            ),
            Self::NoLabel(name) => write!(
                f,
                "there is no label \"{name}\" attached to any block or loop enclosing this \
                 statement"
            ),
            Self::NoTurns(name) => {
                write!(f, "block label \"{name}\" cannot be used in CONTINUE")
            }
            Self::EndLabel { label: None, said } => {
                write!(f, "end label \"{said}\" specified for unlabeled block")
            }
            Self::EndLabel {
                label: Some(label),
                said,
            } => write!(
                f,
                "end label \"{said}\" differs from block's label \"{label}\""
            ),
            Self::Returned { declared, .. }
            | Self::Row { declared, .. }
            | Self::Final { declared } => write!(
                f,
                "return type mismatch in function declared to return {declared}"
            ),
            Self::Given { by, .. } => f.write_str(match by {
                Giver::Query => "structure of query does not match function result type",
                Giver::Next => "wrong record type supplied in RETURN NEXT",
                Giver::Return => "returned record type does not match expected record type",
            }),
            Self::NoSet(Giver::Query) => {
                f.write_str("cannot use RETURN QUERY in a non-SETOF function")
            }
            Self::NoSet(_) => f.write_str("cannot use RETURN NEXT in a non-SETOF function"),
            Self::Void => f.write_str("RETURN cannot have a parameter in function returning void"),
            Self::Set => f.write_str("RETURN cannot have a parameter in function returning set"),
            Self::Told => {
                f.write_str("RETURN NEXT cannot have a parameter in function with OUT parameters")
            }
            Self::NoComposite => f.write_str(
                "cannot return non-composite value from function returning composite type",
            ),
            Self::NoResult => f.write_str("function result type must be specified"),
            Self::Result(of) => write!(
                f,
                "function result type must be {of} because of OUT parameters"
            ),
            Self::Out => {
                f.write_str("RETURN cannot have a parameter in function with OUT parameters")
            }
            Self::Returning => f.write_str("RETURN cannot have a parameter in a procedure"),
            Self::Attribute => f.write_str("invalid attribute in procedure definition"),
            Self::Unwritable(name) => write!(
                f,
                "procedure parameter \"{name}\" is an output parameter but corresponding argument \
                 is not writable"
            ),
            Self::Asking => f.write_str("cannot use subquery in CALL argument"),
        }
    }
}

/// What is wrong with a row of `values` values for `columns` columns.
const fn arity(columns: usize, values: usize) -> &'static str {
    if values > columns {
        "INSERT has more expressions than target columns"
    } else {
        "INSERT has more target columns than expressions"
    }
}

/// What is wrong where `FROM` has no table called `name`, but maybe one that it calls `alias`.
fn no_table(name: &str, alias: Option<&str>) -> String {
    if alias.is_some() {
        format!("invalid reference to FROM-clause entry for table \"{name}\"")
    } else {
        format!("missing FROM-clause entry for table \"{name}\"")
    }
}

/// What is wrong where there is no schema called `name`, or none at all.
fn no_schema(name: Option<&str>) -> String {
    name.map_or_else(
        || "no schema has been selected to create in".to_owned(),
        |name| format!("schema \"{name}\" does not exist"),
    )
}
