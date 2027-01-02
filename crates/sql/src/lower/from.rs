//! The `FROM` list.
//!
//! Its tables are bound each by a `MATCH` of its own, `OPTIONAL` where a `LEFT JOIN` adds it, and
//! those that must match in the order that reads the fewest rows ([`order`]). `a RIGHT JOIN b` is `b LEFT JOIN a`. Where several tables are missing
//! together, as in `a LEFT JOIN (b JOIN c)`, an optional call binds them; and `a FULL JOIN b` is a
//! call of `a LEFT JOIN b` and, put to it, of what is in `b` alone.

mod order;
mod outer;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

use leaph_gql::Value;
use leaph_gql::ast::{
    CmpOp, Expr, ExprKind, LetBinding, LetStatement, LimitClause, SetOp, SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql_planner::linear_query_referenced_variables;

use self::outer::Columns;
use super::expr::{Scope, compare};
use super::recursive::Around;
use super::subquery::{Subqueries, count, literal};
use super::table::{Same, Table, Unnamed, Vertex};
use super::tally::Kept;
use super::{
    Nest, Presence, all, call, derived, filter_statement, linear, return_item, returning_items,
    variable,
};
use crate::error::{Construct, Flank, Location, Misrecursion, Position, SqlError};
use crate::syntax::ast as sql;

/// The `FROM` list: its tables, and what joins them.
pub(super) struct From<'q> {
    /// The tables, in the order they bind their rows.
    pub(super) tables: Vec<Table>,
    /// Where each of them was when the conditions were read, once [`From::arrange`] has moved
    /// them.
    moved: Option<Vec<usize>>,
    /// How each table joins the ones before it, by index.
    joins: Vec<Joined<'q>>,
    /// The conditions that are of no one table: those of `WHERE`, and those that join several.
    filters: Vec<Condition<'q>>,
    /// Where one of them is the recursive query that this is the step of.
    pub(super) itself: Option<&'q sql::Itself>,
    /// Who else reads the variables that the tables bind.
    readers: Readers,
}

/// How a table joins the tables before it.
#[derive(Clone)]
struct Joined<'q> {
    /// Whether its rows must match.
    presence: Presence,
    /// What binds its rows.
    bound: Bound,
    /// The conditions of `ON`, or those that `USING` stands for.
    on: Vec<Condition<'q>>,
}

/// What binds the rows of a table.
#[derive(Clone)]
enum Bound {
    /// A statement of its own.
    Own,
    /// The same, which reads the variables of the tables before it.
    Beside,
    /// This, which binds those after it too.
    By(Box<SimpleQueryStatement>),
    /// What comes before it.
    Before,
}

/// Who reads the variables that the tables of a [`From`] bind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Readers {
    /// What is lowered with them.
    Own,
    /// A statement that was lowered before the endpoints of the edges were joined, too.
    Others,
}

/// One of the conditions that join a table.
#[derive(Clone)]
struct Condition<'q> {
    /// It.
    stated: Stated<'q>,
    /// The clause that says it.
    clause: Position,
    /// The tables whose columns it may read, by index, as [`From::over`] gives them.
    over: Range<usize>,
}

/// What a condition says.
#[derive(Clone)]
enum Stated<'q> {
    /// As it is written, in its place in the clause.
    Written(&'q sql::Expr, Position),
    /// That a column that `USING` names is the same.
    Same(Rc<sql::Expr>),
}

impl Condition<'_> {
    /// Its place among what is written.
    const fn place(&self) -> Position {
        match self.stated {
            Stated::Written(_, place) => place,
            Stated::Same(_) => self.clause,
        }
    }

    /// It, of `scope`.
    fn lowered(&self, scope: Scope<'_>) -> Result<Expr, SqlError> {
        scope.fit_rows(self.expr(), self.clause)?;
        scope.truth(self.expr(), self.place())
    }

    /// The condition.
    fn expr(&self) -> &sql::Expr {
        match &self.stated {
            Stated::Written(expr, _) => expr,
            Stated::Same(expr) => expr,
        }
    }

    /// The last of the tables that it may read.
    const fn last(&self) -> usize {
        self.over.end.saturating_sub(1)
    }

    /// It, once the tables of `moved` are at `to` and after.
    fn at(self, moved: &Range<usize>, to: usize) -> Self {
        let at = |index: usize| index.saturating_sub(moved.start).saturating_add(to);
        Self {
            over: at(self.over.start)..at(self.over.end),
            ..self
        }
    }
}

/// A condition a subquery adds to its own `WHERE`.
pub(super) struct Extra<'q> {
    /// The expressions of the subquery it reads.
    pub(super) reads: Vec<&'q sql::Expr>,
    /// The condition.
    pub(super) condition: Expr,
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

/// Reads the tables of a `FROM`, in the order that they are written.
struct Reader<'n, 'q> {
    /// Where the query is lowered.
    nest: Nest<'n>,
    /// The same of a table that a join may find no row of.
    without: Around<'n>,
    /// Those that are read.
    from: From<'q>,
    /// Where a graph table is.
    graph: Option<Location>,
    /// The first of the tables that those within parentheses may read.
    seen: usize,
    /// By which a column that names no table is found.
    columns: Columns<'q>,
}

/// Two parts of a `FROM` that a join puts together, by the index that each begins at. The second
/// ends where the tables do.
#[derive(Clone, Copy)]
struct Sides {
    left: usize,
    right: usize,
}

impl<'q> Reader<'_, 'q> {
    /// The tables of `item`, any of which may be missing where `presence` says so. No row is
    /// asked for that has none of the tables `there`.
    fn item(
        &mut self,
        item: &'q sql::FromItem,
        presence: Presence,
        there: &BTreeSet<&'q str>,
    ) -> Result<(), SqlError> {
        let joined = self.columns.joined(item, there);
        let left = self.from.tables.len();
        let keeps_right =
            |join: &sql::Join| matches!(join.kind, sql::JoinKind::Right | sql::JoinKind::Full);
        let within = |joins: &[sql::Join]| {
            if joins.iter().any(keeps_right) {
                Presence::Optional
            } else {
                presence
            }
        };
        self.table(&item.first, (within(&item.joins), &joined.first), 0)?;
        let mut after = item.joins.as_slice();
        for (kind, there) in &joined.others {
            let [join, rest @ ..] = after else {
                break;
            };
            after = rest;
            let right = self.from.tables.len();
            let of_right = match join.kind {
                sql::JoinKind::Inner | sql::JoinKind::Right => within(rest),
                sql::JoinKind::Left | sql::JoinKind::Full => Presence::Optional,
            };
            let hidden = if keeps_right(join) { left..right } else { 0..0 };
            self.table(&join.table, (of_right, there), hidden.len())?;
            let sides = Sides { left, right };
            let on = self.from.joined_by(&join.condition, *kind, sides)?;
            self.from.join(*kind, sides, on, self.nest)?;
        }
        Ok(())
    }

    /// The table `table`, or the tables that it joins, which do not see the `hidden` ones before
    /// them.
    fn table(
        &mut self,
        table: &'q sql::TableRef,
        (presence, there): (Presence, &BTreeSet<&'q str>),
        hidden: usize,
    ) -> Result<(), SqlError> {
        let mut bound = Bound::Own;
        let nest = self.nest;
        let read = match &table.source {
            sql::TableSource::Joined(item) => {
                let seen = self.seen;
                if hidden > 0 {
                    self.seen = self.from.tables.len();
                }
                self.item(item, presence, there)?;
                self.seen = seen;
                return Ok(());
            }
            sql::TableSource::Derived {
                rows,
                reach,
                columns,
            } => {
                let end = self.from.tables.len().saturating_sub(hidden);
                let before = self.from.tables.get(self.seen..end).unwrap_or_default();
                let around = match presence {
                    Presence::Required => nest.around,
                    Presence::Optional => &self.without,
                };
                let nest = Nest { around, ..nest };
                let read = derived::table(table, (rows, *reach, columns), nest, before)?;
                if let sql::DerivedRows::Newest(itself) = rows {
                    self.from.itself = Some(itself);
                }
                if matches!(reach, sql::Reach::Lateral | sql::Reach::Listed) {
                    bound = Bound::Beside;
                }
                read
            }
            sql::TableSource::Graph(_) => {
                nest.tally.read_own()?;
                self.graph = Some(table.at);
                Table::from_sql(table, nest.schema, nest.naming)?
            }
            sql::TableSource::Named { .. } => {
                let read = Table::from_sql(table, nest.schema, nest.naming)?;
                match read.system() {
                    None => {
                        nest.tally.read_own()?;
                        read
                    }
                    Some(system) => match nest.tally.read_system(system)? {
                        Kept::There => read,
                        Kept::Given => read.given(system, nest.tally.take()),
                    },
                }
            }
        };
        self.from.push(read, bound)
    }
}

impl<'q> From<'q> {
    /// The tables of `query`, refusing a graph table joined with another table, with the
    /// endpoints of its edge tables bound to the vertices its join conditions equate them with
    /// ([`From::join_ends`]).
    pub(super) fn lower(query: &'q sql::Query, nest: Nest<'_>) -> Result<Self, SqlError> {
        Self::read(&query.from, None, query.filter.as_ref(), nest)
    }

    /// `table`, which a statement changes, joined with those of `others` where `filter` accepts it.
    /// The others cannot read it.
    pub(super) fn changed(
        table: Table,
        others: &'q [sql::FromItem],
        filter: Option<&'q sql::Expr>,
        nest: Nest<'_>,
    ) -> Result<Self, SqlError> {
        Self::read(others, Some(table), filter, nest)
    }

    /// `changed`, and the tables of `items`, which do not see it.
    fn read(
        items: &'q [sql::FromItem],
        changed: Option<Table>,
        filter: Option<&'q sql::Expr>,
        nest: Nest<'_>,
    ) -> Result<Self, SqlError> {
        let mut reader = Reader {
            nest,
            without: Around::Past(Misrecursion::OuterJoin, nest.around),
            from: Self::of(Vec::new(), Vec::new()),
            graph: None,
            seen: 0,
            columns: Columns::of(items, nest.schema),
        };
        let there = filter.map(|filter| reader.columns.accepted(filter));
        let there = there.unwrap_or_default();
        if let Some(table) = changed {
            reader.from.push(table, Bound::Own)?;
            reader.seen = 1;
        }
        for item in items {
            reader.item(item, Presence::Required, &there)?;
        }
        let Reader {
            mut from, graph, ..
        } = reader;
        if let Some(at) = graph
            && from.tables.len() > 1
        {
            return Err(SqlError::unsupported(Construct::Join, at));
        }
        let over = 0..from.tables.len();
        if let Some(filter) = filter {
            from.filters.extend(written(filter, &over, Position::Where));
        }
        from.join_ends(nest.outer);
        from.arrange(nest);
        Ok(from)
    }

    /// These `tables`, joined so.
    const fn of(tables: Vec<Table>, joins: Vec<Joined<'q>>) -> Self {
        Self {
            tables,
            moved: None,
            joins,
            filters: Vec::new(),
            itself: None,
            readers: Readers::Own,
        }
    }

    /// How many tables one `FROM` has at most. Each name is looked for in all of them, and what is
    /// said of a join reads those before it.
    pub(super) const MOST: usize = 256;

    /// Adds `table`, whose rows are `bound` so.
    fn push(&mut self, table: Table, bound: Bound) -> Result<(), SqlError> {
        if self.tables.iter().any(|seen| seen.name() == table.name()) {
            return Err(SqlError::DuplicateTable(table.name().to_owned()));
        }
        if self.tables.len() >= Self::MOST {
            return Err(SqlError::TooManyTables { most: Self::MOST });
        }
        self.tables.push(table.at_place(self.tables.len()));
        self.joins.push(Joined {
            presence: Presence::Required,
            bound,
            on: Vec::new(),
        });
        Ok(())
    }

    /// The tables among the first `through` that were those of `over` when the conditions were
    /// read.
    fn over(&self, over: &Range<usize>, through: usize) -> Cow<'_, [Table]> {
        let Some(moved) = &self.moved else {
            return Cow::Borrowed(self.within(over.start..over.end.min(through)));
        };
        let tables = self.tables.iter().zip(moved).take(through);
        let tables = tables.filter(|(_, was)| over.contains(was));
        Cow::Owned(tables.map(|(table, _)| table.clone()).collect())
    }

    /// The tables of `range`.
    fn within(&self, range: Range<usize>) -> &[Table] {
        self.tables.get(range).unwrap_or_default()
    }

    /// What `condition` says of the tables of both `sides`, which are joined as `kind` says.
    fn joined_by(
        &mut self,
        condition: &'q sql::JoinCondition,
        kind: sql::JoinKind,
        sides: Sides,
    ) -> Result<Vec<Condition<'q>>, SqlError> {
        let over = sides.left..self.tables.len();
        let natural;
        let columns = match condition {
            sql::JoinCondition::All => return Ok(Vec::new()),
            sql::JoinCondition::On(on) => return Ok(written(on, &over, Position::JoinOn).collect()),
            sql::JoinCondition::Using(columns) => columns,
            sql::JoinCondition::Natural => {
                natural = self.shared(sides)?;
                &natural
            }
        };
        let places = self.within(over.clone()).iter().map(Table::place);
        let first = places.clone().min().unwrap_or_default();
        let places = first..places.max().unwrap_or_default().saturating_add(1);
        let mut same = Vec::with_capacity(columns.len());
        for (nth, column) in columns.iter().enumerate() {
            let left = self.joined_owner(sides.left..sides.right, (Flank::Left, column))?;
            let right = self.joined_owner(sides.right..over.end, (Flank::Right, column))?;
            let condition = sql::ExprKind::Binary(
                Box::new(left.read.expr()),
                sql::Operator::Compare(CmpOp::Eq),
                Box::new(right.read.expr()),
            );
            same.push(Condition {
                stated: Stated::Same(Rc::new(sql::Expr {
                    kind: condition,
                    at: Location::START,
                })),
                clause: Position::JoinOn,
                over: over.clone(),
            });
            let (hidden, kept) = if matches!(kind, sql::JoinKind::Right) {
                (left, right)
            } else {
                (right, left)
            };
            let known = |place: usize, read: Option<Unnamed>| Same {
                name: column.folded.clone(),
                other: place,
                within: places.clone(),
                nth,
                read,
            };
            let hiding = known(kept.place, None);
            let either = matches!(kind, sql::JoinKind::Full)
                .then(|| known(hidden.place, Some(kept.read.or(hidden.read))));
            for table in &mut self.tables {
                if table.place() == hidden.place {
                    table.merge(hiding.clone());
                } else if table.place() == kept.place
                    && let Some(either) = &either
                {
                    table.merge(either.clone());
                }
            }
        }
        Ok(same)
    }

    /// The columns that both `sides` have, as `*` shows them.
    fn shared(&self, sides: Sides) -> Result<Vec<sql::Name>, SqlError> {
        let right = Scope::new(self.within(sides.right..self.tables.len())).all_columns()?;
        let mut left = Scope::new(self.within(sides.left..sides.right)).all_columns()?;
        left.retain(|column| {
            let mut right = right.iter();
            right.any(|other| other.name.eq_ignore_ascii_case(&column.name))
        });
        let named = left.into_iter().map(|column| sql::Name {
            folded: column.name.clone(),
            written: column.name,
            at: None,
        });
        Ok(named.collect())
    }

    /// The table of `range` that `column` is of where none is named, and what reads it there.
    fn owner(&self, range: Range<usize>, column: &sql::Name) -> Result<Owner, SqlError> {
        let scope = Scope::new(self.within(range));
        let table = scope.owner(None, column)?;
        let read = table.either(column, scope.tables()).cloned();
        Ok(Owner {
            place: table.place(),
            read: read.unwrap_or_else(|| Unnamed::Of(table.name().to_owned(), column.clone())),
        })
    }

    /// The same where `USING` says the `column` of the tables on this `side`.
    fn joined_owner(
        &self,
        range: Range<usize>,
        (side, column): (Flank, &sql::Name),
    ) -> Result<Owner, SqlError> {
        let scope = Scope::new(self.within(range.clone()));
        if let Ok(table) = scope.owner(None, column)
            && !table.may_give(column)
        {
            let column = column.written.clone();
            return Err(SqlError::Unjoined { column, side });
        }
        self.owner(range, column).map_err(|error| {
            if let SqlError::UnknownColumn { column, .. } = error {
                SqlError::Unjoined { column, side }
            } else if let SqlError::AmbiguousColumn { column, .. } = error {
                SqlError::JoinedTwice { column, side }
            } else {
                error
            }
        })
    }

    /// Joins both `sides`, `on` these conditions.
    fn join(
        &mut self,
        kind: sql::JoinKind,
        sides: Sides,
        on: Vec<Condition<'q>>,
        nest: Nest<'_>,
    ) -> Result<(), SqlError> {
        match kind {
            sql::JoinKind::Inner => match self.joins.last_mut() {
                Some(last) if matches!(last.presence, Presence::Required) => last.on.extend(on),
                Some(_) | None => self.filters.extend(on),
            },
            sql::JoinKind::Left => self.left(sides, on, nest)?,
            sql::JoinKind::Right => {
                let sides = self.swap(sides);
                self.left(sides, on, nest)?;
            }
            sql::JoinKind::Full => self.full(sides, on, nest)?,
        }
        Ok(())
    }

    /// Puts the tables on the right before those on the left.
    fn swap(&mut self, sides: Sides) -> Sides {
        let Sides { left, right } = sides;
        let end = self.tables.len();
        let of_left = right.saturating_sub(left);
        let middle = end.saturating_sub(of_left);
        if let (Some(tables), Some(joins)) =
            (self.tables.get_mut(left..), self.joins.get_mut(left..))
        {
            tables.rotate_left(of_left);
            joins.rotate_left(of_left);
        }
        let moved = |condition: Condition<'q>| {
            if condition.over.start >= right {
                condition.at(&(right..end), left)
            } else if condition.over.start >= left {
                condition.at(&(left..right), middle)
            } else {
                condition
            }
        };
        for joined in self.joins.iter_mut().skip(left) {
            let on = std::mem::take(&mut joined.on);
            joined.on = on.into_iter().map(moved).collect();
        }
        let filters = std::mem::take(&mut self.filters);
        self.filters = filters.into_iter().map(moved).collect();
        Sides {
            left,
            right: middle,
        }
    }

    /// Adds the tables on the right to those on the left, where they match `on` together.
    fn left(
        &mut self,
        sides: Sides,
        on: Vec<Condition<'q>>,
        nest: Nest<'_>,
    ) -> Result<(), SqlError> {
        if !self.asks_of_last(&on, nest)?
            && let (Some([table]), Some([joined])) = (
                self.tables.get_mut(sides.right..),
                self.joins.get_mut(sides.right..),
            )
        {
            table.may_be_missing();
            joined.presence = Presence::Optional;
            joined.on = on;
            return Ok(());
        }
        let (parts, bound) = self.beside(sides, on, nest)?;
        let items = bound
            .into_iter()
            .map(|(read, name)| return_item(read, name));
        let body = linear(parts, Some(returning_items(items.collect())));
        self.bind(sides.right, call(body, Presence::Optional));
        Ok(())
    }

    /// Whether a subquery in `on`, which joins the last table, reads that very table, and so cannot
    /// be answered before a row of it is looked for.
    fn asks_of_last(&self, on: &[Condition<'q>], nest: Nest<'_>) -> Result<bool, SqlError> {
        // They are lowered again where they are asked.
        let tally = &nest.tally.clone();
        let asking = Subqueries::new(Nest { tally, ..nest });
        let last = self.tables.last();
        for condition in on.iter().filter(|on| on.expr().has_call()) {
            let scope = Scope::nested(self.within(condition.over.clone()), nest.outer);
            let scope = scope.joining(last.map(Table::place)).lowering(&asking);
            let _lowered = condition.lowered(scope)?;
        }
        let read = linear_query_referenced_variables(&linear(asking.into_calls(), None).left);
        let mut bound = last.into_iter().flat_map(Table::binding);
        Ok(bound.any(|(_, name)| read.contains(&name)))
    }

    /// The statements that bind the tables on the right that match `on` with a row of those on the
    /// left, and what they bind.
    fn beside(
        &self,
        sides: Sides,
        on: Vec<Condition<'q>>,
        nest: Nest<'_>,
    ) -> Result<(Vec<SimpleQueryStatement>, Vec<(Expr, String)>), SqlError> {
        let mut both = self.part(sides.left..self.tables.len());
        let of_left = sides.right.saturating_sub(sides.left);
        for joined in both.joins.iter_mut().take(of_left) {
            joined.bound = Bound::Before;
            joined.on.clear();
        }
        let all = 0..both.tables.len();
        both.filters.retain(|filter| filter.over.start >= of_left);
        both.filters
            .extend(on.into_iter().map(|condition| Condition {
                over: all.clone(),
                ..condition
            }));
        both.into_rows(of_left, nest)
    }

    /// The rows of the tables on either side, those that match `on` together.
    fn full(
        &mut self,
        sides: Sides,
        on: Vec<Condition<'q>>,
        nest: Nest<'_>,
    ) -> Result<(), SqlError> {
        let mut first = self.part(sides.left..self.tables.len());
        let of_left = sides.right.saturating_sub(sides.left);
        let within = Sides {
            left: 0,
            right: of_left,
        };
        let on = on.into_iter();
        let on: Vec<_> = on
            .map(|condition| condition.at(&(sides.left..self.tables.len()), 0))
            .collect();
        first.left(within, on.clone(), nest)?;
        let (parts, bound) = first.into_rows(0, nest)?;
        let items = bound
            .into_iter()
            .map(|(read, name)| return_item(read, name));
        let mut body = linear(parts, Some(returning_items(items.collect())));

        let mut turned = self.part(sides.left..self.tables.len());
        let turned_sides = turned.swap(within);
        let (mut parts, _) = turned.beside(turned_sides, on, nest)?;
        parts.push(SimpleQueryStatement::Limit(LimitClause {
            span: Span::DUMMY,
            count: Expr::new(ExprKind::Literal(Value::Int64(1))),
        }));
        let found = format!("__f{}", nest.tally.take());
        let matching = return_item(count(None), found.clone());
        let matching = linear(parts, Some(returning_items(vec![matching])));

        let mut alone = self.part(sides.right..self.tables.len());
        alone.readers = Readers::Others;
        let (mut parts, bound) = alone.into_rows(0, nest)?;
        parts.push(call(matching, Presence::Required));
        let none = literal(Value::Int64(0));
        parts.push(filter_statement(compare(variable(found), CmpOp::Eq, none)));
        let missing = self.within(sides.left..sides.right).iter();
        let missing = missing.flat_map(Table::binding);
        let missing = missing.map(|(_, name)| (literal(Value::Null), name));
        let items = missing.chain(bound);
        let items = items.map(|(read, name)| return_item(read, name));
        let alone = linear(parts, Some(returning_items(items.collect())));
        body.rest.push((SetOp::UnionAll, alone.left));
        self.bind(sides.left, call(body, Presence::Required));
        Ok(())
    }

    /// Has `statement` bind the tables from the one at `from` on, any of which may be missing.
    fn bind(&mut self, from: usize, statement: SimpleQueryStatement) {
        self.filters.retain(|filter| filter.over.start < from);
        let mut bound = Bound::By(Box::new(statement));
        let tables = self.tables.iter_mut().zip(&mut self.joins);
        for (table, joined) in tables.skip(from) {
            table.may_be_missing();
            *joined = Joined {
                presence: Presence::Optional,
                bound: std::mem::replace(&mut bound, Bound::Before),
                on: Vec::new(),
            };
        }
    }

    /// The tables of `range`, and what joins them alone.
    fn part(&self, range: Range<usize>) -> Self {
        let mut joins = self.joins.get(range.clone()).unwrap_or_default().to_vec();
        for joined in &mut joins {
            let on = std::mem::take(&mut joined.on).into_iter();
            joined.on = on.map(|condition| condition.at(&range, 0)).collect();
        }
        let filters = self.filters.iter();
        let filters = filters
            .filter(|filter| filter.over.start >= range.start && filter.over.end <= range.end);
        let filters = filters.map(|filter| filter.clone().at(&range, 0));
        Self {
            filters: filters.collect(),
            ..Self::of(self.within(range.clone()).to_vec(), joins)
        }
    }

    /// The statements that bind the rows of the tables, and of each from the one at `first` on what
    /// reads its variables then, with the name of each.
    fn into_rows(
        mut self,
        first: usize,
        nest: Nest<'_>,
    ) -> Result<(Vec<SimpleQueryStatement>, Vec<(Expr, String)>), SqlError> {
        self.join_ends(nest.outer);
        let bound = self.tables.iter().skip(first).flat_map(Table::binding);
        let bound = bound.collect();
        let parts = self.into_parts(nest, Vec::new(), None)?;
        Ok((parts, bound))
    }

    /// Binds each endpoint of an edge table that a join condition equates with another vertex
    /// (`p.id = l.src`, `a.dst = b.src`) to that vertex, so the edge's `MATCH` binds or starts
    /// from it instead of the planner reading both tables and comparing every pair.
    ///
    /// The condition then compares a vertex with itself, and [`From::place`] drops it. An
    /// endpoint is bound only where that keeps the meaning: both tables must match (inner
    /// joins and `WHERE`), or the edge table is the one a `LEFT JOIN` adds and the vertex is
    /// bound before it; and both tables are in the same graph.
    fn join_ends(&mut self, outer: Option<&Scope<'_>>) {
        let joining = self.joins.iter().enumerate();
        let joining = joining.flat_map(|(index, joined)| {
            let on = joined.on.iter();
            on.map(move |condition| (condition.clone(), index, joined.presence))
        });
        let filters = self.filters.iter();
        let filters = filters.map(|filter| (filter.clone(), filter.last(), Presence::Required));
        let conditions: Vec<_> = joining.chain(filters).collect();
        for (condition, through, presence) in conditions {
            if condition.expr().has_call() {
                continue;
            }
            let scope = Scope::nested(self.within(condition.over.clone()), outer);
            let scope = match presence {
                Presence::Required => scope,
                Presence::Optional => scope.joining(self.place_of(through)),
            };
            let Ok(lowered) = condition.lowered(scope) else {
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
    }

    /// The place of the table at `index`.
    fn place_of(&self, index: usize) -> Option<usize> {
        self.tables.get(index).map(Table::place)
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
        let is_bound_here = self
            .joins
            .get(edge)
            .is_some_and(|joined| matches!(joined.bound, Bound::Own));
        same_graph && placed && is_bound_here
    }

    /// Where each condition of every `ON`, of `filter` and `extra` is checked.
    ///
    /// A condition is checked by the first `MATCH` that is not optional and comes no earlier than
    /// every table it reads, so rows are dropped as soon as they can be; GQL plans each `MATCH`
    /// on its own, so a condition left until the end would not filter the tables it reads
    /// before the later ones are scanned. A `LEFT JOIN`'s `ON` stays with its `OPTIONAL MATCH`,
    /// where it decides only whether that table matched. A condition with a subquery is checked
    /// at the end, once the subquery's call has bound its result, but for one in the `ON` of an
    /// `OPTIONAL MATCH`, whose calls come before that.
    fn place(
        &self,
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
            let asking = filtering.apart();
            for condition in &joined.on {
                match joined.presence {
                    Presence::Required => {
                        self.put_required(&mut placed, condition, outer, filtering)?;
                    }
                    Presence::Optional => {
                        let over = self.over(&condition.over, self.tables.len());
                        let scope = Scope::nested(&over, outer);
                        let scope = scope.joining(self.place_of(index)).lowering(&asking);
                        let lowered = condition.lowered(scope)?;
                        if !self.is_identity(&lowered)
                            && let Some(at) = placed.at.get_mut(index)
                        {
                            at.push(lowered);
                        }
                    }
                }
            }
            placed.before.push(asking.into_calls());
        }
        for condition in &self.filters {
            self.put_required(&mut placed, condition, outer, filtering)?;
        }
        if let Some(extra) = extra {
            let over = 0..self.tables.len();
            if over.is_empty() {
                placed.after.push(extra.condition);
            } else {
                let scope = Scope::nested(&self.tables, outer);
                let mut from = 0;
                for read in extra.reads {
                    let lowered = scope.expr(read)?;
                    from = from.max(self.reads_through(read, &lowered, &over, outer));
                }
                self.put(&mut placed, extra.condition, from);
            }
        }
        Ok(placed)
    }

    /// Puts `condition`, without which there is no row, where it is checked.
    fn put_required(
        &self,
        placed: &mut Placed,
        condition: &Condition<'_>,
        outer: Option<&Scope<'_>>,
        filtering: &Subqueries<'_>,
    ) -> Result<(), SqlError> {
        let over = self.over(&condition.over, self.tables.len());
        let scope = Scope::nested(&over, outer);
        let stated = condition.expr();
        if condition.over.is_empty() || stated.has_call() {
            let scope = scope.lowering(filtering);
            scope.fit_rows(stated, condition.clause)?;
            placed
                .after
                .push(scope.condition(stated, condition.place())?);
            return Ok(());
        }
        let lowered = condition.lowered(scope)?;
        if !self.is_identity(&lowered) {
            let from = self.reads_through(stated, &lowered, &condition.over, outer);
            self.put(placed, lowered, from);
        }
        Ok(())
    }

    /// The first table from which on `condition`, lowered as `lowered` over the tables of `over`,
    /// reads only bound tables.
    fn reads_through(
        &self,
        condition: &sql::Expr,
        lowered: &Expr,
        over: &Range<usize>,
        outer: Option<&Scope<'_>>,
    ) -> usize {
        let is_over = |index: &usize| {
            let was = self.moved.as_ref().and_then(|moved| moved.get(*index));
            over.contains(was.unwrap_or(index))
        };
        let last = (0..self.tables.len()).rfind(is_over).unwrap_or_default();
        let mut earlier = (0..last).filter(is_over);
        let is_enough = |earlier: &usize| {
            let tables = self.over(over, earlier.saturating_add(1));
            let scope = Scope::nested(&tables, outer);
            let read = scope.truth(condition, Position::Where);
            read.is_ok_and(|expr| expr == *lowered)
        };
        earlier.find(is_enough).unwrap_or(last)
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

    /// The endpoints of each table that are bound to the vertices of others, though what was
    /// lowered before reads the variables that were their own.
    fn read_ends(&self) -> Vec<Vec<(Expr, String)>> {
        let mut ends: Vec<_> = self.tables.iter().map(Table::joined_ends).collect();
        let is_by = |joined: &Joined<'_>| matches!(joined.bound, Bound::By(_));
        let reads_all = self.readers == Readers::Others || self.joins.iter().any(is_by);
        if reads_all || ends.iter().all(Vec::is_empty) {
            return ends;
        }
        let beside = self.tables.iter().zip(&self.joins);
        let beside = beside.filter(|(_, joined)| matches!(joined.bound, Bound::Beside));
        let made = beside.filter_map(|(table, _)| table.statement().cloned());
        let read = linear_query_referenced_variables(&linear(made.collect(), None).left);
        for ends in &mut ends {
            ends.retain(|(_, name)| read.contains(name));
        }
        ends
    }

    /// The statements that bind the rows of every table and keep those that the `WHERE` of the
    /// query (and `extra`) accepts: one `MATCH` per table in order (`OPTIONAL MATCH` for a
    /// `LEFT JOIN`), each checking the conditions [`From::place`] gives it, the calls of the
    /// subqueries in `WHERE`, a `FILTER` for the rest, then `selecting`, the calls of the
    /// subqueries in the select list.
    pub(super) fn into_parts(
        self,
        nest: Nest<'_>,
        selecting: Vec<SimpleQueryStatement>,
        extra: Option<Extra<'_>>,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let filtering = Subqueries::new(nest);
        let placed = self.place(nest.outer, &filtering, extra)?;
        Ok(self.laid(placed, filtering.into_calls(), selecting))
    }

    /// The statements of [`Self::into_parts`], with every condition where `placed` has it and
    /// `filtering` before those that are checked last.
    ///
    /// It stands apart from what lowers the conditions, which waits on the stack for the queries
    /// within them.
    fn laid(
        self,
        placed: Placed,
        filtering: Vec<SimpleQueryStatement>,
        selecting: Vec<SimpleQueryStatement>,
    ) -> Vec<SimpleQueryStatement> {
        let is_bound = |(index, table): (usize, &Table)| table.is_bound_by(self.within(0..index));
        let is_bound: Vec<_> = self.tables.iter().enumerate().map(is_bound).collect();
        let ends = self.read_ends();
        let mut parts: Vec<SimpleQueryStatement> = Vec::new();
        let tables = self.tables.into_iter().zip(self.joins);
        let tables = tables.zip(placed.at.into_iter().zip(placed.before));
        let tables = tables.zip(is_bound.into_iter().zip(ends));
        for (((table, joined), (conditions, calls)), (is_bound, ends)) in tables {
            parts.extend(calls);
            let condition = all(conditions);
            match joined.bound {
                Bound::Own if is_bound => parts.extend(condition.map(filter_statement)),
                Bound::Own | Bound::Beside => {
                    parts.extend(table.into_match(condition, joined.presence));
                    parts.extend(named(ends));
                }
                Bound::By(statement) => {
                    parts.push(*statement);
                    parts.extend(condition.map(filter_statement));
                }
                Bound::Before => parts.extend(condition.map(filter_statement)),
            }
        }
        parts.extend(filtering);
        parts.extend(all(placed.after).map(filter_statement));
        parts.extend(selecting);
        parts
    }
}

/// The table that has a column.
struct Owner {
    /// Its place.
    place: usize,
    /// What reads the column.
    read: Unnamed,
}

/// The conditions that `on`, which is all of `clause`, joins with `AND`, which may read the tables
/// of `over`.
fn written<'q>(
    on: &'q sql::Expr,
    over: &Range<usize>,
    clause: Position,
) -> impl Iterator<Item = Condition<'q>> + use<'q> {
    let over = over.clone();
    let all = conjuncts(on);
    let place = if all.len() > 1 { Position::And } else { clause };
    all.into_iter().map(move |condition| Condition {
        stated: Stated::Written(condition, place),
        clause,
        over: over.clone(),
    })
}

/// The `LET` that names each of `values`, if there is one.
pub(super) fn named(values: Vec<(Expr, String)>) -> Option<SimpleQueryStatement> {
    let bindings = values.into_iter().map(|(value, variable)| LetBinding {
        span: Span::DUMMY,
        variable,
        value,
    });
    let bindings: Vec<_> = bindings.collect();
    (!bindings.is_empty()).then(|| {
        SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings,
        })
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
