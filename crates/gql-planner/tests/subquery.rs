//! Queries within expressions become calls before the statement that reads them.

#![expect(
    clippy::expect_used,
    reason = "the helper fails the test that calls it by panicking"
)]

use leaph_gql::format::{FormatOptions, format_program};
use leaph_gql::parser;
use leaph_gql_planner::set_apart;

/// `text`, with its queries set apart, in one line.
fn apart(text: &str) -> String {
    let mut program = parser::parse(text).expect(text);
    let activity = program.transaction_activity.as_mut().expect(text);
    let block = activity.body.as_mut().expect(text);
    *block = set_apart(block).into_owned();
    let told = format_program(&program, &FormatOptions::default()).expect(text);
    told.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_condition_that_there_is_a_row_counts_one() {
    for (text, meant) in [
        (
            "MATCH (n:P) WHERE n.a > 1 AND EXISTS { (n)-[:IN]->() } RETURN n.name",
            "MATCH (n:P) WHERE n.a > 1 CALL { MATCH (n)-[:\"IN\"]->() LIMIT 1 RETURN \
             COUNT(*) AS __value_0 } FILTER __value_0 > 0 RETURN n.name",
        ),
        (
            "MATCH (n:P WHERE EXISTS { MATCH (n)-[:IN]->(t) RETURN t.name }) RETURN n.name",
            "MATCH (n:P) CALL { MATCH (n)-[:\"IN\"]->(t) LIMIT 1 RETURN COUNT(*) AS \
             __value_0 } FILTER __value_0 > 0 RETURN n.name",
        ),
        (
            "MATCH (n) FILTER NOT EXISTS { MATCH (n)-[:IN]->(t) RETURN count(*) AS c } OR \
             n.a = 1 RETURN n",
            "MATCH (n) CALL { CALL { MATCH (n)-[:\"IN\"]->(t) RETURN COUNT(*) AS \
             __value_0_0 } LIMIT 1 RETURN COUNT(*) AS __value_0 } FILTER NOT __value_0 > 0 \
             OR n.a = 1 RETURN n",
        ),
        (
            "MATCH (n) WHERE EXISTS { MATCH (n)-[:IN]->(t) WHERE VALUE { MATCH \
             (t)<-[:IN]-(m) RETURN count(m) } > 1 } RETURN *",
            "MATCH (n) CALL { MATCH (n)-[:\"IN\"]->(t) OPTIONAL CALL { MATCH \
             (t)<-[:\"IN\"]-(m) RETURN COUNT(m) AS __value_1_0 } FILTER __value_1_0 > 1 \
             LIMIT 1 RETURN COUNT(*) AS __value_0 } FILTER __value_0 > 0 RETURN *",
        ),
    ] {
        assert_eq!(apart(text), meant);
    }
}

#[test]
fn the_value_of_a_query_that_has_one_row_by_its_form_is_what_it_returns() {
    for (text, meant) in [
        (
            "MATCH (n) RETURN n.name, VALUE { MATCH (n)-[:IN]->(t) RETURN count(*) }",
            "MATCH (n) OPTIONAL CALL { MATCH (n)-[:\"IN\"]->(t) RETURN COUNT(*) AS \
             __value_0_0 } RETURN n.name, __value_0_0 AS expr",
        ),
        (
            "MATCH (n) RETURN n.name, VALUE { MATCH (n)-[:IN]->(t) RETURN t.name AS name \
             ORDER BY name LIMIT 1 } AS team",
            "MATCH (n) OPTIONAL CALL { MATCH (n)-[:\"IN\"]->(t) RETURN t.name AS \
             __value_0_0 ORDER BY t.name LIMIT 1 } RETURN n.name, __value_0_0 AS team",
        ),
        (
            "MATCH (n) WHERE EXISTS { (n)-[:IN]->() } SET n.c = VALUE { MATCH (x) RETURN \
             count(x) }",
            "MATCH (n) CALL { MATCH (n)-[:\"IN\"]->() LIMIT 1 RETURN COUNT(*) AS __value_0 \
             } FILTER __value_0 > 0 OPTIONAL CALL { MATCH (x) RETURN COUNT(x) AS \
             __value_1_0 } SET n.c = __value_1_0",
        ),
        (
            "MATCH (n) RETURN sum(VALUE { MATCH (n)-[:IN]->(t) RETURN count(*) }) AS s",
            "MATCH (n) OPTIONAL CALL { MATCH (n)-[:\"IN\"]->(t) RETURN COUNT(*) AS \
             __value_0_0 } RETURN SUM(__value_0_0) AS s",
        ),
    ] {
        assert_eq!(apart(text), meant);
    }
}

#[test]
fn that_of_any_other_is_the_only_one_of_all_its_rows() {
    for (text, meant) in [
        (
            "MATCH (n) LET t = VALUE { MATCH (n)-[:IN]->(t) RETURN t.name } RETURN t",
            "MATCH (n) CALL { CALL { MATCH (n)-[:\"IN\"]->(t) RETURN t.name AS __value_0_0 \
             } LIMIT 2 RETURN array_agg_finalfn(COLLECT_LIST([__value_0_0])) AS __value_0 } \
             LET t = array_only(__value_0) RETURN t",
        ),
        (
            "MATCH (n) RETURN VALUE { RETURN n.a UNION ALL RETURN 2 } AS e",
            "MATCH (n) CALL { CALL { RETURN n.a AS __value_0_0 UNION ALL RETURN 2 AS \
             __value_0_0 } LIMIT 2 RETURN array_agg_finalfn(COLLECT_LIST([__value_0_0])) AS \
             __value_0 } RETURN array_only(__value_0) AS e",
        ),
    ] {
        assert_eq!(apart(text), meant);
    }
}

#[test]
fn the_rows_of_a_group_are_the_same_in_what_reads_no_more_than_the_group() {
    assert_eq!(
        apart("MATCH (n) RETURN n, count(*) AS c, EXISTS { (n)-[:IN]->() } AS e GROUP BY n"),
        "MATCH (n) CALL { MATCH (n)-[:\"IN\"]->() LIMIT 1 RETURN COUNT(*) AS __value_0 \
         } RETURN n, COUNT(*) AS c, __value_0 > 0 AS e GROUP BY n, __value_0"
    );
}

#[test]
fn what_cannot_be_said_by_a_call_stays() {
    for text in [
        // Which rows of a group would it read?
        "MATCH (n) RETURN n.a, COUNT(*) AS c, EXISTS { MATCH (x) WHERE x.a = n.a } AS e \
         GROUP BY n.a",
        // A row without a match is left.
        "OPTIONAL MATCH (n) WHERE EXISTS { (n)-[]->() } RETURN n",
        // The path is chosen of those of which it holds.
        "MATCH ANY SHORTEST (n WHERE EXISTS { (n)-[]->() })-[]->*(m) RETURN n",
        "MATCH (n) RETURN VALUE { RETURN 1 AS a, 2 AS b } AS e",
    ] {
        assert!(!apart(text).contains("CALL"), "{}", apart(text));
    }
}
