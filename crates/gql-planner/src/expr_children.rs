//! The immediate children of an expression, and which of them read what it binds.
//!
//! When adding an `ExprKind` with children, update the table test below in the same PR.

pub use leaph_gql::ast::for_each_immediate_child_expr;
use leaph_gql::ast::{Expr, ExprKind};

/// The variables a list comprehension, list predicate, `reduce` or `iterate` binds in its body, and
/// the children read in the enclosing scope (the list, and the initial value). Every other
/// child is the body, where the variables are bound. `None` for any other expression.
#[must_use]
pub fn element_scope(expr: &Expr) -> Option<ElementScope<'_>> {
    match &expr.kind {
        ExprKind::Iterate { variable, init, .. } => Some(ElementScope {
            variables: vec![variable],
            outer: vec![init],
        }),
        #[cfg(feature = "cypher")]
        ExprKind::ListComprehension { variable, list, .. }
        | ExprKind::ListPredicate { variable, list, .. } => Some(ElementScope {
            variables: vec![variable],
            outer: vec![list],
        }),
        #[cfg(feature = "cypher")]
        ExprKind::Reduce {
            accumulator,
            init,
            variable,
            list,
            ..
        } => Some(ElementScope {
            variables: vec![accumulator, variable],
            outer: vec![init, list],
        }),
        _ => None,
    }
}

/// See [`element_scope`].
pub struct ElementScope<'a> {
    /// The variables the body binds.
    pub variables: Vec<&'a str>,
    /// The children read in the enclosing scope.
    pub outer: Vec<&'a Expr>,
}

impl ElementScope<'_> {
    /// Whether `child` is read in the enclosing scope rather than in the body.
    #[must_use]
    pub fn is_outer(&self, child: &Expr) -> bool {
        self.outer.iter().any(|outer| std::ptr::eq(*outer, child))
    }
}

#[cfg(test)]
mod tests {
    use crate::pushdown::collect_variables;
    use leaph_gql::ast::{Expr, ExprKind, ObjectName, ValueType, WhenClause};
    use leaph_gql::token::Span;
    use leaph_gql::value::Value;

    fn fake_weight(var: &str) -> Expr {
        Expr::new(ExprKind::FunctionCall {
            name: ObjectName::simple("FAKE_WEIGHT"),
            args: vec![Expr::var(var)],
            distinct: false,
        })
    }

    #[test]
    fn collect_variables_finds_nested_edge_var_in_builtin_wrappers() {
        let e = "e";
        let samples = [
            Expr::new(ExprKind::Abs(Box::new(fake_weight(e)))),
            Expr::new(ExprKind::Floor(Box::new(fake_weight(e)))),
            Expr::new(ExprKind::Ceil(Box::new(fake_weight(e)))),
            Expr::new(ExprKind::Sqrt(Box::new(fake_weight(e)))),
            Expr::new(ExprKind::Cast {
                expr: Box::new(fake_weight(e)),
                target: ValueType::Float32 {
                    keyword: leaph_gql::ast::Keyword::new("FLOAT32"),
                },
            }),
            Expr::new(ExprKind::Coalesce(vec![
                fake_weight(e),
                Expr::new(ExprKind::Literal(Value::Float32(1.0))),
            ])),
            Expr::new(ExprKind::NullIf(
                Box::new(fake_weight(e)),
                Box::new(Expr::new(ExprKind::Literal(Value::Float32(0.0)))),
            )),
            Expr::new(ExprKind::CaseSimple {
                operand: Box::new(Expr::var(e)),
                when_clauses: vec![WhenClause {
                    span: Span::DUMMY,
                    condition: Expr::new(ExprKind::Literal(Value::Null)),
                    result: fake_weight(e),
                }],
                else_clause: None,
            }),
            Expr::new(ExprKind::CaseSearched {
                when_clauses: vec![WhenClause {
                    span: Span::DUMMY,
                    condition: Expr::new(ExprKind::Literal(Value::Bool(true))),
                    result: fake_weight(e),
                }],
                else_clause: None,
            }),
            Expr::new(ExprKind::IsLabeled {
                expr: Box::new(fake_weight(e)),
                label: leaph_gql::types::LabelExpr::Name("L".into()),
                negated: false,
            }),
            Expr::new(ExprKind::LetIn {
                bindings: vec![leaph_gql::ast::LetBinding {
                    span: Span::DUMMY,
                    variable: "x".into(),
                    value: fake_weight(e),
                }],
                expr: Box::new(Expr::var(e)),
            }),
            Expr::new(ExprKind::Mod(
                Box::new(fake_weight(e)),
                Box::new(Expr::new(ExprKind::Literal(Value::Int32(2)))),
            )),
            Expr::new(ExprKind::Power(
                Box::new(fake_weight(e)),
                Box::new(Expr::new(ExprKind::Literal(Value::Int32(2)))),
            )),
            Expr::new(ExprKind::FunctionCall {
                name: ObjectName::simple("FAKE_FN"),
                args: vec![fake_weight(e)],
                distinct: false,
            }),
            Expr::new(ExprKind::Aggregate {
                func: leaph_gql::ast::AggregateFunc::Count,
                expr: Some(Box::new(fake_weight(e))),
                expr2: None,
                filter: Some(Box::new(fake_weight(e))),
                order_by: None,
                distinct: false,
            }),
            Expr::new(ExprKind::ListLiteral(vec![fake_weight(e)])),
        ];
        for expr in &samples {
            let vars = collect_variables(expr);
            assert_eq!(vars, vec![e], "expr {:?}", expr.kind);
        }
    }
}
