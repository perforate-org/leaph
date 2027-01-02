//! Substitute RETURN / SELECT column aliases inside `HAVING` for physical planning.
//!
//! Post-aggregate [`crate::plan::PlanOp::Filter`] runs before [`crate::plan::PlanOp::Project`],
//! so result aliases are not row bindings yet; expanding aliases preserves executor semantics.

use std::collections::BTreeMap;

use leaph_gql::ast::{Expr, ExprKind, LetBinding, OrderByClause, SortItem, WhenClause};

/// Maps each immediate child [`Expr`] and rebuilds `expr`. Leaf nodes (no child expressions)
/// are returned unchanged.
#[must_use]
pub fn map_immediate_children_expr(expr: &Expr, mut map_child: impl FnMut(&Expr) -> Expr) -> Expr {
    let span = expr.span;
    let kind = match &expr.kind {
        ExprKind::Paren(e) => ExprKind::Paren(Box::new(map_child(e))),
        ExprKind::UnaryOp { op, expr: e } => ExprKind::UnaryOp {
            op: *op,
            expr: Box::new(map_child(e)),
        },
        ExprKind::Not(e) => ExprKind::Not(Box::new(map_child(e))),
        ExprKind::IsNull(e) => ExprKind::IsNull(Box::new(map_child(e))),
        ExprKind::IsNotNull(e) => ExprKind::IsNotNull(Box::new(map_child(e))),
        ExprKind::BinaryOp { left, op, right } => ExprKind::BinaryOp {
            left: Box::new(map_child(left)),
            op: *op,
            right: Box::new(map_child(right)),
        },
        ExprKind::And(left, right) => {
            ExprKind::And(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Or(left, right) => {
            ExprKind::Or(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Xor(left, right) => {
            ExprKind::Xor(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Compare { left, op, right } => ExprKind::Compare {
            left: Box::new(map_child(left)),
            op: *op,
            right: Box::new(map_child(right)),
        },
        ExprKind::Concat(left, right) => {
            ExprKind::Concat(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::NullIf(left, right) => {
            ExprKind::NullIf(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::PropertyAccess { expr: e, property } => ExprKind::PropertyAccess {
            expr: Box::new(map_child(e)),
            property: property.clone(),
        },
        ExprKind::IsLabeled {
            expr: e,
            label,
            negated,
        } => ExprKind::IsLabeled {
            expr: Box::new(map_child(e)),
            label: label.clone(),
            negated: *negated,
        },
        ExprKind::IsTyped {
            expr: e,
            target,
            negated,
        } => ExprKind::IsTyped {
            expr: Box::new(map_child(e)),
            target: target.clone(),
            negated: *negated,
        },
        ExprKind::IsDirected { expr: e, negated } => ExprKind::IsDirected {
            expr: Box::new(map_child(e)),
            negated: *negated,
        },
        ExprKind::IsNormalized {
            expr: e,
            form,
            negated,
        } => ExprKind::IsNormalized {
            expr: Box::new(map_child(e)),
            form: *form,
            negated: *negated,
        },
        ExprKind::IsTruth {
            expr: e,
            value,
            negated,
        } => ExprKind::IsTruth {
            expr: Box::new(map_child(e)),
            value: *value,
            negated: *negated,
        },
        ExprKind::IsSourceOf {
            node,
            edge,
            negated,
        } => ExprKind::IsSourceOf {
            node: Box::new(map_child(node)),
            edge: Box::new(map_child(edge)),
            negated: *negated,
        },
        ExprKind::IsDestOf {
            node,
            edge,
            negated,
        } => ExprKind::IsDestOf {
            node: Box::new(map_child(node)),
            edge: Box::new(map_child(edge)),
            negated: *negated,
        },
        ExprKind::StringPredicate {
            expr: target,
            kind,
            pattern,
            negated,
            escape,
        } => ExprKind::StringPredicate {
            expr: Box::new(map_child(target)),
            kind: *kind,
            pattern: Box::new(map_child(pattern)),
            negated: *negated,
            escape: escape.as_ref().map(|e| Box::new(map_child(e))),
        },
        ExprKind::ListLiteral(elems) => {
            ExprKind::ListLiteral(elems.iter().map(&mut map_child).collect())
        }
        ExprKind::ListConstructor { keyword, items } => ExprKind::ListConstructor {
            keyword: keyword.clone(),
            items: items.iter().map(&mut map_child).collect(),
        },
        ExprKind::AllDifferent(elems) => {
            ExprKind::AllDifferent(elems.iter().map(&mut map_child).collect())
        }
        ExprKind::Same(elems) => ExprKind::Same(elems.iter().map(&mut map_child).collect()),
        ExprKind::Coalesce(elems) => ExprKind::Coalesce(elems.iter().map(&mut map_child).collect()),
        ExprKind::FunctionCall {
            name,
            args,
            distinct,
        } => ExprKind::FunctionCall {
            name: name.clone(),
            args: args.iter().map(&mut map_child).collect(),
            distinct: *distinct,
        },
        ExprKind::Aggregate {
            func,
            expr,
            expr2,
            distinct,
            order_by,
            filter,
        } => ExprKind::Aggregate {
            func: *func,
            expr: expr.as_ref().map(|e| Box::new(map_child(e.as_ref()))),
            expr2: expr2.as_ref().map(|e| Box::new(map_child(e.as_ref()))),
            distinct: *distinct,
            order_by: order_by.as_ref().map(|ob| OrderByClause {
                span: ob.span,
                items: ob
                    .items
                    .iter()
                    .map(|it| SortItem {
                        span: it.span,
                        expr: map_child(&it.expr),
                        direction: it.direction,
                        null_order: it.null_order,
                    })
                    .collect(),
            }),
            filter: filter.as_ref().map(|e| Box::new(map_child(e.as_ref()))),
        },
        ExprKind::CaseSimple {
            operand,
            when_clauses,
            else_clause,
        } => ExprKind::CaseSimple {
            operand: Box::new(map_child(operand)),
            when_clauses: when_clauses
                .iter()
                .map(|w| WhenClause {
                    span: w.span,
                    condition: map_child(&w.condition),
                    result: map_child(&w.result),
                })
                .collect(),
            else_clause: else_clause
                .as_ref()
                .map(|e| Box::new(map_child(e.as_ref()))),
        },
        ExprKind::CaseSearched {
            when_clauses,
            else_clause,
        } => ExprKind::CaseSearched {
            when_clauses: when_clauses
                .iter()
                .map(|w| WhenClause {
                    span: w.span,
                    condition: map_child(&w.condition),
                    result: map_child(&w.result),
                })
                .collect(),
            else_clause: else_clause
                .as_ref()
                .map(|e| Box::new(map_child(e.as_ref()))),
        },
        ExprKind::LetIn {
            bindings,
            expr: body,
        } => ExprKind::LetIn {
            bindings: bindings
                .iter()
                .map(|b| LetBinding {
                    span: b.span,
                    variable: b.variable.clone(),
                    value: map_child(&b.value),
                })
                .collect(),
            expr: Box::new(map_child(body)),
        },
        ExprKind::RecordLiteral(fields) => ExprKind::RecordLiteral(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), map_child(v)))
                .collect(),
        ),
        ExprKind::RecordConstructor(fields) => ExprKind::RecordConstructor(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), map_child(v)))
                .collect(),
        ),
        ExprKind::PathConstructor { elements } => ExprKind::PathConstructor {
            elements: elements.iter().map(&mut map_child).collect(),
        },
        ExprKind::PathLength(e) => ExprKind::PathLength(Box::new(map_child(e))),
        ExprKind::ElementId(e) => ExprKind::ElementId(Box::new(map_child(e))),
        ExprKind::Cast { expr: e, target } => ExprKind::Cast {
            expr: Box::new(map_child(e)),
            target: target.clone(),
        },
        ExprKind::DateLiteral(args) => {
            ExprKind::DateLiteral(args.iter().map(&mut map_child).collect())
        }
        ExprKind::DateFunction(args) => {
            ExprKind::DateFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::TimeLiteral(args) => {
            ExprKind::TimeLiteral(args.iter().map(&mut map_child).collect())
        }
        ExprKind::DatetimeLiteral(args) => {
            ExprKind::DatetimeLiteral(args.iter().map(&mut map_child).collect())
        }
        ExprKind::TimestampLiteral(args) => {
            ExprKind::TimestampLiteral(args.iter().map(&mut map_child).collect())
        }
        ExprKind::ZonedTimeFunction(args) => {
            ExprKind::ZonedTimeFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::ZonedDatetimeFunction(args) => {
            ExprKind::ZonedDatetimeFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::LocalTimeFunction(args) => {
            ExprKind::LocalTimeFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::LocalDatetimeFunction(args) => {
            ExprKind::LocalDatetimeFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::DurationLiteral(args) => {
            ExprKind::DurationLiteral(args.iter().map(&mut map_child).collect())
        }
        ExprKind::DurationFunction(args) => {
            ExprKind::DurationFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::PropertyExists { expr: e, property } => ExprKind::PropertyExists {
            expr: Box::new(map_child(e)),
            property: property.clone(),
        },
        ExprKind::Upper(e) => ExprKind::Upper(Box::new(map_child(e))),
        ExprKind::Lower(e) => ExprKind::Lower(Box::new(map_child(e))),
        ExprKind::Abs(e) => ExprKind::Abs(Box::new(map_child(e))),
        ExprKind::Floor(e) => ExprKind::Floor(Box::new(map_child(e))),
        ExprKind::Ceil(e) => ExprKind::Ceil(Box::new(map_child(e))),
        ExprKind::Sqrt(e) => ExprKind::Sqrt(Box::new(map_child(e))),
        ExprKind::Exp(e) => ExprKind::Exp(Box::new(map_child(e))),
        ExprKind::Ln(e) => ExprKind::Ln(Box::new(map_child(e))),
        ExprKind::Log10(e) => ExprKind::Log10(Box::new(map_child(e))),
        ExprKind::Sin(e) => ExprKind::Sin(Box::new(map_child(e))),
        ExprKind::Cos(e) => ExprKind::Cos(Box::new(map_child(e))),
        ExprKind::Tan(e) => ExprKind::Tan(Box::new(map_child(e))),
        ExprKind::Asin(e) => ExprKind::Asin(Box::new(map_child(e))),
        ExprKind::Acos(e) => ExprKind::Acos(Box::new(map_child(e))),
        ExprKind::Atan(e) => ExprKind::Atan(Box::new(map_child(e))),
        ExprKind::Degrees(e) => ExprKind::Degrees(Box::new(map_child(e))),
        ExprKind::Radians(e) => ExprKind::Radians(Box::new(map_child(e))),
        ExprKind::Cot(e) => ExprKind::Cot(Box::new(map_child(e))),
        ExprKind::Sinh(e) => ExprKind::Sinh(Box::new(map_child(e))),
        ExprKind::Cosh(e) => ExprKind::Cosh(Box::new(map_child(e))),
        ExprKind::Tanh(e) => ExprKind::Tanh(Box::new(map_child(e))),
        ExprKind::Elements(e) => ExprKind::Elements(Box::new(map_child(e))),
        ExprKind::Mod(left, right) => {
            ExprKind::Mod(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Log(left, right) => {
            ExprKind::Log(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Power(left, right) => {
            ExprKind::Power(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Left(left, right) => {
            ExprKind::Left(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::Right(left, right) => {
            ExprKind::Right(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        ExprKind::CharLength { keyword, expr: e } => ExprKind::CharLength {
            keyword: keyword.clone(),
            expr: Box::new(map_child(e)),
        },
        ExprKind::ByteLength { keyword, expr: e } => ExprKind::ByteLength {
            keyword: keyword.clone(),
            expr: Box::new(map_child(e)),
        },
        ExprKind::Cardinality { keyword, expr: e } => ExprKind::Cardinality {
            keyword: keyword.clone(),
            expr: Box::new(map_child(e)),
        },
        ExprKind::TimeFunction(args) => {
            ExprKind::TimeFunction(args.iter().map(&mut map_child).collect())
        }
        ExprKind::InList {
            expr: e,
            list,
            negated,
        } => ExprKind::InList {
            expr: Box::new(map_child(e)),
            list: list.iter().map(&mut map_child).collect(),
            negated: *negated,
        },
        ExprKind::DurationBetween {
            left,
            right,
            qualifier,
        } => ExprKind::DurationBetween {
            left: Box::new(map_child(left)),
            right: Box::new(map_child(right)),
            qualifier: *qualifier,
        },
        ExprKind::Normalize { expr: e, form } => ExprKind::Normalize {
            expr: Box::new(map_child(e)),
            form: *form,
        },
        ExprKind::Trim {
            spec,
            trim_char,
            expr: e,
        } => ExprKind::Trim {
            spec: *spec,
            trim_char: trim_char.as_ref().map(|c| Box::new(map_child(c))),
            expr: Box::new(map_child(e)),
        },
        ExprKind::TrimList { list, count } => ExprKind::TrimList {
            list: Box::new(map_child(list)),
            count: Box::new(map_child(count)),
        },
        ExprKind::FoldString {
            kind,
            expr: e,
            chars,
        } => ExprKind::FoldString {
            kind: *kind,
            expr: Box::new(map_child(e)),
            chars: chars.as_ref().map(|c| Box::new(map_child(c))),
        },
        #[cfg(feature = "sql-compat")]
        ExprKind::Sign(e) => ExprKind::Sign(Box::new(map_child(e))),
        #[cfg(feature = "sql-compat")]
        ExprKind::Atan2(left, right) => {
            ExprKind::Atan2(Box::new(map_child(left)), Box::new(map_child(right)))
        }
        #[cfg(feature = "sql-compat")]
        ExprKind::Truncate { expr: e, places } => ExprKind::Truncate {
            expr: Box::new(map_child(e)),
            places: places.as_ref().map(|p| Box::new(map_child(p))),
        },
        #[cfg(feature = "sql-compat")]
        ExprKind::Round { expr: e, places } => ExprKind::Round {
            expr: Box::new(map_child(e)),
            places: places.as_ref().map(|p| Box::new(map_child(p))),
        },
        #[cfg(feature = "cypher")]
        ExprKind::Nodes(e) => ExprKind::Nodes(Box::new(map_child(e))),
        #[cfg(feature = "cypher")]
        ExprKind::Edges(e) => ExprKind::Edges(Box::new(map_child(e))),
        #[cfg(feature = "cypher")]
        ExprKind::Labels(e) => ExprKind::Labels(Box::new(map_child(e))),
        #[cfg(feature = "cypher")]
        ExprKind::Label(e) => ExprKind::Label(Box::new(map_child(e))),
        #[cfg(feature = "cypher")]
        ExprKind::Source(e) => ExprKind::Source(Box::new(map_child(e))),
        #[cfg(feature = "cypher")]
        ExprKind::Destination(e) => ExprKind::Destination(Box::new(map_child(e))),
        #[cfg(feature = "cypher")]
        ExprKind::ListIndex { list, index } => ExprKind::ListIndex {
            list: Box::new(map_child(list)),
            index: Box::new(map_child(index)),
        },
        #[cfg(feature = "cypher")]
        ExprKind::ListComprehension {
            variable,
            list,
            filter,
            project,
        } => ExprKind::ListComprehension {
            variable: variable.clone(),
            list: Box::new(map_child(list)),
            filter: filter.as_ref().map(|e| Box::new(map_child(e))),
            project: project.as_ref().map(|e| Box::new(map_child(e))),
        },
        #[cfg(feature = "cypher")]
        ExprKind::ListPredicate {
            quantifier,
            variable,
            list,
            predicate,
        } => ExprKind::ListPredicate {
            quantifier: *quantifier,
            variable: variable.clone(),
            list: Box::new(map_child(list)),
            predicate: Box::new(map_child(predicate)),
        },
        #[cfg(feature = "cypher")]
        ExprKind::Reduce {
            accumulator,
            init,
            variable,
            list,
            step,
        } => ExprKind::Reduce {
            accumulator: accumulator.clone(),
            init: Box::new(map_child(init)),
            variable: variable.clone(),
            list: Box::new(map_child(list)),
            step: Box::new(map_child(step)),
        },
        ExprKind::Iterate {
            variable,
            init,
            condition,
            step,
        } => ExprKind::Iterate {
            variable: variable.clone(),
            init: Box::new(map_child(init)),
            condition: Box::new(map_child(condition)),
            step: Box::new(map_child(step)),
        },
        #[cfg(feature = "cypher")]
        ExprKind::ListSlice { list, from, to } => ExprKind::ListSlice {
            list: Box::new(map_child(list)),
            from: from.as_ref().map(|e| Box::new(map_child(e.as_ref()))),
            to: to.as_ref().map(|e| Box::new(map_child(e.as_ref()))),
        },
        ExprKind::Literal(_)
        | ExprKind::Variable(_)
        | ExprKind::Parameter(_)
        | ExprKind::SessionUser
        | ExprKind::CurrentDate
        | ExprKind::CurrentTime
        | ExprKind::CurrentTimestamp
        | ExprKind::CurrentLocalTime
        | ExprKind::CurrentLocalTimestamp
        | ExprKind::ExistsSubquery(_)
        | ExprKind::ExistsPattern(_)
        | ExprKind::ValueSubquery(_) => expr.kind.clone(),
        #[allow(
            unreachable_patterns,
            reason = "covers the `ExprKind` variants that only some feature sets compile"
        )]
        _ => expr.kind.clone(),
    };
    Expr { span, kind }
}

/// `expr`, which binds no variable of its own, with what `value` has for a variable in its place.
#[must_use]
pub fn with_variables(expr: &Expr, value: &impl Fn(&str) -> Option<Expr>) -> Expr {
    if let ExprKind::Variable(name) = &expr.kind {
        return value(name).unwrap_or_else(|| expr.clone());
    }
    map_immediate_children_expr(expr, |child| with_variables(child, value))
}

/// Replace [`ExprKind::Variable`] references that name a `RETURN` / `SELECT` column alias with
/// that column's expression (after recursively rewriting children).
///
/// A chain of aliases is followed to its end, but an alias is expanded at most once on any one
/// chain: in `RETURN n AS n ORDER BY n` the column's expression is the variable `n`, which is
/// left as it is rather than expanded again.
pub(crate) fn substitute_return_aliases_in_expr(
    expr: &Expr,
    aliases: &BTreeMap<String, Expr>,
) -> Expr {
    substitute_unexpanded(expr, aliases, &mut Vec::new())
}

/// [`substitute_return_aliases_in_expr`], with `expanding` the aliases the chain that reached
/// `expr` has expanded.
fn substitute_unexpanded<'a>(
    expr: &Expr,
    aliases: &'a BTreeMap<String, Expr>,
    expanding: &mut Vec<&'a str>,
) -> Expr {
    if let ExprKind::Variable(name) = &expr.kind {
        return match aliases.get_key_value(name) {
            Some((alias, subst)) if !expanding.contains(&alias.as_str()) => {
                expanding.push(alias);
                let expanded = substitute_unexpanded(subst, aliases, expanding);
                expanding.pop();
                expanded
            }
            _ => expr.clone(),
        };
    }
    // The element variable of a list comprehension or predicate hides an alias of the same name
    // in its body.
    if let Some(scope) = crate::expr_children::element_scope(expr)
        && scope
            .variables
            .iter()
            .any(|variable| aliases.contains_key(*variable))
    {
        let mut inner = aliases.clone();
        inner.retain(|alias, _| !scope.variables.contains(&alias.as_str()));
        return map_immediate_children_expr(expr, |child| {
            if scope.is_outer(child) {
                substitute_unexpanded(child, aliases, expanding)
            } else {
                substitute_return_aliases_in_expr(child, &inner)
            }
        });
    }
    map_immediate_children_expr(expr, |c| substitute_unexpanded(c, aliases, expanding))
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::Value;
    use leaph_gql::ast::{Expr, ExprKind};

    /// `text` read, whose immediate children are all `x`.
    fn read(text: &str) -> Expr {
        leaph_gql::parser::parse_expr(text).unwrap_or_else(|why| panic!("{text}: {why}"))
    }

    #[test]
    fn every_child_is_put_in() {
        let mut texts = vec![
            "UPPER(x)",
            "LOWER(x)",
            "ABS(x)",
            "FLOOR(x)",
            "CEIL(x)",
            "SQRT(x)",
            "EXP(x)",
            "LN(x)",
            "LOG10(x)",
            "SIN(x)",
            "COS(x)",
            "TAN(x)",
            "ASIN(x)",
            "ACOS(x)",
            "ATAN(x)",
            "DEGREES(x)",
            "RADIANS(x)",
            "COT(x)",
            "SINH(x)",
            "COSH(x)",
            "TANH(x)",
            "ELEMENTS(x)",
            "MOD(x, x)",
            "LOG(x, x)",
            "POWER(x, x)",
            "LEFT(x, x)",
            "RIGHT(x, x)",
            "CHAR_LENGTH(x)",
            "BYTE_LENGTH(x)",
            "CARDINALITY(x)",
            "TIME(x)",
            "DURATION_BETWEEN(x, x)",
            "NORMALIZE(x)",
            "TRIM(LEADING x FROM x)",
            "TRIM(x, x)",
            "BTRIM(x, x)",
            "x + x",
            "x || x",
            "NOT x",
            "x IS NULL",
            "x < x",
            "COALESCE(x, x)",
            "NULLIF(x, x)",
            "CAST(x AS STRING)",
            "[x, x]",
            "f(x, x)",
            "x.y",
            "LOCAL_TIME(x)",
            "CASE x WHEN x THEN x ELSE x END",
            "CASE WHEN x THEN x ELSE x END",
            "SUM(x)",
        ];
        if cfg!(feature = "sql-compat") {
            texts.extend(["SIGN(x)", "ATAN2(x, x)", "ROUND(x, x)", "TRUNCATE(x, x)"]);
        }
        if cfg!(feature = "cypher") {
            texts.extend([
                "x IN [x, x]",
                "LABELS(x)",
                "NODES(x)",
                "EDGES(x)",
                "SOURCE(x)",
                "DESTINATION(x)",
            ]);
        }
        for text in texts {
            let children = text.matches('x').count();
            let y = Expr::var("y");
            let mut taken = 0;
            let made = map_immediate_children_expr(&read(text), |child| {
                assert_eq!(child.kind, Expr::var("x").kind, "{text}");
                taken += 1;
                y.clone()
            });
            assert_eq!(taken, children, "{text}");
            let mut seen = 0;
            crate::for_each_immediate_child_expr(&made, |child| {
                assert_eq!(child.kind, y.kind, "{text}");
                seen += 1;
            });
            assert_eq!(seen, children, "{text}");
        }
    }

    #[test]
    fn column_named_as_its_variable_is_put_in_once() {
        let mut aliases = BTreeMap::new();
        aliases.insert("n".to_string(), Expr::new(ExprKind::Variable("n".into())));
        let key = Expr::new(ExprKind::Variable("n".into()));
        assert_eq!(substitute_return_aliases_in_expr(&key, &aliases), key);
    }

    #[test]
    fn rewrites_having_alias_variable_to_column_expression() {
        let mut aliases = BTreeMap::new();
        aliases.insert(
            "cnt".to_string(),
            Expr::new(ExprKind::Literal(Value::Int64(42))),
        );
        let having = Expr::new(ExprKind::Variable("cnt".into()));
        let out = substitute_return_aliases_in_expr(&having, &aliases);
        assert!(matches!(out.kind, ExprKind::Literal(Value::Int64(42))));
    }
}
