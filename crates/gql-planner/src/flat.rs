//! Graph patterns whose paths are nodes and edges by turns.
//!
//! A path may be written with parts in parentheses, with two nodes side by side, which are one, or
//! with none between two edges (ISO/IEC 39075:2024 16.7). The rest of the planner sees it as one
//! list of nodes and what is between each two: an edge, or a part that is repeated.

use std::borrow::Cow;

use leaph_gql::ast::{
    Expr, ExprKind, GraphPattern, NodePattern, PathFactor, PathMode, PathPattern, PathPatternExpr,
    PathPatternPrefix, PathPrimary, PathTerm,
};
use leaph_gql::types::LabelExpr;

use crate::plain::anywhere;
use crate::planner::PlannerError;

/// `pattern` with each path so, and with what its parts in parentheses ask among what it asks.
pub(crate) fn opened(
    pattern: Cow<'_, GraphPattern>,
) -> Result<Cow<'_, GraphPattern>, PlannerError> {
    if pattern.paths.iter().all(is_open) {
        return Ok(pattern);
    }
    let mut pattern = pattern.into_owned();
    let mut asked = Vec::new();
    for path in &mut pattern.paths {
        let mut conditions = Vec::new();
        if let PathPatternExpr::Term(term) = &mut path.expr {
            open(term, &mut conditions)?;
        }
        // A search chooses among the paths that meet what they ask themselves, so that stays with
        // the path. All of it is known at the last node.
        if matches!(path.prefix, Some(PathPatternPrefix::Search(_)))
            && let PathPatternExpr::Term(term) = &mut path.expr
            && let Some(PathPrimary::Node(last)) =
                term.factors.last_mut().map(|last| &mut last.primary)
        {
            let own = last.where_clause.take().map(|own| *own);
            let asked = own.into_iter().chain(conditions.drain(..));
            last.where_clause = asked.reduce(and).map(Box::new);
        }
        asked.append(&mut conditions);
    }
    let conditions = pattern.where_clause.take().into_iter().chain(asked);
    pattern.where_clause = conditions.reduce(and);
    Ok(Cow::Owned(pattern))
}

fn unsupported(what: &str) -> PlannerError {
    PlannerError::UnsupportedPattern(what.into())
}

/// Whether `path` is so as it is written.
fn is_open(path: &PathPattern) -> bool {
    let PathPatternExpr::Term(term) = &path.expr else {
        return true;
    };
    let mut factors = term.factors.iter();
    factors.next().is_some_and(is_node)
        && std::iter::from_fn(|| factors.next().map(|between| (between, factors.next())))
            .all(|(between, node)| is_way(between) && node.is_some_and(is_node))
}

const fn is_node(factor: &PathFactor) -> bool {
    matches!(factor.primary, PathPrimary::Node(_))
}

const fn is_way(factor: &PathFactor) -> bool {
    matches!(
        factor.primary,
        PathPrimary::Edge(_) | PathPrimary::Simplified(_)
    )
}

/// Makes `term` so, and adds what its parts ask to `asked`.
fn open(term: &mut PathTerm, asked: &mut Vec<Expr>) -> Result<(), PlannerError> {
    let mut factors = vec![anywhere()];
    join(&mut factors, std::mem::take(&mut term.factors), asked)?;
    if factors.last().is_some_and(|last| !is_node(last)) {
        factors.push(anywhere());
    }
    term.factors = factors;
    Ok(())
}

/// Has `path` go on along `factors`.
fn join(
    path: &mut Vec<PathFactor>,
    factors: Vec<PathFactor>,
    asked: &mut Vec<Expr>,
) -> Result<(), PlannerError> {
    for mut factor in factors {
        let is_repeated = factor.quantifier.is_some();
        match &mut factor.primary {
            PathPrimary::Node(node) => {
                if let Some(PathFactor {
                    primary: PathPrimary::Node(last),
                    ..
                }) = path.last_mut()
                {
                    meet(last, node)?;
                    continue;
                }
            }
            PathPrimary::Edge(_) | PathPrimary::Simplified(_) => {}
            PathPrimary::Parenthesized {
                variable,
                mode,
                expr,
                where_clause,
                ..
            } => {
                if variable.is_some() {
                    return Err(unsupported(
                        "a variable for a part of a path is not implemented",
                    ));
                }
                if mode.is_some_and(|mode| mode != PathMode::Walk) {
                    return Err(unsupported(
                        "a path mode for a part of a path is not implemented",
                    ));
                }
                let PathPatternExpr::Term(within) = &mut **expr else {
                    return Err(unsupported(
                        "alternatives for a part of a path are not implemented",
                    ));
                };
                if is_repeated {
                    let mut conditions = Vec::new();
                    open(within, &mut conditions)?;
                    let condition = where_clause.take().map(|condition| *condition);
                    let conditions = conditions.into_iter().chain(condition);
                    *where_clause = conditions.reduce(and).map(Box::new);
                } else {
                    let within = std::mem::take(&mut within.factors);
                    asked.extend(where_clause.take().map(|condition| *condition));
                    join(path, within, asked)?;
                    continue;
                }
            }
        }
        if !is_node(&factor) && !path.last().is_some_and(is_node) {
            path.push(anywhere());
        }
        path.push(factor);
    }
    Ok(())
}

/// Has `node` also ask what `other`, which is the same one, asks.
fn meet(node: &mut NodePattern, other: &mut NodePattern) -> Result<(), PlannerError> {
    let name = other.variable.take();
    if node.variable.is_some() && name.is_some() && node.variable != name {
        return Err(unsupported(
            "two variables for one node of a path are not implemented",
        ));
    }
    node.variable = node.variable.take().or(name);
    let labels = [node.label.take(), other.label.take()]
        .into_iter()
        .flatten();
    node.label = labels.reduce(|one, other| LabelExpr::And(Box::new(one), Box::new(other)));
    node.is_or_colon = node.is_or_colon.take().or_else(|| other.is_or_colon.take());
    node.properties.append(&mut other.properties);
    let conditions = [node.where_clause.take(), other.where_clause.take()];
    let conditions = conditions.into_iter().flatten().map(|condition| *condition);
    node.where_clause = conditions.reduce(and).map(Box::new);
    Ok(())
}

fn and(one: Expr, other: Expr) -> Expr {
    Expr::new(ExprKind::And(Box::new(one), Box::new(other)))
}
