//! SQL front end for the leaph planner.
//!
//! SQL and GQL are equal entry points to the same data: a vertex label reads as a table whose
//! columns are the label's properties, and an edge label the graph type declares reads as a
//! table of its edges. A declared vertex table also has the column `id`, and an edge table has
//! `id`, `src` and `dst`, where `src` and `dst` are the `id` of the edge's endpoints; all three
//! are `ELEMENT_ID`s, kept by the database, so they are read and never written. A vertex label
//! with no declared columns reads `id` as a property, like any other column. This crate parses SQL (PostgreSQL's syntax, cut down to
//! what it lowers), lowers it to the GQL AST of [`leaph_gql`], and hands that to
//! [`leaph_gql_planner`], so both languages share one planner and every host executes one kind
//! of plan.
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
//! What is lowered so far: one `SELECT` over labels (`graph.label` names the graph) joined by
//! commas, `CROSS JOIN`, `[INNER] JOIN … ON` and `LEFT [OUTER] JOIN … ON`, or over one
//! `GRAPH_TABLE ( [graph [,]] MATCH … [SEARCH …] COLUMNS ( … ) )`, whose Gleaph `SEARCH` ranks
//! the matches by a vector index, or a vector and a text index fused, as it does in GQL; with `WHERE`, `DISTINCT`, `GROUP BY`
//! over selected expressions, `HAVING`, the aggregates `count`, `sum`, `avg`, `min` and `max`,
//! `ORDER BY`, `LIMIT` and `OFFSET`; `CASE`, `CAST`, `LIKE` (with the `cypher` feature) and
//! `EXISTS`, `IN` and scalar subqueries; and `INSERT … VALUES`, `UPDATE` and `DELETE` on one
//! vertex label, where `DELETE` takes the label off and deletes only a vertex left with none, or
//! on one edge label, where `INSERT` names each edge's endpoints in `src` and `dst` by the key
//! of their label ([`PropertySchema::node_key`]) or else by their `id`, and fails unless every
//! row's endpoints exist.
//! `CREATE TABLE`, `CREATE EDGE TABLE`, `ALTER TABLE … ADD | DROP COLUMN` and `DROP TABLE` lower
//! to a [`schema::SchemaChange`] for the host to apply (see [`lower`]).
//! Everything else is refused with
//! [`SqlError::Unsupported`] rather than planned with a meaning SQL does not give it.
//!
//! Joined tables bind in order, one `MATCH` each (`OPTIONAL MATCH` for a `LEFT JOIN`), and each
//! condition of `ON` and `WHERE` is checked by the first `MATCH` that has bound every table it
//! reads, since the planner plans each `MATCH` on its own.

mod error;
mod lower;
pub mod schema;
mod syntax;

pub use error::{Construct, Location, SqlError};

use leaph_gql::ast::{GqlProgram, Statement, StatementBlock, TransactionActivity};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::PhysicalPlan;
use leaph_gql_planner::stats::GraphStats;

/// What one SQL statement does.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Lowered {
    /// Reads or writes data: the GQL statement that does the same.
    Gql(Statement),
    /// Changes the schema.
    Schema(schema::SchemaChange),
}

/// Lowers one SQL statement: a query or a change to data to the GQL statement that means the
/// same, and DDL to the change it makes to the schema.
///
/// # Errors
///
/// [`SqlError::Syntax`] when `sql` does not parse, [`SqlError::StatementCount`] when it holds
/// other than one statement, and the lowering errors of [`SqlError`] for statements that parse
/// but cannot be lowered.
pub fn lower(sql: &str, schema: &dyn PropertySchema) -> Result<Lowered, SqlError> {
    let statements = syntax::statements(sql)?;
    let found = statements.len();
    let Ok([statement]) = <[_; 1]>::try_from(statements) else {
        return Err(SqlError::StatementCount { found });
    };
    match lower::schema_change(&statement, schema)? {
        Some(change) => Ok(Lowered::Schema(change)),
        None => lower::statement(&statement, schema).map(Lowered::Gql),
    }
}

/// Lowers one SQL statement that reads or writes data to the GQL statement that means the same.
///
/// # Errors
///
/// Every error of [`lower`], and [`SqlError::SchemaStatement`] for a statement that changes the
/// schema.
pub fn to_gql(sql: &str, schema: &dyn PropertySchema) -> Result<Statement, SqlError> {
    match lower(sql, schema)? {
        Lowered::Gql(statement) => Ok(statement),
        Lowered::Schema(_) => Err(SqlError::SchemaStatement),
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
