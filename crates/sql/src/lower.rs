//! SQL statements as GQL statements.
//!
//! A `SELECT` over a label becomes `MATCH (t:label) WHERE … RETURN … GROUP BY … ORDER BY …
//! OFFSET … LIMIT …`, with every returned column named the way SQL names it.

mod expr;
mod table;

use leaph_gql::ast::NullOrder;
use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, GroupByClause, LimitClause, LinearQueryStatement,
    OffsetClause, OrderByClause, ResultStatement, ReturnBody, ReturnItem, ReturnStatement,
    SetQuantifier, SortDirection, SortItem, Statement,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use sqlparser::ast::{
    Distinct, Expr as SqlExpr, GroupByExpr, Ident, LimitClause as SqlLimit, Offset, OrderBy,
    OrderByKind, OrderBySort, Query, Select, SelectFlavor, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, Statement as SqlStatement, Value as SqlValue,
};

use self::expr::Scope;
use self::table::Table;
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
    match statement {
        SqlStatement::Query(query) => Ok(Statement::Query(Box::new(self::query(
            query,
            schema,
            graph_tables,
        )?))),
        other => Err(SqlError::unsupported(Construct::Statement, other)),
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
    let table = match select.from.as_slice() {
        [] => None,
        [from] => Some(Table::from_sql(from, schema, graph_tables)?),
        [_, _, ..] => return Err(SqlError::unsupported(Construct::Join, select)),
    };
    let scope = Scope::new(table.as_ref());
    let selected = Selected::lower(select, scope)?;
    let order_by = order_by
        .as_ref()
        .map(|order_by| selected.order_by(order_by, scope))
        .transpose()?;
    let (limit, offset) = limit_clause
        .as_ref()
        .map_or(Ok((None, None)), lower_limit)?;
    let filter = select
        .selection
        .as_ref()
        .map(|filter| scope.expr(filter))
        .transpose()?;
    let set_quantifier = match &select.distinct {
        None => SetQuantifier::None,
        Some(Distinct::All) => SetQuantifier::All,
        Some(Distinct::Distinct) => SetQuantifier::Distinct,
        Some(Distinct::On(_)) => return Err(SqlError::unsupported(Construct::DistinctOn, select)),
    };
    let group_by = selected.group_by(select, scope)?;
    let parts = match (table, filter) {
        (Some(table), filter) => vec![table.into_match(filter)],
        (None, None) => Vec::new(),
        (None, Some(_)) => return Err(SqlError::unsupported(Construct::Clause, select)),
    };
    let body = ReturnBody::Items {
        items: selected.items,
        group_by,
        having: None,
        order_by,
        limit,
        offset,
    };
    Ok(CompositeQueryExpr {
        span: Span::DUMMY,
        left: LinearQueryStatement {
            span: Span::DUMMY,
            at_schema: None,
            prefix_bindings: Vec::new(),
            parts,
            result: Some(ResultStatement::Return(Box::new(ReturnStatement {
                span: Span::DUMMY,
                set_quantifier,
                body,
            }))),
        },
        rest: Vec::new(),
    })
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
        if select.having.is_some() {
            return Err(SqlError::unsupported(Construct::Having, select));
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
                    for (expr, alias) in scope.table(None)?.all_columns()? {
                        items.push(return_item(expr, alias));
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
                    for (expr, alias) in scope.table(Some(qualifier))?.all_columns()? {
                        items.push(return_item(expr, alias));
                    }
                }
                SelectItem::QualifiedWildcard(SelectItemQualifiedWildcardKind::Expr(_), _)
                | SelectItem::ExprWithAliases { .. } => {
                    return Err(SqlError::unsupported(Construct::Expression, item));
                }
            }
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
    let scope = Scope::new(None);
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
