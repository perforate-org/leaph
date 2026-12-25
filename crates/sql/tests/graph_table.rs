//! `GRAPH_TABLE` plans the same as the GQL pattern it holds.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers fail the test that calls them by panicking"
)]

use leaph_gql::ast::Statement;
use leaph_gql::type_check::NoSchema;
use leaph_gql_planner::{PhysicalPlan, build_statement_plan_with_schema, explain_plan};
use leaph_sql::SqlError;

fn gql_plan(gql: &str) -> PhysicalPlan {
    let program = leaph_gql::parser::parse(gql).unwrap();
    let statement: Statement = program.transaction_activity.unwrap().body.unwrap().first;
    build_statement_plan_with_schema(&statement, None, &NoSchema).unwrap()
}

/// `sql` plans exactly as `gql` does.
fn same_plan(sql: &str, gql: &str) {
    let from_sql = leaph_sql::plan(sql, &NoSchema, None).unwrap();
    assert_eq!(
        explain_plan(&from_sql),
        explain_plan(&gql_plan(gql)),
        "{sql}"
    );
}

fn refused(sql: &str) -> SqlError {
    leaph_sql::plan(sql, &NoSchema, None).unwrap_err()
}

#[test]
fn pattern_columns_filter_and_grouping() {
    same_plan(
        "SELECT t.who, count(*) AS friends \
         FROM GRAPH_TABLE (social MATCH (a:person)-[:knows]->(b:person) WHERE a.age > 30 \
                           COLUMNS (a.name AS who, b.city)) AS t \
         WHERE t.city = 'Tokyo' GROUP BY t.who ORDER BY friends DESC LIMIT 10",
        "USE social MATCH (a:person)-[:knows]->(b:person) WHERE (a.age > 30) AND (b.city = 'Tokyo') \
         RETURN a.name AS who, count(*) AS friends GROUP BY a.name ORDER BY friends DESC LIMIT 10",
    );
}

#[test]
fn comma_form_default_graph_and_star() {
    same_plan(
        "SELECT * FROM graph_table (MATCH (n:person) COLUMNS (n.name, n))",
        "MATCH (n:person) RETURN n.name AS name, n AS n",
    );
    same_plan(
        "SELECT g.name FROM GRAPH_TABLE (social, MATCH (n:person) COLUMNS (n.name)) g",
        "USE social MATCH (n:person) RETURN n.name AS name",
    );
}

#[test]
fn only_outer_filter() {
    same_plan(
        "SELECT name FROM GRAPH_TABLE (MATCH (n:person) COLUMNS (n.name, n.age AS years)) \
         WHERE years >= 20",
        "MATCH (n:person) WHERE n.age >= 20 RETURN n.name AS name",
    );
}

#[test]
fn search_ranks_the_matches() {
    same_plan(
        "SELECT document_id, title, similarity \
         FROM GRAPH_TABLE (knowledge \
           MATCH (t IS Team WHERE t.name = 'Platform')<-[IS BELONGS_TO]-(p IS Person) \
                 -[IS OWNS]->(d IS Document WHERE d.is_public = TRUE) \
           SEARCH d IN (VECTOR INDEX document_embedding FOR $query LIMIT 5) SCORE AS similarity \
           COLUMNS (ELEMENT_ID(d) AS document_id, d.title AS title, similarity)) \
         ORDER BY similarity DESC",
        "USE knowledge \
         MATCH (t IS Team WHERE t.name = 'Platform')<-[IS BELONGS_TO]-(p IS Person) \
               -[IS OWNS]->(d IS Document WHERE d.is_public = TRUE) \
         SEARCH d IN (VECTOR INDEX document_embedding FOR $query LIMIT 5) SCORE AS similarity \
         RETURN ELEMENT_ID(d) AS document_id, d.title AS title, similarity \
         ORDER BY similarity DESC",
    );
}

#[test]
fn search_is_hybrid_and_filtered_after_by_score() {
    same_plan(
        "SELECT title FROM GRAPH_TABLE (MATCH (d:doc) \
           SEARCH d IN (VECTOR INDEX e FOR $v, TEXT INDEX body FOR $q WEIGHT 0.5 LIMIT 10) \
           SCORE AS s COLUMNS (d.title AS title, s)) \
         WHERE s > 0.01",
        "MATCH (d:doc) \
         SEARCH d IN (VECTOR INDEX e FOR $v, TEXT INDEX body FOR $q WEIGHT 0.5 LIMIT 10) \
         SCORE AS s FILTER WHERE s > 0.01M RETURN d.title AS title",
    );
}

#[test]
fn ordered_by_a_column_named_as_its_variable() {
    same_plan(
        "SELECT n FROM GRAPH_TABLE (MATCH (n:doc) COLUMNS (n)) ORDER BY n",
        "MATCH (n:doc) RETURN n AS n ORDER BY n",
    );
}

#[test]
fn text_and_comments_are_not_cut() {
    same_plan(
        "SELECT 'GRAPH_TABLE (' AS x -- GRAPH_TABLE (\n /* GRAPH_TABLE ( */",
        "RETURN 'GRAPH_TABLE (' AS x",
    );
}

#[test]
fn offsets_survive_multibyte_text_and_new_lines() {
    same_plan(
        "SELECT '日本語é' AS x,\n  t.name\nFROM\n  GRAPH_TABLE (\n    MATCH (n:人) COLUMNS (n.name)\n  ) AS t",
        "MATCH (n:人) RETURN '日本語é' AS x, n.name AS name",
    );
}

#[test]
fn pattern_variables_are_hidden() {
    let err = refused("SELECT t.a FROM GRAPH_TABLE (MATCH (a) COLUMNS (a.name AS n)) AS t");
    assert!(
        matches!(err, SqlError::UnknownColumn { ref column, .. } if column == "a"),
        "{err}"
    );
}

#[test]
fn columns_need_unique_names() {
    let err = refused("SELECT * FROM GRAPH_TABLE (MATCH (a) COLUMNS (a.age + 1))");
    assert!(matches!(err, SqlError::UnnamedColumn(1)), "{err}");
    let err = refused("SELECT * FROM GRAPH_TABLE (MATCH (a)-[]->(b) COLUMNS (a.name, b.name))");
    assert!(
        matches!(err, SqlError::DuplicateColumn(ref name) if name == "name"),
        "{err}"
    );
}

#[test]
fn malformed_operands_are_refused() {
    let err = refused("SELECT * FROM GRAPH_TABLE (MATCH (a) RETURN a)");
    assert!(matches!(err, SqlError::GraphTable(_)), "{err}");
    let err = refused("SELECT * FROM GRAPH_TABLE (MATCH (a) COLUMNS (a.x)");
    assert!(matches!(err, SqlError::Syntax { .. }), "{err}");
}
