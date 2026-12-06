use leaph_gql::ast::ExprKind;

use crate::expr_children::for_each_immediate_child_expr;

/// Collect all variable references in an expression (cloning variant).
#[must_use]
pub fn collect_variables(expr: &leaph_gql::ast::Expr) -> Vec<String> {
    let mut vars = Vec::new();
    collect_variables_ref(expr, &mut |v| vars.push(v.to_string()));
    vars.sort();
    vars.dedup();
    vars
}

/// Walk expression tree and call `f` with each variable reference (zero-copy). The element
/// variable of a list comprehension or list predicate is its body's own, not a reference.
pub fn collect_variables_ref(expr: &leaph_gql::ast::Expr, f: &mut impl FnMut(&str)) {
    collect_free_variables(expr, f);
}

fn collect_free_variables(expr: &leaph_gql::ast::Expr, f: &mut dyn FnMut(&str)) {
    if let ExprKind::Variable(v) = &expr.kind {
        f(v);
    }
    #[cfg(feature = "cypher")]
    if let Some(variable) = crate::expr_children::element_variable(expr) {
        let list = crate::expr_children::element_list(expr);
        for_each_immediate_child_expr(expr, |child| {
            if list.is_some_and(|list| std::ptr::eq(list, child)) {
                collect_free_variables(child, f);
            } else {
                collect_free_variables(child, &mut |v| {
                    if v != variable {
                        f(v);
                    }
                });
            }
        });
        return;
    }
    for_each_immediate_child_expr(expr, |child| collect_free_variables(child, f));
}

/// Check if all variables in an expression equal a specific variable.
pub(crate) fn all_variables_eq(expr: &leaph_gql::ast::Expr, target: &str) -> bool {
    let mut result = true;
    collect_variables_ref(expr, &mut |v| {
        if v != target {
            result = false;
        }
    });
    result
}
