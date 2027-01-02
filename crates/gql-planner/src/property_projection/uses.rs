//! What the operators from some place of a plan on read of the bindings before them.

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::ast::{Expr, ExprKind};

use crate::expr_children::for_each_immediate_child_expr;
use crate::plan::{AggregateSpec, PlanOp, RemovePlanItem, SearchedPart, SetPlanItem};

/// What is read of bindings.
#[derive(Debug, Default)]
pub(super) struct Uses {
    /// Those that are to stay whole elements: a projected record has no identity.
    whole: BTreeSet<String>,
    /// The properties that are read, by what they are read of.
    read: BTreeMap<String, BTreeSet<String>>,
    /// How many expressions there are.
    expressions: usize,
}

impl Uses {
    /// Whether any expression may read something.
    pub(super) const fn reads_any(&self) -> bool {
        self.expressions > 0
    }

    /// The properties that are read of `binding`, or `None` when it is to stay a whole element.
    ///
    /// It is conservative: one that stays whole without need has more read, never another result.
    pub(super) fn read_of(&self, binding: &str) -> Option<BTreeSet<String>> {
        if self.whole.contains(binding) {
            return None;
        }
        Some(self.read.get(binding).cloned().unwrap_or_default())
    }

    /// Adds what each of `ops` reads, and what is within them.
    pub(super) fn add_all(&mut self, ops: &[PlanOp]) {
        for op in ops {
            self.add_within(op);
            self.add(op);
        }
    }

    /// Adds what the plans within `op` read.
    fn add_within(&mut self, op: &PlanOp) {
        match op {
            PlanOp::OptionalMatch { sub_plan }
            | PlanOp::UseGraph {
                sub_plan: Some(sub_plan),
                ..
            } => self.add_all(sub_plan),
            PlanOp::Merge {
                matcher,
                on_match,
                on_create,
                ..
            } => {
                self.add_all(matcher);
                self.add_all(on_match);
                self.add_all(on_create);
            }
            PlanOp::HashJoin { left, right, .. } | PlanOp::CartesianProduct { left, right } => {
                self.add_all(left);
                self.add_all(right);
            }
            PlanOp::SetOperation { right: plan, .. }
            | PlanOp::InlineProcedureCall { sub_plan: plan, .. }
            | PlanOp::Aside { body: plan, .. } => self.add_all(&plan.ops),
            PlanOp::Fixpoint { first, step, .. } => {
                self.add_all(&first.ops);
                self.add_all(&step.ops);
            }
            _ => {}
        }
    }

    /// Adds what `op` itself reads, without the plans within it.
    pub(super) fn add(&mut self, op: &PlanOp) {
        self.keep_bindings(op);
        match op {
            PlanOp::PropertyFilter { predicates, .. } | PlanOp::HopFilter { predicates, .. } => {
                self.read_each(predicates);
            }
            PlanOp::SearchPaths { parts, .. } => {
                self.read_each(parts.iter().flat_map(SearchedPart::asked));
            }
            PlanOp::ExpandFilter { dst_filter, .. } => self.read_each(dst_filter),
            PlanOp::Project { columns, .. } | PlanOp::Materialize { columns, .. } => {
                self.read_each(columns.iter().map(|column| &column.expr));
            }
            PlanOp::Aggregate {
                group_by,
                aggregates,
                ..
            } => {
                self.read_each(group_by);
                for aggregate in aggregates {
                    self.read_aggregate(aggregate);
                }
            }
            PlanOp::Sort { order_by } => {
                self.read_each(order_by.items.iter().map(|item| &item.expr));
            }
            PlanOp::Window { window, .. } => window.for_each_expr(|expr| self.read(expr)),
            PlanOp::Limit { count, offset } => {
                self.read_each(count);
                self.read_each(offset);
            }
            PlanOp::TopK {
                order_by,
                k,
                offset,
            } => {
                self.read_each(order_by.items.iter().map(|item| &item.expr));
                self.read(k);
                self.read_each(offset);
            }
            PlanOp::Let { bindings } => {
                self.read_each(bindings.iter().map(|binding| &binding.value));
            }
            PlanOp::For { list, .. } => self.read(list),
            PlanOp::Filter { condition } => self.read(condition),
            PlanOp::Search { provider, .. } => {
                self.read_each(provider.operands());
                self.read_each(provider.filter());
            }
            PlanOp::CallProcedure { args, .. } => self.read_each(args),
            PlanOp::InsertVertex { properties, .. } | PlanOp::InsertEdge { properties, .. } => {
                self.read_each(properties.iter().map(|property| &property.value));
            }
            PlanOp::SetProperties { items } => {
                self.read_each(items.iter().filter_map(|item| match item {
                    SetPlanItem::Property { value, .. }
                    | SetPlanItem::AllProperties { value, .. } => Some(value),
                    SetPlanItem::Label { .. } => None,
                }));
            }
            _ => {}
        }
    }

    /// Keeps whole what `op` takes as an element, whatever its expressions say.
    ///
    /// These are what a search joins with, what a walk begins or ends at, what is written, and
    /// what has a text score: that is looked up by the id of the element.
    fn keep_bindings(&mut self, op: &PlanOp) {
        match op {
            PlanOp::Search { binding, .. } => self.keep(binding),
            PlanOp::TextScan { variable, .. }
            | PlanOp::DeleteVertex { variable }
            | PlanOp::DetachDeleteVertex { variable }
            | PlanOp::DeleteEdge { variable } => self.keep(variable),
            PlanOp::Project { columns, .. } => {
                let scored = columns
                    .iter()
                    .filter_map(|column| bare_scored(&column.expr));
                for variable in scored {
                    self.keep(variable);
                }
            }
            PlanOp::Expand { src, .. } | PlanOp::ExpandFilter { src, .. } => self.keep(src),
            PlanOp::ShortestPath { src, dst, .. }
            | PlanOp::SearchPaths { src, dst, .. }
            | PlanOp::InsertEdge { src, dst, .. } => {
                self.keep(src);
                self.keep(dst);
            }
            PlanOp::SetProperties { items } => {
                for item in items {
                    match item {
                        SetPlanItem::Property { variable, .. }
                        | SetPlanItem::AllProperties { variable, .. }
                        | SetPlanItem::Label { variable, .. } => self.keep(variable),
                    }
                }
            }
            PlanOp::RemoveProperties { items } => {
                for item in items {
                    match item {
                        RemovePlanItem::Property { variable, .. }
                        | RemovePlanItem::Label { variable, .. } => self.keep(variable),
                    }
                }
            }
            _ => {}
        }
    }

    fn read_aggregate(&mut self, aggregate: &AggregateSpec) {
        self.read_each(&aggregate.expr);
        self.read_each(&aggregate.expr2);
        self.read_each(&aggregate.filter);
        if let Some(order_by) = &aggregate.order_by {
            self.read_each(order_by.items.iter().map(|item| &item.expr));
        }
    }

    fn read_each<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expr>) {
        for expr in exprs {
            self.read(expr);
        }
    }

    /// Adds what `expr` reads.
    pub(super) fn read(&mut self, expr: &Expr) {
        self.expressions = self.expressions.saturating_add(1);
        self.walk(expr);
    }

    /// A property is read of the record. Label checks, functions of elements, arguments and bare
    /// names take the element itself.
    fn walk(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::PropertyAccess {
                expr: base,
                property,
            } if let ExprKind::Variable(variable) = &base.kind => {
                // Of `e.stats.score` this is `e.stats`: the rest is read of the value.
                if let Some(read) = self.read.get_mut(variable) {
                    if !read.contains(property) {
                        read.insert(property.clone());
                    }
                } else {
                    let read = BTreeSet::from([property.clone()]);
                    self.read.insert(variable.clone(), read);
                }
            }
            ExprKind::Variable(variable) => self.keep(variable),
            _ => for_each_immediate_child_expr(expr, |child| self.walk(child)),
        }
    }

    fn keep(&mut self, binding: &str) {
        if !self.whole.contains(binding) {
            self.whole.insert(binding.to_owned());
        }
    }
}

/// The `v` of `text_score(v.prop, query)`, if `expr` is that and nothing around it: whoever asks
/// for other scores beside it cannot do so by the id of an element anyway.
fn bare_scored(expr: &Expr) -> Option<&str> {
    let ExprKind::FunctionCall { name, args, .. } = &expr.kind else {
        return None;
    };
    let [name] = name.parts.as_slice() else {
        return None;
    };
    let [target, _] = args.as_slice() else {
        return None;
    };
    let ExprKind::PropertyAccess { expr, .. } = &target.kind else {
        return None;
    };
    match &expr.kind {
        ExprKind::Variable(variable) if name.eq_ignore_ascii_case("text_score") => Some(variable),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_barrier_bindings_cover_projected_residual_calls() {
        // The second variable of a two-variable dual score never lowers to a
        // TextScan — its bare call stays a residual Project column — yet the
        // Router keys the second TEXT round trip off its element id, so the
        // binding must stay a vertex here.
        let scored = |variable: &str| {
            Expr::new(ExprKind::FunctionCall {
                name: leaph_gql::ast::ObjectName::simple("text_score"),
                args: vec![
                    Expr::new(ExprKind::PropertyAccess {
                        expr: Box::new(Expr::new(ExprKind::Variable(variable.into()))),
                        property: "text".into(),
                    }),
                    Expr::new(ExprKind::Literal(leaph_gql::Value::Text("q".into()))),
                ],
                distinct: false,
            })
        };
        let project = PlanOp::Project {
            columns: vec![crate::plan::ProjectColumn {
                expr: scored("s"),
                alias: Some("s2".into()),
            }],
            distinct: false,
        };
        let mut uses = Uses::default();
        uses.add_all(&[project]);
        assert!(
            uses.read_of("s").is_none(),
            "bare residual call variable is protected"
        );
        // A wrapped call never reaches a Router barrier (the shape gate
        // rejects it), so it must not force hydration.
        let wrapped = PlanOp::Project {
            columns: vec![crate::plan::ProjectColumn {
                expr: Expr::new(ExprKind::BinaryOp {
                    op: leaph_gql::ast::BinaryOp::Add,
                    left: Box::new(scored("w")),
                    right: Box::new(Expr::new(ExprKind::Literal(leaph_gql::Value::Float64(1.0)))),
                }),
                alias: Some("s2".into()),
            }],
            distinct: false,
        };
        let mut uses = Uses::default();
        uses.add_all(&[wrapped]);
        assert!(
            uses.read_of("w").is_some(),
            "wrapped calls stay unprotected"
        );
    }
}
