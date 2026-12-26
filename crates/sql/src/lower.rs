//! SQL statements as GQL statements.
//!
//! A `SELECT` over a label becomes `MATCH (t:label) WHERE … RETURN … GROUP BY … ORDER BY …
//! OFFSET … LIMIT …`, with every returned column named the way SQL names it.

mod ddl;
mod derived;
mod distinct;
mod dml;
mod expr;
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
    CmpOp, CompositeQueryExpr, Expr, ExprKind, FilterStatement, GroupByClause, InlineProcedureCall,
    InlineProcedureScope, LimitClause, LinearQueryStatement, OffsetClause, OrderByClause,
    ResultStatement, ReturnBody, ReturnItem, ReturnStatement, SetQuantifier, SimpleQueryStatement,
    SortItem, Statement, ValueType,
};
use leaph_gql::chain::balanced;
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::for_each_immediate_child_expr;

use self::expr::Scope;
use self::function::text;
use self::recursive::Around;
use self::returning::Rows;
use self::shown::{Look, Shown};
use self::subquery::Subqueries;
use self::table::{Naming, Presence, Table, Vertex};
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
    let mut parts = from.into_parts(query, nest, selecting.into_calls(), None)?;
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

/// The `FROM` list: its tables in order, each with the condition that joins it.
struct From<'q> {
    /// The tables, in the order they bind their rows.
    tables: Vec<Table>,
    /// How each table joins the ones before it, by index.
    joins: Vec<Joined<'q>>,
    /// Where one of them is the recursive query that this is the step of.
    itself: Option<&'q sql::Itself>,
}

/// How a table joins the tables before it.
struct Joined<'q> {
    /// Whether its rows must match.
    presence: Presence,
    /// The conditions of `ON`, or those that `USING` stands for.
    on: Vec<Condition<'q>>,
}

/// One of the conditions that join a table.
enum Condition<'q> {
    /// As it is written.
    Written(&'q sql::Expr),
    /// That a column that `USING` names is the same.
    Same(Box<sql::Expr>),
}

impl Condition<'_> {
    /// The condition.
    fn expr(&self) -> &sql::Expr {
        match self {
            Self::Written(expr) => expr,
            Self::Same(expr) => expr,
        }
    }
}

/// A condition a subquery adds to its own `WHERE`.
struct Extra<'q> {
    /// The expression of the subquery it reads.
    reads: &'q sql::Expr,
    /// The condition.
    condition: Expr,
}

/// Where each condition of `ON` and `WHERE` is checked.
struct Placed {
    /// The conditions each table's `MATCH` checks, by table index.
    at: Vec<Vec<Expr>>,
    /// The calls that each table's `MATCH` comes after, for the subqueries in its conditions.
    before: Vec<Vec<SimpleQueryStatement>>,
    /// The conditions checked after every table is bound.
    after: Vec<Expr>,
}

impl<'q> From<'q> {
    /// The tables of `query`, refusing a graph table joined with another table, with the
    /// endpoints of its edge tables bound to the vertices its join conditions equate them with
    /// ([`From::join_ends`]).
    fn lower(query: &'q sql::Query, nest: Nest<'_>) -> Result<Self, SqlError> {
        let mut lowered = Self::tables(&query.from, nest)?;
        lowered.join_ends(query.filter.as_ref(), nest.outer)?;
        Ok(lowered)
    }

    /// The tables of `from`, refusing a graph table joined with another table.
    fn tables(from: &'q [sql::FromItem], nest: Nest<'_>) -> Result<Self, SqlError> {
        let mut lowered = Self {
            tables: Vec::new(),
            joins: Vec::new(),
            itself: None,
        };
        let without = Around::Past(Misrecursion::OuterJoin, nest.around);
        let mut newest = None;
        let mut graph_table = None;
        for item in from {
            let joined =
                std::iter::once((&item.first, Presence::Required, &sql::JoinCondition::All)).chain(
                    item.joins.iter().map(|join| {
                        let presence = match join.kind {
                            sql::JoinKind::Inner => Presence::Required,
                            sql::JoinKind::Left => Presence::Optional,
                        };
                        (&join.table, presence, &join.condition)
                    }),
                );
            for (table, presence, condition) in joined {
                let mut read = match &table.source {
                    sql::TableSource::Derived {
                        rows,
                        reach,
                        columns,
                    } => {
                        let before = lowered.tables.as_slice();
                        let around = match presence {
                            Presence::Required => nest.around,
                            Presence::Optional => &without,
                        };
                        let nest = Nest { around, ..nest };
                        let read = derived::table(table, (rows, *reach, columns), nest, before)?;
                        if let sql::DerivedRows::Newest(itself) = rows {
                            lowered.itself = Some(itself);
                            newest = Some(lowered.tables.len());
                        }
                        read
                    }
                    sql::TableSource::Graph(_) => {
                        nest.tally.read(Source::Own)?;
                        graph_table = Some(table.at);
                        Table::from_sql(table, nest.schema, nest.naming)?
                    }
                    sql::TableSource::Named { .. } => {
                        let read = Table::from_sql(table, nest.schema, nest.naming)?;
                        nest.tally.read(read.origin())?;
                        read
                    }
                };
                if matches!(presence, Presence::Optional) {
                    read.may_be_missing();
                }
                let on = lowered.joined_by(condition, &mut read)?;
                lowered.push(read, Joined { presence, on })?;
            }
        }
        if let Some(at) = graph_table
            && lowered.tables.len() > 1
        {
            return Err(SqlError::unsupported(Construct::Join, at));
        }
        if let Some(newest) = newest {
            lowered.bring_first(newest);
        }
        Ok(lowered)
    }

    /// Binds the table at `index`, which reads nothing of the others, before them, so that they are
    /// looked for by what it has. What joins it is asked of the table that then stands there.
    fn bring_first(&mut self, index: usize) {
        let last = index.checked_sub(1).and_then(|last| self.joins.get(last));
        if !matches!(last.map(|last| last.presence), Some(Presence::Required)) {
            return;
        }
        let table = self.tables.remove(index);
        self.tables.insert(0, table);
        let mut own = self.joins.remove(index);
        let on = std::mem::take(&mut own.on);
        self.joins.insert(0, own);
        if let Some(there) = self.joins.get_mut(index) {
            there.on.extend(on);
        }
    }

    /// The conditions that `condition` says `table` joins the tables before it by.
    fn joined_by(
        &self,
        condition: &'q sql::JoinCondition,
        table: &mut Table,
    ) -> Result<Vec<Condition<'q>>, SqlError> {
        let columns = match condition {
            sql::JoinCondition::All => return Ok(Vec::new()),
            sql::JoinCondition::On(on) => {
                return Ok(conjuncts(on).into_iter().map(Condition::Written).collect());
            }
            sql::JoinCondition::Using(columns) => columns,
        };
        let scope = Scope::new(&self.tables);
        let same = columns.iter().map(|column| {
            let of = |name: &str| sql::Expr {
                kind: sql::ExprKind::Column {
                    table: Some(sql::Qualifier {
                        schema: None,
                        table: name.to_owned(),
                    }),
                    column: column.clone(),
                },
                at: Location::START,
            };
            let before = of(scope.owner(None, column)?.name());
            let same = sql::ExprKind::Binary(
                Box::new(before),
                sql::Operator::Compare(CmpOp::Eq),
                Box::new(of(table.name())),
            );
            Ok(Condition::Same(Box::new(sql::Expr {
                kind: same,
                at: Location::START,
            })))
        });
        let same = same.collect::<Result<_, SqlError>>()?;
        for column in columns {
            table.merge(column);
        }
        Ok(same)
    }

    /// Binds each endpoint of an edge table that a join condition equates with another vertex
    /// (`p.id = l.src`, `a.dst = b.src`) to that vertex, so the edge's `MATCH` binds or starts
    /// from it instead of the planner reading both tables and comparing every pair.
    ///
    /// The condition then compares a vertex with itself, and [`From::place`] drops it. An
    /// endpoint is bound only where that keeps the meaning: both tables must match (inner
    /// joins and `WHERE`), or the edge table is the one a `LEFT JOIN` adds and the vertex is
    /// bound before it; and both tables are in the same graph.
    fn join_ends(
        &mut self,
        filter: Option<&sql::Expr>,
        outer: Option<&Scope<'_>>,
    ) -> Result<(), SqlError> {
        let mut conditions: Vec<(&sql::Expr, usize, Presence)> = Vec::new();
        for (index, joined) in self.joins.iter().enumerate() {
            let on = joined.on.iter().map(Condition::expr);
            let on = on.filter(|condition| !condition.has_subquery());
            conditions.extend(on.map(|condition| (condition, index, joined.presence)));
        }
        if let (Some(filter), Some(last)) = (filter, self.tables.len().checked_sub(1)) {
            conditions.extend(
                conjuncts(filter)
                    .into_iter()
                    .filter(|condition| !condition.has_subquery())
                    .map(|condition| (condition, last, Presence::Required)),
            );
        }
        for (condition, through, presence) in conditions {
            let Ok(lowered) = Scope::nested(self.through(through)?, outer).expr(condition) else {
                continue;
            };
            let Some([(left, own), (right, others)]) = equated(&lowered) else {
                continue;
            };
            let (Some(left), Some(right)) =
                (self.vertex(left, through), self.vertex(right, through))
            else {
                continue;
            };
            let is_same = match (own, others) {
                (None, None) => true,
                (Some(own), Some(others)) => left.vertex.is_same_by(own, &right.vertex, others),
                (Some(_), None) | (None, Some(_)) => false,
            };
            if !is_same {
                continue;
            }
            // The endpoint to bind: an edge's own one, the later one when both are.
            let (joined, onto) = match (&left.vertex, &right.vertex) {
                (Vertex::End(_), Vertex::End(_)) if left.table < right.table => (right, left),
                (Vertex::End(_), _) => (left, right),
                (_, Vertex::End(_)) => (right, left),
                (Vertex::Row(..), Vertex::Row(..)) => continue,
            };
            if !self.may_join(joined.table, onto.table, through, presence) {
                continue;
            }
            let label = match &onto.vertex {
                Vertex::Row(label, _) => Some(label),
                Vertex::End(_) => None,
            };
            // Every endpoint already bound to the one being bound moves with it.
            for table in &mut self.tables {
                table.join_ends(&joined.variable, &onto.variable, label);
            }
        }
        Ok(())
    }

    /// Whether `condition` compares an element with itself, which a join that bound an endpoint
    /// to the vertex it equates leaves behind. A table a `LEFT JOIN` adds may have no element
    /// there, and then the condition does not hold.
    fn is_identity(&self, condition: &Expr) -> bool {
        let is_there = |(variable, column): (&str, Option<&str>)| {
            let mut tables = self.tables.iter().zip(&self.joins);
            tables.any(|(table, joined)| {
                matches!(joined.presence, Presence::Required)
                    && table
                        .vertex_named(variable)
                        .is_some_and(|vertex| vertex.is_named_by(column))
            })
        };
        equated(condition).is_some_and(|[left, right]| left == right && is_there(left))
    }

    /// The vertex a table through the one at `last` binds to `variable`.
    fn vertex(&self, variable: &str, last: usize) -> Option<Found> {
        self.tables
            .iter()
            .enumerate()
            .take(last.saturating_add(1))
            .find_map(|(table, read)| {
                read.vertex_named(variable).map(|vertex| Found {
                    table,
                    variable: variable.to_owned(),
                    vertex,
                })
            })
    }

    /// Whether the edge table at `edge` may bind an endpoint to a vertex of the table at
    /// `onto`, by a condition of the `ON` of the table at `through` (or of `WHERE`), which
    /// must hold for a row as `presence` says.
    fn may_join(&self, edge: usize, onto: usize, through: usize, presence: Presence) -> bool {
        let required = |index: usize| {
            self.joins
                .get(index)
                .is_some_and(|joined| matches!(joined.presence, Presence::Required))
        };
        let same_graph = match (self.tables.get(edge), self.tables.get(onto)) {
            (Some(edge), Some(onto)) => edge.graph() == onto.graph(),
            _ => false,
        };
        let placed = match presence {
            Presence::Required => required(edge) && required(onto),
            Presence::Optional => edge == through && (onto == through || required(onto)),
        };
        same_graph && placed
    }

    /// Adds `table`, joined as `joined` says.
    fn push(&mut self, table: Table, joined: Joined<'q>) -> Result<(), SqlError> {
        if self.tables.iter().any(|seen| seen.name() == table.name()) {
            return Err(SqlError::DuplicateTable(table.name().to_owned()));
        }
        self.tables.push(table.at_place(self.tables.len()));
        self.joins.push(joined);
        Ok(())
    }

    /// The tables from the first through the one at `last`.
    fn through(&self, last: usize) -> Result<&[Table], SqlError> {
        self.tables.get(..=last).ok_or_else(|| SqlError::NoTable {
            name: last.to_string(),
        })
    }

    /// Where each condition of every `ON`, of `filter` and `extra` is checked.
    ///
    /// A condition is checked by the first `MATCH` that is not optional and comes no earlier than
    /// every table it reads, so rows are dropped as soon as they can be; GQL plans each `MATCH`
    /// on its own, so a condition left until the end would not filter the tables it reads
    /// before the later ones are scanned. A `LEFT JOIN`'s `ON` stays with its `OPTIONAL MATCH`,
    /// where it decides only whether that table matched. A condition with a subquery is checked
    /// at the end, once the subquery's call has bound its result.
    fn place(
        &self,
        filter: Option<&sql::Expr>,
        outer: Option<&Scope<'_>>,
        filtering: &Subqueries<'_>,
        extra: Option<Extra<'_>>,
    ) -> Result<Placed, SqlError> {
        let mut placed = Placed {
            at: self.tables.iter().map(|_| Vec::new()).collect(),
            before: Vec::with_capacity(self.tables.len()),
            after: Vec::new(),
        };
        for (index, joined) in self.joins.iter().enumerate() {
            let scope = Scope::nested(self.through(index)?, outer);
            let earlier = Scope::nested(self.tables.get(..index).unwrap_or_default(), outer);
            let joining = filtering.joining(earlier);
            for condition in joined.on.iter().map(Condition::expr) {
                if condition.has_subquery() && matches!(joined.presence, Presence::Required) {
                    let scope = scope.lowering(filtering);
                    placed.after.push(scope.condition(condition)?);
                    continue;
                }
                let lowered = scope.lowering(&joining).expr(condition)?;
                if self.is_identity(&lowered) {
                    continue;
                }
                match joined.presence {
                    Presence::Optional => {
                        if let Some(at) = placed.at.get_mut(index) {
                            at.push(lowered);
                        }
                    }
                    Presence::Required => {
                        let from = self.reads_through(condition, &lowered, index, outer)?;
                        self.put(&mut placed, lowered, from);
                    }
                }
            }
            placed.before.push(joining.into_calls());
        }
        let last = self.tables.len().checked_sub(1);
        if let Some(filter) = filter {
            let scope = Scope::nested(&self.tables, outer);
            for condition in conjuncts(filter) {
                let Some(last) = last.filter(|_| !condition.has_subquery()) else {
                    let scope = scope.lowering(filtering);
                    placed.after.push(scope.condition(condition)?);
                    continue;
                };
                let lowered = scope.expr(condition)?;
                if self.is_identity(&lowered) {
                    continue;
                }
                let from = self.reads_through(condition, &lowered, last, outer)?;
                self.put(&mut placed, lowered, from);
            }
        }
        if let Some(extra) = extra {
            match last {
                Some(last) => {
                    let reads = Scope::nested(&self.tables, outer).expr(extra.reads)?;
                    let from = self.reads_through(extra.reads, &reads, last, outer)?;
                    self.put(&mut placed, extra.condition, from);
                }
                None => placed.after.push(extra.condition),
            }
        }
        Ok(placed)
    }

    /// The first table from which on `condition`, lowered as `lowered` over the tables through
    /// `last`, reads only bound tables.
    fn reads_through(
        &self,
        condition: &sql::Expr,
        lowered: &Expr,
        last: usize,
        outer: Option<&Scope<'_>>,
    ) -> Result<usize, SqlError> {
        for earlier in 0..last {
            let scope = Scope::nested(self.through(earlier)?, outer);
            if scope.expr(condition).is_ok_and(|expr| expr == *lowered) {
                return Ok(earlier);
            }
        }
        Ok(last)
    }

    /// Puts `condition`, which reads tables through the one at `reads_through`, at the first
    /// `MATCH` that may check it.
    fn put(&self, placed: &mut Placed, condition: Expr, reads_through: usize) {
        let checker = self
            .joins
            .iter()
            .enumerate()
            .skip(reads_through)
            .find(|(_, joined)| matches!(joined.presence, Presence::Required))
            .and_then(|(index, _)| placed.at.get_mut(index));
        match checker {
            Some(at) => at.push(condition),
            None => placed.after.push(condition),
        }
    }

    /// The statements that bind the rows of every table and keep those the `WHERE` of `query`
    /// (and `extra`) accepts: one `MATCH` per table in order (`OPTIONAL MATCH` for a
    /// `LEFT JOIN`), each checking the conditions [`From::place`] gives it, the calls of the
    /// subqueries in `WHERE`, a `FILTER` for the rest, then `selecting`, the calls of the
    /// subqueries in the select list.
    fn into_parts(
        self,
        query: &sql::Query,
        nest: Nest<'_>,
        selecting: Vec<SimpleQueryStatement>,
        extra: Option<Extra<'_>>,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let filtering = Subqueries::new(nest);
        let placed = self.place(query.filter.as_ref(), nest.outer, &filtering, extra)?;
        let bound: Vec<bool> = self
            .tables
            .iter()
            .enumerate()
            .map(|(index, table)| {
                self.tables
                    .get(..index)
                    .is_some_and(|earlier| table.is_bound_by(earlier))
            })
            .collect();
        let mut parts: Vec<SimpleQueryStatement> = Vec::new();
        for ((((table, joined), conditions), calls), bound) in self
            .tables
            .into_iter()
            .zip(self.joins)
            .zip(placed.at)
            .zip(placed.before)
            .zip(bound)
        {
            parts.extend(calls);
            let condition = all(conditions);
            if bound {
                parts.extend(condition.map(filter_statement));
            } else {
                parts.extend(table.into_match(condition, joined.presence));
            }
        }
        parts.extend(filtering.into_calls());
        parts.extend(all(placed.after).map(filter_statement));
        parts.extend(selecting);
        Ok(parts)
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

/// A vertex that a variable a join condition reads is bound to.
struct Found {
    /// The index of the table that binds it.
    table: usize,
    /// The variable.
    variable: String,
    /// What the table binds there.
    vertex: Vertex,
}

/// The two elements `condition` compares: `ELEMENT_ID(a) = ELEMENT_ID(b)`, or `a.x = b.y`,
/// each a variable and the property that is read of it, if one is.
fn equated(condition: &Expr) -> Option<[(&str, Option<&str>); 2]> {
    let ExprKind::Compare {
        left,
        op: CmpOp::Eq,
        right,
    } = &condition.kind
    else {
        return None;
    };
    Some([read_of(left)?, read_of(right)?])
}

/// The variable whose element id, or a property of which, `expr` reads.
fn read_of(expr: &Expr) -> Option<(&str, Option<&str>)> {
    let (element, property) = if let ExprKind::ElementId(element) = &expr.kind {
        (element, None)
    } else if let ExprKind::PropertyAccess { expr, property } = &expr.kind {
        (expr, Some(property.as_str()))
    } else {
        return None;
    };
    if let ExprKind::Variable(name) = &element.kind {
        Some((name.as_str(), property))
    } else {
        None
    }
}

/// The conditions `sql` joins with `AND`, in order.
fn conjuncts(condition: &sql::Expr) -> Vec<&sql::Expr> {
    if let sql::ExprKind::Binary(left, sql::Operator::And, right) = &condition.kind {
        let mut found = conjuncts(left);
        found.extend(conjuncts(right));
        found
    } else {
        vec![condition]
    }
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
