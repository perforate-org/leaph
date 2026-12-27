//! `MERGE` (Cypher extension) and `INSERT … ON CONFLICT` lower to [`PlanOp::Merge`].

use std::collections::BTreeMap;

use leaph_gql::ast::{
    ConflictAction, Expr, ExprKind, InsertConflict, InsertElement, InsertNodePattern,
    InsertStatement, MatchStatement, MergeBy, MergeStatement, PropertySetting, SetStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::{BindingKind, PropertySchema};

use super::super::PlannerError;
use super::super::dml::{plan_insert, plan_set};
use super::{PlanInputs, PlanOutput, PlanVars, path};
use crate::plan::{self, PlanOp, PropertyAssignment};

/// Plans `merge`: the pattern as an optional match's sub-plan, without index scans, finds the
/// matches; the pattern as an insert of the elements the incoming row does not bind creates it;
/// each `ON` action's items become a `SetProperties`. Every variable of the pattern is bound
/// afterwards.
pub(super) fn plan_merge(
    merge: &MergeStatement,
    stage: usize,
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    output: PlanOutput<'_>,
) -> Result<(), PlannerError> {
    let PlanVars { bound, optional } = vars;
    let PlanOutput { ops, annotations } = output;
    // The planner tracks bound node variables; an edge variable is bound if an earlier
    // operator emits it.
    let earlier = crate::binding_layout::derive_binding_layout(ops);
    let incoming = |variable: &String| {
        bound.contains(variable)
            || optional.contains(variable)
            || earlier.index_of(variable).is_some()
    };

    // Cypher refuses a bound relationship in MERGE: it would merge an edge that already exists.
    for element in &merge.pattern.elements {
        if let InsertElement::Edge(edge) = element
            && let Some(variable) = &edge.variable
            && incoming(variable)
        {
            return Err(PlannerError::InvalidStatement(format!(
                "MERGE cannot use the already bound edge variable `{variable}`"
            )));
        }
    }

    // The elements the row already binds are endpoints, not new elements.
    let kinds: BTreeMap<String, BindingKind> = merge
        .pattern
        .elements
        .iter()
        .filter_map(|element| match element {
            InsertElement::Node(node) => node.variable.clone(),
            InsertElement::Edge(_) => None,
        })
        .filter(|variable| incoming(variable))
        .map(|variable| (variable, BindingKind::Node))
        .collect();
    let mut on_create = Vec::new();
    plan_insert(
        &InsertStatement {
            span: merge.span,
            graph_name: None,
            patterns: vec![merge.pattern.clone()],
            overriding: merge.overriding(),
        },
        &kinds,
        inputs.schema,
        &mut on_create,
        annotations,
    )?;
    let keyed = match &merge.by {
        MergeBy::Pattern => None,
        MergeBy::Conflict(conflict) => {
            let Some(keyed) = Keyed::of(merge, conflict, &on_create, inputs.schema)? else {
                // Nothing it inserts can be there.
                ops.extend(on_create);
                bound.extend(new_node(merge).and_then(|node| node.variable.clone()));
                return Ok(());
            };
            Some(keyed)
        }
    };
    for (variable, key) in keyed.iter().flat_map(Keyed::others) {
        let variable = format!("__conflict{}_{variable}", ops.len());
        let absent = Expr::new(ExprKind::IsNull(Box::new(Expr::new(ExprKind::Variable(
            variable.clone(),
        )))));
        let (mut own_bound, mut own_optional) = (bound.clone(), optional.clone());
        path::plan_match(
            &found_by(merge, key, Some(variable)),
            stage,
            by_elements(inputs),
            PlanVars {
                bound: &mut own_bound,
                optional: &mut own_optional,
            },
            PlanOutput {
                ops: &mut *ops,
                annotations: &mut *annotations,
            },
        )?;
        ops.push(PlanOp::Filter { condition: absent });
    }

    let mut found = Vec::new();
    let mut matched_bound = bound.clone();
    let mut matched_optional = optional.clone();
    path::plan_match(
        &match keyed.as_ref().map(Keyed::first) {
            Some(key) => {
                let variable = new_node(merge).and_then(|node| node.variable.clone());
                found_by(merge, key, variable)
            }
            None => matching(merge),
        },
        stage,
        by_elements(inputs),
        PlanVars {
            bound: &mut matched_bound,
            optional: &mut matched_optional,
        },
        PlanOutput {
            ops: &mut found,
            annotations,
        },
    )?;
    let Ok([PlanOp::OptionalMatch { sub_plan: matcher }]) = <[PlanOp; 1]>::try_from(found) else {
        return Err(PlannerError::UnsupportedPattern(
            "MERGE pattern did not plan as a single match".into(),
        ));
    };

    let mut on_match = Vec::new();
    if let Some(filter) = merge.filter() {
        on_match.push(PlanOp::Filter {
            condition: filter.clone(),
        });
    }
    for (items, out) in [
        (&merge.on_create, &mut on_create),
        (&merge.on_match, &mut on_match),
    ] {
        if !items.is_empty() {
            plan_set(
                &SetStatement {
                    span: merge.span,
                    items: items.clone(),
                },
                inputs.binding_kinds,
                inputs.schema,
                out,
                annotations,
            );
        }
    }
    ops.push(PlanOp::Merge {
        by: keyed.map_or(plan::MergeBy::Pattern, Keyed::into_plan),
        matcher,
        on_match,
        on_create,
    });

    // Matched or created, every element of the pattern is bound from here on.
    for variable in matched_bound.into_iter().chain(matched_optional) {
        optional.remove(&variable);
        bound.insert(variable);
    }
    Ok(())
}

/// The unique keys that an `INSERT … ON CONFLICT` goes by, each property with the value it inserts.
struct Keyed {
    keys: Vec<Vec<PropertyAssignment>>,
    met: plan::OnConflict,
}

impl Keyed {
    /// Those that `conflict` has `merge` go by, where `on_create` inserts its node; `None` when it
    /// gives none of them all its values.
    fn of(
        merge: &MergeStatement,
        conflict: &InsertConflict,
        on_create: &[PlanOp],
        schema: &dyn PropertySchema,
    ) -> Result<Option<Self>, PlannerError> {
        let labels = new_node(merge).map_or(&[][..], |node| &node.labels);
        let unique: Vec<Vec<String>> = if let Some(key) = &conflict.key {
            let unique: Vec<_> = labels
                .iter()
                .filter_map(|label| schema.node_unique_key(label, key))
                .collect();
            if unique.is_empty() {
                return Err(PlannerError::InvalidStatement(format!(
                    "ON CONFLICT needs a unique key, and `{}` is none",
                    key.join(", ")
                )));
            }
            unique
        } else {
            labels
                .iter()
                .flat_map(|label| schema.node_unique_keys(label))
                .collect()
        };
        let inserted = on_create.iter().find_map(|op| match op {
            PlanOp::InsertVertex { properties, .. } => Some(properties.as_slice()),
            _ => None,
        });
        let given = |property: &String| {
            let mut inserted = inserted.unwrap_or_default().iter();
            inserted.find(|given| *given.name == **property).cloned()
        };
        // A key that lacks a value is that of no other.
        let keys: Vec<_> = unique
            .iter()
            .filter_map(|key| key.iter().map(given).collect::<Option<Vec<_>>>())
            .collect();
        let met = match conflict.action {
            ConflictAction::Nothing => plan::OnConflict::Skip,
            ConflictAction::Update { .. } => plan::OnConflict::Update,
        };
        Ok((!keys.is_empty()).then_some(Self { keys, met }))
    }

    fn first(&self) -> &[PropertyAssignment] {
        self.keys.first().map(Vec::as_slice).unwrap_or_default()
    }

    /// All but the first, numbered.
    fn others(&self) -> impl Iterator<Item = (usize, &[PropertyAssignment])> {
        self.keys.iter().map(Vec::as_slice).enumerate().skip(1)
    }

    fn into_plan(self) -> plan::MergeBy {
        let names = |key: Vec<PropertyAssignment>| key.into_iter().map(|part| part.name).collect();
        plan::MergeBy::Keys {
            keys: self.keys.into_iter().map(names).collect(),
            met: self.met,
        }
    }
}

/// The one node of the pattern of an `INSERT … ON CONFLICT`.
fn new_node(merge: &MergeStatement) -> Option<&InsertNodePattern> {
    match merge.pattern.elements.as_slice() {
        [InsertElement::Node(node)] => Some(node),
        _ => None,
    }
}

/// The match of the whole pattern of `merge`, optional.
fn matching(merge: &MergeStatement) -> MatchStatement {
    MatchStatement {
        span: merge.span,
        optional: true,
        graph_name: None,
        pattern: merge.match_pattern(),
        yield_items: None,
    }
}

/// The match of a node with the labels of the one of `merge` and the values of `key`, optional,
/// bound to `variable`.
fn found_by(
    merge: &MergeStatement,
    key: &[PropertyAssignment],
    variable: Option<String>,
) -> MatchStatement {
    let mut merge = merge.clone();
    if let [InsertElement::Node(node)] = merge.pattern.elements.as_mut_slice() {
        node.variable = variable;
        node.properties = key
            .iter()
            .map(|key| PropertySetting {
                span: Span::DUMMY,
                name: key.name.to_string(),
                value: key.value.clone(),
            })
            .collect();
    }
    matching(&merge)
}

/// `inputs` for what reads the elements themselves: each row's matcher must see the writes of the
/// rows before it, which a host may add to its property indexes only after the statement.
fn by_elements(inputs: PlanInputs<'_>) -> PlanInputs<'_> {
    PlanInputs {
        stats: None,
        conditional_candidates: &[],
        ..inputs
    }
}
