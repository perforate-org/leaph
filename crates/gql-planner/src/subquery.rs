//! Queries within expressions, as calls before the statement that reads them.
//!
//! No plan has a query within an expression. `FILTER EXISTS { (n)-[:IN]->() }` says the same as
//! `CALL { MATCH (n)-[:IN]->() LIMIT 1 RETURN COUNT(*) AS found } FILTER found > 0`, and
//! `VALUE { … }` is what such a call returns of the only row that there is. The call sees all that
//! is bound before it, as the query within the expression does.
//!
//! `SUM(k.x)` of a `k` that is repeated in a pattern is of its edges and not of the rows, as
//! `VALUE { FOR e IN k RETURN SUM(e.x) }` is.
//!
//! What cannot be said so stays where it is, for the host to refuse: one in an `OPTIONAL MATCH`, in
//! a repeated part of a pattern, in an `ORDER BY` of what is returned, or within an expression
//! that has variables of its own.

use std::borrow::Cow;

use std::collections::{BTreeMap, BTreeSet};

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, CmpOp, CompositeQueryExpr, Expr, ExprKind, FilterStatement, ForStatement,
    GraphPattern, GroupByClause, InlineProcedureCall, InlineProcedureScope, InsertElement,
    InsertStatement, LetBinding, LetStatement, LimitClause, LinearQueryStatement, MatchStatement,
    NextStatement, ObjectName, OrderByClause, PathPattern, PathPatternExpr, PathPrimary,
    ResultStatement, ReturnBody, ReturnItem, ReturnStatement, SetItem, SetOp, SetQuantifier,
    SetStatement, SimpleQueryStatement, SortItem, Statement, StatementBlock,
};
use leaph_gql::lexer::Language;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use crate::expr_alias::{map_immediate_children_expr, substitute_return_aliases_in_expr};
use crate::expr_children::for_each_immediate_child_expr;
use crate::flat::opened;
use crate::plain::{at_most_one, is_current, path_of, plain, unnamed, unrestrict};
use crate::plan::SUBQUERY;
use crate::planner::flatten_conjunction;
use crate::pushdown::collect_variables as collect_expr_variables;
use crate::variable_refs::{
    column_names, graph_pattern_bound_names, group_names, mentioned_names, part_names,
    path_bound_names,
};

/// `block` in the statements that there are plans for: what others can say is said by those, and
/// each query within an expression by a call before the statement that reads it.
///
/// What it returns has the names that `block` gives it. In Cypher an aggregate is always of the
/// rows, for which what is repeated in a pattern is one list.
#[must_use]
pub fn restated(block: &StatementBlock, language: Language) -> StatementBlock {
    let mut apart = Apart::of(language);
    let first = apart.statement(&block.first);
    let next = block.next.iter().map(|next| NextStatement {
        statement: apart.statement(&next.statement),
        ..next.clone()
    });
    StatementBlock {
        span: block.span,
        next: next.collect(),
        first,
    }
}

/// What the name of an entry of a list has after the name of the list, which no name that is written
/// has.
const ENTRY: &str = "$entry";

/// The calls that come before a statement.
type Calls = Vec<SimpleQueryStatement>;

/// The queries that were set apart.
struct Apart {
    /// What they are written in.
    language: Language,
    /// How many there are, by which each has names of its own.
    taken: usize,
    /// What the calls bind for the statement at hand.
    bound: Vec<Bound>,
    /// Every name in the statements so far, but for those within queries that were set apart: all
    /// that such a query can see is among them.
    seen: BTreeSet<String>,
    /// Those in the statements before the one at hand.
    before: BTreeSet<String>,
    /// Those that stand for the list of what is repeated in a pattern.
    groups: BTreeSet<String>,
}

/// That the statements that there are plans for do not say what one does.
struct Untold;

/// What a call binds: the same for all rows that are the same in what the call reads.
struct Bound {
    /// The variable.
    name: String,
    /// Every name in the call.
    mentions: BTreeSet<String>,
}

impl Apart {
    /// None yet, of a query in `language`.
    fn of(language: Language) -> Self {
        Self {
            language,
            taken: 0,
            bound: Vec::new(),
            seen: BTreeSet::new(),
            before: BTreeSet::new(),
            groups: BTreeSet::new(),
        }
    }

    fn statement(&mut self, statement: &Statement) -> Statement {
        match statement {
            Statement::Query(query) => Statement::Query(Box::new(self.composite(query))),
            other => other.clone(),
        }
    }

    fn composite(&mut self, query: &CompositeQueryExpr) -> CompositeQueryExpr {
        let groups = self.groups.clone();
        let left = self.linear(&query.left);
        let of_columns = self.groups.clone();
        let rest = query.rest.iter().map(|(op, one)| {
            self.groups.clone_from(&groups);
            (*op, self.linear(one))
        });
        let rest = rest.collect();
        self.groups = of_columns;
        CompositeQueryExpr {
            span: query.span,
            left,
            rest,
        }
    }

    fn linear(&mut self, query: &LinearQueryStatement) -> LinearQueryStatement {
        let query = plain(query);
        let mut parts = Calls::new();
        for part in &query.parts {
            self.before = self.seen.clone();
            self.seen.extend(part_names(part));
            self.regroup(part);
            let part = self.part(part, &mut parts);
            parts.extend(part);
        }
        let result = query.result.as_ref();
        let result = result.map(|result| self.result(result, &mut parts));
        self.seen.extend(column_names(&query));
        self.returned(&query);
        LinearQueryStatement {
            parts,
            result,
            ..query.into_owned()
        }
    }

    /// Has the names that `part` binds stand for lists of what it repeats, or no longer.
    fn regroup(&mut self, part: &SimpleQueryStatement) {
        match part {
            SimpleQueryStatement::Match(matched) => {
                if self.language == Language::Gql {
                    self.groups.extend(group_names(&matched.pattern));
                }
            }
            SimpleQueryStatement::Let(bound) => {
                for binding in &bound.bindings {
                    self.groups.remove(&binding.variable);
                }
            }
            SimpleQueryStatement::For(each) => {
                self.groups.remove(&each.variable);
            }
            _ => {}
        }
    }

    /// Goes on to what comes after `query`, for which only its columns stand for anything.
    fn returned(&mut self, query: &LinearQueryStatement) {
        let Some(ResultStatement::Return(returned)) = &query.result else {
            return;
        };
        let ReturnBody::Items { items, .. } = &returned.body else {
            return;
        };
        let groups = items.iter().filter_map(|item| {
            let name = name_of(&item.expr).filter(|name| self.groups.contains(*name))?;
            Some(item.alias.clone().unwrap_or_else(|| name.to_owned()))
        });
        self.groups = groups.collect();
    }

    /// `part`, and what comes after it, once `calls` are made.
    fn part(&mut self, part: &SimpleQueryStatement, calls: &mut Calls) -> Calls {
        let part = match part {
            SimpleQueryStatement::Match(pattern) => {
                let mut pattern = pattern.clone();
                pattern.pattern.paths.iter_mut().for_each(unrestrict);
                return self.matched(pattern);
            }
            SimpleQueryStatement::Filter(filter) => {
                return self.filtered(&filter.condition);
            }
            SimpleQueryStatement::Let(bound) => {
                let bindings = bound.bindings.iter().map(|binding| LetBinding {
                    value: self.expr(&binding.value, calls),
                    ..binding.clone()
                });
                SimpleQueryStatement::Let(LetStatement {
                    span: bound.span,
                    bindings: bindings.collect(),
                })
            }
            SimpleQueryStatement::For(each) => SimpleQueryStatement::For(ForStatement {
                list: self.expr(&each.list, calls),
                ..each.clone()
            }),
            SimpleQueryStatement::OrderBy(order) => {
                let items = order.items.iter().map(|item| SortItem {
                    expr: self.expr(&item.expr, calls),
                    ..item.clone()
                });
                SimpleQueryStatement::OrderBy(OrderByClause {
                    span: order.span,
                    items: items.collect(),
                })
            }
            SimpleQueryStatement::Set(set) => SimpleQueryStatement::Set(SetStatement {
                span: set.span,
                items: set
                    .items
                    .iter()
                    .map(|item| self.item(item, calls))
                    .collect(),
            }),
            SimpleQueryStatement::Insert(insert) => {
                SimpleQueryStatement::Insert(self.inserted(insert, calls))
            }
            SimpleQueryStatement::InlineProcedureCall(call) => {
                SimpleQueryStatement::InlineProcedureCall(InlineProcedureCall {
                    use_graph: call.use_graph.clone().filter(|graph| !is_current(graph)),
                    body: Box::new(self.composite(&call.body)),
                    ..call.clone()
                })
            }
            other => other.clone(),
        };
        vec![part]
    }

    /// `item` of a `SET`, whose value reads what `calls` bind.
    fn item(&mut self, item: &SetItem, calls: &mut Calls) -> SetItem {
        let mut item = item.clone();
        match &mut item {
            SetItem::Property { value, .. } | SetItem::AllProperties { value, .. } => {
                *value = self.expr(value, calls);
            }
            SetItem::Label { .. } => {}
        }
        item
    }

    fn inserted(&mut self, insert: &InsertStatement, calls: &mut Calls) -> InsertStatement {
        let mut insert = insert.clone();
        let paths = insert.patterns.iter_mut();
        for element in paths.flat_map(|path| &mut path.elements) {
            let properties = match element {
                InsertElement::Node(node) => &mut node.properties,
                InsertElement::Edge(edge) => &mut edge.properties,
            };
            for property in properties {
                property.value = self.expr(&property.value, calls);
            }
        }
        insert
    }

    /// `pattern`, then the paths that it names, and what it asks of its rows by those and by
    /// queries.
    fn matched(&mut self, mut pattern: MatchStatement) -> Calls {
        // A `YIELD` lets go of what those read.
        if pattern.yield_items.is_some() {
            return vec![SimpleQueryStatement::Match(pattern)];
        }
        if let Ok(Cow::Owned(flat)) = opened(Cow::Borrowed(&pattern.pattern)) {
            pattern.pattern = flat;
        }
        let whole = pattern.clone();
        let Ok(either) = self.alternatives(&mut pattern) else {
            return vec![SimpleQueryStatement::Match(whole)];
        };
        let paths = pattern.pattern.paths.iter_mut();
        let paths = paths.flat_map(|path| {
            let named = unnamed(path, || self.take());
            named.into_iter().chain(at_most_one(path))
        });
        let paths: Vec<_> = paths.collect();
        let reads_path = |name: &str| paths.iter().any(|path| path.variable == name);
        let mut asked = Vec::new();
        let groups = &self.groups;
        for_each_condition(&mut pattern.pattern, |condition| {
            let condition = of_lists(&condition, groups);
            let (after, others) = halves(&condition, |part| {
                has_query(part)
                    || collect_expr_variables(part)
                        .iter()
                        .any(|name| reads_path(name))
            });
            asked.extend(after);
            others
        });
        // A row stays without a match where the pattern is optional.
        let is_split = either.len() + usize::from(!pattern.pattern.paths.is_empty()) > 1;
        if pattern.optional && (is_split || !asked.is_empty() || !paths.is_empty()) {
            return vec![self.optional(whole)];
        }
        if !either.is_empty()
            && let Some(condition) = pattern.pattern.where_clause.take()
        {
            asked.insert(0, condition);
        }
        let mut parts = Calls::new();
        if !pattern.pattern.paths.is_empty() {
            parts.push(SimpleQueryStatement::Match(pattern));
        }
        parts.extend(either);
        if !paths.is_empty() {
            parts.push(SimpleQueryStatement::Let(LetStatement {
                span: Span::DUMMY,
                bindings: paths,
            }));
        }
        parts.extend(self.all_of(asked));
        parts
    }

    /// The rows of `pattern`, or one without any of what it binds, as a call that gives them.
    fn optional(&mut self, mut pattern: MatchStatement) -> SimpleQueryStatement {
        pattern.optional = false;
        let names = graph_pattern_bound_names(&pattern.pattern);
        let new = names.difference(&self.before).cloned();
        let mut items: Vec<_> = new
            .map(|name| item(variable(name.clone()), &name))
            .collect();
        if items.is_empty() {
            items.push(item(number(1), &self.take()));
        }
        let parts = self.within(|apart| apart.matched(pattern));
        SimpleQueryStatement::InlineProcedureCall(InlineProcedureCall {
            optional: true,
            ..call(selecting(parts, items))
        })
    }

    /// Takes the paths of `pattern` that match one of several things out of it: a call for each.
    ///
    /// # Errors
    ///
    /// [`Untold`] where no call says what one of them does.
    fn alternatives(&mut self, pattern: &mut MatchStatement) -> Result<Calls, Untold> {
        let is_either = |path: &PathPattern| !matches!(path.expr, PathPatternExpr::Term(_));
        let paths = std::mem::take(&mut pattern.pattern.paths);
        let (either, others): (Vec<_>, Vec<_>) = paths.into_iter().partition(is_either);
        pattern.pattern.paths = others;
        if either.is_empty() {
            return Ok(Calls::new());
        }
        if pattern.pattern.match_mode.is_some() || pattern.pattern.keep.is_some() {
            return Err(Untold);
        }
        let mut known = self.before.clone();
        known.extend(graph_pattern_bound_names(&pattern.pattern));
        let mut calls = Calls::new();
        for path in either {
            let names = path_bound_names(&path);
            let new: Vec<_> = names.difference(&known).cloned().collect();
            let body = either_of(&path, &new, || self.take()).ok_or(Untold)?;
            let mut body = self.within(|apart| apart.composite(&body));
            body.span = path.span;
            calls.push(SimpleQueryStatement::InlineProcedureCall(
                InlineProcedureCall {
                    optional: pattern.optional,
                    ..call(body)
                },
            ));
            known.extend(names);
        }
        Ok(calls)
    }

    /// What has only the rows of which `condition` holds.
    fn filtered(&mut self, condition: &Expr) -> Calls {
        let condition = of_lists(condition, &self.groups);
        let (querying, others) = halves(&condition, has_query);
        let mut parts: Calls = others.map(filter).into_iter().collect();
        parts.extend(self.all_of(querying));
        parts
    }

    /// What has only the rows of which each of `conditions` holds, one after another, so that
    /// nothing is asked of a row that is gone.
    fn all_of(&mut self, conditions: Vec<Expr>) -> Calls {
        let mut parts = Calls::new();
        for condition in conditions {
            let condition = self.expr(&condition, &mut parts);
            parts.push(filter(condition));
        }
        parts
    }

    fn result(&mut self, result: &ResultStatement, calls: &mut Calls) -> ResultStatement {
        let ResultStatement::Return(returned) = result else {
            return result.clone();
        };
        let mut returned = returned.clone();
        let ReturnBody::Items {
            items,
            group_by,
            having,
            ..
        } = &mut returned.body
        else {
            return result.clone();
        };
        let mut asked = Calls::new();
        self.bound.clear();
        for item in items {
            let taken = self.taken;
            let expr = self.expr(&item.expr, &mut asked);
            if self.taken > taken && item.alias.is_none() {
                item.alias = Some(item.expr.column_name());
            }
            item.expr = expr;
        }
        if let Some(having) = having {
            *having = self.expr(having, &mut asked);
        }
        if let Some(group_by) = group_by
            && !self.group(group_by)
        {
            return result.clone();
        }
        calls.append(&mut asked);
        ResultStatement::Return(returned)
    }

    /// Has the rows of each group the same in what the calls bind, unless one of these reads what
    /// need not be the same for them.
    fn group(&mut self, group_by: &mut GroupByClause) -> bool {
        let bound = std::mem::take(&mut self.bound);
        let keys: BTreeSet<&str> = group_by.items.iter().filter_map(name_of).collect();
        let mut read = bound.iter().flat_map(|one| &one.mentions);
        let is_alike = read.all(|name| keys.contains(name.as_str()) || !self.seen.contains(name));
        if is_alike {
            let bound = bound.into_iter().map(|one| variable(one.name));
            group_by.items.extend(bound);
        }
        is_alike
    }

    /// `expr`, where `calls` bind what the queries within it come to.
    fn expr(&mut self, expr: &Expr, calls: &mut Calls) -> Expr {
        let expr = of_lists(expr, &self.groups);
        self.apart(&expr, calls)
    }

    /// The same, of one that has no aggregates of lists.
    fn apart(&mut self, expr: &Expr, calls: &mut Calls) -> Expr {
        let value = match &expr.kind {
            ExprKind::ExistsPattern(pattern) => Some(self.exists(&matching(pattern), calls)),
            ExprKind::ExistsSubquery(query) => Some(self.exists(query, calls)),
            ExprKind::ValueSubquery(query) => self.value(query, calls),
            _ if has_variables(expr) => None,
            ExprKind::Aggregate { .. } => {
                // What the rows of a group are made one of is not what they are grouped by.
                let bound = self.bound.len();
                let made = map_immediate_children_expr(expr, |one| self.apart(one, calls));
                self.bound.truncate(bound);
                Some(made)
            }
            _ => Some(map_immediate_children_expr(expr, |one| {
                self.apart(one, calls)
            })),
        };
        value.unwrap_or_else(|| expr.clone())
    }

    /// The name of what another comes to, which `call` makes.
    fn bind(&mut self, calls: &mut Calls, name: String, call: InlineProcedureCall) -> Expr {
        self.bound.push(Bound {
            name: name.clone(),
            mentions: mentioned_names(&call.body),
        });
        calls.push(SimpleQueryStatement::InlineProcedureCall(call));
        variable(name)
    }

    /// What the names of another begin with.
    fn take(&mut self) -> String {
        let name = format!("{SUBQUERY}{}", self.taken);
        self.taken += 1;
        name
    }

    /// What `made` makes of what is within another, which sees no more than that does and binds
    /// nothing for the statement at hand.
    fn within<T>(&mut self, made: impl FnOnce(&mut Self) -> T) -> T {
        let bound = std::mem::take(&mut self.bound);
        let (seen, before) = (self.seen.clone(), self.before.clone());
        let groups = self.groups.clone();
        let made = made(self);
        self.bound = bound;
        (self.seen, self.before, self.groups) = (seen, before, groups);
        made
    }

    /// Whether `query` has any row.
    fn exists(&mut self, query: &CompositeQueryExpr, calls: &mut Calls) -> Expr {
        let name = self.take();
        let mut rows = self.within(|apart| {
            if has_all_rows(query) {
                // Nobody asks what it returns of them.
                let mut rows = query.left.clone();
                rows.result = None;
                return apart.linear(&rows).parts;
            }
            let mut body = apart.composite(query);
            rename(&mut body, &name);
            vec![SimpleQueryStatement::InlineProcedureCall(call(body))]
        });
        rows.push(at_most(1));
        let made = call(returning(
            rows,
            aggregate(AggregateFunc::CountStar, None),
            &name,
        ));
        Expr::new(ExprKind::Compare {
            left: Box::new(self.bind(calls, name, made)),
            op: CmpOp::Gt,
            right: Box::new(number(0)),
        })
    }

    /// What `query` returns of its only row, or null where it has none; `None` if that is not one
    /// value.
    fn value(&mut self, query: &CompositeQueryExpr, calls: &mut Calls) -> Option<Expr> {
        let item = only_item(query)?;
        let has_one_row = query.rest.is_empty() && has_one_row(&query.left, item);
        let name = self.take();
        let mut body = self.within(|apart| apart.composite(query));
        rename(&mut body, &name);
        let value = format!("{name}_0");
        if has_one_row {
            let made = InlineProcedureCall {
                optional: true,
                ..call(body)
            };
            return Some(self.bind(calls, value, made));
        }
        // Two are enough to tell that it has more than one, and a list lets go of what is null
        // unless that is within another.
        let rows = SimpleQueryStatement::InlineProcedureCall(call(body));
        let value = Expr::new(ExprKind::ListLiteral(vec![variable(value)]));
        let all = aggregate(AggregateFunc::Collect, Some(value));
        let all = function(PostgresFunction::Gathered, all);
        let made = call(returning(vec![rows, at_most(2)], all, &name));
        let all = self.bind(calls, name, made);
        Some(function(PostgresFunction::Only, all))
    }
}

/// `expr`, each aggregate of what the elements of one of `groups` have as a query over that.
fn of_lists(expr: &Expr, groups: &BTreeSet<String>) -> Expr {
    if groups.is_empty() || has_variables(expr) {
        return expr.clone();
    }
    let expr = map_immediate_children_expr(expr, |one| of_lists(one, groups));
    let ExprKind::Aggregate {
        expr: Some(value),
        expr2,
        ..
    } = &expr.kind
    else {
        return expr;
    };
    let mut names = collect_expr_variables(value);
    names.extend(expr2.iter().flat_map(|other| collect_expr_variables(other)));
    let mut lists = names.iter().filter(|name| groups.contains(name.as_str()));
    let (Some(list), None) = (lists.next(), lists.next()) else {
        return expr;
    };
    let is_whole = name_of(value) == Some(list);
    if !is_whole && !reads_elements(value, list) {
        return expr;
    }
    let entry = format!("{list}{ENTRY}");
    let of_entry = BTreeMap::from([(list.clone(), variable(entry.clone()))]);
    let each = SimpleQueryStatement::For(ForStatement {
        span: Span::DUMMY,
        variable: entry,
        list: variable(list.clone()),
        ordinality: None,
    });
    let made = substitute_return_aliases_in_expr(&expr, &of_entry);
    let query = returning(vec![each], made, &expr.column_name());
    Expr {
        span: expr.span,
        kind: ExprKind::ValueSubquery(Box::new(query)),
    }
}

/// Whether all that `expr` reads of `list` is what an element has: the size of a list is one for
/// each row.
fn reads_elements(expr: &Expr, list: &str) -> bool {
    let is_list = |expr: &Expr| name_of(expr) == Some(list);
    match &expr.kind {
        ExprKind::PropertyAccess { expr: of, .. } | ExprKind::ElementId(of) if is_list(of) => true,
        _ => {
            let mut is_so = !is_list(expr);
            for_each_immediate_child_expr(expr, |one| {
                is_so = is_so && reads_elements(one, list);
            });
            is_so
        }
    }
}

/// The rows of each of the patterns that `path` is one of, with what each binds of `new`: null for
/// those of others. `|` has no two rows for the same path.
fn either_of(
    path: &PathPattern,
    new: &[String],
    mut named: impl FnMut() -> String,
) -> Option<CompositeQueryExpr> {
    let (terms, op) = match &path.expr {
        PathPatternExpr::Term(_) => return None,
        PathPatternExpr::PatternUnion(terms) => (terms, SetOp::UnionDistinct),
        PathPatternExpr::MultisetAlternation(terms) => (terms, SetOp::UnionAll),
    };
    if path.prefix.is_some() || !path.extensions.is_empty() {
        return None;
    }
    let whole = path.variable.clone().unwrap_or_else(&mut named);
    let mut queries = Vec::new();
    for term in terms {
        let mut one = PathPattern {
            variable: Some(whole.clone()),
            expr: PathPatternExpr::Term(term.clone()),
            ..path.clone()
        };
        let known = path_bound_names(&one);
        let told = path_of(&mut one, &mut named)?;
        let mut items: Vec<_> = new
            .iter()
            .filter(|name| **name != whole)
            .map(|name| {
                let is_known = known.contains(name);
                let value = is_known.then(|| variable(name.clone()));
                item(value.unwrap_or_else(null), name)
            })
            .collect();
        items.push(item(told.value, &whole));
        let matched = matching(&GraphPattern::simple(vec![one])).left.parts;
        queries.push(selecting(matched, items).left);
    }
    let mut queries = queries.into_iter();
    let left = queries.next()?;
    Some(CompositeQueryExpr {
        span: path.span,
        left,
        rest: queries.map(|query| (op, query)).collect(),
    })
}

/// Puts what `made` makes of each condition of `pattern` in its place, but for those that say which
/// of several paths are chosen, or what is repeated.
fn for_each_condition(pattern: &mut GraphPattern, mut made: impl FnMut(Expr) -> Option<Expr>) {
    pattern.where_clause = pattern.where_clause.take().and_then(&mut made);
    if pattern.keep.is_some() {
        return;
    }
    let paths = pattern.paths.iter_mut();
    for path in paths.filter(|path| path.prefix.is_none()) {
        let PathPatternExpr::Term(term) = &mut path.expr else {
            continue;
        };
        let factors = term.factors.iter_mut();
        for factor in factors.filter(|factor| factor.quantifier.is_none()) {
            let condition = match &mut factor.primary {
                PathPrimary::Node(node) => &mut node.where_clause,
                PathPrimary::Edge(edge) => &mut edge.where_clause,
                PathPrimary::Parenthesized { .. } | PathPrimary::Simplified(_) => continue,
            };
            let asked = condition.take().and_then(|condition| made(*condition));
            *condition = asked.map(Box::new);
        }
    }
}

/// The parts of `condition` that are `wanted`, and all others as one.
fn halves(condition: &Expr, wanted: impl Fn(&Expr) -> bool) -> (Vec<Expr>, Option<Expr>) {
    let (some, others): (Vec<_>, Vec<_>) =
        flatten_conjunction(condition).into_iter().partition(wanted);
    let others = others
        .into_iter()
        .reduce(|one, other| Expr::new(ExprKind::And(Box::new(one), Box::new(other))));
    (some, others)
}

/// Whether a query is within `expr`.
fn has_query(expr: &Expr) -> bool {
    let mut found = matches!(
        expr.kind,
        ExprKind::ExistsPattern(_) | ExprKind::ExistsSubquery(_) | ExprKind::ValueSubquery(_)
    );
    for_each_immediate_child_expr(expr, |one| found = found || has_query(one));
    found
}

/// Whether `expr` has variables that only a part of it sees.
fn has_variables(expr: &Expr) -> bool {
    #[cfg(feature = "cypher")]
    if crate::expr_children::element_scope(expr).is_some() {
        return true;
    }
    matches!(expr.kind, ExprKind::LetIn { .. })
}

/// Whether `query` has a row for each that its statements leave.
fn has_all_rows(query: &CompositeQueryExpr) -> bool {
    let linear = &query.left;
    let returns_each = match &linear.result {
        None => true,
        Some(ResultStatement::Return(returned)) => {
            if let ReturnBody::Items {
                items,
                group_by: None,
                having: None,
                limit: None,
                offset: None,
                ..
            } = &returned.body
            {
                !items.iter().any(|item| has_aggregate(&item.expr))
            } else {
                matches!(returned.body, ReturnBody::Star)
            }
        }
        Some(ResultStatement::Select(_) | ResultStatement::Finish) => false,
    };
    returns_each
        && query.rest.is_empty()
        && linear.at_schema.is_none()
        && linear.prefix_bindings.is_empty()
}

/// The only item that `query` returns.
fn only_item(query: &CompositeQueryExpr) -> Option<&Expr> {
    let Some(ResultStatement::Return(returned)) = &query.left.result else {
        return None;
    };
    let ReturnBody::Items { items, .. } = &returned.body else {
        return None;
    };
    match items.as_slice() {
        [item] => Some(&item.expr),
        _ => None,
    }
}

/// Whether `query`, which returns `item`, has no more than one row by its form.
fn has_one_row(query: &LinearQueryStatement, item: &Expr) -> bool {
    let Some(ResultStatement::Return(returned)) = &query.result else {
        return false;
    };
    let ReturnBody::Items {
        group_by, limit, ..
    } = &returned.body
    else {
        return false;
    };
    let is_one = |limit: &LimitClause| {
        matches!(
            limit.count.kind,
            ExprKind::Literal(Value::Int64(0 | 1) | Value::Uint64(0 | 1))
        )
    };
    let is_whole = group_by.is_none() && has_aggregate(item) && !reads_rows(item);
    let is_of_none = query.parts.iter().all(|part| {
        matches!(
            part,
            SimpleQueryStatement::Let(_) | SimpleQueryStatement::Filter(_)
        )
    });
    is_whole || is_of_none || limit.as_ref().is_some_and(is_one)
}

/// Whether `expr` makes something of all rows.
fn has_aggregate(expr: &Expr) -> bool {
    let mut found = matches!(expr.kind, ExprKind::Aggregate { .. });
    for_each_immediate_child_expr(expr, |one| found = found || has_aggregate(one));
    found
}

/// Whether `expr` reads something of a row that it does not make one of all rows: such rows are
/// groups, of which there can be several.
fn reads_rows(expr: &Expr) -> bool {
    if matches!(expr.kind, ExprKind::Aggregate { .. }) {
        return false;
    }
    let mut found = matches!(expr.kind, ExprKind::Variable(_)) || has_query(expr);
    for_each_immediate_child_expr(expr, |one| found = found || reads_rows(one));
    found
}

/// Calls the columns of `query` `name_0` and so on, by which none is one that it sees.
fn rename(query: &mut CompositeQueryExpr, name: &str) {
    let rest = query.rest.iter_mut().map(|(_, one)| one);
    for one in std::iter::once(&mut query.left).chain(rest) {
        rename_columns(one, name);
    }
}

fn rename_columns(query: &mut LinearQueryStatement, name: &str) {
    let Some(ResultStatement::Return(returned)) = &mut query.result else {
        return;
    };
    let ReturnBody::Items {
        items,
        group_by,
        having,
        order_by,
        ..
    } = &mut returned.body
    else {
        return;
    };
    let named = items.iter().filter_map(|item| {
        let alias = item.alias.clone()?;
        Some((alias, item.expr.clone()))
    });
    let named: BTreeMap<String, Expr> = named.collect();
    let unnamed = |expr: &mut Expr| *expr = substitute_return_aliases_in_expr(expr, &named);
    let keys = group_by.iter_mut().flat_map(|group_by| &mut group_by.items);
    keys.for_each(unnamed);
    having.iter_mut().for_each(unnamed);
    let sorts = order_by.iter_mut().flat_map(|order_by| &mut order_by.items);
    sorts.map(|sort| &mut sort.expr).for_each(unnamed);
    for (place, item) in items.iter_mut().enumerate() {
        item.alias = Some(format!("{name}_{place}"));
    }
}

/// The variable that `expr` is.
fn name_of(expr: &Expr) -> Option<&str> {
    match &expr.kind {
        ExprKind::Variable(name) => Some(name),
        _ => None,
    }
}

/// `MATCH pattern`.
fn matching(pattern: &GraphPattern) -> CompositeQueryExpr {
    linear(
        vec![SimpleQueryStatement::Match(MatchStatement {
            span: Span::DUMMY,
            optional: false,
            graph_name: None,
            pattern: pattern.clone(),
            yield_items: None,
        })],
        None,
    )
}

/// `parts RETURN expr AS name`.
fn returning(parts: Calls, expr: Expr, name: &str) -> CompositeQueryExpr {
    selecting(parts, vec![item(expr, name)])
}

fn item(expr: Expr, name: &str) -> ReturnItem {
    ReturnItem {
        span: Span::DUMMY,
        expr,
        alias: Some(name.to_owned()),
    }
}

/// `parts RETURN items`.
fn selecting(parts: Calls, items: Vec<ReturnItem>) -> CompositeQueryExpr {
    let returned = ReturnStatement {
        span: Span::DUMMY,
        set_quantifier: SetQuantifier::None,
        body: ReturnBody::Items {
            items,
            group_by: None,
            having: None,
            order_by: None,
            limit: None,
            offset: None,
        },
    };
    linear(parts, Some(ResultStatement::Return(Box::new(returned))))
}

const fn linear(parts: Calls, result: Option<ResultStatement>) -> CompositeQueryExpr {
    CompositeQueryExpr {
        span: Span::DUMMY,
        left: LinearQueryStatement {
            span: Span::DUMMY,
            at_schema: None,
            prefix_bindings: Vec::new(),
            parts,
            result,
        },
        rest: Vec::new(),
    }
}

/// `CALL { body }`, which sees all that is bound before it.
fn call(body: CompositeQueryExpr) -> InlineProcedureCall {
    InlineProcedureCall {
        span: Span::DUMMY,
        optional: false,
        use_graph: None,
        scope: InlineProcedureScope::ImplicitAll,
        body: Box::new(body),
    }
}

const fn filter(condition: Expr) -> SimpleQueryStatement {
    SimpleQueryStatement::Filter(FilterStatement {
        span: Span::DUMMY,
        where_keyword: false,
        condition,
    })
}

fn at_most(rows: i64) -> SimpleQueryStatement {
    SimpleQueryStatement::Limit(LimitClause {
        span: Span::DUMMY,
        count: number(rows),
    })
}

fn aggregate(func: AggregateFunc, expr: Option<Expr>) -> Expr {
    Expr::new(ExprKind::Aggregate {
        func,
        expr: expr.map(Box::new),
        expr2: None,
        distinct: false,
        order_by: None,
        filter: None,
    })
}

fn function(function: PostgresFunction, arg: Expr) -> Expr {
    Expr::new(ExprKind::FunctionCall {
        name: ObjectName::simple(function.name()),
        args: vec![arg],
        distinct: false,
    })
}

fn number(value: i64) -> Expr {
    Expr::new(ExprKind::Literal(Value::Int64(value)))
}

fn null() -> Expr {
    Expr::new(ExprKind::Literal(Value::Null))
}

fn variable(name: String) -> Expr {
    Expr::new(ExprKind::Variable(name))
}
