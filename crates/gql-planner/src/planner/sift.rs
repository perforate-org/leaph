//! Moves conditions into the calls that bind what they read.
//!
//! `CALL { MATCH (p:Person) RETURN p.team AS team } FILTER team = 'x'` reads every person and lets
//! go of all but a few. What SQL's subqueries in `FROM` and `WITH` become is such a call, too. The
//! condition says the same of `p.team` within the call, where a match can look for it.
//!
//! A condition goes past a statement only where that changes neither which rows there are in the
//! end nor what is told of them. One that can fail, as a division can, is not made to run on rows
//! that something before it let go.

use std::borrow::Cow;
use std::collections::BTreeSet;

use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, FilterStatement, GraphPattern, InlineProcedureCall,
    LetStatement, LinearQueryStatement, MatchStatement, PathPatternExpr, PathPatternPrefix,
    PathPrimary, ResultStatement, ReturnBody, ReturnItem, SelectQuerySpecification, SelectSource,
    SelectStatement, SetOp, SimpleQueryStatement,
};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::match_plan::{flatten_conjunction, grouping_keys};
use crate::expr_alias::map_immediate_children_expr;
use crate::expr_children::for_each_immediate_child_expr;
use crate::pushdown::collect_variables_ref;
use crate::variable_refs::graph_pattern_bound_names;

/// `query` with what its `FILTER` statements ask of the rows of a call asked within the call, and
/// what the `WHERE` of its `SELECT` asks of the query that it selects from within that one.
pub(super) fn sifted(query: &LinearQueryStatement) -> Cow<'_, LinearQueryStatement> {
    let is_call = |part: &_| matches!(part, SimpleQueryStatement::InlineProcedureCall(_));
    let mut after = query.parts.iter().skip_while(|part| !is_call(part));
    let is_filtered = after.any(|part| matches!(part, SimpleQueryStatement::Filter(_)));
    let is_selected = matches!(&query.result, Some(ResultStatement::Select(select))
        if select.where_clause.is_some()
            && matches!(select.source, Some(SelectSource::QuerySpecification(_))));
    if !is_filtered && !is_selected {
        return Cow::Borrowed(query);
    }
    let mut sifted = query.clone();
    if let Some(ResultStatement::Select(select)) = &mut sifted.result {
        sift_select(select);
    }
    let mut parts = Vec::with_capacity(query.parts.len());
    for part in std::mem::take(&mut sifted.parts) {
        if let SimpleQueryStatement::Filter(filter) = part {
            let left = left_of(filter, &mut parts);
            parts.extend(left.map(SimpleQueryStatement::Filter));
        } else {
            parts.push(part);
        }
    }
    sifted.parts = parts;
    Cow::Owned(sifted)
}

/// Asks what `select` asks of the query that it selects from within that query.
fn sift_select(select: &mut SelectStatement) {
    let Some(SelectSource::QuerySpecification(from)) = &mut select.source else {
        return;
    };
    let (SelectQuerySpecification::Nested(query)
    | SelectQuerySpecification::GraphNested { query, .. }) = from;
    let terms = select.where_clause.take().into_iter();
    let terms = terms.flat_map(|condition| flatten_conjunction(&condition));
    select.where_clause = left_of_terms(terms, |term| {
        let body = term.into_body(query);
        body.map(|body| **query = body).is_some()
    });
}

/// What is left of `filter`, which stands after `parts`, once the calls among them have the
/// conditions that they can have.
fn left_of(filter: FilterStatement, parts: &mut [SimpleQueryStatement]) -> Option<FilterStatement> {
    let terms = flatten_conjunction(&filter.condition).into_iter();
    let condition = left_of_terms(terms, |term| term.into_call(parts))?;
    Some(FilterStatement {
        condition,
        ..filter
    })
}

/// Those of `terms` that `sink` finds no place for, or that may rely on one of those.
fn left_of_terms(
    terms: impl Iterator<Item = Expr>,
    mut sink: impl FnMut(Term) -> bool,
) -> Option<Expr> {
    let mut left: Vec<Expr> = Vec::new();
    for term in terms {
        // One that can fail may rely on those before it.
        let relies = !left.is_empty() && !cannot_fail(&term);
        if relies || !Term::of(term.clone()).is_some_and(&mut sink) {
            left.push(term);
        }
    }
    left.into_iter().reduce(both)
}

/// One condition on its way towards what binds the variables that it reads.
struct Term {
    condition: Expr,
    reads: BTreeSet<String>,
}

/// Whether a condition can go past a statement.
enum Way {
    /// It says the same before the statement as after it.
    Free,
    /// It can go no further.
    Shut,
}

impl Way {
    const fn free_if(is_free: bool) -> Self {
        if is_free { Self::Free } else { Self::Shut }
    }
}

impl Term {
    /// `condition`, if it may move at all and reads a variable.
    fn of(condition: Expr) -> Option<Self> {
        if !is_movable(&condition) {
            return None;
        }
        let mut reads = BTreeSet::new();
        collect_variables_ref(&condition, &mut |name| {
            reads.insert(name.to_owned());
        });
        (!reads.is_empty()).then_some(Self { condition, reads })
    }

    fn reads_any(&self, bound: &BTreeSet<String>) -> bool {
        !self.reads.is_disjoint(bound)
    }

    /// Goes from after `parts` into the body of the call among them that binds what it reads.
    ///
    /// Nothing is changed where it cannot.
    fn into_call(mut self, parts: &mut [SimpleQueryStatement]) -> bool {
        for part in parts.iter_mut().rev() {
            if let SimpleQueryStatement::InlineProcedureCall(call) = part
                && !call.optional
                && self.reads_any(&returned(&call.body).unwrap_or_default())
            {
                let body = self.into_body(&call.body);
                return body.map(|body| *call.body = body).is_some();
            }
            if matches!(self.past(part), Way::Shut) {
                return false;
            }
        }
        false
    }

    /// Whether it says the same before `part` as after it, once it is what this makes of it.
    fn past(&mut self, part: &SimpleQueryStatement) -> Way {
        match part {
            SimpleQueryStatement::Filter(_) => Way::free_if(cannot_fail(&self.condition)),
            SimpleQueryStatement::Match(of) => {
                let is_bound = self.reads_any(&graph_pattern_bound_names(&of.pattern));
                Way::free_if(!is_bound && (of.optional || cannot_fail(&self.condition)))
            }
            SimpleQueryStatement::Let(bound) => self.past_let(bound),
            SimpleQueryStatement::For(each) => {
                let ordinality = each.ordinality.as_ref().map(|of| &of.variable);
                let is_bound = |name| self.reads.contains(name);
                let is_free = !is_bound(&each.variable) && !ordinality.is_some_and(is_bound);
                Way::free_if(is_free && cannot_fail(&self.condition))
            }
            SimpleQueryStatement::OrderBy(_) => Way::Free,
            SimpleQueryStatement::Window(window) => {
                Way::free_if(is_made_of(&self.condition, &window.partition_by))
            }
            SimpleQueryStatement::InlineProcedureCall(call) => self.past_call(call),
            _ => Way::Shut,
        }
    }

    /// Reads the values that `bound` gives in place of its variables.
    fn past_let(&mut self, bound: &LetStatement) -> Way {
        let mut condition = self.condition.clone();
        for binding in bound.bindings.iter().rev() {
            condition = replaced(&condition, &|name| {
                (binding.variable == name).then_some(&binding.value)
            });
        }
        let Some(before) = Self::of(condition) else {
            return Way::Shut;
        };
        *self = before;
        Way::Free
    }

    fn past_call(&self, call: &InlineProcedureCall) -> Way {
        // Fewer rows would make fewer changes.
        let is_known = !changes(&call.body);
        let is_bound = returned(&call.body).is_none_or(|bound| self.reads_any(&bound));
        Way::free_if(is_known && !is_bound && (call.optional || cannot_fail(&self.condition)))
    }

    /// `body` with the condition, which reads what `body` returns, in each of its queries.
    fn into_body(self, body: &CompositeQueryExpr) -> Option<CompositeQueryExpr> {
        let can_go = |(op, _): &(SetOp, _)| match op {
            SetOp::Union | SetOp::UnionAll | SetOp::UnionDistinct => true,
            // Some of the rows are not returned.
            SetOp::Except
            | SetOp::ExceptAll
            | SetOp::ExceptDistinct
            | SetOp::Intersect
            | SetOp::IntersectAll
            | SetOp::IntersectDistinct => cannot_fail(&self.condition),
            // The rows after it are there only while there are none before it.
            SetOp::Otherwise => false,
        };
        if !body.rest.iter().all(can_go) {
            return None;
        }
        let mut sifted = body.clone();
        let columns = columns(&body.left)?;
        self.asked_of(&mut sifted.left)?;
        for (_, query) in &mut sifted.rest {
            // A column is the same one by its place and by its name.
            let own = self::columns(query)?;
            let is_same = |name: &String| {
                let place = |columns: &[Option<String>]| {
                    let mut names = columns.iter();
                    names.position(|column| column.as_ref() == Some(name))
                };
                place(&columns) == place(&own)
            };
            if !self.reads.iter().all(is_same) {
                return None;
            }
            self.asked_of(query)?;
        }
        Some(sifted)
    }

    /// Puts the condition, which reads what `query` returns, before its result.
    fn asked_of(&self, query: &mut LinearQueryStatement) -> Option<()> {
        let Some(ResultStatement::Return(result)) = &query.result else {
            return None;
        };
        let ReturnBody::Items {
            items,
            group_by,
            limit: None,
            offset: None,
            having,
            ..
        } = &result.body
        else {
            return None;
        };
        let column = |name: &str| {
            let mut items = items.iter();
            items.find(|item| column_of(item) == Some(name))
        };
        if !self.reads.iter().all(|name| column(name).is_some()) {
            return None;
        }
        let within = replaced(&self.condition, &|name| column(name).map(|item| &item.expr));
        if having.is_some() && !cannot_fail(&within) {
            return None;
        }
        if let Some(group_by) = group_by {
            // It is of whole groups where every grouping has the keys that it is made of.
            let is_in_all = |place: usize| {
                let place = u32::try_from(place).ok();
                let mut sets = group_by.sets.iter();
                sets.all(|set| place.is_some_and(|place| set.items.contains(&place)))
            };
            let keys = grouping_keys(items, &group_by.items).into_iter();
            let kept = keys.enumerate().filter(|(place, _)| is_in_all(*place));
            let keys: Vec<Expr> = kept.map(|(_, key)| key).collect();
            if !is_made_of(&within, &keys) {
                return None;
            }
        } else if having.is_some() || items.iter().any(|item| has_aggregate(&item.expr)) {
            return None;
        }
        Self::of(within)?.into_parts(&mut query.parts);
        Some(())
    }

    /// Goes from the end of `parts` to right after what binds a variable that it reads, or into it
    /// if that is a match.
    fn into_parts(mut self, parts: &mut Vec<SimpleQueryStatement>) {
        let end = parts.len();
        for place in (0..end).rev() {
            let Some((part, before)) = parts.get_mut(..=place).and_then(<[_]>::split_last_mut)
            else {
                continue;
            };
            if self.is_known_before(part, before) {
                continue;
            }
            if let SimpleQueryStatement::Match(of) = part
                && self.is_asked_by(of)
            {
                let before = of.pattern.where_clause.take().into_iter();
                of.pattern.where_clause = before.chain([self.condition]).reduce(both);
                return;
            }
            if matches!(self.past(part), Way::Shut) {
                // Those that got there before it were written before it.
                let is_filter = |part: &&_| matches!(part, SimpleQueryStatement::Filter(_));
                let after = place.saturating_add(1);
                let filters = parts.iter().skip(after).take_while(is_filter).count();
                parts.insert(after.saturating_add(filters), self.into_filter());
                return;
            }
        }
        // Nothing here binds them: they are there from the start.
        parts.insert(end, self.into_filter());
    }

    /// Whether `part` is a match that says again what it reads, which is all of the matches of
    /// `before`, and can be asked of those.
    fn is_known_before(
        &self,
        part: &SimpleQueryStatement,
        before: &[SimpleQueryStatement],
    ) -> bool {
        let SimpleQueryStatement::Match(again) = part else {
            return false;
        };
        let bound = before.iter().filter_map(|part| match part {
            SimpleQueryStatement::Match(of) if !of.optional => Some(&of.pattern),
            _ => None,
        });
        let bound: BTreeSet<String> = bound.flat_map(graph_pattern_bound_names).collect();
        self.reads.is_subset(&bound) && (again.optional || cannot_fail(&self.condition))
    }

    /// Whether the condition can stand in the `WHERE` of `of`, which binds some that it reads.
    fn is_asked_by(&self, of: &MatchStatement) -> bool {
        let bound = graph_pattern_bound_names(&of.pattern);
        let elements = elements(&of.pattern);
        let is_element = |name: &String| !bound.contains(name) || elements.contains(name.as_str());
        !of.optional
            && of.pattern.keep.is_none()
            && self.reads_any(&bound)
            && self.reads.iter().all(is_element)
            && cannot_fail(&self.condition)
    }

    fn into_filter(self) -> SimpleQueryStatement {
        SimpleQueryStatement::Filter(FilterStatement {
            span: Span::DUMMY,
            where_keyword: false,
            condition: self.condition,
        })
    }
}

fn both(left: Expr, right: Expr) -> Expr {
    Expr::new(ExprKind::And(Box::new(left), Box::new(right)))
}

/// The variables of `pattern` that are one vertex or one edge in every match of it, of paths that
/// are not chosen among others.
fn elements(pattern: &GraphPattern) -> BTreeSet<&str> {
    let mut elements = BTreeSet::new();
    for path in &pattern.paths {
        let is_chosen = matches!(path.prefix, Some(PathPatternPrefix::Search(_)));
        let PathPatternExpr::Term(term) = &path.expr else {
            continue;
        };
        if is_chosen || !path.extensions.is_empty() {
            continue;
        }
        let one = term.factors.iter().filter(|part| part.quantifier.is_none());
        elements.extend(one.filter_map(|part| match &part.primary {
            PathPrimary::Node(node) => node.variable.as_deref(),
            PathPrimary::Edge(edge) => edge.variable.as_deref(),
            PathPrimary::Parenthesized { .. } | PathPrimary::Simplified(_) => None,
        }));
    }
    elements
}

/// The name of the column that `item` is, if it has one that a statement can read.
fn column_of(item: &ReturnItem) -> Option<&str> {
    match (&item.alias, &item.expr.kind) {
        (Some(alias), _) => Some(alias),
        (None, ExprKind::Variable(name)) => Some(name),
        (None, _) => None,
    }
}

/// The names of the columns that `query` returns, or `None` where it does not list them.
fn columns(query: &LinearQueryStatement) -> Option<Vec<Option<String>>> {
    let Some(ResultStatement::Return(result)) = &query.result else {
        return None;
    };
    let ReturnBody::Items { items, .. } = &result.body else {
        return None;
    };
    let names = items.iter().map(column_of);
    Some(names.map(|name| name.map(str::to_owned)).collect())
}

/// The variables that a call of `body` binds, or `None` where that cannot be told of it.
fn returned(body: &CompositeQueryExpr) -> Option<BTreeSet<String>> {
    Some(columns(&body.left)?.into_iter().flatten().collect())
}

/// Whether `body` changes the graph, or may.
fn changes(body: &CompositeQueryExpr) -> bool {
    let rest = body.rest.iter().map(|(_, query)| query);
    std::iter::once(&body.left)
        .chain(rest)
        .flat_map(|query| &query.parts)
        .any(|part| match part {
            SimpleQueryStatement::InlineProcedureCall(call) => changes(&call.body),
            SimpleQueryStatement::Aside(_)
            | SimpleQueryStatement::CallProcedure(_)
            | SimpleQueryStatement::Focused { .. } => true,
            other => other.is_data_modification(),
        })
}

/// `expr` with what `value` has for a variable in its place. No [movable](is_movable) expression
/// binds a variable of its own.
fn replaced<'a>(expr: &Expr, value: &impl Fn(&str) -> Option<&'a Expr>) -> Expr {
    if let ExprKind::Variable(name) = &expr.kind {
        return value(name).unwrap_or(expr).clone();
    }
    map_immediate_children_expr(expr, |child| replaced(child, value))
}

/// Whether `expr` is one of `keys`, or made of nothing but those.
fn is_made_of(expr: &Expr, keys: &[Expr]) -> bool {
    keys.contains(expr)
        || !matches!(expr.kind, ExprKind::Variable(_))
            && children_all(expr, |child| is_made_of(child, keys))
}

fn has_aggregate(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Aggregate { .. })
        || !children_all(expr, |child| !has_aggregate(child))
}

/// Whether `expr` gives the same for the same variables wherever it stands, and binds none itself.
fn is_movable(expr: &Expr) -> bool {
    let is_itself = match &expr.kind {
        ExprKind::FunctionCall { name, distinct, .. } => {
            let name = name.parts.as_slice();
            let is_known = |name: &str| {
                PostgresFunction::named(name).is_some() || JsonFunction::named(name).is_some()
            };
            !distinct && matches!(name, [name] if is_known(name))
        }
        ExprKind::Aggregate { .. }
        | ExprKind::ExistsSubquery(_)
        | ExprKind::ExistsPattern(_)
        | ExprKind::ValueSubquery(_)
        | ExprKind::LetIn { .. } => false,
        #[cfg(feature = "cypher")]
        ExprKind::ListComprehension { .. }
        | ExprKind::ListPredicate { .. }
        | ExprKind::Reduce { .. } => false,
        _ => true,
    };
    is_itself && children_all(expr, is_movable)
}

/// Whether `expr` has a value whatever its variables are.
fn cannot_fail(expr: &Expr) -> bool {
    let is_itself = matches!(
        expr.kind,
        ExprKind::Paren(_)
            | ExprKind::Literal(_)
            | ExprKind::Variable(_)
            | ExprKind::Parameter(_)
            | ExprKind::PropertyAccess { .. }
            | ExprKind::ElementId(_)
            | ExprKind::And(..)
            | ExprKind::Or(..)
            | ExprKind::Not(_)
            | ExprKind::Compare { .. }
            | ExprKind::IsNull(_)
            | ExprKind::IsNotNull(_)
            | ExprKind::IsTruth { .. }
            | ExprKind::IsLabeled { .. }
            | ExprKind::InList { .. }
            | ExprKind::StringPredicate { escape: None, .. }
            | ExprKind::Coalesce(_)
    );
    is_itself && children_all(expr, cannot_fail)
}

fn children_all(expr: &Expr, is_so: impl Fn(&Expr) -> bool) -> bool {
    let mut all = true;
    for_each_immediate_child_expr(expr, |child| all = all && is_so(child));
    all
}
