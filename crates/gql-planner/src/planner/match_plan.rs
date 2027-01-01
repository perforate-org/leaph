use leaph_gql::ast::*;
// Named explicitly: `crate::plan` has its own items of these names.
use leaph_gql::ast::{InlineProcedureScope, SearchExpandHops, SearchFusion, SearchOutputKind};
use leaph_gql::type_check::{BindingKind, PropertySchema};
use std::collections::{BTreeMap, BTreeSet};

use super::PlannerError;
use crate::path_extensions::PlanBuildOptions;
use crate::plan::*;
use crate::pushdown::all_variables_eq;
use crate::semantic::{SemanticAnalysis, SemanticConstraint};
use crate::stats::GraphStats;
/// Detect conditional index scan candidates from semantic analysis.
pub(super) fn detect_conditional_candidates(
    semantic: &SemanticAnalysis,
    stats: Option<&dyn GraphStats>,
) -> Vec<ConditionalScanCandidate> {
    let mut candidates = Vec::new();
    for constraint in &semantic.constraints {
        if let SemanticConstraint::OptionalFilterPredicate {
            param_name,
            var,
            property,
            op,
        } = constraint
        {
            // Only consider if the property is indexed.
            let indexed = stats.is_some_and(|s| {
                if *op == CmpOp::Eq {
                    s.is_vertex_property_indexed(property)
                } else {
                    s.is_vertex_property_range_indexed(property)
                }
            });
            if indexed {
                candidates.push(ConditionalScanCandidate {
                    param_name: param_name.clone().into(),
                    property: property.clone().into(),
                    variable: var.clone().into(),
                    cmp: *op,
                });
            }
        }
    }
    // Sort by selectivity (equality first, then range).
    candidates.sort_by(|a, b| {
        let a_eq = a.cmp == CmpOp::Eq;
        let b_eq = b.cmp == CmpOp::Eq;
        b_eq.cmp(&a_eq)
    });
    candidates
}

/// Everything one plan build holds constant across its statements: the statistics, the conditional-scan candidates, the binding
/// kinds, the query's referenced variables, the property schema and the build options.
///
/// These six travelled as positional arguments through the planning entries (`plan_bushy_join`, `plan_simple_statement`,
/// `plan_match`, the path builders), which is why each of them carried `#[allow(clippy::too_many_arguments)]`. Three of the six are
/// collections and two are trait objects, so a call site had nothing to catch a transposition.
#[derive(Clone, Copy)]
pub(crate) struct PlanInputs<'a> {
    pub(crate) stats: Option<&'a dyn GraphStats>,
    pub(crate) conditional_candidates: &'a [ConditionalScanCandidate],
    pub(crate) binding_kinds: &'a BTreeMap<String, BindingKind>,
    pub(crate) referenced_vars: &'a BTreeSet<String>,
    pub(crate) schema: &'a dyn PropertySchema,
    pub(crate) options: PlanBuildOptions<'a>,
}

/// The variable bookkeeping a plan build threads from statement to statement.
pub(crate) struct PlanVars<'a> {
    pub(crate) bound: &'a mut BTreeSet<String>,
    pub(crate) optional: &'a mut BTreeSet<String>,
}

/// Where a plan build appends: the ops it emits and the annotations describing them.
pub(crate) struct PlanOutput<'a> {
    pub(crate) ops: &'a mut Vec<PlanOp>,
    pub(crate) annotations: &'a mut PlanAnnotations,
}

/// Plans `stmt` after `output`.
///
/// A statement may have others within, and those others in turn. So that each takes little of the
/// stack, no operator is made here: what makes one is a function of its own.
pub(super) fn plan_simple_statement(
    stmt: &SimpleQueryStatement,
    stage: usize,
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    output: PlanOutput<'_>,
) -> Result<(), PlannerError> {
    // Only the binding kinds are consumed directly here; every other input is forwarded whole to
    // the lowering functions (which keep a single owner for options/schema handling).
    let PlanInputs { binding_kinds, .. } = inputs;
    let PlanOutput { ops, annotations } = output;
    match stmt {
        SimpleQueryStatement::Match(m) => {
            path::plan_match(m, stage, inputs, vars, PlanOutput { ops, annotations })?;
            Ok(())
        }
        SimpleQueryStatement::Filter(f) => {
            plan_filter(f, ops);
            Ok(())
        }
        SimpleQueryStatement::Let(l) => {
            plan_let(l, ops);
            Ok(())
        }
        SimpleQueryStatement::For(f) => {
            plan_for(f, ops);
            Ok(())
        }
        SimpleQueryStatement::OrderBy(o) => {
            // Standalone ORDER BY (e.g. `WITH ... ORDER BY`): a following LIMIT statement
            // truncates the ordered stream directly, so no Sort is needed when the
            // pipeline prefix already delivers the ordering.
            crate::ordered_delivery::emit_sort_or_mark_ordered_delivery(ops, o.clone(), false);
            Ok(())
        }
        SimpleQueryStatement::Limit(l) => {
            plan_limit(l, ops);
            Ok(())
        }
        SimpleQueryStatement::Offset(o) => {
            plan_offset(o, ops);
            Ok(())
        }
        SimpleQueryStatement::Search(s) => plan_search(s, binding_kinds, ops),
        SimpleQueryStatement::Insert(insert_stmt) => {
            super::dml::plan_insert(insert_stmt, binding_kinds, inputs.schema, ops, annotations)?;
            let elements = insert_stmt.patterns.iter().flat_map(|path| &path.elements);
            vars.bound.extend(elements.filter_map(|element| match element {
                InsertElement::Node(node) => node.variable.clone(),
                InsertElement::Edge(_) => None,
            }));
            Ok(())
        }
        SimpleQueryStatement::Set(set_stmt) => {
            super::dml::plan_set(set_stmt, binding_kinds, inputs.schema, ops, annotations);
            Ok(())
        }
        #[cfg(feature = "cypher")]
        SimpleQueryStatement::Merge(merge) => {
            merge::plan_merge(merge, stage, inputs, vars, PlanOutput { ops, annotations })
        }
        SimpleQueryStatement::Remove(remove_stmt) => {
            super::dml::plan_remove(remove_stmt, binding_kinds, ops, annotations);
            Ok(())
        }
        SimpleQueryStatement::Delete(delete_stmt) => {
            super::dml::plan_delete(delete_stmt, binding_kinds, ops, annotations);
            Ok(())
        }
        // GRANT/REVOKE are host control-path statements (ADR 0074): the router executes
        // them before dispatch, so reaching the planner is a routing bug. Fail loudly rather
        // than silently producing an empty plan.
        SimpleQueryStatement::Grant(_) | SimpleQueryStatement::Revoke(_) => Err(
            PlannerError::UnsupportedPattern(
                "GRANT/REVOKE statements are executed by the router control path and cannot be planned"
                    .to_string(),
            ),
        ),
        SimpleQueryStatement::CallProcedure(call) => {
            plan_procedure(call, ops);
            Ok(())
        }
        SimpleQueryStatement::InlineProcedureCall(inline) => {
            plan_inline_call(inline, inputs, vars, ops)
        }
        SimpleQueryStatement::Fixpoint(fixpoint) => plan_fixpoint(fixpoint, inputs, vars, ops),
        SimpleQueryStatement::Current(_) => {
            ops.push(PlanOp::Current);
            Ok(())
        }
        SimpleQueryStatement::Aside(aside) => plan_aside(aside, inputs, vars, ops),
        SimpleQueryStatement::Window(window) => {
            plan_window(window, ops);
            Ok(())
        }
        SimpleQueryStatement::Focused { graph, body } => plan_in_graph_scope(
            graph,
            body.as_deref(),
            stage,
            inputs,
            vars,
            PlanOutput { ops, annotations },
        ),
    }
}

/// Plans `body` inside a `USE <graph>` sub-plan.
///
/// `body == None` is a bare `USE <graph>`: it selects the graph for the following parts.
/// Splits a scope's names into the binding kinds to seed and the already-bound sets to start from.
///
/// Only element and path variables count as "bound" for matching: a value binding neither satisfies
/// a pattern nor needs a scan, so seeding it as bound would be wrong.
fn seeded_scope(
    binding_kinds: &BTreeMap<String, BindingKind>,
    vars: PlanVars<'_>,
    scope_names: &BTreeSet<String>,
) -> (
    Option<BTreeMap<String, BindingKind>>,
    crate::planner::SeededBindings,
) {
    let mut kinds = BTreeMap::new();
    let mut seeded = crate::planner::SeededBindings::default();
    for name in scope_names {
        if let Some(kind) = binding_kinds.get(name) {
            kinds.insert(name.clone(), *kind);
        }
        let is_element = matches!(
            binding_kinds.get(name),
            Some(BindingKind::Node | BindingKind::Edge | BindingKind::Path)
        );
        if is_element || vars.bound.contains(name) {
            seeded.bound.insert(name.clone());
        }
        if vars.optional.contains(name) {
            seeded.optional.insert(name.clone());
        }
    }
    ((!kinds.is_empty()).then_some(kinds), seeded)
}

fn plan_filter(filter: &FilterStatement, ops: &mut Vec<PlanOp>) {
    ops.push(PlanOp::Filter {
        condition: filter.condition.clone(),
    });
}

fn plan_let(bound: &LetStatement, ops: &mut Vec<PlanOp>) {
    ops.push(PlanOp::Let {
        bindings: bound.bindings.clone(),
    });
}

fn plan_for(each: &ForStatement, ops: &mut Vec<PlanOp>) {
    let ordinality = each.ordinality.as_ref();
    ops.push(PlanOp::For {
        variable: each.variable.clone().into(),
        list: each.list.clone(),
        ordinality: ordinality.map(|o| o.variable.clone().into()),
        offset_keyword: ordinality.is_some_and(|o| o.offset_keyword),
    });
}

fn plan_limit(limit: &LimitClause, ops: &mut Vec<PlanOp>) {
    ops.push(PlanOp::Limit {
        count: Some(limit.count.clone()),
        offset: None,
    });
}

/// Puts `offset` in the limit before it if there is one, or else stands it alone.
fn plan_offset(offset: &OffsetClause, ops: &mut Vec<PlanOp>) {
    if let Some(PlanOp::Limit { offset: own, .. }) = ops.last_mut() {
        *own = Some(offset.count.clone());
    } else {
        ops.push(PlanOp::Limit {
            count: None,
            offset: Some(offset.count.clone()),
        });
    }
}

fn plan_window(window: &WindowStatement, ops: &mut Vec<PlanOp>) {
    ops.push(PlanOp::Window {
        window: Box::new(window.clone()),
        first: None,
    });
}

fn plan_procedure(call: &CallProcedureStatement, ops: &mut Vec<PlanOp>) {
    let yield_columns = call.yield_items.as_ref().map(|items| {
        items
            .iter()
            .map(|yi| YieldColumn {
                name: yi.name.clone().into(),
                alias: yi.alias.as_ref().map(|a| Str::from(a.as_str())),
            })
            .collect()
    });
    ops.push(PlanOp::CallProcedure {
        name: call
            .name
            .parts
            .iter()
            .map(|s| Str::from(s.as_str()))
            .collect(),
        args: call.args.clone(),
        yield_columns,
        optional: call.optional,
    });
}

/// Plans the call of `inline`, whose body starts from the variables that its scope names.
fn plan_inline_call(
    inline: &InlineProcedureCall,
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    ops: &mut Vec<PlanOp>,
) -> Result<(), PlannerError> {
    let scope = match &inline.scope {
        InlineProcedureScope::ImplicitAll => crate::plan::InlineProcedureScope::ImplicitAll,
        InlineProcedureScope::Explicit(vars) => crate::plan::InlineProcedureScope::Explicit(
            vars.iter().map(|s| Str::from(s.as_str())).collect(),
        ),
    };
    // The scope's variables are bound on every row the body starts from, so the body plans
    // with them seeded: its matching then constrains them instead of scanning for them
    // again (ISO/IEC 39075:2024 15.1: the inline call's incoming table is the scope).
    let scope_names: BTreeSet<String> = match &inline.scope {
        InlineProcedureScope::ImplicitAll => vars
            .bound
            .iter()
            .chain(vars.optional.iter())
            .cloned()
            .collect(),
        InlineProcedureScope::Explicit(names) => names.iter().cloned().collect(),
    };
    let (seed_kinds, seeded) = seeded_scope(inputs.binding_kinds, vars, &scope_names);
    let mut sub_plan = super::build_composite_plan_seeded(
        &inline.body,
        inputs.options,
        seed_kinds.as_ref(),
        inputs.schema,
        &seeded,
    )?;
    if let Some(graph) = &inline.use_graph {
        let wrapped_ops = std::mem::take(&mut sub_plan.ops);
        sub_plan.ops = vec![PlanOp::UseGraph {
            graph_name: graph_name_parts(graph),
            sub_plan: Some(wrapped_ops),
        }];
    }
    ops.push(scoped_subquery_op(sub_plan, scope, inline.optional));
    Ok(())
}

/// Plans the search of `s`.
fn plan_search(
    s: &SearchStatement,
    binding_kinds: &BTreeMap<String, BindingKind>,
    ops: &mut Vec<PlanOp>,
) -> Result<(), PlannerError> {
    // Search indexes hold vertices only; the executor would fail on any other binding.
    if binding_kinds.get(&s.binding).copied() != Some(BindingKind::Node) {
        return Err(PlannerError::UnsupportedPattern(format!(
            "SEARCH binding variable `{}` must refer to a node variable",
            s.binding
        )));
    }
    if let Some(filter) = s.provider.filter() {
        // What else it read would differ between rows, and the search is one of all of them.
        if !all_variables_eq(filter, &s.binding) {
            return Err(PlannerError::UnsupportedPattern(format!(
                "SEARCH ... WHERE reads the searched variable `{}` and no other",
                s.binding
            )));
        }
    }
    let provider = match &s.provider {
        SearchProvider::VectorIndex(spec) => SearchProviderPlan::VectorIndex {
            index_name: object_name_parts(&spec.index_name),
            query: spec.query.clone(),
            text: spec.text.as_ref().map(|text| {
                Box::new(TextRetrieverPlan {
                    index_name: object_name_parts(&text.index_name),
                    query: text.query.clone(),
                    vector_weight: text.weights.vector.clone(),
                    text_weight: text.weights.text.clone(),
                    fusion: text.fusion.map(|fusion| match fusion {
                        SearchFusion::Rank => crate::plan::SearchFusion::Rank,
                        SearchFusion::Score => crate::plan::SearchFusion::Score,
                    }),
                })
            }),
            limit: spec.limit.clone(),
            filter: spec.filter.clone(),
            rerank: s.rerank.as_deref().map(|rerank| {
                Box::new(SearchRerankPlan {
                    query: rerank.query.clone(),
                    property: Str::from(rerank.property.as_str()),
                    weight: rerank.weight.clone(),
                })
            }),
            expand: s.expand.as_deref().map(|expand| {
                Box::new(SearchExpandPlan {
                    binding: Str::from(expand.binding.as_str()),
                    label: Str::from(expand.label.as_str()),
                    hops: expand.hops.map(|hops| match hops {
                        SearchExpandHops::One => crate::plan::SearchExpandHops::One,
                        SearchExpandHops::Two => crate::plan::SearchExpandHops::Two,
                    }),
                    limit: expand.limit.clone(),
                    weights: expand.weights.clone(),
                })
            }),
        },
    };
    let output_kind = match s.output.kind {
        SearchOutputKind::Score => crate::plan::SearchOutputKind::Score,
        SearchOutputKind::Distance => crate::plan::SearchOutputKind::Distance,
    };
    ops.push(PlanOp::Search {
        binding: Str::from(s.binding.as_str()),
        provider,
        output: SearchOutputPlan {
            kind: output_kind,
            alias: Str::from(s.output.alias.as_str()),
        },
    });
    Ok(())
}

/// Plans both queries of `fixpoint` with every variable in sight bound, as a call's body is.
fn plan_fixpoint(
    fixpoint: &FixpointStatement,
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    ops: &mut Vec<PlanOp>,
) -> Result<(), PlannerError> {
    let plan = in_sight(inputs, vars);
    ops.push(PlanOp::Fixpoint {
        first: Box::new(plan(&fixpoint.first)?),
        newest: Str::from(fixpoint.newest.as_str()),
        step: Box::new(plan(&fixpoint.step)?),
        kept: fixpoint.kept,
    });
    Ok(())
}

/// Plans the body of `aside` the same way.
fn plan_aside(
    aside: &AsideStatement,
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    ops: &mut Vec<PlanOp>,
) -> Result<(), PlannerError> {
    let plan = in_sight(inputs, vars);
    ops.push(PlanOp::Aside {
        variable: Str::from(aside.variable.as_str()),
        body: Box::new(plan(&aside.body)?),
    });
    Ok(())
}

/// What plans a query with every one of `vars` bound.
fn in_sight<'a>(
    inputs: PlanInputs<'a>,
    vars: PlanVars<'_>,
) -> impl Fn(&CompositeQueryExpr) -> Result<PhysicalPlan, PlannerError> + use<'a> {
    let in_sight = vars.bound.iter().chain(vars.optional.iter());
    let in_sight: BTreeSet<String> = in_sight.cloned().collect();
    let (kinds, seeded) = seeded_scope(inputs.binding_kinds, vars, &in_sight);
    move |query| {
        super::build_composite_plan_seeded(
            query,
            inputs.options,
            kinds.as_ref(),
            inputs.schema,
            &seeded,
        )
    }
}

/// Converts a graph reference into the plan's name representation.
fn graph_name_parts(graph: &ObjectName) -> Vec<Str> {
    graph.parts.iter().map(|s| Str::from(s.as_str())).collect()
}

/// Plans a subquery whose results the surrounding statement consumes.
///
/// `CALL { ... }` and `SELECT ... FROM { ... }` produce the same plan shape: an
/// [`PlanOp::InlineProcedureCall`] whose sub-plan is seeded from the scope's variables and whose
/// output columns become visible to the outer statement. `scope` is therefore the only thing that
/// Builds the sub-plan a scoped subquery runs, optionally inside a graph scope.
pub(super) fn build_scoped_subquery_plan(
    graph: Option<&ObjectName>,
    body: &CompositeQueryExpr,
    inputs: PlanInputs<'_>,
) -> Result<PhysicalPlan, PlannerError> {
    let mut sub_plan = super::build_composite_plan_with_binding_kinds_and_options(
        body,
        inputs.options,
        None,
        inputs.schema,
    )?;
    if let Some(graph) = graph {
        let wrapped_ops = std::mem::take(&mut sub_plan.ops);
        sub_plan.ops = vec![PlanOp::UseGraph {
            graph_name: graph_name_parts(graph),
            sub_plan: Some(wrapped_ops),
        }];
    }
    Ok(sub_plan)
}

/// Wraps a sub-plan in the op that runs it with `scope` visible and its output merged back.
pub(super) fn scoped_subquery_op(
    sub_plan: PhysicalPlan,
    scope: crate::plan::InlineProcedureScope,
    optional: bool,
) -> PlanOp {
    PlanOp::InlineProcedureCall {
        sub_plan: Box::new(sub_plan),
        scope,
        optional,
    }
}

/// Plans `body` inside a `USE <graph>` sub-plan.
///
/// `body == None` is a bare `USE <graph>`: it selects the graph for the following parts. The scope
/// owns its binding sets, so variables bound inside it stay inside the sub-plan.
///
/// `SELECT ... FROM` does not use this entry: the standard lowers that statement to a linear query
/// containing `USE <graph> MATCH` parts (14.12 rule 26 a), which the result planner builds and plans
/// itself.
pub(super) fn plan_in_graph_scope(
    graph: &ObjectName,
    body: Option<&SimpleQueryStatement>,
    stage: usize,
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    output: PlanOutput<'_>,
) -> Result<(), PlannerError> {
    let PlanOutput { ops, annotations } = output;
    let graph_name = graph_name_parts(graph);
    let Some(body) = body else {
        ops.push(PlanOp::UseGraph {
            graph_name,
            sub_plan: None,
        });
        return Ok(());
    };
    // The scope shares the caller's binding sets: `USE` changes the working graph, not the binding
    // scope, so consecutive parts compose linearly (ISO/IEC 39075:2024 3.6.12 and 14.12 rule 26 a).
    let mut sub_ops = Vec::new();
    plan_simple_statement(
        body,
        stage,
        inputs,
        vars,
        PlanOutput {
            ops: &mut sub_ops,
            annotations,
        },
    )?;
    ops.push(PlanOp::UseGraph {
        graph_name,
        sub_plan: Some(sub_ops),
    });
    Ok(())
}

/// The dotted parts of an index name, as a plan carries them.
fn object_name_parts(name: &ObjectName) -> Vec<Str> {
    name.parts
        .iter()
        .map(|part| Str::from(part.as_str()))
        .collect()
}

#[cfg(feature = "cypher")]
mod merge;
mod path;
mod result;

pub(crate) use result::flatten_conjunction;
pub(super) use result::grouping_keys;
pub(crate) use result::plan_result_statement;
