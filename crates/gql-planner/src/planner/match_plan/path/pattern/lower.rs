use leaph_gql::ast::*;
use leaph_gql::types::{EdgeDirection, LabelExpr};
use std::collections::BTreeSet;

use super::super::super::super::match_plan::{PlanInputs, PlanOutput, PlanVars};
use super::super::super::result::flatten_conjunction;
use super::super::filters::{find_first_indexed_edge_range_in_conjunctions, quantifier_to_var_len};
use super::PathBuild;
use crate::anchor::{self, extract_simple_label};
use crate::path_extensions::{PathPatternExtensionContext, SingleEdgePathInfo};
use crate::plan::*;
use crate::planner::PlannerError;
use crate::stats::GraphStats;

pub(super) fn plan_path_pattern(
    path: &PathPattern,
    inputs: PlanInputs<'_>,
    build: PathBuild<'_>,
) -> Result<(), PlannerError> {
    reject_unsupported_path_prefix(path.prefix.as_ref())?;

    let PathBuild {
        where_conjuncts,
        vars,
        output,
    } = build;
    let PlanVars {
        bound: bound_node_vars,
        optional: optional_node_vars,
    } = vars;
    let PlanOutput { ops, annotations } = output;
    // Only the build options are read here; the path expression carries the inputs onward.
    let options = inputs.options;
    // Check for shortest-path prefix.
    let search = match path.prefix.as_ref() {
        Some(PathPatternPrefix::Search(search)) => search_of(search)?,
        _ => None,
    };
    if path.variable.is_some() && search.is_none() && !path_expression_has_var_len(&path.expr) {
        return Err(PlannerError::UnsupportedPattern(
            "path variables require a shortest-path prefix or a variable-length quantifier".into(),
        ));
    }

    let shortest_path_cost = if path.extensions.is_empty() {
        ShortestPathCost::HopCount
    } else {
        let single_edge = match &path.expr {
            PathPatternExpr::Term(term) => extract_single_edge_path_info(term),
            _ => None,
        };
        let ctx = PathPatternExtensionContext {
            prefix: path.prefix.as_ref(),
            extensions: &path.extensions,
            shortest_mode: search.map(|search| search.chosen),
            single_edge,
        };
        options.path_extensions.plan_shortest_path_cost(&ctx)?
    };

    let walks = super::turned::from_known(path, &|name| {
        bound_node_vars.contains(name) || optional_node_vars.contains(name)
    });
    // Walk the path expression to emit scan/expand ops.
    for walk in walks {
        plan_path_expr(
            &walk.expr,
            search,
            shortest_path_cost.clone(),
            path.variable.as_deref(),
            inputs,
            PathBuild {
                where_conjuncts,
                vars: PlanVars {
                    bound: bound_node_vars,
                    optional: optional_node_vars,
                },
                output: PlanOutput { ops, annotations },
            },
        )?;
    }
    Ok(())
}

fn extract_single_edge_path_info(term: &PathTerm) -> Option<SingleEdgePathInfo> {
    let term = normalize_path_term(term).ok()?;
    if term.factors.len() != 3 {
        return None;
    }
    let PathPrimary::Node(_) = &term.factors[0].primary else {
        return None;
    };
    let PathPrimary::Edge(edge) = &term.factors[1].primary else {
        return None;
    };
    let PathPrimary::Node(_) = &term.factors[2].primary else {
        return None;
    };
    let (label, label_expr) = plan_edge_expand_labels(edge);
    let var_len = term.factors[1]
        .quantifier
        .as_ref()
        .and_then(quantifier_to_var_len);
    Some(SingleEdgePathInfo {
        edge_var: edge.variable.clone(),
        direction: edge.direction,
        label: label.map(|s| s.to_string()),
        label_expr,
        var_len,
    })
}

pub(super) fn plan_path_expr(
    expr: &PathPatternExpr,
    search: Option<PathSearch>,
    shortest_path_cost: ShortestPathCost,
    path_var: Option<&str>,
    inputs: PlanInputs<'_>,
    build: PathBuild<'_>,
) -> Result<(), PlannerError> {
    let PathBuild {
        where_conjuncts,
        vars,
        output,
    } = build;
    let PlanVars {
        bound: bound_node_vars,
        optional: optional_node_vars,
    } = vars;
    let PlanOutput { ops, annotations } = output;
    match expr {
        PathPatternExpr::Term(term) => {
            super::term::plan_path_term(
                term,
                search,
                shortest_path_cost.clone(),
                path_var,
                inputs,
                PathBuild {
                    where_conjuncts,
                    vars: PlanVars {
                        bound: bound_node_vars,
                        optional: optional_node_vars,
                    },
                    output: PlanOutput { ops, annotations },
                },
            )?;
        }
        PathPatternExpr::PatternUnion(_) => {
            return Err(PlannerError::UnsupportedPattern(
                "a path pattern union (|) is not implemented".into(),
            ));
        }
        PathPatternExpr::MultisetAlternation(_) => {
            return Err(PlannerError::UnsupportedPattern(
                "a multiset alternation of path patterns (|+|) is not implemented".into(),
            ));
        }
    }
    Ok(())
}

/// A search among the paths of a pattern.
#[derive(Clone, Copy, Debug)]
pub(super) struct PathSearch {
    /// Which of them it chooses.
    pub(super) chosen: ShortestMode,
    /// What a path that it chooses is better by.
    pub(super) measure: PathMeasure,
    /// The paths that there are to choose from.
    pub(super) mode: PathMode,
}

impl PathSearch {
    /// What each `edge`, which goes by `edge_var`, adds to what its path is measured by, where
    /// `said` is what the extensions of the path say of it.
    pub(super) fn cost(
        self,
        edge: &EdgePattern,
        edge_var: &str,
        said: &ShortestPathCost,
    ) -> Result<ShortestPathCost, PlannerError> {
        match (self.measure, edge.cost.as_deref()) {
            (PathMeasure::Length, _) => Ok(said.clone()),
            (PathMeasure::Cost, Some(_)) if *said != ShortestPathCost::HopCount => Err(
                PlannerError::UnsupportedPattern("an extension of a CHEAPEST path".into()),
            ),
            (PathMeasure::Cost, Some(cost)) => Ok(ShortestPathCost::EdgeCostExpr {
                edge_var: edge_var.into(),
                expr: cost.clone(),
            }),
            (PathMeasure::Cost, None) => Err(PlannerError::UnsupportedPattern(
                "a CHEAPEST path whose edge has no COST".into(),
            )),
        }
    }
}

/// Maps a path search prefix to the search it asks for, resolving its path count. Those that may
/// choose any paths choose the shortest.
///
/// ISO allows `$param` wherever a path count appears (`nonNegativeIntegerSpecification`); the
/// executor's mode carries a literal, so a parameterized count is rejected here instead of being
/// silently replaced by a default.
fn search_of(search: &SearchPrefix) -> Result<Option<PathSearch>, PlannerError> {
    let (chosen, mode) = match search {
        SearchPrefix::AnyBest { mode, .. } | SearchPrefix::Any { k: None, mode, .. } => {
            (ShortestMode::AnyShortest, mode)
        }
        SearchPrefix::AllBest { mode, .. } => (ShortestMode::AllShortest, mode),
        SearchPrefix::BestK { k, mode, .. }
        | SearchPrefix::Any {
            k: Some(k), mode, ..
        } => (ShortestMode::ShortestK(path_count_literal(k)?), mode),
        SearchPrefix::BestKGroup { k, mode, .. } => {
            (ShortestMode::ShortestKGroup(path_count_literal(k)?), mode)
        }
        _ => return Ok(None),
    };
    Ok(Some(PathSearch {
        chosen,
        measure: search.measure().unwrap_or(PathMeasure::Length),
        mode: mode.unwrap_or(PathMode::Walk),
    }))
}

/// Resolves a literal path count; a parameterized count is not lowered yet.
fn path_count_literal(count: &PathCount) -> Result<u64, PlannerError> {
    match count {
        PathCount::Literal(value) => Ok(*value),
        PathCount::Parameter(name) => Err(PlannerError::UnsupportedPattern(format!(
            "parameterized path counts (`{name}`) are not implemented; use an integer literal"
        ))),
    }
}

/// Rejects path prefixes whose semantics this planner does not implement.
///
/// A prefix that parses but is not lowered changes which paths a pattern matches or how many it
/// returns. Planning the bare path expression instead would answer a different query, so the prefix
/// fails the build. `TRAIL`, `SIMPLE` and `ACYCLIC` are taken off the paths before.
fn reject_unsupported_path_prefix(prefix: Option<&PathPatternPrefix>) -> Result<(), PlannerError> {
    let unsupported = |what: &str| Err(PlannerError::UnsupportedPattern(what.into()));
    match prefix {
        // `WALK` asks for no traversal restriction, which is what the planner already does.
        None
        | Some(PathPatternPrefix::Mode {
            mode: PathMode::Walk,
            ..
        }) => Ok(()),
        Some(PathPatternPrefix::Mode { .. }) => {
            unsupported("a path mode (TRAIL, SIMPLE or ACYCLIC) here is not implemented")
        }
        Some(PathPatternPrefix::Search(SearchPrefix::All { .. })) => {
            unsupported("the path search prefix ALL is not implemented")
        }
        #[cfg(feature = "cypher")]
        Some(PathPatternPrefix::Search(SearchPrefix::CountPaths { .. })) => {
            unsupported("COUNT PATHS is not implemented")
        }
        Some(PathPatternPrefix::Search(_)) => Ok(()),
    }
}

fn path_expression_has_var_len(expr: &PathPatternExpr) -> bool {
    match expr {
        PathPatternExpr::Term(term) => path_term_has_var_len(term),
        PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => {
            terms.iter().any(path_term_has_var_len)
        }
    }
}

fn path_term_has_var_len(term: &PathTerm) -> bool {
    let Ok(term) = normalize_path_term(term) else {
        return false;
    };
    term.factors.iter().any(|factor| {
        factor
            .quantifier
            .as_ref()
            .and_then(quantifier_to_var_len)
            .is_some()
            || matches!(
                &factor.primary,
                PathPrimary::Parenthesized { expr, .. } if path_expression_has_var_len(expr)
            )
    })
}

pub(super) fn var_len_path_var_fields(
    path_var: Option<&str>,
    var_len: Option<&VarLenSpec>,
) -> (Option<Str>, bool) {
    if var_len.is_none() {
        return (None, false);
    }
    (path_var.map(Into::into), path_var.is_some())
}

/// Pre-extracted path element for lookahead during planning.
pub(super) enum PathElement {
    Node {
        var: String,
        node: NodePattern,
    },
    Edge {
        var: String,
        edge: EdgePattern,
        quantifier: Option<PathQuantifier>,
    },
    Sub {
        expr: PathPatternExpr,
        quantifier: Option<PathQuantifier>,
        /// What the part asks each time.
        condition: Option<Expr>,
    },
}

/// Single-hop `(near)-[edge]->(far)` inside a quantified parenthesized subpath.
pub(super) struct QuantifiedHopSubpath {
    pub near_var: String,
    pub edge: EdgePattern,
    pub edge_var: String,
    pub far_var: String,
    pub var_len: VarLenSpec,
    /// What it asks of the nodes of each hop.
    pub asked: Vec<Expr>,
}

/// The hop that `expr` repeats as `quantifier` says, the factor at `position` of its path.
pub(super) fn quantified_hop_subpath(
    expr: &PathPatternExpr,
    quantifier: Option<&PathQuantifier>,
    position: usize,
) -> Result<QuantifiedHopSubpath, PlannerError> {
    let unsupported = |what: &str| PlannerError::UnsupportedPattern(what.into());
    let var_len = quantifier
        .and_then(quantifier_to_var_len)
        .ok_or_else(|| unsupported("such a part of a path is not implemented"))?;
    let one_hop =
        || unsupported("a repeated part of a path that is not one edge is not implemented");
    let PathPatternExpr::Term(term) = expr else {
        return Err(one_hop());
    };
    let term = normalize_path_term(term)?;
    let [near, edge, far] = term.factors.as_slice() else {
        return Err(one_hop());
    };
    let (PathPrimary::Node(near), PathPrimary::Edge(edge), PathPrimary::Node(far)) =
        (&near.primary, &edge.primary, &far.primary)
    else {
        return Err(one_hop());
    };
    if term
        .factors
        .iter()
        .any(|factor| factor.quantifier.is_some())
    {
        return Err(one_hop());
    }
    let named = |name: &Option<String>, part: &str| {
        let name = name.clone();
        name.unwrap_or_else(|| format!("__anon_{part}{position}"))
    };
    let near_var = named(&near.variable, "near");
    let far_var = named(&far.variable, "far");
    let mut asked = node_conditions(&near_var, near);
    asked.extend(node_conditions(&far_var, far));
    Ok(QuantifiedHopSubpath {
        near_var,
        edge_var: named(&edge.variable, "e"),
        edge: edge.clone(),
        far_var,
        var_len,
        asked,
    })
}

/// All that `node` asks of what `var` binds.
pub(super) fn node_conditions(var: &str, node: &NodePattern) -> Vec<Expr> {
    let label = node.label.as_ref().map(|label| {
        Expr::new(ExprKind::IsLabeled {
            expr: Box::new(Expr::var(var)),
            label: label.clone(),
            negated: false,
        })
    });
    let others = super::super::filters::collect_node_inline_predicates(var, node);
    label.into_iter().chain(others).collect()
}

fn node_emits_full_vertex_scan(
    var: &str,
    node: &NodePattern,
    stats: Option<&dyn GraphStats>,
    conditional_candidates: &[ConditionalScanCandidate],
    annotations: &PlanAnnotations,
) -> bool {
    if let Some(stats) = stats
        && let Some(where_expr) = &node.where_clause
        && anchor::find_index_intersection(var, where_expr, stats).is_some()
    {
        return false;
    }
    if let Some(anchor) = &annotations.optimizer.anchor
        && &*anchor.variable == var
    {
        match &anchor.source {
            AnchorSource::PropertyEquality { .. }
            | AnchorSource::InlinePropertyEquality { .. }
            | AnchorSource::PropertyRange { .. }
            | AnchorSource::PropertyPrefix { .. } => return false,
            AnchorSource::LabelCardinality { .. }
            | AnchorSource::SchemaEndpoint
            | AnchorSource::FullScan => {}
        }
    }
    conditional_candidates
        .iter()
        .filter(|c| &*c.variable == var)
        .count()
        == 0
}

fn edge_has_indexed_scannable_equality(
    edge_var: &str,
    edge: &EdgePattern,
    stats: Option<&dyn GraphStats>,
    where_conjuncts: &[Expr],
) -> bool {
    let Some(stats) = stats else {
        return false;
    };
    let edge_label_binding = extract_simple_label(&edge.label);
    let edge_label = edge_label_binding.as_deref();
    for p in &edge.properties {
        if stats.is_edge_property_indexed_for(edge_label, &p.name, edge.direction)
            && anchor::scan_value_from_expr(&p.value).is_some()
        {
            return true;
        }
    }
    for c in where_conjuncts {
        if has_indexed_edge_bound(c, edge_var, edge_label, edge.direction, stats) {
            return true;
        }
    }
    if let Some(w) = &edge.where_clause {
        for c in flatten_conjunction(w) {
            if has_indexed_edge_bound(&c, edge_var, edge_label, edge.direction, stats) {
                return true;
            }
        }
    }
    false
}

/// `true` when the conjunct binds an indexed equality, scannable IN union,
/// one-sided range bound, or TEXT prefix bound on this edge.
fn has_indexed_edge_bound(
    conjunct: &Expr,
    edge_var: &str,
    edge_label: Option<&str>,
    edge_direction: EdgeDirection,
    stats: &dyn GraphStats,
) -> bool {
    if let Some((v, prop, _)) = super::super::filters::parse_edge_var_property_equality(conjunct)
        && v == edge_var
        && stats.is_edge_property_indexed_for(edge_label, &prop, edge_direction)
    {
        return true;
    }
    if let Some((v, prop, _)) = super::super::filters::parse_edge_var_property_inlist(conjunct)
        && v == edge_var
        && stats.is_edge_property_indexed_for(edge_label, &prop, edge_direction)
    {
        return true;
    }
    // The range, prefix and LIKE-prefix probes all answer `Option<…>`: `true` when any of them finds a scannable bound. The prefix
    // probes are Cypher-only, so without that feature only the range probe can answer.
    find_first_indexed_edge_range_in_conjunctions(
        std::slice::from_ref(conjunct),
        edge_var,
        edge_label,
        edge_direction,
        stats,
    )
    .is_some()
        || {
            #[cfg(feature = "cypher")]
            {
                super::super::filters::find_first_indexed_edge_prefix_in_conjunctions(
                    std::slice::from_ref(conjunct),
                    edge_var,
                    edge_label,
                    edge_direction,
                    stats,
                )
                .is_some()
                    || super::super::filters::find_first_indexed_edge_like_prefix_in_conjunctions(
                        std::slice::from_ref(conjunct),
                        edge_var,
                        edge_label,
                        edge_direction,
                        stats,
                    )
                    .is_some()
            }
            #[cfg(not(feature = "cypher"))]
            {
                false
            }
        }
}

pub(super) fn first_hop_supports_leading_edge_index(
    elements: &[PathElement],
    where_conjuncts: &[Expr],
    stats: Option<&dyn GraphStats>,
    conditional_candidates: &[ConditionalScanCandidate],
    annotations: &PlanAnnotations,
    shortest_mode: Option<ShortestMode>,
) -> bool {
    if shortest_mode.is_some() {
        return false;
    }
    if elements.len() < 3 {
        return false;
    }
    let PathElement::Node { var: nv, node } = &elements[0] else {
        return false;
    };
    let PathElement::Edge {
        edge,
        quantifier,
        var: ev,
    } = &elements[1]
    else {
        return false;
    };
    if quantifier
        .as_ref()
        .and_then(quantifier_to_var_len)
        .is_some()
    {
        return false;
    }
    if !matches!(
        edge.direction,
        EdgeDirection::PointingRight | EdgeDirection::PointingLeft | EdgeDirection::Undirected
    ) {
        return false;
    }
    // Keep the first hop as a normal scan when the path is cyclic. WCOJ rewriting only recognises
    // Expand/ExpandFilter hops; converting the first hop into EdgeIndexScan+EdgeBindEndpoints would
    // prevent cycle detection and optimisation.
    if elements[2..]
        .iter()
        .any(|e| matches!(e, PathElement::Node { var, .. } if var == nv))
    {
        return false;
    }
    if !node_emits_full_vertex_scan(nv, node, stats, conditional_candidates, annotations) {
        return false;
    }
    edge_has_indexed_scannable_equality(ev, edge, stats, where_conjuncts)
}

/// Split edge pattern label into a cheap single-name [`PlanOp::Expand::label`] plus an optional
/// [`PlanOp::Expand::label_expr`] for unions, negation, `&`, etc.
pub(super) fn plan_edge_expand_labels(
    edge: &EdgePattern,
) -> (Option<EdgeLabelRef>, Option<LabelExpr>) {
    match &edge.label {
        None => (None, None),
        Some(LabelExpr::Name(n)) => (Some(EdgeLabelRef::from(n.as_str())), None),
        Some(le) => (None, Some(le.clone())),
    }
}

/// Expand §16.10 simplified path factors into ordinary `Edge` / `Node` factors so existing
/// join-order, cycle detection, and `Expand` planning apply.
pub(super) fn normalize_path_term(term: &PathTerm) -> Result<PathTerm, PlannerError> {
    let mut out_factors = Vec::with_capacity(term.factors.len().saturating_mul(2));
    for (i, factor) in term.factors.iter().enumerate() {
        match &factor.primary {
            PathPrimary::Simplified(sp) => {
                let n_el = sp.elements.len();
                if n_el == 0 {
                    return Err(PlannerError::UnsupportedPattern(
                        "empty simplified path segment".into(),
                    ));
                }
                let mut eid = 0usize;
                let mut chunks: Vec<Vec<(EdgePattern, Option<PathQuantifier>)>> =
                    Vec::with_capacity(n_el);
                for elem in &sp.elements {
                    chunks.push(lower_simplified_element_edges(elem, i, &mut eid)?);
                }
                let total_edges: usize = chunks.iter().map(Vec::len).sum();
                if factor.quantifier.is_some() && total_edges != 1 {
                    return Err(PlannerError::UnsupportedPattern(
                        "path quantifier on multi-segment simplified edge is not supported".into(),
                    ));
                }
                for (j, chunk) in chunks.into_iter().enumerate() {
                    let n_in_chunk = chunk.len();
                    for (k, (edge_pat, inner_q)) in chunk.into_iter().enumerate() {
                        let quantifier = if total_edges == 1 {
                            match (inner_q, factor.quantifier.clone()) {
                                (Some(q), _) => Some(q),
                                (None, outer) => outer,
                            }
                        } else {
                            inner_q
                        };
                        out_factors.push(PathFactor {
                            span: edge_pat.span,
                            primary: PathPrimary::Edge(edge_pat),
                            quantifier,
                        });
                        if k + 1 < n_in_chunk {
                            let mid_var = format!("__simpl_mid_in_{i}_{j}_{k}");
                            out_factors.push(PathFactor {
                                span: factor.span,
                                primary: PathPrimary::Node(NodePattern {
                                    span: factor.span,
                                    variable: Some(mid_var),
                                    is_or_colon: None,
                                    label: None,
                                    properties: vec![],
                                    where_clause: None,
                                }),
                                quantifier: None,
                            });
                        }
                    }
                    if j + 1 < n_el {
                        let mid_var = format!("__simpl_mid_el_{i}_{j}");
                        out_factors.push(PathFactor {
                            span: factor.span,
                            primary: PathPrimary::Node(NodePattern {
                                span: factor.span,
                                variable: Some(mid_var),
                                is_or_colon: None,
                                label: None,
                                properties: vec![],
                                where_clause: None,
                            }),
                            quantifier: None,
                        });
                    }
                }
            }
            _ => out_factors.push(factor.clone()),
        }
    }
    Ok(PathTerm {
        span: term.span,
        factors: out_factors,
    })
}

fn peel_all_groups(mut c: &SimplifiedContents) -> &SimplifiedContents {
    while let SimplifiedContents::Group(inner) = c {
        c = inner.as_ref();
    }
    c
}

/// True when `c` contains `Concatenation` (juxtaposition of factorLows inside §16.12).
fn has_concatenation(c: &SimplifiedContents) -> bool {
    match c {
        SimplifiedContents::Concatenation(_, _) => true,
        SimplifiedContents::Group(inner)
        | SimplifiedContents::Negation(inner)
        | SimplifiedContents::Quantified(inner, _) => has_concatenation(inner),
        SimplifiedContents::DirectionOverride(_, inner) => has_concatenation(inner),
        SimplifiedContents::Conjunction(a, b)
        | SimplifiedContents::Union(a, b)
        | SimplifiedContents::MultisetAlternation(a, b) => {
            has_concatenation(a) || has_concatenation(b)
        }
        SimplifiedContents::Label(_) => false,
    }
}

fn flatten_alt_branches(c: &SimplifiedContents) -> Vec<&SimplifiedContents> {
    match c {
        SimplifiedContents::Union(a, b) | SimplifiedContents::MultisetAlternation(a, b) => {
            let mut v = flatten_alt_branches(a);
            v.extend(flatten_alt_branches(b));
            v
        }
        _ => vec![c],
    }
}

fn flatten_concat_branches(c: &SimplifiedContents) -> Vec<&SimplifiedContents> {
    match c {
        SimplifiedContents::Concatenation(a, b) => {
            let mut v = flatten_concat_branches(a);
            v.extend(flatten_concat_branches(b));
            v
        }
        _ => vec![c],
    }
}

/// One slash-delimited simplified element (`-/ ... /->` etc.) → 1+ edge tuples.
fn lower_simplified_element_edges(
    elem: &SimplifiedElement,
    factor_idx: usize,
    eid: &mut usize,
) -> Result<Vec<(EdgePattern, Option<PathQuantifier>)>, PlannerError> {
    let c = peel_all_groups(&elem.contents);
    match c {
        SimplifiedContents::Union(_, _) | SimplifiedContents::MultisetAlternation(_, _) => {
            let branches = flatten_alt_branches(c);
            if branches.is_empty() {
                return Err(PlannerError::UnsupportedPattern(
                    "empty simplified path alternative".into(),
                ));
            }
            let mut merged_dir: Option<EdgeDirection> = None;
            let mut label_acc: Option<LabelExpr> = None;
            for b in &branches {
                if has_concatenation(b) {
                    return Err(PlannerError::UnsupportedPattern(
                        "union or |+| combined with concatenated simplified hops is not supported by the planner".into(),
                    ));
                }
                let b = peel_all_groups(b);
                let (branch_q, after_q) = peel_simplified_quantifier(b);
                if branch_q.is_some() {
                    return Err(PlannerError::UnsupportedPattern(
                        "quantified alternatives in a simplified path are not supported by the planner".into(),
                    ));
                }
                let (dir, rest) = peel_simplified_direction_overrides(elem.direction, after_q)?;
                let lbl = simplified_contents_to_label_expr(rest)?;
                match merged_dir {
                    None => merged_dir = Some(dir),
                    Some(d) if d == dir => {}
                    _ => {
                        return Err(PlannerError::UnsupportedPattern(
                            "simplified path alternatives with different directions are not supported by the planner".into(),
                        ));
                    }
                }
                label_acc = Some(match label_acc {
                    None => lbl,
                    Some(prev) => LabelExpr::Or(Box::new(prev), Box::new(lbl)),
                });
            }
            let j = *eid;
            *eid += 1;
            Ok(vec![(
                EdgePattern {
                    span: elem.span,
                    direction: merged_dir.expect("non-empty branches"),
                    variable: Some(format!("__simpl_e{factor_idx}_{j}")),
                    is_or_colon: None,
                    label: Some(label_acc.expect("non-empty branches")),
                    properties: vec![],
                    where_clause: None,
                    cost: None,
                },
                None,
            )])
        }
        _ => {
            let parts = flatten_concat_branches(c);
            let mut out = Vec::new();
            for p in parts {
                out.append(&mut lower_factor_low_maybe_multi(elem, p, factor_idx, eid)?);
            }
            Ok(out)
        }
    }
}

fn lower_factor_low_maybe_multi(
    elem: &SimplifiedElement,
    factor_low: &SimplifiedContents,
    factor_idx: usize,
    eid: &mut usize,
) -> Result<Vec<(EdgePattern, Option<PathQuantifier>)>, PlannerError> {
    let (quant, after_q) = peel_simplified_quantifier(factor_low);
    let after_q = peel_all_groups(after_q);
    if let SimplifiedContents::Concatenation(_, _) = after_q {
        if quant.is_some() {
            return Err(PlannerError::UnsupportedPattern(
                "quantifier on a concatenated simplified path group is not supported".into(),
            ));
        }
        let mut v = Vec::new();
        for p in flatten_concat_branches(after_q) {
            v.push(lower_one_simplified_edge_piece(
                elem, p, factor_idx, *eid, None,
            )?);
            *eid += 1;
        }
        Ok(v)
    } else {
        let e = lower_one_simplified_edge_piece(elem, after_q, factor_idx, *eid, quant)?;
        *eid += 1;
        Ok(vec![e])
    }
}

fn lower_one_simplified_edge_piece(
    elem: &SimplifiedElement,
    piece: &SimplifiedContents,
    factor_idx: usize,
    j: usize,
    forced_quant: Option<PathQuantifier>,
) -> Result<(EdgePattern, Option<PathQuantifier>), PlannerError> {
    let (inner_q, after_q) = peel_simplified_quantifier(piece);
    if inner_q.is_some() && forced_quant.is_some() {
        return Err(PlannerError::UnsupportedPattern(
            "conflicting quantifiers on simplified path piece".into(),
        ));
    }
    let quant = inner_q.or(forced_quant);
    let (direction, rest) = peel_simplified_direction_overrides(elem.direction, after_q)?;
    if has_concatenation(rest) {
        return Err(PlannerError::UnsupportedPattern(
            "nested simplified path concatenation is not supported by the planner".into(),
        ));
    }
    let label = simplified_contents_to_label_expr(rest)?;
    Ok((
        EdgePattern {
            span: elem.span,
            direction,
            variable: Some(format!("__simpl_e{factor_idx}_{j}")),
            is_or_colon: None,
            label: Some(label),
            properties: vec![],
            where_clause: None,
            cost: None,
        },
        quant,
    ))
}

fn peel_simplified_quantifier(
    c: &SimplifiedContents,
) -> (Option<PathQuantifier>, &SimplifiedContents) {
    match c {
        SimplifiedContents::Quantified(inner, q) => (Some(q.clone()), inner.as_ref()),
        SimplifiedContents::Group(inner) => peel_simplified_quantifier(inner),
        _ => (None, c),
    }
}

fn peel_simplified_direction_overrides(
    mut dir: EdgeDirection,
    mut c: &SimplifiedContents,
) -> Result<(EdgeDirection, &SimplifiedContents), PlannerError> {
    loop {
        match c {
            SimplifiedContents::Group(inner) => c = inner,
            SimplifiedContents::DirectionOverride(d, inner) => {
                dir = *d;
                c = inner;
            }
            SimplifiedContents::Quantified(_, _) => {
                return Err(PlannerError::UnsupportedPattern(
                    "mis-ordered quantifier inside simplified path".into(),
                ));
            }
            _ => return Ok((dir, c)),
        }
    }
}

fn simplified_contents_to_label_expr(c: &SimplifiedContents) -> Result<LabelExpr, PlannerError> {
    match c {
        SimplifiedContents::Label(le) => Ok(le.clone()),
        SimplifiedContents::Group(inner) => simplified_contents_to_label_expr(inner),
        SimplifiedContents::Conjunction(a, b) => Ok(LabelExpr::And(
            Box::new(simplified_contents_to_label_expr(a)?),
            Box::new(simplified_contents_to_label_expr(b)?),
        )),
        SimplifiedContents::Union(a, b) => Ok(LabelExpr::Or(
            Box::new(simplified_contents_to_label_expr(a)?),
            Box::new(simplified_contents_to_label_expr(b)?),
        )),
        // Multiset alternation (|+|): planner treats like set union for edge typing; multiplicity is not modeled.
        SimplifiedContents::MultisetAlternation(a, b) => Ok(LabelExpr::Or(
            Box::new(simplified_contents_to_label_expr(a)?),
            Box::new(simplified_contents_to_label_expr(b)?),
        )),
        SimplifiedContents::Negation(inner) => Ok(LabelExpr::Not(Box::new(
            simplified_contents_to_label_expr(inner)?,
        ))),
        SimplifiedContents::Concatenation(_, _) => Err(PlannerError::UnsupportedPattern(
            "concatenated simplified path should be lowered before label conversion".into(),
        )),
        SimplifiedContents::Quantified(_, _) => Err(PlannerError::UnsupportedPattern(
            "unexpected quantifier while lowering simplified path".into(),
        )),
        SimplifiedContents::DirectionOverride(_, _) => Err(PlannerError::UnsupportedPattern(
            "unexpected direction override while lowering simplified path".into(),
        )),
    }
}

/// Per-hop auxiliary binding for [`PlanOp::Expand`] / [`PlanOp::ExpandFilter`] / [`PlanOp::EdgeBindEndpoints`]
/// when the linear query references `{edge_var}__hop_aux`.
pub(super) fn hop_aux_binding_for_edge_if_referenced(
    edge_var: &str,
    referenced: &BTreeSet<String>,
) -> Option<Str> {
    let name = format!("{edge_var}__hop_aux");
    referenced.contains(&name).then_some(name.into())
}
