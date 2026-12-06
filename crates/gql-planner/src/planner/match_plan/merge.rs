//! `MERGE` (Cypher extension) lowers to [`PlanOp::Merge`].

use std::collections::BTreeMap;

use leaph_gql::ast::{
    InsertElement, InsertStatement, MatchStatement, MergeStatement, SetStatement,
};
use leaph_gql::type_check::BindingKind;

use super::super::PlannerError;
use super::super::dml::{plan_insert, plan_set};
use super::{PlanInputs, PlanOutput, PlanVars, path};
use crate::plan::PlanOp;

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

    let mut found = Vec::new();
    let mut matched_bound = bound.clone();
    let mut matched_optional = optional.clone();
    path::plan_match(
        &MatchStatement {
            span: merge.span,
            optional: true,
            graph_name: None,
            pattern: merge.match_pattern(),
            yield_items: None,
        },
        stage,
        // Each row's matcher must see the writes of the rows before it, which a host may add
        // to its property indexes only after the statement; so it reads the elements themselves.
        PlanInputs {
            stats: None,
            conditional_candidates: &[],
            ..inputs
        },
        PlanVars {
            bound: &mut matched_bound,
            optional: &mut matched_optional,
        },
        PlanOutput {
            ops: &mut found,
            annotations,
        },
    )?;
    let matcher = match <[PlanOp; 1]>::try_from(found) {
        Ok([PlanOp::OptionalMatch { sub_plan }]) => sub_plan,
        _ => {
            return Err(PlannerError::UnsupportedPattern(
                "MERGE pattern did not plan as a single match".into(),
            ));
        }
    };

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
        },
        &kinds,
        inputs.schema,
        &mut on_create,
        annotations,
    );
    let mut on_match = Vec::new();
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
