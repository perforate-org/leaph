//! Queries: `SELECT` with all its clauses, what `WITH` names and what `UNION` and its like put
//! together, and the tables in `FROM`.

use std::sync::Arc;

use leaph_gql::Value;
use leaph_gql::ast::{
    BinaryOp, CmpOp, FixpointRows, NullOrder, SetOp, SetQuantifier, SortDirection,
};
use leaph_gql::json::{JsonFunction, JsonResult};

use super::super::ast::{
    Argument, Aside, DerivedRows, Expr, ExprKind, FromItem, Function, Itself, Join, JoinCondition,
    JoinKind, Limit, Name, Operator, OrderKey, Ordinality, Qualifier, Query, Reach, Recursive,
    SelectItem, Spelling, TableRef, TableSource, Ties, Type,
};
use super::keywords;
use super::listed::{EXPANDING, OPTIONS, is_expanding};
use super::view::PlacedTable;
use super::{Kind, Parser, SYSTEM, Symbol, row_in_parentheses};
use crate::error::{Construct, Location, Misrecursion, SqlError};

/// The keyword that opens a graph table.
const GRAPH_TABLE: &str = "graph_table";

/// The rows that a path finds in a document.
const JSON_TABLE: &str = "json_table";

/// What begins a query.
const QUERIES: &[&str] = &["select", "table", "values", "with"];

/// What may come after a query in parentheses, so that it is one and not a value.
const AFTER: &[&str] = &[
    "except",
    "intersect",
    "limit",
    "offset",
    "on",
    "order",
    "returning",
    "union",
];

/// How much of a text there is.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Size {
    /// How deep it nests.
    levels: usize,
    /// How many tables it reads.
    tables: usize,
}

impl Size {
    /// How many tables a statement may read. What `WITH` names is read again wherever it stands,
    /// so that a short text could read more of them than there is time for.
    const MOST_TABLES: usize = 1024;

    /// Counts what is `depth` levels deep.
    pub(super) fn reach(&mut self, depth: usize) {
        self.levels = self.levels.max(depth);
    }
}

/// A query that `WITH` names.
#[derive(Debug)]
pub(super) struct Common {
    /// The name.
    name: String,
    /// What the first of its columns are called, when it says so.
    columns: Vec<Name>,
    /// What is read by the name.
    rows: Named,
    /// How much there is of it, its levels counted from where it stands.
    size: Size,
}

impl Common {
    /// The rows that are called `name`, by their place among those that are there already.
    pub(super) fn there(name: String, place: usize) -> Self {
        Self {
            name,
            columns: Vec::new(),
            rows: Named::Returned(place),
            size: Size::default(),
        }
    }
}

/// What is read by a name that `WITH` gives.
#[derive(Debug)]
enum Named {
    /// The rows of a query.
    Query(Arc<Query>),
    /// Those of the query that is being read itself: which it is, and where it was read so far.
    Itself(usize, Vec<Itself>),
    /// What a change returns, by its place among those that `WITH` names.
    Returned(usize),
    /// Nothing, by the name of a change without `RETURNING`.
    Nothing,
}

/// The two queries that a recursive one puts together, and which of their rows it keeps; `None`
/// where it is none.
fn united(query: Query) -> Option<(Query, FixpointRows, Query)> {
    let [SelectItem::Star] = query.items.as_slice() else {
        return None;
    };
    let is_whole = query.filter.is_none() && query.group_by.is_none() && query.having.is_none();
    let [from] = <[FromItem; 1]>::try_from(query.from).ok()?;
    let TableSource::Derived { rows, .. } = from.first.source else {
        return None;
    };
    let (first, mut rest) = if let DerivedRows::Combined(first, rest) = rows {
        (is_whole && from.joins.is_empty()).then_some((first, rest))?
    } else if let DerivedRows::Query(inner) = rows {
        return united(Arc::into_inner(inner)?);
    } else {
        return None;
    };
    let (op, step) = rest.pop()?;
    let kept = if op == SetOp::UnionAll {
        FixpointRows::Every
    } else {
        let is_union = matches!(op, SetOp::Union | SetOp::UnionDistinct);
        is_union.then_some(FixpointRows::Distinct)?
    };
    let first = if rest.is_empty() {
        *first
    } else {
        *whole(DerivedRows::Combined(first, rest), query.at)
    };
    Some((first, kept, step))
}

/// What `UNION` and its like put together, before `ORDER BY`.
enum Body {
    /// One `SELECT`, or a whole query in parentheses.
    One(Box<Query>),
    /// Rows that no `SELECT` alone gives.
    Rows(DerivedRows),
}

impl Body {
    /// It as a query that begins `at`.
    fn into_query(self, at: Location) -> Box<Query> {
        match self {
            Self::One(query) => query,
            Self::Rows(rows) => whole(rows, at),
        }
    }
}

/// `query`, one of `WITH RECURSIVE` with this number, that is named `named_at` and has these
/// `columns`, which reads itself at `reads`.
fn recursion(
    query: Box<Query>,
    (number, named_at, columns): (usize, Location, &[Name]),
    reads: &[Itself],
) -> Result<Box<Query>, SqlError> {
    let Some(read) = reads.first() else {
        return Ok(query);
    };
    let at = query.at;
    if !query.is_plain() {
        return Err(SqlError::unsupported(Construct::With, at));
    }
    let Some((first, kept, step)) = united(*query) else {
        return Err(read.refused_at(named_at, Misrecursion::Form));
    };
    if read.at < step.at {
        return Err(read.refused(Misrecursion::First));
    }
    if let [_, again, ..] = reads {
        return Err(again.refused(Misrecursion::Twice));
    }
    let recursive = Recursive {
        number,
        columns: columns.to_vec(),
        first,
        step,
        kept,
    };
    Ok(whole(DerivedRows::Recursive(Box::new(recursive)), at))
}

/// `SELECT * FROM ( rows )`
pub(super) fn whole(rows: DerivedRows, at: Location) -> Box<Query> {
    let first = TableRef {
        at,
        source: TableSource::Derived {
            rows,
            reach: Reach::Alone,
            columns: Vec::new(),
        },
        alias: None,
    };
    every_row_of(first, at)
}

/// `SELECT * FROM first`
pub(super) fn every_row_of(first: TableRef, at: Location) -> Box<Query> {
    let joins = Vec::new();
    selected(vec![SelectItem::Star], vec![FromItem { first, joins }], at)
}

/// `SELECT items FROM from`
pub(super) fn selected(items: Vec<SelectItem>, from: Vec<FromItem>, at: Location) -> Box<Query> {
    Box::new(Query {
        at,
        quantifier: SetQuantifier::None,
        distinct_on: Vec::new(),
        items,
        from,
        filter: None,
        group_by: None,
        having: None,
        windows: Vec::new(),
        order_by: Vec::new(),
        limit: None,
        offset: None,
    })
}

impl Query {
    /// Whether nothing says which of its rows to give in what order.
    const fn is_plain(&self) -> bool {
        self.order_by.is_empty() && self.limit.is_none() && self.offset.is_none()
    }

    /// Where it is written, unless it stands for rows that no `SELECT` alone gives: that is said
    /// to be where the first of these is.
    pub(crate) fn written_at(&self) -> Option<Location> {
        let first = self.from.first().map(|item| item.first.at);
        (first != Some(self.at)).then_some(self.at)
    }
}

impl Parser<'_> {
    /// Whether a query comes next, also one in parentheses.
    pub(super) fn at_query(&self) -> bool {
        if self.is_any(QUERIES) {
            return true;
        }
        let mut opens = 0_usize;
        while matches!(self.kind(opens), Kind::Symbol(Symbol::Open)) {
            opens = opens.saturating_add(1);
        }
        let is_query = |word: &&str| self.is_word(opens, word);
        if opens == 0 || !QUERIES.iter().any(is_query) {
            return false;
        }
        // Each `)` of those that are open is the end of a query, and not of the first operand of
        // an expression: `((SELECT 1) + 2)` is none.
        let mut within = opens;
        let mut depth = opens;
        let mut ahead = opens;
        while within > 0 {
            match self.kind(ahead) {
                Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                Kind::Symbol(Symbol::Close) => depth = depth.saturating_sub(1),
                Kind::End => return false,
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
            ahead = ahead.saturating_add(1);
            if depth < within {
                if !self.is_after_query(ahead) {
                    return false;
                }
                within = depth;
            }
        }
        true
    }

    /// Whether what is `ahead` may come after a query.
    fn is_after_query(&self, ahead: usize) -> bool {
        match self.kind(ahead) {
            Kind::Symbol(Symbol::Close | Symbol::Semicolon) | Kind::End => true,
            Kind::Word(word) => AFTER.contains(&word.as_str()),
            Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_) => false,
        }
    }

    /// `WITH name [(column, …)] AS ( query ), …`, and what `parse` reads after it, where each of
    /// the names is a table.
    ///
    /// A name stands for its query wherever it is read. That gives what PostgreSQL gives, as no
    /// query here changes anything. A name may also be that of a change, which goes to `asides`
    /// to be made once: only where there are any, as before a whole statement.
    pub(super) fn with<T>(
        &mut self,
        mut asides: Option<&mut Vec<Aside>>,
        parse: impl FnOnce(&mut Self) -> Result<T, SqlError>,
    ) -> Result<T, SqlError> {
        self.expect("with")?;
        let before = self.named.len();
        let is_recursive = self.eat("recursive");
        loop {
            let at = self.at();
            self.common(is_recursive.then_some(()), asides.as_deref_mut())?;
            let own = self.named.get(before..).unwrap_or_default();
            if let Some((last, earlier)) = own.split_last()
                && earlier.iter().any(|one| one.name == last.name)
            {
                let name = last.name.clone();
                return Err(SqlError::NamedTwice { name, at });
            }
            if !self.eat_symbol(Symbol::Comma) {
                break;
            }
        }
        let parsed = parse(self);
        self.named.truncate(before);
        parsed
    }

    /// `name [(column, …)] AS [[NOT] MATERIALIZED] ( query )`, which may read itself where
    /// `recursive` says so; or a change in place of the query, where there are `asides`.
    fn common(
        &mut self,
        recursive: Option<()>,
        asides: Option<&mut Vec<Aside>>,
    ) -> Result<(), SqlError> {
        let at = self.at();
        let name = self.name()?;
        let columns = self.column_names()?;
        self.expect("as")?;
        if self.eat("not") {
            self.expect("materialized")?;
        } else {
            self.eat("materialized");
        }
        self.expect_symbol(Symbol::Open, "(")?;
        if !self.at_query() {
            let rows = self.aside(((name.clone(), at), recursive), asides)?;
            self.named.push(Common {
                name,
                columns,
                rows,
                size: Size::default(),
            });
            return Ok(());
        }
        if recursive.is_some() {
            let number = self.recursions;
            self.recursions = number.saturating_add(1);
            self.named.push(Common {
                name: name.clone(),
                columns: columns.clone(),
                rows: Named::Itself(number, Vec::new()),
                size: Size::default(),
            });
        }
        let outside = std::mem::replace(
            &mut self.size,
            Size {
                levels: self.depth,
                tables: 0,
            },
        );
        let drawn = self.drawn;
        let mut query = self.deeper(Self::subquery)?;
        let size = Size {
            levels: self.size.levels.saturating_sub(self.depth),
            tables: self.size.tables,
        };
        self.size = outside;
        if recursive.is_some()
            && let Some(Common {
                rows: Named::Itself(number, reads),
                ..
            }) = self.named.pop()
        {
            query = recursion(query, (number, at, &columns), &reads)?;
        }
        let rows = if self.drawn == drawn {
            Named::Query(Arc::from(query))
        } else {
            // It has the same rows wherever it is read.
            let asides = asides.ok_or_else(|| self.unsupported(Construct::With))?;
            asides.push(Aside::Query(query));
            Named::Returned(asides.len().saturating_sub(1))
        };
        self.named.push(Common {
            name,
            columns,
            rows,
            size,
        });
        Ok(())
    }

    /// `change )`, which `WITH` names `name` and which goes to `asides`; what is read by the name.
    fn aside(
        &mut self,
        ((name, at), recursive): ((String, Location), Option<()>),
        asides: Option<&mut Vec<Aside>>,
    ) -> Result<Named, SqlError> {
        let Some(asides) = asides else {
            return Err(self.unsupported(Construct::With));
        };
        if recursive.is_some() {
            self.named.push(Common {
                name,
                columns: Vec::new(),
                rows: Named::Itself(self.recursions, Vec::new()),
                size: Size::default(),
            });
        }
        let Some(change) = self.deeper(Self::change)? else {
            return Err(self.error("a query or a change"));
        };
        self.expect_symbol(Symbol::Close, ")")?;
        if recursive.is_some()
            && let Some(Common {
                rows: Named::Itself(_, reads),
                ..
            }) = self.named.pop()
            && let Some(read) = reads.first()
        {
            return Err(read.refused_at(at, Misrecursion::Changes));
        }
        let place = asides.len();
        let rows = if change.returning().is_empty() {
            Named::Nothing
        } else {
            Named::Returned(place)
        };
        asides.push(Aside::Change(Box::new(change)));
        Ok(rows)
    }

    /// The query that `WITH` names `name`, read as a table `at`, if one is.
    fn common_named(&mut self, name: &Name, at: Location) -> Result<Option<TableSource>, SqlError> {
        let mut named = self.named.iter_mut().rev();
        let Some(common) = named.find(|common| common.name == name.folded) else {
            return Ok(None);
        };
        let rows = match &mut common.rows {
            Named::Query(query) => DerivedRows::Query(Arc::clone(query)),
            Named::Itself(number, reads) => {
                let itself = Itself {
                    number: *number,
                    name: name.folded.clone(),
                    at,
                };
                reads.push(itself.clone());
                DerivedRows::Newest(itself)
            }
            Named::Returned(place) => DerivedRows::Returned(*place),
            Named::Nothing => return Err(SqlError::NoReturning(name.folded.clone())),
        };
        let source = TableSource::Derived {
            rows,
            reach: Reach::Alone,
            columns: common.columns.clone(),
        };
        let size = common.size;
        let depth = self.depth.saturating_add(size.levels);
        if depth > Self::MAX_DEPTH {
            return Err(SqlError::TooDeep { at });
        }
        self.size.reach(depth);
        self.count_tables(size.tables, at)?;
        Ok(Some(source))
    }

    /// How many tables have been read so far.
    pub(super) const fn tables(&self) -> usize {
        self.size.tables
    }

    /// Counts `more` tables that are read `at`.
    pub(super) fn count_tables(&mut self, more: usize, at: Location) -> Result<(), SqlError> {
        self.size.tables = self.size.tables.saturating_add(more);
        if self.size.tables > Size::MOST_TABLES {
            return Err(SqlError::TooDeep { at });
        }
        Ok(())
    }

    /// A query: `[WITH …]`, one or more of `SELECT …`, `VALUES …` and queries in parentheses with
    /// `UNION`, `INTERSECT` or `EXCEPT` between them, and `ORDER BY`, `LIMIT` and `OFFSET`.
    pub(super) fn query(&mut self) -> Result<Box<Query>, SqlError> {
        if self.is_word(0, "with") {
            return self.with(None, |parser| parser.deeper(Self::query));
        }
        let at = self.at();
        let body = self.combined(&["union", "except"], |parser| {
            parser.combined(&["intersect"], Self::operand)
        })?;
        let order_by = self.order_by()?;
        let (limit, offset) = self.limits()?;
        if order_by.is_empty() && limit.is_none() && offset.is_none() {
            return Ok(body.into_query(at));
        }
        let ties = limit.as_ref().map(|limit| limit.ties);
        if ties == Some(Ties::Kept) && order_by.is_empty() {
            return Err(SqlError::Ties);
        }
        let mut query = match body {
            // The rows beside the last are those that are left once each is given once.
            Body::One(query)
                if query.is_plain()
                    && (ties != Some(Ties::Kept)
                        || query.quantifier != SetQuantifier::Distinct) =>
            {
                query
            }
            Body::One(query) => whole(DerivedRows::Query(Arc::from(query)), at),
            Body::Rows(rows) => whole(rows, at),
        };
        query.order_by = order_by;
        query.limit = limit;
        query.offset = offset;
        Ok(query)
    }

    /// What `operand` reads, and any number of the like after one of `words` each.
    fn combined(
        &mut self,
        words: &[&str],
        operand: impl Fn(&mut Self) -> Result<Body, SqlError>,
    ) -> Result<Body, SqlError> {
        let at = self.at();
        let first = operand(self)?;
        let mut rest = Vec::new();
        while self.is_any(words) {
            let op = self.set_operator()?;
            let at = self.at();
            rest.push((op, *operand(self)?.into_query(at)));
        }
        if rest.is_empty() {
            return Ok(first);
        }
        let first = first.into_query(at);
        Ok(Body::Rows(DerivedRows::Combined(first, rest)))
    }

    /// `UNION | INTERSECT | EXCEPT [ALL | DISTINCT]`
    fn set_operator(&mut self) -> Result<SetOp, SqlError> {
        let (every, distinct) = if self.eat("union") {
            (SetOp::UnionAll, SetOp::UnionDistinct)
        } else if self.eat("except") {
            (SetOp::ExceptAll, SetOp::ExceptDistinct)
        } else {
            self.expect("intersect")?;
            (SetOp::IntersectAll, SetOp::IntersectDistinct)
        };
        if self.eat("all") {
            return Ok(every);
        }
        self.eat("distinct");
        Ok(distinct)
    }

    /// `SELECT …` up to its `ORDER BY`, `VALUES …`, `TABLE name` or a query in parentheses.
    fn operand(&mut self) -> Result<Body, SqlError> {
        if self.eat("values") {
            return Ok(Body::Rows(DerivedRows::Values(self.rows(Self::expr)?)));
        }
        if self.is_symbol(Symbol::Open) {
            self.bump();
            return self.deeper(Self::subquery).map(Body::One);
        }
        let at = self.at();
        if self.eat("table") {
            let first = self.table_ref()?;
            return Ok(Body::One(every_row_of(first, at)));
        }
        self.select().map(Body::One)
    }

    /// `[ORDER BY key, …]`
    pub(super) fn order_by(&mut self) -> Result<Vec<OrderKey>, SqlError> {
        if !self.eat("order") {
            return Ok(Vec::new());
        }
        self.expect("by")?;
        self.list(Self::order_key)
    }

    /// `[LIMIT count] [OFFSET count] [FETCH FIRST …] [FOR UPDATE …]`, in any order.
    fn limits(&mut self) -> Result<(Option<Limit>, Option<Expr>), SqlError> {
        let mut limit = None;
        let mut offset = None;
        loop {
            if limit.is_none() && self.eat("limit") {
                limit = Some(if self.eat("all") {
                    None
                } else {
                    let count = self.expr()?;
                    let ties = Ties::Left;
                    Some(Limit { count, ties })
                });
            } else if offset.is_none() && self.eat("offset") {
                offset = Some(self.expr()?);
                if !self.eat("rows") {
                    self.eat("row");
                }
            } else if limit.is_none() && self.eat("fetch") {
                limit = Some(Some(self.fetched()?));
            } else if self.eat("for") {
                self.locking()?;
            } else {
                return Ok((limit.flatten(), offset));
            }
        }
    }

    /// `{FIRST | NEXT} [count] {ROW | ROWS} {ONLY | WITH TIES}` after `FETCH`: how many.
    fn fetched(&mut self) -> Result<Limit, SqlError> {
        if !self.eat("next") {
            self.expect("first")?;
        }
        let at = self.at();
        let count = if self.is_any(&["row", "rows"]) {
            let kind = ExprKind::Literal(Value::Int64(1));
            Expr { kind, at }
        } else {
            self.primary()?
        };
        if !self.eat("rows") {
            self.expect("row")?;
        }
        let ties = if self.eat("with") {
            self.expect("ties")?;
            Ties::Kept
        } else {
            self.expect("only")?;
            Ties::Left
        };
        Ok(Limit { count, ties })
    }

    /// `{UPDATE | NO KEY UPDATE | SHARE | KEY SHARE} [OF table, …] [NOWAIT | SKIP LOCKED]` after
    /// `FOR`.
    ///
    /// Whoever locks what it reads wants it to stay as it is until its transaction is over. The
    /// transactions of a host are serializable, so that it does, or that transaction fails; and
    /// no row is locked for another to wait for or to skip.
    fn locking(&mut self) -> Result<(), SqlError> {
        if self.eat("no") {
            self.expect("key")?;
            self.expect("update")?;
        } else if self.eat("key") {
            self.expect("share")?;
        } else if !self.eat("share") {
            self.expect("update")?;
        }
        if self.eat("of") {
            let _tables = self.list(Self::name)?;
        }
        if self.eat("skip") {
            self.expect("locked")?;
        } else {
            self.eat("nowait");
        }
        Ok(())
    }

    /// `SELECT …` up to its `ORDER BY`.
    fn select(&mut self) -> Result<Box<Query>, SqlError> {
        let at = self.at();
        self.expect("select")?;
        let mut distinct_on = Vec::new();
        let quantifier = if self.eat("distinct") {
            if self.eat("on") {
                self.expect_symbol(Symbol::Open, "(")?;
                distinct_on = self.list(Self::expr)?;
                self.expect_symbol(Symbol::Close, ")")?;
                SetQuantifier::None
            } else {
                SetQuantifier::Distinct
            }
        } else if self.eat("all") {
            SetQuantifier::All
        } else {
            SetQuantifier::None
        };
        // What only asks whether there are rows may select nothing of them.
        let is_empty = self.is_word(0, "from");
        let (items, listed) = if is_empty {
            (Vec::new(), None)
        } else {
            self.listing(|parser| parser.list(Self::select_item))?
        };
        self.into()?;
        let mut from = if self.eat("from") {
            self.list(Self::joined_tables)?
        } else {
            Vec::new()
        };
        let filter = self.eat("where").then(|| self.expr()).transpose()?;
        let group_by = self.eat("group").then(|| self.group_by()).transpose()?;
        let having = self.eat("having").then(|| self.expr()).transpose()?;
        let windows = if self.eat("window") {
            self.list(Self::named_window)?
        } else {
            Vec::new()
        };
        from.extend(listed);
        Ok(Box::new(Query {
            at,
            quantifier,
            distinct_on,
            items,
            from,
            filter,
            group_by,
            having,
            windows,
            order_by: Vec::new(),
            limit: None,
            offset: None,
        }))
    }

    /// The query and the `)` of a subquery whose `(` is already read.
    pub(super) fn subquery(&mut self) -> Result<Box<Query>, SqlError> {
        if !self.at_query() {
            return Err(self.unsupported(Construct::Subquery));
        }
        let (at, before) = (self.at(), self.tables());
        let query = self.query()?;
        // One that reads no table is as much work as one that reads a single one.
        if self.tables() == before {
            self.count_tables(1, at)?;
        }
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(query)
    }

    /// One item of a select list.
    pub(super) fn select_item(&mut self) -> Result<SelectItem, SqlError> {
        if self.eat_symbol(Symbol::Star) {
            self.mentions.all = Some(());
            return Ok(SelectItem::Star);
        }
        if let Some(qualifier) = self.starred()? {
            self.mentions.all = Some(());
            return Ok(SelectItem::TableStar(qualifier));
        }
        let expr = self.expr()?;
        if let Some(row) = row_in_parentheses(&expr)
            && self.eat_symbol(Symbol::Dot)
        {
            self.expect_symbol(Symbol::Star, "*")?;
            self.mentions.all = Some(());
            let _new = self.mentions.fields.insert(String::from("*"));
            return Ok(SelectItem::TableStar(row));
        }
        let alias = if self.eat("as") {
            Some(self.label()?)
        } else {
            self.alias()?
        };
        let alias = alias.or_else(|| self.name_of_listed(&expr));
        Ok(SelectItem::Expr { expr, alias })
    }

    /// `[schema.]table.*`, if it comes next.
    fn starred(&mut self) -> Result<Option<Qualifier>, SqlError> {
        let is_dot = |ahead| matches!(self.kind(ahead), Kind::Symbol(Symbol::Dot));
        let is_star = |ahead| matches!(self.kind(ahead), Kind::Symbol(Symbol::Star));
        let is_in_schema = is_dot(1) && is_dot(3) && is_star(4);
        if !self.at_name() || !(is_in_schema || (is_dot(1) && is_star(2))) {
            return Ok(None);
        }
        // `t.* IS NULL` and `t.* = u.*` are of the row as one value.
        let is_compared = if let Kind::Symbol(symbol) = self.kind(3) {
            !matches!(symbol, Symbol::Comma | Symbol::Close | Symbol::Semicolon)
        } else {
            self.is_word(3, "is")
        };
        if !is_in_schema && is_compared {
            return Ok(None);
        }
        let at = Some(self.at());
        let mut names = Vec::new();
        while !self.eat_symbol(Symbol::Star) {
            names.push(self.name()?);
            self.bump();
        }
        let table = names.pop().unwrap_or_default();
        let schema = names.pop();
        Ok(Some(Qualifier { schema, table, at }))
    }

    /// `[AS] alias`, if one comes next.
    fn alias(&mut self) -> Result<Option<String>, SqlError> {
        if self.eat("as") || self.at_name() {
            self.name().map(Some)
        } else {
            Ok(None)
        }
    }

    /// One `ORDER BY` key.
    fn order_key(&mut self) -> Result<OrderKey, SqlError> {
        let expr = self.expr()?;
        let direction = if self.eat("asc") {
            Some(SortDirection::Asc)
        } else if self.eat("desc") {
            Some(SortDirection::Desc)
        } else if self.is_word(0, "using") {
            return Err(self.unsupported(Construct::Clause));
        } else {
            None
        };
        let nulls = if self.eat("nulls") {
            if self.eat("first") {
                Some(NullOrder::First)
            } else {
                self.expect("last")?;
                Some(NullOrder::Last)
            }
        } else {
            None
        };
        Ok(OrderKey {
            expr,
            direction,
            nulls,
        })
    }

    /// A `FROM` item and the tables joined to it.
    pub(super) fn joined_tables(&mut self) -> Result<FromItem, SqlError> {
        let before = self.size.tables;
        let first = self.table_ref()?;
        let mut joins = Vec::new();
        let mut depth = self.depth;
        loop {
            let at = self.at();
            if self.eat("cross") {
                self.expect("join")?;
                joins.push(Join {
                    kind: JoinKind::Inner,
                    table: self.table_ref()?,
                    condition: JoinCondition::All,
                });
                continue;
            }
            let is_natural = self.eat("natural");
            let Some(kind) = self.join_kind()? else {
                if is_natural {
                    self.expect("join")?;
                }
                return Ok(FromItem { first, joins });
            };
            let table = self.table_ref()?;
            let condition = if is_natural {
                // Any column may be one that both have.
                self.mentions.all = Some(());
                JoinCondition::Natural
            } else if self.eat("on") {
                JoinCondition::On(self.expr()?)
            } else if self.eat("using") {
                JoinCondition::Using(self.column_names()?)
            } else {
                JoinCondition::All
            };
            let is_said = match &condition {
                JoinCondition::All => matches!(kind, JoinKind::Inner),
                JoinCondition::On(_) | JoinCondition::Natural => true,
                JoinCondition::Using(columns) => !columns.is_empty(),
            };
            if !is_said {
                return Err(SqlError::unsupported(Construct::Join, at));
            }
            // What is on the left is within what the join is then.
            if matches!(kind, JoinKind::Right | JoinKind::Full) {
                depth = depth.saturating_add(1);
                self.size.reach(depth);
            }
            if depth > Self::MAX_DEPTH {
                return Err(SqlError::TooDeep { at });
            }
            // Either side is read again for the rows that only the right has.
            if matches!(kind, JoinKind::Full) {
                self.count_tables(self.size.tables.saturating_sub(before), at)?;
            }
            joins.push(Join {
                kind,
                table,
                condition,
            });
        }
    }

    /// `[INNER | {LEFT | RIGHT | FULL} [OUTER]] JOIN`, if one is next.
    fn join_kind(&mut self) -> Result<Option<JoinKind>, SqlError> {
        let outer = [
            ("left", JoinKind::Left),
            ("right", JoinKind::Right),
            ("full", JoinKind::Full),
        ];
        for (word, kind) in outer {
            if self.eat(word) {
                self.eat("outer");
                self.expect("join")?;
                return Ok(Some(kind));
            }
        }
        if self.eat("inner") {
            self.expect("join")?;
            return Ok(Some(JoinKind::Inner));
        }
        Ok(self.eat("join").then_some(JoinKind::Inner))
    }

    /// A table: `[schema.]label [[AS] alias [(column, …)]]`, `GRAPH_TABLE ( … ) [[AS] alias]`,
    /// `[LATERAL] ( query ) [[AS] alias [(column, …)]]`, `( table JOIN table … )` or
    /// `[LATERAL] function(…) [WITH ORDINALITY] [[AS] alias [(column, …)]]`.
    pub(super) fn table_ref(&mut self) -> Result<TableRef, SqlError> {
        let at = self.at();
        self.count_tables(1, at)?;
        if self.is_word(0, GRAPH_TABLE) && matches!(self.kind(1), Kind::Symbol(Symbol::Open)) {
            let source = self.graph_table()?;
            let alias = self.alias()?;
            return Ok(TableRef { at, source, alias });
        }
        let is_lateral = self.eat("lateral");
        if self.is_symbol(Symbol::Open) {
            self.bump();
            if !self.at_query() {
                if is_lateral || self.is_word(0, "table") {
                    return Err(SqlError::unsupported(Construct::TableFactor, at));
                }
                return self.table_of_joined(at);
            }
            let rows = DerivedRows::Query(Arc::from(self.deeper(Self::subquery)?));
            let reach = if is_lateral {
                Reach::Lateral
            } else {
                Reach::Alone
            };
            return self.derived_table(at, rows, reach);
        }
        // No table has rows of another.
        let _alone = self.eat("only");
        if self.is_word(0, "rows") && self.is_word(1, "from") {
            let rows = self.rows_from()?;
            return self.derived_table(at, rows, Reach::Lateral);
        }
        let begun = self.next;
        let (graph, label) = self.graph_and_label()?;
        if self.is_symbol(Symbol::Open) && graph.is_none() && label.folded == JSON_TABLE {
            let rows = self.json_table()?;
            let mut table = self.derived_table(at, rows, Reach::Lateral)?;
            table.alias = table.alias.or(Some(label.folded));
            return Ok(table);
        }
        let is_ours = |schema: &String| schema == SYSTEM || is_expanding(schema, &label.folded);
        if self.is_symbol(Symbol::Open) && graph.as_ref().is_none_or(is_ours) {
            let is_of_records = JsonFunction::named(&label.folded)
                .is_some_and(|function| function.result() == JsonResult::Records);
            if is_of_records {
                return self.records(label, at);
            }
            if let Some(table) = self.routine_table((graph.as_deref(), &label), (at, begun))? {
                return Ok(table);
            }
            let rows = self.function_rows(label.folded, at)?;
            let mut table = self.derived_table(at, rows, Reach::Lateral)?;
            table.alias = table.alias.or(Some(label.written));
            return Ok(table);
        }
        if self.is_symbol(Symbol::Open)
            && let Some(table) = self.routine_table((graph.as_deref(), &label), (at, begun))?
        {
            return Ok(table);
        }
        if is_lateral || self.is_symbol(Symbol::Dot) || self.is_symbol(Symbol::Open) {
            return Err(SqlError::unsupported(Construct::TableFactor, at));
        }
        self.table_named((graph, label), begun, at)
    }

    /// The table that is called `label`, in `graph` if that is said, which was read `at` the token
    /// of index `begun`.
    fn table_named(
        &mut self,
        (graph, label): (Option<String>, Name),
        begun: usize,
        at: Location,
    ) -> Result<TableRef, SqlError> {
        let common = match graph {
            None => self.common_named(&label, at)?,
            Some(_) => None,
        };
        let own = label.clone();
        let is_said = graph.is_some();
        let PlacedTable {
            graph,
            label,
            alias: called,
            schema,
        } = if common.is_some() {
            // It is in no schema.
            PlacedTable {
                graph,
                label,
                alias: None,
                schema: None,
            }
        } else {
            self.placed_table((graph, label))?
        };
        let is_own = schema.is_some();
        let common = match schema {
            Some(schema) => {
                if !is_said {
                    self.is_bare(begun, schema);
                }
                self.viewed(&label, at)?
            }
            None => common,
        };
        if let Some(TableSource::Derived {
            rows,
            reach,
            columns,
        }) = common
        {
            let mut table = self.derived_table(at, rows, reach)?;
            table.alias = table.alias.or(Some(own.folded));
            if let TableSource::Derived { columns: named, .. } = &mut table.source {
                let given = std::mem::take(named);
                let kept = columns.into_iter().skip(given.len());
                *named = given.into_iter().chain(kept).collect();
            }
            return Ok(table);
        }
        let said = self.alias()?;
        if said.is_none() && self.is_symbol(Symbol::Open) {
            return Err(SqlError::unsupported(Construct::TableFactor, at));
        }
        let columns = self.column_names()?;
        let alias = said.or(called);
        let known = self.known.get(&label.folded).filter(|_| is_own).cloned();
        let source = TableSource::Named {
            graph,
            label,
            known,
        };
        let mut table = TableRef { at, source, alias };
        if self.eat("tablesample") {
            table = self.sampled(table, own.written)?;
        }
        if columns.is_empty() {
            return Ok(table);
        }
        let alias = table.alias.clone();
        Ok(TableRef {
            at,
            source: TableSource::Derived {
                rows: DerivedRows::Query(Arc::from(every_row_of(table, at))),
                reach: Reach::Alone,
                columns,
            },
            alias,
        })
    }

    /// `[schema.]label`.
    pub(super) fn graph_and_label(&mut self) -> Result<(Option<String>, Name), SqlError> {
        let first = self.catalog_name()?;
        Ok(if self.eat_symbol(Symbol::Dot) {
            (Some(first.folded), self.catalog_name()?)
        } else {
            (None, first)
        })
    }

    /// `{BERNOULLI | SYSTEM} ( percentage )` after a `table` called `own`, which is a query of so
    /// many of its rows. Each is drawn on its own by either method.
    fn sampled(&mut self, mut table: TableRef, own: String) -> Result<TableRef, SqlError> {
        let at = self.at();
        if !self.eat("bernoulli") && !self.eat("system") {
            return Err(self.unsupported(Construct::TableFactor));
        }
        self.expect_symbol(Symbol::Open, "(")?;
        let percentage = self.expr()?;
        self.expect_symbol(Symbol::Close, ")")?;
        // The same rows again would take the same numbers drawn for each.
        if self.is_word(0, "repeatable") {
            return Err(self.unsupported(Construct::TableFactor));
        }
        let spoken = |kind| Expr { kind, at };
        let binary =
            |left, op, right| spoken(ExprKind::Binary(Box::new(left), op, Box::new(right)));
        let random = Function::plain(at, Spelling::Call, "random", Vec::new());
        let drawn = binary(
            spoken(ExprKind::Function(random)),
            Operator::Arithmetic(BinaryOp::Mul),
            spoken(ExprKind::Literal(Value::Int64(100))),
        );
        let alias = table.alias.clone().or(Some(own));
        let first = table.at;
        table.alias.clone_from(&alias);
        let mut rows = every_row_of(table, at);
        rows.filter = Some(binary(drawn, Operator::Compare(CmpOp::Lt), percentage));
        Ok(TableRef {
            at: first,
            source: TableSource::Derived {
                rows: DerivedRows::Query(Arc::from(rows)),
                reach: Reach::Alone,
                columns: Vec::new(),
            },
            alias,
        })
    }

    /// `table JOIN table … )`, the tables within parentheses that begin `at`.
    fn table_of_joined(&mut self, at: Location) -> Result<TableRef, SqlError> {
        let joined = self.deeper(Self::joined_tables)?;
        self.expect_symbol(Symbol::Close, ")")?;
        let is_within = matches!(joined.first.source, TableSource::Joined(_));
        if joined.joins.is_empty() && !is_within || self.alias()?.is_some() {
            return Err(SqlError::unsupported(Construct::TableFactor, at));
        }
        Ok(TableRef {
            at,
            source: TableSource::Joined(Box::new(joined)),
            alias: None,
        })
    }

    /// `ROWS FROM (call, …) [WITH ORDINALITY]`: the rows of several functions side by side.
    fn rows_from(&mut self) -> Result<DerivedRows, SqlError> {
        self.expect("rows")?;
        self.expect("from")?;
        self.expect_symbol(Symbol::Open, "(")?;
        let functions = self.list(|parser| {
            let at = parser.at();
            let name = parser.catalog_name()?;
            parser.function(name.folded, at)
        })?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(DerivedRows::Functions(functions, self.ordinality()))
    }

    /// `[WITH ORDINALITY]`
    pub(super) fn ordinality(&mut self) -> Ordinality {
        if self.is_word(0, "with") && self.is_word(1, "ordinality") {
            self.bump();
            self.bump();
            Ordinality::Numbered
        } else {
            Ordinality::Plain
        }
    }

    /// `(argument, …) [WITH ORDINALITY]` after the name of a function in `FROM`. Several arguments
    /// of `unnest` are as many calls, side by side.
    pub(super) fn function_rows(
        &mut self,
        name: String,
        at: Location,
    ) -> Result<DerivedRows, SqlError> {
        if name == OPTIONS {
            return self.options(at);
        }
        if name == EXPANDING {
            return self.numbered(at);
        }
        if name == keywords::CALLED {
            self.expect_symbol(Symbol::Open, "(")?;
            self.expect_symbol(Symbol::Close, ")")?;
            return Ok(keywords::rows(at));
        }
        let function = self.function(name, at)?;
        let ordinality = self.ordinality();
        if function.name != "unnest" {
            return Ok(DerivedRows::Functions(vec![function], ordinality));
        }
        let Function {
            spelling,
            at,
            name,
            duplicates,
            args,
            order_by,
            ordering,
            filter,
        } = function;
        if !order_by.is_empty() || filter.is_some() {
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        let each = |argument: Argument| Function {
            spelling,
            at,
            name: name.clone(),
            duplicates,
            args: vec![argument],
            order_by: Vec::new(),
            ordering,
            filter: None,
        };
        let functions = args.into_iter().map(each).collect();
        Ok(DerivedRows::Functions(functions, ordinality))
    }

    /// `(texts)` after `pg_options_to_table`: the name and the value of each, which `=` is between.
    fn options(&mut self, at: Location) -> Result<DerivedRows, SqlError> {
        self.expect_symbol(Symbol::Open, "(")?;
        let texts = self.expr()?;
        self.expect_symbol(Symbol::Close, ")")?;
        let of = |kind| Expr { kind, at };
        let call = |name, args| {
            let function = Function::plain(at, Spelling::Call, name, args);
            of(ExprKind::Function(function))
        };
        let option = || {
            of(ExprKind::Column {
                table: None,
                column: Name::quoted("option"),
            })
        };
        let text = |text: &str| of(ExprKind::Literal(Value::Text(text.to_owned())));
        let place = call("strpos", vec![option(), text("=")]);
        // There is no value where there is none.
        let place = call(
            "nullif",
            vec![place, of(ExprKind::Literal(Value::Int64(0)))],
        );
        let one = of(ExprKind::Literal(Value::Int64(1)));
        let plus = Operator::Arithmetic(BinaryOp::Add);
        let after = of(ExprKind::Binary(Box::new(place), plus, Box::new(one)));
        let name = call("split_part", {
            let first = of(ExprKind::Literal(Value::Int64(1)));
            vec![option(), text("="), first]
        });
        let value = call("substr", vec![option(), after]);
        let items = [("option_name", name), ("option_value", value)];
        let items = items.map(|(alias, expr)| SelectItem::Expr {
            expr,
            alias: Some(alias.to_owned()),
        });
        let each = Function::plain(at, Spelling::Call, "unnest", vec![texts]);
        let first = TableRef {
            at,
            source: TableSource::Derived {
                rows: DerivedRows::Functions(vec![each], Ordinality::Plain),
                reach: Reach::Lateral,
                columns: vec![Name::quoted("option")],
            },
            alias: Some(String::from("option")),
        };
        let joins = Vec::new();
        let query = selected(items.into(), vec![FromItem { first, joins }], at);
        Ok(DerivedRows::Query(Arc::from(query)))
    }

    /// `(document) [AS] [alias] (column type, …)` after the `name` of a function of records.
    fn records(&mut self, name: Name, at: Location) -> Result<TableRef, SqlError> {
        let function = self.function(name.folded, at)?;
        self.eat("as");
        let alias = if self.is_symbol(Symbol::Open) {
            None
        } else {
            self.alias()?
        };
        if !self.eat_symbol(Symbol::Open) {
            return Err(SqlError::unsupported(Construct::TableFactor, at));
        }
        let columns = self.list(|parser| {
            let name = parser.catalog_name()?;
            let at = parser.at();
            match parser.postfix_type()? {
                Type::Value(value_type) => Ok((name, value_type)),
                Type::Domain(_) | Type::Object(_) | Type::Objects(_) => {
                    Err(SqlError::unsupported(Construct::TableFactor, at))
                }
            }
        })?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(TableRef {
            at,
            source: TableSource::Derived {
                rows: DerivedRows::Records(function, columns),
                reach: Reach::Lateral,
                columns: Vec::new(),
            },
            alias: alias.or(Some(name.written)),
        })
    }

    /// `[[AS] alias [(column, …)]]` after `rows`, which begin `at`.
    pub(super) fn derived_table(
        &mut self,
        at: Location,
        rows: DerivedRows,
        reach: Reach,
    ) -> Result<TableRef, SqlError> {
        let alias = self.alias()?;
        let columns = if alias.is_some() {
            self.column_names()?
        } else {
            Vec::new()
        };
        Ok(TableRef {
            at,
            source: TableSource::Derived {
                rows,
                reach,
                columns,
            },
            alias,
        })
    }

    /// `[(column, …)]`
    pub(super) fn column_names(&mut self) -> Result<Vec<Name>, SqlError> {
        if !self.eat_symbol(Symbol::Open) {
            return Ok(Vec::new());
        }
        let columns = self.list(Self::catalog_name)?;
        self.expect_symbol(Symbol::Close, ")")?;
        Ok(columns)
    }

    /// `(…), …`, whose entries `parse` reads.
    pub(super) fn rows<T>(
        &mut self,
        parse: impl Fn(&mut Self) -> Result<T, SqlError>,
    ) -> Result<Vec<Vec<T>>, SqlError> {
        self.list(|parser| {
            parser.expect_symbol(Symbol::Open, "(")?;
            let row = parser.list(&parse)?;
            parser.expect_symbol(Symbol::Close, ")")?;
            Ok(row)
        })
    }

    /// `GRAPH_TABLE ( … )`: the GQL between the parentheses, parsed by `leaph-gql`.
    fn graph_table(&mut self) -> Result<TableSource, SqlError> {
        let at = self.at();
        let open = self.next.saturating_add(1);
        let mut depth = 0_usize;
        let mut close = None;
        for (index, token) in self.tokens.iter().enumerate().skip(open) {
            match token.kind {
                Kind::Symbol(Symbol::Open) => depth = depth.saturating_add(1),
                Kind::Symbol(Symbol::Close) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        close = Some(index);
                        break;
                    }
                }
                Kind::End => break,
                Kind::Word(_)
                | Kind::Quoted(_)
                | Kind::Text(_)
                | Kind::Number(_)
                | Kind::Parameter(_)
                | Kind::Symbol(_)
                | Kind::Other(_) => {}
            }
        }
        let start = |index: usize| self.tokens.get(index).map(|token| token.start);
        let operand = close
            .and_then(|close| {
                let from = start(open)?.checked_add(1)?;
                self.sql.get(from..start(close)?)
            })
            .ok_or(SqlError::Syntax {
                at,
                expected: "the ) that closes GRAPH_TABLE",
                found: String::from("the end"),
            })?;
        let table = leaph_gql::parser::parse_graph_table(operand)?;
        self.next = close.map_or(self.tokens.len(), |close| close.saturating_add(1));
        Ok(TableSource::Graph(Box::new(table)))
    }
}
