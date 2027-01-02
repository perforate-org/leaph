//! The table a `SELECT` reads: one vertex or edge label seen as a table, or one `GRAPH_TABLE`.

use std::ops::Range;

use leaph_gql::Value;
use leaph_gql::ast::{
    BinaryOp, CmpOp, EdgePattern, Expr, ExprKind, GraphPattern, GraphTable, InsertEdgePattern,
    InsertElement, InsertNodePattern, InsertPathPattern, InsertStatement, IsOrColon, LetBinding,
    LetStatement, MatchStatement, NodePattern, ObjectName, Overriding, PathFactor, PathPattern,
    PathPatternExpr, PathPrimary, PathTerm, PropertySetting, SearchStatement, SetItem,
    SetStatement, SimpleQueryStatement, ValueType, WhenClause,
};
#[cfg(feature = "cypher")]
use leaph_gql::ast::{InsertConflict, MergeBy, MergeStatement};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;
use leaph_gql::type_check::types::is_temporal_vt;
use leaph_gql::types::{EdgeDirection, LabelExpr};
use leaph_gql_planner::{collect_expr_variables, for_each_immediate_child_expr};

use super::derived::Bound;
use super::expr::{entry, nullable};
use super::returning::{self, Added, Rows};
use super::shown::{Look, Shown, is_of_integers, nearest, object};
use super::system;
use crate::catalog::{OWN_SCHEMA, SystemTable};
use crate::error::{Construct, Location, Sought, SqlError};
use crate::literal;
use crate::literal::is_moment;
use crate::syntax::ast as sql;

/// A `FROM` item: a vertex label, an edge label or a graph table, read by one name.
#[derive(Clone)]
pub(crate) struct Table {
    /// The name the query reads it by: its alias, or else the label (`graph_table` for an
    /// unaliased graph table).
    name: String,
    /// The GQL variable its rows bind to.
    variable: String,
    /// Where its rows come from.
    source: Source,
    /// The table of the system that it is, if it is one.
    system: Option<&'static SystemTable>,
    /// The columns that `USING` has made one with those of other tables.
    merged: Vec<Same>,
    /// Whether a join may have found no row of it.
    presence: Presence,
    /// How many tables the statement writes before it.
    place: usize,
}

/// That `USING` has made a column of a table one with that of another.
#[derive(Clone)]
pub(crate) struct Same {
    /// What it is called.
    pub(crate) name: String,
    /// The place of the other table.
    pub(crate) other: usize,
    /// The places of the tables that the join puts together.
    pub(crate) within: Range<usize>,
    /// Which one of the columns that the join makes one it is.
    pub(crate) nth: usize,
    /// What reads it where no table is named: the other table does, if nothing.
    pub(crate) read: Option<Unnamed>,
}

impl Same {
    /// Whether it holds among `tables`.
    fn is_among(&self, tables: &[Table]) -> bool {
        tables.iter().any(|table| table.place == self.other)
    }
}

/// What reads a column where no table is named.
#[derive(Clone)]
pub(crate) enum Unnamed {
    /// The table of this name, by this column.
    Of(String, sql::Name),
    /// The first, or the second where that is null.
    Either(Box<Self>, Box<Self>),
}

impl Unnamed {
    /// It, or `other` where it is null.
    pub(crate) fn or(self, other: Self) -> Self {
        Self::Either(Box::new(self), Box::new(other))
    }

    /// What it means in SQL.
    pub(crate) fn expr(&self) -> sql::Expr {
        let of = |kind| sql::Expr {
            kind,
            at: Location::START,
        };
        of(match self {
            Self::Of(table, column) => sql::ExprKind::Column {
                table: Some(sql::Qualifier::implied(table)),
                column: column.clone(),
            },
            Self::Either(first, second) => {
                let found = sql::ExprKind::IsNull(Box::new(first.expr()), sql::Negation::Negated);
                sql::ExprKind::Case {
                    operand: None,
                    whens: vec![sql::Branch {
                        at: Location::START,
                        test: of(found),
                        result: first.expr(),
                    }],
                    otherwise: Some(Box::new(second.expr())),
                }
            }
        })
    }
}

/// A column of a table.
#[derive(Clone)]
pub(crate) struct Column {
    /// The name.
    pub(crate) name: String,
    /// What reads it.
    pub(crate) read: Expr,
    /// What is known of its values.
    pub(crate) look: Look,
}

/// Which GQL variable a table binds its rows to.
#[derive(Clone, Copy)]
pub(crate) enum Naming {
    /// Its SQL name: the tables of a statement.
    AsWritten,
    /// A name only subquery `n` uses, so its tables never meet a variable of a query around it.
    Fresh(usize),
}

impl Naming {
    /// The variable of the table read by `name`.
    fn variable(self, name: &str) -> String {
        match self {
            Self::AsWritten => name.to_owned(),
            Self::Fresh(n) => format!("__t{n}_{name}"),
        }
    }
}

/// Whether a table's rows must match for a result row to exist.
#[derive(Clone, Copy)]
pub(crate) enum Presence {
    /// Every result row has one of this table's rows (`FROM`, inner and cross joins).
    Required,
    /// A result row without a matching row of this table has nulls for it (`LEFT JOIN`).
    Optional,
}

/// From where the columns of a table are read.
#[derive(Clone, Copy)]
pub(crate) enum Sight {
    /// The condition that joins it.
    Joining,
    /// Anywhere else.
    Joined,
}

/// Where a table's rows come from.
#[derive(Clone)]
enum Source {
    /// One row per vertex with the label.
    Label {
        /// The vertex label.
        label: String,
        /// The graph that holds the label, when the query names one (`graph.label`).
        graph: Option<ObjectName>,
        /// The columns the label declares.
        columns: Columns,
        /// The column that is its key, if it declares one.
        key: Option<Key>,
    },
    /// One row per edge with the label.
    Edge {
        /// The edge label.
        label: String,
        /// The graph that holds the label, when the query names one (`graph.label`).
        graph: Option<ObjectName>,
        /// The columns the label declares.
        columns: Columns,
        /// The vertex its source binds to.
        src: End,
        /// The vertex its destination binds to.
        dst: End,
        /// How `src` and `dst` name those vertices.
        keys: [Option<Key>; 2],
    },
    /// One row per match of a `GRAPH_TABLE` pattern.
    Graph {
        /// The graph the pattern matches against, when named.
        graph: Option<ObjectName>,
        /// The pattern, with its own `WHERE`.
        pattern: GraphPattern,
        /// The `SEARCH` that ranks the pattern's matches, when the operand has one.
        search: Option<Box<SearchStatement>>,
        /// The `COLUMNS`, each with its name and the expression over the pattern's variables
        /// that computes it.
        columns: Vec<Column>,
    },
    /// One row per row that the statement makes for itself.
    Derived {
        /// What binds each row, unless that is done already.
        rows: Option<Box<SimpleQueryStatement>>,
        /// The columns, each with its name and the expression over what `rows` binds that
        /// reads it.
        columns: Vec<Column>,
        /// The columns that `*` leaves out.
        hidden: Vec<Column>,
        /// What its rows are.
        row: Row,
    },
}

/// The columns of a table, and those that `*` leaves out.
type Both = (Vec<Column>, Vec<Column>);

/// What is kept of the rows of tables, for what reads them later: variables, and the value of each.
pub(crate) struct Kept {
    /// What their names begin with.
    prefix: String,
    /// The variables, and what each is made of.
    values: Vec<(String, Expr)>,
}

impl Kept {
    /// Nothing yet, in variables whose names are to begin with `prefix`.
    pub(crate) const fn by(prefix: String) -> Self {
        Self {
            prefix,
            values: Vec::new(),
        }
    }

    /// The variable that `value` is kept in.
    fn keep(&mut self, value: Expr) -> String {
        let mut values = self.values.iter();
        if let Some((name, _)) = values.find(|(_, kept)| *kept == value) {
            return name.clone();
        }
        let name = format!("{}_{}", self.prefix, self.values.len());
        self.values.push((name.clone(), value));
        name
    }

    /// The variables that `is_read` accepts, with what each is made of.
    pub(crate) fn only(self, is_read: impl Fn(&String) -> bool) -> Vec<(String, Expr)> {
        let mut values = self.values;
        values.retain(|(name, _)| is_read(name));
        values
    }

    /// The same, but one at least, so that there is something of each row.
    pub(crate) fn read(self, is_read: impl Fn(&String) -> bool) -> Vec<(String, Expr)> {
        let there = format!("{}_", self.prefix);
        let mut values = self.only(is_read);
        if values.is_empty() {
            values.push((there, Expr::new(ExprKind::Literal(Value::Bool(true)))));
        }
        values
    }
}

/// What a row of a table that the statement makes for itself is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    /// All of its columns.
    Whole,
    /// The value of its one column: a function gives it.
    Itself,
    /// All of its columns, which only its name reads: `*` leaves them out.
    Listed,
    /// None, so that every column is NULL.
    None,
    /// The same, where only the name of the table reads those.
    Missing,
}

/// A declared column that is the key of its label: it, and not the element id, is what `src` and
/// `dst` read of edges between such vertices, as it is what a new edge names them by.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    /// The label.
    label: String,
    /// The column, as the schema spells it.
    column: String,
}

impl Key {
    /// The key of `label` in `schema`.
    fn of(schema: &dyn PropertySchema, label: &str) -> Option<Self> {
        let column = schema.node_key(label)?;
        let label = label.to_owned();
        Some(Self { label, column })
    }

    /// The key of the vertices at one end of an edge, which have one of `labels`. Vertices of
    /// several tables may share a key's value, so those are named by their element ids.
    fn of_end(schema: &dyn PropertySchema, labels: &[String]) -> Option<Self> {
        if let [only] = labels {
            Self::of(schema, only)
        } else {
            None
        }
    }
}

/// The vertex an edge table binds one of its endpoints to.
#[derive(Clone)]
enum End {
    /// A variable of its own, named by [`endpoint`], which nothing else reads.
    Own,
    /// The vertex of another table, which a join condition says it is (`p.id = l.src`): the
    /// edge is then found from that vertex, or that vertex from the edge, instead of each table
    /// being read on its own and the condition checked on every pair.
    Joined {
        /// The variable of that vertex.
        variable: String,
        /// The label the vertex must have, when it is a vertex table's row, so a `MATCH` that
        /// binds it from the edge reads only the vertices that table has.
        label: Option<String>,
    },
}

/// A column a table has without declaring it: the vertex or edge `id`, and an edge's `src` and
/// `dst`, which read the key of its endpoints, or their `id` where they have none. Each has a second name, with a `_` before it,
/// that always reads the element id: a table may declare a column called `id` of its own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Implicit {
    /// The element's own `id`.
    Id,
    /// The `id` of an edge's source vertex.
    Src,
    /// The `id` of an edge's destination vertex.
    Dst,
}

/// The column of every table of the system that says which one it is.
const TABLE_OBJECT: &str = "tableoid";

/// What PostgreSQL calls the place of a row, by which statements name the rows that a query finds.
/// Here it is another name of the element id, unless the table declares a column of that name.
const PLACE: &str = "ctid";

impl Implicit {
    /// The columns every edge table has.
    const EDGE: &[Self] = &[Self::Id, Self::Src, Self::Dst];
    /// The columns every declared vertex table has.
    const VERTEX: &[Self] = &[Self::Id];

    /// The column's name.
    const fn name(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Src => "src",
            Self::Dst => "dst",
        }
    }

    /// Its name for the element id, which no table may declare.
    const fn system_name(self) -> &'static str {
        match self {
            Self::Id => "_id",
            Self::Src => "_src",
            Self::Dst => "_dst",
        }
    }
}

/// What a query reads by the name of an implicit column.
#[derive(Clone, Copy)]
struct Named {
    /// The column.
    column: Implicit,
    /// The name it is read by.
    name: &'static str,
    /// How an endpoint is read.
    by: By,
}

impl Named {
    /// `column` by its own name.
    const fn plain(column: Implicit) -> Self {
        Self {
            column,
            name: column.name(),
            by: By::Key,
        }
    }
}

/// How a column names an element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    /// By its element id.
    Element,
    /// By the key of its label, if that has one.
    Key,
}

/// A vertex a table's row binds.
pub(crate) enum Vertex {
    /// A vertex table's row, which has the label, and the key of that.
    Row(String, Option<Key>),
    /// An edge table's endpoint, bound to a variable of its own, with the key of its label.
    End(Option<Key>),
}

impl Vertex {
    /// The key that names it.
    fn key(&self) -> Option<&Key> {
        let (Self::Row(_, key) | Self::End(key)) = self;
        key.as_ref()
    }

    /// Whether it has a value in `column`, and so equals itself there: its element id, when
    /// `column` is none, or its key.
    pub(crate) fn is_named_by(&self, column: Option<&str>) -> bool {
        column.is_none_or(|column| self.key().is_some_and(|key| key.column == column))
    }

    /// Whether it is `other` once both have the same in the columns `own` and `others`: these
    /// are the key of one label, which both have.
    pub(crate) fn is_same_by(&self, own: &str, other: &Self, others: &str) -> bool {
        let is_key = |key: &&Key| key.column == own && key.column == others;
        self.key()
            .filter(is_key)
            .is_some_and(|key| other.key() == Some(key))
    }
}

/// The variables that the rows of a table are bound to.
pub(crate) enum Binds {
    /// A vertex.
    Vertex(String),
    /// An edge, and the vertices that it leads from and to.
    Edge(String, [String; 2]),
    /// What a statement makes.
    Made(Vec<String>),
}

/// A column that every table of a kind has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Implied {
    /// It is kept by the database.
    Kept,
    /// It is an end of an edge, which an `INSERT` gives.
    End,
}

/// What a column of an `INSERT` writes.
pub(crate) enum Written {
    /// A vertex's element id: the row adds the label to that existing vertex.
    Id,
    /// An edge's source vertex, named by its key or its `id`.
    Src,
    /// An edge's destination vertex, named by its key or its `id`.
    Dst,
    /// A property.
    Property(String),
}

impl Written {
    /// It, as SQL names it.
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Id => "_id",
            Self::Src => "src",
            Self::Dst => "dst",
            Self::Property(property) => property,
        }
    }

    /// Whether what it is given is the name of a vertex, which is to be found.
    pub(crate) const fn names_vertex(&self) -> bool {
        match self {
            Self::Id | Self::Src | Self::Dst => true,
            Self::Property(_) => false,
        }
    }
}

/// One row of an `INSERT` that adds a label to an existing vertex: the value naming it by its
/// `id`, and the properties to give it.
pub(crate) struct LabelRow {
    /// The `id` of the vertex.
    pub(crate) id: Expr,
    /// The properties to give it.
    pub(crate) properties: Vec<PropertySetting>,
}

/// One row of an edge `INSERT`: the values naming its endpoints, and its properties.
pub(crate) struct EdgeRow {
    /// The value naming the source vertex.
    pub(crate) src: Expr,
    /// The value naming the destination vertex.
    pub(crate) dst: Expr,
    /// The properties to give the edge.
    pub(crate) properties: Vec<PropertySetting>,
}

/// A property that the schema declares: a column of its label.
#[derive(Clone)]
struct Property {
    name: String,
    value_type: ValueType,
}

/// The columns of a label, as the schema knows them.
#[derive(Clone)]
enum Columns {
    /// The schema declares these properties, in its order.
    Declared(Vec<Property>),
    /// The schema declares none: any column name reads a property of that name.
    Open,
}

impl Table {
    /// Says that a join may find no row of it.
    pub(crate) const fn may_be_missing(&mut self) {
        self.presence = Presence::Optional;
    }

    /// What is null just where a join has found no row of it, if one may.
    pub(crate) fn found(&self) -> Option<Expr> {
        if matches!(
            &self.source,
            Source::Derived {
                row: Row::None | Row::Missing,
                ..
            }
        ) {
            return Some(Expr::new(ExprKind::Literal(Value::Null)));
        }
        match self.presence {
            Presence::Required => None,
            Presence::Optional => Some(super::variable(self.variable.clone())),
        }
    }

    /// The one column of it that a row of it is, if one is.
    pub(crate) fn itself(&self) -> Option<&Column> {
        #[expect(clippy::wildcard_enum_match_arm, reason = "no other rows are values")]
        match &self.source {
            Source::Derived {
                columns,
                row: Row::Itself,
                ..
            } => columns.first(),
            _ => None,
        }
    }

    /// The column of the `known` ones that `column` names. What gives values is itself one, by the
    /// name of the table.
    fn known<'a>(
        &'a self,
        known: &'a [Column],
        column: &sql::Name,
    ) -> Result<Option<&'a Column>, SqlError> {
        let known = known.iter().chain(self.hidden());
        let named = known.filter(|known| column.names(&known.name));
        let itself = || self.itself().filter(|_| column.names(&self.name));
        Ok(one_of(named, column)?.or_else(itself))
    }

    /// Whether only its name reads its columns.
    pub(crate) const fn is_listed(&self) -> bool {
        matches!(
            self.source,
            Source::Derived {
                row: Row::Listed | Row::Missing,
                ..
            }
        )
    }

    /// The columns that `*` leaves out, where the statement says what computes them.
    pub(super) fn hidden(&self) -> &[Column] {
        match &self.source {
            Source::Derived { hidden, .. } => hidden,
            Source::Label { .. } | Source::Edge { .. } | Source::Graph { .. } => &[],
        }
    }

    /// It, read by `name`.
    pub(crate) fn called(self, name: String) -> Self {
        Self { name, ..self }
    }

    /// It where the statement writes it after `place` others.
    pub(crate) fn at_place(self, place: usize) -> Self {
        Self { place, ..self }
    }

    /// How many tables the statement writes before it.
    pub(crate) const fn place(&self) -> usize {
        self.place
    }

    /// The table read by `name` whose rows, which are `row`, a statement binds, with each of the
    /// columns and what reads it; `n` is the number of the subquery that it is.
    pub(crate) fn derived(name: String, (rows, columns): Bound, row: Row, n: usize) -> Self {
        Self {
            variable: format!("__p{n}"),
            name,
            system: None,
            merged: Vec::new(),
            presence: Presence::Required,
            place: 0,
            source: Source::Derived {
                rows: Some(Box::new(rows)),
                columns,
                row,
                hidden: Vec::new(),
            },
        }
    }

    /// Has these columns too, each in the place of the one of its name.
    pub(crate) fn give(&mut self, more: Vec<Column>) {
        if let Source::Derived { columns, .. } = &mut self.source {
            for column in more {
                match columns.iter_mut().find(|own| own.name == column.name) {
                    Some(own) => *own = column,
                    None => columns.push(column),
                }
            }
        }
    }

    /// Has none of these columns any more.
    pub(crate) fn forget(&mut self, names: &[String]) {
        if let Source::Derived { columns, .. } = &mut self.source {
            columns.retain(|own| !names.contains(&own.name));
        }
    }

    /// Has what reads each of its columns, of rows that are bound already, be what `settled` makes
    /// of it.
    pub(super) fn settle(&mut self, mut settled: impl FnMut(&str, &mut Expr)) {
        if let Source::Derived { columns, .. } = &mut self.source {
            for column in columns {
                settled(&column.name, &mut column.read);
            }
        }
    }

    /// Whether what reads one of the columns of rows that are bound already reads a variable that
    /// `is_it`.
    pub(super) fn reads(&self, is_it: &dyn Fn(&str) -> bool) -> bool {
        let Source::Derived { columns, .. } = &self.source else {
            return false;
        };
        let mut columns = columns.iter();
        columns.any(|one| super::window::reads(&one.read, is_it))
    }

    /// The same table, with these columns that `*` leaves out.
    pub(crate) fn hiding(mut self, more: Vec<Column>) -> Self {
        if let Source::Derived { hidden, .. } = &mut self.source {
            hidden.extend(more);
        }
        self
    }

    /// What reads the column that `*` leaves out and that is called `name`, if there is one.
    pub(crate) fn hidden_as(&self, name: &str) -> Option<&Expr> {
        let mut hidden = self.hidden().iter();
        let hidden = hidden.find(|hidden| hidden.name == name);
        hidden.map(|hidden| &hidden.read)
    }

    /// The table `name` as one row of it is read, with the variable of its name for each of
    /// `columns`, which have these types.
    pub(crate) fn of_row(name: String, columns: Vec<(String, ValueType)>) -> Self {
        let columns = columns.into_iter().map(|(name, value_type)| {
            let read = Expr::new(ExprKind::Variable(name.clone()));
            (name, value_type, read)
        });
        Self::of_values(name, columns.collect())
    }

    /// The table read by `name` of one row, with the type of each of `columns` and what reads it.
    pub(crate) fn of_values(name: String, columns: Vec<(String, ValueType, Expr)>) -> Self {
        let columns = columns.into_iter().map(|(name, value_type, read)| Column {
            name,
            read,
            look: Look {
                value_type: Some(value_type),
                ..Look::PLAIN
            },
        });
        Self::of_columns(name, columns.collect())
    }

    /// The same, where only its name reads its columns, or none of it at all if it `is_missing`.
    pub(crate) fn listed(mut self, is_there: Presence) -> Self {
        if let Source::Derived { row, .. } = &mut self.source {
            *row = match is_there {
                Presence::Required => Row::Listed,
                Presence::Optional => Row::Missing,
            };
        }
        self
    }

    /// The same of these `columns`.
    pub(crate) fn of_columns(name: String, columns: Vec<Column>) -> Self {
        Self {
            variable: name.clone(),
            name,
            system: None,
            merged: Vec::new(),
            presence: Presence::Required,
            place: 0,
            source: Source::Derived {
                rows: None,
                row: Row::Whole,
                columns,
                hidden: Vec::new(),
            },
        }
    }

    /// The table read by `name` whose rows are bound already, with each of `columns` and what
    /// reads it.
    #[cfg(feature = "cypher")]
    pub(crate) fn bound(&self, name: String, columns: Vec<(String, Expr)>) -> Self {
        let columns = columns.into_iter().map(|(name, read)| Column {
            look: self.look(&name),
            name,
            read,
        });
        let columns = columns.collect();
        Self {
            variable: name.clone(),
            name,
            system: None,
            merged: Vec::new(),
            presence: Presence::Required,
            place: 0,
            source: Source::Derived {
                rows: None,
                row: Row::Whole,
                columns,
                hidden: Vec::new(),
            },
        }
    }

    /// The label of this table if its rows are vertices.
    pub(crate) fn vertex_label(&self) -> Option<&String> {
        match &self.source {
            Source::Label { label, .. } => Some(label),
            Source::Edge { .. } | Source::Graph { .. } | Source::Derived { .. } => None,
        }
    }

    /// The label that it is of, if it is of one.
    pub(crate) fn any_label(&self) -> Option<&String> {
        match &self.source {
            Source::Label { label, .. } | Source::Edge { label, .. } => Some(label),
            Source::Graph { .. } | Source::Derived { .. } => None,
        }
    }

    /// The variable that each row is bound to.
    pub(crate) fn variable(&self) -> &str {
        &self.variable
    }

    /// The `INSERT … ON CONFLICT` of one vertex with `properties` per row, bound to the variable
    /// of this table as one that is there and has `set` set is.
    #[cfg(feature = "cypher")]
    pub(crate) fn into_upsert(
        self,
        properties: Vec<PropertySetting>,
        conflict: InsertConflict,
        set: Vec<SetItem>,
    ) -> Result<SimpleQueryStatement, SqlError> {
        let Source::Label { label, graph, .. } = self.source else {
            return Err(SqlError::NotLabel(self.name));
        };
        let node = InsertElement::Node(InsertNodePattern {
            span: Span::DUMMY,
            variable: Some(self.variable),
            is_or_colon: Some(IsOrColon::Colon),
            labels: vec![label],
            properties,
        });
        let merge = MergeStatement {
            span: Span::DUMMY,
            by: MergeBy::Conflict(conflict),
            pattern: InsertPathPattern {
                span: Span::DUMMY,
                elements: vec![node],
            },
            on_match: set,
            on_create: Vec::new(),
        };
        Ok(in_graph(graph, SimpleQueryStatement::Merge(merge)))
    }

    /// The same table with its rows bound to `variable`.
    #[cfg(feature = "cypher")]
    pub(crate) fn bound_to(&self, variable: String) -> Self {
        Self {
            variable,
            ..self.clone()
        }
    }

    /// The table that `relation` names.
    ///
    /// A graph table binds the variables its pattern names, so a subquery cannot read one yet.
    pub(crate) fn from_sql(
        relation: &sql::TableRef,
        schema: &dyn PropertySchema,
        naming: Naming,
    ) -> Result<Self, SqlError> {
        match &relation.source {
            sql::TableSource::Graph(table) => {
                if let Naming::Fresh(_) = naming {
                    return Err(SqlError::unsupported(Construct::Subquery, relation.at));
                }
                let name = relation
                    .alias
                    .clone()
                    .unwrap_or_else(|| String::from("graph_table"));
                Ok(Self {
                    variable: name.clone(),
                    name,
                    system: None,
                    merged: Vec::new(),
                    presence: Presence::Required,
                    place: 0,
                    source: graph_source(table)?,
                })
            }
            sql::TableSource::Derived { .. } | sql::TableSource::Joined(_) => {
                Err(SqlError::unsupported(Construct::TableFactor, relation.at))
            }
            sql::TableSource::Named {
                graph,
                label,
                known,
            } => {
                let alias = relation.alias.clone();
                if let Some(table) = system::named(graph.as_deref(), label, schema)? {
                    return Ok(Self::of_system(table, alias, naming));
                }
                let graph = graph.clone().filter(|graph| graph != OWN_SCHEMA);
                let table = Self::label(graph, label, alias, schema, naming)?;
                Ok(match known {
                    Some(known) => table.knowing(known),
                    None => table,
                })
            }
        }
    }

    /// The same, of whose columns only those that are called as in `known` are known.
    fn knowing(mut self, known: &[String]) -> Self {
        if let Source::Label { columns, .. } | Source::Edge { columns, .. } = &mut self.source
            && let Columns::Declared(columns) = columns
        {
            columns.retain(|column| known.contains(&column.name));
        }
        self
    }

    /// The `table` of the system, read by `alias` or else by its name.
    fn of_system(table: &'static SystemTable, alias: Option<String>, naming: Naming) -> Self {
        let name = alias.unwrap_or_else(|| table.name().to_owned());
        let columns = table.columns().iter().map(|(name, column_type)| Property {
            name: (*name).to_owned(),
            value_type: column_type.value_type(),
        });
        Self {
            variable: naming.variable(&name),
            name,
            source: Source::Label {
                label: table.label(),
                graph: None,
                columns: Columns::Declared(columns.collect()),
                key: None,
            },
            system: Some(table),
            merged: Vec::new(),
            presence: Presence::Required,
            place: 0,
        }
    }

    /// The table that a change is aimed at by `relation`: none of the system's.
    pub(crate) fn changed(
        relation: &sql::TableRef,
        schema: &dyn PropertySchema,
    ) -> Result<Self, SqlError> {
        let table = Self::from_sql(relation, schema, Naming::AsWritten)?;
        match table.system {
            Some(system) => Err(SqlError::SystemTable(system.name().to_owned())),
            None => Ok(table),
        }
    }

    /// The table of the system that it is, if it is one.
    pub(crate) const fn system(&self) -> Option<&'static SystemTable> {
        self.system
    }

    /// The same, whose rows are those that the parameter of `system` gives; `n` is the number of
    /// the subquery that it is.
    pub(crate) fn given(self, system: &'static SystemTable, n: usize) -> Self {
        let row = format!("__d{n}");
        let columns = system.columns().iter().map(|(name, column_type)| Column {
            name: (*name).to_owned(),
            read: Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(super::variable(row.clone())),
                property: (*name).to_owned(),
            }),
            look: Look {
                shown: Shown::column(*column_type),
                value_type: Some(column_type.value_type()),
            },
        });
        let columns = columns.collect();
        let given = Expr::new(ExprKind::Parameter(system.parameter()));
        let bound = (returning::each_of(row, given), columns);
        Self {
            system: self.system,
            ..Self::derived(self.name, bound, Row::Whole, n)
        }
    }

    /// Whether `qualifier` names this table.
    pub(crate) fn is_named(&self, qualifier: &sql::Qualifier) -> bool {
        let is_there = qualifier.schema.as_ref().is_none_or(|schema| {
            let own = self
                .system
                .map_or_else(|| self.schema(), |table| table.namespace().name());
            schema == own
                || self
                    .graph()
                    .is_some_and(|graph| graph.parts == [schema.as_str()])
        });
        self.name == qualifier.table && is_there
    }

    /// How SQL shows the column `column`.
    pub(crate) fn shown(&self, column: &sql::Name) -> Shown {
        if let Some(columns) = self.computed() {
            let found = self.known(columns, column).ok().flatten();
            return found.map_or(Shown::Plain, |found| found.look.shown);
        }
        let known = self
            .system
            .and_then(|table| table.column_type(&column.folded));
        known.map_or(Shown::Plain, Shown::column)
    }

    /// The vertex label `label`, in `graph` when the query names one, read by `alias` or else
    /// by the label.
    ///
    /// The label is the one the schema knows by that name in any case, or else the name as
    /// written.
    fn label(
        graph: Option<String>,
        label: &sql::Name,
        alias: Option<String>,
        schema: &dyn PropertySchema,
        naming: Naming,
    ) -> Result<Self, SqlError> {
        let name = alias.unwrap_or_else(|| label.folded.clone());
        let variable = naming.variable(&name);
        let graph = graph.map(|graph| ObjectName { parts: vec![graph] });
        let vertex = one_of(
            schema
                .node_labels()
                .into_iter()
                .filter(|known| label.names(known)),
            label,
        )?;
        let edge = one_of(
            schema
                .edge_labels()
                .into_iter()
                .filter(|known| label.names(known)),
            label,
        )?;
        let source = match (vertex, edge) {
            (Some(_), Some(_)) => return Err(SqlError::AmbiguousName(label.written.clone())),
            (None, Some(edge)) => {
                if schema.edge_is_undirected(&edge) == Some(true) {
                    return Err(SqlError::UndirectedEdgeTable(edge));
                }
                let declared = properties(schema.edge_property_types(&edge));
                // A declared edge type says which way it points, also when it has no
                // properties.
                let columns = if declared.is_empty() && schema.edge_is_undirected(&edge).is_none() {
                    Columns::Open
                } else {
                    Columns::Declared(declared)
                };
                let (from, to) = endpoint_labels(schema, &edge);
                Source::Edge {
                    keys: [from, to].map(|labels| Key::of_end(schema, &labels)),
                    label: edge,
                    graph,
                    columns,
                    src: End::Own,
                    dst: End::Own,
                }
            }
            (vertex, None) => {
                let label = vertex.unwrap_or_else(|| label.written.clone());
                let declared = properties(schema.node_property_types(std::slice::from_ref(&label)));
                let columns = if declared.is_empty() {
                    Columns::Open
                } else {
                    Columns::Declared(declared)
                };
                Source::Label {
                    key: Key::of(schema, &label),
                    label,
                    graph,
                    columns,
                }
            }
        };
        Ok(Self {
            name,
            variable,
            source,
            system: None,
            merged: Vec::new(),
            presence: Presence::Required,
            place: 0,
        })
    }

    /// The `INSERT` that adds one vertex per row, each row the properties to give it, inside
    /// `USE graph` when the statement names the graph.
    pub(crate) fn into_insert(
        self,
        rows: Vec<Vec<PropertySetting>>,
        overriding: Overriding,
        each: Rows,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let Source::Label { label, graph, .. } = self.source else {
            return Err(SqlError::NotLabel(self.name));
        };
        let count = rows.len();
        let added = Added::of(count, each);
        let named = |n| added.variable(n, &self.variable, "__row");
        let insert = SimpleQueryStatement::Insert(InsertStatement {
            span: Span::DUMMY,
            graph_name: None,
            patterns: rows
                .into_iter()
                .enumerate()
                .map(|(n, properties)| InsertPathPattern {
                    span: Span::DUMMY,
                    elements: vec![InsertElement::Node(InsertNodePattern {
                        span: Span::DUMMY,
                        variable: match each {
                            Rows::Any => None,
                            Rows::Each => Some(named(n)),
                        },
                        is_or_colon: Some(IsOrColon::Colon),
                        labels: vec![label.clone()],
                        properties,
                    })],
                })
                .collect(),
            overriding,
        });
        let mut parts = vec![in_graph(graph, insert)];
        if let (Rows::Each, Added::Apart) = (each, &added) {
            let rows = (0..count).map(|n| Expr::new(ExprKind::Variable(named(n))));
            parts.push(returning::each(self.variable.clone(), rows.collect()));
        }
        Ok(parts)
    }

    /// Whether this table's rows are edges.
    pub(crate) fn is_edge(&self) -> bool {
        matches!(self.source, Source::Edge { .. })
    }

    /// What column `column` of an edge table writes: an endpoint or a property.
    pub(crate) fn written(&self, column: &sql::Name) -> Result<Written, SqlError> {
        match self.implicit_named(column) {
            Some(Named {
                column: Implicit::Src,
                by: By::Key,
                ..
            }) => Ok(Written::Src),
            Some(Named {
                column: Implicit::Dst,
                by: By::Key,
                ..
            }) => Ok(Written::Dst),
            Some(Named {
                column: Implicit::Id,
                ..
            }) if !self.is_edge() => Ok(Written::Id),
            Some(_) | None => self.property(column).map(Written::Property),
        }
    }

    /// `columns`, each with the type of what it is given, where one is known.
    pub(crate) fn with_types<'w>(
        &self,
        columns: &'w [Written],
        schema: &dyn PropertySchema,
    ) -> Vec<(&'w Written, Option<ValueType>)> {
        let ends = match &self.source {
            Source::Edge { label, .. } => endpoint_labels(schema, label),
            Source::Label { .. } | Source::Graph { .. } | Source::Derived { .. } => {
                (Vec::new(), Vec::new())
            }
        };
        let type_of = |column: &Written| match column {
            Written::Property(property) => self.type_of_property(property).cloned(),
            Written::Id => Some(schema.element_id_type()),
            Written::Src => type_of_name(schema, &ends.0),
            Written::Dst => type_of_name(schema, &ends.1),
        };
        let typed = columns.iter().map(|column| (column, type_of(column)));
        typed.collect()
    }

    /// The statements that insert one edge per row: one `OPTIONAL MATCH` binds every row's
    /// endpoints, each by its key or its `id`, and one `INSERT` adds the edges between them.
    ///
    /// A value that names no vertex leaves its endpoint null, and the `INSERT` then fails, so
    /// no row is inserted without its endpoints and none of the rows is inserted unless all
    /// are.
    pub(crate) fn into_edge_insert(
        self,
        rows: Vec<EdgeRow>,
        overriding: Overriding,
        schema: &dyn PropertySchema,
        each: Rows,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let Source::Edge { label, graph, .. } = self.source else {
            return Err(SqlError::NotLabel(self.name));
        };
        let (from, to) = endpoint_labels(schema, &label);
        let mut paths = Vec::with_capacity(rows.len().saturating_mul(2));
        let mut conditions = Vec::with_capacity(paths.capacity());
        let mut inserts = Vec::with_capacity(rows.len());
        let added = Added::of(rows.len(), each);
        let ends = [Implicit::Src, Implicit::Dst].map(|end| endpoint(&self.variable, end));
        let mut entries = Vec::with_capacity(rows.len());
        for (n, row) in rows.into_iter().enumerate() {
            let [src, dst] = &ends;
            let src = added.variable(n, src, "__src");
            let dst = added.variable(n, dst, "__dst");
            let edge = added.variable(n, &self.variable, "__row");
            entries.push([&edge, &src, &dst].map(Clone::clone));
            paths.push(node_path(&src, &from));
            paths.push(node_path(&dst, &to));
            conditions.push(names_vertex(schema, &src, &from, &row.src));
            conditions.push(names_vertex(schema, &dst, &to, &row.dst));
            let end = |variable: String| {
                InsertElement::Node(InsertNodePattern {
                    span: Span::DUMMY,
                    variable: Some(variable),
                    is_or_colon: None,
                    labels: Vec::new(),
                    properties: Vec::new(),
                })
            };
            inserts.push(InsertPathPattern {
                span: Span::DUMMY,
                elements: vec![
                    end(src),
                    InsertElement::Edge(InsertEdgePattern {
                        span: Span::DUMMY,
                        direction: EdgeDirection::PointingRight,
                        variable: match each {
                            Rows::Any => None,
                            Rows::Each => Some(edge),
                        },
                        is_or_colon: Some(IsOrColon::Colon),
                        labels: vec![label.clone()],
                        properties: row.properties,
                    }),
                    end(dst),
                ],
            });
        }
        let filter = super::all(conditions);
        let matched = SimpleQueryStatement::Match(MatchStatement {
            span: Span::DUMMY,
            optional: true,
            graph_name: None,
            pattern: GraphPattern {
                span: Span::DUMMY,
                match_mode: None,
                paths,
                keep: None,
                where_clause: filter,
            },
            yield_items: None,
        });
        let insert = SimpleQueryStatement::Insert(InsertStatement {
            span: Span::DUMMY,
            graph_name: None,
            patterns: inserts,
            overriding,
        });
        let mut parts = vec![in_graph(graph, matched), insert];
        if let (Rows::Each, Added::Apart) = (each, &added) {
            let [src, dst] = ends;
            parts.extend(told_apart([self.variable.clone(), src, dst], entries));
        }
        Ok(parts)
    }

    /// The statements that add this vertex table's label to the existing vertices `rows` name
    /// by their `id`, and give them the rows' properties: one `OPTIONAL MATCH` binds every
    /// row's vertex, which must not have the label yet, and one `SET` labels them all.
    ///
    /// A row whose vertex is missing, or already has the label, leaves its variable null, and
    /// the `SET` then fails, so the statement adds the label to every vertex or to none, and
    /// never creates a vertex or overwrites a row the table already has.
    pub(crate) fn into_label_insert(
        self,
        rows: Vec<LabelRow>,
        each: Rows,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let Source::Label { label, graph, .. } = self.source else {
            return Err(SqlError::NotLabel(self.name));
        };
        let mut paths = Vec::with_capacity(rows.len());
        let mut conditions = Vec::with_capacity(rows.len());
        let mut items = Vec::new();
        let count = rows.len();
        let added = Added::of(count, each);
        let named = |n| added.variable(n, &self.variable, "__v");
        for (n, row) in rows.into_iter().enumerate() {
            let variable = named(n);
            let vertex = || Box::new(Expr::new(ExprKind::Variable(variable.clone())));
            paths.push(node_path(&variable, &[]));
            conditions.push(Expr::new(ExprKind::Compare {
                left: Box::new(Expr::new(ExprKind::ElementId(vertex()))),
                op: CmpOp::Eq,
                right: Box::new(row.id),
            }));
            conditions.push(Expr::new(ExprKind::IsLabeled {
                expr: vertex(),
                label: LabelExpr::Name(label.clone()),
                negated: true,
            }));
            items.push(SetItem::Label {
                span: Span::DUMMY,
                variable: variable.clone(),
                label: label.clone(),
                is_or_colon: IsOrColon::Colon,
            });
            items.extend(row.properties.into_iter().map(|setting| SetItem::Property {
                span: Span::DUMMY,
                variable: variable.clone(),
                property: setting.name,
                value: setting.value,
            }));
        }
        let filter = super::all(conditions);
        let matched = SimpleQueryStatement::Match(MatchStatement {
            span: Span::DUMMY,
            optional: true,
            graph_name: None,
            pattern: GraphPattern {
                span: Span::DUMMY,
                match_mode: None,
                paths,
                keep: None,
                where_clause: filter,
            },
            yield_items: None,
        });
        let set = SimpleQueryStatement::Set(SetStatement {
            span: Span::DUMMY,
            items,
        });
        let mut parts = vec![in_graph(graph, matched), set];
        if let (Rows::Each, Added::Apart) = (each, &added) {
            let rows = (0..count).map(|n| Expr::new(ExprKind::Variable(named(n))));
            parts.push(returning::each(self.variable.clone(), rows.collect()));
        }
        Ok(parts)
    }

    /// The label whose rows an `UPDATE` or `DELETE` of this table changes.
    pub(crate) fn changed_label(&self) -> Result<&str, SqlError> {
        match &self.source {
            Source::Label { label, .. } | Source::Edge { label, .. } => Ok(label),
            Source::Graph { .. } | Source::Derived { .. } => {
                Err(SqlError::NotLabel(self.name.clone()))
            }
        }
    }

    /// The name the query reads this table by.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The columns this table has without declaring them: none for a graph table, or for a
    /// label whose schema declares nothing, where every name reads a property.
    fn implicit(&self) -> &'static [Implicit] {
        match &self.source {
            _ if self.system.is_some() => &[],
            Source::Label {
                columns: Columns::Declared(_),
                ..
            } => Implicit::VERTEX,
            Source::Edge { .. } => Implicit::EDGE,
            Source::Label {
                columns: Columns::Open,
                ..
            }
            | Source::Graph { .. }
            | Source::Derived { .. } => &[],
        }
    }

    /// Whether this table declares a column whose name `is_named`.
    fn has(&self, is_named: impl Fn(&String) -> bool) -> bool {
        self.declared()
            .is_some_and(|declared| declared.iter().any(|property| is_named(&property.name)))
    }

    /// The implicit columns this table has by their own names: all but an `id` that it declares
    /// itself.
    fn plain(&self) -> impl Iterator<Item = Implicit> {
        let implicit = self.implicit().iter().copied();
        implicit.filter(|column| !self.has(|declared| declared.eq_ignore_ascii_case(column.name())))
    }

    /// Whether `column` is one of this table that it does not declare: the `id` of its element, by
    /// another name than the system's own.
    pub(super) fn lends(&self, column: &sql::Name) -> bool {
        let is_kept = |id: &str| self.hidden().iter().any(|kept| kept.name == id);
        let mut plain = self.plain();
        let id = Implicit::Id.name();
        column.names(id) && (plain.any(|implicit| implicit == Implicit::Id) || is_kept(id))
    }

    /// The implicit column `column` names, if any.
    fn implicit_named(&self, column: &sql::Name) -> Option<Named> {
        let mut names = self.implicit_names();
        names.find(|named| column.names(named.name))
    }

    /// The names of the columns that every table of this kind has, those of the system first.
    fn implicit_names(&self) -> impl Iterator<Item = Named> {
        let all = match &self.source {
            _ if self.system.is_some() => &[],
            Source::Label { .. } => Implicit::VERTEX,
            Source::Edge { .. } => Implicit::EDGE,
            Source::Graph { .. } | Source::Derived { .. } => &[],
        };
        let systems = all.iter().map(|implicit| Named {
            column: *implicit,
            name: implicit.system_name(),
            by: By::Element,
        });
        let is_known = !all.is_empty() && self.declared().is_some();
        let place = Named {
            column: Implicit::Id,
            name: PLACE,
            by: By::Element,
        };
        let place = (is_known && !self.has(|name| name == PLACE)).then_some(place);
        let plain = self.plain().map(Named::plain);
        systems.chain(place).chain(plain)
    }

    /// The value of an implicit column: the `ELEMENT_ID` of the element it reads, or its key.
    fn implicit_value(&self, named: Named, sight: Sight) -> Expr {
        let (element, key) = match (named.column, &self.source) {
            (
                Implicit::Src,
                Source::Edge {
                    src: end,
                    keys: [key, _],
                    ..
                },
            )
            | (
                Implicit::Dst,
                Source::Edge {
                    dst: end,
                    keys: [_, key],
                    ..
                },
            ) => (
                end_variable(&self.variable, named.column, end),
                key.as_ref(),
            ),
            _ => (self.variable.clone(), None),
        };
        let is_own = element == self.variable || element == endpoint(&self.variable, named.column);
        let vertex = Box::new(Expr::new(ExprKind::Variable(element)));
        let value = Expr::new(match key.filter(|_| named.by == By::Key) {
            Some(key) => ExprKind::PropertyAccess {
                expr: vertex,
                property: key.column.clone(),
            },
            None => ExprKind::ElementId(vertex),
        });
        match sight {
            // The vertex of another table is there also where the edge is not.
            Sight::Joined if !is_own => self.where_found(value),
            Sight::Joined | Sight::Joining => value,
        }
    }

    /// The vertex this table's row binds to `variable`, if any: a declared vertex table's own
    /// row, or an edge table's endpoint that binds a variable of its own.
    pub(crate) fn vertex_named(&self, variable: &str) -> Option<Vertex> {
        match &self.source {
            Source::Label {
                columns: Columns::Declared(_),
                label,
                key,
                ..
            } => (self.variable == variable).then(|| Vertex::Row(label.clone(), key.clone())),
            Source::Edge {
                src,
                dst,
                keys: [from, to],
                ..
            } => [(Implicit::Src, src, from), (Implicit::Dst, dst, to)]
                .into_iter()
                .find(|(end, bound, _)| {
                    matches!(bound, End::Own) && endpoint(&self.variable, *end) == variable
                })
                .map(|(_, _, key)| Vertex::End(key.clone())),
            Source::Label { .. } | Source::Graph { .. } | Source::Derived { .. } => None,
        }
    }

    /// Binds every endpoint of this edge table that binds `variable` to the vertex `onto`
    /// instead, which has `label` when it is a vertex table's row.
    pub(crate) fn join_ends(&mut self, variable: &str, onto: &str, label: Option<&String>) {
        let edge = self.variable.as_str();
        if let Source::Edge { src, dst, .. } = &mut self.source {
            for (end, bound) in [(Implicit::Src, src), (Implicit::Dst, dst)] {
                if end_variable(edge, end, bound) != variable {
                    continue;
                }
                let kept = match bound {
                    End::Joined { label, .. } => label.take(),
                    End::Own => None,
                };
                *bound = End::Joined {
                    variable: onto.to_owned(),
                    label: label.cloned().or(kept),
                };
            }
        }
    }

    /// Whether one of `earlier`, an edge table, already binds this vertex table's rows: its
    /// endpoint joins this table's vertex and requires its label. This table's own `MATCH`
    /// would then only check the label again.
    pub(crate) fn is_bound_by(&self, earlier: &[Self]) -> bool {
        let Source::Label {
            columns: Columns::Declared(_),
            ..
        } = &self.source
        else {
            return false;
        };
        earlier.iter().any(|table| match &table.source {
            Source::Edge { src, dst, .. } => [src, dst].into_iter().any(|end| {
                matches!(end, End::Joined { variable, label: Some(_) } if *variable == self.variable)
            }),
            Source::Label { .. } | Source::Graph { .. } | Source::Derived { .. } => false,
        })
    }

    /// The schema that the host has it in under the name that the statement has for it.
    fn schema(&self) -> &str {
        let label = match &self.source {
            Source::Label { label, .. } | Source::Edge { label, .. } => label,
            Source::Graph { .. } | Source::Derived { .. } => return OWN_SCHEMA,
        };
        let schema = label
            .strip_suffix(&self.name)
            .and_then(|schema| schema.strip_suffix('.'));
        schema.unwrap_or(OWN_SCHEMA)
    }

    /// The graph the query names for this table, if any.
    pub(crate) fn graph(&self) -> Option<&ObjectName> {
        match &self.source {
            Source::Label { graph, .. }
            | Source::Edge { graph, .. }
            | Source::Graph { graph, .. } => graph.as_ref(),
            Source::Derived { .. } => None,
        }
    }

    /// The properties a label declares, in the schema's order; none for an open label.
    fn declared(&self) -> Option<&[Property]> {
        match &self.source {
            Source::Label {
                columns: Columns::Declared(declared),
                ..
            }
            | Source::Edge {
                columns: Columns::Declared(declared),
                ..
            } => Some(declared),
            Source::Label {
                columns: Columns::Open,
                ..
            }
            | Source::Edge {
                columns: Columns::Open,
                ..
            }
            | Source::Graph { .. }
            | Source::Derived { .. } => None,
        }
    }

    /// Whether this table's rows bind the GQL variable `name`.
    pub(crate) fn binds(&self, name: &str) -> bool {
        match &self.source {
            Source::Label { .. } => self.variable == name,
            Source::Edge { src, dst, .. } => {
                let ends = [(Implicit::Src, src), (Implicit::Dst, dst)];
                self.variable == name
                    || ends.into_iter().any(|(end, bound)| match bound {
                        End::Own => endpoint(&self.variable, end) == name,
                        End::Joined { variable, .. } => variable == name,
                    })
            }
            Source::Graph { columns, .. } | Source::Derived { columns, .. } => {
                let mut columns = columns.iter();
                self.variable == name
                    || columns.any(|column| {
                        let read = collect_expr_variables(&column.read);
                        read.iter().any(|read| read == name)
                    })
            }
        }
    }

    /// Whether nothing declares this table's columns, so that it can have any.
    fn is_open(&self) -> bool {
        match &self.source {
            Source::Label { columns, .. } | Source::Edge { columns, .. } => {
                matches!(columns, Columns::Open)
            }
            Source::Graph { .. } | Source::Derived { .. } => false,
        }
    }

    /// Whether this table is known to have a column named `column`.
    pub(crate) fn declares(&self, column: &sql::Name) -> bool {
        self.implicit_named(column).is_some()
            || self.own_object(column).is_some()
            || match &self.source {
                Source::Graph { columns, .. } | Source::Derived { columns, .. } => {
                    let is_itself = self.itself().is_some() && column.names(&self.name);
                    let mut known = columns.iter().chain(self.hidden());
                    is_itself || known.any(|known| column.names(&known.name))
                }
                Source::Label { .. } | Source::Edge { .. } => {
                    self.has(|declared| column.names(declared))
                }
            }
    }

    /// Notices that a column is the `same` as that of another table.
    pub(crate) fn merge(&mut self, same: Same) {
        self.merged.push(same);
    }

    /// The columns that are one with those of another of `tables`.
    pub(crate) fn merged(&self, tables: &[Self]) -> impl Iterator<Item = &Same> {
        self.merged.iter().filter(|same| same.is_among(tables))
    }

    /// Whether another of `tables` reads `column` where no table is named.
    pub(crate) fn hides(&self, column: &sql::Name, tables: &[Self]) -> bool {
        let mut merged = self.merged(tables);
        merged.any(|same| same.read.is_none() && column.names(&same.name))
    }

    /// What reads `column` where no table is named, if this table does not alone.
    pub(crate) fn either(&self, column: &sql::Name, tables: &[Self]) -> Option<&Unnamed> {
        let merged = self.merged(tables);
        let read = merged.filter(|same| column.names(&same.name));
        read.filter_map(|same| same.read.as_ref()).last()
    }

    /// The variables that its rows are bound to, each with what reads it where they are bound.
    pub(crate) fn binding(&self) -> Vec<(Expr, String)> {
        let of = |name: String| (super::variable(name.clone()), name);
        match &self.source {
            Source::Label { .. } => vec![of(self.variable.clone())],
            Source::Edge { src, dst, .. } => {
                let ends = [(Implicit::Src, src), (Implicit::Dst, dst)];
                let ends = ends.map(|(end, bound)| {
                    let read = end_variable(&self.variable, end, bound);
                    (super::variable(read), endpoint(&self.variable, end))
                });
                [of(self.variable.clone())]
                    .into_iter()
                    .chain(ends)
                    .collect()
            }
            Source::Graph { columns, .. } | Source::Derived { columns, .. } => {
                let found = self
                    .found()
                    .unwrap_or_else(|| Expr::new(ExprKind::Literal(Value::Bool(true))));
                let read = read_by(columns.iter().chain(self.hidden()));
                let read = read.into_iter().map(of);
                read.chain([(found, self.variable.clone())]).collect()
            }
        }
    }

    /// The variables that its rows are bound to.
    pub(crate) fn bound_as(&self) -> Binds {
        match &self.source {
            Source::Label { .. } => Binds::Vertex(self.variable.clone()),
            Source::Edge { src, dst, .. } => {
                let ends = [(Implicit::Src, src), (Implicit::Dst, dst)];
                let ends = ends.map(|(end, bound)| end_variable(&self.variable, end, bound));
                Binds::Edge(self.variable.clone(), ends)
            }
            Source::Graph { columns, .. } | Source::Derived { columns, .. } => {
                Binds::Made(read_by(columns.iter().chain(self.hidden())))
            }
        }
    }

    /// Whether `column`, or its element id when that is none, is of one vertex alone that this
    /// table binds to `variable`.
    pub(crate) fn is_named_by(
        &self,
        variable: &str,
        column: Option<&str>,
        schema: &dyn PropertySchema,
    ) -> bool {
        let vertex = self.vertex_named(variable);
        let is_key = vertex.is_some_and(|vertex| vertex.is_named_by(column));
        let is_unique = |label: &String| {
            let mut keys = schema.node_unique_keys(label).into_iter();
            self.variable == variable && keys.any(|key| key.iter().map(String::as_str).eq(column))
        };
        is_key || self.vertex_label().is_some_and(is_unique)
    }

    /// Whether what `is_fixed` holds for says which one of its rows is meant: it does for the id of
    /// that, or for each column of a key of which none may be null.
    pub(crate) fn is_settled_by(
        &self,
        is_fixed: impl Fn(&Expr) -> bool,
        schema: &dyn PropertySchema,
    ) -> bool {
        let row = || Box::new(Expr::new(ExprKind::Variable(self.variable.clone())));
        if matches!(self.source, Source::Graph { .. } | Source::Derived { .. }) {
            return false;
        }
        if is_fixed(&Expr::new(ExprKind::ElementId(row()))) {
            return true;
        }
        let Some(label) = self.vertex_label() else {
            return false;
        };
        let is_so = |name: &String| {
            let (expr, property) = (row(), name.clone());
            is_fixed(&Expr::new(ExprKind::PropertyAccess { expr, property }))
        };
        let mut keys = schema.node_whole_keys(label).into_iter();
        keys.any(|key| key.iter().all(is_so))
    }

    /// The statement that makes its rows, if one does.
    pub(crate) fn statement(&self) -> Option<&SimpleQueryStatement> {
        match &self.source {
            Source::Derived { rows, .. } => rows.as_deref(),
            Source::Label { .. } | Source::Edge { .. } | Source::Graph { .. } => None,
        }
    }

    /// The endpoints that are bound to the vertices of other tables, each with the variable that
    /// was its own.
    pub(crate) fn joined_ends(&self) -> Vec<(Expr, String)> {
        let Source::Edge { src, dst, .. } = &self.source else {
            return Vec::new();
        };
        let ends = [(Implicit::Src, src), (Implicit::Dst, dst)].into_iter();
        let ends = ends.filter_map(|(end, bound)| match bound {
            End::Own => None,
            End::Joined { variable, .. } => Some((
                self.where_found(super::variable(variable.clone())),
                endpoint(&self.variable, end),
            )),
        });
        ends.collect()
    }

    /// The table as it is read once its rows are gone, of what is `kept` of them.
    pub(crate) fn kept(&self, kept: &mut Kept) -> Result<Self, SqlError> {
        let row = match &self.source {
            Source::Derived {
                row: Row::None | Row::Missing,
                ..
            } => return Ok(self.clone()),
            Source::Derived { row, .. } => *row,
            Source::Label { .. } | Source::Edge { .. } | Source::Graph { .. } => Row::Whole,
        };
        let columns = self.read_by(|read| super::variable(kept.keep(read.clone())))?;
        let found = self.where_found(Expr::new(ExprKind::Literal(Value::Bool(true))));
        Ok(self.made(kept.keep(found), columns, row))
    }

    /// The table where there is no row of it.
    pub(crate) fn without_row(&self) -> Result<Self, SqlError> {
        let columns = self.read_by(|_| Expr::new(ExprKind::Literal(Value::Null)))?;
        Ok(self.made(self.variable.clone(), columns, Row::None))
    }

    /// This table, whose rows are `row`, bound to `variable`, and have these columns.
    fn made(&self, variable: String, (columns, hidden): Both, row: Row) -> Self {
        Self {
            variable,
            source: Source::Derived {
                rows: None,
                columns,
                hidden,
                row,
            },
            system: None,
            ..self.clone()
        }
    }

    /// The columns, each read as `read` makes it of what reads it here.
    fn read_by(&self, mut read: impl FnMut(&Expr) -> Expr) -> Result<Both, SqlError> {
        let mut columns = self.all_columns()?;
        let mut hidden = self.hidden().to_vec();
        for named in self.implicit_names() {
            if columns.iter().all(|column| column.name != named.name) {
                hidden.push(Column {
                    name: named.name.to_owned(),
                    read: self.implicit_value(named, Sight::Joined),
                    look: Look::PLAIN,
                });
            }
        }
        for column in columns.iter_mut().chain(&mut hidden) {
            column.read = read(&column.read);
        }
        Ok((columns, hidden))
    }

    /// `value`, or null where a join has found no row of it.
    fn where_found(&self, value: Expr) -> Expr {
        let Some(found) = self.found() else {
            return value;
        };
        let whens = vec![WhenClause {
            span: Span::DUMMY,
            condition: Expr::new(ExprKind::IsNotNull(Box::new(found))),
            result: value,
        }];
        Expr::new(ExprKind::CaseSearched {
            when_clauses: whens,
            else_clause: None,
        })
    }

    /// Whether this table can have a column named `column`: a label whose schema declares
    /// nothing can have any.
    pub(crate) fn may_have(&self, column: &sql::Name) -> bool {
        self.declares(column) || self.is_open()
    }

    /// The same, where a column that nobody declares counts too.
    pub(super) fn may_give(&self, column: &sql::Name) -> bool {
        self.may_have(column) || self.implicit_named(column).is_some()
    }

    /// The column `column` of this table and its name as the table spells it.
    ///
    /// A graph table's column is its `COLUMNS` expression itself, so the pattern's variables
    /// stay hidden from the query and the planner sees the properties the column reads. A
    /// label's `id` that it does not declare, and an edge's `src` and `dst`, read element ids or
    /// the key of an endpoint. Its other columns are
    /// properties: one the schema declares by that name in any case, or, when the schema
    /// declares none, the property named as written.
    pub(crate) fn column(
        &self,
        column: &sql::Name,
        sight: Sight,
    ) -> Result<(Expr, String), SqlError> {
        if let Some(implicit) = self.implicit_named(column) {
            return Ok((
                self.implicit_value(implicit, sight),
                implicit.name.to_owned(),
            ));
        }
        if let Some(object) = self.own_object(column) {
            return Ok((object, TABLE_OBJECT.to_owned()));
        }
        let property = self.property(column)?;
        if let Source::Graph { columns, .. } | Source::Derived { columns, .. } = &self.source {
            let known = self.known(columns, column)?;
            let known = known.ok_or_else(|| self.unknown(column))?;
            return Ok((known.read.clone(), property));
        }
        let read = Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(Expr::new(ExprKind::Variable(self.variable.clone()))),
            property: property.clone(),
        });
        Ok((read, property))
    }

    /// What a row of a table of the system is a row of, if that is what `column` asks for.
    fn own_object(&self, column: &sql::Name) -> Option<Expr> {
        let table = self.system.filter(|_| column.names(TABLE_OBJECT))?;
        let name = Expr::new(ExprKind::Literal(Value::Text(table.label())));
        Some(self.where_found(object(name, sql::Registry::Class)))
    }

    /// Which column that every table of this kind has `column` is, if it is one.
    pub(crate) fn implied(&self, column: &sql::Name) -> Option<Implied> {
        self.implicit_named(column)
            .map(|named| match (named.column, named.by) {
                (Implicit::Src | Implicit::Dst, By::Key) => Implied::End,
                (Implicit::Id | Implicit::Src | Implicit::Dst, By::Element | By::Key) => {
                    Implied::Kept
                }
            })
    }

    /// This table, whose rows an expression reads by `variable`.
    pub(crate) fn bound_by(self, variable: &str) -> Self {
        Self {
            variable: variable.to_owned(),
            ..self
        }
    }

    /// The property that column `column` of a label reads and writes; the implicit columns
    /// are kept by the database and are no property.
    pub(crate) fn property(&self, column: &sql::Name) -> Result<String, SqlError> {
        if let Some(implicit) = self.implicit_named(column) {
            return Err(SqlError::ImplicitColumnWrite {
                table: self.name.clone(),
                column: implicit.name.to_owned(),
            });
        }
        match &self.source {
            Source::Label {
                columns: Columns::Open,
                ..
            }
            | Source::Edge {
                columns: Columns::Open,
                ..
            } => Ok(column.written.clone()),
            Source::Graph { columns, .. } | Source::Derived { columns, .. } => {
                let known = self.known(columns, column)?;
                let known = known.ok_or_else(|| self.unknown(column))?;
                Ok(if column.names(&known.name) {
                    known.name.clone()
                } else {
                    self.name.clone()
                })
            }
            Source::Label { .. } | Source::Edge { .. } => one_of(
                self.declared()
                    .unwrap_or_default()
                    .iter()
                    .filter(|declared| column.names(&declared.name))
                    .map(|declared| declared.name.clone()),
                column,
            )?
            .ok_or_else(|| self.unknown(column)),
        }
    }

    fn unknown(&self, column: &sql::Name) -> SqlError {
        SqlError::UnknownColumn {
            table: Some(self.name.clone()),
            column: column.written.clone(),
            sought: Sought::Within,
            at: column.at,
        }
    }

    /// The type that is declared for the property `column`.
    pub(crate) fn type_of_property(&self, column: &str) -> Option<&ValueType> {
        let mut declared = self.declared()?.iter();
        let property = declared.find(|property| property.name == column)?;
        Some(&property.value_type)
    }

    /// The columns, where the statement says what computes each.
    pub(super) fn computed(&self) -> Option<&[Column]> {
        match &self.source {
            Source::Graph { columns, .. } | Source::Derived { columns, .. } => Some(columns),
            Source::Label { .. } | Source::Edge { .. } => None,
        }
    }

    /// The type that is declared for the column `column`, if it is a property, or that what
    /// computes it says it is of.
    pub(crate) fn type_of(&self, column: &sql::Name) -> Option<&ValueType> {
        if let Some(columns) = self.computed() {
            let found = self.known(columns, column).ok().flatten();
            return found?.look.value_type.as_ref();
        }
        if self.implicit_named(column).is_some() {
            return None;
        }
        self.type_of_property(&self.property(column).ok()?)
    }

    /// `value` as it is written to the property `column`: a quoted literal is what PostgreSQL
    /// reads in it for a column of that type, a date is a moment by the clocks of the session, and
    /// a moment is the date and the time that they show. A number is the nearest one that the
    /// column has.
    pub(crate) fn stored(&self, column: &str, value: Expr) -> Expr {
        match self.type_of_property(column) {
            Some(declared) => self.stored_as(declared, value),
            None => value,
        }
    }

    /// `value` as it is written where a `declared` is kept, as [`Self::stored`] has it.
    pub(crate) fn stored_as(&self, declared: &ValueType, value: Expr) -> Expr {
        let value = literal::said(value, declared);
        let declared = nullable(declared);
        if is_of_integers(&declared) {
            return if self.may_have_fraction(&value) {
                nearest(value)
            } else {
                value
            };
        }
        let held = entry(&declared).unwrap_or_else(|| declared.clone());
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what is computed is brought to the clocks that the column goes by"
        )]
        let is_kept = match &value.kind {
            ExprKind::Literal(Value::Null) => true,
            ExprKind::Cast { target, .. } => {
                *target == declared || (is_moment(target) && is_moment(&declared))
            }
            // Whoever gives it gives one of the column's type.
            ExprKind::Literal(_) | ExprKind::Parameter(_) => !is_moment(&held),
            _ => !is_temporal_vt(&held),
        };
        if is_kept {
            return value;
        }
        Expr::new(ExprKind::Cast {
            expr: Box::new(value),
            target: declared,
        })
    }

    /// Whether `value`, which is made for a row of this table, may be a number that is not an
    /// integer.
    fn may_have_fraction(&self, value: &Expr) -> bool {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what is made of anything else may be a number of any type"
        )]
        match &value.kind {
            ExprKind::Literal(Value::Decimal(_)) => true,
            ExprKind::Literal(_) | ExprKind::Parameter(_) => false,
            ExprKind::Cast { target, .. } => !is_of_integers(target),
            ExprKind::BinaryOp {
                left,
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                right,
            } => self.may_have_fraction(left) || self.may_have_fraction(right),
            ExprKind::PropertyAccess { expr, property } => {
                let is_own = matches!(&expr.kind, ExprKind::Variable(of) if *of == self.variable);
                let declared = is_own.then(|| self.type_of_property(property)).flatten();
                !declared.is_some_and(is_of_integers)
            }
            _ => true,
        }
    }

    /// What the property `column` is where a row says nothing of it.
    pub(crate) fn default_of(&self, column: &str, schema: &dyn PropertySchema) -> Expr {
        let defaults = match &self.source {
            Source::Label { label, .. } => {
                schema.node_property_defaults(std::slice::from_ref(label))
            }
            Source::Edge { label, .. } => schema.edge_property_defaults(label),
            Source::Graph { .. } | Source::Derived { .. } => Vec::new(),
        };
        let mut own = defaults.into_iter().filter(|(name, _)| name == column);
        own.next().map_or_else(
            || Expr::new(ExprKind::Literal(Value::Null)),
            |(_, value)| value,
        )
    }

    /// Every property a label declares, in the schema's order: what `INSERT` without a column
    /// list writes.
    pub(crate) fn properties(&self, at: Option<Location>) -> Result<Vec<String>, SqlError> {
        match &self.source {
            Source::Graph { .. } | Source::Derived { .. } => {
                Err(SqlError::NotLabel(self.name.clone()))
            }
            Source::Label { .. } | Source::Edge { .. } => self
                .declared()
                .map(property_names)
                .ok_or_else(|| SqlError::NoColumns {
                    table: self.name.clone(),
                    at,
                }),
        }
    }

    /// The properties a label declares, in the schema's order; none for an open label.
    pub(crate) fn declared_properties(&self) -> Vec<String> {
        self.declared().map(property_names).unwrap_or_default()
    }

    /// Every column of this table (`table.*`): the ends of an edge, then the declared ones in the
    /// schema's or the `COLUMNS` order.
    ///
    /// An id that nobody declared is not among them, as `ctid` is not in PostgreSQL: whoever wants
    /// it names it.
    pub(crate) fn all_columns(&self) -> Result<Vec<Column>, SqlError> {
        let ends = self.plain().filter(|column| *column != Implicit::Id);
        let ends = ends.map(Named::plain).map(|named| Column {
            name: named.name.to_owned(),
            read: self.implicit_value(named, Sight::Joined),
            look: Look::PLAIN,
        });
        match &self.source {
            Source::Graph { columns, .. } | Source::Derived { columns, .. } => {
                Ok(columns.iter().map(Column::clone).collect())
            }
            Source::Label { .. } | Source::Edge { .. } => {
                let declared = self.properties(None)?;
                let declared = declared.into_iter().map(|name| Column {
                    read: Expr::new(ExprKind::PropertyAccess {
                        expr: Box::new(Expr::new(ExprKind::Variable(self.variable.clone()))),
                        property: name.clone(),
                    }),
                    look: self.look(&name),
                    name,
                });
                Ok(ends.chain(declared).collect())
            }
        }
    }

    /// What is known of the values of the property `name`.
    fn look(&self, name: &str) -> Look {
        let column = sql::Name {
            folded: name.to_owned(),
            written: name.to_owned(),
            at: None,
        };
        Look {
            shown: self.shown(&column),
            value_type: self.type_of_property(name).map(nullable),
        }
    }

    /// The `MATCH` that binds this table's rows, filtered by `filter`, inside `USE graph` when
    /// the query names the graph; `OPTIONAL MATCH` when the rows are [`Presence::Optional`].
    ///
    /// A graph table with a `SEARCH` is its `MATCH`, then the `SEARCH`, then `filter` as a
    /// `FILTER`: the filter may read the search's score, which only the `SEARCH` binds.
    pub(crate) fn into_match(
        self,
        filter: Option<Expr>,
        presence: Presence,
    ) -> Vec<SimpleQueryStatement> {
        let (graph, pattern, after) = match self.source {
            Source::Derived {
                rows,
                columns,
                hidden,
                ..
            } => {
                let bound = (rows.map(|rows| *rows), columns.iter().chain(&hidden));
                return derived_rows(bound, filter, (presence, self.variable));
            }
            Source::Label { label, graph, .. } => (
                graph,
                label_pattern(self.variable, label, filter),
                Vec::new(),
            ),
            Source::Edge {
                label,
                graph,
                src,
                dst,
                keys,
                ..
            } => (
                graph,
                edge_pattern((&self.variable, label), [src, dst], &keys, filter),
                Vec::new(),
            ),
            Source::Graph {
                graph,
                mut pattern,
                search: None,
                ..
            } => {
                pattern.where_clause = both(pattern.where_clause, filter);
                (graph, pattern, Vec::new())
            }
            Source::Graph {
                graph,
                pattern,
                search: Some(search),
                ..
            } => {
                let mut after = vec![SimpleQueryStatement::Search(*search)];
                after.extend(filter.map(super::filter_statement));
                (graph, pattern, after)
            }
        };
        let matched = SimpleQueryStatement::Match(MatchStatement {
            span: Span::DUMMY,
            optional: matches!(presence, Presence::Optional),
            graph_name: None,
            pattern,
            yield_items: None,
        });
        let mut parts = vec![in_graph(graph, matched)];
        parts.extend(after);
        parts
    }
}

/// The variables that `columns` read, each once.
fn read_by<'a>(columns: impl IntoIterator<Item = &'a Column>) -> Vec<String> {
    let mut bound: Vec<String> = Vec::new();
    for column in columns {
        for name in collect_expr_variables(&column.read) {
            if !bound.contains(&name) {
                bound.push(name);
            }
        }
    }
    bound
}

/// The statements that bind the `rows` of a derived table that `filter` accepts. Where they may be
/// missing, an optional call gives what `columns` read, and as `found` that there is a row.
fn derived_rows<'a>(
    (rows, columns): (
        Option<SimpleQueryStatement>,
        impl IntoIterator<Item = &'a Column>,
    ),
    filter: Option<Expr>,
    (presence, found): (Presence, String),
) -> Vec<SimpleQueryStatement> {
    let mut parts: Vec<_> = rows.into_iter().collect();
    parts.extend(filter.map(super::filter_statement));
    match presence {
        Presence::Required => parts,
        Presence::Optional => {
            let items = read_by(columns).into_iter();
            let items = items.map(|name| super::return_item(super::variable(name.clone()), name));
            let is_there = Expr::new(ExprKind::Literal(Value::Bool(true)));
            let items = items.chain([super::return_item(is_there, found)]);
            let body = super::linear(parts, Some(super::returning_items(items.collect())));
            vec![super::call(body, presence)]
        }
    }
}

/// The one of `found` that `name` names, if any; more than one is ambiguous.
pub(crate) fn one_of<T>(
    mut found: impl Iterator<Item = T>,
    name: &sql::Name,
) -> Result<Option<T>, SqlError> {
    match (found.next(), found.next()) {
        (first, None) => Ok(first),
        (_, Some(_)) => Err(SqlError::AmbiguousName(name.written.clone())),
    }
}

/// `statement`, inside `USE graph` when there is a graph.
fn in_graph(graph: Option<ObjectName>, statement: SimpleQueryStatement) -> SimpleQueryStatement {
    match graph {
        None => statement,
        Some(graph) => SimpleQueryStatement::Focused {
            graph,
            body: Some(Box::new(statement)),
        },
    }
}

/// The pattern `(variable:label) WHERE filter`.
fn label_pattern(variable: String, label: String, filter: Option<Expr>) -> GraphPattern {
    let node = NodePattern {
        span: Span::DUMMY,
        variable: Some(variable),
        is_or_colon: Some(IsOrColon::Colon),
        label: Some(LabelExpr::Name(label)),
        properties: Vec::new(),
        where_clause: None,
    };
    let path = PathPattern {
        span: Span::DUMMY,
        variable: None,
        prefix: None,
        expr: PathPatternExpr::Term(PathTerm {
            span: Span::DUMMY,
            factors: vec![PathFactor {
                span: Span::DUMMY,
                primary: PathPrimary::Node(node),
                quantifier: None,
            }],
        }),
        extensions: Vec::new(),
    };
    GraphPattern {
        span: Span::DUMMY,
        match_mode: None,
        paths: vec![path],
        keep: None,
        where_clause: filter,
    }
}

/// The statements that give each edge of `rows`, and the vertices it goes from and to, a row of
/// its own, where they bind `variables`.
fn told_apart(variables: [String; 3], rows: Vec<[String; 3]>) -> [SimpleQueryStatement; 2] {
    const ROW: &str = "__row";
    const PARTS: [&str; 3] = ["edge", "src", "dst"];
    let rows = rows.into_iter().map(|row| {
        let parts = PARTS.into_iter().zip(row);
        let parts =
            parts.map(|(part, bound)| (part.to_owned(), Expr::new(ExprKind::Variable(bound))));
        Expr::new(ExprKind::RecordLiteral(parts.collect()))
    });
    let bindings = variables
        .into_iter()
        .zip(PARTS)
        .map(|(variable, part)| LetBinding {
            span: Span::DUMMY,
            variable,
            value: Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(Expr::new(ExprKind::Variable(ROW.to_owned()))),
                property: part.to_owned(),
            }),
        });
    [
        returning::each(ROW.to_owned(), rows.collect()),
        SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings: bindings.collect(),
        }),
    ]
}

/// The variable an edge table binds the endpoint `end` of its edge `edge` to: a name no SQL
/// table is read by, so the query cannot see it except through `src` and `dst`.
fn endpoint(edge: &str, end: Implicit) -> String {
    format!("__{}_{edge}", end.name())
}

/// The variable an edge table binds its endpoint `end`, bound as `bound`, to.
fn end_variable(edge: &str, end: Implicit, bound: &End) -> String {
    match bound {
        End::Own => endpoint(edge, end),
        End::Joined { variable, .. } => variable.clone(),
    }
}

/// The pattern `(src)-[variable:label]->(dst) WHERE filter`, its endpoints bound as `ends`
/// says: to variables of their own, named by [`endpoint`], or to the vertices they join.
///
/// An endpoint whose key the filter reads is said to have the label of that, one of `keys`, which
/// it has anyway: it may be found by its key, and the edge from it.
fn edge_pattern(
    (variable, label): (&str, String),
    ends: [End; 2],
    keys: &[Option<Key>; 2],
    filter: Option<Expr>,
) -> GraphPattern {
    let node = |end: Implicit, bound: End, key: Option<&Key>| {
        let variable = end_variable(variable, end, &bound);
        let label = match bound {
            End::Joined { label, .. } => label,
            End::Own => {
                let is_read = |key: &&Key| {
                    let filter = filter.as_ref();
                    filter.is_some_and(|filter| reads_property(filter, (&variable, &key.column)))
                };
                key.filter(is_read).map(|key| key.label.clone())
            }
        };
        let label = label.map(LabelExpr::Name);
        PathFactor {
            span: Span::DUMMY,
            primary: PathPrimary::Node(NodePattern {
                span: Span::DUMMY,
                variable: Some(variable),
                is_or_colon: label.as_ref().map(|_| IsOrColon::Colon),
                label,
                properties: Vec::new(),
                where_clause: None,
            }),
            quantifier: None,
        }
    };
    let ([src, dst], [from, to]) = (ends, keys);
    let src = node(Implicit::Src, src, from.as_ref());
    let dst = node(Implicit::Dst, dst, to.as_ref());
    let edge = PathFactor {
        span: Span::DUMMY,
        primary: PathPrimary::Edge(EdgePattern {
            span: Span::DUMMY,
            direction: EdgeDirection::PointingRight,
            variable: Some(variable.to_owned()),
            is_or_colon: Some(IsOrColon::Colon),
            label: Some(LabelExpr::Name(label)),
            properties: Vec::new(),
            where_clause: None,
            cost: None,
        }),
        quantifier: None,
    };
    let path = PathPattern {
        span: Span::DUMMY,
        variable: None,
        prefix: None,
        expr: PathPatternExpr::Term(PathTerm {
            span: Span::DUMMY,
            factors: vec![src, edge, dst],
        }),
        extensions: Vec::new(),
    };
    GraphPattern {
        span: Span::DUMMY,
        match_mode: None,
        paths: vec![path],
        keep: None,
        where_clause: filter,
    }
}

/// Whether `expr` reads the `property` of the variable `name`.
fn reads_property(expr: &Expr, (name, property): (&str, &str)) -> bool {
    let is_it = |of: &Expr| matches!(&of.kind, ExprKind::Variable(of) if of == name);
    let mut does = matches!(
        &expr.kind,
        ExprKind::PropertyAccess { expr: of, property: read } if read == property && is_it(of)
    );
    for_each_immediate_child_expr(expr, |child| {
        does = does || reads_property(child, (name, property));
    });
    does
}

/// The labels an edge with `label` may start and end at, each once, as the graph type connects
/// them.
fn endpoint_labels(schema: &dyn PropertySchema, label: &str) -> (Vec<String>, Vec<String>) {
    let mut from: Vec<String> = Vec::new();
    let mut to: Vec<String> = Vec::new();
    for (sources, destinations) in schema.edge_endpoint_types(label) {
        for (side, labels) in [(&mut from, sources), (&mut to, destinations)] {
            for label in labels {
                if !side.contains(&label) {
                    side.push(label);
                }
            }
        }
    }
    (from, to)
}

/// The path `(variable:A|B|…)`, with no label when there are none.
fn node_path(variable: &str, labels: &[String]) -> PathPattern {
    let label = labels
        .iter()
        .map(|label| LabelExpr::Name(label.clone()))
        .reduce(|all, next| LabelExpr::Or(Box::new(all), Box::new(next)));
    PathPattern {
        span: Span::DUMMY,
        variable: None,
        prefix: None,
        expr: PathPatternExpr::Term(PathTerm {
            span: Span::DUMMY,
            factors: vec![PathFactor {
                span: Span::DUMMY,
                primary: PathPrimary::Node(NodePattern {
                    span: Span::DUMMY,
                    variable: Some(variable.to_owned()),
                    is_or_colon: label.as_ref().map(|_| IsOrColon::Colon),
                    label,
                    properties: Vec::new(),
                    where_clause: None,
                }),
                quantifier: None,
            }],
        }),
        extensions: Vec::new(),
    }
}

/// The type of what names a vertex that has one of `labels`, as [`names_vertex`] has it, unless it
/// is of several.
fn type_of_name(schema: &dyn PropertySchema, labels: &[String]) -> Option<ValueType> {
    let of_label = |label: &String| {
        let Some(key) = schema.node_key(label) else {
            return Some(schema.element_id_type());
        };
        let declared = schema.node_property_types(std::slice::from_ref(label));
        let declared = declared.into_iter().find(|(name, ..)| *name == key);
        declared.map(|(_, declared, _)| declared)
    };
    let Some((first, rest)) = labels.split_first() else {
        return Some(schema.element_id_type());
    };
    let first = of_label(first)?;
    let is_it = |label| of_label(label).as_ref() == Some(&first);
    rest.iter().all(is_it).then_some(first)
}

/// That the vertex bound to `variable`, which has one of `labels`, is the one `value` names:
/// by the key of its label when the label has one, or else by its `id`.
fn names_vertex(
    schema: &dyn PropertySchema,
    variable: &str,
    labels: &[String],
    value: &Expr,
) -> Expr {
    let vertex = || Box::new(Expr::new(ExprKind::Variable(variable.to_owned())));
    let by = |label: Option<&String>| {
        let key = label.and_then(|label| schema.node_key(label));
        let left = match key {
            Some(property) => Expr::new(ExprKind::PropertyAccess {
                expr: vertex(),
                property,
            }),
            None => Expr::new(ExprKind::ElementId(vertex())),
        };
        Expr::new(ExprKind::Compare {
            left: Box::new(left),
            op: CmpOp::Eq,
            right: Box::new(value.clone()),
        })
    };
    match labels {
        [] => by(None),
        [only] => by(Some(only)),
        several => several
            .iter()
            .map(|label| {
                Expr::new(ExprKind::And(
                    Box::new(Expr::new(ExprKind::IsLabeled {
                        expr: vertex(),
                        label: LabelExpr::Name(label.clone()),
                        negated: false,
                    })),
                    Box::new(by(Some(label))),
                ))
            })
            .reduce(|all, next| Expr::new(ExprKind::Or(Box::new(all), Box::new(next))))
            .unwrap_or_else(|| by(None)),
    }
}

/// `inner AND outer`, or whichever of them there is.
fn both(inner: Option<Expr>, outer: Option<Expr>) -> Option<Expr> {
    match (inner, outer) {
        (Some(inner), Some(outer)) => {
            Some(Expr::new(ExprKind::And(Box::new(inner), Box::new(outer))))
        }
        (Some(only), None) | (None, Some(only)) => Some(only),
        (None, None) => None,
    }
}

/// The names of `declared`.
fn property_names(declared: &[Property]) -> Vec<String> {
    let names = declared.iter().map(|property| property.name.clone());
    names.collect()
}

/// The names of `properties`, in their order.
fn properties(declared: Vec<(String, ValueType, bool)>) -> Vec<Property> {
    let all = declared.into_iter();
    all.map(|(name, value_type, _)| Property { name, value_type })
        .collect()
}

/// The source of a graph table: its columns named as SQL/PGQ names them.
fn graph_source(table: &GraphTable) -> Result<Source, SqlError> {
    let mut columns: Vec<Column> = Vec::with_capacity(table.columns.len());
    for (position, item) in (1_usize..).zip(&table.columns) {
        let name = match (&item.alias, &item.expr.kind) {
            (Some(alias), _) => alias.clone(),
            (None, ExprKind::PropertyAccess { property, .. }) => property.clone(),
            (None, ExprKind::Variable(variable)) => variable.clone(),
            (None, _) => return Err(SqlError::UnnamedColumn(position)),
        };
        if columns
            .iter()
            .any(|seen| seen.name.eq_ignore_ascii_case(&name))
        {
            return Err(SqlError::DuplicateColumn(name));
        }
        columns.push(Column {
            name,
            read: item.expr.clone(),
            look: Look::PLAIN,
        });
    }
    Ok(Source::Graph {
        graph: table.graph.clone(),
        pattern: table.pattern.clone(),
        search: table.search.clone().map(Box::new),
        columns,
    })
}
