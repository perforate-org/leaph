//! Tests for the static type checking module.

#![expect(
    clippy::expect_used,
    reason = "test helpers report a failure by panicking, as the test itself would"
)]
#![cfg_attr(
    test,
    expect(
        clippy::wildcard_enum_match_arm,
        reason = "existing violations; remove each lint as the crate becomes clean of it"
    )
)]

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::parser;
use leaph_gql::type_check::schema::PropertySchema;
use leaph_gql::type_check::{
    DML002_TARGET_VALUE, DML005_INSERT_EDGE_DIRECTION, DML006_MATCH_EDGE_DIRECTION,
    DiagnosticSeverity, NoSchema, TypeWarning, WarningKind,
    infer_statement_block_output_types_with_schema, type_check, type_check_phase_b,
    type_check_strict, type_check_with_schema, type_diagnostic_from_warning,
};
use leaph_gql::validate::validate;

// ── Helpers ──

fn parse_and_check(input: &str) -> Vec<TypeWarning> {
    let program = parser::parse(input).unwrap_or_else(|e| panic!("parse error: {e}"));
    validate(&program).unwrap_or_else(|e| panic!("validation error: {e}"));
    type_check(&program)
}

fn parse_and_check_with_schema(input: &str, schema: &dyn PropertySchema) -> Vec<TypeWarning> {
    let program = parser::parse(input).unwrap_or_else(|e| panic!("parse error: {e}"));
    validate(&program).unwrap_or_else(|e| panic!("validation error: {e}"));
    type_check_with_schema(&program, schema)
}

// ── Test schema ──

struct TestSchema;

impl PropertySchema for TestSchema {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels.contains(&"Person".to_string()) {
            vec![
                (
                    "name".to_string(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    true,
                ),
                (
                    "age".to_string(),
                    ValueType::Int32 {
                        keyword: Keyword::new("INT32"),
                    },
                    true,
                ),
                (
                    "email".to_string(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    false,
                ),
            ]
        } else if labels.contains(&"Company".to_string()) {
            vec![
                (
                    "name".to_string(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    true,
                ),
                ("founded".to_string(), ValueType::Date, true),
            ]
        } else if labels.contains(&"Animal".to_string()) {
            vec![
                (
                    "name".to_string(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    true,
                ),
                (
                    "species".to_string(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    true,
                ),
            ]
        } else {
            vec![]
        }
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        if label == "KNOWS" {
            vec![("since".to_string(), ValueType::Date, true)]
        } else {
            vec![]
        }
    }

    fn edge_endpoint_types(&self, label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        if label == "KNOWS" {
            vec![(vec!["Person".to_string()], vec!["Person".to_string()])]
        } else {
            vec![]
        }
    }
}

// ── Basic tests ──

#[test]
fn no_warnings_simple_query() {
    let warnings = parse_and_check("MATCH (n) RETURN n");
    assert!(
        warnings.is_empty(),
        "expected no warnings, got: {warnings:?}"
    );
}

#[test]
fn no_warnings_with_literal_comparison() {
    let warnings = parse_and_check("MATCH (n) WHERE 1 = 1 RETURN n");
    assert!(
        warnings.is_empty(),
        "expected no warnings, got: {warnings:?}"
    );
}

#[test]
fn infers_final_statement_output_columns() {
    let program = parser::parse("MATCH (n) RETURN 1 AS count, 'ok' AS status").expect("parse");
    validate(&program).expect("validate");
    let block = program
        .transaction_activity
        .as_ref()
        .and_then(|activity| activity.body.as_ref())
        .expect("statement block");

    let columns = infer_statement_block_output_types_with_schema(block, &NoSchema);
    assert_eq!(columns.len(), 2);
    assert_eq!(columns[0].0, "count");
    assert_eq!(columns[1].0, "status");
}

// ── Arithmetic type mismatch ──

#[test]
fn binary_op_mismatch_string_plus_int() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) RETURN n.name + n.age", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch warning, got: {warnings:?}"
    );
}

// ── Comparison type mismatch ──

#[test]
fn comparison_mismatch_int_vs_string() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) WHERE n.age > n.name RETURN n",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected ComparisonMismatch warning, got: {warnings:?}"
    );
}

#[test]
fn comparison_ok_same_types() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) WHERE n.age > 21 RETURN n", &TestSchema);
    // Should have no ComparisonMismatch — n.age (Int32) vs 21 (Int32)
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "unexpected ComparisonMismatch: {warnings:?}"
    );
}

// ── IS NULL on NOT NULL ──

#[test]
fn null_check_on_nonnull_property() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) WHERE n.name IS NULL RETURN n",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::NullCheckOnNonNull),
        "expected NullCheckOnNonNull warning, got: {warnings:?}"
    );
}

#[test]
fn null_check_on_nullable_property_no_warning() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) WHERE n.email IS NULL RETURN n",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::NullCheckOnNonNull),
        "unexpected NullCheckOnNonNull: {warnings:?}"
    );
}

// ── Strict mode ──

#[test]
fn strict_mode_returns_error() {
    let program = parser::parse("MATCH (n:Person) RETURN n.name + n.age").unwrap();
    validate(&program).unwrap();
    let result = type_check_strict(&program, &TestSchema);
    assert!(result.is_err(), "expected error in strict mode");
}

#[test]
fn strict_mode_returns_ok_when_clean() {
    let program = parser::parse("MATCH (n) RETURN n").unwrap();
    validate(&program).unwrap();
    let result = type_check_strict(&program, &NoSchema);
    assert!(result.is_ok(), "expected Ok in strict mode for clean query");
}

// ── CASE / COALESCE ──

#[test]
fn no_warnings_coalesce() {
    let warnings = parse_and_check("MATCH (n) RETURN COALESCE(n.a, n.b)");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

// ── Aggregate ──

#[test]
fn no_warnings_count_star() {
    let warnings = parse_and_check("MATCH (n) RETURN COUNT(*)");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn no_warnings_aggregate_functions() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) RETURN COUNT(*), SUM(n.age), AVG(n.age), MIN(n.age), MAX(n.age)",
        &TestSchema,
    );
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

// ── CAST ──

#[test]
fn no_warnings_cast() {
    let warnings = parse_and_check("MATCH (n) RETURN CAST(n.x AS INT32)");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

// ── Integration: parse → validate → type_check pipeline ──

#[test]
fn full_pipeline_complex_query() {
    let input = r"
        MATCH (a:Person)-[e:KNOWS]->(b:Person)
        WHERE a.age > 18 AND b.age > 18
        RETURN a.name, b.name, e.since
    ";
    let warnings = parse_and_check_with_schema(input, &TestSchema);
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn full_pipeline_with_let() {
    let warnings = parse_and_check("MATCH (n) LET x = 42 RETURN n, x");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn full_pipeline_with_union() {
    let warnings = parse_and_check("MATCH (n) RETURN n UNION ALL MATCH (n) RETURN n");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

// ── No warnings on DDL ──

#[test]
fn ddl_no_warnings() {
    let warnings = parse_and_check("CREATE SCHEMA /test");
    assert!(warnings.is_empty());
}

// ── Function arg mismatch ──

#[test]
#[cfg(feature = "cypher")]
fn function_arg_mismatch_id_on_edge() {
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person)-[e:KNOWS]->(b:Person) RETURN id(e)",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "expected FunctionArgMismatch for id(edge), got: {warnings:?}"
    );
}

#[test]
#[cfg(feature = "cypher")]
fn function_arg_ok_id_on_node() {
    let warnings = parse_and_check_with_schema("MATCH (n:Person) RETURN id(n)", &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "unexpected FunctionArgMismatch: {warnings:?}"
    );
}

// ── Type inference correctness ──

#[test]
fn infer_literal_types() {
    // Just ensure type_check runs without panics on literal-heavy queries.
    let warnings =
        parse_and_check("MATCH (n) RETURN 42, 3.14, 'hello', true, null, DATE '2024-01-01'");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

// ── Filter with non-boolean ──

#[test]
fn filter_non_boolean_condition() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) FILTER n.age RETURN n", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::NonBooleanCondition),
        "expected NonBooleanCondition, got: {warnings:?}"
    );
}

// ── OPTIONAL MATCH ──

#[test]
fn optional_match_no_nonnull_warning() {
    // IS NULL on a property from OPTIONAL MATCH should NOT warn
    // because the match itself might not have matched (whole row is null).
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person) OPTIONAL MATCH (b:Person) WHERE b.name IS NULL RETURN a",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::NullCheckOnNonNull),
        "unexpected NullCheckOnNonNull for OPTIONAL MATCH: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// Extended test schema with Company / WORKS_AT for endpoint constraint tests
// ════════════════════════════════════════════════════════════════════════════

struct ExtendedSchema;

impl PropertySchema for ExtendedSchema {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        if labels.contains(&"Person".to_string()) {
            vec![
                (
                    "name".to_string(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    true,
                ),
                (
                    "age".to_string(),
                    ValueType::Int32 {
                        keyword: Keyword::new("INT32"),
                    },
                    true,
                ),
            ]
        } else if labels.contains(&"Company".to_string()) {
            vec![("founded".to_string(), ValueType::Date, true)]
        } else {
            vec![]
        }
    }

    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        match label {
            "KNOWS" => vec![("since".to_string(), ValueType::Date, true)],
            "WORKS_AT" => vec![(
                "role".to_string(),
                ValueType::String {
                    min_length: None,
                    max_length: None,
                },
                false,
            )],
            _ => vec![],
        }
    }

    fn edge_endpoint_types(&self, label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        match label {
            // KNOWS: Person → Person only
            "KNOWS" => vec![(vec!["Person".to_string()], vec!["Person".to_string()])],
            // WORKS_AT: Person → Company only
            "WORKS_AT" => vec![(vec!["Person".to_string()], vec!["Company".to_string()])],
            _ => vec![],
        }
    }
}

// ════════════════════════════════════════════════════════════════════════════
// 1. Endpoint constraint tests (ImpossiblePattern)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn endpoint_ok_person_knows_person() {
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person)-[e:KNOWS]->(b:Person) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern: {warnings:?}"
    );
}

#[test]
fn endpoint_impossible_company_knows_person() {
    // Company → Person via KNOWS is not allowed by schema.
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Company)-[e:KNOWS]->(b:Person) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "expected ImpossiblePattern for Company-KNOWS->Person, got: {warnings:?}"
    );
}

#[test]
fn endpoint_impossible_person_knows_company() {
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person)-[e:KNOWS]->(b:Company) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "expected ImpossiblePattern for Person-KNOWS->Company, got: {warnings:?}"
    );
}

#[test]
fn endpoint_undirected_ok_person_knows_person() {
    // Undirected: (Person)-[KNOWS]-(Person) → forward matches constraint, OK.
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person)-[e:KNOWS]-(b:Person) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern: {warnings:?}"
    );
}

#[test]
fn endpoint_undirected_ok_works_at_either_direction() {
    // Undirected with tilde: (Company)~[WORKS_AT]~(Person) → reverse (Person→Company) matches.
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Company)~[e:WORKS_AT]~(b:Person) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern for undirected WORKS_AT: {warnings:?}"
    );
}

#[test]
fn endpoint_impossible_reverse_works_at() {
    // Directed: Company-[WORKS_AT]->Person is invalid (schema says Person→Company).
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Company)-[e:WORKS_AT]->(b:Person) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "expected ImpossiblePattern for Company-WORKS_AT->Person, got: {warnings:?}"
    );
}

#[test]
fn endpoint_ok_person_works_at_company() {
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person)-[e:WORKS_AT]->(b:Company) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern: {warnings:?}"
    );
}

#[test]
fn endpoint_no_labels_no_warning() {
    // No labels on nodes → cannot falsify, no warning expected.
    let warnings =
        parse_and_check_with_schema("MATCH (a)-[e:KNOWS]->(b) RETURN a, b", &ExtendedSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern for unlabeled nodes: {warnings:?}"
    );
}

#[test]
fn endpoint_left_arrow_ok() {
    // <-[WORKS_AT]- from Company to Person means Person→Company in storage, which matches.
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Company)<-[e:WORKS_AT]-(b:Person) RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern for left-arrow WORKS_AT: {warnings:?}"
    );
}

#[test]
fn complex_label_expr_does_not_infer_partial_schema_labels() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:(Person|Company)&Animal) WHERE n.species IS NULL RETURN n",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::NullCheckOnNonNull),
        "unexpected NullCheckOnNonNull from partial label extraction: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 2. Phase B constraint tests
// ════════════════════════════════════════════════════════════════════════════

fn parse_and_check_phase_b(input: &str, schema: &dyn PropertySchema) -> Vec<TypeWarning> {
    let program = parser::parse(input).unwrap_or_else(|e| panic!("parse error: {e}"));
    validate(&program).unwrap_or_else(|e| panic!("validation error: {e}"));
    type_check_phase_b(&program, schema)
}

#[test]
fn phase_b_detects_arithmetic_mismatch() {
    let warnings = parse_and_check_phase_b("MATCH (n:Person) RETURN n.name + n.age", &TestSchema);
    let phase_b_warnings: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.starts_with("[phase-b]"))
        .collect();
    assert!(
        phase_b_warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected phase-b BinaryOpMismatch, got: {phase_b_warnings:?}"
    );
}

#[test]
fn phase_b_detects_comparison_mismatch() {
    let warnings = parse_and_check_phase_b(
        "MATCH (n:Person) WHERE n.age > n.name RETURN n",
        &TestSchema,
    );
    let phase_b_warnings: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.starts_with("[phase-b]"))
        .collect();
    assert!(
        phase_b_warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected phase-b ComparisonMismatch, got: {phase_b_warnings:?}"
    );
}

#[test]
fn phase_b_detects_non_boolean_filter() {
    let warnings = parse_and_check_phase_b("MATCH (n:Person) FILTER n.age RETURN n", &TestSchema);
    let phase_b_warnings: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.starts_with("[phase-b]"))
        .collect();
    assert!(
        phase_b_warnings
            .iter()
            .any(|w| w.kind == WarningKind::NonBooleanCondition),
        "expected phase-b NonBooleanCondition, got: {phase_b_warnings:?}"
    );
}

#[test]
fn phase_b_detects_null_check_on_nonnull() {
    let warnings = parse_and_check_phase_b(
        "MATCH (n:Person) WHERE n.name IS NULL RETURN n",
        &TestSchema,
    );
    let phase_b_warnings: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.starts_with("[phase-b]"))
        .collect();
    assert!(
        phase_b_warnings
            .iter()
            .any(|w| w.kind == WarningKind::NullCheckOnNonNull),
        "expected phase-b NullCheckOnNonNull, got: {phase_b_warnings:?}"
    );
}

#[test]
fn phase_b_no_warnings_clean_query() {
    let warnings = parse_and_check_phase_b(
        "MATCH (a:Person)-[e:KNOWS]->(b:Person) WHERE a.age > 18 RETURN a.name, b.name",
        &TestSchema,
    );
    let phase_b_warnings: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.starts_with("[phase-b]"))
        .collect();
    assert!(
        phase_b_warnings.is_empty(),
        "unexpected phase-b warnings: {phase_b_warnings:?}"
    );
}

#[test]
#[cfg(feature = "cypher")]
fn phase_b_detects_function_arg_mismatch() {
    let warnings = parse_and_check_phase_b(
        "MATCH (a:Person)-[e:KNOWS]->(b:Person) RETURN id(e)",
        &TestSchema,
    );
    let phase_b_warnings: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.starts_with("[phase-b]"))
        .collect();
    assert!(
        phase_b_warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "expected phase-b FunctionArgMismatch, got: {phase_b_warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 3. NEXT YIELD type propagation tests
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn next_yield_propagates_types() {
    // The second statement should know that `name` is String and `age` is Int32.
    // Comparing name > age should produce ComparisonMismatch.
    // Skip validation because the validator doesn't understand cross-NEXT bindings.
    let program = parser::parse(
        r"
        MATCH (n:Person) RETURN n.name AS name, n.age AS age
        NEXT
        MATCH (m) WHERE name > age RETURN m
    ",
    )
    .unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected ComparisonMismatch from NEXT-propagated types, got: {warnings:?}"
    );
}

#[test]
fn next_yield_clean_usage() {
    // name is String in both statements; comparing strings is fine.
    // Skip validation because the validator doesn't understand cross-NEXT bindings.
    let program = parser::parse(
        r"
        MATCH (n:Person) RETURN n.name AS name
        NEXT
        MATCH (m) WHERE name = 'Alice' RETURN m
    ",
    )
    .unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "unexpected ComparisonMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 4. Additional coverage: temporal, numeric promotion, CAST, CASE, etc.
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn temporal_addition_no_warning() {
    let warnings = parse_and_check("MATCH (n) RETURN DATE '2024-01-01' + DURATION 'P1D'");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn temporal_subtraction_produces_duration() {
    let warnings = parse_and_check("MATCH (n) RETURN DATE '2024-01-01' - DATE '2023-01-01'");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn cast_infers_result_type() {
    // CAST(x AS FLOAT64) + 'hello' should be a mismatch.
    let warnings = parse_and_check("MATCH (n) RETURN CAST(42 AS FLOAT64) + 'hello'");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for FLOAT64 + STRING, got: {warnings:?}"
    );
}

#[test]
fn exists_subquery_no_warnings() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) WHERE EXISTS { MATCH (n)-[:KNOWS]->(m:Person) } RETURN n",
        &TestSchema,
    );
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn grouping_violation_detected() {
    // n.name is neither grouped nor aggregated — should warn.
    // Skip validation since the validator catches GROUP BY violations too.
    let program = parser::parse("MATCH (n:Person) RETURN n.name, COUNT(*) GROUP BY n.age").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::GroupingViolation),
        "expected GroupingViolation, got: {warnings:?}"
    );
}

#[test]
fn grouping_ok_when_grouped_by_the_name_of_a_returned_column() {
    let warnings = |key: &str| {
        let query =
            format!("MATCH (n:Person) RETURN n.name AS who, COUNT(*) AS some GROUP BY {key}");
        let program = parser::parse(&query).unwrap();
        type_check_with_schema(&program, &TestSchema)
    };
    assert!(warnings("who").is_empty(), "got: {:?}", warnings("who"));
    assert!(!warnings("whom").is_empty(), "another name is no key");
}

#[test]
fn grouping_ok_when_grouped() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) RETURN n.name, COUNT(*) GROUP BY n.name",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::GroupingViolation),
        "unexpected GroupingViolation: {warnings:?}"
    );
}

#[test]
fn narrowing_label_refines_properties() {
    // Within a single WHERE, the AND left side narrows n to Person, so the right
    // side sees n.name (String) and n.age (Int32) → ComparisonMismatch.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE n IS LABELED Person AND n.name > n.age RETURN n",
        &ExtendedSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected ComparisonMismatch after label narrowing, got: {warnings:?}"
    );
}

#[test]
#[cfg(feature = "cypher")]
fn edge_label_narrowing_resolves_properties() {
    // Within a single WHERE, the AND left side narrows e to KNOWS,
    // so the right side sees e.since (Date) > 'hello' (String) → ComparisonMismatch.
    let warnings = parse_and_check_with_schema(
        r"MATCH (a)-[e]->(b) WHERE type(e) = 'KNOWS' AND e.since > 'hello' RETURN a, b",
        &ExtendedSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected ComparisonMismatch for Date vs String after edge narrowing, got: {warnings:?}"
    );
}

#[test]
fn numeric_promotion_int8_plus_int64() {
    // Int literals are Int32, but adding to a cast Int64 should work fine.
    let warnings = parse_and_check("MATCH (n) RETURN CAST(1 AS INT8) + CAST(2 AS INT64)");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn list_concatenation_no_warning() {
    let warnings = parse_and_check("MATCH (n) RETURN [1, 2, 3] + [4, 5, 6]");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

#[test]
fn string_concat_operator_no_warning() {
    let warnings = parse_and_check("MATCH (n) RETURN 'hello' || ' ' || 'world'");
    assert!(warnings.is_empty(), "got: {warnings:?}");
}

// ════════════════════════════════════════════════════════════════════════════
// 5. INSERT property type mismatch
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn insert_property_type_mismatch() {
    // Schema: Person.age is Int32, assigning a string literal should warn.
    let program = parser::parse("INSERT (n:Person {age: 'not a number'})").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::PropertyTypeMismatch),
        "expected PropertyTypeMismatch for String → Int32, got: {warnings:?}"
    );
}

#[test]
fn insert_property_type_ok() {
    // Schema: Person.age is Int32, assigning an int literal is fine.
    let program = parser::parse("INSERT (n:Person {age: 42})").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::PropertyTypeMismatch),
        "unexpected PropertyTypeMismatch: {warnings:?}"
    );
}

#[test]
fn insert_property_numeric_promotion_ok() {
    // Int8 assigned to Int32 property should be fine (numeric promotion).
    let program = parser::parse("INSERT (n:Person {age: CAST(1 AS INT8)})").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::PropertyTypeMismatch),
        "unexpected PropertyTypeMismatch for numeric promotion: {warnings:?}"
    );
}

#[test]
fn insert_unknown_label_no_warning() {
    // No label → no schema → open-world, should not warn.
    let program = parser::parse("INSERT (n {age: 'anything'})").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::PropertyTypeMismatch),
        "unexpected PropertyTypeMismatch for unlabeled node: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 6. SET property type mismatch
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn set_property_type_mismatch() {
    // SET n.age = 'hello' where n:Person → Int32 vs String mismatch.
    let program = parser::parse("MATCH (n:Person) SET n.age = 'hello'").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::PropertyTypeMismatch),
        "expected PropertyTypeMismatch for SET, got: {warnings:?}"
    );
}

#[test]
fn set_property_type_ok() {
    let program = parser::parse("MATCH (n:Person) SET n.age = 30").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::PropertyTypeMismatch),
        "unexpected PropertyTypeMismatch for SET: {warnings:?}"
    );
}

#[test]
fn set_scalar_target_warns() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) LET x = n.age SET x.name = 'Bob'",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::DmlTargetMismatch),
        "expected DmlTargetMismatch for scalar SET, got: {warnings:?}"
    );
    assert!(
        warnings.iter().any(
            |w| w.kind == WarningKind::DmlTargetMismatch && w.code == Some(DML002_TARGET_VALUE)
        ),
        "expected DML002 code for scalar SET, got: {warnings:?}"
    );
}

#[test]
fn remove_scalar_target_warns() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) LET x = n.age REMOVE x.name", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::DmlTargetMismatch),
        "expected DmlTargetMismatch for scalar REMOVE, got: {warnings:?}"
    );
    assert!(
        warnings.iter().any(
            |w| w.kind == WarningKind::DmlTargetMismatch && w.code == Some(DML002_TARGET_VALUE)
        ),
        "expected DML002 code for scalar REMOVE, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 7. Pattern-internal WHERE clause checking
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn pattern_internal_where_comparison_mismatch() {
    // WHERE inside node pattern: n.age > n.name should warn.
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person WHERE n.age > n.name) RETURN n",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected ComparisonMismatch in pattern WHERE, got: {warnings:?}"
    );
}

#[test]
fn pattern_internal_where_clean() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person WHERE n.age > 18) RETURN n", &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "unexpected ComparisonMismatch: {warnings:?}"
    );
}

#[test]
fn pattern_internal_where_non_boolean() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person WHERE n.age) RETURN n", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::NonBooleanCondition),
        "expected NonBooleanCondition in pattern WHERE, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 8. UnaryOp validation (A)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn unary_neg_on_string_warns() {
    let warnings = parse_and_check("MATCH (n) RETURN -'hello'");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for unary neg on string, got: {warnings:?}"
    );
}

#[test]
fn unary_neg_on_int_ok() {
    let warnings = parse_and_check("MATCH (n) RETURN -42");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 9. StringPredicate validation (B)
// ════════════════════════════════════════════════════════════════════════════

#[cfg(feature = "cypher")]
#[test]
fn string_predicate_non_string_warns() {
    let warnings = parse_and_check("MATCH (n) WHERE 'hello' STARTS WITH 42 RETURN n");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "expected ComparisonMismatch for STARTS WITH int, got: {warnings:?}"
    );
}

#[cfg(feature = "cypher")]
#[test]
fn string_predicate_strings_ok() {
    let warnings = parse_and_check("MATCH (n) WHERE 'hello' CONTAINS 'ell' RETURN n");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ComparisonMismatch),
        "unexpected ComparisonMismatch: {warnings:?}"
    );
}

#[cfg(feature = "cypher")]
#[test]
fn like_escape_single_character_contract_warns() {
    // A Text escape of one character or none is statically clean;
    // multi-scalar literals warn (strict mode turns this into `TypeError`)
    // and always fail closed per-row at execution.
    for query in [
        "MATCH (n) WHERE '100%' LIKE '100#%' ESCAPE '#' RETURN n",
        "MATCH (n) WHERE '100%' LIKE '100%' ESCAPE '' RETURN n",
    ] {
        let clean = parse_and_check(query);
        assert!(
            !clean
                .iter()
                .any(|w| w.kind == WarningKind::ComparisonMismatch),
            "ESCAPE of one character or none must not warn: {clean:?}"
        );
    }
    for query in [
        "MATCH (n) WHERE '100%' LIKE '100%' ESCAPE '##' RETURN n",
        "MATCH (n) WHERE '100%' ILIKE '100%' ESCAPE '##' RETURN n",
    ] {
        assert!(
            parse_and_check(query)
                .iter()
                .any(|w| w.kind == WarningKind::ComparisonMismatch),
            "multi-character ESCAPE must warn for {query}"
        );
    }
}

#[cfg(feature = "cypher")]
#[test]
fn like_and_not_like_parse_without_mismatch_warning() {
    // LIKE is the case-sensitive SQL-wildcard predicate; NOT LIKE rides the
    // existing `negated` flag. Neither may warn on string operands.
    for query in [
        "MATCH (n) WHERE 'hello' LIKE 'h%o' RETURN n",
        "MATCH (n) WHERE 'hello' NOT LIKE 'h_z' RETURN n",
        "MATCH (n) WHERE 'HELLO' ILIKE 'h%' RETURN n",
    ] {
        let warnings = parse_and_check(query);
        assert!(
            !warnings
                .iter()
                .any(|w| w.kind == WarningKind::ComparisonMismatch),
            "unexpected ComparisonMismatch for {query}: {warnings:?}"
        );
    }
}

// ════════════════════════════════════════════════════════════════════════════
// 10. Temporal arithmetic (C)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn temporal_mul_warns() {
    // DATE * 2 should warn (temporal types don't support multiplication).
    let warnings = parse_and_check("MATCH (n) RETURN CURRENT_DATE * 2");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for DATE * INT, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 11. CASE branch type mismatch (D)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn case_branch_type_mismatch() {
    let warnings =
        parse_and_check("MATCH (n) RETURN CASE WHEN true THEN 42 WHEN false THEN 'hello' END");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::CaseBranchTypeMismatch),
        "expected CaseBranchTypeMismatch, got: {warnings:?}"
    );
}

#[test]
fn case_branch_numeric_ok() {
    // Int and Float are compatible (numeric promotion).
    let warnings =
        parse_and_check("MATCH (n) RETURN CASE WHEN true THEN 1 WHEN false THEN 2.0 END");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::CaseBranchTypeMismatch),
        "unexpected CaseBranchTypeMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 12. LetIn scoped inference (F)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn let_in_type_mismatch() {
    // LET x = 'hi' IN x + 1 END should warn (String + Int).
    let warnings = parse_and_check("MATCH (n) RETURN LET x = 'hi' IN x + 1 END");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch in LET-IN, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 13. GQL function arg type checks (G)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn char_length_on_int_warns() {
    // CHAR_LENGTH is a dedicated AST node, not a FunctionCall.
    let warnings = parse_and_check("MATCH (n) RETURN CHAR_LENGTH(42)");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "expected FunctionArgMismatch for CHAR_LENGTH(int), got: {warnings:?}"
    );
}

#[test]
fn char_length_on_string_ok() {
    let warnings = parse_and_check("MATCH (n) RETURN CHAR_LENGTH('hello')");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "unexpected FunctionArgMismatch: {warnings:?}"
    );
}

#[test]
fn abs_on_string_warns() {
    let warnings = parse_and_check("MATCH (n) RETURN ABS('hello')");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "expected FunctionArgMismatch for ABS(string), got: {warnings:?}"
    );
}

#[test]
fn abs_on_int_ok() {
    let warnings = parse_and_check("MATCH (n) RETURN ABS(-5)");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "unexpected FunctionArgMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 14. OrderBy/Limit/Offset type checks (H)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn limit_int_ok() {
    let warnings = parse_and_check("MATCH (n) RETURN n LIMIT 10");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::NonNumericLimitOffset),
        "unexpected NonNumericLimitOffset: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 15. Phase B span propagation (J)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn phase_b_warnings_have_span() {
    // Phase B should now include spans in its warnings.
    let program = parser::parse("MATCH (n:Person) WHERE n.age > 'old' RETURN n").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    let phase_b: Vec<_> = warnings.iter().filter(|w| w.provenance.is_some()).collect();
    for w in &phase_b {
        assert!(w.span.is_some(), "phase-b warning missing span: {w:?}");
    }
}

// ════════════════════════════════════════════════════════════════════════════
// 16. Variable redefinition (K)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn variable_redef_different_type_warns() {
    // Bind n as Person (Node), then try to use same var as Edge.
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person), ()-[n:KNOWS]->() RETURN n", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::VariableRedefinition),
        "expected VariableRedefinition, got: {warnings:?}"
    );
}

#[test]
fn variable_redef_same_type_no_warning() {
    // Rebinding n as Person in subquery should not warn.
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) WHERE EXISTS { MATCH (n)-[:KNOWS]->(m:Person) } RETURN n",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::VariableRedefinition),
        "unexpected VariableRedefinition: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 17. Concat (||) non-string validation
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn concat_int_warns() {
    let warnings = parse_and_check("MATCH (n) RETURN 42 || true");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for non-string concat, got: {warnings:?}"
    );
}

#[test]
fn concat_strings_ok() {
    let warnings = parse_and_check("MATCH (n) RETURN 'hello' || ' world'");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch for string concat: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 18. FOR loop element type inference
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn for_element_type_inferred() {
    // FOR x IN [1, 2, 3] — x should be Int, so x + 'hi' should warn.
    let warnings = parse_and_check("FOR x IN [1, 2, 3] RETURN x + 'hello'");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for Int + String in FOR, got: {warnings:?}"
    );
}

#[test]
fn for_element_type_compatible() {
    let warnings = parse_and_check("FOR x IN [1, 2, 3] RETURN x + 1");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 19. INSERT required property missing
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn insert_missing_required_property() {
    // Person has `name` (required) and `age` (required). Omitting name should warn.
    let program = parser::parse("INSERT (n:Person {age: 42})").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::MissingRequiredProperty),
        "expected MissingRequiredProperty, got: {warnings:?}"
    );
}

#[test]
fn insert_all_required_properties_ok() {
    let program = parser::parse("INSERT (n:Person {name: 'Alice', age: 30})").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::MissingRequiredProperty),
        "unexpected MissingRequiredProperty: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 20. ValueSubquery type inference
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn value_subquery_infers_type() {
    // VALUE { MATCH (n:Person) RETURN n.age } should infer Int32,
    // so adding a string should warn.
    let warnings = parse_and_check_with_schema(
        "MATCH (x) RETURN VALUE { MATCH (n:Person) RETURN n.age } + 'hi'",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for Int + String from VALUE subquery, got: {warnings:?}"
    );
}

#[test]
fn value_subquery_compatible_ok() {
    let warnings = parse_and_check_with_schema(
        "MATCH (x) RETURN VALUE { MATCH (n:Person) RETURN n.age } + 1",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 21. CallProcedure type checking
// ════════════════════════════════════════════════════════════════════════════

use leaph_gql::type_check::ProcedureSignature;

/// Test schema with procedure support.
struct TestSchemaWithProcs;

impl PropertySchema for TestSchemaWithProcs {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        TestSchema.node_property_types(labels)
    }
    fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
        TestSchema.edge_property_types(label)
    }
    fn edge_endpoint_types(&self, label: &str) -> Vec<(Vec<String>, Vec<String>)> {
        TestSchema.edge_endpoint_types(label)
    }
    fn procedure_signature(&self, name: &str) -> Option<ProcedureSignature> {
        match name {
            "db.stats" => Some(ProcedureSignature {
                params: vec![],
                yields: vec![
                    (
                        "nodeCount".into(),
                        ValueType::Int64 {
                            keyword: Keyword::new("INT64"),
                        },
                    ),
                    (
                        "edgeCount".into(),
                        ValueType::Int64 {
                            keyword: Keyword::new("INT64"),
                        },
                    ),
                ],
            }),
            "math.add" => Some(ProcedureSignature {
                params: vec![
                    (
                        "a".into(),
                        ValueType::Int64 {
                            keyword: Keyword::new("INT64"),
                        },
                    ),
                    (
                        "b".into(),
                        ValueType::Int64 {
                            keyword: Keyword::new("INT64"),
                        },
                    ),
                ],
                yields: vec![(
                    "result".into(),
                    ValueType::Int64 {
                        keyword: Keyword::new("INT64"),
                    },
                )],
            }),
            _ => None,
        }
    }
}

#[test]
fn call_procedure_arg_count_mismatch() {
    // math.add expects 2 args, providing 1 should warn.
    let program = parser::parse("CALL math.add(1) YIELD result RETURN result").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchemaWithProcs);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "expected FunctionArgMismatch for wrong arg count, got: {warnings:?}"
    );
}

#[test]
fn call_procedure_arg_type_mismatch() {
    // math.add expects Int64, providing string should warn.
    let program = parser::parse("CALL math.add('hi', 2) YIELD result RETURN result").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchemaWithProcs);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::FunctionArgMismatch),
        "expected FunctionArgMismatch for wrong arg type, got: {warnings:?}"
    );
}

#[test]
fn call_procedure_yield_binds_types() {
    // db.stats YIELD nodeCount → Int64, so nodeCount + 'hi' should warn.
    let program =
        parser::parse("CALL db.stats() YIELD nodeCount RETURN nodeCount + 'hello'").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchemaWithProcs);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for Int64 + String from YIELD, got: {warnings:?}"
    );
}

#[test]
fn call_procedure_clean() {
    let program = parser::parse("CALL db.stats() YIELD nodeCount RETURN nodeCount + 1").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchemaWithProcs);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 22. SUM return type promotion
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn sum_int_promotes_to_int64() {
    // SUM(n.age) where age is Int32 → Int64, so comparing with a string should warn.
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) RETURN SUM(n.age) + 'hello'", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for SUM(Int32→Int64) + String, got: {warnings:?}"
    );
}

#[test]
fn sum_int_plus_int_ok() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) RETURN SUM(n.age) + 1", &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 23. ListIndex element type inference
// ════════════════════════════════════════════════════════════════════════════

#[cfg(feature = "cypher")]
#[test]
fn list_index_infers_element_type() {
    // xs[0] where xs: List<Int64> should infer Int64, so adding string warns.
    let warnings = parse_and_check("MATCH (n) LET xs = [1, 2, 3] RETURN xs[0] + 'hi'");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for list[idx] + String, got: {warnings:?}"
    );
}

#[cfg(feature = "cypher")]
#[test]
fn list_index_compatible_ok() {
    let warnings = parse_and_check("MATCH (n) LET xs = [1, 2, 3] RETURN xs[0] + 10");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 24. DML target type check
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn delete_node_ok() {
    let warnings = parse_and_check_with_schema("MATCH (n:Person) DELETE n", &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::DmlTargetMismatch),
        "unexpected DmlTargetMismatch: {warnings:?}"
    );
}

#[test]
fn delete_scalar_warns() {
    let warnings =
        parse_and_check_with_schema("MATCH (n:Person) LET x = n.age DELETE x", &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::DmlTargetMismatch),
        "expected DmlTargetMismatch for scalar DELETE, got: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| {
            w.kind == WarningKind::DmlTargetMismatch && w.code == Some(DML002_TARGET_VALUE)
        }),
        "expected DML002 code for scalar DELETE, got: {warnings:?}"
    );
    let diagnostic = type_diagnostic_from_warning(
        warnings
            .iter()
            .find(|w| w.kind == WarningKind::DmlTargetMismatch)
            .expect("expected DML warning"),
    );
    assert_eq!(diagnostic.code, Some(DML002_TARGET_VALUE));
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Warning);
}

#[test]
fn delete_edge_ok() {
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Person)-[e:KNOWS]->(b:Person) DELETE e",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::DmlTargetMismatch),
        "unexpected DmlTargetMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 25. UNION/EXCEPT/INTERSECT column type compatibility
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn union_compatible_columns_ok() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) RETURN n.age UNION MATCH (m:Person) RETURN m.age",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::SetOpColumnMismatch),
        "unexpected SetOpColumnMismatch: {warnings:?}"
    );
}

#[test]
fn union_incompatible_columns_warns() {
    // n.name is String, m.age is Int32 → incompatible.
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) RETURN n.name UNION MATCH (m:Person) RETURN m.age",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::SetOpColumnMismatch),
        "expected SetOpColumnMismatch for String vs Int, got: {warnings:?}"
    );
}

#[test]
fn union_numeric_promotion_ok() {
    // Int32 UNION Int64 → both numeric, compatible.
    let warnings = parse_and_check("MATCH (n) RETURN 1 UNION MATCH (m) RETURN CAST(2 AS INT8)");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::SetOpColumnMismatch),
        "unexpected SetOpColumnMismatch for numeric promotion: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 26. Record field access type inference
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn record_field_access_infers_type() {
    // {name: 'Alice', age: 30}.age is Int64, adding string should warn.
    let warnings =
        parse_and_check("MATCH (n) LET r = {name: 'Alice', age: 30} RETURN r.age + 'hi'");
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for record field Int + String, got: {warnings:?}"
    );
}

#[test]
fn record_field_access_ok() {
    let warnings = parse_and_check("MATCH (n) LET r = {name: 'Alice', age: 30} RETURN r.age + 1");
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 27. RETURN * propagation via NEXT YIELD
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn return_star_next_yield_propagates_types() {
    // RETURN * should propagate n:Person bindings, so n.age (Int32) + 'hi' warns.
    // Skip validation since the scope checker doesn't expand RETURN *.
    let program =
        parser::parse("MATCH (n:Person) RETURN * NEXT YIELD n MATCH (m) RETURN n.age + 'hi'")
            .unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch after RETURN * NEXT YIELD, got: {warnings:?}"
    );
}

#[test]
fn return_star_next_yield_clean() {
    let program =
        parser::parse("MATCH (n:Person) RETURN * NEXT YIELD n MATCH (m) RETURN n.age + 1").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

#[test]
fn next_yield_hides_non_projected_bindings() {
    let program = parser::parse(
        "MATCH (n:Person)-[:KNOWS]->(m:Person) RETURN n, m NEXT YIELD n RETURN m + 1",
    )
    .unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch from leaked NEXT scope: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 28. Group variables in quantified patterns
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn quantified_parenthesized_node_becomes_list() {
    // Inside ((n:Person)-[e:KNOWS]->(m:Person)){2,5}, n/m/e should be List types.
    // So n + 1 should warn (List + Int).
    let program =
        parser::parse("MATCH ((n:Person)-[e:KNOWS]->(m:Person)){2,5} RETURN n + 1").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for List<Node> + Int, got: {warnings:?}"
    );
}

#[test]
fn non_quantified_parenthesized_node_stays_node() {
    // Without quantifier, (n:Person) is just Node.
    let warnings = parse_and_check_with_schema(
        "MATCH ((n:Person)-[e:KNOWS]->(m:Person)) RETURN n.age + 1",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch for non-quantified pattern: {warnings:?}"
    );
}

#[test]
fn quantified_edge_without_parens_is_path() {
    // -[e:KNOWS]->{2,5} without parens → Path, not List<Edge>.
    let program = parser::parse("MATCH (a:Person)-[e:KNOWS]->{2,5}(b:Person) RETURN e").unwrap();
    let warnings = type_check_with_schema(&program, &TestSchema);
    // e is Path — no mismatch expected for just returning it.
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected warning: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 29. OR narrowing and multi-label property intersection
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn or_narrowing_shared_property_same_type() {
    // Both Person and Company have `name: String`.
    // After OR narrowing, n.name should resolve to String → adding int should warn.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE n IS LABELED Person OR n IS LABELED Company RETURN n.name + 1",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for String + Int after OR narrowing, got: {warnings:?}"
    );
}

#[test]
fn or_narrowing_shared_property_ok() {
    // n.name is String in both Person and Company → String concat is fine.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE n IS LABELED Person OR n IS LABELED Company RETURN n.name || ' suffix'",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch: {warnings:?}"
    );
}

#[test]
fn or_narrowing_disjoint_property_unknown() {
    // Person has `age`, Company does not.
    // After OR narrowing, n.age should be Unknown → no BinaryOpMismatch (Unknown suppresses).
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE n IS LABELED Person OR n IS LABELED Company RETURN n.age + 'hi'",
        &TestSchema,
    );
    // n.age is Unknown because Company doesn't have it → no warning.
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch for Unknown property: {warnings:?}"
    );
}

#[test]
fn and_then_or_narrowing() {
    // AND + OR: n.active IS NOT NULL AND (n IS LABELED Person OR n IS LABELED Company)
    // After narrowing, n.name should resolve to String.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE n.email IS NOT NULL AND (n IS LABELED Person OR n IS LABELED Company) RETURN n.name + 1",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for String + Int in AND+OR, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// 30. Nested OR narrowing (3+ branches)
// ════════════════════════════════════════════════════════════════════════════

#[test]
fn nested_or_three_labels_shared_property() {
    // (Person OR Company) OR Animal — all three have `name: String`.
    // n.name should resolve to String → adding int warns.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE (n IS LABELED Person OR n IS LABELED Company) OR n IS LABELED Animal RETURN n.name + 1",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for String + Int with 3-way OR, got: {warnings:?}"
    );
}

#[test]
fn nested_or_three_labels_disjoint_property() {
    // Person has `age`, Company and Animal don't.
    // n.age should be Unknown after 3-way OR.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE (n IS LABELED Person OR n IS LABELED Company) OR n IS LABELED Animal RETURN n.age + 'hi'",
        &TestSchema,
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "unexpected BinaryOpMismatch — n.age should be Unknown with 3-way OR: {warnings:?}"
    );
}

#[test]
fn nested_or_right_associative() {
    // Person OR (Company OR Animal) — right-associative grouping.
    // All have `name: String` → String + Int warns.
    let warnings = parse_and_check_with_schema(
        "MATCH (n) WHERE n IS LABELED Person OR (n IS LABELED Company OR n IS LABELED Animal) RETURN n.name + 1",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch for String + Int with right-assoc 3-way OR, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// Schema edge direction (UNDIRECTED EDGE / DIRECTED EDGE vs pattern syntax)
// ════════════════════════════════════════════════════════════════════════════

struct UndirectedKnowsSchema;

impl PropertySchema for UndirectedKnowsSchema {
    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        vec![]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        vec![]
    }

    fn edge_is_undirected(&self, label: &str) -> Option<bool> {
        (label == "KNOWS").then_some(true)
    }
}

struct DirectedKnowsSchema;

impl PropertySchema for DirectedKnowsSchema {
    fn node_property_types(&self, _labels: &[String]) -> Vec<(String, ValueType, bool)> {
        vec![]
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        vec![]
    }

    fn edge_is_undirected(&self, label: &str) -> Option<bool> {
        (label == "KNOWS").then_some(false)
    }
}

#[test]
fn insert_directed_arrow_conflicts_undirected_schema() {
    let warnings = parse_and_check_with_schema("INSERT (a)-[:KNOWS]->(b)", &UndirectedKnowsSchema);
    assert!(
        warnings.iter().any(|w| {
            w.kind == WarningKind::SchemaEdgeDirectionMismatch
                && w.code == Some(DML005_INSERT_EDGE_DIRECTION)
        }),
        "expected schema edge direction fatal for INSERT, got: {warnings:?}"
    );
}

#[test]
fn insert_undirected_syntax_conflicts_directed_schema() {
    let warnings = parse_and_check_with_schema("INSERT (a)~[:KNOWS]~(b)", &DirectedKnowsSchema);
    assert!(
        warnings.iter().any(|w| {
            w.kind == WarningKind::SchemaEdgeDirectionMismatch
                && w.code == Some(DML005_INSERT_EDGE_DIRECTION)
        }),
        "expected schema edge direction fatal for INSERT tilde, got: {warnings:?}"
    );
}

#[test]
fn match_directed_arrow_warns_on_undirected_schema() {
    let warnings =
        parse_and_check_with_schema("MATCH (a)-[:KNOWS]->(b) RETURN a", &UndirectedKnowsSchema);
    assert!(
        warnings.iter().any(|w| {
            w.kind == WarningKind::SchemaEdgeDirectionMismatch
                && w.code == Some(DML006_MATCH_EDGE_DIRECTION)
        }),
        "expected MATCH schema edge direction warning, got: {warnings:?}"
    );
}

#[test]
fn inline_call_exported_alias_preserves_type_for_downstream_exprs() {
    let warnings = parse_and_check_with_schema(
        "MATCH (n:Person) CALL { RETURN n AS x } RETURN x.age + 'hi'",
        &TestSchema,
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::BinaryOpMismatch),
        "expected BinaryOpMismatch from exported inline CALL alias, got: {warnings:?}"
    );
}

// ════════════════════════════════════════════════════════════════════════
// Endpoint constraints through the unified label resolution (ADR 0013)
//
// The schema-side constraint construction and the pattern-side endpoint check
// must go through the same label-resolution function (`resolve_node_type_labels`).
// These tests pin the contract on the real DDL-backed schema:
//   - node type names, aliases, and declared labels all resolve to the same
//     runtime label set;
//   - a pattern label outside the graph type vocabulary is open-world and can
//     never falsify an endpoint constraint (the adr0034_inline_edge_scalar_cost_by
//     fixture relies on runtime-only labels like CitySrc/CityDst).
// ════════════════════════════════════════════════════════════════════════

use leaph_gql::ast::Statement;
use leaph_gql::type_check::GraphTypePropertySchema;
use leaph_gql::type_check::types::shown_scale;

fn road_schema() -> GraphTypePropertySchema {
    let ddl = "CREATE GRAPH TYPE road_type { \
               NODE City AS city, NODE Town AS town, \
               DIRECTED EDGE Road LABEL ROAD { distance UINT16 } CONNECTING (city -> town) }";
    let program = parser::parse(ddl).unwrap_or_else(|e| panic!("parse error: {e}"));
    let block = program
        .transaction_activity
        .as_ref()
        .and_then(|a| a.body.as_ref())
        .expect("body");
    match &block.first {
        Statement::CreateGraphType(create) => GraphTypePropertySchema::try_from_definition(
            create
                .nested_definition()
                .expect("nested graph type source"),
        )
        .expect("schema construction"),
        other => panic!("expected CREATE GRAPH TYPE, got {other:?}"),
    }
}

#[test]
fn unified_resolution_maps_type_name_alias_and_label_to_the_same_runtime_labels() {
    let schema = road_schema();
    assert_eq!(
        schema.resolve_node_type_labels("City"),
        Some(vec!["City".to_string()]),
        "node type name resolves to its runtime label set"
    );
    assert_eq!(
        schema.resolve_node_type_labels("city"),
        Some(vec!["City".to_string()]),
        "node type alias resolves to the same runtime label set"
    );
    assert_eq!(
        schema.resolve_node_type_labels("Town"),
        Some(vec!["Town".to_string()]),
    );
    assert_eq!(
        schema.resolve_node_type_labels("CitySrc"),
        None,
        "a label outside the graph type vocabulary is open-world"
    );
}

#[test]
fn endpoint_conflict_with_schema_known_label_is_impossible() {
    // ROAD connects City -> Town per the DDL; a Town→City directed pattern is impossible.
    let warnings = parse_and_check_with_schema(
        "MATCH (a:Town)-[e:ROAD]->(b:City) RETURN a, b",
        &road_schema(),
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "expected ImpossiblePattern for Town-ROAD->City, got: {warnings:?}"
    );
}

#[test]
fn endpoint_schema_known_labels_in_ddl_direction_are_ok() {
    let warnings = parse_and_check_with_schema(
        "MATCH (a:City)-[e:ROAD]->(b:Town) RETURN a, b",
        &road_schema(),
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern for City-ROAD->Town: {warnings:?}"
    );
}

#[test]
fn endpoint_out_of_vocabulary_pattern_label_is_open_world_not_impossible() {
    // CitySrc is a runtime label the graph type never declares (the adr0034 fixture style).
    // The schema cannot know where such a label occurs, so it must not falsify the
    // ROAD endpoint constraint — this is the exact query that regressed as
    // `gql_query rejected: InvalidArgument(...cannot connect :CitySrc...)` before the
    // label-resolution unification.
    let warnings = parse_and_check_with_schema(
        "MATCH (a:CitySrc)-[e:ROAD]->(b) RETURN a, b",
        &road_schema(),
    );
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern for out-of-vocabulary label CitySrc: {warnings:?}"
    );
}

#[test]
fn endpoint_pattern_via_type_alias_resolves_like_the_constraint_side() {
    // `:city` is the node type alias; the constraint side resolves the same reference
    // through the same function, so the pattern must stay compatible.
    let ddl_schema = road_schema();
    let warnings =
        parse_and_check_with_schema("MATCH (a:city)-[e:ROAD]->(b:Town) RETURN a, b", &ddl_schema);
    assert!(
        !warnings
            .iter()
            .any(|w| w.kind == WarningKind::ImpossiblePattern),
        "unexpected ImpossiblePattern for alias-based pattern: {warnings:?}"
    );
}

#[test]
fn warning_fatality_has_one_policy() {
    let impossible = TypeWarning {
        code: None,
        message: "impossible".into(),
        kind: WarningKind::ImpossiblePattern,
        span: None,
        provenance: None,
    };
    assert!(impossible.is_fatal_for_validation());
    assert_eq!(
        type_diagnostic_from_warning(&impossible).severity,
        DiagnosticSeverity::Warning
    );

    let advisory = TypeWarning {
        code: Some("DML004"),
        message: "unknown target".into(),
        kind: WarningKind::DmlTargetMismatch,
        span: None,
        provenance: None,
    };
    assert!(!advisory.is_fatal_for_validation());
    assert_eq!(
        type_diagnostic_from_warning(&advisory).severity,
        DiagnosticSeverity::Warning
    );
}

#[test]
fn numeric_promotion_matches_runtime() {
    use leaph_gql::type_check::types::numeric_promotion;
    let int64 = ValueType::Int64 {
        keyword: Keyword::new("INT64"),
    };
    let int8 = ValueType::Int8 {
        keyword: Keyword::new("INT8"),
    };
    let uint8 = ValueType::Uint8 {
        keyword: Keyword::new("UINT8"),
    };
    let decimal = ValueType::Decimal {
        keyword: Keyword::new("DECIMAL"),
        precision: None,
        scale: None,
    };
    let float = ValueType::Float64 {
        keyword: Keyword::new("FLOAT64"),
    };

    assert!(matches!(
        numeric_promotion(&int64, &decimal),
        Some(ValueType::Decimal { .. })
    ));
    assert!(matches!(
        numeric_promotion(&decimal, &float),
        Some(ValueType::Float64 { .. })
    ));
    assert!(matches!(
        numeric_promotion(&int8, &uint8),
        Some(ValueType::Int16 { .. })
    ));
}

#[test]
#[cfg(feature = "cypher")]
fn infers_cypher_list_and_string_functions() {
    let program = parser::parse(
        "RETURN head([1, 2]) AS h, reverse([1]) AS rl, reverse('ab') AS rs, tail([1]) AS t, \
         split('a,b', ',') AS sp, range(1, 3) AS r",
    )
    .expect("parse");
    validate(&program).expect("validate");
    let block = program
        .transaction_activity
        .as_ref()
        .and_then(|activity| activity.body.as_ref())
        .expect("statement block");
    let columns = infer_statement_block_output_types_with_schema(block, &NoSchema);
    let shown: Vec<String> = columns
        .iter()
        .map(|(name, ty)| format!("{name}: {ty:?}"))
        .collect();
    let int = r#"Scalar(Int64 { keyword: Keyword("INT64") })"#;
    let string = "Scalar(String { min_length: None, max_length: None })";
    assert_eq!(
        shown,
        [
            format!("h: {int}"),
            format!("rl: TypedList({int})"),
            format!("rs: {string}"),
            format!("t: TypedList({int})"),
            format!("sp: TypedList({string})"),
            format!("r: TypedList({int})"),
        ]
    );
}

#[test]
fn null_beside_others_is_of_their_type() {
    let program = parser::parse("RETURN [1, NULL] AS l, COALESCE(NULL, 'a') AS c, [NULL] AS n")
        .expect("parse");
    validate(&program).expect("validate");
    let block = program
        .transaction_activity
        .as_ref()
        .and_then(|activity| activity.body.as_ref())
        .expect("statement block");
    let columns = infer_statement_block_output_types_with_schema(block, &NoSchema);
    let shown: Vec<String> = columns.iter().map(|(_, ty)| format!("{ty:?}")).collect();
    let int = r#"Scalar(Int64 { keyword: Keyword("INT64") })"#;
    assert_eq!(
        shown,
        [
            format!("TypedList({int})").as_str(),
            "Scalar(String { min_length: None, max_length: None })",
            "TypedList(Scalar(Null))",
        ]
    );
}

#[test]
#[cfg(feature = "cypher")]
fn refuses_cypher_functions_with_the_wrong_arity() {
    let check = |query: &str| validate(&parser::parse(query).expect("parse"));
    assert!(check("RETURN substring('abc', 1) AS s, substring('abc', 1, 1) AS t").is_ok());
    let error = check("RETURN replace('abc', 'b') AS s")
        .expect_err("two arguments")
        .to_string();
    assert!(
        error.contains("replace() takes 3 argument(s), got 2"),
        "{error}"
    );
    let error = check("RETURN RANGE(1) AS s")
        .expect_err("one argument")
        .to_string();
    assert!(
        error.contains("range() takes 2 to 3 argument(s), got 1"),
        "{error}"
    );
    assert!(check("RETURN my.head(1, 2) AS s").is_ok());
}

/// The type of `expression` as `DECIMAL(38, 2)`, `DECIMAL`, or the name of another.
fn shown_type(expression: &str) -> String {
    let program = parser::parse(&format!("RETURN {expression} AS value")).expect("parse");
    let body = (program.transaction_activity.as_ref())
        .and_then(|transaction| transaction.body.as_ref())
        .expect("a body");
    let columns = infer_statement_block_output_types_with_schema(body, &NoSchema);
    let (_, ty) = columns.into_iter().next().expect("a column");
    match leaph_gql::type_check::types::scalar_type(&ty) {
        Some(ValueType::Decimal {
            precision: Some(precision),
            scale: Some(scale),
            ..
        }) => format!("DECIMAL({precision}, {scale})"),
        Some(ValueType::Decimal { .. }) => "DECIMAL".to_owned(),
        Some(ValueType::Int64 { .. }) => "INT64".to_owned(),
        Some(ValueType::Float64 { .. }) => "FLOAT64".to_owned(),
        _ => format!("{ty:?}"),
    }
}

#[test]
#[cfg(feature = "decimal")]
fn a_decimal_result_has_the_digits_of_what_it_is_made_of() {
    let price = "CAST(1 AS DECIMAL(10, 2))";
    let rate = "CAST(1 AS DECIMAL(6, 3))";
    let any = "CAST(1 AS DECIMAL)";
    for (expression, shown) in [
        (format!("{price} + {rate}"), "DECIMAL(38, 3)"),
        (format!("1 - {price}"), "DECIMAL(38, 2)"),
        (format!("{price} * {rate}"), "DECIMAL(38, 5)"),
        (format!("{price} * 3"), "DECIMAL(38, 2)"),
        (format!("{price} * 1.05M"), "DECIMAL(38, 4)"),
        (format!("{price} + {any}"), "DECIMAL"),
        (format!("{price} / 3"), "DECIMAL"),
        ("1 / 3".to_owned(), "DECIMAL"),
        (format!("{price} * 1.05"), "FLOAT64"),
        (format!("SUM({price})"), "DECIMAL(38, 2)"),
        (format!("MAX({price} * 2)"), "DECIMAL(38, 2)"),
        (format!("AVG({price})"), "DECIMAL"),
        ("AVG(1)".to_owned(), "DECIMAL"),
        ("AVG(1.5)".to_owned(), "FLOAT64"),
        ("PERCENTILE_DISC(1, 0.5)".to_owned(), "INT64"),
        (format!("MOD({price}, {rate})"), "DECIMAL(38, 3)"),
        ("MOD(7, 2)".to_owned(), "INT64"),
        ("MOD(7.5, 2)".to_owned(), "FLOAT64"),
        (format!("FLOOR({price} * 2)"), "DECIMAL(38, 0)"),
        (format!("ABS({price} * 2)"), "DECIMAL(38, 2)"),
        (format!("COALESCE({price}, 0)"), "DECIMAL(38, 2)"),
        (
            format!("CASE WHEN true THEN {price} ELSE {rate} END"),
            "DECIMAL(38, 3)",
        ),
        (format!("COALESCE({price}, {any})"), "DECIMAL"),
        (format!("{price} UNION ALL RETURN {rate}"), "DECIMAL(38, 3)"),
        (format!("{price} UNION ALL RETURN $rate"), "DECIMAL"),
    ] {
        // The name of the first branch's column, which the helper gives to the last.
        let expression = expression.replace(" UNION", " AS value UNION");
        assert_eq!(shown_type(&expression), shown, "{expression}");
    }
}

#[test]
#[cfg(feature = "decimal")]
fn a_parameter_beside_a_decimal_is_not_held_to_its_digits() {
    use leaph_gql::type_check::{Type, guess_parameter_types_with_schema, types::decimal_vt};
    let price = "CAST(1 AS DECIMAL(10, 2))";
    let program = parser::parse(&format!(
        "MATCH (p) WHERE {price} = $compared RETURN {price} * $reckoned AS value"
    ))
    .expect("parse");
    let types =
        guess_parameter_types_with_schema(&program, &NoSchema, std::collections::BTreeMap::new());
    for name in ["compared", "reckoned"] {
        assert_eq!(types.get(name), Some(&Type::Scalar(decimal_vt(None))));
    }
}

/// Numbers of several types are all of the widest of them, which is what a parameter beside them is.
#[test]
#[cfg(feature = "cypher")]
fn a_parameter_beside_numbers_of_several_types_is_a_number() {
    use leaph_gql::ast::ValueType;
    use leaph_gql::type_check::{Type, guess_parameter_types_with_schema};
    let program = parser::parse(
        "MATCH (p) WHERE COALESCE(CAST(1 AS INT32), CAST(0 AS INT64)) < $compared \
         AND COALESCE(CAST(1 AS INT32), CAST(0 AS INT64)) IN [1, $listed] \
         AND ($twice = CAST(1 AS INT32) OR $twice = CAST(0 AS INT64)) \
         AND $sought IN [COALESCE(CAST(1 AS INT32), CAST(0 AS INT64))] \
         RETURN COALESCE(CAST(1 AS INT32), CAST(0 AS INT64)) + $added AS a, \
         COALESCE($first, COALESCE(CAST(1 AS INT32), CAST(0 AS INT64))) AS b, \
         COALESCE(CAST(1 AS INT32), 'a') + $odd AS c",
    )
    .expect("parse");
    let types =
        guess_parameter_types_with_schema(&program, &NoSchema, std::collections::BTreeMap::new());
    for name in ["compared", "listed", "twice", "sought", "added", "first"] {
        let ty = types.get(name);
        assert!(
            matches!(ty, Some(Type::Scalar(ValueType::Int64 { .. }))),
            "{name}: {ty:?}"
        );
    }
    assert_eq!(types.get("odd").filter(|ty| **ty != Type::Unknown), None);
}

/// What the client says of a parameter stays, and tells of what is beside it.
#[test]
fn a_type_that_is_told_stays_and_tells_of_what_is_beside_it() {
    use leaph_gql::ast::ValueType;
    use leaph_gql::type_check::{Type, guess_parameter_types_with_schema};
    let program = parser::parse("MATCH (p) WHERE $a = $b AND $c = 1 RETURN p").expect("parse");
    let date = Type::Scalar(ValueType::Date);
    let told = [("a", date.clone()), ("c", date.clone())];
    let told = told.map(|(name, ty)| (name.to_owned(), ty));
    let types = guess_parameter_types_with_schema(&program, &NoSchema, told.into());
    for name in ["a", "b", "c"] {
        assert_eq!(types.get(name), Some(&date), "{name}");
    }
}

/// The digits after the point that a column of `DECIMAL(10, 2)` is written with go along with what
/// is reckoned from it, and stop at a division, whose digits nobody declared.
#[test]
#[cfg(feature = "decimal")]
fn a_column_tells_how_many_digits_its_decimals_are_written_with() {
    let ddl = "CREATE GRAPH TYPE shop { NODE Item LABEL Item \
               { price DECIMAL(10, 2) NOT NULL, rate DECIMAL(5, 3), loose DECIMAL, n INT64 } }";
    let program = parser::parse(ddl).expect("graph type");
    let block = (program.transaction_activity.as_ref())
        .and_then(|activity| activity.body.as_ref())
        .expect("statement block");
    let Statement::CreateGraphType(create) = &block.first else {
        panic!("a graph type");
    };
    let schema = GraphTypePropertySchema::try_from_definition(
        create.nested_definition().expect("definition"),
    )
    .expect("schema");
    let scale = |expression: &str| {
        let query = format!("MATCH (i:Item) RETURN {expression} AS x");
        let program = parser::parse(&query).expect("parse");
        let block = (program.transaction_activity.as_ref())
            .and_then(|activity| activity.body.as_ref())
            .expect("statement block");
        let columns = infer_statement_block_output_types_with_schema(block, &schema);
        shown_scale(&columns[0].1)
    };
    assert_eq!(scale("i.price"), Some(2));
    assert_eq!(scale("i.price + i.n"), Some(2));
    assert_eq!(scale("i.price * i.rate"), Some(5));
    assert_eq!(scale("SUM(i.price)"), Some(2));
    assert_eq!(scale("MAX(i.rate)"), Some(3));
    assert_eq!(scale("CAST(i.loose AS DECIMAL(9, 4))"), Some(4));
    for unknown in ["i.price / i.rate", "AVG(i.price)", "i.loose", "i.n", "i"] {
        assert_eq!(scale(unknown), None, "{unknown}");
    }
}

/// The planner names a column without `AS` by its expression, so the types have that name, too.
#[test]
fn a_column_without_a_name_of_its_own_is_named_by_its_expression() {
    let program =
        parser::parse("MATCH (i) RETURN i, i.price, i.price + 1, i.n AS n").expect("parse");
    let block = (program.transaction_activity.as_ref())
        .and_then(|activity| activity.body.as_ref())
        .expect("statement block");
    let columns = infer_statement_block_output_types_with_schema(block, &NoSchema);
    let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["i", "i.price", "expr", "n"]);
}

#[test]
fn what_is_drawn_has_a_type_whatever_the_schema() {
    let warned = |gql: &str| {
        let program = parser::parse(gql).unwrap();
        let warnings = type_check_with_schema(&program, &TestSchema);
        warnings.into_iter().map(|w| w.kind).collect::<Vec<_>>()
    };
    let sum = |name: &str| format!("CALL {name}() YIELD value AS v RETURN v + 1");
    assert_eq!(warned(&sum("random")), []);
    assert_eq!(warned(&sum("anything")), []);
    assert_ne!(warned(&sum("uuidv7")), []);
    let given = warned("CALL random(1) YIELD value RETURN value");
    assert_eq!(given, [WarningKind::FunctionArgMismatch]);
}
