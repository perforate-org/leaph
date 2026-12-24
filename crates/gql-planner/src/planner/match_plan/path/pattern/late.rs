//! Predicates written on a pattern element that read what the pattern binds after it.
//!
//! `(b {n: a.n})-[]->(a)` checks `b` against `a`, which the walk reaches later, and
//! `(b {n: a.n}), (a)` against a path that another branch of the product reads. Such a predicate
//! means the same in the pattern's `WHERE`, so it is taken there.

use std::collections::BTreeSet;

use leaph_gql::ast::Expr;
use rapidhash::RapidHashSet;

use crate::plan::PlanOp;
use crate::pushdown::{add_produced_vars, collect_variables_ref};

/// Takes from `ops[start..]` the predicates that read a name of `awaited` (what the pattern binds)
/// no op up to theirs has bound.
pub(super) fn take(ops: &mut Vec<PlanOp>, start: usize, awaited: &BTreeSet<String>) -> Vec<Expr> {
    let mut late = Vec::new();
    let mut bound = RapidHashSet::default();
    for mut op in ops.split_off(start) {
        add_produced_vars(&op, &mut bound);
        match &mut op {
            PlanOp::PropertyFilter { predicates, .. } => {
                late.extend(predicates.extract_if(.., |p| is_early(p, awaited, &bound)));
                if predicates.is_empty() {
                    continue;
                }
            }
            PlanOp::ExpandFilter { dst_filter, .. } => {
                late.extend(dst_filter.extract_if(.., |p| is_early(p, awaited, &bound)));
            }
            _ => {}
        }
        ops.push(op);
    }
    late
}

/// Whether `predicate` stands before something it reads is bound.
fn is_early(predicate: &Expr, awaited: &BTreeSet<String>, bound: &RapidHashSet<String>) -> bool {
    let mut early = false;
    collect_variables_ref(predicate, &mut |name| {
        early |= awaited.contains(name) && !bound.contains(name);
    });
    early
}
