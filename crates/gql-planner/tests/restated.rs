//! What has no plan of its own is said by what has one: queries within expressions by calls before
//! the statement that reads them.

#![expect(
    clippy::expect_used,
    reason = "the helper fails the test that calls it by panicking"
)]

use leaph_gql::format::{FormatOptions, format_program};
use leaph_gql::lexer::Language;
use leaph_gql::parser;
use leaph_gql_planner::restated;

/// `text`, restated, in one line.
fn said_in(language: Language, text: &str) -> String {
    let mut program = parser::parse(text).expect(text);
    let activity = program.transaction_activity.as_mut().expect(text);
    let block = activity.body.as_mut().expect(text);
    *block = restated(block, language);
    let told = format_program(&program, &FormatOptions::default()).expect(text);
    told.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The same of GQL.
fn said(text: &str) -> String {
    said_in(Language::Gql, text)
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
        assert_eq!(said(text), meant);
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
        assert_eq!(said(text), meant);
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
        assert_eq!(said(text), meant);
    }
}

#[test]
fn the_rows_of_a_group_are_the_same_in_what_reads_no_more_than_the_group() {
    assert_eq!(
        said("MATCH (n) RETURN n, count(*) AS c, EXISTS { (n)-[:IN]->() } AS e GROUP BY n"),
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
        // The path is chosen of those of which it holds.
        "MATCH ANY SHORTEST (n WHERE EXISTS { (n)-[]->() })-[]->*(m) RETURN n",
        "MATCH (n) RETURN VALUE { RETURN 1 AS a, 2 AS b } AS e",
    ] {
        assert!(!said(text).contains("CALL"), "{}", said(text));
    }
}

#[test]
fn a_select_is_a_match_and_a_return() {
    for (text, meant) in [
        (
            "SELECT DISTINCT n.a AS a FROM CURRENT_GRAPH MATCH (n), CURRENT_GRAPH MATCH (m) \
             WHERE n.a = 1 GROUP BY a ORDER BY a LIMIT 2",
            "MATCH (n) MATCH (m) WHERE n.a = 1 RETURN DISTINCT n.a AS a GROUP BY a ORDER BY a \
             LIMIT 2",
        ),
        (
            "SELECT x FROM { MATCH (n) RETURN n.a AS x }",
            "CALL { MATCH (n) RETURN n.a AS x } RETURN x",
        ),
        (
            "SELECT x FROM CURRENT_GRAPH { MATCH (n) RETURN n.a AS x }",
            "CALL { MATCH (n) RETURN n.a AS x } RETURN x",
        ),
        ("MATCH (n) SELECT n.a", "MATCH (n) RETURN n.a"),
        (
            "SELECT n.a FROM other MATCH (n)",
            "SELECT n.a FROM other MATCH (n)",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
}

#[test]
fn a_value_before_a_query_is_bound_by_it() {
    for (text, meant) in [
        (
            "VALUE x = 1 VALUE y = x + 1 MATCH (n) RETURN n.a + y AS z",
            "LET x = 1 LET y = x + 1 MATCH (n) RETURN n.a + y AS z",
        ),
        // It is not among the variables that the query returns.
        (
            "VALUE x = 1 MATCH (n {a: x}) RETURN *",
            "VALUE x = 1 MATCH (n {a: x}) RETURN *",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
}

#[test]
fn the_current_graph_is_the_one_without_saying_so() {
    assert_eq!(
        said("USE CURRENT_GRAPH MATCH (n) RETURN n"),
        "MATCH (n) RETURN n"
    );
    assert_eq!(
        said("USE CURRENT_GRAPH { MATCH (n) RETURN n }"),
        "CALL { MATCH (n) RETURN n }"
    );
    assert_eq!(
        said("USE other MATCH (n) RETURN n"),
        "USE other MATCH (n) RETURN n"
    );
}

#[test]
fn all_walks_are_what_a_pattern_matches() {
    for (text, meant) in [
        (
            "MATCH ALL PATHS (n)-[]->(m) RETURN n",
            "MATCH (n)-[]->(m) RETURN n",
        ),
        (
            "MATCH WALK (n)-[]->(m) RETURN n",
            "MATCH (n)-[]->(m) RETURN n",
        ),
        (
            "OPTIONAL MATCH ALL TRAIL (n)-[]->+(m) RETURN n",
            "OPTIONAL MATCH TRAIL (n)-[]->+(m) RETURN n",
        ),
        (
            "MATCH ANY (n)-[]->(m) RETURN n",
            "MATCH ANY (n)-[]->(m) RETURN n",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
}

#[test]
fn an_optional_block_is_one_optional_match() {
    for (text, meant) in [
        (
            "OPTIONAL { MATCH (n) } RETURN n",
            "OPTIONAL MATCH (n) RETURN n",
        ),
        (
            "OPTIONAL (MATCH (n)-[]->(m) WHERE n.a = 1 MATCH (m)-[]->(o) MATCH (o) WHERE o.a = 2) \
             RETURN n",
            "OPTIONAL MATCH (n)-[]->(m), (m)-[]->(o), (o) WHERE n.a = 1 AND o.a = 2 RETURN n",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
    for text in [
        "OPTIONAL { MATCH (n) OPTIONAL MATCH (m) } RETURN n",
        "OPTIONAL { MATCH (n) MATCH DIFFERENT EDGES (n)-[]->() } RETURN n",
        "OPTIONAL { MATCH (n) YIELD n MATCH (m) } RETURN n",
        "OPTIONAL { } RETURN 1",
        "OPTIONAL { MATCH (n) ) RETURN 1",
    ] {
        assert!(parser::parse(text).is_err(), "{text}");
    }
}

#[test]
fn a_path_is_made_of_what_it_goes_through() {
    for (text, meant) in [
        (
            "MATCH p = (a)-[]->(b WHERE b.x = 1)<-[e]-() WHERE a.x = 1 AND PATH_LENGTH(p) = 2 \
             RETURN p",
            "MATCH (a)-[__value_0]->(b WHERE b.x = 1)<-[e]-(__value_1) WHERE a.x = 1 \
             LET p = PATH [a, __value_0, b, e, __value_1] FILTER PATH_LENGTH(p) = 2 RETURN p",
        ),
        (
            "OPTIONAL MATCH p = (a)-[e]->{1,3}(b)-[f]->(c), (d) RETURN p",
            "OPTIONAL CALL { MATCH (a)-[e]->{1,3}(b)-[f]->(c), (d) LET p = PATH [a, e, b, f, c] \
             RETURN a AS a, b AS b, c AS c, d AS d, e AS e, f AS f, p AS p } RETURN p",
        ),
        // What may be missing is one, and not a list of one.
        (
            "MATCH p = (a)((u)-[]->(v)){1,2}(b)-[]->(c) RETURN p",
            "MATCH (a)((u)-[__value_0]->(v)){1,2}(b)-[__value_1]->(c) \
             LET p = PATH [a, __value_0, b, __value_1, c] RETURN p",
        ),
        (
            "MATCH p = (a)(()-[e]->(c) WHERE b.x = c.x)-[f]->(d) RETURN p",
            "MATCH (a)-[e]->(c)-[f]->(d) WHERE b.x = c.x LET p = PATH [a, e, c, f, d] RETURN p",
        ),
        // A plan gives these itself.
        (
            "MATCH p = (a)-[e]->{1,3}(b) RETURN p",
            "MATCH p = (a)-[e]->{1,3}(b) RETURN p",
        ),
        (
            "MATCH p = ANY SHORTEST (a)-[e]->*(b) RETURN p",
            "MATCH p = ANY SHORTEST (a)-[e]->*(b) RETURN p",
        ),
        (
            "OPTIONAL MATCH p = (a)-[e]->(b) WHERE PATH_LENGTH(p) = 1 RETURN p",
            "OPTIONAL CALL { MATCH (a)-[e]->(b) LET p = PATH [a, e, b] FILTER PATH_LENGTH(p) = 1 \
             RETURN a AS a, b AS b, e AS e, p AS p } RETURN p",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
}

/// Without the dialect there is no `[0]`, and it stays the list of them.
#[cfg(feature = "cypher")]
#[test]
fn what_may_be_left_out_is_no_list() {
    for (text, meant) in [
        (
            "MATCH p = (a)-[e]->?(b)-[]->(c) RETURN e",
            "MATCH (a)-[e]->?(b)-[__value_0]->(c) LET p = PATH [a, e, b, __value_0, c], e = e[0] \
             RETURN e",
        ),
        (
            "MATCH (a)((u)-[e]->(v WHERE v.x = 1))?(b) WHERE v.x = b.x RETURN e",
            "MATCH (a)((u)-[e]->(v WHERE v.x = 1))?(b) LET e = e[0], u = u[0], v = v[0] \
             FILTER v.x = b.x RETURN e",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
}

#[test]
fn an_aggregate_of_what_is_repeated_is_of_its_list() {
    for (text, meant) in [
        (
            "MATCH (a)-[k:X]->{1,3}(b) RETURN SUM(k.x), a.y",
            "MATCH (a)-[k:X]->{1,3}(b) OPTIONAL CALL { FOR \"k$entry\" IN k RETURN \
             SUM(\"k$entry\".x) AS __value_0_0 } RETURN __value_0_0 AS expr, a.y",
        ),
        (
            "MATCH (a)-[k:X]->{1,3}(b) RETURN a.y, MIN(COUNT(k)) AS n",
            "MATCH (a)-[k:X]->{1,3}(b) OPTIONAL CALL { FOR \"k$entry\" IN k RETURN \
             COUNT(\"k$entry\") AS __value_0_0 } RETURN a.y, MIN(__value_0_0) AS n",
        ),
        (
            "MATCH (a)-[k:X]->{1,3}(b) WHERE MAX(k.x + b.y) < 3 RETURN b",
            "MATCH (a)-[k:X]->{1,3}(b) OPTIONAL CALL { FOR \"k$entry\" IN k RETURN \
             MAX(\"k$entry\".x + b.y) AS __value_0_0 } FILTER __value_0_0 < 3 RETURN b",
        ),
        (
            "MATCH (a)-[k:X]->{1,3}(b) FILTER AVG(k.x) < 3 RETURN k NEXT RETURN \
             COUNT(k)",
            "MATCH (a)-[k:X]->{1,3}(b) OPTIONAL CALL { FOR \"k$entry\" IN k RETURN \
             AVG(\"k$entry\".x) AS __value_0_0 } FILTER __value_0_0 < 3 RETURN k NEXT \
             OPTIONAL CALL { FOR \"k$entry\" IN k RETURN COUNT(\"k$entry\") AS \
             __value_1_0 } RETURN __value_1_0 AS expr",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
    // The size of a list is one for each row, and so is a name that is given again.
    for text in [
        "MATCH (a)-[k:X]->{1,3}(b) RETURN SUM(SIZE(k)) AS n",
        "MATCH (a)-[k:X]->{1,3}(b) RETURN COUNT(*) AS n",
        "MATCH (a)-[k:X]->{1,3}(b) LET k = 1 RETURN COUNT(k) AS n",
        "MATCH (a)-[k:X]->{1,3}(b) RETURN k.x AS k NEXT RETURN COUNT(k)",
    ] {
        assert_eq!(said(text), text);
    }
}

#[test]
fn one_of_several_patterns_is_a_union() {
    for (text, meant) in [
        (
            "MATCH (a)-[e:X]->(b) | (a)-[:Y]->(b WHERE b.x = 1) WHERE a.x = 1 RETURN b.x",
            "CALL { MATCH (a)-[e:X]->(b) RETURN a AS a, b AS b, e AS e, PATH [a, e, b] AS __value_0 \
             UNION DISTINCT MATCH (a)-[__value_1:Y]->(b WHERE b.x = 1) RETURN a AS a, b AS b, \
             NULL AS e, PATH [a, __value_1, b] AS __value_0 } FILTER a.x = 1 RETURN b.x",
        ),
        (
            "MATCH (a) MATCH (a)-[e]->(c), p = (a)-[f]->(b) |+| (b) RETURN p",
            "MATCH (a) MATCH (a)-[e]->(c) CALL { MATCH (a)-[f]->(b) RETURN b AS b, f AS f, \
             PATH [a, f, b] AS p UNION ALL MATCH (b) RETURN b AS b, NULL AS f, PATH [b] AS p } \
             RETURN p",
        ),
        (
            "OPTIONAL MATCH (a) |+| (b) RETURN 1",
            "OPTIONAL CALL { MATCH (a) RETURN a AS a, NULL AS b, PATH [a] AS __value_0 UNION ALL \
             MATCH (b) RETURN NULL AS a, b AS b, PATH [b] AS __value_0 } RETURN 1",
        ),
        (
            "OPTIONAL MATCH (a) |+| (b), (c) RETURN 1",
            "OPTIONAL CALL { MATCH (c) CALL { MATCH (a) RETURN a AS a, NULL AS b, PATH [a] AS \
             __value_1 UNION ALL MATCH (b) RETURN NULL AS a, b AS b, PATH [b] AS __value_1 } \
             RETURN a AS a, b AS b, c AS c } RETURN 1",
        ),
        (
            "MATCH DIFFERENT EDGES (a) | (b) RETURN 1",
            "MATCH DIFFERENT EDGES (a) | (b) RETURN 1",
        ),
    ] {
        assert_eq!(said(text), meant);
    }
}

#[test]
fn an_aggregate_in_cypher_is_of_the_rows() {
    let text = "MATCH (a)-[k:X]->{1,3}(b) RETURN COUNT(k) AS n";
    assert_eq!(said_in(Language::Cypher, text), text);
    assert_ne!(said(text), text);
}
