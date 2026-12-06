use leaph_gql::ast::*;
use std::collections::BTreeSet;

use super::PlannerError;
use super::match_plan::{PlanInputs, PlanOutput, PlanVars};
use crate::plan::*;
use crate::pushdown;
// ════════════════════════════════════════════════════════════════════════════════
// Bushy Join Detection
// ════════════════════════════════════════════════════════════════════════════════

/// The number of leading parts a bushy join may plan as independent groups: the `MATCH` and
/// `FOR` statements before the first statement of any other kind. Every later statement (a
/// filter, a write, a call) reads the joined rows, so it is planned after the join instead of
/// inside one of its branches.
pub(super) fn join_prefix_len(parts: &[SimpleQueryStatement]) -> usize {
    parts
        .iter()
        .position(|part| {
            !matches!(
                part,
                SimpleQueryStatement::Match(_) | SimpleQueryStatement::For(_)
            )
        })
        .unwrap_or(parts.len())
}

/// Detect independent groups among `parts` (a join prefix, see [`join_prefix_len`]) by the
/// variables each binds or reads. Returns groups of part indices. If all parts are dependent,
/// returns a single group.
///
/// Uses a variable→part-index hash map for O(V + N) grouping instead of O(N²)
/// pairwise comparison, where V = total variable count and N = number of parts.
pub(super) fn detect_independent_match_groups(parts: &[SimpleQueryStatement]) -> Vec<Vec<usize>> {
    let n = parts.len();
    let mut uf = UnionFind::new(n);

    // Map: variable name → first part index that mentions it.
    let mut var_first_part: rapidhash::RapidHashMap<String, usize> =
        rapidhash::RapidHashMap::default();

    for (i, part) in parts.iter().enumerate() {
        for var in part_variables(part) {
            match var_first_part.entry(var) {
                std::collections::hash_map::Entry::Occupied(e) => {
                    // Variable seen before: merge groups.
                    uf.union(*e.get(), i);
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(i);
                }
            }
        }
    }

    // Collect groups preserving order.
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> =
        std::collections::BTreeMap::new();
    for i in 0..n {
        groups.entry(uf.find(i)).or_default().push(i);
    }

    groups.into_values().collect()
}

/// The variables `part` binds or reads, as far as grouping needs them: a `MATCH`'s pattern
/// variables and a `FOR`'s variables with those its list reads.
fn part_variables(part: &SimpleQueryStatement) -> BTreeSet<String> {
    let mut vars = BTreeSet::new();
    match part {
        SimpleQueryStatement::Match(m) => collect_pattern_variables(&m.pattern, &mut vars),
        SimpleQueryStatement::For(f) => {
            vars.insert(f.variable.clone());
            if let Some(ordinality) = &f.ordinality {
                vars.insert(ordinality.variable.clone());
            }
            vars.extend(pushdown::collect_variables(&f.list));
        }
        _ => {}
    }
    vars
}

/// Lightweight union-find with path compression and union by rank.
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        // Path splitting (iterative path compression).
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        // Union by rank.
        match self.rank[ra].cmp(&self.rank[rb]) {
            std::cmp::Ordering::Less => self.parent[ra] = rb,
            std::cmp::Ordering::Greater => self.parent[rb] = ra,
            std::cmp::Ordering::Equal => {
                self.parent[rb] = ra;
                self.rank[ra] += 1;
            }
        }
    }
}

/// Collect all pattern variables from a `GraphPattern`.
fn collect_pattern_variables(pattern: &GraphPattern, vars: &mut BTreeSet<String>) {
    for path in &pattern.paths {
        collect_path_expr_variables(&path.expr, vars);
        if let Some(v) = &path.variable {
            vars.insert(v.clone());
        }
    }
    // WHERE clause references.
    if let Some(where_expr) = &pattern.where_clause {
        for v in pushdown::collect_variables(where_expr) {
            vars.insert(v);
        }
    }
}

fn collect_path_expr_variables(expr: &PathPatternExpr, vars: &mut BTreeSet<String>) {
    match expr {
        PathPatternExpr::Term(term) => {
            for factor in &term.factors {
                match &factor.primary {
                    PathPrimary::Node(node) => {
                        if let Some(v) = &node.variable {
                            vars.insert(v.clone());
                        }
                    }
                    PathPrimary::Edge(edge) => {
                        if let Some(v) = &edge.variable {
                            vars.insert(v.clone());
                        }
                    }
                    PathPrimary::Parenthesized { expr, .. } => {
                        collect_path_expr_variables(expr, vars);
                    }
                    PathPrimary::Simplified(_) => {}
                }
            }
        }
        PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => {
            for term in terms {
                for factor in &term.factors {
                    match &factor.primary {
                        PathPrimary::Node(node) => {
                            if let Some(v) = &node.variable {
                                vars.insert(v.clone());
                            }
                        }
                        PathPrimary::Edge(edge) => {
                            if let Some(v) = &edge.variable {
                                vars.insert(v.clone());
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Build bushy join plan for independent MATCH groups. Each group starts from the names `vars`
/// holds; on return `vars` holds every name a group bound, for the statements after the join.
pub(super) fn plan_bushy_join(
    groups: &[Vec<usize>],
    parts: &[SimpleQueryStatement],
    inputs: PlanInputs<'_>,
    vars: PlanVars<'_>,
    output: PlanOutput<'_>,
) -> Result<(), PlannerError> {
    let PlanOutput { ops, annotations } = output;
    let mut joined_bound = BTreeSet::new();
    let mut joined_optional = BTreeSet::new();
    let mut sub_plans: Vec<Vec<PlanOp>> = Vec::new();
    let mut sub_vars: Vec<BTreeSet<String>> = Vec::new();

    for group in groups {
        let mut group_ops = Vec::new();
        let mut bound_node_vars = vars.bound.clone();
        let mut optional_node_vars = vars.optional.clone();

        for &idx in group {
            super::match_plan::plan_simple_statement(
                &parts[idx],
                idx,
                inputs,
                PlanVars {
                    bound: &mut bound_node_vars,
                    optional: &mut optional_node_vars,
                },
                PlanOutput {
                    ops: &mut group_ops,
                    annotations,
                },
            )?;
        }

        let group_vars = group
            .iter()
            .filter_map(|&idx| parts.get(idx))
            .flat_map(part_variables)
            .collect::<BTreeSet<_>>();
        sub_vars.push(group_vars);
        sub_plans.push(group_ops);
        joined_bound.extend(bound_node_vars);
        joined_optional.extend(optional_node_vars);
    }
    vars.bound.extend(joined_bound);
    vars.optional.extend(joined_optional);

    // Join sub-plans pairwise.
    let mut result_ops = sub_plans.remove(0);
    let mut result_vars = sub_vars.remove(0);

    for (plan, vars) in sub_plans.into_iter().zip(sub_vars) {
        let shared: Vec<String> = result_vars.intersection(&vars).cloned().collect();

        let left = std::mem::take(&mut result_ops);
        if shared.is_empty() {
            result_ops = vec![PlanOp::CartesianProduct { left, right: plan }];
        } else {
            let join_keys: Vec<Str> = shared.iter().map(|s| Str::from(s.as_str())).collect();
            result_ops = vec![PlanOp::HashJoin {
                left,
                right: plan,
                join_keys,
            }];
        }

        result_vars.extend(vars);
    }

    ops.extend(result_ops);
    Ok(())
}
