//! Statements that say what others do, as those.
//!
//! - `VALUE x = 1` before a query is `LET x = 1` at its start.
//! - `SELECT … FROM CURRENT_GRAPH MATCH …` is `MATCH … RETURN …`, as ISO/IEC 39075:2024 14.12
//!   defines it.
//! - `MATCH p = (a)-[e]->(b)` is `MATCH (a)-[e]->(b) LET p = PATH[a, e, b]`.
//! - `USE CURRENT_GRAPH`, `ALL PATHS` and `WALK` say what is so without them.

use std::borrow::Cow;

use leaph_gql::ast::{
    EdgePattern, Expr, ExprKind, FilterStatement, InlineProcedureCall, InlineProcedureScope,
    LetBinding, LetStatement, LinearQueryStatement, NodePattern, ObjectName, PathFactor, PathMode,
    PathPattern, PathPatternExpr, PathPatternPrefix, PathPrimary, PathTerm,
    ProcedureBindingDefinition, ProcedureBindingInitializer, ProcedureBindingKind, ResultStatement,
    ReturnBody, ReturnStatement, SearchPrefix, SelectBody, SelectQuerySpecification, SelectSource,
    SelectStatement, SimpleQueryStatement,
};
use leaph_gql::token::Span;

/// `query`, without what others can say.
pub(crate) fn plain(query: &LinearQueryStatement) -> Cow<'_, LinearQueryStatement> {
    let is_plain = query.prefix_bindings.is_empty()
        && !matches!(query.result, Some(ResultStatement::Select(_)))
        && !query.parts.iter().any(is_focused);
    if is_plain {
        return Cow::Borrowed(query);
    }
    let mut query = query.clone();
    query.parts = query.parts.into_iter().filter_map(unfocused).collect();
    let_bindings(&mut query);
    if let Some(ResultStatement::Select(select)) = &query.result
        && let Some((parts, returned)) = returning(select)
    {
        query.parts.extend(parts);
        query.result = Some(ResultStatement::Return(Box::new(returned)));
    }
    Cow::Owned(query)
}

/// Takes off `path` what says that all of its walks are matched, as they are without it.
pub(crate) fn unrestrict(path: &mut PathPattern) {
    let mode = match &path.prefix {
        Some(PathPatternPrefix::Search(SearchPrefix::All { mode, .. })) => *mode,
        Some(PathPatternPrefix::Mode { mode, .. }) => Some(*mode),
        Some(PathPatternPrefix::Search(_)) | None => return,
    };
    let mode = mode.filter(|mode| *mode != PathMode::Walk);
    path.prefix = mode.map(|mode| PathPatternPrefix::Mode {
        mode,
        path_keyword: None,
    });
}

/// Binds no variable to `path`, if what that is can be said by its nodes and edges: the variable
/// and that. Those that have no name get one by `named`.
pub(crate) fn unnamed(path: &mut PathPattern, named: impl FnMut() -> String) -> Option<LetBinding> {
    let is_one_hop = matches!(&path.expr, PathPatternExpr::Term(term) if is_one_hop(term));
    if is_one_hop {
        return None;
    }
    path_of(path, named)
}

/// The same, also where a plan can give what the path is itself.
pub(crate) fn path_of(
    path: &mut PathPattern,
    mut named: impl FnMut() -> String,
) -> Option<LetBinding> {
    let PathPatternExpr::Term(term) = &mut path.expr else {
        return None;
    };
    let is_searched = matches!(path.prefix, Some(PathPatternPrefix::Search(_)));
    if path.variable.is_none() || is_searched || !path.extensions.is_empty() {
        return None;
    }
    if !term.factors.iter().all(is_told) {
        return None;
    }
    if !matches!(term.factors.first()?.primary, PathPrimary::Node(_)) {
        term.factors.insert(0, anywhere());
    }
    let variable = path.variable.take()?;
    let elements = term.factors.iter_mut().filter_map(|factor| {
        let name = if let PathPrimary::Node(node) = &mut factor.primary {
            &mut node.variable
        } else {
            &mut edge_of(factor)?.variable
        };
        let name = name.get_or_insert_with(&mut named).clone();
        Some(Expr::new(ExprKind::Variable(name)))
    });
    let elements = elements.collect();
    Some(LetBinding {
        span: path.span,
        variable,
        value: Expr::new(ExprKind::PathConstructor { elements }),
    })
}

/// Has each name of a part of `path` that may be missing (`?`) stand for that and not for the list
/// of those that there are, as it does for all that is repeated.
#[cfg(feature = "cypher")]
pub(crate) fn at_most_one(path: &PathPattern) -> Vec<LetBinding> {
    let PathPatternExpr::Term(term) = &path.expr else {
        return Vec::new();
    };
    let is_questioned = |factor: &&PathFactor| {
        matches!(
            factor.quantifier,
            Some(leaph_gql::ast::PathQuantifier::Optional)
        )
    };
    let names = term
        .factors
        .iter()
        .filter(is_questioned)
        .flat_map(|factor| {
            let alone = PathTerm {
                span: factor.span,
                factors: vec![factor.clone()],
            };
            crate::variable_refs::path_bound_names(&PathPattern {
                variable: None,
                expr: PathPatternExpr::Term(alone),
                ..path.clone()
            })
        });
    let bindings = names.map(|name| LetBinding {
        span: path.span,
        value: Expr::new(ExprKind::ListIndex {
            list: Box::new(Expr::var(&name)),
            index: Box::new(Expr::new(ExprKind::Literal(leaph_gql::Value::Int64(0)))),
        }),
        variable: name,
    });
    bindings.collect()
}

/// The same; nothing says it.
#[cfg(not(feature = "cypher"))]
pub(crate) const fn at_most_one(_path: &PathPattern) -> Vec<LetBinding> {
    Vec::new()
}

/// Whether `term` is a repeated edge between two nodes, whose path a plan gives itself.
fn is_one_hop(term: &PathTerm) -> bool {
    let [_, edge, _] = term.factors.as_slice() else {
        return false;
    };
    edge.quantifier.is_some()
}

/// Whether `factor` is an edge that is not repeated.
fn is_one_edge(factor: &PathFactor) -> bool {
    matches!(factor.primary, PathPrimary::Edge(_)) && factor.quantifier.is_none()
}

/// The edge that `factor` is or repeats.
fn edge_of(factor: &mut PathFactor) -> Option<&mut EdgePattern> {
    match &mut factor.primary {
        PathPrimary::Edge(edge) => Some(edge),
        PathPrimary::Parenthesized { expr, .. } => match &mut **expr {
            PathPatternExpr::Term(term) => term.factors.iter_mut().find_map(edge_of),
            PathPatternExpr::MultisetAlternation(_) | PathPatternExpr::PatternUnion(_) => None,
        },
        PathPrimary::Node(_) | PathPrimary::Simplified(_) => None,
    }
}

/// Whether a variable can stand for all that `factor` matches.
fn is_told(factor: &PathFactor) -> bool {
    match (&factor.primary, &factor.quantifier) {
        (PathPrimary::Node(_), quantifier) => quantifier.is_none(),
        (PathPrimary::Edge(_), _) => true,
        (PathPrimary::Parenthesized { expr, .. }, Some(_)) => {
            matches!(&**expr, PathPatternExpr::Term(term) if matches!(term.factors.as_slice(), [_, one, _] if is_one_edge(one)))
        }
        (PathPrimary::Parenthesized { .. } | PathPrimary::Simplified(_), _) => false,
    }
}

/// `()`.
pub(crate) const fn anywhere() -> PathFactor {
    PathFactor {
        span: Span::DUMMY,
        primary: PathPrimary::Node(NodePattern {
            span: Span::DUMMY,
            variable: None,
            is_or_colon: None,
            label: None,
            properties: Vec::new(),
            where_clause: None,
        }),
        quantifier: None,
    }
}

/// Whether `graph` is the one that a query is of without saying so.
pub(crate) fn is_current(graph: &ObjectName) -> bool {
    let [name] = graph.parts.as_slice() else {
        return false;
    };
    name == "CURRENT_GRAPH" || name == "CURRENT_PROPERTY_GRAPH"
}

/// Whether `part` says that it is of the current graph.
fn is_focused(part: &SimpleQueryStatement) -> bool {
    matches!(part, SimpleQueryStatement::Focused { graph, .. } if is_current(graph))
}

/// `part` without saying that it is of the current graph.
fn unfocused(part: SimpleQueryStatement) -> Option<SimpleQueryStatement> {
    match part {
        SimpleQueryStatement::Focused { graph, body } if is_current(&graph) => body.map(|it| *it),
        other => Some(other),
    }
}

/// Binds what comes before `query` by its first statements, unless the query returns all that is
/// bound: that is none of it.
fn let_bindings(query: &mut LinearQueryStatement) {
    let returns_all = match &query.result {
        Some(ResultStatement::Return(returned)) => matches!(returned.body, ReturnBody::Star),
        Some(ResultStatement::Select(select)) => matches!(select.body, SelectBody::Star { .. }),
        Some(ResultStatement::Finish) | None => false,
    };
    let bound: Option<Vec<_>> = query.prefix_bindings.iter().map(let_binding).collect();
    if let Some(mut parts) = bound
        && !returns_all
    {
        parts.append(&mut query.parts);
        query.parts = parts;
        query.prefix_bindings.clear();
    }
}

/// `LET` of what `binding` binds, if that is a value of any type.
fn let_binding(binding: &ProcedureBindingDefinition) -> Option<SimpleQueryStatement> {
    let ProcedureBindingInitializer::Expr(value) = &binding.initializer else {
        return None;
    };
    if binding.kind != ProcedureBindingKind::Value || binding.type_annotation.is_some() {
        return None;
    }
    Some(SimpleQueryStatement::Let(LetStatement {
        span: binding.span,
        bindings: vec![LetBinding {
            span: binding.span,
            variable: binding.variable.clone(),
            value: value.clone(),
        }],
    }))
}

/// The statements of the source of `select`, and what is returned of its rows; `None` where the
/// source is another graph.
fn returning(select: &SelectStatement) -> Option<(Vec<SimpleQueryStatement>, ReturnStatement)> {
    let mut parts = match &select.source {
        None => Vec::new(),
        Some(SelectSource::GraphMatchList(matches)) => {
            let matches = matches.iter().map(|one| {
                let matched = SimpleQueryStatement::Match(one.match_statement.clone());
                is_current(&one.graph).then_some(matched)
            });
            matches.collect::<Option<Vec<_>>>()?
        }
        Some(SelectSource::QuerySpecification(query)) => {
            let query = match query {
                SelectQuerySpecification::Nested(query) => query,
                SelectQuerySpecification::GraphNested { graph, query } if is_current(graph) => {
                    query
                }
                SelectQuerySpecification::GraphNested { .. } => return None,
            };
            vec![SimpleQueryStatement::InlineProcedureCall(
                InlineProcedureCall {
                    span: select.span,
                    optional: false,
                    use_graph: None,
                    scope: InlineProcedureScope::ImplicitAll,
                    body: query.clone(),
                },
            )]
        }
    };
    let condition = select.where_clause.as_ref();
    parts.extend(condition.map(|condition| {
        SimpleQueryStatement::Filter(FilterStatement {
            span: Span::DUMMY,
            where_keyword: true,
            condition: condition.clone(),
        })
    }));
    let SelectBody::Items {
        items,
        group_by,
        having,
        order_by,
        limit,
        offset,
    } = select.body.clone()
    else {
        return None;
    };
    let body = ReturnBody::Items {
        items,
        group_by,
        having,
        order_by,
        limit,
        offset,
    };
    let returned = ReturnStatement {
        span: select.span,
        set_quantifier: select.set_quantifier,
        body,
    };
    Some((parts, returned))
}
