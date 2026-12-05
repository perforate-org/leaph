//! SQL front end for the leaph planner.
//!
//! SQL and GQL are equal entry points to the same data: a vertex label reads as a table whose
//! columns are the label's properties. This crate parses SQL with `sqlparser`, lowers it to the
//! GQL AST of [`leaph_gql`], and hands that to [`leaph_gql_planner`], so both languages share one
//! planner and every host executes one kind of plan.
//!
//! The host describes its labels through [`PropertySchema`], the same trait the GQL type checker
//! reads.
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
//! `GRAPH_TABLE ( [graph [,]] MATCH … COLUMNS ( … ) )`; with `WHERE`, `DISTINCT`, `GROUP BY`
//! over selected expressions, `HAVING`, the aggregates `count`, `sum`, `avg`, `min` and `max`,
//! `ORDER BY`, `LIMIT` and `OFFSET`; and `INSERT … VALUES`, `UPDATE` and `DELETE` on one vertex
//! label. Everything else is refused with
//! [`SqlError::Unsupported`] rather than planned with a meaning SQL does not give it.
//!
//! Joined tables bind in order, one `MATCH` each (`OPTIONAL MATCH` for a `LEFT JOIN`), and each
//! condition of `ON` and `WHERE` is checked by the first `MATCH` that has bound every table it
//! reads, since the planner plans each `MATCH` on its own.

mod error;
mod graph_table;
mod lower;

pub use error::{Construct, SqlError};

use graph_table::GraphTables;
use leaph_gql::ast::{GqlProgram, Statement, StatementBlock, TransactionActivity};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::PhysicalPlan;
use leaph_gql_planner::stats::GraphStats;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

/// Lowers one SQL statement to the GQL statement that means the same.
///
/// # Errors
///
/// [`SqlError::Syntax`] when `sql` does not parse, [`SqlError::StatementCount`] when it holds
/// other than one statement, and the lowering errors of [`SqlError`] for statements that parse
/// but cannot be lowered.
pub fn to_gql(sql: &str, schema: &dyn PropertySchema) -> Result<Statement, SqlError> {
    let dialect = PostgreSqlDialect {};
    let (tokens, graph_tables) = GraphTables::cut(&dialect, sql)?;
    let statements = Parser::new(&dialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()?;
    match statements.as_slice() {
        [statement] => lower::statement(statement, schema, &graph_tables),
        others => Err(SqlError::StatementCount {
            found: others.len(),
        }),
    }
}

/// Lowers one SQL statement to a GQL program holding the statement, for a host whose GQL
/// pipeline (authorization, validation, planning, execution) starts from a parsed program.
///
/// # Errors
///
/// Every error of [`to_gql`].
pub fn to_program(sql: &str, schema: &dyn PropertySchema) -> Result<GqlProgram, SqlError> {
    let statement = to_gql(sql, schema)?;
    Ok(GqlProgram {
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
    })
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
