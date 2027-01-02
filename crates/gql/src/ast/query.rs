use crate::token::Span;

use super::catalog::{DeleteStatement, InsertStatement, ObjectName, RemoveStatement, SetStatement};
#[cfg(feature = "gleaph")]
use super::expr::CmpOp;
use super::expr::Expr;
use super::graph_type::ValueType;
#[cfg(feature = "cypher")]
use super::merge::MergeStatement;
use super::pattern::GraphPattern;
use super::window::WindowStatement;
#[cfg(feature = "gleaph")]
use crate::Value;

// ════════════════════════════════════════════════════════════════════════════════
// §14 — Query statements
// ════════════════════════════════════════════════════════════════════════════════

/// A composite query expression: a linear query optionally combined with
/// UNION / EXCEPT / INTERSECT / OTHERWISE operators.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct CompositeQueryExpr {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub left: LinearQueryStatement,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub rest: Vec<(SetOp, LinearQueryStatement)>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum ProcedureBindingKind {
    Graph,
    Table,
    Value,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum ProcedureBindingInitializer {
    Object(ObjectName),
    Expr(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Expr),
    Query(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Box<CompositeQueryExpr>),
}

/// How a type annotation was introduced syntactically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum TypedPrefix {
    /// `::` (double colon)
    DoubleColon,
    /// `TYPED` keyword
    Typed,
    /// Neither — the type appeared without an explicit prefix.
    None,
}

/// How `SET v = map` treats the properties the map does not name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum PropertyMapWrite {
    /// `SET v = map`: the map becomes the element's properties; the others are removed.
    Replace,
    /// `SET v += map` (Cypher extension): each property the map names is set as `SET v.k = x`
    /// sets it, and the others are kept.
    Merge,
}

/// How a label was introduced syntactically (GQL `isOrColon`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum IsOrColon {
    /// `IS` keyword
    Is,
    /// `:` colon
    Colon,
}

/// Whether `PATH` (singular) or `PATHS` (plural) keyword was used (GQL `pathOrPaths`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum PathOrPaths {
    Path,
    Paths,
}

/// Whether `GROUP` (singular) or `GROUPS` (plural) keyword was used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GroupOrGroups {
    Group,
    Groups,
}

/// Original source keyword(s), preserved for formatting / round-tripping.
///
/// Always compares equal so that semantic `PartialEq` on the containing type
/// is unaffected by keyword spelling differences.
#[derive(Clone, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct Keyword(pub String);

impl Keyword {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
}

impl PartialEq for Keyword {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for Keyword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Keyword({:?})", self.0)
    }
}

/// Type annotation for a binding variable definition (GQL
/// `optTypedGraphInitializer` / `optTypedBindingTableInitializer` /
/// `optTypedValueInitializer`).
///
/// Syntax: `[TYPED | ::] <type>`.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum BindingTypeAnnotation {
    /// `ANY [PROPERTY] [GRAPH] [NOT NULL]`
    AnyGraph {
        property_keyword: bool,
        graph_keyword: bool,
        not_null: bool,
    },
    /// `[PROPERTY] [GRAPH] <nestedGraphTypeSpecification> [NOT NULL]`
    ClosedGraph {
        property_keyword: bool,
        graph_keyword: bool,
        graph_type: ObjectName,
        not_null: bool,
    },
    /// `[BINDING] [TABLE] <fieldTypesSpecification> [NOT NULL]`
    BindingTable {
        binding_keyword: bool,
        table_keyword: bool,
        not_null: bool,
    },
    /// A value type such as `INT32`, `STRING`, etc.
    Value(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] ValueType),
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct ProcedureBindingDefinition {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub kind: ProcedureBindingKind,
    pub variable: String,
    /// How the type annotation was introduced (`::`, `TYPED`, or none).
    pub typed_prefix: TypedPrefix,
    /// Optional type annotation between the variable name and the `=`.
    pub type_annotation: Option<BindingTypeAnnotation>,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub initializer: ProcedureBindingInitializer,
}

/// Set operation combining two query expressions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SetOp {
    /// UNION (bare — no quantifier)
    Union,
    /// UNION ALL
    UnionAll,
    /// UNION DISTINCT (explicit)
    UnionDistinct,
    /// EXCEPT (bare)
    Except,
    /// EXCEPT ALL
    ExceptAll,
    /// EXCEPT DISTINCT (explicit)
    ExceptDistinct,
    /// INTERSECT (bare)
    Intersect,
    /// INTERSECT ALL
    IntersectAll,
    /// INTERSECT DISTINCT (explicit)
    IntersectDistinct,
    /// OTHERWISE
    Otherwise,
}

/// A schema reference in an AT clause (GQL `schemaReference`).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SchemaReference {
    /// `HOME_SCHEMA` or `CURRENT_SCHEMA` keyword.
    Current(String),
    /// Absolute catalog path: `/`, `/foo`, `/foo/bar`.
    Absolute(Vec<String>),
    /// Relative catalog path: `../foo/bar`.
    Relative(Vec<String>),
    /// Substituted parameter: `$$name`.
    Parameter(String),
}

/// Modification class of a linear statement (ISO/IEC 39075 §13.1 / §14.3).
///
/// The class is **derived** from the statement's parts, never stored: storing it would duplicate a
/// value the parts already determine and admit a `kind`/`parts` disagreement (ADR 0105).
///
/// `LinearKind::CatalogModifying` is deliberately absent until `LinearPart::Catalog` exists; the
/// catalog-parts slice adds it together with the parts variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinearKind {
    /// Only query parts and result statements: no data modification.
    Query,
    /// At least one data-modifying part (`INSERT`, `SET`, `REMOVE`, `DELETE`, or one wrapped by a
    /// focused `USE` clause). ISO allows only `RETURN`/`FINISH` as its result.
    DataModifying,
}

impl LinearKind {
    /// Whether `result` may terminate a linear statement of this kind.
    ///
    /// ISO's `primitiveResultStatement` is `RETURN` or `FINISH`; `SELECT` is a query-statement
    /// simple and therefore cannot terminate a data-modifying body (§13.1).
    #[must_use]
    pub fn allows_result(self, result: &ResultStatement) -> bool {
        match self {
            Self::Query => true,
            Self::DataModifying => !matches!(result, ResultStatement::Select(_)),
        }
    }
}

impl LinearQueryStatement {
    /// The statement's modification class, derived from its parts.
    #[must_use]
    pub fn kind(&self) -> LinearKind {
        if self
            .parts
            .iter()
            .any(SimpleQueryStatement::is_data_modification)
        {
            LinearKind::DataModifying
        } else {
            LinearKind::Query
        }
    }
}

/// A linear query: a sequence of simple query statements ending in a
/// result statement (RETURN/SELECT) or a nested query.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct LinearQueryStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// Optional AT schema clause (GQL `atSchemaClause`).
    pub at_schema: Option<SchemaReference>,
    /// Procedure-body prefix bindings declared before the first query clause.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub prefix_bindings: Vec<ProcedureBindingDefinition>,
    /// The sequence of simple query parts (MATCH, FILTER, LET, FOR, etc.).
    pub parts: Vec<SimpleQueryStatement>,
    /// The final result statement (RETURN or SELECT), if any.
    pub result: Option<ResultStatement>,
}

/// A simple (non-composite) query statement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum SimpleQueryStatement {
    Match(MatchStatement),
    Filter(FilterStatement),
    Let(LetStatement),
    For(ForStatement),
    #[cfg(feature = "gleaph")]
    Search(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] SearchStatement),
    #[cfg(feature = "gleaph")]
    Grant(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] GrantStatement),
    #[cfg(feature = "gleaph")]
    Revoke(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] RevokeStatement),
    OrderBy(OrderByClause),
    Limit(LimitClause),
    Offset(OffsetClause),
    CallProcedure(CallProcedureStatement),
    InlineProcedureCall(InlineProcedureCall),
    Fixpoint(FixpointStatement),
    /// A change to the graph beside those that follow; no GQL text is read as one.
    Aside(AsideStatement),
    /// What follows reads the graph as every [`AsideStatement`] so far left it, as after a change
    /// of its own; no GQL text is read as one.
    Current(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))] Span),
    /// Values made of each row and of the rows around it; no GQL text is read as one.
    Window(WindowStatement),
    /// A focused statement: `USE GRAPH <name>` scoping a subsequent statement.
    ///
    /// Models the GQL rules `focusedLinearQueryStatementPart`,
    /// `focusedLinearDataModifyingStatement`, and
    /// `focusedLinearDataModifyingStatementBody`.
    ///
    /// When `body` is `None`, the USE clause scopes the result statement
    /// that follows (e.g. `USE myGraph RETURN 1` — `focusedPrimitiveResultStatement`).
    Focused {
        graph: ObjectName,
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        body: Option<Box<SimpleQueryStatement>>,
    },
    /// Inline data modification (INSERT, SET, REMOVE, DELETE) as a query step.
    Insert(InsertStatement),
    Set(SetStatement),
    Remove(RemoveStatement),
    Delete(DeleteStatement),
    /// `MERGE` (Cypher extension).
    #[cfg(feature = "cypher")]
    Merge(MergeStatement),
}

impl SimpleQueryStatement {
    /// Whether this part modifies data.
    ///
    /// `Focused` is a transparent `USE <graph>` wrapper, so its body is inspected. A
    /// `CALL { ... }` body is a separate procedure body with its own linear statement, so it is not
    /// inspected here: its own `kind()` answers for it.
    #[must_use]
    pub fn is_data_modification(&self) -> bool {
        match self {
            Self::Insert(_) | Self::Set(_) | Self::Remove(_) | Self::Delete(_) => true,
            #[cfg(feature = "cypher")]
            Self::Merge(_) => true,
            Self::Focused { body, .. } => body
                .as_deref()
                .is_some_and(SimpleQueryStatement::is_data_modification),
            _ => false,
        }
    }
}

/// The result statement of a linear query.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum ResultStatement {
    Return(Box<ReturnStatement>),
    Select(Box<SelectStatement>),
    /// FINISH — terminates a linear query with no result bindings.
    Finish,
}

// ──── MATCH (§14.1) ────

/// `MATCH [OPTIONAL] <graph_pattern> [ON <graph_name>]`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct MatchStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub optional: bool,
    pub graph_name: Option<ObjectName>,
    pub pattern: GraphPattern,
    /// GQL 16.3 `<graph pattern yield clause>`: element/path variable names, or `NO BINDINGS`.
    pub yield_items: Option<GraphPatternYield>,
}

/// The graph-pattern yield clause of a `<graph pattern binding table>` (GQL 16.3).
///
/// Its items are `<element variable reference>`s and `<path variable reference>`s, which have no
/// alias; 16.14's `<yield clause>` (used by `CALL` and `NEXT`) is the one that allows `AS <alias>`.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GraphPatternYield {
    /// `YIELD <name> [ , <name> ]...`
    Items(Vec<String>),
    /// `YIELD NO BINDINGS`
    NoBindings,
}

/// A `SEARCH` clause binding a graph variable to a search provider result.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct SearchStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub binding: String,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub provider: SearchProvider,
    /// `RERANK FOR q ON v.prop [WEIGHT w]`: the hits are re-scored against the query before
    /// `EXPAND` and the output score.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub rerank: Option<Box<SearchRerank>>,
    /// `EXPAND TO (p:Label) HOPS n LIMIT k [WEIGHTS w]`: the hits seed a walk over the graph and
    /// the rows bind the reached vertices instead of the hits.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub expand: Option<Box<SearchExpand>>,
    pub output: SearchOutputBinding,
}

/// `RERANK FOR q ON v.prop [WEIGHT w]` after a `SEARCH`'s provider: the hits are re-scored
/// against `query` by reading `property` of each hit, and the new score is mixed into the
/// search's by `weight`. How the host re-scores is its own: Gleaph matches stored token vectors,
/// a host with a language model may read the text.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct SearchRerank {
    /// The query the hits are re-scored against.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub query: Expr,
    /// The property of each hit that is read; the variable is the searched one.
    pub property: String,
    /// `WEIGHT w`: the share of the new score, overriding the host's default.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub weight: Option<Expr>,
}

/// `EXPAND TO (binding:Label) HOPS n LIMIT k [WEIGHTS w]` after a `SEARCH`'s provider: the hits
/// become seeds, vertices of `label` within `hops` edges of them are scored by the seeds' scores
/// and the graph around them, and the best `limit` are bound to `binding`.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct SearchExpand {
    /// Node variable bound to each reached vertex.
    pub binding: String,
    /// The one label the reached vertices must carry.
    pub label: String,
    /// `HOPS n`: how many edges from a seed the walk may go; absent leaves the reach to the host.
    pub hops: Option<SearchExpandHops>,
    /// The number of reached vertices kept.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub limit: Expr,
    /// `WEIGHTS w`: the scoring weights, overriding the index's.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub weights: Option<Expr>,
}

/// How far `EXPAND` walks from its seeds.
#[cfg(feature = "gleaph")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SearchExpandHops {
    /// `HOPS 1`: the seeds' neighbours.
    One,
    /// `HOPS 2`: the seeds' neighbours and theirs.
    Two,
}

#[cfg(feature = "gleaph")]
impl SearchExpandHops {
    /// The number of hops.
    #[must_use]
    pub const fn count(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }
}

#[cfg(feature = "gleaph")]
impl SearchStatement {
    /// Every operand evaluated once per search: the provider's, the rerank's query and weight,
    /// and the expansion's limit and weights.
    pub fn operands(&self) -> impl Iterator<Item = &Expr> {
        let rerank = self.rerank.as_deref();
        let expand = self.expand.as_deref();
        self.provider.operands().chain(
            [
                rerank.map(|rerank| &rerank.query),
                rerank.and_then(|rerank| rerank.weight.as_ref()),
                expand.map(|expand| &expand.limit),
                expand.and_then(|expand| expand.weights.as_ref()),
            ]
            .into_iter()
            .flatten(),
        )
    }
}

/// Search provider in a `SEARCH` clause.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum SearchProvider {
    VectorIndex(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] VectorSearchSpec),
}

#[cfg(feature = "gleaph")]
impl SearchProvider {
    #[must_use]
    pub fn query(&self) -> &Expr {
        match self {
            Self::VectorIndex(spec) => &spec.query,
        }
    }

    #[must_use]
    pub fn limit(&self) -> &Expr {
        match self {
            Self::VectorIndex(spec) => &spec.limit,
        }
    }

    /// The `TEXT INDEX` ranked alongside the vector index, when the search is hybrid.
    #[must_use]
    pub fn text(&self) -> Option<&TextRetrieverSpec> {
        match self {
            Self::VectorIndex(spec) => spec.text.as_deref(),
        }
    }

    /// Every operand evaluated once per search rather than per row: the vector query, the text
    /// query and the weights of a hybrid search, and the limit. The filter is not one of them.
    pub fn operands(&self) -> impl Iterator<Item = &Expr> {
        let text = self.text();
        [
            Some(self.query()),
            text.map(|text| &text.query),
            text.and_then(|text| text.weights.vector.as_ref()),
            text.and_then(|text| text.weights.text.as_ref()),
            Some(self.limit()),
        ]
        .into_iter()
        .flatten()
    }

    #[must_use]
    pub fn filter(&self) -> Option<&Expr> {
        match self {
            Self::VectorIndex(spec) => spec.filter.as_ref(),
        }
    }
}

/// `VECTOR INDEX` search specification inside a `SEARCH` clause.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct VectorSearchSpec {
    pub index_name: ObjectName,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub query: Expr,
    /// `, TEXT INDEX name FOR query`: a full-text index ranked alongside the vector index, the
    /// two rankings fused into one (a hybrid search).
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub text: Option<Box<TextRetrieverSpec>>,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub limit: Expr,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub filter: Option<Expr>,
}

/// `TEXT INDEX name FOR query` inside a hybrid `SEARCH`.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct TextRetrieverSpec {
    pub index_name: ObjectName,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub query: Expr,
    /// `WEIGHT w` after each index's `FOR`: how much each ranking counts in the fusion.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub weights: FusionWeights,
    /// `FUSE BY RANK | SCORE` after the TEXT index: how the two rankings are fused; absent is
    /// the host's default.
    pub fusion: Option<SearchFusion>,
}

/// How a hybrid `SEARCH` fuses its vector and TEXT rankings.
#[cfg(feature = "gleaph")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SearchFusion {
    /// `FUSE BY RANK`: reciprocal rank fusion of the two rankings' positions.
    Rank,
    /// `FUSE BY SCORE`: a weighted sum of the two rankings' normalized scores.
    Score,
}

/// The `WEIGHT` of each index in a hybrid `SEARCH`; an absent weight is the host's default.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct FusionWeights {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub vector: Option<Expr>,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub text: Option<Expr>,
}

/// Output alias for a `SEARCH` clause: `SCORE AS alias` or `DISTANCE AS alias`.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct SearchOutputBinding {
    pub kind: SearchOutputKind,
    pub alias: String,
}

/// Whether a `SEARCH` output alias represents a score or a distance.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum SearchOutputKind {
    Score,
    Distance,
}

// ──── GRANT / REVOKE (Gleaph extension, ADR 0074) ────

/// `GRANT <privilege> ON GRAPH <graph> <selector> TO <subject>` (ADR 0074).
///
/// Gleaph-specific data-plane authorization statement. Parsed generically behind the
/// `gleaph` feature; binding of the `PRINCIPAL` literal to an identity is an
/// integration-layer concern (ADR 0034 dialect contract). Execution and schema
/// validation happen on the host's control path — the planner never sees these
/// statements.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct GrantStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub target: GrantTarget,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub subject: GrantSubjectLiteral,
}

/// Target of a `GRANT`/`REVOKE` statement (ADR 0074).
///
/// One discriminated union so the two statement forms cannot be mixed at the type
/// level: a graph-scoped privilege is always bound to `(graph, resource-selector)`, and
/// the `EXECUTE` publication form is always bound to exactly one prepared query name.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum GrantTarget {
    /// `<privilege> ON GRAPH <graph> <resource-selector>` (ADR 0074), optionally
    /// with a conditional policy selector ([ADR 0075]).
    Graph {
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        privilege: GrantPrivilege,
        graph: ObjectName,
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        resource: GrantResourceSelector,
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        condition: Option<GrantCondition>,
    },
    /// `EXECUTE ON PREPARED QUERY <query-name>` — the caller-bounded publication
    /// form (ADR 0074). The bound graph resolves from the stored record on the
    /// Router; it is not part of the statement.
    PreparedQuery { name: String },
    /// `READ_METADATA ON GRAPH <graph>` or `READ_METADATA ON CONTROL PLANE` — the
    /// metadata-plane elevation form ([ADR 0080]). No resource selector and no
    /// conditional selector: metadata rows are whole-scope and unconditional.
    Metadata {
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        scope: GrantMetadataScope,
    },
}

/// Scope of a metadata-plane `GRANT`/`REVOKE` target ([ADR 0080]).
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GrantMetadataScope {
    /// One graph's metadata plane, named by graph name; the host resolves it to its
    /// canonical graph id at execution time.
    Graph(ObjectName),
    /// Cross-graph operational scope (`CONTROL PLANE`).
    ControlPlane,
}

/// `REVOKE <privilege> ON GRAPH <graph> <selector> FROM <subject>` — the exact-key
/// inverse of [`GrantStatement`] (ADR 0074).
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct RevokeStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub target: GrantTarget,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub subject: GrantSubjectLiteral,
}

/// The privilege operation of a `GRANT`/`REVOKE` statement ([ADR 0074]).
///
/// Property lists are part of the `Read` variant: a list lowers to per-property
/// `READ_PROPERTY` rows, so the AST cannot represent a property list attached to a
/// non-READ operation. Directional modifiers are part of the `Traverse` variant.
///
/// [ADR 0074]: https://github.com/perforate-org/gleaph/blob/main/design/adr/0074-data-plane-authorization-core.md
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum GrantPrivilege {
    Match,
    Traverse {
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        direction: Option<GrantDirection>,
    },
    /// `READ`, optionally with a vertex property list lowering to `READ_PROPERTY`.
    Read {
        properties: Vec<String>,
    },
    /// `CREATE`, optionally of nothing that has other properties than these.
    Create {
        properties: Vec<String>,
    },
    /// `UPDATE`, optionally of these properties alone.
    Update {
        properties: Vec<String>,
    },
    Delete,
}
/// Directional modifier accessor.
#[cfg(feature = "gleaph")]
impl GrantPrivilege {
    /// Directional modifier of a `TRAVERSE` privilege, if any.
    #[must_use]
    pub fn direction(&self) -> Option<GrantDirection> {
        match self {
            GrantPrivilege::Traverse { direction } => *direction,
            _ => None,
        }
    }

    /// The properties that the privilege is narrowed to, where it can be: none stands for all
    /// of them.
    #[must_use]
    pub fn properties(&self) -> Option<&[String]> {
        match self {
            GrantPrivilege::Read { properties }
            | GrantPrivilege::Create { properties }
            | GrantPrivilege::Update { properties } => Some(properties),
            GrantPrivilege::Match | GrantPrivilege::Traverse { .. } | GrantPrivilege::Delete => {
                None
            }
        }
    }

    /// As [`Self::properties`], to narrow it.
    pub(crate) fn properties_mut(&mut self) -> Option<&mut Vec<String>> {
        match self {
            GrantPrivilege::Read { properties }
            | GrantPrivilege::Create { properties }
            | GrantPrivilege::Update { properties } => Some(properties),
            GrantPrivilege::Match | GrantPrivilege::Traverse { .. } | GrantPrivilege::Delete => {
                None
            }
        }
    }
}

/// Logical traversal direction (`OUTGOING = source → target`) of a `TRAVERSE`
/// privilege modifier ([ADR 0074]). Graph semantics, independent of physical
/// storage orientation.
#[cfg(feature = "gleaph")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GrantDirection {
    Outgoing,
    Incoming,
}

/// Resource selector of a `GRANT`/`REVOKE` statement.
///
/// Both `NODES <label>` and `VERTICES <label>` parse into [`GrantResourceSelector::Vertex`]
/// (the canonical codebase term is vertex); the source keyword is not preserved.
/// `NODES *` parses into [`GrantResourceSelector::AllVertexLabels`] ([ADR 0089]) and
/// must be paired with a privilege that operates on vertex labels (MATCH, READ,
/// CREATE, UPDATE, DELETE, TRAVERSE without direction). `EDGES *` parses into
/// [`GrantResourceSelector::AllEdgeLabels`].
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum GrantResourceSelector {
    Vertex {
        label: String,
    },
    Edge {
        label: String,
    },
    /// Wildcard: `NODES *` ([ADR 0089]). The integration layer lowers this to a
    /// single grant row covering every vertex label in the target graph.
    AllVertexLabels,
    /// Wildcard: `EDGES *`, every edge label in the target graph.
    AllEdgeLabels,
}

/// Subject literal of a `GRANT ... TO` / `REVOKE ... FROM` clause ([ADR 0074]).
///
/// `Principal` carries the raw literal text; resolving it to an identity (and rejecting
/// the anonymous principal) is the integration layer's responsibility (ADR 0034).
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum GrantSubjectLiteral {
    Principal(String),
    Public,
}

/// Conditional policy selector attached to a graph grant ([ADR 0075]):
/// the `FOR (v:Label) WHERE …` / `FOR ()-[e:Label]-() WHERE …` clause.
///
/// The predicate is parsed into an AND-normalized comparison list ([ADR 0075]);
/// disjunction, negation, arithmetic, and `EXISTS` shapes are rejected at parse time
/// with distinct errors. Catalog binding (label/property existence, scalar-type
/// compatibility) happens in the integration layer at GRANT time.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct GrantCondition {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub selector: GrantConditionSelector,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub predicate: GrantPredicate,
    /// Optional bounded EXISTS traversal clause ([ADR 0082]), AND-composed with
    /// the property conjuncts.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub chain: Option<Box<GrantChain>>,
}

/// Pattern shape of a conditional selector ([ADR 0075]). Both forms carry one
/// bound variable and one label; the edge form is recognized syntactically but its
/// lowering is a later phase (edge-property-scoped predicates are out of scope).
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GrantConditionSelector {
    /// `FOR (v:Label) WHERE …`
    Vertex { variable: String, label: String },
    /// `FOR ()-[e:Label]->() WHERE …` (any direction spelling; canonicalized undirected), or
    /// `FOR (a:From)-[e:Label]->(b:To) WHERE …`, which says something of its ends too.
    Edge {
        variable: String,
        label: String,
        /// What is said of them; `None` when both are `()`.
        ends: Option<Box<GrantEdgeEnds>>,
    },
}

/// The ends of an edge that a conditional selector is of, at least one of which it names.
/// `<-` is read as `->` the other way round.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GrantEdgeEnds {
    /// The one that the edge leaves; `None` for `()`.
    pub source: Option<GrantEdgeEnd>,
    /// The one that it leads to, likewise.
    pub destination: Option<GrantEdgeEnd>,
}

#[cfg(feature = "gleaph")]
impl GrantEdgeEnds {
    /// Those that are named, the source first.
    pub fn named(&self) -> impl Iterator<Item = &GrantEdgeEnd> {
        self.source.iter().chain(&self.destination)
    }
}

/// `(v:Label)` at an end of an edge, and the comparisons of the `WHERE` clause that are of it.
/// The label is part of the condition, also without any.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GrantEdgeEnd {
    pub variable: String,
    pub label: String,
    pub conjuncts: Vec<GrantComparison>,
}

#[cfg(feature = "gleaph")]
impl GrantConditionSelector {
    /// Variable bound by the selector pattern.
    #[must_use]
    pub fn variable(&self) -> &str {
        match self {
            GrantConditionSelector::Vertex { variable, .. } => variable,
            GrantConditionSelector::Edge { variable, .. } => variable,
        }
    }

    /// Label required by the selector pattern.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            GrantConditionSelector::Vertex { label, .. } => label,
            GrantConditionSelector::Edge { label, .. } => label,
        }
    }

    /// Whether this selector is the edge-pattern form.
    #[must_use]
    pub fn is_edge(&self) -> bool {
        matches!(self, GrantConditionSelector::Edge { .. })
    }
}

/// AND-normalized predicate body of a conditional selector ([ADR 0075]:
/// `Comparison (AND Comparison)*`). It is empty only where the `WHERE` clause speaks of
/// nothing but an `EXISTS` chain or the ends of an edge.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GrantPredicate {
    pub conjuncts: Vec<GrantComparison>,
}

/// One `<variable>.<property> <op> <value>` conjunct ([ADR 0075]).
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GrantComparison {
    pub property: String,
    pub op: CmpOp,
    pub value: GrantValueExpr,
}

/// Right-hand side of a conditional-policy comparison ([ADR 0075] `ValueExpr`):
/// a scalar literal or the zero-argument `MSG_CALLER()` dialect function. The Router
/// substitutes the invoking caller as a literal constant at execution time.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub enum GrantValueExpr {
    Literal(Value),
    MsgCaller,
}

// ──── Bounded EXISTS traversal clause ([ADR 0082]) ────

/// Direction spelling of one chain hop. Compound GQL directional modifiers
/// (`LeftOrUndirected`, …) are not part of the grant grammar.
#[cfg(feature = "gleaph")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GrantChainDirection {
    /// `-[:E]->`
    Right,
    /// `<-[:E]-`
    Left,
    /// `-[:E]-` (undirected; ADR 0074 directedness rules apply at validation).
    Undirected,
}

/// One hop of a bounded EXISTS clause: expand along one concrete edge label in one
/// direction to vertices of one concrete destination label.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GrantChainHop {
    pub edge_label: String,
    pub direction: GrantChainDirection,
    /// Variable bound to the reached vertex (fresh per hop; never the selector's).
    pub variable: String,
    /// Concrete destination label — wildcard or absent labels are not grantable.
    pub label: String,
}

/// The bounded chain `(source)-[:E1]->(mid:L1)-[:E2]->(dest:L2) WHERE <comparisons>`
/// ([ADR 0082]): 1–2 hops from the selector variable; `WHERE` is terminal-only and
/// reuses the exact [ADR 0075] comparison DSL against the terminal variable.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GrantChain {
    pub source_variable: String,
    /// 1..=2 hops in traversal order from the selector vertex.
    pub hops: Vec<GrantChainHop>,
    /// AND-comparisons evaluated on the terminal destination vertex (never empty).
    pub terminal_conjuncts: Vec<GrantComparison>,
}

// ──── FILTER (§14.2) ────

/// `FILTER [WHERE] <condition>`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct FilterStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub where_keyword: bool,
    pub condition: Expr,
}

// ──── LET (§14.3) ────

/// `LET <bindings>`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct LetStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub bindings: Vec<LetBinding>,
}

/// A single LET binding: variable = expression.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct LetBinding {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub variable: String,
    pub value: Expr,
}

// ──── FOR (§14.4) ────

/// `FOR <variable> IN <list-expression> [WITH ORDINALITY <ordinal-var>]`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct ForStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub variable: String,
    pub list: Expr,
    /// `WITH ORDINALITY <var>` or `WITH OFFSET <var>`.
    pub ordinality: Option<ForOrdinality>,
}

/// Ordinality clause of a FOR statement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct ForOrdinality {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// Whether `OFFSET` was used instead of `ORDINALITY`.
    pub offset_keyword: bool,
    pub variable: String,
}

// ──── RETURN (§14.5) ────

/// RETURN statement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct ReturnStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub set_quantifier: SetQuantifier,
    pub body: ReturnBody,
}

/// SELECT statement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    rkyv(
        serialize_bounds(
            __S: rkyv::ser::Writer + rkyv::ser::Allocator,
            __S::Error: rkyv::rancor::Source,
        ),
        deserialize_bounds(__D::Error: rkyv::rancor::Source),
        bytecheck(bounds(
            __C: rkyv::validation::ArchiveContext,
            __C::Error: rkyv::rancor::Source,
        )),
    )
)]
pub struct SelectStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub set_quantifier: SetQuantifier,
    pub source: Option<SelectSource>,
    /// `WHERE` after the source (GQL 14.12 `selectStatementBody whereClause?`).
    ///
    /// The standard lifts a trailing graph-pattern WHERE into this clause when the select statement
    /// has none (Syntax Rule 9 b), so the clause is the statement's own filter after the source.
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub where_clause: Option<Expr>,
    pub body: SelectBody,
}

/// Set quantifier: DISTINCT, ALL, or none (GQL `setQuantifier`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SetQuantifier {
    /// No keyword specified.
    None,
    /// `ALL` explicitly specified.
    All,
    /// `DISTINCT` explicitly specified.
    Distinct,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SelectSource {
    GraphMatchList(Vec<SelectGraphMatch>),
    QuerySpecification(SelectQuerySpecification),
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct SelectGraphMatch {
    pub graph: ObjectName,
    pub match_statement: MatchStatement,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SelectQuerySpecification {
    Nested(Box<CompositeQueryExpr>),
    GraphNested {
        graph: ObjectName,
        query: Box<CompositeQueryExpr>,
    },
}

/// The body of a RETURN statement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
// The `Items` payload is the statement; `Star`/`NoBindings` are markers. Boxing it would put an allocation in every RETURN that reads
// items and change the archived layout under `ast-rkyv-no-span`, for no gain: this type is built once per parsed statement.
#[expect(
    clippy::large_enum_variant,
    reason = "the payload is the statement; boxing would add an allocation and change the archived layout"
)]
pub enum ReturnBody {
    /// RETURN * — return all bindings.
    Star,
    /// RETURN NO BINDINGS — explicit empty (cypher extension, not in GQL).
    #[cfg(feature = "cypher")]
    NoBindings,
    /// `RETURN <items>`
    Items {
        items: Vec<ReturnItem>,
        group_by: Option<GroupByClause>,
        having: Option<Expr>,
        order_by: Option<OrderByClause>,
        limit: Option<LimitClause>,
        offset: Option<OffsetClause>,
    },
}

/// The body of a SELECT statement.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SelectBody {
    Star {
        group_by: Option<GroupByClause>,
        having: Option<Expr>,
        order_by: Option<OrderByClause>,
        limit: Option<LimitClause>,
        offset: Option<OffsetClause>,
    },
    Items {
        items: Vec<ReturnItem>,
        group_by: Option<GroupByClause>,
        having: Option<Expr>,
        order_by: Option<OrderByClause>,
        limit: Option<LimitClause>,
        offset: Option<OffsetClause>,
    },
}

/// A single return item: expression [AS alias].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct ReturnItem {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub expr: Expr,
    pub alias: Option<String>,
}

// ──── ORDER BY / LIMIT / OFFSET / GROUP BY ────

/// `ORDER BY <sort-items>`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct OrderByClause {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub items: Vec<SortItem>,
}

/// A single sort specification.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct SortItem {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub expr: Expr,
    pub direction: Option<SortDirection>,
    pub null_order: Option<NullOrder>,
}

/// Sort direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum SortDirection {
    /// `ASC`
    Asc,
    /// `ASCENDING`
    Ascending,
    /// `DESC`
    Desc,
    /// `DESCENDING`
    Descending,
}

/// Position of NULLs in ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum NullOrder {
    First,
    Last,
}

/// `LIMIT <count>`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct LimitClause {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub count: Expr,
}

/// `OFFSET <count> or SKIP <count>`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct OffsetClause {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// Whether `SKIP` was used instead of `OFFSET`.
    pub skip_keyword: bool,
    pub count: Expr,
}

/// `GROUP BY <items>`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GroupByClause {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub items: Vec<Expr>,
    /// What SQL's `GROUPING SETS` are: the rows are grouped once by each, and every group of each
    /// is a row. Without any they are grouped once, by all of `items`.
    ///
    /// Each of `items` is a variable then, which is NULL in the rows of the sets that do not have
    /// it. GQL has no words for it, so no GQL text is read as one or written of one.
    pub sets: Vec<GroupingSet>,
}

/// Some of the items of a [`GroupByClause`], by which rows are grouped.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GroupingSet {
    /// The places of the items, in ascending order. All rows are one group without any, also
    /// where there are none.
    pub items: Vec<u32>,
}

// ════════════════════════════════════════════════════════════════════════════════
// §15 — Call procedure
// ════════════════════════════════════════════════════════════════════════════════

/// `CALL <procedure-name> ( <args> ) [YIELD <items>]`
/// or `CALL { <inline-procedure-body> }`
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct CallProcedureStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub optional: bool,
    pub name: ObjectName,
    pub args: Vec<Expr>,
    pub yield_items: Option<Vec<YieldItem>>,
}

/// Variable import scope for an inline procedure call.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum InlineProcedureScope {
    /// No scope clause was written; the full outer scope is visible.
    ImplicitAll,
    /// A scope clause was written; only these variables are visible.
    Explicit(Vec<String>),
}

/// Inline procedure call: `[OPTIONAL] CALL { <statements> }`
///
/// When `use_graph` is `Some`, this models the GQL rule
/// `focusedNestedDataModifyingProcedureSpecification`:
/// `USE GRAPH <name> { <body> }`.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct InlineProcedureCall {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub optional: bool,
    pub use_graph: Option<ObjectName>,
    pub scope: InlineProcedureScope,
    pub body: Box<CompositeQueryExpr>,
}

/// Rows that are made of the rows before them, until no more come of it: what SQL's
/// `WITH RECURSIVE` names. GQL has no words for it, so no GQL text is read as one or written of one.
///
/// `first` gives rows. `step` then gives more of those, and again of what it gave, with `newest`
/// bound to the rows that came last: a list with a record for each, whose fields are the columns
/// of `first`. Both see the variables bound before the statement, and the columns of all the rows
/// are bound after it.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct FixpointStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// The rows that are there to begin with.
    pub first: Box<CompositeQueryExpr>,
    /// The variable that `step` reads the newest rows of.
    pub newest: String,
    /// The rows that come of the newest ones, with the same columns as `first`.
    pub step: Box<CompositeQueryExpr>,
    /// Which of the rows count.
    pub kept: FixpointRows,
}

/// A change that is made beside what follows: what SQL's `WITH name AS (UPDATE …)` names. GQL has no
/// words for it, so no GQL text is read as one or written of one.
///
/// `body` runs once for each row, and all that it changes stays. What follows does not see that, but
/// in `variable`: a list with a record for each row that `body` returns, whose fields are its
/// columns. It reads the graph as it was before the first such statement until it changes the graph
/// itself or comes to a [`SimpleQueryStatement::Current`], and from then on as it is. So does
/// another `body`, which sees the variables bound before the statement and, of the graph, no more
/// than the first.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct AsideStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// The variable of what `body` returns, which is nothing where it has no result.
    pub variable: String,
    /// The change.
    pub body: Box<CompositeQueryExpr>,
}

/// Which of the rows that a [`FixpointStatement`] makes are kept, and made more rows of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum FixpointRows {
    /// All of them.
    Every,
    /// Those that no row made before is the same as.
    Distinct,
    /// Those alone that came last, before no more came of them.
    Last,
}

/// A YIELD item: identifier [AS alias].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct YieldItem {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub name: String,
    pub alias: Option<String>,
}

impl std::fmt::Display for SetOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Union => write!(f, "UNION"),
            Self::UnionAll => write!(f, "UNION ALL"),
            Self::UnionDistinct => write!(f, "UNION DISTINCT"),
            Self::Except => write!(f, "EXCEPT"),
            Self::ExceptAll => write!(f, "EXCEPT ALL"),
            Self::ExceptDistinct => write!(f, "EXCEPT DISTINCT"),
            Self::Intersect => write!(f, "INTERSECT"),
            Self::IntersectAll => write!(f, "INTERSECT ALL"),
            Self::IntersectDistinct => write!(f, "INTERSECT DISTINCT"),
            Self::Otherwise => write!(f, "OTHERWISE"),
        }
    }
}

impl LinearQueryStatement {
    /// Create a linear query with no result statement.
    #[must_use]
    pub fn parts_only(parts: Vec<SimpleQueryStatement>) -> Self {
        Self {
            span: Span::DUMMY,
            at_schema: None,
            prefix_bindings: vec![],
            parts,
            result: None,
        }
    }
}

impl CompositeQueryExpr {
    /// Create a composite query from a single linear query (no set operations).
    #[must_use]
    pub fn single(linear: LinearQueryStatement) -> Self {
        Self {
            span: Span::DUMMY,
            left: linear,
            rest: vec![],
        }
    }
}
