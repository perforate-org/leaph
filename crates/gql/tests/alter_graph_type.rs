//! `ALTER GRAPH TYPE` (Gleaph extension): parsing, formatting and applying the changes.

#![cfg(feature = "gleaph")]

use leaph_gql::ast::{
    ElementKind, GqlProgram, GraphTypeAlteration, GraphTypeDefinition, GraphTypeElement,
    PropertyChange, Statement, ValueType,
};
use leaph_gql::parser;
use leaph_gql::validate::{alter_graph_type, validate};

fn program(source: &str) -> GqlProgram {
    let program =
        parser::parse(source).unwrap_or_else(|e| panic!("parse failed: {e}\ninput: {source}"));
    validate(&program).unwrap_or_else(|e| panic!("validate failed: {e}\ninput: {source}"));
    program
}

fn statement(program: &GqlProgram) -> &Statement {
    let Some(activity) = &program.transaction_activity else {
        panic!("expected a statement");
    };
    let Some(body) = &activity.body else {
        panic!("expected a statement");
    };
    &body.first
}

fn alterations(source: &str) -> Vec<GraphTypeAlteration> {
    let program = program(source);
    let Statement::AlterGraphType(alter) = statement(&program) else {
        panic!("expected ALTER GRAPH TYPE");
    };
    alter.alterations.clone()
}

fn definition(source: &str) -> GraphTypeDefinition {
    let program = program(source);
    let Statement::CreateGraphType(create) = statement(&program) else {
        panic!("expected CREATE GRAPH TYPE");
    };
    let Some(definition) = create.nested_definition() else {
        panic!("expected a nested definition");
    };
    definition.clone()
}

const SOCIAL: &str = "CREATE GRAPH TYPE social { \
    NODE Person LABEL PERSON { name STRING NOT NULL, age INT64 }, \
    NODE City LABEL CITY { name STRING }, \
    DIRECTED EDGE LivesIn LABEL LIVES_IN CONNECTING (Person -> City) }";

#[test]
fn every_alteration_parses() {
    let parsed = alterations(
        "ALTER GRAPH TYPE social \
         ADD NODE Company LABEL Company { name STRING }, \
         DROP EDGE TYPE LivesIn, \
         ALTER NODE TYPE Person ADD PROPERTY email STRING DEFAULT 'none', \
         ALTER NODE TYPE Person DROP PROPERTY age, \
         ALTER NODE TYPE Person ALTER PROPERTY name DROP NOT NULL, \
         ALTER NODE TYPE City ALTER PROPERTY name SET DEFAULT 'unknown', \
         ALTER NODE TYPE City ALTER PROPERTY name SET TYPE STRING(9)",
    );
    assert_eq!(parsed.len(), 7);
    let Some(GraphTypeAlteration::DropElement(dropped)) = parsed.get(1) else {
        panic!("expected DROP EDGE TYPE, got {parsed:?}");
    };
    assert_eq!(dropped.kind, ElementKind::Edge);
    assert_eq!(dropped.name, "LivesIn");
    let Some(GraphTypeAlteration::AddProperty { property, .. }) = parsed.get(2) else {
        panic!("expected ADD PROPERTY, got {parsed:?}");
    };
    assert!(property.default_value.is_some());
    let Some(GraphTypeAlteration::AlterProperty { change, .. }) = parsed.get(4) else {
        panic!("expected ALTER PROPERTY, got {parsed:?}");
    };
    assert_eq!(change, &PropertyChange::DropNotNull);
}

#[test]
fn an_alteration_needs_a_known_form() {
    assert!(parser::parse("ALTER GRAPH TYPE social RENAME TO other").is_err());
    assert!(
        parser::parse("ALTER GRAPH TYPE social ALTER NODE TYPE Person ALTER PROPERTY age SET")
            .is_err()
    );
    // Two changes, not one.
    let source = "ALTER GRAPH TYPE t ALTER NODE TYPE P ALTER PROPERTY a SET TYPE INT64 NOT NULL";
    assert!(parser::parse(source).is_err());
}

#[cfg(feature = "format")]
#[test]
fn formatting_is_stable() {
    use leaph_gql::format::{FormatOptions, format_program};

    let source = "ALTER GRAPH social ADD (:Company { name STRING INLINE }), \
                  ALTER NODE TYPE Person ADD PROPERTY score INT64 NOT NULL DEFAULT 0, \
                  ALTER NODE TYPE Person ALTER PROPERTY age SET NOT NULL, \
                  ALTER NODE TYPE Person ALTER PROPERTY age SET TYPE INT16, \
                  DROP NODE TYPE City";
    let formatted = format_program(&program(source), &FormatOptions::default()).expect("format");
    let again =
        format_program(&program(&formatted), &FormatOptions::default()).expect("format again");
    assert_eq!(again, formatted);
    assert_eq!(alterations(&formatted).len(), 5);
}

#[test]
fn changes_apply_in_order() {
    let altered = alter_graph_type(
        &definition(SOCIAL),
        &alterations(
            "ALTER GRAPH TYPE social \
             ADD NODE Company LABEL Company { name STRING }, \
             ALTER NODE TYPE Person ADD PROPERTY email STRING, \
             ALTER NODE TYPE Person DROP PROPERTY age, \
             ALTER NODE TYPE Person ALTER PROPERTY name DROP NOT NULL, \
             ALTER NODE TYPE Person ALTER PROPERTY name SET TYPE INT16",
        ),
    )
    .expect("alter");
    assert_eq!(altered.elements.len(), 4);
    let Some(GraphTypeElement::Node(person)) = altered.elements.first() else {
        panic!("expected Person first");
    };
    let properties: Vec<(&str, bool)> = person
        .properties
        .iter()
        .map(|property| (property.name.as_str(), property.not_null))
        .collect();
    assert_eq!(properties, [("name", false), ("email", false)]);
    let name = person.properties.first().expect("a property");
    assert!(matches!(name.value_type, ValueType::Int16 { .. }));
}

#[test]
fn a_type_can_be_named_by_its_only_label() {
    let base = definition("CREATE GRAPH TYPE t { (:Person { name STRING }) }");
    let altered = alter_graph_type(
        &base,
        &alterations("ALTER GRAPH TYPE t ALTER NODE TYPE Person ADD PROPERTY age INT64"),
    )
    .expect("alter");
    let Some(GraphTypeElement::Node(person)) = altered.elements.first() else {
        panic!("expected a node type");
    };
    assert_eq!(person.properties.len(), 2);
}

#[test]
fn changes_that_break_the_type_are_refused() {
    let base = definition(SOCIAL);
    for source in [
        // An edge type still connects City.
        "ALTER GRAPH TYPE social DROP NODE TYPE City",
        "ALTER GRAPH TYPE social DROP NODE TYPE Nobody",
        "ALTER GRAPH TYPE social DROP EDGE TYPE Person",
        "ALTER GRAPH TYPE social ALTER NODE TYPE Person ADD PROPERTY name STRING",
        "ALTER GRAPH TYPE social ALTER NODE TYPE Person DROP PROPERTY height",
        "ALTER GRAPH TYPE social ALTER NODE TYPE Person ALTER PROPERTY height SET NOT NULL",
        "ALTER GRAPH TYPE social ADD NODE Person LABEL Person { }",
    ] {
        assert!(
            alter_graph_type(&base, &alterations(source)).is_err(),
            "expected a refusal: {source}"
        );
    }
}

#[test]
fn dropping_the_edge_first_lets_the_node_go() {
    let altered = alter_graph_type(
        &definition(SOCIAL),
        &alterations("ALTER GRAPH TYPE social DROP EDGE TYPE LivesIn, DROP NODE TYPE City"),
    )
    .expect("alter");
    assert_eq!(altered.elements.len(), 1);
}

#[test]
fn a_label_names_every_edge_type_that_carries_it() {
    let base =
        definition("CREATE GRAPH TYPE t { (:A), (:B), (:A)-[:KNOWS]->(:A), (:A)-[:KNOWS]->(:B) }");
    let altered = alter_graph_type(
        &base,
        &alterations("ALTER GRAPH TYPE t ALTER EDGE TYPE KNOWS ADD PROPERTY since DATE"),
    )
    .expect("alter");
    let edges: Vec<usize> = altered
        .elements
        .iter()
        .filter_map(|element| match element {
            GraphTypeElement::Edge(edge) => Some(edge.properties.len()),
            GraphTypeElement::Node(_) => None,
        })
        .collect();
    assert_eq!(edges, [1, 1]);
    let dropped = alter_graph_type(
        &base,
        &alterations("ALTER GRAPH TYPE t DROP EDGE TYPE KNOWS"),
    )
    .expect("drop");
    assert_eq!(dropped.elements.len(), 2);
}

#[test]
fn elements_named_finds_what_a_change_would_touch() {
    use leaph_gql::ast::ElementTypeRef;
    use leaph_gql::token::Span;
    use leaph_gql::validate::elements_named;

    let base = definition(SOCIAL);
    let named = |kind, name: &str| {
        elements_named(
            &base,
            &ElementTypeRef {
                span: Span::DUMMY,
                kind,
                name: name.to_owned(),
            },
        )
        .len()
    };
    assert_eq!(named(ElementKind::Node, "Person"), 1);
    assert_eq!(named(ElementKind::Node, "CITY"), 1);
    assert_eq!(named(ElementKind::Edge, "LIVES_IN"), 1);
    assert_eq!(named(ElementKind::Edge, "Person"), 0);
}

#[cfg(feature = "format")]
#[test]
fn an_altered_definition_formats_to_source_that_parses_back() {
    use leaph_gql::format::{FormatOptions, format_graph_type_definition};

    let altered = alter_graph_type(
        &definition(SOCIAL),
        &alterations(
            "ALTER GRAPH TYPE social ALTER NODE TYPE Person ADD PROPERTY score INT64 INLINE DEFAULT 0",
        ),
    )
    .expect("alter");
    let source = format_graph_type_definition(&altered, &FormatOptions::default()).expect("format");
    let reparsed = definition(&format!("CREATE GRAPH TYPE social {source}"));
    assert_eq!(
        format_graph_type_definition(&reparsed, &FormatOptions::default()).expect("format"),
        source
    );
}

#[test]
fn alter_graph_changes_the_type_a_graph_has_of_its_own() {
    use leaph_gql::ast::AlteredType;

    let of_graph = program("ALTER GRAPH g ALTER NODE TYPE Person ADD PROPERTY age INT64");
    let Statement::AlterGraphType(alter) = statement(&of_graph) else {
        panic!("expected ALTER GRAPH");
    };
    assert!(matches!(&alter.target, AlteredType::OfGraph(name) if name.parts == ["g"]));
    let named = program("ALTER GRAPH TYPE t DROP NODE TYPE Person");
    let Statement::AlterGraphType(alter) = statement(&named) else {
        panic!("expected ALTER GRAPH TYPE");
    };
    assert!(matches!(&alter.target, AlteredType::Named(name) if name.parts == ["t"]));
}
