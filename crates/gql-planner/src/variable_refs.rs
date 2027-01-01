//! Collect unqualified variable names referenced anywhere in a linear query (for demand-driven plan fields).
//!
//! Includes variables inside [`SimpleQueryStatement::InlineProcedureCall`] bodies (`CALL { ... }`).

use std::collections::BTreeSet;
use std::iter;

use leaph_gql::ast::*;

use crate::pushdown::collect_variables_ref;

/// All `Variable` names appearing in `query` (parts, result, prefix bindings, nested composite in bindings).
#[must_use]
pub fn linear_query_referenced_variables(query: &LinearQueryStatement) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    linear_query_referenced_variables_into(query, &mut out);
    out
}

fn linear_query_referenced_variables_into(
    query: &LinearQueryStatement,
    out: &mut BTreeSet<String>,
) {
    for def in &query.prefix_bindings {
        match &def.initializer {
            ProcedureBindingInitializer::Expr(e) => add_expr_vars(e, out),
            ProcedureBindingInitializer::Query(boxed) => add_composite_vars(boxed.as_ref(), out),
            ProcedureBindingInitializer::Object(_) => {}
        }
    }
    for part in &query.parts {
        simple_statement_vars(part, out);
    }
    if let Some(result) = &query.result {
        result_statement_vars(result, out);
    }
}

fn add_composite_vars(c: &CompositeQueryExpr, out: &mut BTreeSet<String>) {
    linear_query_referenced_variables_into(&c.left, out);
    for (_, q) in &c.rest {
        linear_query_referenced_variables_into(q, out);
    }
}

/// Every name in `query`, whether it reads what the name stands for, or a pattern of it does or
/// says what it stands for.
pub(crate) fn mentioned_names(query: &CompositeQueryExpr) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    add_composite_vars(query, &mut names);
    let rest = query.rest.iter().map(|(_, one)| one);
    for part in iter::once(&query.left)
        .chain(rest)
        .flat_map(|one| &one.parts)
    {
        names.extend(bound_names(part));
    }
    names
}

/// The names in `part` that stand for something from it on, and those that they are made of.
pub(crate) fn part_names(part: &SimpleQueryStatement) -> BTreeSet<String> {
    let mut names = bound_names(part);
    simple_statement_vars(part, &mut names);
    names
}

fn bound_names(part: &SimpleQueryStatement) -> BTreeSet<String> {
    match part {
        SimpleQueryStatement::Match(m) => graph_pattern_bound_names(&m.pattern),
        SimpleQueryStatement::Let(l) => l.bindings.iter().map(|b| b.variable.clone()).collect(),
        SimpleQueryStatement::For(f) => {
            let place = f.ordinality.iter().map(|place| place.variable.clone());
            iter::once(f.variable.clone()).chain(place).collect()
        }
        SimpleQueryStatement::InlineProcedureCall(call) => {
            let mut names = mentioned_names(&call.body);
            names.extend(column_names(&call.body.left));
            names
        }
        SimpleQueryStatement::CallProcedure(call) => {
            let items = call.yield_items.iter().flatten();
            items
                .map(|item| item.alias.as_ref().unwrap_or(&item.name).clone())
                .collect()
        }
        SimpleQueryStatement::Focused {
            body: Some(body), ..
        } => bound_names(body),
        _ => BTreeSet::new(),
    }
}

/// The names of the columns that `query` returns.
pub(crate) fn column_names(query: &LinearQueryStatement) -> BTreeSet<String> {
    let Some(ResultStatement::Return(returned)) = &query.result else {
        return BTreeSet::new();
    };
    let ReturnBody::Items { items, .. } = &returned.body else {
        return BTreeSet::new();
    };
    let named = items.iter().map(|item| {
        let alias = item.alias.clone();
        alias.unwrap_or_else(|| item.expr.column_name())
    });
    named.collect()
}

fn add_expr_vars(expr: &Expr, out: &mut BTreeSet<String>) {
    collect_variables_ref(expr, &mut |v| {
        out.insert(v.to_string());
    });
}

fn set_item_vars(items: &[SetItem], out: &mut BTreeSet<String>) {
    for it in items {
        match it {
            SetItem::Property { value, .. } | SetItem::AllProperties { value, .. } => {
                add_expr_vars(value, out);
            }
            SetItem::Label { .. } => {}
        }
    }
}

/// The names a graph pattern declares: its elements, subpaths and paths.
pub(crate) fn graph_pattern_bound_names(pattern: &GraphPattern) -> BTreeSet<String> {
    pattern.paths.iter().flat_map(path_bound_names).collect()
}

/// The names one path pattern declares, its own among them.
pub(crate) fn path_bound_names(path: &PathPattern) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = path.variable.iter().cloned().collect();
    path_expr_bound_names(&path.expr, &mut names);
    names
}

fn path_expr_bound_names(expr: &PathPatternExpr, names: &mut BTreeSet<String>) {
    for factor in path_terms(expr).iter().flat_map(|term| &term.factors) {
        match &factor.primary {
            PathPrimary::Node(node) => names.extend(node.variable.clone()),
            PathPrimary::Edge(edge) => names.extend(edge.variable.clone()),
            PathPrimary::Parenthesized { variable, expr, .. } => {
                names.extend(variable.clone());
                path_expr_bound_names(expr, names);
            }
            PathPrimary::Simplified(_) => {}
        }
    }
}

/// The names in `pattern` of what is repeated: each stands for a list, and an aggregate of one is of
/// that list and not of the rows.
pub(crate) fn group_names(pattern: &GraphPattern) -> BTreeSet<String> {
    let terms = pattern.paths.iter().flat_map(|path| path_terms(&path.expr));
    let mut names = BTreeSet::new();
    for factor in terms.flat_map(|term| &term.factors) {
        match (&factor.quantifier, &factor.primary) {
            (None | Some(PathQuantifier::Optional), _) => {}
            (Some(_), PathPrimary::Edge(edge)) => names.extend(edge.variable.clone()),
            (Some(_), PathPrimary::Parenthesized { expr, .. }) => {
                path_expr_bound_names(expr, &mut names);
            }
            (Some(_), PathPrimary::Node(_) | PathPrimary::Simplified(_)) => {}
        }
    }
    names
}

fn path_terms(expr: &PathPatternExpr) -> &[PathTerm] {
    match expr {
        PathPatternExpr::Term(term) => std::slice::from_ref(term),
        PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => terms,
    }
}

/// The names a graph pattern's predicates and property values read.
pub(crate) fn graph_pattern_read_names(pattern: &GraphPattern) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for path in &pattern.paths {
        path_pattern_expr_vars(&path.expr, &mut names);
    }
    if let Some(condition) = &pattern.where_clause {
        add_expr_vars(condition, &mut names);
    }
    names
}

fn simple_statement_vars(stmt: &SimpleQueryStatement, out: &mut BTreeSet<String>) {
    match stmt {
        SimpleQueryStatement::Match(m) => {
            out.extend(graph_pattern_read_names(&m.pattern));
        }
        SimpleQueryStatement::Filter(f) => add_expr_vars(&f.condition, out),
        SimpleQueryStatement::Let(l) => {
            for b in &l.bindings {
                add_expr_vars(&b.value, out);
            }
        }
        SimpleQueryStatement::For(f) => {
            add_expr_vars(&f.list, out);
        }
        SimpleQueryStatement::Search(s) => {
            for operand in s.operands() {
                add_expr_vars(operand, out);
            }
            if let Some(filter) = s.provider.filter() {
                add_expr_vars(filter, out);
            }
        }
        SimpleQueryStatement::OrderBy(ob) => {
            for it in &ob.items {
                add_expr_vars(&it.expr, out);
            }
        }
        SimpleQueryStatement::Window(window) => {
            window.for_each_expr(|expr| add_expr_vars(expr, out));
        }
        SimpleQueryStatement::Limit(l) => add_expr_vars(&l.count, out),
        SimpleQueryStatement::Offset(o) => add_expr_vars(&o.count, out),
        SimpleQueryStatement::CallProcedure(c) => {
            for a in &c.args {
                add_expr_vars(a, out);
            }
        }
        SimpleQueryStatement::InlineProcedureCall(ipc) => {
            add_composite_vars(ipc.body.as_ref(), out);
        }
        SimpleQueryStatement::Fixpoint(fixpoint) => {
            add_composite_vars(&fixpoint.first, out);
            add_composite_vars(&fixpoint.step, out);
        }
        SimpleQueryStatement::Current(_) => {}
        SimpleQueryStatement::Aside(aside) => add_composite_vars(&aside.body, out),
        SimpleQueryStatement::Focused { body, .. } => {
            if let Some(b) = body {
                simple_statement_vars(b.as_ref(), out);
            }
        }
        SimpleQueryStatement::Insert(ins) => {
            for pat in &ins.patterns {
                for el in &pat.elements {
                    match el {
                        InsertElement::Node(n) => {
                            for p in &n.properties {
                                add_expr_vars(&p.value, out);
                            }
                        }
                        InsertElement::Edge(e) => {
                            for p in &e.properties {
                                add_expr_vars(&p.value, out);
                            }
                        }
                    }
                }
            }
        }
        SimpleQueryStatement::Set(s) => set_item_vars(&s.items, out),
        #[cfg(feature = "cypher")]
        SimpleQueryStatement::Merge(m) => {
            for path in &m.match_pattern().paths {
                path_pattern_expr_vars(&path.expr, out);
            }
            set_item_vars(&m.on_match, out);
            set_item_vars(&m.on_create, out);
            if let Some(filter) = m.filter() {
                add_expr_vars(filter, out);
            }
        }
        SimpleQueryStatement::Remove(_) => {}
        SimpleQueryStatement::Delete(d) => {
            for e in &d.items {
                add_expr_vars(e, out);
            }
        }
        // GRANT/REVOKE reference no query variables; they never reach planning
        // (the host executes them on its control path, ADR 0074).
        SimpleQueryStatement::Grant(_) | SimpleQueryStatement::Revoke(_) => {}
    }
}

fn path_pattern_expr_vars(expr: &PathPatternExpr, out: &mut BTreeSet<String>) {
    for factor in path_terms(expr).iter().flat_map(|term| &term.factors) {
        path_primary_vars(&factor.primary, out);
    }
}

fn path_primary_vars(primary: &PathPrimary, out: &mut BTreeSet<String>) {
    match primary {
        PathPrimary::Node(node) => {
            for p in &node.properties {
                add_expr_vars(&p.value, out);
            }
            if let Some(w) = &node.where_clause {
                add_expr_vars(w, out);
            }
        }
        PathPrimary::Edge(edge) => {
            for p in &edge.properties {
                add_expr_vars(&p.value, out);
            }
            if let Some(w) = &edge.where_clause {
                add_expr_vars(w, out);
            }
            if let Some(cost) = &edge.cost {
                add_expr_vars(cost, out);
            }
        }
        PathPrimary::Parenthesized {
            expr, where_clause, ..
        } => {
            path_pattern_expr_vars(expr, out);
            if let Some(w) = where_clause {
                add_expr_vars(w, out);
            }
        }
        PathPrimary::Simplified(_) => {}
    }
}

fn result_statement_vars(result: &ResultStatement, out: &mut BTreeSet<String>) {
    match result {
        ResultStatement::Return(ret) => match &ret.body {
            ReturnBody::Star => {}
            #[cfg(feature = "cypher")]
            ReturnBody::NoBindings => {}
            ReturnBody::Items {
                items,
                group_by,
                having,
                order_by,
                limit,
                offset,
            } => {
                return_items_extras_vars(items, group_by, having, order_by, limit, offset, out);
            }
        },
        ResultStatement::Select(sel) => match &sel.body {
            SelectBody::Star {
                group_by,
                having,
                order_by,
                limit,
                offset,
            } => {
                return_items_extras_vars(&[], group_by, having, order_by, limit, offset, out);
            }
            SelectBody::Items {
                items,
                group_by,
                having,
                order_by,
                limit,
                offset,
            } => {
                return_items_extras_vars(items, group_by, having, order_by, limit, offset, out);
            }
        },
        ResultStatement::Finish => {}
    }
}

fn return_items_extras_vars(
    items: &[ReturnItem],
    group_by: &Option<GroupByClause>,
    having: &Option<Expr>,
    order_by: &Option<OrderByClause>,
    limit: &Option<LimitClause>,
    offset: &Option<OffsetClause>,
    out: &mut BTreeSet<String>,
) {
    for item in items {
        add_expr_vars(&item.expr, out);
    }
    if let Some(gb) = group_by {
        for e in &gb.items {
            add_expr_vars(e, out);
        }
    }
    if let Some(h) = having {
        add_expr_vars(h, out);
    }
    if let Some(ob) = order_by {
        for it in &ob.items {
            add_expr_vars(&it.expr, out);
        }
    }
    if let Some(l) = limit {
        add_expr_vars(&l.count, out);
    }
    if let Some(o) = offset {
        add_expr_vars(&o.count, out);
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::ast::{LinearQueryStatement, Statement};
    use leaph_gql::parser;

    use super::linear_query_referenced_variables;

    fn linear_query_from_str(input: &str) -> LinearQueryStatement {
        let program = parser::parse(input).expect("parse");
        let tx = program.transaction_activity.expect("transaction_activity");
        let block = tx.body.expect("block body");
        match &block.first {
            Statement::Query(composite) => composite.left.clone(),
            other => panic!("expected Query statement, got {other:?}"),
        }
    }

    #[test]
    fn inline_procedure_call_body_contributes_referenced_variables() {
        let q = linear_query_from_str(
            "MATCH (x:Person) CALL { MATCH (a:Person)-[e:KNOWS]->(b:Person) RETURN e__hop_aux } RETURN x",
        );
        let vars = linear_query_referenced_variables(&q);
        assert!(
            vars.contains("e__hop_aux"),
            "inner RETURN e__hop_aux should be collected, got {vars:?}"
        );
    }
}
