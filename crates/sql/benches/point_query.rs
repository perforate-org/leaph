//! What one point read costs before it runs: parsing, lowering and planning.
//!
//! The same read is measured three ways: as SQL through this crate, as SQL lowered only, and as
//! GQL through `leaph-gql` and the planner, so the cost SQL adds is the difference. A one-hop
//! `GRAPH_TABLE` read is measured the same way against the GQL it holds.

#![expect(
    clippy::expect_used,
    reason = "a benchmark whose setup fails has nothing to measure"
)]

use criterion::{Criterion, criterion_group, criterion_main};
use leaph_gql::ast::Statement;
use leaph_gql::type_check::NoSchema;
use std::hint::black_box;

const SQL: &str = "SELECT name, age FROM person WHERE email = $1";
const GQL: &str =
    "MATCH (person:person) WHERE person.email = $1 RETURN person.name AS name, person.age AS age";
const GRAPH_SQL: &str = "SELECT t.friend FROM GRAPH_TABLE (MATCH (a:person)-[:knows]->(b:person) \
     WHERE a.email = $1 COLUMNS (b.name AS friend)) AS t";
const GRAPH_GQL: &str =
    "MATCH (a:person)-[:knows]->(b:person) WHERE a.email = $1 RETURN b.name AS friend";

fn gql_statement(text: &str) -> Statement {
    let program = leaph_gql::parser::parse(text).expect("the GQL text parses");
    let body = program
        .transaction_activity
        .and_then(|activity| activity.body)
        .expect("the GQL text has a body");
    body.first
}

fn point_query(c: &mut Criterion) {
    let mut group = c.benchmark_group("point_query");
    group.bench_function("sql_plan", |b| {
        b.iter(|| leaph_sql::plan(black_box(SQL), &NoSchema, None).expect("plans"));
    });
    group.bench_function("sql_lower", |b| {
        b.iter(|| leaph_sql::to_gql(black_box(SQL), &NoSchema).expect("lowers"));
    });
    group.bench_function("gql_plan", |b| {
        b.iter(|| {
            let statement = gql_statement(black_box(GQL));
            leaph_gql_planner::build_statement_plan(&statement, None).expect("plans")
        });
    });
    group.bench_function("graph_table_sql_plan", |b| {
        b.iter(|| leaph_sql::plan(black_box(GRAPH_SQL), &NoSchema, None).expect("plans"));
    });
    group.bench_function("graph_table_gql_plan", |b| {
        b.iter(|| {
            let statement = gql_statement(black_box(GRAPH_GQL));
            leaph_gql_planner::build_statement_plan(&statement, None).expect("plans")
        });
    });
    group.finish();
}

criterion_group!(benches, point_query);
criterion_main!(benches);
