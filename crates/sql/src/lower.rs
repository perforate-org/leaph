//! SQL statements as GQL statements.
//!
//! A `SELECT` over a label becomes `MATCH (t:label) WHERE … RETURN … GROUP BY … ORDER BY …
//! OFFSET … LIMIT …`, with every returned column named the way SQL names it.

mod ddl;
mod derived;
mod distinct;
mod dml;
mod expr;
mod from;
mod function;
mod recursive;
pub(crate) mod returning;
mod row;
mod shown;
mod subquery;
mod system;
mod table;
mod tally;
#[cfg(feature = "cypher")]
mod upsert;
mod window;

use leaph_gql::Value;
use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, FilterStatement, GroupByClause, InlineProcedureCall,
    InlineProcedureScope, LimitClause, LinearQueryStatement, OffsetClause, OrderByClause,
    ResultStatement, ReturnBody, ReturnItem, ReturnStatement, SetQuantifier, SimpleQueryStatement,
    SortItem, Statement, ValueType,
};
use leaph_gql::chain::balanced;
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::for_each_immediate_child_expr;

use self::expr::Scope;
use self::from::From;
use self::function::text;
use self::recursive::Around;
use self::returning::Rows;
use self::shown::{Look, Shown};
use self::subquery::Subqueries;
use self::table::{Naming, Presence};
use self::tally::Tally;
use self::window::{Carried, Windows};
use crate::error::{Construct, Location, Misrecursion, SqlError};
use crate::schema::SchemaChange;
use crate::syntax::ast as sql;
use crate::{Lowered, Source};

/// What a statement was lowered to.
pub(crate) struct Stated {
    /// It in GQL.
    pub(crate) lowered: Lowered,
    /// What SQL says of each column.
    pub(crate) looks: Vec<Look>,
}

/// The names of `headings`, and what SQL says of them.
fn told(headings: Vec<Heading>) -> (Vec<String>, Vec<Look>) {
    let headings = headings.into_iter();
    headings.map(|heading| (heading.name, heading.look)).unzip()
}

/// The GQL statement that means `statement`, which ends in `rows` when it changes a table. It is
/// known to ask `source`, if it is.
pub(crate) fn statement(
    statement: &sql::Statement,
    schema: &dyn PropertySchema,
    (rows, source): (Rows, Option<Source>),
) -> Result<Stated, SqlError> {
    let tally = Tally::of(source);
    if let sql::Statement::Query(query) = statement {
        let (query, headings) = self::query(query, schema, &tally)?;
        let (columns, looks) = told(headings);
        let lowered = Lowered::Gql {
            statement: Statement::Query(Box::new(query)),
            columns,
            source: tally.source(),
        };
        return Ok(Stated { lowered, looks });
    }
    tally.read(Source::Own)?;
    let (parts, returning) = match statement {
        sql::Statement::Insert(insert) => dml::insert(insert, (schema, &tally), rows)?,
        sql::Statement::Update(update) => dml::update(update, schema, rows)?,
        sql::Statement::Delete(delete) => dml::delete(delete, schema, rows)?,
        sql::Statement::Query(_)
        | sql::Statement::CreateTable(_)
        | sql::Statement::AlterTable(_)
        | sql::Statement::DropTable(_)
        | sql::Statement::CreateIndex(_)
        | sql::Statement::DropIndex(_) => return Err(SqlError::SchemaStatement),
    };
    let (result, headings) = returning.into_result();
    let (columns, looks) = told(headings);
    let lowered = Lowered::Gql {
        statement: Statement::Query(Box::new(linear(parts, result))),
        columns,
        source: tally.source(),
    };
    Ok(Stated { lowered, looks })
}

/// The schema change `statement` makes, or `None` for a statement that reads or writes data.
pub(crate) fn schema_change(
    statement: &sql::Statement,
    schema: &dyn PropertySchema,
) -> Result<Option<SchemaChange>, SqlError> {
    match statement {
        sql::Statement::CreateTable(create) => ddl::create_table(create, schema).map(Some),
        sql::Statement::AlterTable(alter) => ddl::alter_table(alter, schema).map(Some),
        sql::Statement::DropTable(drop) => ddl::drop_table(drop, schema).map(Some),
        sql::Statement::CreateIndex(create) => ddl::create_index(create, schema).map(Some),
        sql::Statement::DropIndex(drop) => Ok(Some(SchemaChange::DropIndex(drop.clone()))),
        sql::Statement::Query(_)
        | sql::Statement::Insert(_)
        | sql::Statement::Update(_)
        | sql::Statement::Delete(_) => Ok(None),
    }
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

/// Where a query is lowered: a statement, or a subquery inside another query.
#[derive(Clone, Copy)]
struct Nest<'a> {
    /// The schema the tables are read with.
    schema: &'a dyn PropertySchema,
    /// What is counted of the whole statement.
    tally: &'a Tally,
    /// The scope of the query this one is a subquery of.
    outer: Option<&'a Scope<'a>>,
    /// The variables this query's tables bind.
    naming: Naming,
    /// The recursive queries it is a part of.
    around: &'a Around<'a>,
}

/// A query: one `SELECT` with its `ORDER BY`, `LIMIT` and `OFFSET`; and what SQL calls each
/// column.
fn query(
    query: &sql::Query,
    schema: &dyn PropertySchema,
    tally: &Tally,
) -> Result<(CompositeQueryExpr, Vec<Heading>), SqlError> {
    let nest = Nest {
        schema,
        tally,
        outer: None,
        naming: Naming::AsWritten,
        around: &Around::Nothing,
    };
    query_in(query, nest, Called::AsWritten)
}

/// What SQL calls a column that a query returns.
pub(crate) struct Heading {
    /// The name, which may be that of another.
    name: String,
    /// What is known of its values.
    look: Look,
}

/// The variables that the columns of a query are bound to where it is called.
enum Called {
    /// What SQL calls them.
    AsWritten,
    /// This, and there is but one.
    Single(String),
    /// This and the number of each.
    Numbered(String),
}

/// `query` where `nest` says, its columns `called` so; and what SQL calls each column.
fn query_in(
    query: &sql::Query,
    nest: Nest<'_>,
    called: Called,
) -> Result<(CompositeQueryExpr, Vec<Heading>), SqlError> {
    if query.items.is_empty() {
        return Err(SqlError::unsupported(Construct::Clause, query.at));
    }
    let from = From::lower(query, nest)?;
    let scope = Scope::nested(&from.tables, nest.outer);
    let selecting = Subqueries::selecting(nest);
    let mut windows = Windows::of(query, scope, nest.tally)?;
    let computed = scope.windowed(&windows);
    let mut selected = Selected::lower(&query.items, computed.lowering(&selecting))?;
    let is_shown = matches!(called, Called::AsWritten);
    match called {
        Called::AsWritten => {}
        Called::Single(name) => selected.name_single(&name, query.at)?,
        Called::Numbered(prefix) => {
            for (index, item) in selected.items.iter_mut().enumerate() {
                item.alias = Some(format!("{prefix}{index}"));
            }
        }
    }
    let mut order_by = if query.order_by.is_empty() {
        None
    } else {
        Some(selected.order_by(&query.order_by, computed)?)
    };
    let (limit, offset) = part_of(query)?;
    let mut group_by = selected.group_by(&query.group_by, scope)?;
    let mut having = query
        .having
        .as_ref()
        .map(|having| scope.expr(having))
        .transpose()?;
    let has_aggregate = selected.has_aggregate() || windows.has_aggregate();
    if having.is_some() && !has_aggregate {
        // All rows are one group, though nothing may be reckoned of it.
        let _whole = group_by.get_or_insert(GroupByClause {
            span: Span::DUMMY,
            items: Vec::new(),
        });
    }
    if let Some(itself) = &from.itself
        && (having.is_some() || has_aggregate)
    {
        return Err(itself.refused(Misrecursion::Aggregate));
    }
    let is_grouped = group_by.is_some() || having.is_some() || has_aggregate;
    let has_windows = !windows.is_empty();
    if selecting.has_rows() && (is_grouped || has_windows)
        || is_grouped && !query.distinct_on.is_empty()
    {
        return Err(SqlError::unsupported(Construct::Function, query.at));
    }
    let keys = query
        .distinct_on
        .iter()
        .map(|key| selected.key(key, computed));
    let keys = keys.collect::<Result<Vec<_>, _>>()?;
    let groups = if is_grouped {
        let grouped = Grouped {
            keys: group_by.as_ref().map_or(&[], |keys| keys.items.as_slice()),
            scope,
        };
        having.iter().try_for_each(|expr| grouped.check(expr))?;
        let read = (&mut selected, order_by.as_mut(), &mut windows);
        grouped.read(read, nest.tally)?
    } else {
        None
    };
    let mut parts = from.into_parts(nest, selecting.into_calls(), None)?;
    if let Some(items) = groups {
        parts = vec![groups_of(parts, items, (group_by.take(), having.take()))];
    }
    parts.extend(windows.into_statements());
    if !keys.is_empty() {
        let read = (selected.items.as_mut_slice(), order_by.as_mut());
        parts = vec![distinct::first_of_each(
            parts,
            keys,
            read,
            nest.tally.take(),
        )];
    }
    if is_shown {
        selected.show();
    }
    let body = ReturnBody::Items {
        items: selected.items,
        group_by,
        having,
        order_by,
        limit,
        offset,
    };
    let query = linear(
        parts,
        Some(ResultStatement::Return(Box::new(ReturnStatement {
            span: Span::DUMMY,
            set_quantifier: query.quantifier,
            body,
        }))),
    );
    Ok((query, selected.names))
}

/// `LIMIT` and `OFFSET` of `query`.
fn part_of(query: &sql::Query) -> Result<(Option<LimitClause>, Option<OffsetClause>), SqlError> {
    let constant = Scope::new(&[]);
    let count = |count: &Option<sql::Expr>| {
        let count = count.as_ref();
        count.map(|count| constant.expr(count)).transpose()
    };
    let limit = count(&query.limit)?.map(|count| LimitClause {
        span: Span::DUMMY,
        count,
    });
    let offset = count(&query.offset)?.map(|count| OffsetClause {
        span: Span::DUMMY,
        skip_keyword: false,
        count,
    });
    Ok((limit, offset))
}

/// `CALL { body }`; `OPTIONAL` where its rows may be missing.
fn call(body: CompositeQueryExpr, presence: Presence) -> SimpleQueryStatement {
    SimpleQueryStatement::InlineProcedureCall(InlineProcedureCall {
        span: Span::DUMMY,
        optional: matches!(presence, Presence::Optional),
        use_graph: None,
        scope: InlineProcedureScope::ImplicitAll,
        body: Box::new(body),
    })
}

/// `CALL { parts RETURN items GROUP BY … HAVING … }`
fn groups_of(
    parts: Vec<SimpleQueryStatement>,
    items: Vec<ReturnItem>,
    (group_by, having): (Option<GroupByClause>, Option<Expr>),
) -> SimpleQueryStatement {
    let groups = ResultStatement::Return(Box::new(ReturnStatement {
        span: Span::DUMMY,
        set_quantifier: SetQuantifier::None,
        body: ReturnBody::Items {
            items,
            group_by,
            having,
            order_by: None,
            limit: None,
            offset: None,
        },
    }));
    call(linear(parts, Some(groups)), Presence::Required)
}

/// `RETURN items`.
fn returning_items(items: Vec<ReturnItem>) -> ResultStatement {
    ResultStatement::Return(Box::new(ReturnStatement {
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
    }))
}

/// The rows of a query that stand for groups.
struct Grouped<'a> {
    /// What the rows are grouped by: nothing, when all of them are one group.
    keys: &'a [Expr],
    /// The tables the rows are of.
    scope: Scope<'a>,
}

impl Grouped<'_> {
    /// Refuses what is `selected` of the rows, or what they are sorted by, when it reads what may
    /// differ from row to row of a group.
    ///
    /// Where there are `windows`, which are of the groups, these are to be made before: gives what
    /// the call that makes them returns, and reads that from then on.
    fn read(
        &self,
        (selected, order_by, windows): (
            &mut Selected,
            Option<&mut OrderByClause>,
            &mut Windows<'_>,
        ),
        tally: &Tally,
    ) -> Result<Option<Vec<ReturnItem>>, SqlError> {
        if !windows.is_empty() {
            let mut carried = Carried::of(self, tally.take());
            carried.returned(&mut selected.items, order_by)?;
            carried.windowed(windows)?;
            return Ok(Some(carried.into_items()));
        }
        let returned = selected.items.iter().map(|item| &item.expr);
        let sorted = order_by.iter().flat_map(|order| &order.items);
        let sorted = sorted.map(|key| &key.expr);
        let sorted = sorted.filter(|key| !names_one(&selected.items, key));
        returned
            .chain(sorted)
            .try_for_each(|expr| self.check(expr))?;
        Ok(None)
    }

    /// Whether `expr` is one of those that the rows are grouped by.
    fn is_key(&self, expr: &Expr) -> bool {
        self.keys.contains(expr)
    }

    /// Whether `expr` reads anything, or is made of the rows of a group.
    fn is_of_group(&self, expr: &Expr) -> bool {
        let mut is_so = self.is_key(expr)
            || matches!(
                expr.kind,
                ExprKind::Variable(_) | ExprKind::Aggregate { .. }
            );
        for_each_immediate_child_expr(expr, |child| is_so = is_so || self.is_of_group(child));
        is_so
    }

    /// Refuses `expr` when it reads what may differ from row to row of a group.
    fn check(&self, expr: &Expr) -> Result<(), SqlError> {
        if self.is_key(expr) || matches!(expr.kind, ExprKind::Aggregate { .. }) {
            return Ok(());
        }
        let (of, column) = if let ExprKind::PropertyAccess { expr: of, property } = &expr.kind {
            (&of.kind, property.as_str())
        } else if let ExprKind::ElementId(of) = &expr.kind {
            (&of.kind, "_id")
        } else {
            (&expr.kind, "")
        };
        if let ExprKind::Variable(name) = of
            && self.scope.tables().iter().any(|table| table.binds(name))
        {
            return Err(SqlError::UngroupedColumn(match column {
                "" => name.clone(),
                column => format!("{name}.{column}"),
            }));
        }
        let mut checked = Ok(());
        for_each_immediate_child_expr(expr, |child| {
            if checked.is_ok() {
                checked = self.check(child);
            }
        });
        checked
    }
}

/// `FILTER WHERE condition`.
fn filter_statement(condition: Expr) -> SimpleQueryStatement {
    SimpleQueryStatement::Filter(FilterStatement {
        span: Span::DUMMY,
        where_keyword: true,
        condition,
    })
}

/// `conditions` joined with `AND`, or `None` when there are none.
fn all(conditions: Vec<Expr>) -> Option<Expr> {
    balanced(conditions, |left, right| {
        Expr::new(ExprKind::And(Box::new(left), Box::new(right)))
    })
}

/// The select list, each item named as SQL names its column.
pub(crate) struct Selected {
    /// The returned items; every one has an alias, and no two the same.
    items: Vec<ReturnItem>,
    /// What SQL calls each, which may be what it calls another.
    names: Vec<Heading>,
}

impl Selected {
    /// The select list `items`, each named as SQL names its column.
    fn lower(items: &[sql::SelectItem], scope: Scope<'_>) -> Result<Self, SqlError> {
        let mut lowered = Vec::new();
        let mut names = Vec::new();
        let mut push = |read: Expr, name: String, look: Look| {
            lowered.push(return_item(read, name.clone()));
            names.push(Heading { name, look });
        };
        for item in items {
            match item {
                sql::SelectItem::Expr { expr, alias } => {
                    let (lowered_expr, name) =
                        if let sql::ExprKind::Column { table, column } = &expr.kind {
                            scope.column(table.as_ref(), column)?
                        } else {
                            (scope.expr(expr)?, column_name(expr))
                        };
                    let name = alias.clone().unwrap_or(name);
                    push(lowered_expr, name, scope.look(expr));
                }
                sql::SelectItem::Star => {
                    if scope.tables().is_empty() {
                        return Err(SqlError::NoTable {
                            name: String::from("*"),
                        });
                    }
                    for column in scope.all_columns()? {
                        push(column.read, column.name, column.look);
                    }
                }
                sql::SelectItem::TableStar(qualifier) => {
                    for column in scope.table(qualifier)?.all_columns()? {
                        push(column.read, column.name, column.look);
                    }
                }
            }
        }
        for (index, item) in lowered.iter_mut().enumerate() {
            let mut earlier = names.iter().take(index);
            if earlier.any(|earlier| Some(&earlier.name) == item.alias.as_ref()) {
                item.alias = Some(format!("__c{index}"));
            }
        }
        Ok(Self {
            items: lowered,
            names,
        })
    }

    /// Makes of each item what SQL shows of it.
    fn show(&mut self) {
        for (item, heading) in self.items.iter_mut().zip(&mut self.names) {
            let shown @ Shown::Object(_) = heading.look.shown else {
                continue;
            };
            heading.look = Look {
                shown: Shown::Plain,
                value_type: Some(text()),
            };
            item.expr = shown.of(item.expr.clone());
        }
    }

    /// Whether an item is made of a group of rows.
    fn has_aggregate(&self) -> bool {
        self.items.iter().any(|item| has_aggregate(&item.expr))
    }

    /// Names the one returned item `name`, as a scalar subquery returns its value.
    fn name_single(&mut self, name: &str, at: Location) -> Result<(), SqlError> {
        match self.items.as_mut_slice() {
            [item] => {
                item.alias = Some(name.to_owned());
                for heading in &mut self.names {
                    name.clone_into(&mut heading.name);
                }
                Ok(())
            }
            _ => Err(SqlError::unsupported(Construct::Subquery, at)),
        }
    }

    /// The one returned item called `column`, if any is.
    ///
    /// Several may be, as long as they are the same.
    fn named(&self, column: &sql::Name) -> Result<Option<&ReturnItem>, SqlError> {
        let items = self.items.iter().zip(&self.names);
        let mut called = items.filter(|(_, heading)| heading.name == column.folded);
        let Some((item, _)) = called.next() else {
            return Ok(None);
        };
        if called.all(|(other, _)| other.expr == item.expr) {
            Ok(Some(item))
        } else {
            Err(SqlError::AmbiguousColumn(column.written.clone()))
        }
    }

    /// The alias of the returned item that the `ORDER BY` key `key` names or computes, if any.
    ///
    /// A bare name matches an output column first, as `ORDER BY` reads it in PostgreSQL; any
    /// other expression matches a returned item that computes the same.
    fn alias_of(&self, key: &sql::Expr, scope: Scope<'_>) -> Result<Option<String>, SqlError> {
        if let sql::ExprKind::Column {
            table: None,
            column,
        } = &key.kind
            && let Some(item) = self.named(column)?
        {
            return Ok(item.alias.clone());
        }
        let lowered = scope.expr(key)?;
        let same = self.items.iter().find(|item| item.expr == lowered);
        Ok(same.and_then(|item| item.alias.clone()))
    }

    /// What the `GROUP BY` key `key` groups by.
    ///
    /// A bare name is a column of a table first, as PostgreSQL reads it here, and an output
    /// column when no table declares it; a number is the output column at that position.
    fn key(&self, key: &sql::Expr, scope: Scope<'_>) -> Result<Expr, SqlError> {
        if let sql::ExprKind::Literal(Value::Int64(position)) = &key.kind {
            return Ok(self.item_at(*position)?.expr.clone());
        }
        if let sql::ExprKind::Column {
            table: None,
            column,
        } = &key.kind
            && !scope.tables().iter().any(|table| table.declares(column))
            && let Some(item) = self.named(column)?
        {
            return Ok(item.expr.clone());
        }
        scope.expr(key)
    }

    /// The item at the 1-based `position`.
    fn item_at(&self, position: i64) -> Result<&ReturnItem, SqlError> {
        usize::try_from(position)
            .ok()
            .and_then(|position| position.checked_sub(1))
            .and_then(|index| self.items.get(index))
            .ok_or_else(|| SqlError::Position(position.to_string()))
    }

    /// `ORDER BY`, reading output columns by name or position where it names them.
    fn order_by(
        &self,
        keys: &[sql::OrderKey],
        scope: Scope<'_>,
    ) -> Result<OrderByClause, SqlError> {
        let items = keys
            .iter()
            .map(|key| {
                let expr = if let sql::ExprKind::Literal(Value::Int64(position)) = &key.expr.kind {
                    let item = self.item_at(*position)?;
                    item.alias
                        .clone()
                        .map_or_else(|| item.expr.clone(), variable)
                } else {
                    match self.alias_of(&key.expr, scope)? {
                        Some(alias) => variable(alias),
                        None => scope.expr(&key.expr)?,
                    }
                };
                Ok(SortItem {
                    span: Span::DUMMY,
                    expr,
                    direction: key.direction,
                    null_order: key.nulls,
                })
            })
            .collect::<Result<_, SqlError>>()?;
        Ok(OrderByClause {
            span: Span::DUMMY,
            items,
        })
    }

    /// `GROUP BY`.
    fn group_by(
        &self,
        keys: &[sql::Expr],
        scope: Scope<'_>,
    ) -> Result<Option<GroupByClause>, SqlError> {
        if keys.is_empty() {
            return Ok(None);
        }
        let items = keys.iter().map(|key| {
            let read = self.key(key, scope)?;
            window::refuse(&read, key.at)?;
            Ok::<_, SqlError>(read)
        });
        Ok(Some(GroupByClause {
            span: Span::DUMMY,
            items: items.collect::<Result<_, _>>()?,
        }))
    }
}

/// Whether `key` is the name of one of `items`.
fn names_one(items: &[ReturnItem], key: &Expr) -> bool {
    let ExprKind::Variable(name) = &key.kind else {
        return false;
    };
    items.iter().any(|item| item.alias.as_ref() == Some(name))
}

/// Whether `expr` is made of a group of rows.
fn has_aggregate(expr: &Expr) -> bool {
    let mut has = matches!(expr.kind, ExprKind::Aggregate { .. });
    for_each_immediate_child_expr(expr, |child| has = has || has_aggregate(child));
    has
}

/// The name of a column that nothing names.
const NAMELESS: &str = "?column?";

/// The name that `target` has in the system tables; that of its entries, if it is an array.
fn type_name(target: &sql::Type) -> &'static str {
    match target {
        sql::Type::Value(target) => value_type_name(target),
        sql::Type::Object(registry) | sql::Type::Objects(registry) => match registry {
            sql::Registry::Class => "regclass",
            sql::Registry::Type => "regtype",
            sql::Registry::Namespace => "regnamespace",
            sql::Registry::Function => "regproc",
        },
    }
}

fn value_type_name(target: &ValueType) -> &'static str {
    #[expect(clippy::wildcard_enum_match_arm, reason = "SQL has no other types")]
    match target {
        ValueType::NotNull(inner) => value_type_name(inner),
        ValueType::List { element_type, .. } => value_type_name(element_type),
        ValueType::Bool { .. } => "bool",
        ValueType::Int16 { .. } => "int2",
        ValueType::Int32 { .. } => "int4",
        ValueType::Int64 { .. } => "int8",
        ValueType::Float32 { .. } => "float4",
        ValueType::Float64 { .. } => "float8",
        ValueType::Decimal { .. } => "numeric",
        ValueType::Varchar { .. } => "varchar",
        ValueType::Char { .. } => "bpchar",
        ValueType::Bytes { .. } | ValueType::Binary { .. } | ValueType::Varbinary { .. } => "bytea",
        ValueType::Date => "date",
        ValueType::Time | ValueType::LocalTime { .. } => "time",
        ValueType::ZonedTime { .. } => "timetz",
        ValueType::Timestamp | ValueType::LocalDateTime { .. } => "timestamp",
        ValueType::DateTime | ValueType::ZonedDateTime { .. } => "timestamptz",
        ValueType::Duration => "interval",
        ValueType::Json => "jsonb",
        ValueType::Uuid => "uuid",
        _ => "text",
    }
}

/// What `expr` casts, however often.
fn cast(expr: &sql::Expr) -> &sql::Expr {
    if let sql::ExprKind::Cast(inner, _) | sql::ExprKind::Paren(inner) = &expr.kind {
        return cast(inner);
    }
    expr
}

/// The name SQL gives the column of an unaliased select item: a column keeps its name, a
/// function call takes the function's name, a cast of what has none the name of its type, and
/// anything else is `?column?`, as in PostgreSQL.
fn column_name(expr: &sql::Expr) -> String {
    match &expr.kind {
        sql::ExprKind::Column { column, .. } => column.folded.clone(),
        sql::ExprKind::Row(table) => table.table.clone(),
        sql::ExprKind::Function(function) => function.name.clone(),
        sql::ExprKind::Over(over) => over.function.name.clone(),
        sql::ExprKind::Paren(inner) => column_name(inner),
        sql::ExprKind::Literal(Value::Duration(..)) => "interval".to_owned(),
        sql::ExprKind::Cast(inner, target) => {
            let inner = cast(inner);
            let is_named = !matches!(
                inner.kind,
                sql::ExprKind::Case { .. } | sql::ExprKind::Literal(_)
            );
            Some(column_name(inner))
                .filter(|name| is_named && name != NAMELESS)
                .unwrap_or_else(|| type_name(target).to_owned())
        }
        sql::ExprKind::Case { .. } => String::from("case"),
        sql::ExprKind::Array(_) | sql::ExprKind::Rows(_) => String::from("array"),
        sql::ExprKind::Element(array, _) => column_name(array),
        sql::ExprKind::Exists(_) => String::from("exists"),
        sql::ExprKind::Subquery(query) => match query.items.as_slice() {
            [
                sql::SelectItem::Expr {
                    alias: Some(alias), ..
                },
            ] => alias.clone(),
            [sql::SelectItem::Expr { expr, alias: None }] => column_name(expr),
            _ => String::from(NAMELESS),
        },
        sql::ExprKind::Literal(_)
        | sql::ExprKind::Parameter(_)
        | sql::ExprKind::Not(_)
        | sql::ExprKind::Unary(..)
        | sql::ExprKind::Binary(..)
        | sql::ExprKind::IsNull(..)
        | sql::ExprKind::IsTruth(..)
        | sql::ExprKind::InList(..)
        | sql::ExprKind::InQuery(..)
        | sql::ExprKind::Between { .. } => String::from(NAMELESS),
        #[cfg(feature = "cypher")]
        sql::ExprKind::Like { .. } | sql::ExprKind::Quantified { .. } => String::from(NAMELESS),
    }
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
