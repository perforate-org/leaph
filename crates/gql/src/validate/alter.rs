//! Applying `ALTER GRAPH TYPE` changes to a stored graph type definition.

use crate::ast::{
    ElementKind, ElementTypeRef, GraphTypeAlteration, GraphTypeDefinition, GraphTypeElement,
    NodeTypeDef, PropertyChange, PropertyDef,
};
use crate::error::GqlError;
use crate::name_limits::validate_property_name;

use super::graph_type::validate_graph_type_definition;
use super::verr;

/// The definition that results from applying `alterations`, in order, to `definition`.
///
/// A change names a node or edge type by its type name or alias, or else by its only key label;
/// a label names every edge type that carries it. Each change must name an element and property that exist (or, when adding, that do not), and
/// the result must be a valid graph type: dropping a node type that an edge type still connects is
/// refused, for example. This checks the declaration only. Whether the stored data allows the
/// change (a `NOT NULL` property on a label that has vertices without it) is the host's to check.
///
/// # Errors
///
/// [`GqlError::Validation`] naming the first change that cannot be applied, or the rule the
/// resulting definition breaks.
pub fn alter_graph_type(
    definition: &GraphTypeDefinition,
    alterations: &[GraphTypeAlteration],
) -> Result<GraphTypeDefinition, GqlError> {
    let mut altered = definition.clone();
    for alteration in alterations {
        apply(&mut altered, alteration)?;
    }
    validate_graph_type_definition(&altered)?;
    Ok(altered)
}

fn apply(
    definition: &mut GraphTypeDefinition,
    alteration: &GraphTypeAlteration,
) -> Result<(), GqlError> {
    match alteration {
        GraphTypeAlteration::AddElement(element) => {
            definition.elements.push(element.clone());
            Ok(())
        }
        GraphTypeAlteration::DropElement(element) => {
            let named = positions(definition, element)?;
            let mut at = 0;
            definition.elements.retain(|_| {
                let keep = !named.contains(&at);
                at += 1;
                keep
            });
            refuse_dangling_endpoints(definition)
        }
        GraphTypeAlteration::AddProperty { element, property } => {
            validate_property_name(&property.name).map_err(|e| verr(&e.to_string()))?;
            for properties in properties_mut(definition, element)? {
                if properties.iter().any(|p| p.name == property.name) {
                    return Err(verr(&format!(
                        "ALTER GRAPH TYPE: {} already declares property '{}'",
                        describe(element),
                        property.name
                    )));
                }
                properties.push(property.clone());
            }
            Ok(())
        }
        GraphTypeAlteration::DropProperty { element, property } => {
            for properties in properties_mut(definition, element)? {
                let at = property_position(properties, element, property)?;
                properties.remove(at);
            }
            Ok(())
        }
        GraphTypeAlteration::AlterProperty {
            element,
            property,
            change,
        } => {
            for properties in properties_mut(definition, element)? {
                let at = property_position(properties, element, property)?;
                let Some(declared) = properties.get_mut(at) else {
                    return Err(unknown_property(element, property));
                };
                match change {
                    PropertyChange::SetDefault(value) => {
                        declared.default_value = Some(value.clone());
                    }
                    PropertyChange::DropDefault => declared.default_value = None,
                    PropertyChange::SetNotNull => declared.not_null = true,
                    PropertyChange::DropNotNull => declared.not_null = false,
                    PropertyChange::SetType(value_type) => {
                        declared.value_type = value_type.clone();
                    }
                }
            }
            Ok(())
        }
    }
}

/// The node or edge types `element` names in `definition`, by the rule [`alter_graph_type`]
/// follows; empty when it names none.
#[must_use]
pub fn elements_named<'a>(
    definition: &'a GraphTypeDefinition,
    element: &ElementTypeRef,
) -> Vec<&'a GraphTypeElement> {
    let named = positions(definition, element).unwrap_or_default();
    definition
        .elements
        .iter()
        .enumerate()
        .filter(|(at, _)| named.contains(at))
        .map(|(_, element)| element)
        .collect()
}

/// The indexes of the elements `element` names, never none. A type name or alias names its one
/// element. Failing that, a label names every element of the kind whose only key label it is: an
/// edge label that connects several pairs of node types has one edge type per pair, and a change
/// to the label changes them all.
fn positions(
    definition: &GraphTypeDefinition,
    element: &ElementTypeRef,
) -> Result<Vec<usize>, GqlError> {
    let of_kind = || {
        definition
            .elements
            .iter()
            .enumerate()
            .filter(|(_, candidate)| kind(candidate) == element.kind)
    };
    let name = element.name.as_str();
    let by_name: Vec<usize> = of_kind()
        .filter(|(_, candidate)| type_named(candidate, name))
        .map(|(at, _)| at)
        .collect();
    let found = if by_name.is_empty() {
        of_kind()
            .filter(|(_, candidate)| only_label(candidate) == Some(name))
            .map(|(at, _)| at)
            .collect()
    } else {
        by_name
    };
    if found.is_empty() {
        return Err(verr(&format!(
            "ALTER GRAPH TYPE: no {} in the graph type",
            describe(element)
        )));
    }
    Ok(found)
}

/// Refuses an edge type whose endpoint names no node type that remains. The definition check
/// leaves endpoints open while a graph type declares no node type at all, so dropping the last
/// one is checked here.
fn refuse_dangling_endpoints(definition: &GraphTypeDefinition) -> Result<(), GqlError> {
    let nodes: Vec<&NodeTypeDef> = definition
        .elements
        .iter()
        .filter_map(|element| match element {
            GraphTypeElement::Node(node) => Some(node),
            GraphTypeElement::Edge(_) => None,
        })
        .collect();
    let known = |reference: &str| {
        nodes.iter().any(|node| {
            node.name.as_deref() == Some(reference)
                || node.alias.as_deref() == Some(reference)
                || node
                    .label_set
                    .as_ref()
                    .is_some_and(|set| set.labels.iter().any(|label| label == reference))
        })
    };
    for element in &definition.elements {
        let GraphTypeElement::Edge(edge) = element else {
            continue;
        };
        for endpoint in [&edge.source, &edge.destination] {
            let reference = endpoint.type_name.as_ref().or(endpoint.label.as_ref());
            if let Some(reference) = reference.filter(|reference| !known(reference)) {
                return Err(verr(&format!(
                    "ALTER GRAPH TYPE: an edge type still connects node type '{reference}'"
                )));
            }
        }
    }
    Ok(())
}

const fn kind(element: &GraphTypeElement) -> ElementKind {
    match element {
        GraphTypeElement::Node(_) => ElementKind::Node,
        GraphTypeElement::Edge(_) => ElementKind::Edge,
    }
}

fn type_named(element: &GraphTypeElement, name: &str) -> bool {
    match element {
        GraphTypeElement::Node(node) => {
            node.name.as_deref() == Some(name) || node.alias.as_deref() == Some(name)
        }
        GraphTypeElement::Edge(edge) => edge.name.as_deref() == Some(name),
    }
}

fn only_label(element: &GraphTypeElement) -> Option<&str> {
    let label_set = match element {
        GraphTypeElement::Node(node) => node.label_set.as_ref(),
        GraphTypeElement::Edge(edge) => edge.label_set.as_ref(),
    };
    match label_set.map(|set| set.labels.as_slice()) {
        Some([label]) => Some(label.as_str()),
        _ => None,
    }
}

fn properties_mut<'a>(
    definition: &'a mut GraphTypeDefinition,
    element: &ElementTypeRef,
) -> Result<Vec<&'a mut Vec<PropertyDef>>, GqlError> {
    let named = positions(definition, element)?;
    Ok(definition
        .elements
        .iter_mut()
        .enumerate()
        .filter(|(at, _)| named.contains(at))
        .map(|(_, element)| match element {
            GraphTypeElement::Node(node) => &mut node.properties,
            GraphTypeElement::Edge(edge) => &mut edge.properties,
        })
        .collect())
}

fn property_position(
    properties: &[PropertyDef],
    element: &ElementTypeRef,
    property: &str,
) -> Result<usize, GqlError> {
    properties
        .iter()
        .position(|declared| declared.name == property)
        .ok_or_else(|| unknown_property(element, property))
}

fn unknown_property(element: &ElementTypeRef, property: &str) -> GqlError {
    verr(&format!(
        "ALTER GRAPH TYPE: {} declares no property '{property}'",
        describe(element)
    ))
}

fn describe(element: &ElementTypeRef) -> String {
    match element.kind {
        ElementKind::Node => format!("node type '{}'", element.name),
        ElementKind::Edge => format!("edge type '{}'", element.name),
    }
}
