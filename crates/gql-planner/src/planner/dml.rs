use leaph_gql::ast::*;
use leaph_gql::type_check::{BindingKind, PropertySchema};

use super::{PlannerError, refuse_graph};
use crate::plan::*;

/// The declared defaults of the properties `assigned` leaves unset, as assignments.
fn defaults_left_unset(
    defaults: Vec<(String, Expr)>,
    assigned: &[PropertyAssignment],
) -> impl Iterator<Item = PropertyAssignment> {
    let assigned: Vec<Str> = assigned.iter().map(|a| a.name.clone()).collect();
    defaults
        .into_iter()
        .filter(move |(name, _)| !assigned.iter().any(|taken| &**taken == name.as_str()))
        .map(|(name, value)| PropertyAssignment {
            name: name.into(),
            value,
        })
}

pub(super) fn plan_insert(
    insert_stmt: &InsertStatement,
    binding_kinds: &std::collections::BTreeMap<String, BindingKind>,
    schema: &dyn PropertySchema,
    ops: &mut Vec<PlanOp>,
    _annotations: &mut PlanAnnotations,
) -> Result<(), PlannerError> {
    refuse_graph("INSERT INTO", insert_stmt.graph_name.as_ref())?;
    let mut inserted = std::collections::BTreeSet::new();
    for pattern in &insert_stmt.patterns {
        let node_vars = pattern
            .elements
            .iter()
            .enumerate()
            .filter_map(|(i, element)| match element {
                InsertElement::Node(node) => Some((
                    i,
                    node.variable
                        .clone()
                        .unwrap_or_else(|| format!("__insert_n{i}")),
                )),
                InsertElement::Edge(_) => None,
            })
            .collect::<Vec<_>>();

        for (i, element) in pattern.elements.iter().enumerate() {
            if let InsertElement::Node(node) = element {
                let var = node
                    .variable
                    .clone()
                    .unwrap_or_else(|| format!("__insert_n{i}"));
                // A node variable that is already bound, by a prior statement or by this one,
                // is an endpoint reference, not a new vertex to create.
                // Skipping InsertVertex preserves vertex identity for edge endpoints.
                if let Some(name) = &node.variable
                    && (binding_kinds.contains_key(name) || !inserted.insert(name))
                {
                    continue;
                }
                let mut props: Vec<PropertyAssignment> = node
                    .properties
                    .iter()
                    .map(|p| PropertyAssignment {
                        name: p.name.clone().into(),
                        value: p.value.clone(),
                    })
                    .collect();
                let defaults =
                    defaults_left_unset(schema.node_property_defaults(&node.labels), &props)
                        .collect::<Vec<_>>();
                props.extend(defaults);
                ops.push(PlanOp::InsertVertex {
                    variable: Some(Str::from(var.as_str())),
                    labels: node
                        .labels
                        .iter()
                        .map(|s| NodeLabelRef::from(s.as_str()))
                        .collect(),
                    properties: props,
                    overriding: insert_stmt.overriding,
                });
            }
        }

        for (i, element) in pattern.elements.iter().enumerate() {
            if let InsertElement::Edge(edge) = element {
                let var = edge
                    .variable
                    .clone()
                    .unwrap_or_else(|| format!("__insert_e{i}"));
                let src = node_vars
                    .iter()
                    .rev()
                    .find_map(|(node_index, node_var)| (*node_index < i).then_some(node_var))
                    .cloned()
                    .unwrap_or_default();
                let dst = node_vars
                    .iter()
                    .find_map(|(node_index, node_var)| (*node_index > i).then_some(node_var))
                    .cloned()
                    .unwrap_or_else(|| format!("__insert_dst_{i}"));
                let mut props: Vec<PropertyAssignment> = edge
                    .properties
                    .iter()
                    .map(|p| PropertyAssignment {
                        name: p.name.clone().into(),
                        value: p.value.clone(),
                    })
                    .collect();
                if let Some(label) = edge.labels.first() {
                    let defaults =
                        defaults_left_unset(schema.edge_property_defaults(label), &props)
                            .collect::<Vec<_>>();
                    props.extend(defaults);
                }
                ops.push(PlanOp::InsertEdge {
                    variable: Some(Str::from(var.as_str())),
                    src: Str::from(src.as_str()),
                    dst: Str::from(dst.as_str()),
                    direction: edge.direction,
                    labels: edge
                        .labels
                        .iter()
                        .map(|s| EdgeLabelRef::from(s.as_str()))
                        .collect(),
                    properties: props,
                    overriding: insert_stmt.overriding,
                });
            }
        }
    }
    Ok(())
}

pub(super) fn plan_set(
    set_stmt: &SetStatement,
    _binding_kinds: &std::collections::BTreeMap<String, BindingKind>,
    schema: &dyn PropertySchema,
    ops: &mut Vec<PlanOp>,
    _annotations: &mut PlanAnnotations,
) {
    let mut items: Vec<SetPlanItem> = set_stmt.items.iter().flat_map(set_plan_items).collect();
    items.extend(label_defaults(&items, schema));

    ops.push(PlanOp::SetProperties { items });
}

/// The plan items of one SET item. Merging a map literal (`v += {k: x}`) sets each property it
/// names, so the write names its properties as `v.k = x` does; merging any other map value
/// stays one item.
fn set_plan_items(item: &SetItem) -> Vec<SetPlanItem> {
    if let SetItem::AllProperties {
        variable,
        value,
        write: PropertyMapWrite::Merge,
        ..
    } = item
        && let ExprKind::RecordLiteral(entries) | ExprKind::RecordConstructor(entries) = &value.kind
    {
        return entries
            .iter()
            .map(|(property, value)| SetPlanItem::Property {
                variable: variable.clone().into(),
                property: property.clone().into(),
                value: value.clone(),
            })
            .collect();
    }
    vec![match item {
        SetItem::Property {
            span: _,
            variable,
            property,
            value,
        } => SetPlanItem::Property {
            variable: variable.clone().into(),
            property: property.clone().into(),
            value: value.clone(),
        },
        SetItem::AllProperties {
            span: _,
            variable,
            value,
            write,
        } => SetPlanItem::AllProperties {
            variable: variable.clone().into(),
            value: value.clone(),
            write: *write,
        },
        SetItem::Label {
            span: _,
            variable,
            label,
            ..
        } => SetPlanItem::Label {
            variable: variable.clone().into(),
            label: label.clone().into(),
        },
    }]
}

/// For each label the items add to a vertex, its declared defaults of the properties the items
/// do not set: `v.p = COALESCE(v.p, default)`, so a vertex that already has a value keeps it.
fn label_defaults(items: &[SetPlanItem], schema: &dyn PropertySchema) -> Vec<SetPlanItem> {
    let mut defaults: Vec<SetPlanItem> = Vec::new();
    for item in items {
        let SetPlanItem::Label { variable, label } = item else {
            continue;
        };
        for (property, value) in schema.node_property_defaults(&[label.to_string()]) {
            let set_already = items.iter().chain(&defaults).any(|other| {
                matches!(other, SetPlanItem::Property { variable: v, property: p, .. }
                    if v == variable && &**p == property.as_str())
            });
            if set_already {
                continue;
            }
            let current = Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::var(&**variable)),
                property: property.clone(),
            });
            defaults.push(SetPlanItem::Property {
                variable: variable.clone(),
                property: property.into(),
                value: Expr::new(ExprKind::Coalesce(vec![current, value])),
            });
        }
    }
    defaults
}

pub(super) fn plan_remove(
    remove_stmt: &RemoveStatement,
    _binding_kinds: &std::collections::BTreeMap<String, BindingKind>,
    ops: &mut Vec<PlanOp>,
    _annotations: &mut PlanAnnotations,
) {
    let items: Vec<RemovePlanItem> = remove_stmt
        .items
        .iter()
        .map(|item| match item {
            RemoveItem::Property {
                span: _,
                variable,
                property,
            } => RemovePlanItem::Property {
                variable: variable.clone().into(),
                property: property.clone().into(),
            },
            RemoveItem::Label {
                span: _,
                variable,
                label,
                ..
            } => RemovePlanItem::Label {
                variable: variable.clone().into(),
                label: label.clone().into(),
            },
        })
        .collect();

    ops.push(PlanOp::RemoveProperties { items });
}

pub(super) fn plan_delete(
    delete_stmt: &DeleteStatement,
    binding_kinds: &std::collections::BTreeMap<String, BindingKind>,
    ops: &mut Vec<PlanOp>,
    _annotations: &mut PlanAnnotations,
) {
    for item in &delete_stmt.items {
        let variable: Str = match &item.kind {
            ExprKind::Variable(v) => Str::from(v.as_str()),
            _ => Str::from(format!("{:?}", item.kind).as_str()),
        };

        match binding_kinds
            .get(variable.as_ref())
            .copied()
            .unwrap_or(BindingKind::Unknown)
        {
            BindingKind::Edge => {
                ops.push(PlanOp::DeleteEdge { variable });
            }
            BindingKind::Node | BindingKind::Unknown | BindingKind::Path | BindingKind::Value => {
                match delete_stmt.detach {
                    DeleteDetach::Detach => {
                        ops.push(PlanOp::DetachDeleteVertex { variable });
                    }
                    DeleteDetach::NoDetach | DeleteDetach::Unspecified => {
                        ops.push(PlanOp::DeleteVertex { variable });
                    }
                }
            }
        }
    }
}
