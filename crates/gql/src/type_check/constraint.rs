//! Constraint-based type checking (Phase B).
//!
//! Instead of emitting warnings inline during expression traversal, this module
//! collects **typed constraints** from the AST, assigns type variables to
//! sub-expressions, and solves them in a separate pass. This decouples inference
//! from validation and enables future cross-expression type propagation.

use crate::ast::*;
use crate::postgres::{PostgresFunction, PostgresResult};
use crate::token::Span;
use crate::types::LabelExpr;
use std::collections::BTreeMap;

use super::env::{TypeEnv, WarningKind};
use super::infer::{infer_expr, postgres_result, with_scale};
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
        // A value that is compared with one of a column has as many digits as it has, and one
        // that is compared with numbers of several types is a number.
        let types = types.into_iter();
        types
            .map(|(name, of)| (name, imprecise(settled(of))))
            .collect()
    }

    /// Takes `ty` for the likely type of `expr` if that is a parameter.
    fn record_likely_type(&mut self, expr: &Expr, ty: Type) {
        if let Some(name) = parameter_name(expr) {
            self.likely_types.entry(name.to_owned()).or_insert(ty);
        }
    }

    /// Takes for the likely type of `left` and of `right` the one that `op` reckons with beside the
    /// other, which is a number or a time.
    fn record_operands(&mut self, env: &TypeEnv<'_>, left: &Expr, op: BinaryOp, right: &Expr) {
        for (one, other) in [(left, right), (right, left)] {
            if let Some(ty) = operand_beside(unwrap_nonnull(&settled(infer_expr(env, other))), op) {
                self.record_likely_type(one, ty);
            }
        }
    }

    /// Takes the type of the first of `all` that has one for the likely type of the others, all of
    /// which are of one type.
    fn record_alike<'e>(&mut self, env: &TypeEnv<'_>, all: impl IntoIterator<Item = &'e Expr>) {
        let all: Vec<_> = all.into_iter().collect();
        if all.iter().all(|expr| parameter_name(expr).is_none()) {
            return;
        }
        let mut types = all.iter().map(|expr| settled(infer_expr(env, expr)));
        let Some(ty) = types.find(is_told) else {
            return;
        };
        for expr in all {
            self.record_likely_type(expr, any_scale(unwrap_nonnull(&ty).clone()));
        }
    }

    /// Takes for the likely type of each of `args` what `function` has at its place.
    fn record_arguments(&mut self, env: &TypeEnv<'_>, function: PostgresFunction, args: &[Expr]) {
        for (place, arg) in args.iter().enumerate() {
            if parameter_name(arg).is_none() {
                continue;
            }
            match function.argument(place, args.len()) {
                None => {}
                Some(PostgresResult::Common) => self.record_alike(env, args),
                Some(PostgresResult::Element) => {
                    let mut types = args.iter().map(|arg| infer_expr(env, arg));
                    let entry = types.find_map(|ty| match strip_nonnull(ty) {
                        Type::TypedList(entry) => Some(*entry),
                        _ => None,
                    });
                    if let Some(entry) = entry.filter(is_told) {
                        self.record_likely_type(arg, any_scale(strip_nonnull(entry)));
                    }
                }
                Some(own) => self.record_likely_type(arg, postgres_result(own, env, &[])),
            }
        }
    }

    /// `expr` is only good as a truth value.
    fn collect_from_condition(&mut self, env: &TypeEnv<'_>, expr: &Expr) {
        self.collect_from_expr_constraints(env, expr);
        let truth = postgres_result(PostgresResult::Truth, env, &[]);
        self.record_likely_type(expr, truth);
        let id = self.alloc(infer_expr(env, expr));
        self.add(TypedConstraint::MustBeBoolean {
            expr: id,
            span: expr.span,
        });
    }

    /// `expr` is one of the truth values that `AND`, `OR`, `XOR` and `NOT` are of.
    fn collect_from_truth(&mut self, env: &TypeEnv<'_>, expr: &Expr) {
        self.collect_from_expr_constraints(env, expr);
        let truth = postgres_result(PostgresResult::Truth, env, &[]);
        self.record_likely_type(expr, truth);
    }

    /// `expr` is a number of which a function of floats is.
    fn collect_from_number(&mut self, env: &TypeEnv<'_>, expr: &Expr) {
        self.collect_from_expr_constraints(env, expr);
        let float = postgres_result(PostgresResult::Float, env, &[]);
        self.record_likely_type(expr, float);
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
        for (one, other) in [(left, right), (right, left)] {
            let Some(name) = parameter_name(one) else {
                continue;
            };
            let ty = settled(infer_expr(env, other));
            if !(is_unknown(&ty) || is_null(&ty) || is_never(&ty)) {
                self.merge_parameter_type(name, any_scale(ty));
            }
        }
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
        if let ExprKind::And(left, right) | ExprKind::Or(left, right) = &predicate.kind {
            self.collect_from_each(env, (variable, list), left);
            self.collect_from_each(env, (variable, list), right);
            return;
        }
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
        if let Type::TypedList(each) = strip_nonnull(infer_expr(env, list)) {
            self.record_likely_type(other, any_scale(strip_nonnull(*each)));
        }
        let ty = settled(infer_expr(env, other));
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
                    self.collect_from_condition(env, where_expr);
                }
            }
            SimpleQueryStatement::Filter(f) => {
                self.collect_from_condition(env, &f.condition);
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
                    self.collect_from_condition(env, filter);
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
            SimpleQueryStatement::OrderBy(by) => self.collect_from_order(env, Some(by)),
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
        self.collect_from_condition(env, clause);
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
                    group_by,
                    having,
                    order_by,
                    limit,
                    offset,
                } = &ret.body
                {
                    self.collect_from_each_expr(env, items.iter().map(|item| &item.expr));
                    self.collect_from_groups(env, group_by.as_ref(), having.as_ref());
                    self.collect_from_order(env, order_by.as_ref());
                    self.collect_from_counts(env, limit.as_ref(), offset.as_ref());
                }
            }
            ResultStatement::Select(sel) => {
                if let SelectBody::Items {
                    items,
                    group_by,
                    having,
                    order_by,
                    limit,
                    offset,
                } = &sel.body
                {
                    self.collect_from_each_expr(env, items.iter().map(|item| &item.expr));
                    self.collect_from_groups(env, group_by.as_ref(), having.as_ref());
                    self.collect_from_order(env, order_by.as_ref());
                    self.collect_from_counts(env, limit.as_ref(), offset.as_ref());
                }
            }
            ResultStatement::Finish => {}
        }
    }

    fn collect_from_each_expr<'e>(
        &mut self,
        env: &TypeEnv<'_>,
        all: impl IntoIterator<Item = &'e Expr>,
    ) {
        for expr in all {
            self.collect_from_expr_constraints(env, expr);
        }
    }

    fn collect_from_groups(
        &mut self,
        env: &TypeEnv<'_>,
        by: Option<&GroupByClause>,
        having: Option<&Expr>,
    ) {
        self.collect_from_each_expr(env, by.into_iter().flat_map(|by| &by.items));
        if let Some(having) = having {
            self.collect_from_condition(env, having);
        }
    }

    fn collect_from_order(&mut self, env: &TypeEnv<'_>, by: Option<&OrderByClause>) {
        let items = by.into_iter().flat_map(|by| &by.items);
        self.collect_from_each_expr(env, items.map(|item| &item.expr));
    }

    fn collect_from_counts(
        &mut self,
        env: &TypeEnv<'_>,
        limit: Option<&LimitClause>,
        offset: Option<&OffsetClause>,
    ) {
        let limit = limit.map(|limit| &limit.count);
        let offset = offset.map(|offset| &offset.count);
        for count in limit.into_iter().chain(offset) {
            self.collect_from_count(env, count);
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
        self.record_operands(env, left, op, right);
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
                if let [name] = name.parts.as_slice()
                    && let Some(function) = PostgresFunction::named(name)
                {
                    self.record_arguments(env, function, args);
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
                    self.collect_from_condition(env, f);
                }
            }
            ExprKind::And(l, r) | ExprKind::Or(l, r) | ExprKind::Xor(l, r) => {
                self.collect_from_truth(env, l);
                self.collect_from_truth(env, r);
            }
            ExprKind::Not(inner) => self.collect_from_truth(env, inner),
            ExprKind::CaseSimple {
                operand,
                when_clauses,
                else_clause,
            } => {
                self.collect_from_expr_constraints(env, operand);
                for wc in when_clauses {
                    self.collect_from_expr_constraints(env, &wc.condition);
                }
                let tried = when_clauses.iter().map(|wc| &wc.condition);
                self.record_alike(env, std::iter::once(&**operand).chain(tried));
                self.collect_from_results(env, when_clauses, else_clause.as_deref());
            }
            ExprKind::CaseSearched {
                when_clauses,
                else_clause,
            } => {
                for wc in when_clauses {
                    self.collect_from_condition(env, &wc.condition);
                }
                self.collect_from_results(env, when_clauses, else_clause.as_deref());
            }
            // UnaryOp type checking handled in Phase A.
            ExprKind::UnaryOp { expr: inner, .. }
            | ExprKind::Abs(inner)
            | ExprKind::Floor(inner)
            | ExprKind::Ceil(inner)
            | ExprKind::Sqrt(inner)
            | ExprKind::Exp(inner)
            | ExprKind::Ln(inner)
            | ExprKind::Log10(inner)
            | ExprKind::Sin(inner)
            | ExprKind::Cos(inner)
            | ExprKind::Tan(inner)
            | ExprKind::Asin(inner)
            | ExprKind::Acos(inner)
            | ExprKind::Atan(inner)
            | ExprKind::Degrees(inner)
            | ExprKind::Radians(inner)
            | ExprKind::Cot(inner)
            | ExprKind::Sinh(inner)
            | ExprKind::Cosh(inner)
            | ExprKind::Tanh(inner) => self.collect_from_number(env, inner),
            ExprKind::Mod(l, r) | ExprKind::Log(l, r) | ExprKind::Power(l, r) => {
                self.collect_from_expr_constraints(env, l);
                self.collect_from_expr_constraints(env, r);
                self.record_alike(env, [&**l, &**r]);
            }
            ExprKind::Left(text, count) | ExprKind::Right(text, count) => {
                self.collect_from_expr_constraints(env, text);
                self.collect_from_count(env, count);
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
                }
                if let Some(name) = parameter_name(expr) {
                    let types = list.iter().map(|one| settled(infer_expr(env, one)));
                    if let Some(ty) = widest(types) {
                        self.merge_parameter_type(name, any_scale(ty));
                    }
                } else {
                    for one in list {
                        self.record_parameter_constraint(env, expr, one);
                    }
                }
            }
            ExprKind::NullIf(l, r) => {
                self.collect_from_expr_constraints(env, l);
                self.collect_from_expr_constraints(env, r);
                self.record_alike(env, [&**l, &**r]);
            }
            ExprKind::Cast {
                expr: inner,
                target,
            } => {
                self.collect_from_expr_constraints(env, inner);
                self.record_likely_type(inner, Type::from_value_type(target));
            }
            ExprKind::IsTruth { expr: inner, .. } => self.collect_from_truth(env, inner),
            ExprKind::Coalesce(elems)
            | ExprKind::ListLiteral(elems)
            | ExprKind::ListConstructor { items: elems, .. } => {
                for e in elems {
                    self.collect_from_expr_constraints(env, e);
                }
                self.record_alike(env, elems);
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
            _ => for_each_immediate_child_expr(expr, |child| {
                self.collect_from_expr_constraints(env, child);
            }),
        }
    }

    /// The results of `whens` and `otherwise`, which a `CASE` gives one of, are of one type.
    fn collect_from_results(
        &mut self,
        env: &TypeEnv<'_>,
        whens: &[WhenClause],
        otherwise: Option<&Expr>,
    ) {
        let results = || whens.iter().map(|wc| &wc.result).chain(otherwise);
        for result in results() {
            self.collect_from_expr_constraints(env, result);
        }
        self.record_alike(env, results());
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

/// Whether `ty` tells what a value is.
fn is_told(ty: &Type) -> bool {
    let ty = unwrap_nonnull(ty);
    !(is_unknown(ty) || is_null(ty) || is_never(ty) || matches!(ty, Type::Union(_)))
}

/// The first of `types` that tells what a value is or, of numbers, the one that they all are.
fn widest(types: impl IntoIterator<Item = Type>) -> Option<Type> {
    let told = types.into_iter().filter(is_told).map(strip_nonnull);
    told.reduce(|widest, ty| match (&widest, &ty) {
        (Type::Scalar(one), Type::Scalar(other)) => {
            numeric_promotion(one, other).map_or(widest, Type::Scalar)
        }
        _ => widest,
    })
}

/// `ty`, or of numbers of several types, as a `COALESCE` has them, the one that they all are.
fn settled(ty: Type) -> Type {
    match unwrap_nonnull(&ty) {
        Type::Union(types) if types.iter().all(|ty| is_numeric(unwrap_nonnull(ty))) => {
            widest(types.iter().cloned()).unwrap_or(ty)
        }
        _ => ty,
    }
}

/// The type of what `op` reckons with beside one of the type `other`: the same, but a span of time
/// is added to a time, and times a number.
fn operand_beside(other: &Type, op: BinaryOp) -> Option<Type> {
    let float = || {
        Type::Scalar(ValueType::Float64 {
            keyword: Keyword::new("FLOAT64"),
        })
    };
    match (other, op) {
        (other, _) if is_numeric(other) => Some(any_scale(other.clone())),
        (Type::Scalar(ValueType::Duration), BinaryOp::Mul | BinaryOp::Div) => Some(float()),
        (Type::Scalar(ValueType::Date), _) => None,
        (Type::Scalar(other), BinaryOp::Add) if is_temporal_vt(other) => {
            Some(Type::Scalar(ValueType::Duration))
        }
        (Type::Scalar(ValueType::Duration), BinaryOp::Add | BinaryOp::Sub) => {
            Some(Type::Scalar(ValueType::Duration))
        }
        (Type::Scalar(own), BinaryOp::Sub) if is_temporal_vt(own) => Some(other.clone()),
        _ => None,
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
