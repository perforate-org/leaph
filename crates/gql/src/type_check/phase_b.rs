use std::collections::BTreeMap;

use crate::ast::{
    GqlProgram, LinearQueryStatement, ResultStatement, ReturnBody, SelectBody, SetQuantifier,
    Statement, StatementBlock,
};
use crate::program_modification::statement_requires_write_path;

use super::env::TypeEnv;
use super::{
    BindingKind, EdgeTypeInfo, NoSchema, NodeTypeInfo, PathTypeInfo, PropertySchema, Type,
    check_linear_query, check_program, check_statement, constraint, expr_contains_aggregate,
    infer_statement_output_types, scope_after_next,
};

/// Run constraint-based (Phase B) type checking with schema awareness.
///
/// This collects typed constraints from all expressions, then solves them
/// in a separate pass. Warnings are prefixed with `[phase-b]` to distinguish
/// them from the direct-inference (Phase A) warnings.
pub fn type_check_phase_b(
    program: &GqlProgram,
    schema: &dyn PropertySchema,
) -> Vec<super::TypeWarning> {
    let mut env = TypeEnv::new(schema);
    check_program(&mut env, program);

    if let Some(ref ta) = program.transaction_activity
        && let Some(ref body) = ta.body
    {
        let mut cset = constraint::ConstraintSet::new();
        collect_constraints_from_block(&mut cset, TypeEnv::new(schema), body);
        cset.solve(&mut env);
    }
    env.warnings
}

/// Infer value-parameter types from schema-aware expression constraints.
///
/// A parameter used with a typed graph property can inherit that property's type, for example
/// u.age = $age. Unconstrained parameters are omitted. Conflicting constraints are represented
/// as a union and remain the host's responsibility to accept or reject.
pub fn infer_parameter_types_with_schema(
    program: &GqlProgram,
    schema: &dyn PropertySchema,
) -> BTreeMap<String, Type> {
    parameter_constraints(program, schema, &BTreeMap::new())
        .parameter_types()
        .clone()
}

/// As [`infer_parameter_types_with_schema`], and for a parameter that has no constraint the type
/// that it most likely has: of the number that it is reckoned with, or that it is cast to.
///
/// For a host that must read a value by one type and is told none, as one with SQL clients is. The
/// types that it is `told` stay, and others go by them.
pub fn guess_parameter_types_with_schema(
    program: &GqlProgram,
    schema: &dyn PropertySchema,
    told: BTreeMap<String, Type>,
) -> BTreeMap<String, Type> {
    let mut types = parameter_constraints(program, schema, &told).into_likely_types();
    types.extend(told);
    types
}

/// What `program` says of its parameters but of those that it is `told` the types of.
fn parameter_constraints(
    program: &GqlProgram,
    schema: &dyn PropertySchema,
    told: &BTreeMap<String, Type>,
) -> constraint::ConstraintSet {
    let mut constraints = constraint::ConstraintSet::new();
    let transaction = program.transaction_activity.as_ref();
    if let Some(body) = transaction.and_then(|transaction| transaction.body.as_ref()) {
        let env = TypeEnv::with_parameters(schema, told.clone());
        collect_constraints_from_block(&mut constraints, env, body);
    }
    constraints
}

#[must_use]
pub fn infer_linear_query_binding_kinds(
    query: &LinearQueryStatement,
) -> BTreeMap<String, BindingKind> {
    infer_linear_query_binding_kinds_with_schema(query, &NoSchema)
}

pub fn infer_linear_query_binding_kinds_with_schema(
    query: &LinearQueryStatement,
    schema: &dyn PropertySchema,
) -> BTreeMap<String, BindingKind> {
    infer_linear_query_binding_kinds_with_seed(query, schema, &BTreeMap::new())
}

pub fn infer_linear_query_binding_kinds_with_seed(
    query: &LinearQueryStatement,
    schema: &dyn PropertySchema,
    seed: &BTreeMap<String, BindingKind>,
) -> BTreeMap<String, BindingKind> {
    let mut env = TypeEnv::new(schema);
    seed_env_with_binding_kinds(&mut env, seed);
    check_linear_query(&mut env, query);
    binding_kinds_from_env(&env)
}

/// Like [`infer_linear_query_binding_kinds`], but also returns type warnings from the same
/// `check_linear_query` pass so callers can avoid running it twice.
#[must_use]
pub fn infer_linear_query_binding_kinds_and_warnings(
    query: &LinearQueryStatement,
) -> (BTreeMap<String, BindingKind>, Vec<super::TypeWarning>) {
    infer_linear_query_binding_kinds_and_warnings_with_seed(query, &NoSchema, &BTreeMap::new())
}

pub fn infer_linear_query_binding_kinds_and_warnings_with_schema(
    query: &LinearQueryStatement,
    schema: &dyn PropertySchema,
) -> (BTreeMap<String, BindingKind>, Vec<super::TypeWarning>) {
    infer_linear_query_binding_kinds_and_warnings_with_seed(query, schema, &BTreeMap::new())
}

pub fn infer_linear_query_binding_kinds_and_warnings_with_seed(
    query: &LinearQueryStatement,
    schema: &dyn PropertySchema,
    seed: &BTreeMap<String, BindingKind>,
) -> (BTreeMap<String, BindingKind>, Vec<super::TypeWarning>) {
    let mut env = TypeEnv::new(schema);
    seed_env_with_binding_kinds(&mut env, seed);
    check_linear_query(&mut env, query);
    (binding_kinds_from_env(&env), env.warnings)
}

#[must_use]
pub fn infer_statement_block_binding_kinds(
    block: &StatementBlock,
) -> Vec<BTreeMap<String, BindingKind>> {
    infer_statement_block_binding_kinds_with_schema(block, &NoSchema)
}

/// The kinds of the bindings each statement of `block` begins with.
///
/// A statement after `NEXT` sees the result of the one before it and nothing else, as the standard
/// has it. One exception lets a block that goes on to write name what was matched but not returned,
/// where each row of the result still stands for one match: it is neither distinct nor grouped.
pub fn infer_statement_block_binding_kinds_with_schema(
    block: &StatementBlock,
    schema: &dyn PropertySchema,
) -> Vec<BTreeMap<String, BindingKind>> {
    let mut env = TypeEnv::new(schema);
    let mut per_statement = Vec::with_capacity(1 + block.next.len());
    per_statement.push(binding_kinds_from_env(&env));

    let mut previous = &block.first;
    check_statement(&mut env, previous);
    for (index, next) in block.next.iter().enumerate() {
        let outputs = infer_statement_output_types(&env, previous);
        let mut scope = scope_after_next(&outputs, next);
        let later = block.next.iter().skip(index).map(|next| &next.statement);
        if next.yield_items.is_none() && passes_graph_bindings(previous, later) {
            for (name, ty) in env.bindings.iter() {
                if !scope.contains_key(name) {
                    scope.insert(name.clone(), ty.clone());
                }
            }
        }
        env.replace_scope(scope);

        per_statement.push(binding_kinds_from_env(&env));
        previous = &next.statement;
        check_statement(&mut env, previous);
    }

    per_statement
}

/// Whether the bindings that `previous` does not return pass its `NEXT` all the same: an extension
/// for blocks whose `later` statements write, so that they can name what was matched.
///
/// They pass only where each row of the result still stands for one match. A result that is
/// distinct, grouped or put together of several has no such rows: to keep the bindings beside it
/// would change which rows there are.
fn passes_graph_bindings<'a>(
    previous: &Statement,
    mut later: impl Iterator<Item = &'a Statement>,
) -> bool {
    let is_row_per_match = match previous {
        Statement::Query(query) => {
            query.rest.is_empty() && query.left.result.as_ref().is_none_or(is_row_per_match)
        }
        _ => true,
    };
    is_row_per_match && later.any(statement_requires_write_path)
}

fn is_row_per_match(result: &ResultStatement) -> bool {
    let (quantifier, items, group_by, having) = match result {
        ResultStatement::Return(ret) => match &ret.body {
            ReturnBody::Items {
                items,
                group_by,
                having,
                ..
            } => (ret.set_quantifier, items.as_slice(), group_by, having),
            ReturnBody::Star => return ret.set_quantifier != SetQuantifier::Distinct,
            #[cfg(feature = "cypher")]
            ReturnBody::NoBindings => return ret.set_quantifier != SetQuantifier::Distinct,
        },
        ResultStatement::Select(select) => match &select.body {
            SelectBody::Star {
                group_by, having, ..
            } => (select.set_quantifier, [].as_slice(), group_by, having),
            SelectBody::Items {
                items,
                group_by,
                having,
                ..
            } => (select.set_quantifier, items.as_slice(), group_by, having),
        },
        ResultStatement::Finish => return true,
    };
    quantifier != SetQuantifier::Distinct
        && group_by.is_none()
        && having.is_none()
        && !items.iter().any(|item| expr_contains_aggregate(&item.expr))
}

pub(super) fn binding_kinds_from_env(env: &TypeEnv<'_>) -> BTreeMap<String, BindingKind> {
    env.bindings
        .iter()
        .map(|(name, ty)| (name.clone(), super::binding_kind_from_type(ty)))
        .collect()
}

/// Collects the constraints of the statements of `block`, each of which sees what the one before it
/// returns.
fn collect_constraints_from_block(
    cset: &mut constraint::ConstraintSet,
    mut env: TypeEnv<'_>,
    block: &StatementBlock,
) {
    let mut statement = &block.first;
    for next in &block.next {
        check_statement(&mut env, statement);
        collect_constraints_from_statement(cset, &env, statement);
        let outputs = infer_statement_output_types(&env, statement);
        env.replace_scope(scope_after_next(&outputs, next));
        statement = &next.statement;
    }
    check_statement(&mut env, statement);
    collect_constraints_from_statement(cset, &env, statement);
}

fn collect_constraints_from_statement(
    cset: &mut constraint::ConstraintSet,
    env: &TypeEnv<'_>,
    stmt: &Statement,
) {
    match stmt {
        Statement::Query(cq) => cset.collect_from_composite_query(env, cq),
        Statement::Insert(insert) => cset.collect_from_insert(env, insert),
        Statement::Set(set) => cset.collect_from_set_items(env, &set.items),
        _ => {}
    }
}

pub(super) fn seed_env_with_binding_kinds(
    env: &mut TypeEnv<'_>,
    seed: &BTreeMap<String, BindingKind>,
) {
    for (name, kind) in seed {
        env.bind(name.clone(), type_from_binding_kind(*kind));
    }
}

fn type_from_binding_kind(kind: BindingKind) -> Type {
    match kind {
        BindingKind::Node => Type::Node(NodeTypeInfo::from_labels(Vec::new())),
        BindingKind::Edge => Type::Edge(EdgeTypeInfo::from_label(None)),
        BindingKind::Path => Type::Path(PathTypeInfo::default()),
        BindingKind::Value | BindingKind::Unknown => Type::Unknown,
    }
}

#[cfg(test)]
mod parameter_inference_tests {
    use super::*;
    use crate::ast::{Keyword, ValueType};

    struct UserSchema;

    impl PropertySchema for UserSchema {
        fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
            if labels.iter().any(|label| label == "User") {
                vec![(
                    "age".into(),
                    ValueType::Int32 {
                        keyword: Keyword::new("INT32"),
                    },
                    true,
                )]
            } else if labels.iter().any(|label| label == "Genre") {
                vec![(
                    "name".into(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    true,
                )]
            } else if labels.iter().any(|label| label == "Film") {
                vec![(
                    "synopsis".into(),
                    ValueType::String {
                        min_length: None,
                        max_length: None,
                    },
                    false,
                )]
            } else {
                vec![]
            }
        }

        fn edge_property_types(&self, label: &str) -> Vec<(String, ValueType, bool)> {
            if label == "RATED" {
                vec![(
                    "score".into(),
                    ValueType::Float64 {
                        keyword: Keyword::new("FLOAT64"),
                    },
                    true,
                )]
            } else {
                vec![]
            }
        }
    }

    #[test]
    fn infers_parameter_type_from_typed_node_property() {
        let program = crate::parser::parse("MATCH (u:User) WHERE u.age = $age RETURN u.age")
            .expect("query should parse");
        let inferred = infer_parameter_types_with_schema(&program, &UserSchema);
        assert_eq!(
            inferred.get("age"),
            Some(&Type::NonNull(Box::new(Type::Scalar(ValueType::Int32 {
                keyword: Keyword::new("INT32"),
            }))))
        );
    }

    #[test]
    fn infers_parameter_type_from_inline_node_property() {
        // The pattern's inline property map binds the parameter exactly like a WHERE equality.
        let program = crate::parser::parse("MATCH (g:Genre {name: $genre}) RETURN g.name")
            .expect("query should parse");
        let inferred = infer_parameter_types_with_schema(&program, &UserSchema);
        assert_eq!(
            inferred.get("genre"),
            Some(&Type::NonNull(Box::new(Type::Scalar(ValueType::String {
                min_length: None,
                max_length: None,
            }))))
        );
    }

    #[test]
    fn inline_node_property_parameter_is_nullable_when_the_property_is() {
        let program = crate::parser::parse("MATCH (f:Film {synopsis: $topic}) RETURN f.synopsis")
            .expect("query should parse");
        let inferred = infer_parameter_types_with_schema(&program, &UserSchema);
        assert_eq!(
            inferred.get("topic"),
            Some(&Type::Scalar(ValueType::String {
                min_length: None,
                max_length: None,
            }))
        );
    }

    #[test]
    fn infers_parameter_type_from_inline_edge_property() {
        let program =
            crate::parser::parse("MATCH (a:User)-[e:RATED {score: $score}]->(b:User) RETURN b.age")
                .expect("query should parse");
        let inferred = infer_parameter_types_with_schema(&program, &UserSchema);
        assert_eq!(
            inferred.get("score"),
            Some(&Type::NonNull(Box::new(Type::Scalar(ValueType::Float64 {
                keyword: Keyword::new("FLOAT64"),
            }))))
        );
    }

    #[test]
    fn infers_parameter_types_from_what_is_written() {
        let int = Type::NonNull(Box::new(Type::Scalar(ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        })));
        for text in [
            "INSERT (:User {age: $x})",
            "MATCH (u:User) SET u.age = $x",
            "USE g INSERT (:User {age: $x})",
            "MATCH (u:User) LET x = $x SET u.age = x",
        ] {
            let program = crate::parser::parse(text).expect("query should parse");
            let inferred = infer_parameter_types_with_schema(&program, &UserSchema);
            assert_eq!(inferred.get("x"), Some(&int), "{text}");
        }
    }

    #[test]
    fn a_parameter_that_is_reckoned_with_is_only_guessed() {
        let program =
            crate::parser::parse("MATCH (g:Genre) RETURN 1 + $x AS a, CAST($y AS DATE) AS b")
                .expect("query should parse");
        assert!(infer_parameter_types_with_schema(&program, &UserSchema).is_empty());
        let guessed = guess_parameter_types_with_schema(&program, &UserSchema, BTreeMap::new());
        assert!(matches!(guessed.get("x"), Some(Type::Scalar(_))));
        assert_eq!(guessed.get("y"), Some(&Type::Scalar(ValueType::Date)));
    }

    #[test]
    fn inline_property_of_an_unknown_property_is_not_invented() {
        let program = crate::parser::parse("MATCH (g:Genre {unknown: $x}) RETURN g.name")
            .expect("query should parse");
        let inferred = infer_parameter_types_with_schema(&program, &UserSchema);
        assert!(!inferred.contains_key("x"));
    }
}

#[cfg(test)]
mod next_scope_tests {
    use super::*;

    /// The names bound where the last statement of `input` begins.
    fn last_scope(input: &str) -> Vec<String> {
        let block = crate::parser::parse(input)
            .expect("query should parse")
            .transaction_activity
            .and_then(|activity| activity.body)
            .expect("query should hold a statement block");
        infer_statement_block_binding_kinds(&block)
            .last()
            .expect("a block has a statement")
            .keys()
            .cloned()
            .collect()
    }

    #[test]
    fn a_read_sees_the_columns_of_the_result() {
        for (input, scope) in [
            ("MATCH (a)-[e]->(b) RETURN b NEXT RETURN 1", vec!["b"]),
            ("MATCH (a)-[e]->(b) RETURN b AS c NEXT RETURN 1", vec!["c"]),
            (
                "MATCH (a)-[e]->(b) RETURN * NEXT RETURN 1",
                vec!["a", "b", "e"],
            ),
            (
                "MATCH (a)-[e]->(b) SET a.x = 1 NEXT RETURN 1",
                vec!["a", "b", "e"],
            ),
            ("MATCH (a)-[e]->(b) RETURN 1 + 1 NEXT RETURN 1", vec![]),
            ("MATCH (a)-[e]->(b) RETURN a.x NEXT RETURN 1", vec!["a.x"]),
            (
                "MATCH (a)-[e]->(b) RETURN a, b NEXT YIELD b AS c RETURN 1",
                vec!["c"],
            ),
        ] {
            assert_eq!(last_scope(input), scope, "{input}");
        }
    }

    #[test]
    fn a_write_sees_what_each_row_was_matched_with() {
        for input in [
            "MATCH (a)-[e]->(b) RETURN b NEXT INSERT (a)-[:F]->(b)",
            "MATCH (a)-[e]->(b) RETURN b NEXT FILTER TRUE RETURN b NEXT INSERT (a)-[:F]->(b)",
            "MATCH (a)-[e]->(b) INSERT (a)-[:G]->(b) NEXT INSERT (a)-[:F]->(b)",
        ] {
            assert_eq!(last_scope(input), ["a", "b", "e"], "{input}");
        }
    }

    #[test]
    fn a_write_sees_no_more_than_a_result_put_together_of_rows() {
        for input in [
            "MATCH (a)-[e]->(b) RETURN DISTINCT b NEXT INSERT (a)-[:F]->(b)",
            "MATCH (a)-[e]->(b) RETURN b GROUP BY b NEXT INSERT (a)-[:F]->(b)",
            "MATCH (a)-[e]->(b) RETURN b UNION ALL MATCH (b) RETURN b NEXT INSERT (a)-[:F]->(b)",
            "MATCH (a)-[e]->(b) RETURN a, b NEXT YIELD b INSERT (a)-[:F]->(b)",
        ] {
            assert_eq!(last_scope(input), ["b"], "{input}");
        }
        assert_eq!(
            last_scope("MATCH (a)-[e]->(b) RETURN b, count(*) AS n NEXT INSERT (a)-[:F]->(b)"),
            ["b", "n"]
        );
    }
}
