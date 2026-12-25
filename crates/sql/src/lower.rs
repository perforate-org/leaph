//! SQL statements as GQL statements.
//!
//! A `SELECT` over a label becomes `MATCH (t:label) WHERE … RETURN … GROUP BY … ORDER BY …
//! OFFSET … LIMIT …`, with every returned column named the way SQL names it.

mod ddl;
mod dml;
mod expr;
pub(crate) mod returning;
mod subquery;
mod table;
#[cfg(feature = "cypher")]
mod upsert;

use std::cell::Cell;

use leaph_gql::Value;
use leaph_gql::ast::{
    CmpOp, CompositeQueryExpr, Expr, ExprKind, FilterStatement, GroupByClause, InlineProcedureCall,
    InlineProcedureScope, LimitClause, LinearQueryStatement, OffsetClause, OrderByClause,
    ResultStatement, ReturnBody, ReturnItem, ReturnStatement, SetQuantifier, SimpleQueryStatement,
    SortItem, Statement,
};
use leaph_gql::chain::balanced;
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::for_each_immediate_child_expr;

use self::expr::Scope;
use self::returning::Rows;
use self::subquery::Subqueries;
use self::table::{Naming, Presence, Table, Vertex};
use crate::error::{Construct, Location, SqlError};
use crate::schema::SchemaChange;
use crate::syntax::ast as sql;

/// The GQL statement that means `statement`, which ends in `rows` when it changes a table, and
/// what SQL calls each column it returns.
pub(crate) fn statement(
    statement: &sql::Statement,
    schema: &dyn PropertySchema,
    rows: Rows,
) -> Result<(Statement, Vec<String>), SqlError> {
    let (parts, returning) = match statement {
        sql::Statement::Query(query) => {
            let (query, columns) = self::query(query, schema)?;
            return Ok((Statement::Query(Box::new(query)), columns));
        }
        sql::Statement::Insert(insert) => dml::insert(insert, schema, rows)?,
        sql::Statement::Update(update) => dml::update(update, schema, rows)?,
        sql::Statement::Delete(delete) => dml::delete(delete, schema, rows)?,
        sql::Statement::CreateTable(_)
        | sql::Statement::AlterTable(_)
        | sql::Statement::DropTable(_) => return Err(SqlError::SchemaStatement),
    };
    let (result, columns) = returning.into_result();
    let change = Statement::Query(Box::new(linear(parts, result)));
    Ok((change, columns))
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
    /// The number the next subquery of the statement takes.
    next: &'a Cell<usize>,
    /// The scope of the query this one is a subquery of.
    outer: Option<&'a Scope<'a>>,
    /// The variables this query's tables bind.
    naming: Naming,
}

/// A query: one `SELECT` with its `ORDER BY`, `LIMIT` and `OFFSET`; and what SQL calls each
/// column.
fn query(
    query: &sql::Query,
    schema: &dyn PropertySchema,
) -> Result<(CompositeQueryExpr, Vec<String>), SqlError> {
    let next = Cell::new(0);
    let nest = Nest {
        schema,
        next: &next,
        outer: None,
        naming: Naming::AsWritten,
    };
    query_in(query, nest, Called::AsWritten)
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
) -> Result<(CompositeQueryExpr, Vec<String>), SqlError> {
    let from = From::lower(query, nest)?;
    let scope = Scope::nested(&from.tables, nest.outer);
    let selecting = Subqueries::new(nest.schema, nest.next);
    let mut selected = Selected::lower(&query.items, scope.lowering(&selecting))?;
    match called {
        Called::AsWritten => {}
        Called::Single(name) => selected.name_single(name, query.at)?,
        Called::Numbered(prefix) => {
            for (index, item) in selected.items.iter_mut().enumerate() {
                item.alias = Some(format!("{prefix}{index}"));
            }
        }
    }
    let order_by = if query.order_by.is_empty() {
        None
    } else {
        Some(selected.order_by(&query.order_by, scope)?)
    };
    let constant = Scope::new(&[]);
    let limit = query
        .limit
        .as_ref()
        .map(|count| {
            Ok::<_, SqlError>(LimitClause {
                span: Span::DUMMY,
                count: constant.expr(count)?,
            })
        })
        .transpose()?;
    let offset = query
        .offset
        .as_ref()
        .map(|count| {
            Ok::<_, SqlError>(OffsetClause {
                span: Span::DUMMY,
                skip_keyword: false,
                count: constant.expr(count)?,
            })
        })
        .transpose()?;
    let group_by = selected.group_by(&query.group_by, scope)?;
    let having = query
        .having
        .as_ref()
        .map(|having| scope.expr(having))
        .transpose()?;
    let grouped = Grouped {
        keys: group_by.as_ref().map_or(&[], |keys| keys.items.as_slice()),
        scope,
    };
    if group_by.is_some() || having.is_some() || selected.has_aggregate() {
        let returned = selected.items.iter().map(|item| &item.expr);
        let sorted = order_by.iter().flat_map(|order| &order.items);
        let sorted = sorted.map(|key| &key.expr).filter(|key| {
            let ExprKind::Variable(name) = &key.kind else {
                return true;
            };
            let mut items = selected.items.iter();
            !items.any(|item| item.alias.as_ref() == Some(name))
        });
        returned
            .chain(&having)
            .chain(sorted)
            .try_for_each(|expr| grouped.check(expr))?;
    }
    let parts = from.into_parts(query, nest, selecting.into_calls(), None)?;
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

/// The table of the `rows` that `table` derives, the first of whose columns are called `columns`.
/// It reads no other table of its `FROM`.
fn derived(
    table: &sql::TableRef,
    (rows, columns): (&sql::DerivedRows, &[sql::Name]),
    nest: Nest<'_>,
) -> Result<Table, SqlError> {
    let n = nest.next.get();
    nest.next.set(n.saturating_add(1));
    let (bound, reads) = match rows {
        sql::DerivedRows::Query(query) => called_rows(query, nest, n)?,
        sql::DerivedRows::Values(rows) => values(rows, n)?,
    };
    if columns.len() > reads.len() {
        return Err(SqlError::ColumnNames {
            columns: reads.len(),
            names: columns.len(),
        });
    }
    let named = columns.iter().map(|name| Some(name.folded.clone()));
    let named = named.chain(std::iter::repeat(None));
    let columns = reads.into_iter().zip(named);
    let columns = columns.map(|((name, read), named)| (named.unwrap_or(name), read));
    let name = table.alias.clone().unwrap_or_else(|| format!("__d{n}"));
    Ok(Table::derived(name, bound, columns.collect()))
}

/// The columns of rows that a statement binds, each with what SQL calls it and what reads it.
type Reads = Vec<(String, Expr)>;

/// The call that binds the rows of `query`, number `n` of the subqueries, and its columns.
fn called_rows(
    query: &sql::Query,
    nest: Nest<'_>,
    n: usize,
) -> Result<(SimpleQueryStatement, Reads), SqlError> {
    let own = Nest {
        outer: None,
        naming: Naming::Fresh(n),
        ..nest
    };
    let prefix = format!("__d{n}_");
    let (body, names) = query_in(query, own, Called::Numbered(prefix.clone()))?;
    let reads = names.into_iter().enumerate();
    let reads = reads.map(|(index, name)| (name, variable(format!("{prefix}{index}"))));
    Ok((call(body, Presence::Required), reads.collect()))
}

/// The statement that binds each of `rows` of `VALUES`, number `n` of the subqueries, and their
/// columns.
fn values(rows: &[Vec<sql::Expr>], n: usize) -> Result<(SimpleQueryStatement, Reads), SqlError> {
    let constant = Scope::new(&[]);
    let width = rows.first().map_or(0, Vec::len);
    let row = format!("__d{n}");
    let field = |index: usize| format!("column{}", index.saturating_add(1));
    let mut entries = Vec::with_capacity(rows.len());
    for values in rows {
        if values.len() != width {
            return Err(SqlError::InsertArity {
                columns: width,
                values: values.len(),
            });
        }
        let values = values.iter().enumerate();
        let fields = values.map(|(index, value)| Ok((field(index), constant.expr(value)?)));
        let fields = fields.collect::<Result<_, SqlError>>()?;
        entries.push(Expr::new(ExprKind::RecordLiteral(fields)));
    }
    let reads = (0..width).map(|index| {
        let read = ExprKind::PropertyAccess {
            expr: Box::new(variable(row.clone())),
            property: field(index),
        };
        (field(index), Expr::new(read))
    });
    let reads = reads.collect();
    Ok((returning::each(row, entries), reads))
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
    /// Refuses `expr` when it reads what may differ from row to row of a group.
    fn check(&self, expr: &Expr) -> Result<(), SqlError> {
        if self.keys.contains(expr) || matches!(expr.kind, ExprKind::Aggregate { .. }) {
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
}

/// How a table joins the tables before it.
struct Joined<'q> {
    /// Whether its rows must match.
    presence: Presence,
    /// The `ON` condition.
    on: Option<&'q sql::Expr>,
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
        };
        let mut graph_table = None;
        for item in from {
            let joined = std::iter::once((&item.first, Presence::Required, None)).chain(
                item.joins.iter().map(|join| {
                    let presence = match join.kind {
                        sql::JoinKind::Inner => Presence::Required,
                        sql::JoinKind::Left => Presence::Optional,
                    };
                    (&join.table, presence, join.on.as_ref())
                }),
            );
            for (table, presence, on) in joined {
                let read = match &table.source {
                    sql::TableSource::Derived { rows, columns } => {
                        derived(table, (rows, columns), nest)?
                    }
                    sql::TableSource::Graph(_) => {
                        graph_table = Some(table.at);
                        Table::from_sql(table, nest.schema, nest.naming)?
                    }
                    sql::TableSource::Named { .. } => {
                        Table::from_sql(table, nest.schema, nest.naming)?
                    }
                };
                lowered.push(read, Joined { presence, on })?;
            }
        }
        if let Some(at) = graph_table
            && lowered.tables.len() > 1
        {
            return Err(SqlError::unsupported(Construct::Join, at));
        }
        Ok(lowered)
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
            if let Some(on) = joined.on {
                conditions.extend(
                    conjuncts(on)
                        .into_iter()
                        .map(|c| (c, index, joined.presence)),
                );
            }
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
            after: Vec::new(),
        };
        for (index, joined) in self.joins.iter().enumerate() {
            let Some(on) = joined.on else { continue };
            let scope = Scope::nested(self.through(index)?, outer);
            for condition in conjuncts(on) {
                let lowered = scope.expr(condition)?;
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
        }
        let last = self.tables.len().checked_sub(1);
        if let Some(filter) = filter {
            let Some(last) = last else {
                return Err(SqlError::NoTable {
                    name: String::from("WHERE"),
                });
            };
            let scope = Scope::nested(&self.tables, outer);
            for condition in conjuncts(filter) {
                if condition.has_subquery() {
                    placed
                        .after
                        .push(scope.lowering(filtering).condition(condition)?);
                } else {
                    let lowered = scope.expr(condition)?;
                    if self.is_identity(&lowered) {
                        continue;
                    }
                    let from = self.reads_through(condition, &lowered, last, outer)?;
                    self.put(&mut placed, lowered, from);
                }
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
        let filtering = Subqueries::new(nest.schema, nest.next);
        let placed = match self.place(query.filter.as_ref(), nest.outer, &filtering, extra) {
            Err(SqlError::NoTable { .. }) if self.tables.is_empty() => {
                return Err(SqlError::unsupported(Construct::Clause, query.at));
            }
            other => other?,
        };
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
        for (((table, joined), conditions), bound) in self
            .tables
            .into_iter()
            .zip(self.joins)
            .zip(placed.at)
            .zip(bound)
        {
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
    names: Vec<String>,
}

impl Selected {
    /// The select list `items`, each named as SQL names its column.
    fn lower(items: &[sql::SelectItem], scope: Scope<'_>) -> Result<Self, SqlError> {
        let mut lowered = Vec::new();
        for item in items {
            match item {
                sql::SelectItem::Expr { expr, alias } => {
                    let (lowered_expr, name) =
                        if let sql::ExprKind::Column { table, column } = &expr.kind {
                            scope.column(table.as_ref(), column)?
                        } else {
                            (scope.expr(expr)?, column_name(expr))
                        };
                    lowered.push(return_item(lowered_expr, alias.clone().unwrap_or(name)));
                }
                sql::SelectItem::Star => {
                    if scope.tables().is_empty() {
                        return Err(SqlError::NoTable {
                            name: String::from("*"),
                        });
                    }
                    for table in scope.tables() {
                        for (expr, alias) in table.all_columns()? {
                            lowered.push(return_item(expr, alias));
                        }
                    }
                }
                sql::SelectItem::TableStar(qualifier) => {
                    for (expr, alias) in scope.table(qualifier.clone())?.all_columns()? {
                        lowered.push(return_item(expr, alias));
                    }
                }
            }
        }
        let names = lowered.iter().filter_map(|item| item.alias.clone());
        let names: Vec<String> = names.collect();
        for (index, item) in lowered.iter_mut().enumerate() {
            let name = names.get(index);
            if names
                .iter()
                .take(index)
                .any(|earlier| Some(earlier) == name)
            {
                item.alias = Some(format!("__c{index}"));
            }
        }
        Ok(Self {
            items: lowered,
            names,
        })
    }

    /// Whether an item is made of a group of rows.
    fn has_aggregate(&self) -> bool {
        self.items.iter().any(|item| has_aggregate(&item.expr))
    }

    /// Names the one returned item `name`, as a scalar subquery returns its value.
    fn name_single(&mut self, name: String, at: Location) -> Result<(), SqlError> {
        match self.items.as_mut_slice() {
            [item] => {
                item.alias = Some(name.clone());
                self.names = vec![name];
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
        let mut called = items.filter(|(_, name)| **name == column.folded);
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
        let items = keys.iter().map(|key| self.key(key, scope));
        Ok(Some(GroupByClause {
            span: Span::DUMMY,
            items: items.collect::<Result<_, _>>()?,
        }))
    }
}

/// Whether `expr` is made of a group of rows.
fn has_aggregate(expr: &Expr) -> bool {
    let mut has = matches!(expr.kind, ExprKind::Aggregate { .. });
    for_each_immediate_child_expr(expr, |child| has = has || has_aggregate(child));
    has
}

/// The name SQL gives the column of an unaliased select item: a column keeps its name, a
/// function call takes the function's name, and anything else is `?column?`, as in PostgreSQL.
fn column_name(expr: &sql::Expr) -> String {
    match &expr.kind {
        sql::ExprKind::Column { column, .. } => column.folded.clone(),
        sql::ExprKind::Function(function) => function.name.clone(),
        sql::ExprKind::Paren(inner) | sql::ExprKind::Cast(inner, _) => column_name(inner),
        sql::ExprKind::Case { .. } => String::from("case"),
        sql::ExprKind::Array(_) => String::from("array"),
        sql::ExprKind::Exists(_) => String::from("exists"),
        sql::ExprKind::Subquery(query) => match query.items.as_slice() {
            [
                sql::SelectItem::Expr {
                    alias: Some(alias), ..
                },
            ] => alias.clone(),
            [sql::SelectItem::Expr { expr, alias: None }] => column_name(expr),
            _ => String::from("?column?"),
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
        | sql::ExprKind::Between { .. } => String::from("?column?"),
        #[cfg(feature = "cypher")]
        sql::ExprKind::Like { .. } | sql::ExprKind::Quantified { .. } => String::from("?column?"),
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
