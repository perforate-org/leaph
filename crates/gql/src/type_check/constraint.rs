//! Constraint-based type checking (Phase B).
//!
//! Instead of emitting warnings inline during expression traversal, this module
//! collects **typed constraints** from the AST, assigns type variables to
//! sub-expressions, and solves them in a separate pass. This decouples inference
//! from validation and enables future cross-expression type propagation.

use crate::ast::*;
use crate::postgres::PostgresFunction;
use crate::token::Span;
use crate::types::LabelExpr;
use std::collections::BTreeMap;

use super::env::{TypeEnv, WarningKind};
use super::infer::{infer_expr, with_scale};
use super::types::*;

/// Which schema table an inline pattern property belongs to.
#[derive(Clone, Copy)]
enum PatternElementKind {
    Node,
    Edge,
}

// ── Type variable / constraint definitions ──

/// Opaque identifier for a type variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeVarId(pub usize);

/// A typed constraint extracted from the AST.
#[derive(Clone, Debug)]
pub enum TypedConstraint {
    /// Operands of an arithmetic operator must be compatible.
    Arithmetic {
        op: BinaryOp,
        left: TypeVarId,
        right: TypeVarId,
        span: Span,
    },
    /// Operands of a comparison must be comparable.
    Comparison {
        left: TypeVarId,
        right: TypeVarId,
        span: Span,
    },
    /// Expression must be boolean (WHERE / FILTER / HAVING context).
    MustBeBoolean { expr: TypeVarId, span: Span },
    /// IS NULL / IS NOT NULL on an expression.
    NullTest {
        expr: TypeVarId,
        negated: bool,
        span: Span,
    },
    /// Function call argument type constraint.
    FunctionCall {
        name: String,
        args: Vec<TypeVarId>,
        span: Span,
    },
}

/// The solved type table maps type variables to their inferred types.
#[derive(Debug)]
pub struct ConstraintSet {
    /// Type assigned to each type variable, indexed by `TypeVarId.0`.
    types: Vec<Type>,
    /// Accumulated constraints.
    constraints: Vec<TypedConstraint>,
    parameter_types: BTreeMap<String, Type>,
    /// What a parameter is reckoned with or cast to: no constraint, as a value of another type
    /// may do as well.
    likely_types: BTreeMap<String, Type>,
    /// The parameter that a variable of `LET` stands for.
    bound: BTreeMap<String, String>,
}

impl Default for ConstraintSet {
    fn default() -> Self {
        Self::new()
    }
}

/// `ty`, or a decimal of any scale for one of some: what a decimal is compared or reckoned with
/// may have more digits than it, and must not be rounded to those that it has.
fn any_scale(ty: Type) -> Type {
    with_scale(ty, None)
}

impl ConstraintSet {
    #[must_use]
    pub fn new() -> Self {
        Self {
            types: Vec::new(),
            constraints: Vec::new(),
            parameter_types: BTreeMap::new(),
            likely_types: BTreeMap::new(),
            bound: BTreeMap::new(),
        }
    }

    /// Allocate a new type variable with the given inferred type.
    pub fn alloc(&mut self, ty: Type) -> TypeVarId {
        let id = TypeVarId(self.types.len());
        self.types.push(ty);
        id
    }

    /// Get the resolved type for a type variable.
    #[must_use]
    pub fn get(&self, id: TypeVarId) -> &Type {
        &self.types[id.0]
    }

    /// Add a constraint.
    pub fn add(&mut self, constraint: TypedConstraint) {
        self.constraints.push(constraint);
    }

    /// Types inferred for value parameters from schema-aware expression constraints.
    #[must_use]
    pub fn parameter_types(&self) -> &BTreeMap<String, Type> {
        &self.parameter_types
    }

    /// [`Self::parameter_types`], and the likely types of the parameters that are not among them.
    pub(super) fn into_likely_types(self) -> BTreeMap<String, Type> {
        let mut types = self.likely_types;
        types.extend(self.parameter_types);
        types
    }

    /// Takes `ty` for the likely type of `expr` if that is a parameter.
    fn record_likely_type(&mut self, expr: &Expr, ty: Type) {
        if let Some(name) = parameter_name(expr) {
            self.likely_types.entry(name.to_owned()).or_insert(ty);
        }
    }

    /// Takes the types of `left` and `right`, which `op` reckons with, for likely ones of each
    /// other where they are numbers.
    fn record_operands(&mut self, env: &TypeEnv<'_>, left: &Expr, right: &Expr) {
        for (one, other) in [(left, right), (right, left)] {
            let ty = infer_expr(env, other);
            if is_numeric(unwrap_nonnull(&ty)) {
                self.record_likely_type(one, any_scale(unwrap_nonnull(&ty).clone()));
            }
        }
    }

    /// `count`, of a `LIMIT` or an `OFFSET`, is a whole number.
    fn collect_from_count(&mut self, env: &TypeEnv<'_>, count: &Expr) {
        self.collect_from_expr_constraints(env, count);
        if let Some(name) = parameter_name(count) {
            self.merge_parameter_type(name, count_type());
        }
    }

    /// What counts rows in `window` is a whole number, and what stands for a value that is not
    /// there is one like it.
    fn collect_from_window(&mut self, env: &TypeEnv<'_>, window: &WindowStatement) {
        window.for_each_expr(|expr| self.collect_from_expr_constraints(env, expr));
        for item in &window.items {
            match &item.function {
                WindowFunction::Ntile(count) | WindowFunction::NthValue { nth: count, .. } => {
                    self.collect_from_count(env, count);
                }
                WindowFunction::Lag {
                    value,
                    offset,
                    default,
                }
                | WindowFunction::Lead {
                    value,
                    offset,
                    default,
                } => {
                    if let Some(offset) = offset {
                        self.collect_from_count(env, offset);
                    }
                    if let Some(default) = default {
                        self.record_parameter_constraint(env, default, value);
                    }
                }
                WindowFunction::RowNumber
                | WindowFunction::Rank
                | WindowFunction::DenseRank
                | WindowFunction::PercentRank
                | WindowFunction::CumeDist
                | WindowFunction::FirstValue(_)
                | WindowFunction::LastValue(_)
                | WindowFunction::Aggregate(_) => {}
            }
            if item.frame.unit != FrameUnit::Range {
                item.frame
                    .for_each_expr(|count| self.collect_from_count(env, count));
            }
        }
    }

    /// A parameter that is the `value` of `property` has the type that `declared` gives that.
    fn collect_from_value(
        &mut self,
        env: &TypeEnv<'_>,
        declared: &[(String, ValueType, bool)],
        (property, value): (&str, &Expr),
    ) {
        self.collect_from_expr_constraints(env, value);
        let name = match &value.kind {
            ExprKind::Variable(variable) => self.bound.get(variable).map(String::as_str),
            _ => parameter_name(value),
        };
        let declared = declared.iter().find(|(name, _, _)| name == property);
        let (Some(name), Some((_, declared, not_null))) = (name.map(str::to_owned), declared)
        else {
            return;
        };
        let mut ty = Type::from_value_type(declared);
        if *not_null && !matches!(ty, Type::NonNull(_)) {
            ty = Type::NonNull(Box::new(ty));
        }
        self.merge_parameter_type(&name, ty);
    }

    pub(super) fn collect_from_insert(&mut self, env: &TypeEnv<'_>, insert: &InsertStatement) {
        for path in &insert.patterns {
            self.collect_from_insert_path(env, path);
        }
    }

    fn collect_from_insert_path(&mut self, env: &TypeEnv<'_>, path: &InsertPathPattern) {
        for element in &path.elements {
            let (declared, properties) = match element {
                InsertElement::Node(node) => (
                    env.schema.node_property_types(&node.labels),
                    &node.properties,
                ),
                InsertElement::Edge(edge) => {
                    let label = edge.labels.first();
                    let declared = label.map(|label| env.schema.edge_property_types(label));
                    (declared.unwrap_or_default(), &edge.properties)
                }
            };
            for setting in properties {
                self.collect_from_value(env, &declared, (&setting.name, &setting.value));
            }
        }
    }

    pub(super) fn collect_from_set_items(&mut self, env: &TypeEnv<'_>, items: &[SetItem]) {
        for item in items {
            match item {
                SetItem::Property {
                    variable,
                    property,
                    value,
                    ..
                } => {
                    let mut declared = env.declared_properties(variable);
                    // Those of a label that it is given beside them.
                    let given = items.iter().filter_map(|item| match item {
                        SetItem::Label {
                            variable: to,
                            label,
                            ..
                        } if to == variable => Some(label.clone()),
                        _ => None,
                    });
                    declared.extend(env.schema.node_property_types(&given.collect::<Vec<_>>()));
                    self.collect_from_value(env, &declared, (property, value));
                }
                SetItem::AllProperties { value, .. } => {
                    self.collect_from_expr_constraints(env, value);
                }
                SetItem::Label { .. } => {}
            }
        }
    }

    fn record_parameter_constraint(&mut self, env: &TypeEnv<'_>, left: &Expr, right: &Expr) {
        let Some((name, other)) =
            parameter_and_other(left, right).or_else(|| parameter_and_other(right, left))
        else {
            return;
        };
        let ty = infer_expr(env, other);
        if is_unknown(&ty) || is_null(&ty) || is_never(&ty) {
            return;
        }
        self.merge_parameter_type(name, any_scale(ty));
    }

    /// A parameter that is the `list` whose each element, `variable`, `predicate` compares with
    /// something is a list of what that is.
    #[cfg(feature = "cypher")]
    fn collect_from_each(
        &mut self,
        env: &TypeEnv<'_>,
        (variable, list): (&str, &Expr),
        predicate: &Expr,
    ) {
        let ExprKind::Compare { left, right, .. } = &predicate.kind else {
            return;
        };
        let is_each =
            |expr: &Expr| matches!(&expr.kind, ExprKind::Variable(name) if name == variable);
        let other = match (is_each(left), is_each(right)) {
            (false, true) => left,
            (true, false) => right,
            (true, true) | (false, false) => return,
        };
        self.collect_from_expr_constraints(env, other);
        if let Type::TypedList(each) = infer_expr(env, list) {
            self.record_likely_type(other, any_scale(*each));
        }
        let ty = infer_expr(env, other);
        let element = unwrap_nonnull(&ty);
        if let Some(name) = parameter_name(list)
            && !(is_unknown(element) || is_null(element) || is_never(element))
        {
            self.merge_parameter_type(name, Type::TypedList(Box::new(any_scale(element.clone()))));
        }
    }

    /// Record one parameter type, widening to a union when a second constraint disagrees.
    fn merge_parameter_type(&mut self, name: &str, ty: Type) {
        self.parameter_types
            .entry(name.to_owned())
            .and_modify(|existing| {
                if *existing == ty {
                    return;
                }
                if any_scale(existing.clone()) == any_scale(ty.clone()) {
                    *existing = any_scale(ty.clone());
                } else {
                    let mut types = flatten_union(existing)
                        .into_iter()
                        .cloned()
                        .collect::<Vec<_>>();
                    types.extend(flatten_union(&ty).into_iter().cloned());
                    *existing = Type::Union(types);
                }
            })
            .or_insert(ty);
    }

    /// Collect constraints from a composite query expression, where `env` has what is bound
    /// around it.
    pub(crate) fn collect_from_composite_query(
        &mut self,
        env: &TypeEnv<'_>,
        cq: &CompositeQueryExpr,
    ) {
        let branches = cq.rest.iter().map(|(_, branch)| branch);
        for branch in std::iter::once(&cq.left).chain(branches) {
            // What a branch binds is seen in it alone.
            let mut inner = env.fork();
            super::check_linear_query(&mut inner, branch);
            self.collect_from_linear_query(&inner, branch);
        }
    }

    fn collect_from_linear_query(&mut self, env: &TypeEnv<'_>, lq: &LinearQueryStatement) {
        for part in &lq.parts {
            self.collect_from_simple_query(env, part);
        }
        if let Some(ref result) = lq.result {
            self.collect_from_result(env, result);
        }
    }

    fn collect_from_simple_query(&mut self, env: &TypeEnv<'_>, sq: &SimpleQueryStatement) {
        match sq {
            SimpleQueryStatement::Match(m) => {
                self.collect_from_graph_pattern(env, &m.pattern);
                if let Some(ref where_expr) = m.pattern.where_clause {
                    self.collect_from_expr_constraints(env, where_expr);
                    let id = self.alloc(infer_expr(env, where_expr));
                    self.add(TypedConstraint::MustBeBoolean {
                        expr: id,
                        span: where_expr.span,
                    });
                }
            }
            SimpleQueryStatement::Filter(f) => {
                self.collect_from_expr_constraints(env, &f.condition);
                let id = self.alloc(infer_expr(env, &f.condition));
                self.add(TypedConstraint::MustBeBoolean {
                    expr: id,
                    span: f.condition.span,
                });
            }
            SimpleQueryStatement::Let(l) => {
                for binding in &l.bindings {
                    self.collect_from_expr_constraints(env, &binding.value);
                    if let Some(name) = parameter_name(&binding.value) {
                        self.bound.insert(binding.variable.clone(), name.to_owned());
                    }
                }
            }
            SimpleQueryStatement::For(f) => {
                self.collect_from_expr_constraints(env, &f.list);
            }
            #[cfg(feature = "gleaph")]
            SimpleQueryStatement::Search(s) => {
                for operand in s.operands() {
                    self.collect_from_expr_constraints(env, operand);
                }
                if let Some(filter) = s.provider.filter() {
                    self.collect_from_expr_constraints(env, filter);
                    let id = self.alloc(infer_expr(env, filter));
                    self.add(TypedConstraint::MustBeBoolean {
                        expr: id,
                        span: filter.span,
                    });
                }
            }
            SimpleQueryStatement::InlineProcedureCall(ipc) => {
                let inner = super::inline_procedure_body_type_env(env, &ipc.scope);
                self.collect_from_composite_query(&inner, &ipc.body);
            }
            SimpleQueryStatement::Fixpoint(fixpoint) => {
                self.collect_from_composite_query(env, &fixpoint.first);
                let (_, step) = super::fixpoint_step_type_env(env, fixpoint);
                self.collect_from_composite_query(&step, &fixpoint.step);
            }
            SimpleQueryStatement::Aside(aside) => {
                self.collect_from_composite_query(env, &aside.body);
            }
            SimpleQueryStatement::Window(window) => self.collect_from_window(env, window),
            SimpleQueryStatement::Focused {
                body: Some(body), ..
            } => self.collect_from_simple_query(env, body),
            SimpleQueryStatement::Limit(limit) => self.collect_from_count(env, &limit.count),
            SimpleQueryStatement::Offset(offset) => self.collect_from_count(env, &offset.count),
            SimpleQueryStatement::Insert(insert) => self.collect_from_insert(env, insert),
            SimpleQueryStatement::Set(set) => self.collect_from_set_items(env, &set.items),
            #[cfg(feature = "cypher")]
            SimpleQueryStatement::Merge(merge) => {
                self.collect_from_insert_path(env, &merge.pattern);
                self.collect_from_set_items(env, &merge.on_match);
                self.collect_from_set_items(env, &merge.on_create);
                if let Some(filter) = merge.filter() {
                    self.collect_from_expr_constraints(env, filter);
                }
            }
            _ => {}
        }
    }

    /// Walk a graph pattern for constraints an expression-only walk misses: inline property
    /// values and element-level `WHERE` clauses.
    fn collect_from_graph_pattern(&mut self, env: &TypeEnv<'_>, pattern: &GraphPattern) {
        for path in &pattern.paths {
            self.collect_from_path_pattern(env, path);
        }
    }

    fn collect_from_path_pattern(&mut self, env: &TypeEnv<'_>, path: &PathPattern) {
        self.collect_from_path_expr(env, &path.expr);
        for extension in &path.extensions {
            self.collect_from_expr_constraints(env, &extension.expr);
        }
    }

    fn collect_from_path_expr(&mut self, env: &TypeEnv<'_>, expr: &PathPatternExpr) {
        match expr {
            PathPatternExpr::Term(term) => self.collect_from_path_term(env, term),
            PathPatternExpr::MultisetAlternation(terms) | PathPatternExpr::PatternUnion(terms) => {
                for term in terms {
                    self.collect_from_path_term(env, term);
                }
            }
        }
    }

    fn collect_from_path_term(&mut self, env: &TypeEnv<'_>, term: &PathTerm) {
        for factor in &term.factors {
            self.collect_from_path_primary(env, &factor.primary);
        }
    }

    fn collect_from_path_primary(&mut self, env: &TypeEnv<'_>, primary: &PathPrimary) {
        match primary {
            PathPrimary::Node(node) => {
                self.collect_from_inline_properties(
                    env,
                    node.label.as_ref(),
                    &node.properties,
                    PatternElementKind::Node,
                );
                if let Some(clause) = node.where_clause.as_deref() {
                    self.collect_from_element_where(env, clause);
                }
            }
            PathPrimary::Edge(edge) => {
                self.collect_from_inline_properties(
                    env,
                    edge.label.as_ref(),
                    &edge.properties,
                    PatternElementKind::Edge,
                );
                if let Some(clause) = edge.where_clause.as_deref() {
                    self.collect_from_element_where(env, clause);
                }
            }
            PathPrimary::Parenthesized {
                expr, where_clause, ..
            } => {
                self.collect_from_path_expr(env, expr);
                if let Some(clause) = where_clause.as_deref() {
                    self.collect_from_element_where(env, clause);
                }
            }
            // A simplified path carries labels only: no property maps and no `WHERE` clause, so it
            // contributes no parameter constraints.
            PathPrimary::Simplified(_) => {}
        }
    }

    fn collect_from_element_where(&mut self, env: &TypeEnv<'_>, clause: &Expr) {
        self.collect_from_expr_constraints(env, clause);
        let id = self.alloc(infer_expr(env, clause));
        self.add(TypedConstraint::MustBeBoolean {
            expr: id,
            span: clause.span,
        });
    }

    /// Collect constraints from inline pattern property values.
    ///
    /// `MATCH (g:Genre {name: $genre})` binds `$genre` to the declared property type exactly like
    /// `WHERE g.name = $genre` does. Before this walk, an inline property was the one place a
    /// parameter could appear without entering `parameter_types`, so the prepared manifest omitted
    /// those parameters and routing could never extract the slot.
    fn collect_from_inline_properties(
        &mut self,
        env: &TypeEnv<'_>,
        label: Option<&LabelExpr>,
        properties: &[PropertySetting],
        element: PatternElementKind,
    ) {
        if properties.is_empty() {
            return;
        }
        let label_names = super::pattern::extract_label_names(label);
        let declared = match element {
            PatternElementKind::Node => env.schema.node_property_types(&label_names),
            PatternElementKind::Edge => label_names
                .first()
                .map(|name| env.schema.edge_property_types(name))
                .unwrap_or_default(),
        };
        for setting in properties {
            self.collect_from_value(env, &declared, (&setting.name, &setting.value));
        }
    }

    fn collect_from_result(&mut self, env: &TypeEnv<'_>, result: &ResultStatement) {
        match result {
            ResultStatement::Return(ret) => {
                if let ReturnBody::Items {
                    items,
                    having,
                    limit,
                    offset,
                    ..
                } = &ret.body
                {
                    for item in items {
                        self.collect_from_expr_constraints(env, &item.expr);
                    }
                    if let Some(h) = having {
                        self.collect_from_expr_constraints(env, h);
                        let id = self.alloc(infer_expr(env, h));
                        self.add(TypedConstraint::MustBeBoolean {
                            expr: id,
                            span: h.span,
                        });
                    }
                    let limit = limit.as_ref().map(|limit| &limit.count);
                    let offset = offset.as_ref().map(|offset| &offset.count);
                    for count in limit.into_iter().chain(offset) {
                        self.collect_from_count(env, count);
                    }
                }
            }
            ResultStatement::Select(sel) => {
                if let SelectBody::Items {
                    items,
                    having,
                    limit,
                    offset,
                    ..
                } = &sel.body
                {
                    for item in items {
                        self.collect_from_expr_constraints(env, &item.expr);
                    }
                    if let Some(h) = having {
                        self.collect_from_expr_constraints(env, h);
                        let id = self.alloc(infer_expr(env, h));
                        self.add(TypedConstraint::MustBeBoolean {
                            expr: id,
                            span: h.span,
                        });
                    }
                    let limit = limit.as_ref().map(|limit| &limit.count);
                    let offset = offset.as_ref().map(|offset| &offset.count);
                    for count in limit.into_iter().chain(offset) {
                        self.collect_from_count(env, count);
                    }
                }
            }
            ResultStatement::Finish => {}
        }
    }

    /// As [`Self::collect_from_expr_constraints`], of `left op right`.
    fn collect_from_arithmetic(
        &mut self,
        env: &TypeEnv<'_>,
        left: &Expr,
        op: BinaryOp,
        right: &Expr,
    ) {
        self.collect_from_expr_constraints(env, left);
        self.collect_from_expr_constraints(env, right);
        self.record_operands(env, left, right);
        let lt = self.alloc(infer_expr(env, left));
        let rt = self.alloc(infer_expr(env, right));
        self.add(TypedConstraint::Arithmetic {
            op,
            left: lt,
            right: rt,
            span: left.span,
        });
    }

    /// Recursively collect constraints from an expression tree.
    fn collect_from_expr_constraints(&mut self, env: &TypeEnv<'_>, expr: &Expr) {
        match &expr.kind {
            ExprKind::BinaryOp { op, left, right } => {
                self.collect_from_arithmetic(env, left, *op, right);
            }
            ExprKind::Compare { left, right, .. } => {
                self.collect_from_expr_constraints(env, left);
                self.collect_from_expr_constraints(env, right);
                self.record_parameter_constraint(env, left, right);
                let lt = self.alloc(infer_expr(env, left));
                let rt = self.alloc(infer_expr(env, right));
                self.add(TypedConstraint::Comparison {
                    left: lt,
                    right: rt,
                    span: left.span,
                });
            }
            ExprKind::IsNull(inner) => {
                self.collect_from_expr_constraints(env, inner);
                let id = self.alloc(infer_expr(env, inner));
                self.add(TypedConstraint::NullTest {
                    expr: id,
                    negated: false,
                    span: inner.span,
                });
            }
            ExprKind::IsNotNull(inner) => {
                self.collect_from_expr_constraints(env, inner);
                let id = self.alloc(infer_expr(env, inner));
                self.add(TypedConstraint::NullTest {
                    expr: id,
                    negated: true,
                    span: inner.span,
                });
            }
            ExprKind::FunctionCall { name, args, .. } => {
                if let ([name], [left, right]) = (name.parts.as_slice(), args.as_slice())
                    && PostgresFunction::named(&name.to_ascii_lowercase())
                        == Some(PostgresFunction::Quotient)
                {
                    self.collect_from_arithmetic(env, left, BinaryOp::Div, right);
                    return;
                }
                for arg in args {
                    self.collect_from_expr_constraints(env, arg);
                }
                let arg_ids: Vec<TypeVarId> = args
                    .iter()
                    .map(|a| self.alloc(infer_expr(env, a)))
                    .collect();
                let fn_name = name.parts.first().cloned().unwrap_or_default();
                self.add(TypedConstraint::FunctionCall {
                    name: fn_name,
                    args: arg_ids,
                    span: expr.span,
                });
            }
            ExprKind::Aggregate {
                expr: arg,
                expr2,
                filter,
                ..
            } => {
                if let Some(e) = arg {
                    self.collect_from_expr_constraints(env, e);
                }
                if let Some(e) = expr2 {
                    self.collect_from_expr_constraints(env, e);
                }
                if let Some(f) = filter {
                    let id = self.alloc(infer_expr(env, f));
                    self.add(TypedConstraint::MustBeBoolean {
                        expr: id,
                        span: f.span,
                    });
                }
            }
            ExprKind::And(l, r) | ExprKind::Or(l, r) | ExprKind::Xor(l, r) => {
                self.collect_from_expr_constraints(env, l);
                self.collect_from_expr_constraints(env, r);
            }
            ExprKind::Not(inner) => self.collect_from_expr_constraints(env, inner),
            ExprKind::CaseSimple {
                operand,
                when_clauses,
                else_clause,
            } => {
                self.collect_from_expr_constraints(env, operand);
                for wc in when_clauses {
                    self.collect_from_expr_constraints(env, &wc.condition);
                    self.collect_from_expr_constraints(env, &wc.result);
                }
                if let Some(e) = else_clause {
                    self.collect_from_expr_constraints(env, e);
                }
            }
            ExprKind::CaseSearched {
                when_clauses,
                else_clause,
            } => {
                for wc in when_clauses {
                    self.collect_from_expr_constraints(env, &wc.condition);
                    let id = self.alloc(infer_expr(env, &wc.condition));
                    self.add(TypedConstraint::MustBeBoolean {
                        expr: id,
                        span: wc.condition.span,
                    });
                    self.collect_from_expr_constraints(env, &wc.result);
                }
                if let Some(e) = else_clause {
                    self.collect_from_expr_constraints(env, e);
                }
            }
            ExprKind::Coalesce(exprs) => {
                for e in exprs {
                    self.collect_from_expr_constraints(env, e);
                }
            }
            ExprKind::UnaryOp { expr: inner, .. } => {
                self.collect_from_expr_constraints(env, inner);
                // UnaryOp type checking handled in Phase A.
            }
            ExprKind::StringPredicate {
                expr: target,
                pattern,
                escape,
                ..
            } => {
                self.collect_from_expr_constraints(env, target);
                self.collect_from_expr_constraints(env, pattern);
                self.record_parameter_constraint(env, target, pattern);
                self.record_parameter_constraint(env, pattern, target);
                if let Some(escape) = escape {
                    self.collect_from_expr_constraints(env, escape);
                    self.record_parameter_constraint(env, escape, target);
                }
            }
            ExprKind::InList { expr, list, .. } => {
                self.collect_from_expr_constraints(env, expr);
                for one in list {
                    self.collect_from_expr_constraints(env, one);
                    self.record_parameter_constraint(env, expr, one);
                }
            }
            ExprKind::Concat(l, r) | ExprKind::NullIf(l, r) => {
                self.collect_from_expr_constraints(env, l);
                self.collect_from_expr_constraints(env, r);
            }
            ExprKind::Cast {
                expr: inner,
                target,
            } => {
                self.collect_from_expr_constraints(env, inner);
                self.record_likely_type(inner, Type::from_value_type(target));
            }
            ExprKind::PropertyAccess { expr: inner, .. }
            | ExprKind::Paren(inner)
            | ExprKind::IsLabeled { expr: inner, .. }
            | ExprKind::IsTyped { expr: inner, .. }
            | ExprKind::IsDirected { expr: inner, .. }
            | ExprKind::IsNormalized { expr: inner, .. }
            | ExprKind::PropertyExists { expr: inner, .. }
            | ExprKind::IsTruth { expr: inner, .. } => {
                self.collect_from_expr_constraints(env, inner);
            }
            ExprKind::IsSourceOf { node, edge, .. } | ExprKind::IsDestOf { node, edge, .. } => {
                self.collect_from_expr_constraints(env, node);
                self.collect_from_expr_constraints(env, edge);
            }
            ExprKind::ListLiteral(elems) | ExprKind::ListConstructor { items: elems, .. } => {
                for e in elems {
                    self.collect_from_expr_constraints(env, e);
                }
            }
            ExprKind::RecordLiteral(fields) | ExprKind::RecordConstructor(fields) => {
                for (_, v) in fields {
                    self.collect_from_expr_constraints(env, v);
                }
            }
            ExprKind::LetIn {
                bindings,
                expr: body,
            } => {
                for b in bindings {
                    self.collect_from_expr_constraints(env, &b.value);
                }
                self.collect_from_expr_constraints(env, body);
            }
            ExprKind::AllDifferent(exprs) | ExprKind::Same(exprs) => {
                for e in exprs {
                    self.collect_from_expr_constraints(env, e);
                }
            }
            #[cfg(feature = "cypher")]
            ExprKind::ListPredicate {
                variable,
                list,
                predicate,
                ..
            } => {
                self.collect_from_expr_constraints(env, list);
                self.collect_from_each(env, (variable, list), predicate);
            }
            ExprKind::ExistsSubquery(cq) | ExprKind::ValueSubquery(cq) => {
                self.collect_from_composite_query(env, cq);
            }
            _ => {
                // Leaf nodes: Literal, Variable, Parameter, etc.
            }
        }
    }

    /// Solve all collected constraints and emit warnings into `env`.
    pub(crate) fn solve(&self, env: &mut TypeEnv<'_>) {
        for (idx, constraint) in self.constraints.iter().enumerate() {
            match constraint {
                TypedConstraint::Arithmetic {
                    op,
                    left,
                    right,
                    span,
                } => {
                    let lt = self.get(*left);
                    let rt = self.get(*right);
                    if is_unknown(lt)
                        || is_unknown(rt)
                        || is_null(lt)
                        || is_null(rt)
                        || is_never(lt)
                        || is_never(rt)
                    {
                        continue;
                    }
                    let lefts = flatten_union(lt);
                    let rights = flatten_union(rt);
                    let ok = match op {
                        BinaryOp::Add => lefts
                            .iter()
                            .any(|l| rights.iter().any(|r| types_addable(l, r))),
                        BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => lefts.iter().any(|l| {
                            rights
                                .iter()
                                .any(|r| types_arithmetic(l, r, *op == BinaryOp::Sub))
                        }),
                    };
                    if !ok {
                        env.warn_at_with_provenance(
                            WarningKind::BinaryOpMismatch,
                            format!(
                                "[phase-b] operator {op} applied to incompatible types: {lt:?} and {rt:?}"
                            ),
                            *span,
                            super::env::WarningProvenance::Constraint(idx),
                        );
                    }
                }
                TypedConstraint::Comparison { left, right, span } => {
                    let lt = self.get(*left);
                    let rt = self.get(*right);
                    if is_unknown(lt)
                        || is_unknown(rt)
                        || is_null(lt)
                        || is_null(rt)
                        || is_never(lt)
                        || is_never(rt)
                    {
                        continue;
                    }
                    let lefts = flatten_union(lt);
                    let rights = flatten_union(rt);
                    if !lefts
                        .iter()
                        .any(|l| rights.iter().any(|r| types_comparable(l, r)))
                    {
                        env.warn_at_with_provenance(
                            WarningKind::ComparisonMismatch,
                            format!(
                                "[phase-b] comparison between incompatible types: {lt:?} and {rt:?}"
                            ),
                            *span,
                            super::env::WarningProvenance::Constraint(idx),
                        );
                    }
                }
                TypedConstraint::MustBeBoolean { expr, span } => {
                    let ty = self.get(*expr);
                    let unwrapped = unwrap_nonnull(ty);
                    if is_never(unwrapped) || is_unknown(unwrapped) || is_null(unwrapped) {
                        continue;
                    }
                    match unwrapped {
                        Type::Scalar(ValueType::Bool { .. }) => {}
                        Type::Scalar(vt) => {
                            env.warn_at_with_provenance(
                                WarningKind::NonBooleanCondition,
                                format!("[phase-b] condition has type {vt:?}, expected Bool"),
                                *span,
                                super::env::WarningProvenance::Constraint(idx),
                            );
                        }
                        _ => {}
                    }
                }
                TypedConstraint::NullTest {
                    expr,
                    negated,
                    span,
                } => {
                    let ty = self.get(*expr);
                    if matches!(ty, Type::NonNull(_)) {
                        env.warn_at_with_provenance(
                            WarningKind::NullCheckOnNonNull,
                            if *negated {
                                "[phase-b] IS NOT NULL on a NOT NULL property (always true)".into()
                            } else {
                                "[phase-b] IS NULL on a NOT NULL property (always false)".into()
                            },
                            *span,
                            super::env::WarningProvenance::Constraint(idx),
                        );
                    }
                }
                #[cfg_attr(
                    not(feature = "cypher"),
                    expect(unused_variables, reason = "only the Cypher checks read the call")
                )]
                TypedConstraint::FunctionCall { name, args, span } => {
                    // GQL standard: no argument-type constraints for generic FunctionCall.
                    // Cypher-only checks below.
                    #[cfg(feature = "cypher")]
                    {
                        let lower = name.to_ascii_lowercase();
                        match lower.as_str() {
                            "id" | "labels" if args.len() == 1 => {
                                let ty = self.get(args[0]);
                                if !is_unknown(ty) && !matches!(ty, Type::Node(_)) {
                                    env.warn_at_with_provenance(
                                        WarningKind::FunctionArgMismatch,
                                        format!(
                                            "[phase-b] {lower}() expects a node argument, got {ty:?}"
                                        ),
                                        *span,
                                        super::env::WarningProvenance::Constraint(idx),
                                    );
                                }
                            }
                            "type" if args.len() == 1 => {
                                let ty = self.get(args[0]);
                                if !is_unknown(ty) && !matches!(ty, Type::Edge(_)) {
                                    env.warn_at_with_provenance(
                                        WarningKind::FunctionArgMismatch,
                                        format!(
                                            "[phase-b] type() expects an edge argument, got {ty:?}"
                                        ),
                                        *span,
                                        super::env::WarningProvenance::Constraint(idx),
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}

/// The type of how many rows there are to be.
fn count_type() -> Type {
    Type::Scalar(ValueType::Int64 {
        keyword: Keyword::new("INT64"),
    })
}

/// The canonical parameter name of an expression (`$x` and `($x)` both answer `x`).
fn parameter_name(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Parameter(name) => Some(name.trim_start_matches('$')),
        ExprKind::Paren(inner) => parameter_name(inner),
        _ => None,
    }
}

fn parameter_and_other<'a>(parameter: &'a Expr, other: &'a Expr) -> Option<(&'a str, &'a Expr)> {
    parameter_name(parameter).map(|name| (name, other))
}
