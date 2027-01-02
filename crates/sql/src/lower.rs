//! SQL statements as GQL statements.
//!
//! A `SELECT` over a label becomes `MATCH (t:label) WHERE … RETURN … GROUP BY … ORDER BY …
//! OFFSET … LIMIT …`, with every returned column named the way SQL names it.

mod aim;
mod arguments;
mod aside;
mod day;
mod ddl;
mod derived;
mod distinct;
mod dml;
mod domain;
mod expr;
mod fitting;
mod fresh;
mod from;
mod function;
mod grant;
mod grouping;
mod known;
mod label;
mod merge;
mod overloaded;
mod part;
mod parted;
mod placing;
mod recursive;
pub(crate) mod returning;
mod routine;
mod row;
mod search;
mod several;
mod shown;
mod staged;
mod steps;
mod subquery;
mod system;
mod table;
mod tally;
mod trigger;
mod tuple;
pub(crate) mod type_name;
#[cfg(feature = "cypher")]
mod upsert;
mod window;

use std::collections::BTreeSet;
use std::rc::Rc;

pub(crate) use self::routine::spelt;
use self::row::{Fields, sort_item};
use leaph_gql::Value;
use leaph_gql::ast::{
    CompositeQueryExpr, Expr, ExprKind, FilterStatement, GroupByClause, InlineProcedureCall,
    InlineProcedureScope, LimitClause, LinearQueryStatement, OffsetClause, OrderByClause,
    ResultStatement, ReturnBody, ReturnItem, ReturnStatement, SetQuantifier, SimpleQueryStatement,
    Statement, ValueType,
};
use leaph_gql::chain::balanced;
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql_planner::{
    collect_expr_variables, for_each_immediate_child_expr, map_immediate_children_expr,
};

use self::aside::Held;
use self::distinct::{Chosen, Part};
use self::expr::Scope;
use self::from::From;
pub(crate) use self::function::is_there;
use self::function::text;
use self::grouping::{Told, add_settled};
use self::parted::Field;
use self::placing::placed;
use self::recursive::Around;
use self::returning::Rows;
use self::shown::{Look, Shown};
pub(crate) use self::steps::is_of_rows;
use self::subquery::Subqueries;
use self::table::{Naming, Presence};
use self::tally::Tally;
use self::window::{Carried, Carrying, Windows};
use crate::error::{Amiss, Clause, Construct, Location, Misrecursion, Position, SqlError};
use crate::label::ranked;
use crate::schema::SchemaChange;
use crate::syntax::ast as sql;
use crate::{Lowered, Placed, Source};

/// What a statement was lowered to.
pub(crate) struct Stated {
    /// It in GQL.
    pub(crate) lowered: Lowered,
    /// What SQL says of each column.
    pub(crate) headings: Vec<Heading>,
}

/// The names of `headings`, and what SQL says of them.
fn told(headings: Vec<Heading>) -> (Vec<String>, Vec<Look>) {
    let headings = headings.into_iter();
    headings.map(|heading| (heading.name, heading.look)).unzip()
}

/// The GQL statement that means `whole`, which ends in `rows` when it changes a table. It is
/// known to ask `source`, if it is.
///
/// One that reads tables of the graph and asks the system is given the rows of the tables of the
/// latter. That is found out by reading both, and it is lowered again then. It reads these `fields`
/// of values that are rows.
pub(crate) fn statement(
    whole: &sql::Whole,
    schema: &dyn PropertySchema,
    (rows, source): (Rows, Option<Source>),
    fields: &BTreeSet<String>,
) -> Result<Stated, SqlError> {
    let sql::Statement::Invoke(invoke) = &whole.statement else {
        return told_of((whole, &whole.statement), schema, (rows, source), fields);
    };
    let mut stated = told_of((whole, &invoke.does), schema, (rows, source), fields)?;
    if invoke.gives == sql::Answers::Nothing {
        stated.headings.clear();
        if let Lowered::Gql { columns, .. } = &mut stated.lowered {
            columns.clear();
        }
        if let Lowered::Calls(calls) = &mut stated.lowered {
            calls.columns.clear();
        }
    }
    Ok(stated)
}

/// The same of what `does` it, which is the statement or stands in it for that.
fn told_of(
    (whole, does): (&sql::Whole, &sql::Statement),
    schema: &dyn PropertySchema,
    (rows, source): (Rows, Option<Source>),
    fields: &BTreeSet<String>,
) -> Result<Stated, SqlError> {
    let calls = if let sql::Statement::Calls(calls) = does {
        if calls.given.is_none() {
            return staged::calls(calls, None, schema);
        }
        Some(calls)
    } else {
        None
    };
    let stated = match stated((whole, does), schema, (rows, source), fields) {
        Err(SqlError::MixedSources) => stated(
            (whole, does),
            schema,
            (rows, Some(Source::Both(Vec::new()))),
            fields,
        ),
        stated => stated,
    };
    match calls {
        Some(calls) => staged::calls(calls, Some(stated?), schema),
        None => stated,
    }
}

/// The same, whose tables of the system are read as `source` says. Of one that calls functions
/// which do something it is what is asked before.
fn stated(
    (whole, does): (&sql::Whole, &sql::Statement),
    schema: &dyn PropertySchema,
    (rows, source): (Rows, Option<Source>),
    fields: &BTreeSet<String>,
) -> Result<Stated, SqlError> {
    let tally = Tally::of(source, fields, whole.length);
    let mut before = Vec::with_capacity(whole.asides.len());
    let mut asides = Vec::with_capacity(whole.asides.len());
    let nest = Nest {
        schema,
        tally: &tally,
        outer: None,
        naming: Naming::AsWritten,
        around: &Around::Nothing,
        asides: &[],
        merged: None,
    };
    for one in &whole.asides {
        let (statements, returned) = aside::of(
            one,
            Nest {
                asides: &asides,
                ..nest
            },
        )?;
        before.extend(statements);
        asides.push(returned);
    }
    let nest = Nest {
        asides: &asides,
        ..nest
    };
    let (mut query, headings) = match does {
        sql::Statement::Query(query) => {
            let Queried { body, headings, .. } = query_in(query, nest, Called::AsWritten)?;
            (body, headings)
        }
        sql::Statement::Calls(calls) => {
            let given = calls.given.as_ref();
            let given =
                given.ok_or_else(|| SqlError::unsupported(Construct::Function, calls.answer.at))?;
            let Queried { body, headings, .. } = query_in(given, nest, Called::AsWritten)?;
            (body, headings)
        }
        sql::Statement::Change(change) => {
            tally.read_own()?;
            let changed = dml::change(change, change.returning(), nest, rows)?;
            let ended = changed.ending(Selected::show);
            before.extend(ended.before);
            (ended.body, ended.headings)
        }
        // What it does stands where a whole statement does.
        sql::Statement::Invoke(_)
        | sql::Statement::CreateTable(_)
        | sql::Statement::FillTable(_)
        | sql::Statement::LikeTable(_)
        | sql::Statement::AlterTable(_)
        | sql::Statement::DropTable(_)
        | sql::Statement::CreateIndex(_)
        | sql::Statement::DropIndex(_)
        | sql::Statement::CreateSequence(_)
        | sql::Statement::AlterSequence(_)
        | sql::Statement::DropSequence(_)
        | sql::Statement::CreateView(_)
        | sql::Statement::DropView(_)
        | sql::Statement::RefreshView(_)
        | sql::Statement::DropMaterializedView(_)
        | sql::Statement::CreateType(_)
        | sql::Statement::AlterType(_)
        | sql::Statement::DropType(_)
        | sql::Statement::CreateDomain(_)
        | sql::Statement::AlterDomain(_)
        | sql::Statement::DropDomain(_)
        | sql::Statement::CreateFunction(_)
        | sql::Statement::DropFunction(_)
        | sql::Statement::CreateTrigger(_)
        | sql::Statement::DropTrigger(_)
        | sql::Statement::CreateSchema(_)
        | sql::Statement::DropSchema(_)
        | sql::Statement::Comment(_)
        | sql::Statement::Rename(_)
        | sql::Statement::Truncate(_) => return Err(SqlError::SchemaStatement),
        sql::Statement::Grant(_) => return Err(SqlError::GrantStatement),
    };
    query.left.parts.splice(..0, before);
    let columns = headings.iter().map(|heading| heading.name.clone());
    let lowered = Lowered::Gql {
        statement: Statement::Query(Box::new(query)),
        columns: columns.collect(),
        source: tally.into_source(),
    };
    Ok(Stated { lowered, headings })
}

/// What `statement` does to anything but data, or `None` for one that reads or writes that.
pub(crate) fn beside_data(
    statement: &sql::Statement,
    schema: &dyn PropertySchema,
) -> Result<Option<Lowered>, SqlError> {
    if let sql::Statement::Grant(grant) = statement {
        return grant::granting(grant, schema).map(|granting| Some(Lowered::Granting(granting)));
    }
    schema_change(statement, schema).map(|change| change.map(Lowered::Schema))
}

/// The schema change `statement` makes, or `None` for a statement that makes none.
fn schema_change(
    statement: &sql::Statement,
    schema: &dyn PropertySchema,
) -> Result<Option<SchemaChange>, SqlError> {
    match statement {
        sql::Statement::CreateTable(create) => ddl::create_table(create, schema).map(Some),
        sql::Statement::FillTable(fill) => Ok(Some(SchemaChange::FillTable(fill.clone()))),
        sql::Statement::LikeTable(like) => Ok(Some(SchemaChange::LikeTable(like.clone()))),
        sql::Statement::AlterTable(alter) => ddl::alter_table(alter, schema).map(Some),
        sql::Statement::DropTable(drop) => ddl::drop_tables(drop, schema).map(Some),
        sql::Statement::CreateIndex(create) => ddl::create_index(create, schema).map(Some),
        sql::Statement::DropIndex(drop) => Ok(Some(SchemaChange::DropIndex(ddl::dropped(drop)))),
        sql::Statement::CreateSequence(create) => ddl::create_sequence(create, schema).map(Some),
        sql::Statement::AlterSequence(alter) => ddl::alter_sequence(alter, schema).map(Some),
        sql::Statement::DropSequence(drop) => {
            Ok(Some(SchemaChange::DropSequence(ddl::dropped(drop))))
        }
        sql::Statement::CreateView(create) => Ok(Some(SchemaChange::CreateView(create.clone()))),
        sql::Statement::DropView(drop) => Ok(Some(SchemaChange::DropView(ddl::dropped(drop)))),
        sql::Statement::RefreshView(refresh) => {
            Ok(Some(SchemaChange::RefreshView(refresh.clone())))
        }
        sql::Statement::DropMaterializedView(drop) => {
            Ok(Some(SchemaChange::DropMaterializedView(ddl::dropped(drop))))
        }
        sql::Statement::CreateType(create) => Ok(Some(SchemaChange::CreateType(create.clone()))),
        sql::Statement::AlterType(alter) => Ok(Some(SchemaChange::AlterType(alter.clone()))),
        sql::Statement::DropType(drop) => Ok(Some(SchemaChange::DropType(ddl::dropped(drop)))),
        sql::Statement::CreateDomain(create) => domain::create(create, schema)
            .map(SchemaChange::CreateDomain)
            .map(Some),
        sql::Statement::AlterDomain(alter) => domain::alter(alter, schema)
            .map(SchemaChange::AlterDomain)
            .map(Some),
        sql::Statement::DropDomain(drop) => Ok(Some(SchemaChange::DropDomain(ddl::dropped(drop)))),
        sql::Statement::CreateFunction(create) => routine::create(create, schema)
            .map(SchemaChange::CreateFunction)
            .map(Some),
        sql::Statement::DropFunction(drop) => Ok(Some(SchemaChange::DropFunction(drop.clone()))),
        sql::Statement::CreateTrigger(create) => trigger::create(create, schema)
            .map(Box::new)
            .map(SchemaChange::CreateTrigger)
            .map(Some),
        sql::Statement::DropTrigger(drop) => Ok(Some(SchemaChange::DropTrigger(drop.clone()))),
        sql::Statement::CreateSchema(create) => {
            Ok(Some(SchemaChange::CreateSchema(create.clone())))
        }
        sql::Statement::DropSchema(drop) => Ok(Some(SchemaChange::DropSchema(ddl::dropped(drop)))),
        sql::Statement::Comment(comment) => ddl::comment(comment, schema).map(Some),
        sql::Statement::Rename(rename) => ddl::rename(rename, schema).map(Some),
        sql::Statement::Truncate(truncate) => ddl::truncate(truncate, schema).map(Some),
        sql::Statement::Query(_)
        | sql::Statement::Calls(_)
        | sql::Statement::Change(_)
        | sql::Statement::Invoke(_)
        | sql::Statement::Grant(_) => Ok(None),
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
    /// What the changes returned that `WITH` names before the statement.
    asides: &'a [Held],
    /// The rows of the `MERGE` of which it is a part.
    merged: Option<&'a Held>,
}

impl Nest<'_> {
    /// What has the rest of an `INSERT` find what those that `WITH` names beside it added, if any
    /// are: rows may name it, as those of an edge table name its ends.
    fn catching_up(&self) -> Option<SimpleQueryStatement> {
        (!self.asides.is_empty()).then_some(SimpleQueryStatement::Current(Span::DUMMY))
    }
}

/// What SQL calls a column that a query returns.
pub(crate) struct Heading {
    /// The name, which may be that of another.
    name: String,
    /// What is known of its values.
    look: Look,
    /// The place of what it is of in the select list.
    item: usize,
}

impl Heading {
    /// What is known of its values.
    pub(crate) fn into_look(self) -> Look {
        self.look
    }
}

/// A query, lowered.
struct Queried {
    /// What gives its rows.
    body: CompositeQueryExpr,
    /// What SQL calls each column.
    headings: Vec<Heading>,
    /// The fields of those that are rows, each with what it is bound to.
    fields: Vec<(String, Field)>,
    /// What its rows are.
    rows: Kind,
}

/// The variables that the columns of a query are bound to where it is called.
#[derive(Clone)]
enum Called {
    /// What SQL calls them.
    AsWritten,
    /// This, and there is but one.
    Single(String),
    /// This, and there is but one, which is the document of a row where it is one.
    Document(String),
    /// This and the number of each.
    Numbered(String),
    /// The same, and so are the fields of a column that is a row, if they are among these.
    Parted(String, Rc<BTreeSet<String>>),
}

/// `query` where `nest` says, its columns `called` so.
///
/// That a subquery makes a value of all its rows is found when that is lowered, and then it is
/// begun anew: once at most, as it is known from then on.
fn query_in(query: &sql::Query, nest: Nest<'_>, called: Called) -> Result<Queried, SqlError> {
    let was_whole = is_whole(query, nest);
    let tried = queried(query, nest, called.clone()).map_err(|why| placed(why, query));
    if tried.is_ok() || was_whole || !is_whole(query, nest) {
        return tried;
    }
    nest.tally.look_anew();
    queried(query, nest, called).map_err(|why| placed(why, query))
}

/// That `column` may be any of several.
fn ambiguous(column: &sql::Name) -> SqlError {
    SqlError::AmbiguousColumn {
        column: column.written.clone(),
        at: column.at,
    }
}

/// Whether a subquery is known to make a value of all rows of `query`.
fn is_whole(query: &sql::Query, nest: Nest<'_>) -> bool {
    query.written_at().is_some_and(|at| nest.tally.is_whole(at))
}

/// The same, by what is known of it so far.
fn queried(query: &sql::Query, nest: Nest<'_>, called: Called) -> Result<Queried, SqlError> {
    if query.items.is_empty() && !matches!(called, Called::Numbered(_) | Called::Parted(..)) {
        return Err(SqlError::unsupported(Construct::Clause, query.at));
    }
    let from = From::lower(query, nest)?;
    let scope = Scope::nested(&from.tables, nest.outer);
    let asked = Asked::of(query, scope, nest);
    let mut windows = Windows::of(query, scope, nest.tally)?;
    let computed = scope.windowed(&windows);
    let called = if let Called::Parted(prefix, _) = &called
        && asked.kind == Kind::Groups
    {
        // Only what they are grouped by is still there.
        Called::Numbered(prefix.clone())
    } else {
        called
    };
    let mut selected = Selected::lower(&query.items, &called, |index| {
        // What the rows are grouped by is asked before they are.
        if is_grouped_by(query, index) {
            computed.lowering(&asked.before)
        } else {
            asked.of_groups(computed, &asked.after)
        }
    })?;
    let is_shown = matches!(called, Called::AsWritten);
    selected.call(called, query.at)?;
    let mut order_by = if query.order_by.is_empty() {
        None
    } else {
        Some(selected.order_by(&query.order_by, asked.of_groups(computed, &asked.after))?)
    };
    let (limit, offset, part) = part_of(query, scope)?;
    let mut group_by = selected.group_by(query.group_by.as_ref(), scope)?;
    let mut having = match &query.having {
        Some(having) => {
            let scope = asked.of_groups(scope, &asked.having);
            Scope::fit_groups(having, Position::Having)?;
            Some(scope.truth(having, Position::Having)?)
        }
        None => None,
    };
    let has_aggregate = selected.has_aggregate() || windows.has_aggregate();
    if asked.kind == Kind::Groups && (!has_aggregate || selected.is_fixed_beside()) {
        // All rows are one group, though nothing may be reckoned of it, or something beside that
        // would tell groups apart if there is a row.
        let _whole = group_by.get_or_insert(GroupByClause {
            span: Span::DUMMY,
            items: Vec::new(),
            sets: Vec::new(),
        });
    }
    if let Some(itself) = &from.itself
        && (having.is_some() || has_aggregate || is_whole(query, nest))
    {
        let items = query.items.iter().filter_map(sql::SelectItem::expr);
        let mut all = items.chain(&query.having);
        let aggregate = all.find_map(|expr| expr.find(&subquery::is_aggregated));
        let at = aggregate.map_or(itself.at, |aggregate| aggregate.at);
        return Err(itself.refused_at(at, Misrecursion::Aggregate));
    }
    let rows = asked.kind;
    let is_grouped = rows == Kind::Groups;
    let has_windows = !windows.is_empty();
    let calls = from.tables.iter().filter(|table| table.is_listed()).count();
    // The rows of a call in the select list come after groups and windows.
    let most = usize::from(!is_grouped && !has_windows);
    if calls.saturating_add(usize::from(asked.has_rows())) > most {
        return Err(SqlError::unsupported(Construct::Function, query.at));
    }
    let keys = selected.distinct_on(query, computed)?;
    let mut chosen = Chosen::new(keys, part);
    let mut parts = if is_grouped {
        let read = Read {
            selected: &mut selected,
            order_by: order_by.as_mut(),
            windows: &mut windows,
            chosen: &mut chosen,
        };
        groups_in((from, asked), nest, read, (&mut group_by, &mut having))?
    } else {
        from.into_parts(nest, asked.before.into_calls(), None)?
    };
    parts.extend(windows.into_statements());
    parts.extend(chosen.into_statements(order_by.as_ref(), &selected.items, nest.tally));
    if is_shown {
        selected.show();
    }
    let items = std::mem::take(&mut selected.items);
    let body = ReturnBody::Items {
        items,
        group_by,
        having,
        order_by,
        limit,
        offset,
    };
    Ok(answered((query, rows), parts, body, selected))
}

/// What gives the `rows` of `query`: `parts` and then `body`, which returns what is `selected`.
fn answered(
    (query, rows): (&sql::Query, Kind),
    parts: Vec<SimpleQueryStatement>,
    body: ReturnBody,
    selected: Selected,
) -> Queried {
    let body = linear(
        parts,
        Some(ResultStatement::Return(Box::new(ReturnStatement {
            span: Span::DUMMY,
            set_quantifier: query.quantifier,
            body,
        }))),
    );
    Queried {
        body,
        headings: selected.names,
        fields: selected.fields,
        rows,
    }
}

/// What is read of groups.
struct Read<'r, 'w> {
    /// What is returned.
    selected: &'r mut Selected,
    /// What that is sorted by.
    order_by: Option<&'r mut OrderByClause>,
    /// The windows.
    windows: &'r mut Windows<'w>,
    /// Which of them are given.
    chosen: &'r mut Chosen,
}

impl<'w> Read<'_, 'w> {
    /// The same, for less long.
    fn again(&mut self) -> Read<'_, 'w> {
        Read {
            selected: self.selected,
            order_by: self.order_by.as_deref_mut(),
            windows: self.windows,
            chosen: self.chosen,
        }
    }
}

/// The statements that give the rows of `from` for what `read` has to be of the groups that
/// `group_by` makes of them and `having` leaves; both are taken by a statement among them where
/// something is `asked` of a group.
fn groups_in(
    (from, mut asked): (From<'_>, Asked<'_>),
    nest: Nest<'_>,
    mut read: Read<'_, '_>,
    (group_by, having): (&mut Option<GroupByClause>, &mut Option<Expr>),
) -> Result<Vec<SimpleQueryStatement>, SqlError> {
    if let Some(group_by) = group_by {
        let tables = (from.tables.as_slice(), nest.schema);
        add_settled(group_by, tables, read.again(), having.as_mut(), &mut asked)?;
    }
    let told = Told::of(group_by.as_mut(), nest.tally);
    told.read(read.again(), having.as_mut(), &mut asked)?;
    let named = told.into_statement(group_by.as_mut());
    let grouped = Grouped {
        keys: group_by.as_ref().map_or(&[], |keys| keys.items.as_slice()),
        scope: Scope::nested(&from.tables, nest.outer),
    };
    let groups = grouped.read(read, having, &asked)?;
    let of_rows = |calls| {
        let mut parts = from.into_parts(nest, calls, None)?;
        parts.extend(named);
        Ok(parts)
    };
    asked.around(of_rows, groups, (group_by, having))
}

/// `LIMIT` and `OFFSET` of `query`, or what stands for both where the rows beside the last are kept.
fn part_of(
    query: &sql::Query,
    scope: Scope<'_>,
) -> Result<(Option<LimitClause>, Option<OffsetClause>, Option<Part>), SqlError> {
    let constant = Scope::new(&[]);
    let count = |count: &sql::Expr, place| {
        constant.fit_rows(count, place)?;
        scope.fit_count(count, place)?;
        let count = constant.expr(count)?;
        let whole = crate::catalog::ColumnType::Int8.value_type();
        Ok::<_, SqlError>(crate::literal::beside(count, &whole))
    };
    let offset = query.offset.as_ref();
    let offset = offset.map(|offset| count(offset, Position::Offset));
    let offset = offset.transpose()?;
    let limit = query.limit.as_ref();
    let limit = limit.map(|limit| {
        let count = count(&limit.count, Position::Limit)?;
        Ok::<_, SqlError>((count, limit.ties))
    });
    let limit = match limit.transpose()? {
        Some((count, sql::Ties::Kept)) => {
            // Without a number none are left out.
            let none = Expr::int(0);
            let offset = offset.map_or(none.clone(), |offset| {
                Expr::new(ExprKind::Coalesce(vec![offset, none]))
            });
            return Ok((None, None, Some(Part { count, offset })));
        }
        limit => limit.map(|(count, _)| LimitClause {
            span: Span::DUMMY,
            count,
        }),
    };
    let offset = offset.map(|count| OffsetClause {
        span: Span::DUMMY,
        skip_keyword: false,
        count,
    });
    Ok((limit, offset, None))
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

/// The subqueries of a query, by when they are asked.
struct Asked<'a> {
    /// Those of each row.
    before: Subqueries<'a>,
    /// Those of each group that say which of these are left.
    having: Subqueries<'a>,
    /// Those of each group that is left.
    after: Subqueries<'a>,
    /// What the latter two read of the groups.
    carrying: Carrying<'a>,
    /// Whether there are groups.
    kind: Kind,
    /// Where the query is written.
    at: Option<Location>,
}

/// What the rows of a query are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Those of its tables.
    Rows,
    /// Groups of them.
    Groups,
}

impl<'a> Asked<'a> {
    /// None yet, of `query`, which is lowered where `nest` says and reads the tables in `scope`.
    fn of(query: &sql::Query, scope: Scope<'_>, nest: Nest<'a>) -> Self {
        let selected = query.items.iter().filter_map(sql::SelectItem::expr);
        let sorted = query.order_by.iter().map(|key| &key.expr);
        let is_grouped = query.group_by.is_some()
            || query.having.is_some()
            || is_whole(query, nest)
            || selected
                .chain(sorted)
                .any(|expr| expr.any(&|expr| scope.is_aggregated(expr)));
        Self {
            before: Subqueries::selecting(nest),
            having: Subqueries::new(nest),
            after: Subqueries::selecting(nest),
            carrying: Carrying::of(nest.tally),
            kind: if is_grouped { Kind::Groups } else { Kind::Rows },
            at: query.written_at(),
        }
    }

    /// `scope` for what is read of the rows of the query: where these are groups, its subqueries
    /// are `later`.
    fn of_groups<'s>(&'s self, scope: Scope<'s>, later: &'s Subqueries<'s>) -> Scope<'s> {
        match self.kind {
            Kind::Rows => scope.lowering(&self.before).may_be_whole(self.at),
            Kind::Groups => scope.lowering(later).grouped(&self.before, &self.carrying),
        }
    }

    /// Whether any is asked of a group.
    fn is_of_groups(&self) -> bool {
        !self.having.is_empty() || !self.after.is_empty()
    }

    /// Whether a function gives several rows.
    fn has_rows(&self) -> bool {
        self.before.has_rows() || self.after.has_rows()
    }

    /// The statements that make the `groups` of the rows, of which `of_rows` gives those after the
    /// calls that it is given, and ask what is asked of each. Without `groups` it is what is
    /// returned that makes them.
    fn around(
        self,
        of_rows: impl FnOnce(Vec<SimpleQueryStatement>) -> Result<Vec<SimpleQueryStatement>, SqlError>,
        groups: Option<Vec<ReturnItem>>,
        (group_by, having): (&mut Option<GroupByClause>, &mut Option<Expr>),
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let parts = of_rows(self.before.into_calls())?;
        let Some(items) = groups else {
            return Ok(parts);
        };
        let (within, after) = if self.having.is_empty() {
            (having.take(), None)
        } else {
            (None, having.take())
        };
        let mut parts = vec![groups_of(parts, items, (group_by.take(), within))];
        parts.extend(self.having.into_calls());
        parts.extend(after.map(filter_statement));
        parts.extend(self.after.into_calls());
        Ok(parts)
    }
}

/// The rows of a query that stand for groups.
struct Grouped<'a> {
    /// What the rows are grouped by: nothing, when all of them are one group.
    keys: &'a [Expr],
    /// The tables the rows are of.
    scope: Scope<'a>,
}

impl Grouped<'_> {
    /// Refuses what is `selected` of the rows, what they are sorted by or those that are left by
    /// `having`, when it reads what may differ from row to row of a group.
    ///
    /// Where there are `windows`, which are of the groups, or subqueries `asked` of each, these are
    /// to be made before: gives what the call that makes them returns, and reads that from then on.
    fn read(
        &self,
        read: Read<'_, '_>,
        having: &mut Option<Expr>,
        asked: &Asked<'_>,
    ) -> Result<Option<Vec<ReturnItem>>, SqlError> {
        having.iter().try_for_each(|expr| self.check(expr))?;
        let Read {
            selected,
            order_by,
            windows,
            chosen,
        } = read;
        if !windows.is_empty() || !chosen.is_empty() || asked.is_of_groups() {
            let carried = Carried::of(self, asked)?;
            if let Some(having) = having
                && !asked.having.is_empty()
            {
                *having = carried.read(having)?;
            }
            carried.returned(&mut selected.items, order_by)?;
            carried.windowed(windows)?;
            chosen.try_map(|key| carried.read(key))?;
            return Ok(Some(asked.carrying.items()));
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
            let column = match column {
                "" => name.clone(),
                column => format!("{name}.{column}"),
            };
            return Err(SqlError::UngroupedColumn { column, at: None });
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

/// `expr`, whose parts are what `read` makes of them.
fn try_within(
    expr: &Expr,
    read: impl Fn(&Expr) -> Result<Expr, SqlError>,
) -> Result<Expr, SqlError> {
    let mut refused = None;
    let made = map_immediate_children_expr(expr, |child| {
        read(child).unwrap_or_else(|error| {
            let _first = refused.get_or_insert(error);
            child.clone()
        })
    });
    refused.map_or(Ok(made), Err)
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
    /// The fields of those that are rows, each with what it is returned as after them.
    fields: Vec<(String, Field)>,
}

impl Selected {
    /// How many columns a query selects at most, as in PostgreSQL. `x.*, x.*` in a query within
    /// another is twice as many at each level.
    const MOST: usize = 1664;

    /// The select list `items`, each lowered in the scope that `scope_of` has for its index and
    /// named as SQL names its column.
    fn lower<'s>(
        items: &[sql::SelectItem],
        called: &Called,
        scope_of: impl Fn(usize) -> Scope<'s>,
    ) -> Result<Self, SqlError> {
        let mut lowered = Vec::new();
        let mut names: Vec<Heading> = Vec::new();
        let mut fields = Vec::new();
        let mut part = |of: usize, scope: Scope<'s>, item: (Option<&sql::Expr>, &Expr)| {
            if let Called::Parted(prefix, wanted) = called {
                let parts = scope.parted(of, item, wanted)?;
                let parts = parts.into_iter().zip(fields.len()..);
                let parts = parts.map(|(part, n)| (format!("{prefix}f{n}"), part));
                let parts: Vec<_> = parts.collect();
                fields.extend(parts);
            }
            Ok::<_, SqlError>(())
        };
        let mut push =
            |names: &mut Vec<Heading>, item: usize, read: Expr, (name, look): (String, Look)| {
                if names.len() >= Self::MOST {
                    return Err(SqlError::TooManyColumns { most: Self::MOST });
                }
                lowered.push(return_item(read, name.clone()));
                names.push(Heading { name, look, item });
                Ok(())
            };
        for (index, item) in items.iter().enumerate() {
            let scope = scope_of(index);
            match item {
                sql::SelectItem::Expr { expr, .. }
                    if matches!(called, Called::Document(_)) && scope.shown(expr).is_of_rows() =>
                {
                    let look = Look {
                        shown: Shown::Plain,
                        value_type: Some(ValueType::Json),
                    };
                    push(
                        &mut names,
                        index,
                        scope.documented(expr)?,
                        (column_name(expr), look),
                    )?;
                }
                sql::SelectItem::Expr { expr, alias } => {
                    let (lowered_expr, name) = if let sql::ExprKind::Column { table, column } =
                        &expr.kind
                        && !scope.is_row(expr)
                    {
                        scope.column(table.as_ref(), column)?
                    } else {
                        (scope.expr(expr)?, column_name(expr))
                    };
                    let name = alias.clone().unwrap_or(name);
                    part(names.len(), scope, (Some(expr), &lowered_expr))?;
                    push(&mut names, index, lowered_expr, (name, scope.look(expr)))?;
                }
                sql::SelectItem::Star => {
                    if scope.tables().is_empty() {
                        return Err(SqlError::Nothing);
                    }
                    for column in scope.all_columns()? {
                        part(names.len(), scope, (None, &column.read))?;
                        push(&mut names, index, column.read, (column.name, column.look))?;
                    }
                }
                sql::SelectItem::TableStar(qualifier) => {
                    let columns = match scope.table(qualifier) {
                        Ok(table) => table.all_columns()?,
                        Err(error) => match scope.parts(qualifier) {
                            parts if parts.is_empty() => return Err(error),
                            parts => parts,
                        },
                    };
                    for column in columns {
                        part(names.len(), scope, (None, &column.read))?;
                        push(&mut names, index, column.read, (column.name, column.look))?;
                    }
                }
            }
        }
        let mut earlier = BTreeSet::new();
        for (index, (item, own)) in lowered.iter_mut().zip(&names).enumerate() {
            // By the name of a table the rows of it are still read, where they are sorted.
            let is_table = |alias: &String| {
                let mut tables = scope_of(index).tables().iter();
                tables.any(|table| table.variable() == alias)
            };
            let is_taken = |alias: &String| earlier.contains(alias) || is_table(alias);
            if item.alias.as_ref().is_some_and(is_taken) {
                item.alias = Some(format!("__c{index}"));
            }
            let _is_new = earlier.insert(&own.name);
        }
        Ok(Self {
            items: lowered,
            names,
            fields,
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

    /// Whether an item is not made of a group and is read of something: of a query around this one,
    /// where nothing says what the rows are grouped by.
    fn is_fixed_beside(&self) -> bool {
        let mut items = self.items.iter().map(|item| &item.expr);
        items.any(|expr| !has_aggregate(expr) && !collect_expr_variables(expr).is_empty())
    }

    /// Names the items as they are `called` where the query is.
    fn call(&mut self, called: Called, at: Location) -> Result<(), SqlError> {
        match called {
            Called::AsWritten => {}
            Called::Single(name) => self.name_single(&name, at)?,
            Called::Document(name) => {
                // The columns of a row that another query gives are not told apart.
                let mut names = self.names.iter();
                if names.any(|heading| heading.look.shown.is_of_rows()) {
                    return Err(SqlError::unsupported(Construct::Expression, at));
                }
                self.name_single(&name, at)?;
            }
            Called::Numbered(prefix) | Called::Parted(prefix, _) => self.number(&prefix),
        }
        Ok(())
    }

    /// Names each item `prefix` and its number.
    fn number(&mut self, prefix: &str) {
        for (index, item) in self.items.iter_mut().enumerate() {
            item.alias = Some(format!("{prefix}{index}"));
        }
        // Rows of no columns are still counted, which takes something to return.
        if self.items.is_empty() {
            self.items
                .push(return_item(Expr::int(1), format!("{prefix}none")));
        }
        let fields = self.fields.iter();
        let fields = fields.map(|(name, field)| return_item(field.read(), name.clone()));
        self.items.extend(fields);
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
            _ => Err(SqlError::SubqueryArity {
                amiss: Amiss::Several,
                at,
            }),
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
            Err(ambiguous(column))
        }
    }

    /// What the `ORDER BY` key `key` reads: the alias of the returned item that it names or
    /// computes, if any.
    ///
    /// A bare name matches an output column first, as `ORDER BY` reads it in PostgreSQL; any
    /// other expression matches a returned item that computes the same.
    fn sorted_by(&self, key: &sql::Expr, scope: Scope<'_>) -> Result<Expr, SqlError> {
        if let sql::ExprKind::Literal(Value::Int64(position)) = &key.kind {
            return Ok(returned(self.item_at((Clause::OrderBy, key), *position)?));
        }
        if let sql::ExprKind::Column {
            table: None,
            column,
        } = &key.kind
            && let Some(item) = self.named(column)?
        {
            return Ok(returned(item));
        }
        self.computed(key, scope)
    }

    /// What `DISTINCT ON` of `query` keeps the first row of each of.
    fn distinct_on(&self, query: &sql::Query, scope: Scope<'_>) -> Result<Vec<Expr>, SqlError> {
        let keys = query.distinct_on.iter();
        let keys = keys.map(|key| self.key((Clause::DistinctOn, key), scope));
        let keys = keys.collect::<Result<Vec<_>, _>>()?;
        self.is_sorted_by(&keys, query, scope)?;
        Ok(keys)
    }

    /// Refuses `query` when its rows are sorted by anything else before all of `distinct`, which
    /// its `DISTINCT ON` keeps the first row of each of: which row is first would be by chance.
    fn is_sorted_by(
        &self,
        distinct: &[Expr],
        query: &sql::Query,
        scope: Scope<'_>,
    ) -> Result<(), SqlError> {
        let mut left: Vec<_> = distinct.iter().zip(&query.distinct_on).collect();
        for key in &query.order_by {
            if left.is_empty() || self.row(&key.expr, scope)?.is_some() {
                break;
            }
            let sorted = self.sorted_by(&key.expr, scope)?;
            let mut items = self.items.iter();
            let item = items.find(|item| returned(item) == sorted);
            let sorted = item.map_or(sorted, |item| item.expr.clone());
            if !distinct.contains(&sorted) {
                let [(_, first), ..] = left.as_slice() else {
                    break;
                };
                return Err(SqlError::Unsorted { at: first.at });
            }
            left.retain(|(one, _)| **one != sorted);
        }
        Ok(())
    }

    /// The type of what the `ORDER BY` key `key` [reads](Self::sorted_by).
    fn type_by(&self, key: &sql::Expr, scope: Scope<'_>) -> Option<ValueType> {
        let mut names = self.names.iter();
        let heading = if let sql::ExprKind::Literal(Value::Int64(position)) = &key.kind {
            names.nth(usize::try_from(*position).ok()?.checked_sub(1)?)
        } else if let sql::ExprKind::Column {
            table: None,
            column,
        } = &key.kind
        {
            names.find(|heading| heading.name == column.folded)
        } else {
            None
        };
        match heading {
            Some(heading) => heading.look.value_type.clone(),
            None => scope.type_of(key),
        }
    }

    /// `sql`, or the alias of the returned item that computes it, if any.
    fn computed(&self, sql: &sql::Expr, scope: Scope<'_>) -> Result<Expr, SqlError> {
        let lowered = scope.expr(sql)?;
        let same = self.items.iter().find(|item| item.expr == lowered);
        Ok(same.map_or(lowered, returned))
    }

    /// What the `key` of `clause`, a `GROUP BY` or `DISTINCT ON`, stands for.
    ///
    /// A bare name is a column of a table first, as PostgreSQL reads it here, and an output
    /// column when no table declares it; a number is the output column at that position.
    fn key(&self, (clause, key): (Clause, &sql::Expr), scope: Scope<'_>) -> Result<Expr, SqlError> {
        if let sql::ExprKind::Literal(Value::Int64(position)) = &key.kind {
            return Ok(self.item_at((clause, key), *position)?.expr.clone());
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

    /// The item at the 1-based `position`, which the `key` of `clause` is.
    fn item_at(
        &self,
        (clause, key): (Clause, &sql::Expr),
        position: i64,
    ) -> Result<&ReturnItem, SqlError> {
        usize::try_from(position)
            .ok()
            .and_then(|position| position.checked_sub(1))
            .filter(|index| *index < self.names.len())
            .and_then(|index| self.items.get(index))
            .ok_or(SqlError::Position {
                clause,
                position,
                at: key.at,
            })
    }

    /// The values of the row that the `ORDER BY` key `key` is, if it is one.
    fn row<'s>(
        &self,
        key: &'s sql::Expr,
        scope: Scope<'s>,
    ) -> Result<Option<Fields<'s>>, SqlError> {
        let refused = || SqlError::unsupported(Construct::Expression, key.at);
        let mut items = self.items.iter().zip(&self.names);
        let item = if let sql::ExprKind::Literal(Value::Int64(position)) = &key.kind {
            let item = self.item_at((Clause::OrderBy, key), *position)?;
            items.find(|(other, _)| std::ptr::eq(*other, item))
        } else if let sql::ExprKind::Column {
            table: None,
            column,
        } = &key.kind
        {
            items.find(|(_, heading)| heading.name == column.folded)
        } else {
            None
        };
        let shown = item.map_or_else(|| scope.shown(key), |(_, heading)| heading.look.shown);
        if shown != Shown::Row {
            return Ok(None);
        }
        // The values of one that is not of the tables here are not told apart.
        if let Some((item, _)) = item
            && scope.record(key)?.as_ref() != Some(&item.expr)
        {
            return Err(refused());
        }
        scope.fields(key)?.ok_or_else(refused).map(Some)
    }

    /// `ORDER BY`, reading output columns by name or position where it names them.
    fn order_by(
        &self,
        keys: &[sql::OrderKey],
        scope: Scope<'_>,
    ) -> Result<OrderByClause, SqlError> {
        let mut items = Vec::with_capacity(keys.len());
        for key in keys {
            let Some(fields) = self.row(&key.expr, scope)? else {
                let value = self.sorted_by(&key.expr, scope)?;
                let declared = self.type_by(&key.expr, scope);
                items.push(sort_item(ranked(value, declared.as_ref()), key));
                continue;
            };
            // The first value of a row that is another decides.
            for field in fields.all() {
                scope.refuse_row(field)?;
                let value = self.computed(field, scope)?;
                let value = ranked(value, scope.type_of(field).as_ref());
                items.push(sort_item(value, key));
            }
        }
        Ok(OrderByClause {
            span: Span::DUMMY,
            items,
        })
    }

    /// `GROUP BY`.
    fn group_by(
        &self,
        group_by: Option<&sql::GroupBy>,
        scope: Scope<'_>,
    ) -> Result<Option<GroupByClause>, SqlError> {
        let Some(group_by) = group_by else {
            return Ok(None);
        };
        let items = group_by.keys.iter().map(|key| {
            scope.fit_rows(key, Position::GroupBy)?;
            let read = self.key((Clause::GroupBy, key), scope)?;
            window::refuse(&read, key.at)?;
            Ok::<_, SqlError>(read)
        });
        let items = items.collect::<Result<_, _>>()?;
        Ok(Some(grouping::clause(items, group_by)))
    }
}

/// What reads the returned `item` after it is computed.
fn returned(item: &ReturnItem) -> Expr {
    let alias = item.alias.clone();
    alias.map_or_else(|| item.expr.clone(), variable)
}

/// Whether `GROUP BY` names the item at `index` of what `query` selects.
fn is_grouped_by(query: &sql::Query, index: usize) -> bool {
    let alias = match query.items.get(index) {
        Some(sql::SelectItem::Expr { alias, .. }) => alias.as_ref(),
        Some(sql::SelectItem::Star | sql::SelectItem::TableStar(_)) | None => None,
    };
    let is_it = |key: &sql::Expr| {
        if let sql::ExprKind::Literal(Value::Int64(position)) = &key.kind {
            usize::try_from(*position).ok() == index.checked_add(1)
        } else if let sql::ExprKind::Column {
            table: None,
            column,
        } = &key.kind
        {
            alias == Some(&column.folded)
        } else {
            false
        }
    };
    let mut keys = query.group_by.iter().flat_map(|group_by| &group_by.keys);
    keys.any(is_it)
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
fn type_name(target: &sql::Type) -> &str {
    match target {
        sql::Type::Value(target) => value_type_name(target),
        sql::Type::Domain(of) => of.domain().name(),
        sql::Type::Object(registry) | sql::Type::Objects(registry) => match registry {
            sql::Registry::Class => "regclass",
            sql::Registry::Type => "regtype",
            sql::Registry::Namespace => "regnamespace",
            sql::Registry::Function => "regproc",
            sql::Registry::Procedure => "regprocedure",
        },
    }
}

fn value_type_name(target: &ValueType) -> &str {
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
        ValueType::Inet => "inet",
        ValueType::Cidr => "cidr",
        ValueType::TsVector => "tsvector",
        ValueType::TsQuery => "tsquery",
        ValueType::Vector { .. } => "vector",
        ValueType::Enumerated(of) => of.name(),
        _ => "text",
    }
}

/// The name SQL gives the column of an unaliased select item, as in PostgreSQL: its own, or else
/// that of a type which it is cast to, `case`, or `?column?`.
pub(crate) fn column_name(expr: &sql::Expr) -> String {
    own_name(expr).unwrap_or_else(|| lent_name(expr))
}

/// The name that `expr` has of its own: a column keeps its name, a function call takes the
/// function's name, and a `CASE` has that of what it comes to without a test.
fn own_name(expr: &sql::Expr) -> Option<String> {
    Some(match &expr.kind {
        sql::ExprKind::Column { column, .. } => column.folded.clone(),
        sql::ExprKind::Row(table) => table.table.clone(),
        sql::ExprKind::Tuple(_) => String::from("row"),
        sql::ExprKind::Function(function) => match (function.spelling, function.args.first()) {
            (sql::Spelling::Slice, Some(sql::Argument::Value(array))) => return own_name(array),
            (sql::Spelling::Operator, _) => return None,
            (sql::Spelling::Call | sql::Spelling::Slice, _) => function.name.clone(),
        },
        sql::ExprKind::Over(over) => over.function.name.clone(),
        sql::ExprKind::Routine(call) => call.function.name.clone(),
        sql::ExprKind::Case { otherwise, .. } => return own_name(otherwise.as_deref()?),
        sql::ExprKind::Array(_) | sql::ExprKind::Rows(_) => String::from("array"),
        sql::ExprKind::Paren(inner)
        | sql::ExprKind::Cast(inner, _)
        | sql::ExprKind::Element(inner, _) => return own_name(inner),
        sql::ExprKind::Exists(_) => String::from("exists"),
        sql::ExprKind::Subquery(query) => match query.items.as_slice() {
            [
                sql::SelectItem::Expr {
                    alias: Some(alias), ..
                },
            ] => alias.clone(),
            [sql::SelectItem::Expr { expr, alias: None }] => return own_name(expr),
            _ => return None,
        },
        sql::ExprKind::Literal(_)
        | sql::ExprKind::Parameter(_)
        | sql::ExprKind::Given(..)
        | sql::ExprKind::Program(_)
        | sql::ExprKind::Raise(_)
        | sql::ExprKind::Attempt(_)
        | sql::ExprKind::Alike(..)
        | sql::ExprKind::Told(..)
        | sql::ExprKind::Not(_)
        | sql::ExprKind::Unary(..)
        | sql::ExprKind::Binary(..)
        | sql::ExprKind::IsNull(..)
        | sql::ExprKind::IsTruth(..)
        | sql::ExprKind::IsDistinct(..)
        | sql::ExprKind::InList(..)
        | sql::ExprKind::InQuery(..)
        | sql::ExprKind::Between { .. } => return None,
        #[cfg(feature = "cypher")]
        sql::ExprKind::Like { .. } | sql::ExprKind::Quantified { .. } => return None,
    })
}

/// The name of `expr`, which has none of its own, by what it is.
fn lent_name(expr: &sql::Expr) -> String {
    #[expect(clippy::wildcard_enum_match_arm, reason = "nothing else lends one")]
    match &expr.kind {
        sql::ExprKind::Paren(inner) => lent_name(inner),
        sql::ExprKind::Cast(_, target) => Placed::name(type_name(target)).to_owned(),
        sql::ExprKind::Literal(Value::Duration(..)) => "interval".to_owned(),
        sql::ExprKind::Case { .. } => String::from("case"),
        sql::ExprKind::Subquery(query) => match query.items.as_slice() {
            [sql::SelectItem::Expr { expr, alias: None }] => lent_name(expr),
            _ => String::from(NAMELESS),
        },
        _ => String::from(NAMELESS),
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

/// The statement that returns `value` and reads nothing.
pub(crate) fn returned_alone(value: Expr) -> Statement {
    let item = return_item(value, String::from("__r0"));
    let body = linear(Vec::new(), Some(returning_items(vec![item])));
    Statement::Query(Box::new(body))
}

/// A reference to the output column `alias`.
fn variable(alias: String) -> Expr {
    Expr::new(ExprKind::Variable(alias))
}
