//! The immediate children of an [`Expr`], in the order in which they are written.
//!
//! Keep this aligned with the child-walk cases in [`crate::validate`].

use super::{Expr, ExprKind};

/// Invoke `visit` on each direct child expression of `expr`.
pub fn for_each_immediate_child_expr(expr: &Expr, mut visit: impl FnMut(&Expr)) {
    match &expr.kind {
        ExprKind::Paren(e)
        | ExprKind::UnaryOp { expr: e, .. }
        | ExprKind::Not(e)
        | ExprKind::IsNull(e)
        | ExprKind::IsNotNull(e) => visit(e),
        ExprKind::BinaryOp { left, right, .. }
        | ExprKind::And(left, right)
        | ExprKind::Or(left, right)
        | ExprKind::Xor(left, right)
        | ExprKind::Compare { left, right, .. }
        | ExprKind::Concat(left, right)
        | ExprKind::NullIf(left, right) => {
            visit(left);
            visit(right);
        }
        ExprKind::PropertyAccess { expr: e, .. }
        | ExprKind::IsLabeled { expr: e, .. }
        | ExprKind::IsTyped { expr: e, .. }
        | ExprKind::IsDirected { expr: e, .. }
        | ExprKind::IsNormalized { expr: e, .. }
        | ExprKind::IsTruth { expr: e, .. }
        | ExprKind::PropertyExists { expr: e, .. }
        | ExprKind::Cast { expr: e, .. }
        | ExprKind::PathLength(e)
        | ExprKind::ElementId(e) => visit(e),
        ExprKind::IsSourceOf { node, edge, .. } | ExprKind::IsDestOf { node, edge, .. } => {
            visit(node);
            visit(edge);
        }
        ExprKind::StringPredicate {
            expr: target,
            pattern,
            escape,
            ..
        } => {
            visit(target);
            visit(pattern);
            if let Some(escape) = escape {
                visit(escape);
            }
        }
        ExprKind::ListLiteral(elems)
        | ExprKind::ListConstructor { items: elems, .. }
        | ExprKind::AllDifferent(elems)
        | ExprKind::Same(elems)
        | ExprKind::Coalesce(elems) => {
            for e in elems {
                visit(e);
            }
        }
        ExprKind::FunctionCall { args, .. } => {
            for a in args {
                visit(a);
            }
        }
        ExprKind::Aggregate {
            expr,
            expr2,
            filter,
            order_by,
            ..
        } => {
            if let Some(e) = expr {
                visit(e);
            }
            if let Some(e) = expr2 {
                visit(e);
            }
            if let Some(e) = filter {
                visit(e);
            }
            if let Some(ob) = order_by {
                for item in &ob.items {
                    visit(&item.expr);
                }
            }
        }
        ExprKind::CaseSimple {
            operand,
            when_clauses,
            else_clause,
        } => {
            visit(operand);
            for w in when_clauses {
                visit(&w.condition);
                visit(&w.result);
            }
            if let Some(e) = else_clause {
                visit(e);
            }
        }
        ExprKind::CaseSearched {
            when_clauses,
            else_clause,
        } => {
            for w in when_clauses {
                visit(&w.condition);
                visit(&w.result);
            }
            if let Some(e) = else_clause {
                visit(e);
            }
        }
        ExprKind::LetIn {
            bindings,
            expr: body,
        } => {
            for b in bindings {
                visit(&b.value);
            }
            visit(body);
        }
        ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields) => {
            for (_, v) in fields {
                visit(v);
            }
        }
        ExprKind::PathConstructor { elements } => {
            for e in elements {
                visit(e);
            }
        }
        ExprKind::DateLiteral(args)
        | ExprKind::DateFunction(args)
        | ExprKind::TimeLiteral(args)
        | ExprKind::TimeFunction(args)
        | ExprKind::DatetimeLiteral(args)
        | ExprKind::TimestampLiteral(args)
        | ExprKind::ZonedTimeFunction(args)
        | ExprKind::ZonedDatetimeFunction(args)
        | ExprKind::LocalTimeFunction(args)
        | ExprKind::LocalDatetimeFunction(args)
        | ExprKind::DurationLiteral(args)
        | ExprKind::DurationFunction(args) => {
            for a in args {
                visit(a);
            }
        }
        ExprKind::DurationBetween { left, right, .. }
        | ExprKind::Mod(left, right)
        | ExprKind::Log(left, right)
        | ExprKind::Power(left, right)
        | ExprKind::Left(left, right)
        | ExprKind::Right(left, right)
        | ExprKind::TrimList {
            list: left,
            count: right,
        } => {
            visit(left);
            visit(right);
        }
        ExprKind::Normalize { expr: e, .. }
        | ExprKind::Upper(e)
        | ExprKind::Lower(e)
        | ExprKind::CharLength { expr: e, .. }
        | ExprKind::ByteLength { expr: e, .. }
        | ExprKind::Cardinality { expr: e, .. }
        | ExprKind::Abs(e)
        | ExprKind::Floor(e)
        | ExprKind::Ceil(e)
        | ExprKind::Sqrt(e)
        | ExprKind::Exp(e)
        | ExprKind::Ln(e)
        | ExprKind::Log10(e)
        | ExprKind::Sin(e)
        | ExprKind::Cos(e)
        | ExprKind::Tan(e)
        | ExprKind::Asin(e)
        | ExprKind::Acos(e)
        | ExprKind::Atan(e)
        | ExprKind::Degrees(e)
        | ExprKind::Radians(e)
        | ExprKind::Cot(e)
        | ExprKind::Sinh(e)
        | ExprKind::Cosh(e)
        | ExprKind::Tanh(e)
        | ExprKind::Elements(e) => visit(e),
        ExprKind::Trim {
            trim_char, expr: e, ..
        } => {
            if let Some(tc) = trim_char {
                visit(tc);
            }
            visit(e);
        }
        ExprKind::FoldString { expr: e, chars, .. } => {
            visit(e);
            if let Some(c) = chars {
                visit(c);
            }
        }
        #[cfg(feature = "sql-compat")]
        ExprKind::Sign(e) => visit(e),
        #[cfg(feature = "sql-compat")]
        ExprKind::Atan2(left, right) => {
            visit(left);
            visit(right);
        }
        #[cfg(feature = "sql-compat")]
        ExprKind::Truncate { expr: e, places } | ExprKind::Round { expr: e, places } => {
            visit(e);
            if let Some(p) = places {
                visit(p);
            }
        }
        ExprKind::InList { expr: e, list, .. } => {
            visit(e);
            for item in list {
                visit(item);
            }
        }
        #[cfg(feature = "cypher")]
        ExprKind::Nodes(e)
        | ExprKind::Edges(e)
        | ExprKind::Labels(e)
        | ExprKind::Label(e)
        | ExprKind::Source(e)
        | ExprKind::Destination(e) => visit(e),
        #[cfg(feature = "cypher")]
        ExprKind::ListIndex { list, index } => {
            visit(list);
            visit(index);
        }
        #[cfg(feature = "cypher")]
        ExprKind::ListComprehension {
            list,
            filter,
            project,
            ..
        } => {
            visit(list);
            if let Some(e) = filter {
                visit(e);
            }
            if let Some(e) = project {
                visit(e);
            }
        }
        #[cfg(feature = "cypher")]
        ExprKind::ListPredicate {
            list, predicate, ..
        } => {
            visit(list);
            visit(predicate);
        }
        #[cfg(feature = "cypher")]
        ExprKind::Reduce {
            init, list, step, ..
        } => {
            visit(init);
            visit(list);
            visit(step);
        }
        ExprKind::Iterate {
            init,
            condition,
            step,
            ..
        } => {
            visit(init);
            visit(condition);
            visit(step);
        }
        #[cfg(feature = "cypher")]
        ExprKind::ListSlice { list, from, to } => {
            visit(list);
            if let Some(e) = from {
                visit(e);
            }
            if let Some(e) = to {
                visit(e);
            }
        }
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
        | ExprKind::ValueSubquery(_) => {}
        #[allow(
            unreachable_patterns,
            reason = "covers the `ExprKind` variants that only some feature sets compile"
        )]
        _ => {}
    }
}
