//! SQL statements as GQL statements.
//!
//! A `SELECT` over a label becomes `MATCH (t:label) WHERE … RETURN … GROUP BY … ORDER BY …
//! OFFSET … LIMIT …`, with every returned column named the way SQL names it.

mod dml;
mod expr;
mod table;

use leaph_gql::ast::NullOrder;
use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, FilterStatement, GroupByClause, LimitClause,
    LinearQueryStatement, OffsetClause, OrderByClause, ResultStatement, ReturnBody, ReturnItem,
    ReturnStatement, SetQuantifier, SimpleQueryStatement, SortDirection, SortItem, Statement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use sqlparser::ast::{
    BinaryOperator, Distinct, Expr as SqlExpr, GroupByExpr, Ident, JoinConstraint, JoinOperator,
    LimitClause as SqlLimit, Offset, OrderBy, OrderByKind, OrderBySort, Query, Select,
    SelectFlavor, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, Statement as SqlStatement,
    TableWithJoins, Value as SqlValue,
};

use self::expr::Scope;
use self::table::{Presence, Table};
use crate::error::{Construct, SqlError};
use crate::graph_table::GraphTables;

/// `ident` as a name: folded to lower case unless quoted, as PostgreSQL folds it.
fn name(ident: &Ident) -> String {
    match ident.quote_style {
        Some(_) => ident.value.clone(),
        None => ident.value.to_ascii_lowercase(),
    }
}

/// The GQL statement that means `statement`.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "sqlparser's statement enum covers every dialect; every statement but a query is refused"
)]
pub(crate) fn statement(
    statement: &SqlStatement,
    schema: &dyn PropertySchema,
    graph_tables: &GraphTables,
) -> Result<Statement, SqlError> {
    let parts = match statement {
        SqlStatement::Query(query) => {
            return Ok(Statement::Query(Box::new(self::query(
                query,
                schema,
                graph_tables,
            )?)));
        }
        SqlStatement::Insert(insert) => dml::insert(insert, schema)?,
        SqlStatement::Update(update) => dml::update(update, schema, graph_tables)?,
        SqlStatement::Delete(delete) => dml::delete(delete, schema, graph_tables)?,
        other => return Err(SqlError::unsupported(Construct::Statement, other)),
    };
    Ok(Statement::Query(Box::new(linear(parts, None))))
}

/// The composite query of one linear query: `parts`, then `result`.
fn linear(parts: Vec<SimpleQueryStatement>, result: Option<ResultStatement>) -> CompositeQueryExpr {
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

/// A query: one `SELECT` with its `ORDER BY`, `LIMIT` and `OFFSET`.
fn query(
    query: &Query,
    schema: &dyn PropertySchema,
    graph_tables: &GraphTables,
) -> Result<CompositeQueryExpr, SqlError> {
    let Query {
        with,
        body,
        order_by,
        limit_clause,
        fetch,
        locks,
        for_clause,
        settings,
        format_clause,
        pipe_operators,
    } = query;
    if with.is_some() {
        return Err(SqlError::unsupported(Construct::With, query));
    }
    if fetch.is_some()
        || !locks.is_empty()
        || for_clause.is_some()
        || settings.is_some()
        || format_clause.is_some()
        || !pipe_operators.is_empty()
    {
        return Err(SqlError::unsupported(Construct::Clause, query));
    }
    let SetExpr::Select(select) = body.as_ref() else {
        return Err(SqlError::unsupported(Construct::QueryBody, body));
    };
    let from = From::lower(&select.from, schema, graph_tables)?;
    let scope = Scope::new(&from.tables);
    let selected = Selected::lower(select, scope)?;
    let order_by = order_by
        .as_ref()
        .map(|order_by| selected.order_by(order_by, scope))
        .transpose()?;
    let (limit, offset) = limit_clause
        .as_ref()
        .map_or(Ok((None, None)), lower_limit)?;
    let set_quantifier = match &select.distinct {
        None => SetQuantifier::None,
        Some(Distinct::All) => SetQuantifier::All,
        Some(Distinct::Distinct) => SetQuantifier::Distinct,
        Some(Distinct::On(_)) => return Err(SqlError::unsupported(Construct::DistinctOn, select)),
    };
    let group_by = selected.group_by(select, scope)?;
    let having = select
        .having
        .as_ref()
        .map(|having| scope.expr(having))
        .transpose()?;
    let parts = from.into_parts(select)?;
    let body = ReturnBody::Items {
        items: selected.items,
        group_by,
        having,
        order_by,
        limit,
        offset,
    };
    Ok(linear(
        parts,
        Some(ResultStatement::Return(Box::new(ReturnStatement {
            span: Span::DUMMY,
            set_quantifier,
            body,
        }))),
    ))
}

/// The `FROM` list: its tables in order, each with the condition that joins it.
struct From<'q> {
    /// The tables, in the order they bind their rows.
    tables: Vec<Table>,
    /// How each table joins the ones before it, by index.
    joins: Vec<Joined<'q>>,
}

/// How a table joins the tables before it.
struct Joined<'q> {
    /// Whether its rows must match.
    presence: Presence,
    /// The `ON` condition.
    on: Option<&'q SqlExpr>,
}

/// Where each condition of `ON` and `WHERE` is checked.
struct Placed {
    /// The conditions each table's `MATCH` checks, by table index.
    at: Vec<Vec<Expr>>,
    /// The conditions checked after every table is bound.
    after: Vec<Expr>,
}

impl<'q> From<'q> {
    /// The tables of `from`, refusing joins this front end does not lower.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "sqlparser's join operators cover every dialect; all but inner, cross and left joins are refused"
    )]
    fn lower(
        from: &'q [TableWithJoins],
        schema: &dyn PropertySchema,
        graph_tables: &GraphTables,
    ) -> Result<Self, SqlError> {
        let mut lowered = Self {
            tables: Vec::new(),
            joins: Vec::new(),
        };
        for item in from {
            lowered.push(
                Table::from_sql(&item.relation, schema, graph_tables)?,
                Joined {
                    presence: Presence::Required,
                    on: None,
                },
            )?;
            for join in &item.joins {
                let (presence, constraint) = match &join.join_operator {
                    JoinOperator::Join(constraint) | JoinOperator::Inner(constraint) => {
                        (Presence::Required, constraint)
                    }
                    JoinOperator::CrossJoin(JoinConstraint::None) => {
                        (Presence::Required, &JoinConstraint::None)
                    }
                    JoinOperator::Left(constraint) | JoinOperator::LeftOuter(constraint) => {
                        (Presence::Optional, constraint)
                    }
                    _ => return Err(SqlError::unsupported(Construct::Join, join)),
                };
                let on = match (constraint, presence) {
                    (JoinConstraint::On(on), _) => Some(on),
                    (JoinConstraint::None, Presence::Required) => None,
                    _ => return Err(SqlError::unsupported(Construct::Join, join)),
                };
                if join.global {
                    return Err(SqlError::unsupported(Construct::Join, join));
                }
                let table = Table::from_sql(&join.relation, schema, graph_tables)?;
                lowered.push(table, Joined { presence, on })?;
            }
        }
        if lowered.tables.len() > 1 && lowered.tables.iter().any(Table::is_graph_table) {
            return Err(SqlError::unsupported(
                Construct::Join,
                &"a GRAPH_TABLE joined with another table",
            ));
        }
        Ok(lowered)
    }

    /// Adds `table`, joined as `joined` says.
    fn push(&mut self, table: Table, joined: Joined<'q>) -> Result<(), SqlError> {
        if self.tables.iter().any(|seen| seen.name() == table.name()) {
            return Err(SqlError::DuplicateTable(table.name().to_owned()));
        }
        self.tables.push(table);
        self.joins.push(joined);
        Ok(())
    }

    /// The tables from the first through the one at `last`.
    fn through(&self, last: usize) -> Result<&[Table], SqlError> {
        self.tables.get(..=last).ok_or_else(|| SqlError::NoTable {
            name: last.to_string(),
        })
    }

    /// Where each condition of every `ON` and of `filter` is checked.
    ///
    /// A condition is checked by the first `MATCH` that is not optional and comes no earlier than
    /// every table it reads, so rows are dropped as soon as they can be; GQL plans each `MATCH`
    /// on its own, so a condition left until the end would not filter the tables it reads
    /// before the later ones are scanned. A `LEFT JOIN`'s `ON` stays with its `OPTIONAL MATCH`,
    /// where it decides only whether that table matched.
    fn place(&self, filter: Option<&SqlExpr>) -> Result<Placed, SqlError> {
        let mut placed = Placed {
            at: self.tables.iter().map(|_| Vec::new()).collect(),
            after: Vec::new(),
        };
        for (index, joined) in self.joins.iter().enumerate() {
            let Some(on) = joined.on else { continue };
            let scope = Scope::new(self.through(index)?);
            for condition in conjuncts(on) {
                let lowered = scope.expr(condition)?;
                match joined.presence {
                    Presence::Optional => {
                        if let Some(at) = placed.at.get_mut(index) {
                            at.push(lowered);
                        }
                    }
                    Presence::Required => self.put(&mut placed, condition, lowered, index)?,
                }
            }
        }
        if let Some(filter) = filter {
            let Some(last) = self.tables.len().checked_sub(1) else {
                return Err(SqlError::NoTable {
                    name: filter.to_string(),
                });
            };
            let scope = Scope::new(&self.tables);
            for condition in conjuncts(filter) {
                let lowered = scope.expr(condition)?;
                self.put(&mut placed, condition, lowered, last)?;
            }
        }
        Ok(placed)
    }

    /// Puts `condition`, lowered as `lowered` over the tables through `last`, at the first
    /// `MATCH` that may check it.
    fn put(
        &self,
        placed: &mut Placed,
        condition: &SqlExpr,
        lowered: Expr,
        last: usize,
    ) -> Result<(), SqlError> {
        let mut reads_through = last;
        for earlier in 0..last {
            let scope = Scope::new(self.through(earlier)?);
            if scope.expr(condition).is_ok_and(|expr| expr == lowered) {
                reads_through = earlier;
                break;
            }
        }
        let checker = self
            .joins
            .iter()
            .enumerate()
            .skip(reads_through)
            .find(|(_, joined)| matches!(joined.presence, Presence::Required))
            .and_then(|(index, _)| placed.at.get_mut(index));
        match checker {
            Some(at) => at.push(lowered),
            None => placed.after.push(lowered),
        }
        Ok(())
    }

    /// The statements that bind the rows of every table and keep those the `WHERE` of `select`
    /// accepts: one `MATCH` per table in order (`OPTIONAL MATCH` for a `LEFT JOIN`), each
    /// checking the conditions [`From::place`] gives it, then a `FILTER` for the rest.
    fn into_parts(self, select: &Select) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let placed = match self.place(select.selection.as_ref()) {
            Err(SqlError::NoTable { .. }) if self.tables.is_empty() => {
                return Err(SqlError::unsupported(Construct::Clause, select));
            }
            other => other?,
        };
        let mut parts: Vec<SimpleQueryStatement> = self
            .tables
            .into_iter()
            .zip(self.joins)
            .zip(placed.at)
            .map(|((table, joined), conditions)| table.into_match(all(conditions), joined.presence))
            .collect();
        if let Some(condition) = all(placed.after) {
            parts.push(SimpleQueryStatement::Filter(FilterStatement {
                span: Span::DUMMY,
                where_keyword: true,
                condition,
            }));
        }
        Ok(parts)
    }
}

/// The conditions `sql` joins with `AND`, in order.
fn conjuncts(sql: &SqlExpr) -> Vec<&SqlExpr> {
    if let SqlExpr::BinaryOp {
        left,
        op: BinaryOperator::And,
        right,
    } = sql
    {
        let mut found = conjuncts(left);
        found.extend(conjuncts(right));
        found
    } else {
        vec![sql]
    }
}

/// `conditions` joined with `AND` from the left, or `None` when there are none.
fn all(conditions: Vec<Expr>) -> Option<Expr> {
    conditions
        .into_iter()
        .reduce(|left, right| Expr::new(ExprKind::And(Box::new(left), Box::new(right))))
}

/// The select list, each item named as SQL names its column.
struct Selected {
    /// The returned items; every one has an alias.
    items: Vec<ReturnItem>,
}

impl Selected {
    /// The select list of `select`, after refusing the clauses this front end does not lower.
    fn lower(select: &Select, scope: Scope<'_>) -> Result<Self, SqlError> {
        let refused = select.select_modifiers.is_some()
            || select.top.is_some()
            || select.exclude.is_some()
            || select.into.is_some()
            || !select.lateral_views.is_empty()
            || select.prewhere.is_some()
            || !select.connect_by.is_empty()
            || !select.cluster_by.is_empty()
            || !select.distribute_by.is_empty()
            || !select.sort_by.is_empty()
            || !select.named_window.is_empty()
            || select.qualify.is_some()
            || select.value_table_mode.is_some()
            || !select.optimizer_hints.is_empty()
            || !matches!(select.flavor, SelectFlavor::Standard);
        if refused {
            return Err(SqlError::unsupported(Construct::Clause, select));
        }
        let mut items = Vec::new();
        for item in &select.projection {
            match item {
                SelectItem::UnnamedExpr(sql) => {
                    let alias = column_name(sql);
                    items.push(return_item(scope.expr(sql)?, alias));
                }
                SelectItem::ExprWithAlias { expr: sql, alias } => {
                    items.push(return_item(scope.expr(sql)?, name(alias)));
                }
                SelectItem::Wildcard(options) => {
                    if options.opt_ilike.is_some()
                        || options.opt_exclude.is_some()
                        || options.opt_except.is_some()
                        || options.opt_replace.is_some()
                        || options.opt_rename.is_some()
                    {
                        return Err(SqlError::unsupported(Construct::Clause, item));
                    }
                    if scope.tables().is_empty() {
                        return Err(SqlError::NoTable {
                            name: String::from("*"),
                        });
                    }
                    for table in scope.tables() {
                        for (expr, alias) in table.all_columns()? {
                            items.push(return_item(expr, alias));
                        }
                    }
                }
                SelectItem::QualifiedWildcard(
                    SelectItemQualifiedWildcardKind::ObjectName(object),
                    _,
                ) => {
                    let qualifier = match object.0.as_slice() {
                        [sqlparser::ast::ObjectNamePart::Identifier(ident)] => name(ident),
                        _ => return Err(SqlError::unsupported(Construct::Expression, item)),
                    };
                    for (expr, alias) in scope.table(qualifier)?.all_columns()? {
                        items.push(return_item(expr, alias));
                    }
                }
                SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::Expr(_), _)
                | SelectItem::ExprWithAliases { .. } => {
                    return Err(SqlError::unsupported(Construct::Expression, item));
                }
            }
        }
        if let Some(duplicate) = items.iter().enumerate().find_map(|(index, item)| {
            items
                .get(..index)?
                .iter()
                .any(|earlier| earlier.alias == item.alias)
                .then(|| item.alias.clone())
                .flatten()
        }) {
            return Err(SqlError::DuplicateColumn(duplicate));
        }
        Ok(Self { items })
    }

    /// The alias of the returned item that `sql` names or computes, if any.
    ///
    /// A bare name matches an output column first, as `ORDER BY` and `GROUP BY` read it in
    /// PostgreSQL; any other expression matches a returned item that computes the same.
    fn alias_of(&self, sql: &SqlExpr, scope: Scope<'_>) -> Result<Option<String>, SqlError> {
        if let SqlExpr::Identifier(ident) = sql {
            let wanted = name(ident);
            if self
                .items
                .iter()
                .any(|item| item.alias.as_deref() == Some(wanted.as_str()))
            {
                return Ok(Some(wanted));
            }
        }
        let lowered = scope.expr(sql)?;
        Ok(self
            .items
            .iter()
            .find(|item| item.expr == lowered)
            .and_then(|item| item.alias.clone()))
    }

    /// The alias of the item at the 1-based `position` written in `sql`.
    fn alias_at(&self, position: &str) -> Result<String, SqlError> {
        position
            .parse::<usize>()
            .ok()
            .and_then(|position| position.checked_sub(1))
            .and_then(|index| self.items.get(index))
            .and_then(|item| item.alias.clone())
            .ok_or_else(|| SqlError::OrderPosition(position.to_owned()))
    }

    /// `ORDER BY`, reading output columns by name or position where it names them.
    fn order_by(&self, order_by: &OrderBy, scope: Scope<'_>) -> Result<OrderByClause, SqlError> {
        let OrderBy {
            kind: OrderByKind::Expressions(keys),
            interpolate: None,
        } = order_by
        else {
            return Err(SqlError::unsupported(Construct::Clause, order_by));
        };
        let items = keys
            .iter()
            .map(|key| {
                if key.with_fill.is_some() {
                    return Err(SqlError::unsupported(Construct::Clause, key));
                }
                let position = if let SqlExpr::Value(value) = &key.expr
                    && let SqlValue::Number(text, _) = &value.value
                {
                    Some(text.as_str())
                } else {
                    None
                };
                let expr = match position {
                    Some(position) => variable(self.alias_at(position)?),
                    None => match self.alias_of(&key.expr, scope)? {
                        Some(alias) => variable(alias),
                        None => scope.expr(&key.expr)?,
                    },
                };
                let direction = match key.options.sort {
                    None => None,
                    Some(OrderBySort::Asc) => Some(SortDirection::Asc),
                    Some(OrderBySort::Desc) => Some(SortDirection::Desc),
                    Some(OrderBySort::Using(_)) => {
                        return Err(SqlError::unsupported(Construct::Clause, key));
                    }
                };
                let null_order = key.options.nulls_first.map(|first| {
                    if first {
                        NullOrder::First
                    } else {
                        NullOrder::Last
                    }
                });
                Ok(SortItem {
                    span: Span::DUMMY,
                    expr,
                    direction,
                    null_order,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(OrderByClause {
            span: Span::DUMMY,
            items,
        })
    }

    /// `GROUP BY`, each key read as the returned item it names.
    fn group_by(
        &self,
        select: &Select,
        scope: Scope<'_>,
    ) -> Result<Option<GroupByClause>, SqlError> {
        let GroupByExpr::Expressions(keys, modifiers) = &select.group_by else {
            return Err(SqlError::unsupported(Construct::Clause, &select.group_by));
        };
        if !modifiers.is_empty() {
            return Err(SqlError::unsupported(Construct::Clause, &select.group_by));
        }
        if keys.is_empty() {
            return Ok(None);
        }
        let items = keys
            .iter()
            .map(|key| {
                self.alias_of(key, scope)?
                    .map(variable)
                    .ok_or_else(|| SqlError::UngroupedKey(key.to_string()))
            })
            .collect::<Result<_, _>>()?;
        Ok(Some(GroupByClause {
            span: Span::DUMMY,
            items,
        }))
    }
}

/// The name SQL gives the column of an unaliased select item: a column keeps its name, a
/// function call takes the function's name, and anything else is `?column?`, as in PostgreSQL.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "every expression form but the few PostgreSQL names is `?column?`"
)]
fn column_name(sql: &SqlExpr) -> String {
    match sql {
        SqlExpr::Identifier(ident) => name(ident),
        SqlExpr::CompoundIdentifier(idents) => idents.last().map_or_else(unnamed, name),
        SqlExpr::Function(function) => match function.name.0.last() {
            Some(sqlparser::ast::ObjectNamePart::Identifier(ident)) => name(ident),
            Some(sqlparser::ast::ObjectNamePart::Function(_)) | None => unnamed(),
        },
        SqlExpr::Nested(inner) => column_name(inner),
        _ => unnamed(),
    }
}

/// PostgreSQL's name for a column it cannot name.
fn unnamed() -> String {
    String::from("?column?")
}

/// A returned item named `alias`.
fn return_item(expr: Expr, alias: String) -> ReturnItem {
    ReturnItem {
        span: Span::DUMMY,
        expr,
        alias: Some(alias),
    }
}

/// A reference to the output column `alias`.
fn variable(alias: String) -> Expr {
    Expr::new(ExprKind::Variable(alias))
}

/// `LIMIT` and `OFFSET`.
fn lower_limit(clause: &SqlLimit) -> Result<(Option<LimitClause>, Option<OffsetClause>), SqlError> {
    let (count, skip) = match clause {
        SqlLimit::LimitOffset {
            limit,
            offset,
            limit_by,
        } => {
            if !limit_by.is_empty() {
                return Err(SqlError::unsupported(Construct::Clause, clause));
            }
            (
                limit.as_ref(),
                offset.as_ref().map(|Offset { value, .. }| value),
            )
        }
        SqlLimit::OffsetCommaLimit { offset, limit } => (Some(limit), Some(offset)),
    };
    let scope = Scope::new(&[]);
    let limit = count
        .map(|count| {
            Ok::<_, SqlError>(LimitClause {
                span: Span::DUMMY,
                count: scope.expr(count)?,
            })
        })
        .transpose()?;
    let offset = skip
        .map(|count| {
            Ok::<_, SqlError>(OffsetClause {
                span: Span::DUMMY,
                skip_keyword: false,
                count: scope.expr(count)?,
            })
        })
        .transpose()?;
    Ok((limit, offset))
}
