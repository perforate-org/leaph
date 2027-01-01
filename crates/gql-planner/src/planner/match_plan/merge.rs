//! `MERGE` (Cypher extension) and `INSERT … ON CONFLICT` lower to [`PlanOp::Merge`].

use std::collections::BTreeMap;

use leaph_gql::ast::{
    ConflictAction, ConflictKey, Expr, ExprKind, InsertConflict, InsertElement, InsertNodePattern,
    InsertStatement, MatchStatement, MergeBy, MergeStatement, PropertySetting, SetStatement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::{Arbiter, BindingKind, PropertySchema};

use super::super::PlannerError;
use super::super::dml::{plan_insert, plan_set};
use super::{PlanInputs, PlanOutput, PlanVars, path};
use crate::arbiter::Given;
use crate::plan::{self, KeyPart, PlanOp, RowKey};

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
    // The planner tracks the node variables that this statement binds, and the kinds are of those
    // that it began with; an edge variable is bound if an earlier operator emits it.
    let earlier = crate::binding_layout::derive_binding_layout(ops);
    let incoming = |variable: &String| {
        bound.contains(variable)
            || optional.contains(variable)
            || earlier.index_of(variable).is_some()
            || inputs.binding_kinds.contains_key(variable)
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
            let Some(keyed) = Keyed::of(merge, conflict, &on_create, ops.len(), inputs.schema)?
            else {
                // Nothing it inserts can be there.
                ops.extend(on_create);
                bound.extend(new_node(merge).and_then(|node| node.variable.clone()));
                return Ok(());
            };
            Some(keyed)
        }
    };
    for other in keyed.iter().flat_map(|keyed| &keyed.others) {
        let (mut own_bound, mut own_optional) = (bound.clone(), optional.clone());
        path::plan_match(
            &other.found,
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
        ops.extend(other.variable.iter().map(|variable| {
            let found = Expr::new(ExprKind::Variable(variable.clone()));
            PlanOp::Filter {
                condition: Expr::new(ExprKind::IsNull(Box::new(found))),
            }
        }));
    }

    let mut found = Vec::new();
    let mut matched_bound = bound.clone();
    let mut matched_optional = optional.clone();
    path::plan_match(
        &keyed
            .as_ref()
            .map_or_else(|| matching(merge), |keyed| keyed.first.found.clone()),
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

/// The unique keys that an `INSERT … ON CONFLICT` goes by.
struct Keyed {
    first: Apart,
    others: Vec<Apart>,
    met: plan::OnConflict,
}

/// One of them.
struct Apart {
    key: RowKey,
    /// What the node that has it already is bound to.
    variable: Option<String>,
    /// The optional match of that node.
    found: MatchStatement,
}

/// What a unique key goes by.
enum Unique {
    /// These properties.
    Properties(Vec<String>),
    /// What this says.
    Arbiter(Arbiter),
}

impl Keyed {
    /// Those that `conflict` has `merge` go by, where `on_create` inserts its node and `stage`
    /// operators come before; `None` when it gives none of them all its values.
    fn of(
        merge: &MergeStatement,
        conflict: &InsertConflict,
        on_create: &[PlanOp],
        stage: usize,
        schema: &dyn PropertySchema,
    ) -> Result<Option<Self>, PlannerError> {
        let node = new_node(merge);
        let labels = node.map_or(&[][..], |node| &node.labels);
        let inserted = on_create.iter().find_map(|op| match op {
            PlanOp::InsertVertex { properties, .. } => Some(properties.as_slice()),
            _ => None,
        });
        let inserted = inserted.unwrap_or_default().iter();
        let inserted = inserted.map(|given| (given.name.to_string(), given.value.clone()));
        let given = Given::new(schema, labels, inserted.collect());
        let own = node.and_then(|node| node.variable.clone());
        let mut keys = Unique::of(labels, conflict, schema)?
            .into_iter()
            .filter(|key| key.is_told_by(&given))
            .enumerate()
            .filter_map(|(at, key)| {
                let needs_none = own.is_some() || matches!(key, Unique::Properties(_));
                let variable = if at == 0 && needs_none {
                    own.clone()
                } else {
                    Some(format!("__conflict{stage}_{at}"))
                };
                Apart::by(merge, key, &given, variable)
            });
        let Some(first) = keys.next() else {
            return Ok(None);
        };
        Ok(Some(Self {
            others: keys.collect(),
            first,
            met: match conflict.action {
                ConflictAction::Nothing => plan::OnConflict::Skip,
                ConflictAction::Update { .. } => plan::OnConflict::Update,
            },
        }))
    }

    fn into_plan(self) -> plan::MergeBy {
        let all = std::iter::once(self.first).chain(self.others);
        plan::MergeBy::Keys {
            keys: all.map(|apart| apart.key).collect(),
            met: self.met,
        }
    }
}

impl Unique {
    /// Whether a node with the properties `given` may be like another: one that lacks a property
    /// of a plain key is like none.
    fn is_told_by(&self, given: &Given) -> bool {
        match self {
            Self::Properties(names) => names.iter().all(|name| given.value(name).is_some()),
            Self::Arbiter(_) => true,
        }
    }

    /// Those of a node with `labels` that `conflict` goes by.
    fn of(
        labels: &[String],
        conflict: &InsertConflict,
        schema: &dyn PropertySchema,
    ) -> Result<Vec<Self>, PlannerError> {
        let arbiters = || {
            let arbiters = labels.iter().flat_map(|label| schema.node_arbiters(label));
            arbiters.map(Self::Arbiter)
        };
        let (unique, none): (Vec<_>, _) = match &conflict.key {
            None => {
                let keys = labels
                    .iter()
                    .flat_map(|label| schema.node_unique_keys(label));
                return Ok(keys.map(Self::Properties).chain(arbiters()).collect());
            }
            Some(ConflictKey::Properties(key)) => {
                let unique = labels
                    .iter()
                    .filter_map(|label| schema.node_unique_key(label, key));
                (unique.map(Self::Properties).collect(), key.join(", "))
            }
            Some(ConflictKey::Constraint(name)) => {
                let keys = labels
                    .iter()
                    .filter_map(|label| schema.node_constraint(label, name));
                let named = arbiters().filter(
                    |unique| matches!(unique, Self::Arbiter(arbiter) if arbiter.name == *name),
                );
                (
                    keys.map(Self::Properties).chain(named).collect(),
                    name.clone(),
                )
            }
        };
        if unique.is_empty() {
            return Err(PlannerError::InvalidStatement(format!(
                "ON CONFLICT needs a unique key, and `{none}` is none"
            )));
        }
        Ok(unique)
    }
}

impl Apart {
    /// How the node of `merge`, which has the properties `given`, is told apart by `key` from the
    /// one that `variable` is to be bound to; `None` if it lacks one of the properties of a plain
    /// key, so that it is like no other.
    fn by(
        merge: &MergeStatement,
        key: Unique,
        given: &Given,
        variable: Option<String>,
    ) -> Option<Self> {
        let (key, properties, condition) = match key {
            Unique::Properties(names) => {
                let values = names.iter().map(|name| given.value(name).cloned());
                let values = values.collect::<Option<Vec<_>>>()?;
                let parts = names.iter().zip(&values).map(|(name, value)| {
                    if given.is_computed(name) {
                        KeyPart::Computed(value.clone())
                    } else {
                        KeyPart::Property(name.as_str().into())
                    }
                });
                let key = RowKey {
                    parts: parts.collect(),
                    among: None,
                };
                let settings = names.into_iter().zip(values);
                let settings = settings.map(|(name, value)| PropertySetting {
                    span: Span::DUMMY,
                    name,
                    value,
                });
                (key, settings.collect(), None)
            }
            Unique::Arbiter(arbiter) => {
                let parts = arbiter.parts.iter();
                let parts = parts.map(|part| KeyPart::Computed(given.applied(part)));
                let key = RowKey {
                    parts: parts.collect(),
                    among: arbiter.among.as_ref().map(|among| given.applied(among)),
                };
                let condition = given.conflicts(&arbiter, variable.as_deref()?)?;
                (key, Vec::new(), Some(condition))
            }
        };
        let mut merge = merge.clone();
        if let [InsertElement::Node(node)] = merge.pattern.elements.as_mut_slice() {
            node.variable.clone_from(&variable);
            node.properties = properties;
        }
        let mut found = matching(&merge);
        found.pattern.where_clause = condition;
        Some(Self {
            key,
            variable,
            found,
        })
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

/// `inputs` for what reads the elements themselves: each row's matcher must see the writes of the
/// rows before it, which a host may add to its property indexes only after the statement.
fn by_elements(inputs: PlanInputs<'_>) -> PlanInputs<'_> {
    PlanInputs {
        stats: None,
        conditional_candidates: &[],
        ..inputs
    }
}
