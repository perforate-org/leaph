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
//! What is lowered so far: one `SELECT` over at most one label (`graph.label` names the graph),
//! with `WHERE`, `DISTINCT`, `GROUP BY` over selected expressions, the aggregates `count`, `sum`,
//! `avg`, `min` and `max`, `ORDER BY`, `LIMIT` and `OFFSET`. Everything else is refused with
//! [`SqlError::Unsupported`] rather than planned with a meaning SQL does not give it.

mod error;
mod lower;

pub use error::{Construct, SqlError};

use leaph_gql::ast::Statement;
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
    let statements = Parser::parse_sql(&PostgreSqlDialect {}, sql)?;
    match statements.as_slice() {
        [statement] => lower::statement(statement, schema),
        others => Err(SqlError::StatementCount {
            found: others.len(),
        }),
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
