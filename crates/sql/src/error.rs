//! Why a SQL statement could not be planned.

use std::fmt;

use leaph_gql_planner::PlannerError;

/// A SQL statement that could not be lowered or planned.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SqlError {
    /// The text is not SQL.
    #[error("SQL syntax error at {at}: expected {expected}, found {found}")]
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
    /// A query that `WITH RECURSIVE` names and that reads itself in a way no rows come of.
    #[error("recursive query \"{name}\" (at {at}) {why}")]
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
    #[error("type \"{0}\" does not exist")]
    NoType(String),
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
    #[error("{why} (at {at})")]
    Window {
        /// Where it begins.
        at: Location,
        /// What is wrong with it.
        why: Miswindow,
    },
    /// A window that `OVER` or another window names and no `WINDOW` clause does.
    #[error("window \"{0}\" does not exist")]
    NoWindow(String),
    /// A column the table's label does not declare.
    #[error("table {table} has no column {column}")]
    UnknownColumn {
        /// The table, as the query names it.
        table: String,
        /// The column, as the query names it.
        column: String,
    },
    /// An unqualified column that more than one table in scope can have.
    #[error("column {0} is ambiguous: qualify it with its table")]
    AmbiguousColumn(String),
    /// A name the catalog holds in more than one spelling that differ only in case.
    #[error("{0} names more than one label or column that differ only in case: quote it")]
    AmbiguousName(String),
    /// Two tables in `FROM` read by the same name.
    #[error("table name {0} is given more than once in FROM: give one an alias")]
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
    #[error("there is no unique constraint on ({}) of {table}", .columns.join(", "))]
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
    #[error("a row for {columns} columns has {values} values")]
    InsertArity {
        /// How many columns are named, or the label declares.
        columns: usize,
        /// How many values the row holds.
        values: usize,
    },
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
    /// Two declared columns of one table whose names differ at most in case.
    #[error("column {0} is declared more than once")]
    RedeclaredColumn(String),
    /// A schema change aimed at a table the graph type does not declare.
    #[error("no table {0} is declared")]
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
    /// A column or table qualifier with no table to read it from.
    #[error("no table in scope provides {name}")]
    NoTable {
        /// The name that needed a table.
        name: String,
    },
    /// A change aimed at a table in which PostgreSQL tells of its own.
    #[error("{0} is a system table, which no statement changes")]
    SystemTable(String),
    /// A statement that reads the tables of the system, or calls a function of them, and also
    /// others.
    #[error("a statement reads either the system tables or others, and this one reads both")]
    MixedSources,
    /// `*` over a table whose label declares no columns.
    #[error("table {table} declares no columns, so {table}.* has nothing to expand to")]
    NoColumns {
        /// The table, as the query names it.
        table: String,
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
    #[error("{0} must appear in GROUP BY or be used in an aggregate function")]
    UngroupedColumn(String),
    /// `GROUPING` of what the rows are not grouped by.
    #[error("the arguments of GROUPING must be what GROUP BY of the same query names")]
    Grouping,
    /// An `ORDER BY` or `GROUP BY` position past the end of the select list.
    #[error("position {0} is not in the select list")]
    Position(String),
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
    /// It does so within `INTERSECT`, or in what `EXCEPT` takes away.
    SetOperation,
    /// Its step makes one value of the rows.
    Aggregate,
    /// It is no query, but a change.
    Changes,
}

impl fmt::Display for Misrecursion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Form => "does not have the form non-recursive-term UNION [ALL] recursive-term",
            Self::First => "must not read itself within its non-recursive term",
            Self::Twice => "must not read itself more than once",
            Self::Subquery => "must not read itself within a subquery",
            Self::OuterJoin => "must not read itself within an outer join",
            Self::SetOperation => "must not read itself within INTERSECT or EXCEPT",
            Self::Aggregate => "must not have an aggregate function in its recursive term",
            Self::Changes => "must not contain data-modifying statements",
        })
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
    /// It is called where the rows are not all there yet: in `WHERE`, `GROUP BY` or `HAVING`, or
    /// in the condition of a join.
    Place,
    /// It is called within another.
    Nested,
    /// Another window has the name.
    Twice(String),
    /// It says anew how the rows are parted, which the window that it names does.
    Partition(String),
    /// It says anew in which order the rows are, which the window that it names does.
    Order(String),
    /// The window that it names has a frame.
    Framed(String),
    /// Its frame begins after the last row of the part, or ends before the first.
    Unbounded,
    /// Its frame begins after it ends.
    Backwards,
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
            Self::Place => f.write_str("window functions are not allowed here"),
            Self::Nested => f.write_str("window function calls cannot be nested"),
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
            Self::Unbounded => f.write_str(
                "a frame cannot start at UNBOUNDED FOLLOWING or end at UNBOUNDED PRECEDING",
            ),
            Self::Backwards => f.write_str("a frame cannot start after the row that it ends at"),
            Self::Groups => f.write_str("GROUPS mode requires an ORDER BY clause"),
            Self::Range => f.write_str(
                "RANGE with offset PRECEDING/FOLLOWING requires exactly one ORDER BY column",
            ),
        }
    }
}

/// A place in SQL text: a 1-based line and a 1-based column counted in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct Location {
    /// The line, from 1.
    line: u32,
    /// The column in characters, from 1.
    column: u32,
}

impl Location {
    /// The start of the text.
    pub(crate) const START: Self = Self { line: 1, column: 1 };

    /// The line, from 1.
    #[must_use]
    pub fn line(self) -> u32 {
        self.line
    }

    /// The column in characters, from 1.
    #[must_use]
    pub fn column(self) -> u32 {
        self.column
    }

    /// The location after `c`.
    pub(crate) fn after(self, c: char) -> Self {
        if c == '\n' {
            Self {
                line: self.line.saturating_add(1),
                column: 1,
            }
        } else {
            Self {
                line: self.line,
                column: self.column.saturating_add(1),
            }
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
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
        })
    }
}

/// What is wrong where there is no schema called `name`, or none at all.
fn no_schema(name: Option<&str>) -> String {
    name.map_or_else(
        || "no schema has been selected to create in".to_owned(),
        |name| format!("schema \"{name}\" does not exist"),
    )
}
