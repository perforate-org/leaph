//! Expression type inference.

use crate::ast::*;
use crate::json::{JsonFunction, JsonResult};
use crate::postgres::{CatalogFunction, PostgresFunction, PostgresResult, TimeField};
use crate::token::Span;

use super::env::{TypeEnv, WarningKind};
use super::types::*;

/// Infer the type of an expression.
pub(crate) fn infer_expr(env: &TypeEnv<'_>, expr: &Expr) -> Type {
    match &expr.kind {
        ExprKind::Literal(v) => infer_literal(v),
        ExprKind::Variable(name) => env.get(name),
        ExprKind::Parameter(name) => env.parameter(name),
        ExprKind::Paren(inner) => infer_expr(env, inner),

        ExprKind::PropertyAccess {
            expr: target,
            property,
        } => infer_property_access(env, target, property),

        ExprKind::BinaryOp { op, left, right } => infer_binary_op(env, *op, left, right),
        ExprKind::UnaryOp { op: _, expr: inner } => {
            // Unary +/- preserve the inner type; validation is done in check_unary_op.
            infer_expr(env, inner)
        }

        // Logical operators → Bool
        ExprKind::And(_, _) | ExprKind::Or(_, _) | ExprKind::Not(_) | ExprKind::Xor(_, _) => {
            Type::Scalar(ValueType::Bool {
                keyword: Keyword::new("BOOL"),
            })
        }

        // Comparison/predicate operators → Bool
        ExprKind::Compare { .. }
        | ExprKind::IsNull(_)
        | ExprKind::IsNotNull(_)
        | ExprKind::StringPredicate { .. }
        | ExprKind::IsNormalized { .. }
        | ExprKind::IsTruth { .. }
        | ExprKind::IsLabeled { .. }
        | ExprKind::IsSourceOf { .. }
        | ExprKind::IsDestOf { .. }
        | ExprKind::IsTyped { .. }
        | ExprKind::IsDirected { .. }
        | ExprKind::AllDifferent(_)
        | ExprKind::Same(_)
        | ExprKind::PropertyExists { .. }
        | ExprKind::ExistsSubquery(_)
        | ExprKind::ExistsPattern(_) => Type::Scalar(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),

        ExprKind::InList { .. } => Type::Scalar(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),

        // CASE
        ExprKind::CaseSimple {
            when_clauses,
            else_clause,
            ..
        }
        | ExprKind::CaseSearched {
            when_clauses,
            else_clause,
        } => {
            let mut types: Vec<Type> = when_clauses
                .iter()
                .map(|wc| infer_expr(env, &wc.result))
                .collect();
            if let Some(e) = else_clause {
                types.push(infer_expr(env, e));
            } else {
                // Null where no condition holds.
                for ty in &mut types {
                    *ty = unwrap_nonnull(ty).clone();
                }
            }
            make_union(types)
        }

        // COALESCE
        ExprKind::Coalesce(exprs) => {
            let types: Vec<Type> = exprs.iter().map(|e| infer_expr(env, e)).collect();
            make_union(types)
        }
        ExprKind::NullIf(left, _) => infer_expr(env, left),

        // Aggregate
        ExprKind::Aggregate {
            func, expr: arg, ..
        } => infer_aggregate(env, *func, arg.as_deref()),

        // Function call
        ExprKind::FunctionCall { name, args, .. } => {
            let fn_name = name.parts.first().map_or("", String::as_str);
            infer_function_call(fn_name, env, args)
        }

        // CAST
        ExprKind::Cast { target, .. } => Type::from_value_type(target),

        // Lists, bytes and documents make more of their kind, and the rest a text.
        ExprKind::Concat(left, right) => {
            infer_concat(infer_expr(env, left), infer_expr(env, right))
        }

        // List literal
        ExprKind::ListLiteral(elems) | ExprKind::ListConstructor { items: elems, .. } => {
            if elems.is_empty() {
                Type::TypedList(Box::new(Type::Unknown))
            } else {
                let types: Vec<Type> = elems.iter().map(|e| infer_expr(env, e)).collect();
                Type::TypedList(Box::new(make_union(types)))
            }
        }

        #[cfg(feature = "cypher")]
        ExprKind::ListIndex { list, .. } => match infer_expr(env, list) {
            Type::TypedList(inner) => *inner,
            _ => Type::Unknown,
        },
        #[cfg(feature = "cypher")]
        ExprKind::ListSlice { list, .. } => infer_expr(env, list),
        // The element variable is not in the environment, so the body's type is not inferred.
        #[cfg(feature = "cypher")]
        ExprKind::ListComprehension { list, project, .. } => match project {
            Some(_) => Type::TypedList(Box::new(Type::Unknown)),
            None => infer_expr(env, list),
        },
        // The step may change the accumulator's type, so the result is not inferred.
        #[cfg(feature = "cypher")]
        ExprKind::Reduce { .. } => Type::Unknown,
        // What it is at first says nothing of what it comes to.
        ExprKind::Iterate { .. } => Type::Unknown,
        #[cfg(feature = "cypher")]
        ExprKind::ListPredicate { .. } => Type::Scalar(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),

        // Record literal
        ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields) => {
            let typed_fields = fields
                .iter()
                .map(|(k, v)| (k.clone(), infer_expr(env, v)))
                .collect();
            Type::Record(typed_fields)
        }

        // Path
        ExprKind::PathConstructor { .. } => Type::Path(PathTypeInfo::default()),
        ExprKind::PathLength(_) => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),

        // Value subquery — extract type from RETURN column without running checks.
        ExprKind::ValueSubquery(cq) => infer_value_subquery_type(env, cq),

        // Let-in: cannot do scoped binding with &TypeEnv; returns Unknown.
        // Full scoped inference is done via `infer_let_in_scoped` with &mut TypeEnv.
        ExprKind::LetIn {
            bindings,
            expr: body,
        } => {
            if bindings.is_empty() {
                infer_expr(env, body)
            } else {
                Type::Unknown
            }
        }

        // Session/datetime functions
        ExprKind::SessionUser => Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }),
        ExprKind::CurrentDate => Type::Scalar(ValueType::Date),
        ExprKind::CurrentTime => Type::Scalar(ValueType::Time),
        ExprKind::CurrentTimestamp => Type::Scalar(ValueType::Timestamp),
        ExprKind::CurrentLocalTime => Type::Scalar(ValueType::LocalTime {
            keyword: Keyword::new("LOCAL_TIME"),
            precision: None,
        }),
        ExprKind::CurrentLocalTimestamp => Type::Scalar(ValueType::LocalDateTime {
            keyword: Keyword::new("LOCAL_TIMESTAMP"),
            precision: None,
        }),

        // Element ID — always present for the referenced element, so never null. Over a
        // quantified-path group variable the binding is the whole hop trail: the runtime
        // returns one element id per hop in traversal order (empty group → empty list), so
        // the inferred column type is a list of the singleton encoding.
        ExprKind::ElementId(arg) => {
            let singleton = || Type::NonNull(Box::new(Type::Scalar(env.schema.element_id_type())));
            match infer_expr(env, arg) {
                Type::TypedList(_) => {
                    Type::NonNull(Box::new(Type::TypedList(Box::new(singleton()))))
                }
                _ => singleton(),
            }
        }

        // Datetime constructors
        ExprKind::DateLiteral(_) | ExprKind::DateFunction(_) => Type::Scalar(ValueType::Date),
        ExprKind::TimeLiteral(_) => Type::Scalar(ValueType::Time),
        ExprKind::TimeFunction(_) => Type::Scalar(ValueType::LocalTime {
            keyword: Keyword::new("LOCAL_TIME"),
            precision: None,
        }),
        ExprKind::DatetimeLiteral(_) => Type::Scalar(ValueType::DateTime),
        ExprKind::TimestampLiteral(_) => Type::Scalar(ValueType::Timestamp),
        ExprKind::ZonedTimeFunction(_) => Type::Scalar(ValueType::ZonedTime {
            keyword: Keyword::new("ZONED_TIME"),
            precision: None,
        }),
        ExprKind::ZonedDatetimeFunction(_) => Type::Scalar(ValueType::ZonedDateTime {
            keyword: Keyword::new("ZONED_DATETIME"),
            precision: None,
        }),
        ExprKind::LocalTimeFunction(_) => Type::Scalar(ValueType::LocalTime {
            keyword: Keyword::new("LOCAL_TIME"),
            precision: None,
        }),
        ExprKind::LocalDatetimeFunction(_) => Type::Scalar(ValueType::LocalDateTime {
            keyword: Keyword::new("LOCAL_DATETIME"),
            precision: None,
        }),
        ExprKind::DurationLiteral(_) | ExprKind::DurationFunction(_) => {
            Type::Scalar(ValueType::Duration)
        }
        ExprKind::DurationBetween { .. } => Type::Scalar(ValueType::Duration),

        // String functions
        ExprKind::Normalize { .. }
        | ExprKind::Trim { .. }
        | ExprKind::Upper(_)
        | ExprKind::Lower(_)
        | ExprKind::FoldString { .. } => Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }),
        ExprKind::Left(_, _) | ExprKind::Right(_, _) => Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }),
        ExprKind::TrimList { list, .. } => infer_expr(env, list),

        // Length functions → Int64
        ExprKind::CharLength { .. }
        | ExprKind::ByteLength { .. }
        | ExprKind::Cardinality { .. } => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),

        // Numeric functions
        ExprKind::Abs(inner) => infer_expr(env, inner),
        ExprKind::Mod(left, right) => {
            let (left, right) = (infer_expr(env, left), infer_expr(env, right));
            let promoted = scalar_type(&left)
                .zip(scalar_type(&right))
                .and_then(|(left, right)| numeric_promotion(left, right));
            promoted.map_or(Type::Unknown, Type::Scalar)
        }
        ExprKind::Floor(inner) | ExprKind::Ceil(inner) => {
            with_scale(infer_expr(env, inner), Some(0))
        }
        ExprKind::Sqrt(_)
        | ExprKind::Exp(_)
        | ExprKind::Ln(_)
        | ExprKind::Log(_, _)
        | ExprKind::Log10(_)
        | ExprKind::Power(_, _)
        | ExprKind::Sin(_)
        | ExprKind::Cos(_)
        | ExprKind::Tan(_)
        | ExprKind::Asin(_)
        | ExprKind::Acos(_)
        | ExprKind::Atan(_)
        | ExprKind::Degrees(_)
        | ExprKind::Radians(_)
        | ExprKind::Cot(_)
        | ExprKind::Sinh(_)
        | ExprKind::Cosh(_)
        | ExprKind::Tanh(_) => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),

        #[cfg(feature = "sql-compat")]
        ExprKind::Atan2(_, _) => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),
        #[cfg(feature = "sql-compat")]
        ExprKind::Sign(_) => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        #[cfg(feature = "sql-compat")]
        ExprKind::Truncate {
            expr: inner,
            places,
        }
        | ExprKind::Round {
            expr: inner,
            places,
        } => {
            let scale = match places.as_deref().map(|places| &places.kind) {
                None => Some(0),
                Some(ExprKind::Literal(crate::Value::Int64(places))) => {
                    Some(u64::try_from(*places).unwrap_or(0))
                }
                Some(_) => None,
            };
            with_scale(infer_expr(env, inner), scale)
        }

        // Path/graph element functions
        ExprKind::Elements(_) => Type::TypedList(Box::new(Type::Unknown)),
        #[cfg(feature = "cypher")]
        ExprKind::Nodes(_) => {
            Type::TypedList(Box::new(Type::Node(NodeTypeInfo::from_labels(vec![]))))
        }
        #[cfg(feature = "cypher")]
        ExprKind::Edges(_) => Type::TypedList(Box::new(Type::Edge(EdgeTypeInfo::from_label(None)))),
        #[cfg(feature = "cypher")]
        ExprKind::Labels(_) | ExprKind::Label(_) => Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }),
        #[cfg(feature = "cypher")]
        ExprKind::Source(_) | ExprKind::Destination(_) => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
    }
}

// ── Property access ──

fn infer_property_access(env: &TypeEnv<'_>, target: &Expr, property: &str) -> Type {
    let target_ty = infer_expr(env, target);
    let target_optional =
        matches!(&target.kind, ExprKind::Variable(v) if env.optional_vars.contains_key(v.as_str()));
    let narrowed = matches!(&target.kind, ExprKind::Variable(v) if env.narrowed_nonnull.contains_key(&(v.clone(), property.to_string())));

    let raw_type = match &target_ty {
        Type::Node(info) => lookup_node_property(info, property, env),
        Type::Edge(info) => {
            if !info.properties.is_empty() {
                property_from_list(&info.properties, property)
            } else if let Some(ref label) = info.label {
                property_from_list(&env.schema.edge_property_types(label), property)
            } else {
                Type::Unknown
            }
        }
        Type::Record(fields) => fields
            .iter()
            .find(|(k, _)| k == property)
            .map_or(Type::Unknown, |(_, t)| t.clone()),
        Type::Union(variants) => {
            let prop_types: Vec<Type> = variants
                .iter()
                .map(|v| match v {
                    Type::Node(info) => lookup_node_property(info, property, env),
                    Type::Edge(info) => {
                        if !info.properties.is_empty() {
                            property_from_list(&info.properties, property)
                        } else if let Some(ref label) = info.label {
                            property_from_list(&env.schema.edge_property_types(label), property)
                        } else {
                            Type::Unknown
                        }
                    }
                    Type::Record(fields) => fields
                        .iter()
                        .find(|(k, _)| k == property)
                        .map_or(Type::Unknown, |(_, t)| t.clone()),
                    _ => Type::Unknown,
                })
                .collect();
            make_union(prop_types)
        }
        Type::Never => Type::Never,
        _ => Type::Unknown,
    };

    if target_optional {
        strip_nonnull(raw_type)
    } else if narrowed {
        ensure_nonnull(raw_type)
    } else {
        raw_type
    }
}

/// Look up a property on a node, handling multi-label OR alternatives.
///
/// - Single label set: standard lookup.
/// - Multiple label sets (OR narrowing): intersect property types across all sets.
///   Property must exist in ALL sets with compatible types; otherwise Unknown.
fn lookup_node_property(info: &NodeTypeInfo, property: &str, env: &TypeEnv<'_>) -> Type {
    // If we have cached properties (e.g. from initial binding), use them directly.
    if !info.properties.is_empty() && info.label_sets.len() <= 1 {
        return property_from_list(&info.properties, property);
    }
    match info.label_sets.len() {
        0 => Type::Unknown,
        1 => {
            let props = env.schema.node_property_types(&info.label_sets[0]);
            property_from_list(&props, property)
        }
        _ => {
            // Multi-label OR: intersect property across all label sets.
            let mut result_type: Option<Type> = None;
            for ls in &info.label_sets {
                let props = env.schema.node_property_types(ls);
                match props.iter().find(|(name, _, _)| name == property) {
                    Some((_, vt, required)) => {
                        let ty = declared_type(vt, *required);
                        match &result_type {
                            None => result_type = Some(ty),
                            Some(existing) => {
                                // If types differ, fall back to Unknown.
                                let existing_unwrapped = unwrap_nonnull(existing);
                                let ty_unwrapped = unwrap_nonnull(&ty);
                                if std::mem::discriminant(existing_unwrapped)
                                    != std::mem::discriminant(ty_unwrapped)
                                {
                                    return Type::Unknown;
                                }
                                // If either is nullable, result is nullable.
                                if !matches!(existing, Type::NonNull(_))
                                    || !matches!(&ty, Type::NonNull(_))
                                {
                                    result_type = Some(ty_unwrapped.clone());
                                }
                            }
                        }
                    }
                    None => {
                        // Property doesn't exist in this label set → Unknown.
                        return Type::Unknown;
                    }
                }
            }
            result_type.unwrap_or(Type::Unknown)
        }
    }
}

fn property_from_list(props: &[(String, ValueType, bool)], property: &str) -> Type {
    props
        .iter()
        .find(|(name, _, _)| name == property)
        .map_or(Type::Unknown, |(_, vt, required)| {
            declared_type(vt, *required)
        })
}

/// The type of a property that is declared to be of `value_type`.
fn declared_type(value_type: &ValueType, required: bool) -> Type {
    let base = Type::from_value_type(value_type);
    if required && !matches!(base, Type::NonNull(_)) {
        Type::NonNull(Box::new(base))
    } else {
        base
    }
}

/// `ty`, with `scale` digits after the point if it is a decimal.
pub(super) fn with_scale(ty: Type, scale: Option<u64>) -> Type {
    match ty {
        Type::Scalar(vt) if is_decimal_vt(&vt) => Type::Scalar(decimal_vt(scale)),
        Type::NonNull(inner) => Type::NonNull(Box::new(with_scale(*inner, scale))),
        ty => ty,
    }
}

// ── Binary operations ──

fn infer_binary_op(env: &TypeEnv<'_>, op: BinaryOp, left: &Expr, right: &Expr) -> Type {
    let lt = infer_expr(env, left);
    let rt = infer_expr(env, right);

    if is_never(&lt) || is_never(&rt) {
        return Type::Never;
    }
    if is_unknown(&lt) || is_unknown(&rt) {
        return Type::Unknown;
    }
    let (lt, rt) = (unwrap_nonnull(&lt), unwrap_nonnull(&rt));

    match op {
        BinaryOp::Add => infer_add(lt, rt),
        BinaryOp::Sub => infer_sub(lt, rt),
        BinaryOp::Mul => match (infer_mul_div(lt, rt), scalar_type(lt), scalar_type(rt)) {
            // The digits after the points of both add up.
            (Type::Scalar(product), Some(a), Some(b)) if is_decimal_vt(&product) => {
                let scales = exact_scale(a).zip(exact_scale(b));
                Type::Scalar(decimal_vt(scales.map(|(a, b)| a.saturating_add(b))))
            }
            (product, _, _) => product,
        },
        BinaryOp::Div => match infer_mul_div(lt, rt) {
            // Exact numbers divide to one of as many digits as it takes.
            Type::Scalar(quotient) if is_integer_vt(&quotient) || is_decimal_vt(&quotient) => {
                Type::Scalar(decimal_vt(None))
            }
            quotient => quotient,
        },
    }
}

fn infer_concat(left: Type, right: Type) -> Type {
    let is_text = |own: &Type| scalar_type(own).is_some_and(is_string_vt);
    let is_whole = |own: &Type| match own {
        Type::NonNull(inner) => matches!(**inner, Type::TypedList(_)),
        Type::TypedList(_) => true,
        _ => false,
    } || matches!(
        scalar_type(own),
        Some(
            ValueType::List { .. }
                | ValueType::Bytes { .. }
                | ValueType::Binary { .. }
                | ValueType::Varbinary { .. }
                | ValueType::Json
        )
    );
    if !is_text(&left) && !is_text(&right) {
        // A list of nothing yet is one of what the other has.
        let is_empty = matches!(&left, Type::TypedList(entry) if **entry == Type::Unknown);
        if is_whole(&left) && !(is_empty && is_whole(&right)) {
            return left;
        }
        if is_whole(&right) {
            return right;
        }
    }
    Type::Scalar(ValueType::String {
        min_length: None,
        max_length: None,
    })
}

fn infer_add(lt: &Type, rt: &Type) -> Type {
    match (lt, rt) {
        (Type::Scalar(a), Type::Scalar(b)) if is_string_vt(a) && is_string_vt(b) => lt.clone(),
        (Type::TypedList(_), Type::TypedList(_)) => lt.clone(),
        (Type::Scalar(a), Type::Scalar(b)) => {
            if let Some(promoted) = numeric_promotion(a, b) {
                return Type::Scalar(promoted);
            }
            if is_temporal_vt(a) && is_duration_vt(b) {
                return Type::Scalar(of_any_precision(a.clone()));
            }
            if is_duration_vt(a) && is_temporal_vt(b) {
                return Type::Scalar(of_any_precision(b.clone()));
            }
            if is_duration_vt(a) && is_duration_vt(b) {
                return Type::Scalar(ValueType::Duration);
            }
            Type::Unknown
        }
        _ => Type::Unknown,
    }
}

fn infer_sub(lt: &Type, rt: &Type) -> Type {
    match (lt, rt) {
        (Type::Scalar(a), Type::Scalar(b)) => {
            if let Some(promoted) = numeric_promotion(a, b) {
                return Type::Scalar(promoted);
            }
            if is_temporal_vt(a) && is_temporal_vt(b) {
                return Type::Scalar(ValueType::Duration);
            }
            if is_temporal_vt(a) && is_duration_vt(b) {
                return Type::Scalar(of_any_precision(a.clone()));
            }
            if is_duration_vt(a) && is_duration_vt(b) {
                return Type::Scalar(ValueType::Duration);
            }
            Type::Unknown
        }
        _ => Type::Unknown,
    }
}

fn infer_mul_div(lt: &Type, rt: &Type) -> Type {
    match (lt, rt) {
        (Type::Scalar(a), Type::Scalar(b)) if is_duration_vt(a) && is_numeric_vt(b) => {
            Type::Scalar(ValueType::Duration)
        }
        (Type::Scalar(a), Type::Scalar(b)) if is_numeric_vt(a) && is_duration_vt(b) => {
            Type::Scalar(ValueType::Duration)
        }
        (Type::Scalar(a), Type::Scalar(b)) => match numeric_promotion(a, b) {
            Some(promoted) => Type::Scalar(promoted),
            None => Type::Unknown,
        },
        _ => Type::Unknown,
    }
}

// ── Aggregate inference ──

fn infer_aggregate(env: &TypeEnv<'_>, func: AggregateFunc, arg: Option<&Expr>) -> Type {
    match func {
        AggregateFunc::Count
        | AggregateFunc::CountStar
        | AggregateFunc::OfPairs(PairFunc::Count) => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        AggregateFunc::Sum => {
            let inner = arg.map_or(Type::Unknown, |e| infer_expr(env, e));
            match unwrap_nonnull(&inner) {
                Type::Scalar(vt) if is_unsigned_vt(vt) => Type::Scalar(ValueType::Uint64 {
                    keyword: Keyword::new("UINT64"),
                }),
                Type::Scalar(vt) if is_integer_vt(vt) => Type::Scalar(ValueType::Int64 {
                    keyword: Keyword::new("INT64"),
                }),
                Type::Scalar(vt) if is_decimal_vt(vt) => Type::Scalar(decimal_vt(exact_scale(vt))),
                Type::Scalar(vt) if is_float_vt(vt) => Type::Scalar(ValueType::Float64 {
                    keyword: Keyword::new("FLOAT64"),
                }),
                other => other.clone(),
            }
        }
        AggregateFunc::Min
        | AggregateFunc::Max
        | AggregateFunc::BitAnd
        | AggregateFunc::BitOr
        | AggregateFunc::BitXor => arg.map_or(Type::Unknown, |e| imprecise(infer_expr(env, e))),
        AggregateFunc::Avg => {
            let inner = arg.map_or(Type::Unknown, |e| infer_expr(env, e));
            match scalar_type(&inner) {
                Some(vt) if is_integer_vt(vt) || is_decimal_vt(vt) => {
                    Type::Scalar(decimal_vt(None))
                }
                Some(vt) if is_float_vt(vt) => Type::Scalar(ValueType::Float64 {
                    keyword: Keyword::new("FLOAT64"),
                }),
                Some(vt) if is_duration_vt(vt) => Type::Scalar(ValueType::Duration),
                _ => Type::Unknown,
            }
        }
        // One of the values.
        AggregateFunc::PercentileDisc => {
            strip_nonnull(arg.map_or(Type::Unknown, |e| infer_expr(env, e)))
        }
        AggregateFunc::PercentileCont => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),
        AggregateFunc::Collect => {
            let elem = arg.map_or(Type::Unknown, |e| infer_expr(env, e));
            Type::TypedList(Box::new(elem))
        }
        AggregateFunc::StddevSamp
        | AggregateFunc::StddevPop
        | AggregateFunc::VarSamp
        | AggregateFunc::VarPop
        | AggregateFunc::OfPairs(_) => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),
    }
}

// ── Window inference ──

/// The type of what `function` makes of the rows around one.
pub(super) fn infer_window(env: &TypeEnv<'_>, function: &WindowFunction) -> Type {
    match function {
        WindowFunction::RowNumber
        | WindowFunction::Rank
        | WindowFunction::DenseRank
        | WindowFunction::Ntile(_) => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        WindowFunction::PercentRank | WindowFunction::CumeDist => {
            Type::Scalar(ValueType::Float64 {
                keyword: Keyword::new("FLOAT64"),
            })
        }
        // There may be no such row.
        WindowFunction::FirstValue(value)
        | WindowFunction::LastValue(value)
        | WindowFunction::NthValue { value, .. }
        | WindowFunction::Lag { value, .. }
        | WindowFunction::Lead { value, .. } => strip_nonnull(infer_expr(env, value)),
        WindowFunction::Aggregate(aggregate) => infer_expr(env, aggregate),
    }
}

// ── Function call inference ──

fn infer_function_call(name: &str, env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let lower = name.to_ascii_lowercase();
    // ── GQL standard functions that reach FunctionCall ──
    // Most GQL functions are parsed as dedicated AST nodes and never arrive here.
    // SUBSTRING is the only GQL standard function without a dedicated ExprKind.
    if lower == "substring" {
        Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        })
    } else if let Some(function) = JsonFunction::named(&lower) {
        json_result(function.result())
    } else if let Some(function) = PostgresFunction::named(&lower) {
        postgres_result(function.result(), env, args)
    } else if let Some(function) = CatalogFunction::named(&lower) {
        postgres_result(function.result(), env, args)
    } else {
        infer_cypher_function(&lower, env, args)
    }
}

/// The type of the first of `args` divided by the second: an integer if both are.
fn infer_quotient(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let [left, right] = args else {
        return Type::Unknown;
    };
    let product = infer_binary_op(env, BinaryOp::Mul, left, right);
    if matches!(&product, Type::Scalar(product) if is_integer_vt(product)) {
        return product;
    }
    infer_binary_op(env, BinaryOp::Div, left, right)
}

/// The type of the first of `args` with as many digits after the point as the second says: one
/// that is no decimal is a float where there is no second.
fn infer_rounded(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let number = args.first().map(|number| infer_expr(env, number));
    let float = || {
        Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        })
    };
    match (args.get(1).map(|places| &places.kind), number) {
        (Some(ExprKind::Literal(crate::Value::Int64(places))), _) => {
            Type::Scalar(decimal_vt(Some(u64::try_from(*places).unwrap_or(0))))
        }
        (Some(_), _) => Type::Scalar(decimal_vt(None)),
        (None, Some(number)) => match strip_nonnull(number) {
            Type::Scalar(number) if is_decimal_vt(&number) => Type::Scalar(decimal_vt(Some(0))),
            Type::Scalar(number) if is_numeric_vt(&number) => float(),
            _ => Type::Unknown,
        },
        (None, None) => Type::Unknown,
    }
}

/// The type of when a field of the second of `args` began: its own, but that a date is a moment
/// with a zone.
fn infer_beginning(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let when = args.get(1).map(|when| strip_nonnull(infer_expr(env, when)));
    let zoned = Type::Scalar(ValueType::ZonedDateTime {
        keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
        precision: None,
    });
    let third = args
        .get(2)
        .map(|third| strip_nonnull(infer_expr(env, third)));
    let is_origin = matches!(&third, Some(Type::Scalar(vt)) if is_temporal_vt(vt));
    match when {
        // In a zone, it is a moment.
        Some(_) if third.is_some() && !is_origin => zoned,
        Some(Type::Scalar(ValueType::Date)) => zoned,
        Some(Type::Scalar(ValueType::Time | ValueType::LocalTime { .. })) => {
            Type::Scalar(ValueType::Duration)
        }
        Some(when) => imprecise(when),
        None => Type::Unknown,
    }
}

/// The type of what the second of `args` is `AT TIME ZONE`: it has a zone if it had none.
fn infer_converted(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let when = args.get(1).map(|when| strip_nonnull(infer_expr(env, when)));
    let Some(Type::Scalar(when)) = when else {
        return Type::Unknown;
    };
    Type::Scalar(match when {
        ValueType::Date | ValueType::DateTime | ValueType::ZonedDateTime { .. } => {
            ValueType::LocalDateTime {
                keyword: Keyword::new("TIMESTAMP WITHOUT TIME ZONE"),
                precision: None,
            }
        }
        ValueType::LocalDateTime { .. } | ValueType::Timestamp => ValueType::ZonedDateTime {
            keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
            precision: None,
        },
        ValueType::Time | ValueType::LocalTime { .. } | ValueType::ZonedTime { .. } => {
            ValueType::ZonedTime {
                keyword: Keyword::new("TIME WITH TIME ZONE"),
                precision: None,
            }
        }
        _ => return Type::Unknown,
    })
}

/// The type of each of the steps from the first of `args` to the second.
fn infer_steps(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let integer = Type::Scalar(ValueType::Int64 {
        keyword: Keyword::new("INT64"),
    });
    if args.len() < 3 {
        // From one time to another there are none without how long each is.
        return integer;
    }
    match args
        .first()
        .map(|from| strip_nonnull(infer_expr(env, from)))
    {
        Some(Type::Scalar(ValueType::Date)) => Type::Scalar(ValueType::ZonedDateTime {
            keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
            precision: None,
        }),
        Some(Type::Scalar(from)) if is_temporal_vt(&from) => Type::Scalar(of_any_precision(from)),
        Some(Type::Unknown) | None => Type::Unknown,
        Some(_) => integer,
    }
}

/// The type of the arrays in each other of the first of `args`, of which the second tells how many
/// there are.
fn infer_filled(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let Some([value, lengths]) = args.first_chunk() else {
        return Type::Unknown;
    };
    let ExprKind::ListLiteral(lengths) = &lengths.kind else {
        return Type::Unknown;
    };
    let value = strip_nonnull(infer_expr(env, value));
    lengths
        .iter()
        .fold(value, |entry, _| Type::TypedList(Box::new(entry)))
}

/// The type of an array that is made of one among `args`. One of nothing has no type of its own.
fn infer_array(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let arrays = args.iter().map(|arg| strip_nonnull(infer_expr(env, arg)));
    let arrays = arrays.filter(|own| match own {
        Type::TypedList(entry) => **entry != Type::Unknown,
        Type::Scalar(ValueType::List { .. }) => true,
        _ => false,
    });
    // The first of those that are as deep.
    let deepest = arrays.rev().max_by_key(|own| innermost(own.clone()).0);
    deepest.unwrap_or(Type::Unknown)
}

/// How many lists are within each other in `whole`, and what the innermost is of.
fn innermost(whole: Type) -> (usize, Type) {
    let mut depth = 0_usize;
    let mut within = whole;
    while let Type::TypedList(entry) = within {
        depth = depth.saturating_add(1);
        within = strip_nonnull(*entry);
    }
    (depth, within)
}

/// The type of the list of what the first of `args` has in all of its dimensions.
fn infer_entries(env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let array = args
        .first()
        .map(|array| strip_nonnull(infer_expr(env, array)));
    match array.map(innermost) {
        Some((1.., entry)) => Type::TypedList(Box::new(entry)),
        _ => Type::Unknown,
    }
}

/// How many digits after the point the field has that the first of `args` names, of the second.
fn digits_of_field(env: &TypeEnv<'_>, args: &[Expr]) -> Option<u64> {
    let ExprKind::Literal(crate::Value::Text(field)) = &args.first()?.kind else {
        return None;
    };
    let when = args.get(1).map(|when| strip_nonnull(infer_expr(env, when)));
    if when == Some(Type::Scalar(ValueType::Date)) {
        return Some(0);
    }
    TimeField::named(field).map(|field| u64::from(field.digits()))
}

/// The type of what a function of JSON documents gives.
fn json_result(result: JsonResult) -> Type {
    let document = || Type::Scalar(ValueType::Json);
    let text = || {
        Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        })
    };
    let fields = |value: Type| {
        let field = vec![
            (String::from("key"), text()),
            (String::from("value"), value),
        ];
        Type::TypedList(Box::new(Type::Record(field)))
    };
    match result {
        JsonResult::Document => document(),
        JsonResult::Text => text(),
        JsonResult::Truth => Type::Scalar(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),
        JsonResult::Count => Type::Scalar(ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        }),
        JsonResult::Documents | JsonResult::Records => Type::TypedList(Box::new(document())),
        JsonResult::Texts => Type::TypedList(Box::new(text())),
        JsonResult::Fields => fields(document()),
        JsonResult::FieldTexts => fields(text()),
        JsonResult::Entries | JsonResult::Stated => Type::Unknown,
    }
}

/// The type of what a function of PostgreSQL gives of `args`.
pub(super) fn postgres_result(result: PostgresResult, env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    let integer = || {
        Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        })
    };
    let real = || {
        Type::Scalar(ValueType::Float32 {
            keyword: Keyword::new("FLOAT32"),
        })
    };
    let object = || {
        Type::Scalar(ValueType::Uint32 {
            keyword: Keyword::new("UINT32"),
        })
    };
    match result {
        PostgresResult::Text => Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }),
        PostgresResult::Truth => Type::Scalar(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),
        PostgresResult::Count => Type::Scalar(ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        }),
        PostgresResult::Integer => integer(),
        PostgresResult::Integers => Type::TypedList(Box::new(integer())),
        PostgresResult::Steps => Type::TypedList(Box::new(infer_steps(env, args))),
        PostgresResult::Any => Type::Unknown,
        PostgresResult::Counts => Type::TypedList(Box::new(Type::Scalar(ValueType::Int32 {
            keyword: Keyword::new("INT32"),
        }))),
        PostgresResult::Array => infer_array(env, args),
        PostgresResult::Entries => infer_entries(env, args),
        PostgresResult::Date => Type::Scalar(ValueType::Date),
        PostgresResult::Time => Type::Scalar(ValueType::LocalTime {
            keyword: Keyword::new("LOCAL TIME"),
            precision: None,
        }),
        PostgresResult::Decimal => Type::Scalar(decimal_vt(None)),
        PostgresResult::Filled => infer_filled(env, args),
        PostgresResult::Timestamp => Type::Scalar(ValueType::Timestamp),
        PostgresResult::Moment => Type::Scalar(ValueType::ZonedDateTime {
            keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
            precision: None,
        }),
        PostgresResult::Interval => Type::Scalar(ValueType::Duration),
        PostgresResult::Inet => Type::Scalar(ValueType::Inet),
        PostgresResult::Cidr => Type::Scalar(ValueType::Cidr),
        PostgresResult::TsVector => Type::Scalar(ValueType::TsVector),
        PostgresResult::Vector => Type::Scalar(ValueType::Vector { dimensions: None }),
        PostgresResult::TsQuery => Type::Scalar(ValueType::TsQuery),
        PostgresResult::Document => Type::Scalar(ValueType::Json),
        PostgresResult::Real => real(),
        PostgresResult::Reals => Type::TypedList(Box::new(real())),
        PostgresResult::Texts => Type::TypedList(Box::new(Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }))),
        PostgresResult::TextLists => {
            let text = postgres_result(PostgresResult::Texts, env, args);
            Type::TypedList(Box::new(text))
        }
        PostgresResult::Bytes => Type::Scalar(ValueType::Bytes { max_length: None }),
        PostgresResult::Whole => Type::Scalar(decimal_vt(Some(0))),
        PostgresResult::Float => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),
        PostgresResult::Rounded => infer_rounded(env, args),
        PostgresResult::Common => make_union(args.iter().map(|arg| infer_expr(env, arg)).collect()),
        PostgresResult::Beginning => infer_beginning(env, args),
        PostgresResult::Converted => infer_converted(env, args),
        PostgresResult::Field => Type::Scalar(decimal_vt(digits_of_field(env, args))),
        PostgresResult::Quotient => infer_quotient(env, args),
        PostgresResult::Object => object(),
        PostgresResult::Objects => Type::TypedList(Box::new(object())),
        PostgresResult::Element => {
            let array = args
                .first()
                .map(|array| strip_nonnull(infer_expr(env, array)));
            if let Some(Type::TypedList(element)) = array {
                strip_nonnull(*element)
            } else {
                Type::Unknown
            }
        }
    }
}

/// Without the `cypher` feature no other function has a known result type.
#[cfg(not(feature = "cypher"))]
fn infer_cypher_function(_name: &str, _env: &TypeEnv<'_>, _args: &[Expr]) -> Type {
    Type::Unknown
}

/// Cypher-only function return types.
///
/// These functions exist in Cypher (Neo4j) but are not part of the GQL standard.
/// Users can still call arbitrary functions — unknown names fall through to `Type::Unknown`.
#[cfg(feature = "cypher")]
fn infer_cypher_function(name: &str, env: &TypeEnv<'_>, args: &[Expr]) -> Type {
    if let Some(function) = CypherFunction::from_name(name) {
        return infer_list_or_string_function(function, env, args);
    }
    match name {
        "id" => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        "type" => Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }),
        "labels" => Type::TypedList(Box::new(Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        }))),
        "length" => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        "round" => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        "atan2" | "pi" => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),
        "date" => Type::Scalar(ValueType::Date),
        "time" => Type::Scalar(ValueType::Time),
        "datetime" | "localdatetime" => Type::Scalar(ValueType::DateTime),
        "duration" => Type::Scalar(ValueType::Duration),
        _ => Type::Unknown,
    }
}

/// The result type of a [`CypherFunction`].
#[cfg(feature = "cypher")]
fn infer_list_or_string_function(
    function: CypherFunction,
    env: &TypeEnv<'_>,
    args: &[Expr],
) -> Type {
    let string = || {
        Type::Scalar(ValueType::String {
            min_length: None,
            max_length: None,
        })
    };
    let first = || {
        args.first().map_or(Type::Unknown, |arg| {
            unwrap_nonnull(&infer_expr(env, arg)).clone()
        })
    };
    match function {
        CypherFunction::Replace | CypherFunction::Substring | CypherFunction::ToString => string(),
        CypherFunction::ToInteger | CypherFunction::Sign => Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }),
        CypherFunction::ToFloat => Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        }),
        CypherFunction::ToBoolean | CypherFunction::IsEmpty => Type::Scalar(ValueType::Bool {
            keyword: Keyword::new("BOOL"),
        }),
        CypherFunction::TruncateDate => Type::Scalar(ValueType::Date),
        CypherFunction::TruncateTime => Type::Scalar(ValueType::ZonedTime {
            keyword: Keyword::new("ZONED TIME"),
            precision: None,
        }),
        CypherFunction::TruncateLocalTime => Type::Scalar(ValueType::LocalTime {
            keyword: Keyword::new("LOCAL TIME"),
            precision: None,
        }),
        CypherFunction::TruncateDatetime
        | CypherFunction::FromEpoch
        | CypherFunction::FromEpochMillis => Type::Scalar(ValueType::ZonedDateTime {
            keyword: Keyword::new("ZONED DATETIME"),
            precision: None,
        }),
        CypherFunction::TruncateLocalDatetime => Type::Scalar(ValueType::LocalDateTime {
            keyword: Keyword::new("LOCAL DATETIME"),
            precision: None,
        }),
        CypherFunction::Between
        | CypherFunction::InMonths
        | CypherFunction::InDays
        | CypherFunction::InSeconds => Type::Scalar(ValueType::Duration),
        CypherFunction::Split | CypherFunction::Keys => Type::TypedList(Box::new(string())),
        CypherFunction::Range => Type::TypedList(Box::new(Type::Scalar(ValueType::Int64 {
            keyword: Keyword::new("INT64"),
        }))),
        CypherFunction::Properties => Type::Unknown,
        CypherFunction::Reverse => match first() {
            list @ Type::TypedList(_) => list,
            Type::Unknown => Type::Unknown,
            _ => string(),
        },
        CypherFunction::Head | CypherFunction::Last => match first() {
            Type::TypedList(element) => unwrap_nonnull(&element).clone(),
            _ => Type::Unknown,
        },
        CypherFunction::Tail => match first() {
            list @ Type::TypedList(_) => list,
            _ => Type::TypedList(Box::new(Type::Unknown)),
        },
    }
}

// ── Expression checking (emits warnings) ──

/// Check an expression in boolean context, emitting `NonBooleanCondition` if not boolean.
pub(crate) fn check_boolean_context(env: &mut TypeEnv<'_>, expr: &Expr) {
    let ty = infer_expr(env, expr);
    let unwrapped = unwrap_nonnull(&ty);
    if is_never(unwrapped) || is_unknown(unwrapped) || is_null(unwrapped) {
        return;
    }
    match unwrapped {
        Type::Scalar(ValueType::Bool { .. }) => {}
        Type::Scalar(vt) => {
            env.warn_at(
                WarningKind::NonBooleanCondition,
                format!("WHERE/FILTER condition has type {vt:?}, expected Bool"),
                expr.span,
            );
        }
        _ => {}
    }
}

/// Check a comparison expression for type compatibility.
pub(crate) fn check_comparison(env: &mut TypeEnv<'_>, left: &Expr, right: &Expr) {
    let lt = infer_expr(env, left);
    let rt = infer_expr(env, right);
    if is_unknown(&lt)
        || is_unknown(&rt)
        || is_null(&lt)
        || is_null(&rt)
        || is_never(&lt)
        || is_never(&rt)
    {
        return;
    }
    let lefts = flatten_union(&lt);
    let rights = flatten_union(&rt);
    if !lefts
        .iter()
        .any(|l| rights.iter().any(|r| types_comparable(l, r)))
    {
        env.warn_at(
            WarningKind::ComparisonMismatch,
            format!("comparison between incompatible types: {lt:?} and {rt:?}"),
            left.span,
        );
    }
}

/// Check a binary arithmetic operation for type compatibility.
pub(crate) fn check_arithmetic(env: &mut TypeEnv<'_>, op: BinaryOp, left: &Expr, right: &Expr) {
    let lt = infer_expr(env, left);
    let rt = infer_expr(env, right);
    if is_unknown(&lt)
        || is_unknown(&rt)
        || is_null(&lt)
        || is_null(&rt)
        || is_never(&lt)
        || is_never(&rt)
    {
        return;
    }
    let lefts = flatten_union(&lt);
    let rights = flatten_union(&rt);
    let ok = match op {
        BinaryOp::Add => lefts
            .iter()
            .any(|l| rights.iter().any(|r| types_addable(l, r))),
        BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => lefts.iter().any(|l| {
            rights
                .iter()
                .any(|r| types_arithmetic(l, r, op == BinaryOp::Sub))
        }),
    };
    if !ok {
        env.warn_at(
            WarningKind::BinaryOpMismatch,
            format!("operator {op} applied to incompatible types: {lt:?} and {rt:?}"),
            left.span,
        );
    }
}

/// Check IS NULL / IS NOT NULL on `NonNull` properties.
pub(crate) fn check_null_test(env: &mut TypeEnv<'_>, expr: &Expr, negated: bool) {
    let ty = infer_expr(env, expr);
    if matches!(&ty, Type::NonNull(_)) {
        env.warn_at(
            WarningKind::NullCheckOnNonNull,
            if negated {
                "IS NOT NULL on a NOT NULL property (always true)".into()
            } else {
                "IS NULL on a NOT NULL property (always false)".into()
            },
            expr.span,
        );
    }
}

/// Infer the result type of a VALUE { ... } subquery.
/// Creates a temporary env with pattern bindings to infer the RETURN column type.
#[cfg_attr(
    not(feature = "cypher"),
    expect(
        clippy::match_wildcard_for_single_variants,
        reason = "the `cypher` feature adds variants the wildcard also covers"
    )
)]
fn infer_value_subquery_type(env: &TypeEnv<'_>, cq: &CompositeQueryExpr) -> Type {
    use super::pattern::build_env_from_graph_pattern;

    // Fork env, add bindings from the subquery's MATCH patterns, then infer RETURN.
    let mut forked = env.fork();
    // Walk parts of the leftmost linear query to add bindings.
    for part in &cq.left.parts {
        match part {
            SimpleQueryStatement::Match(m) => {
                build_env_from_graph_pattern(&mut forked, &m.pattern, m.optional);
            }
            SimpleQueryStatement::Let(l) => {
                for b in &l.bindings {
                    let ty = infer_expr(&forked, &b.value);
                    forked.bind(b.variable.clone(), ty);
                }
            }
            SimpleQueryStatement::For(f) => {
                let list_ty = infer_expr(&forked, &f.list);
                let elem_ty = match &list_ty {
                    Type::TypedList(inner) => (**inner).clone(),
                    _ => Type::Unknown,
                };
                forked.bind(f.variable.clone(), elem_ty);
            }
            #[cfg(feature = "gleaph")]
            SimpleQueryStatement::Search(s) => {
                if let Some(expand) = s.expand.as_deref() {
                    forked.bind(
                        expand.binding.clone(),
                        Type::Node(NodeTypeInfo::from_labels(vec![expand.label.clone()])),
                    );
                }
                // The output alias is a scalar score/distance, represented as FLOAT64
                // in the plan until metric-specific typing lands.
                forked.bind(
                    s.output.alias.clone(),
                    Type::Scalar(ValueType::Float64 {
                        keyword: Keyword::new("FLOAT64"),
                    }),
                );
            }
            _ => {}
        }
    }
    // Extract the first RETURN item's type.
    match &cq.left.result {
        Some(ResultStatement::Return(ret)) => match &ret.body {
            ReturnBody::Items { items, .. } => items
                .first()
                .map_or(Type::Unknown, |item| infer_expr(&forked, &item.expr)),
            _ => Type::Unknown,
        },
        Some(ResultStatement::Select(sel)) => match &sel.body {
            SelectBody::Items { items, .. } => items
                .first()
                .map_or(Type::Unknown, |item| infer_expr(&forked, &item.expr)),
            SelectBody::Star { .. } => Type::Unknown,
        },
        _ => Type::Unknown,
    }
}

/// Check unary operator applied to compatible type.
pub(crate) fn check_unary_op(env: &mut TypeEnv<'_>, op: UnaryOp, inner: &Expr) {
    let ty = infer_expr(env, inner);
    if is_unknown(&ty) || is_null(&ty) || is_never(&ty) {
        return;
    }
    let unwrapped = unwrap_nonnull(&ty);
    match op {
        UnaryOp::Neg | UnaryOp::Pos => {
            let is_duration = matches!(unwrapped, Type::Scalar(vt) if is_duration_vt(vt));
            if !is_numeric(unwrapped) && !is_duration {
                env.warn_at(
                    WarningKind::BinaryOpMismatch,
                    format!("unary {op} applied to non-numeric type: {ty:?}"),
                    inner.span,
                );
            }
        }
    }
}

/// Check string predicate operands are string-compatible, plus the SQL
/// `ESCAPE <char>` contract for LIKE/ILIKE: a Text-literal escape must be one
/// scalar, or empty for none (multi-scalar literals warn here — strict mode turns this into `TypeError` — and always fail closed
/// at execution). Non-literal escapes (`$param`, concatenation) skip static
/// validation and are enforced per-row by the executor.
pub(crate) fn check_string_predicate(
    env: &mut TypeEnv<'_>,
    expr: &Expr,
    pattern: &Expr,
    kind: StringPredicateKind,
    escape: Option<&Expr>,
) {
    check_string_predicate_operands(env, expr, pattern);
    #[cfg(not(feature = "cypher"))]
    let _ = (kind, escape);
    #[cfg(feature = "cypher")]
    {
        if !matches!(kind, StringPredicateKind::Like | StringPredicateKind::ILike) {
            return;
        }
        let Some(escape) = escape else { return };
        let ExprKind::Literal(crate::Value::Text(literal)) = &escape.kind else {
            return;
        };
        if literal.chars().nth(1).is_some() {
            env.warn_at(
                WarningKind::ComparisonMismatch,
                format!(
                    "LIKE ESCAPE must be empty or a single character, got {literal:?} (longer escapes fail closed at execution)"
                ),
                escape.span,
            );
        }
    }
}

fn check_string_predicate_operands(env: &mut TypeEnv<'_>, expr: &Expr, pattern: &Expr) {
    let lt = infer_expr(env, expr);
    let rt = infer_expr(env, pattern);
    if is_unknown(&lt)
        || is_unknown(&rt)
        || is_null(&lt)
        || is_null(&rt)
        || is_never(&lt)
        || is_never(&rt)
    {
        return;
    }
    let check_string = |ty: &Type| -> bool {
        let unwrapped = unwrap_nonnull(ty);
        matches!(unwrapped, Type::Scalar(vt) if is_string_vt(vt))
            || matches!(unwrapped, Type::Unknown)
    };
    if !check_string(&lt) || !check_string(&rt) {
        env.warn_at(
            WarningKind::ComparisonMismatch,
            format!("string predicate applied to non-string types: {lt:?} and {rt:?}"),
            expr.span,
        );
    }
}

/// Check function argument types.
pub(crate) fn check_function_args(env: &mut TypeEnv<'_>, name: &str, args: &[Expr], span: Span) {
    let lower = name.to_ascii_lowercase();
    check_gql_function_args(env, &lower, args, span);
    #[cfg(feature = "cypher")]
    check_cypher_function_args(env, &lower, args, span);
}

/// GQL standard function argument type checks.
fn check_gql_function_args(env: &mut TypeEnv<'_>, name: &str, args: &[Expr], span: Span) {
    // Signature: (expected_arg_count_range, arg_type_checker)
    match name {
        // String functions expecting String argument
        "char_length" | "character_length" | "byte_length" | "octet_length" | "upper" | "lower"
        | "trim" | "btrim" | "ltrim" | "rtrim" | "normalize" | "reverse" => {
            if let Some(first) = args.first() {
                check_arg_is_string(env, first, name, span);
            }
        }
        "substring" | "substr" => {
            if let Some(first) = args.first() {
                check_arg_is_string(env, first, name, span);
            }
            // 2nd and 3rd args should be numeric (start, length)
            for arg in args.iter().skip(1) {
                check_arg_is_numeric(env, arg, name, span);
            }
        }
        "left" | "right" => {
            if let Some(first) = args.first() {
                check_arg_is_string(env, first, name, span);
            }
            if let Some(second) = args.get(1) {
                check_arg_is_numeric(env, second, name, span);
            }
        }
        // Numeric functions
        "abs" | "ceil" | "ceiling" | "floor" | "sign" | "sqrt" | "ln" | "log" | "log10" | "exp"
        | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "degrees" | "radians" => {
            if let Some(first) = args.first() {
                check_arg_is_numeric(env, first, name, span);
            }
        }
        "round" | "truncate" => {
            if let Some(first) = args.first() {
                check_arg_is_numeric(env, first, name, span);
            }
            if let Some(second) = args.get(1) {
                check_arg_is_numeric(env, second, name, span);
            }
        }
        "power" | "mod" => {
            for arg in args.iter().take(2) {
                check_arg_is_numeric(env, arg, name, span);
            }
        }
        // element_id expects Node or Edge
        "element_id" => {
            if let Some(first) = args.first() {
                let ty = infer_expr(env, first);
                if !is_unknown(&ty) && !matches!(&ty, Type::Node(_) | Type::Edge(_)) {
                    env.warn_at(
                        WarningKind::FunctionArgMismatch,
                        format!("{name}() expects a node or edge argument, got {ty:?}"),
                        span,
                    );
                }
            }
        }
        // size/cardinality expects List
        "size" | "cardinality" => {
            if let Some(first) = args.first() {
                let ty = infer_expr(env, first);
                if !is_unknown(&ty) && !matches!(unwrap_nonnull(&ty), Type::TypedList(_)) {
                    env.warn_at(
                        WarningKind::FunctionArgMismatch,
                        format!("{name}() expects a list argument, got {ty:?}"),
                        span,
                    );
                }
            }
        }
        _ => {}
    }
}

fn check_arg_is_string(env: &mut TypeEnv<'_>, arg: &Expr, fn_name: &str, span: Span) {
    let ty = infer_expr(env, arg);
    if is_unknown(&ty) || is_null(&ty) || is_never(&ty) {
        return;
    }
    let unwrapped = unwrap_nonnull(&ty);
    if !matches!(unwrapped, Type::Scalar(vt) if is_string_vt(vt)) {
        env.warn_at(
            WarningKind::FunctionArgMismatch,
            format!("{fn_name}() expects a string argument, got {ty:?}"),
            span,
        );
    }
}

fn check_arg_is_numeric(env: &mut TypeEnv<'_>, arg: &Expr, fn_name: &str, span: Span) {
    let ty = infer_expr(env, arg);
    if is_unknown(&ty) || is_null(&ty) || is_never(&ty) {
        return;
    }
    if !is_numeric(unwrap_nonnull(&ty)) {
        env.warn_at(
            WarningKind::FunctionArgMismatch,
            format!("{fn_name}() expects a numeric argument, got {ty:?}"),
            span,
        );
    }
}

/// Cypher-only function argument type checks.
#[cfg(feature = "cypher")]
fn check_cypher_function_args(env: &mut TypeEnv<'_>, name: &str, args: &[Expr], span: Span) {
    match name {
        "id" | "labels" if args.len() == 1 => {
            let ty = infer_expr(env, &args[0]);
            if !is_unknown(&ty) && !matches!(&ty, Type::Node(_)) {
                env.warn_at(
                    WarningKind::FunctionArgMismatch,
                    format!("{name}() expects a node argument, got {ty:?}"),
                    span,
                );
            }
        }
        "type" if args.len() == 1 => {
            let ty = infer_expr(env, &args[0]);
            if !is_unknown(&ty) && !matches!(&ty, Type::Edge(_)) {
                env.warn_at(
                    WarningKind::FunctionArgMismatch,
                    format!("type() expects an edge argument, got {ty:?}"),
                    span,
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::ValueType;
    use crate::type_check::schema::NoSchema;

    #[test]
    fn element_id_infers_non_null_bytes() {
        let env = TypeEnv::new(&NoSchema);
        let expr = Expr::new(ExprKind::ElementId(Box::new(Expr::new(
            ExprKind::Variable("n".to_owned()),
        ))));

        assert_eq!(
            infer_expr(&env, &expr),
            Type::NonNull(Box::new(Type::Scalar(ValueType::Bytes {
                max_length: None
            })))
        );
    }

    #[test]
    fn element_id_over_a_group_variable_infers_a_list() {
        // ELEMENT_ID over a quantified-path group variable (e.g. `-[e:CITES]->{1,3}`) binds
        // the whole hop trail: the runtime returns one element id per hop, so the declared
        // column type must be a list — the wire list otherwise fails every prepared-client
        // decoder that validates rows against the declared schema.
        let mut env = TypeEnv::new(&NoSchema);
        env.bind(
            "e".to_owned(),
            Type::TypedList(Box::new(Type::Edge(EdgeTypeInfo::from_label(None)))),
        );
        let expr = Expr::new(ExprKind::ElementId(Box::new(Expr::new(
            ExprKind::Variable("e".to_owned()),
        ))));

        assert_eq!(
            infer_expr(&env, &expr),
            Type::NonNull(Box::new(Type::TypedList(Box::new(Type::NonNull(
                Box::new(Type::Scalar(ValueType::Bytes { max_length: None }))
            )))))
        );
    }
}
