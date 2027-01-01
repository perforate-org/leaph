use crate::token::Span;
use crate::types::EdgeDirection;

use super::catalog::ObjectName;
use super::expr::Expr;
use super::query::{Keyword, TypedPrefix};

// ════════════════════════════════════════════════════════════════════════════════
// §18 — Graph type definitions
// ════════════════════════════════════════════════════════════════════════════════

/// A graph type definition containing node and edge type definitions.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct GraphTypeDefinition {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub elements: Vec<GraphTypeElement>,
}

/// An element of a graph type definition.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GraphTypeElement {
    Node(NodeTypeDef),
    Edge(EdgeTypeDef),
}

/// A key label set for node or edge type definitions (GQL
/// `nodeTypeKeyLabelSet` / `edgeTypeKeyLabelSet`).
///
/// Represents the `LABEL(S) label1 & label2 & ...` phrase within a graph
/// type element definition.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct KeyLabelSet {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// Whether `LABEL` (false) or `LABELS` (true) keyword was used.
    pub label_keyword_plural: bool,
    pub labels: Vec<String>,
}

/// A node type definition.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct NodeTypeDef {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// Which keyword was used: NODE or VERTEX (GQL `nodeSynonym`).
    pub keyword: Keyword,
    pub name: Option<String>,
    pub alias: Option<String>,
    pub label_set: Option<KeyLabelSet>,
    pub properties: Vec<PropertyDef>,
}

/// An edge type definition.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct EdgeTypeDef {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// Which keyword was used: EDGE or RELATIONSHIP (GQL `edgeSynonym`).
    pub keyword: Keyword,
    pub name: Option<String>,
    pub direction: EdgeDirection,
    pub source: EdgeEndpoint,
    pub destination: EdgeEndpoint,
    pub label_set: Option<KeyLabelSet>,
    pub properties: Vec<PropertyDef>,
}

/// An endpoint reference in an edge type definition.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct EdgeEndpoint {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    /// The node type name or label this endpoint connects to.
    pub label: Option<String>,
    /// The node type reference name.
    pub type_name: Option<String>,
}

/// A property definition within a node or edge type.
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
pub struct PropertyDef {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub name: String,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub value_type: ValueType,
    pub not_null: bool,
    /// Gleaph's fixed-width storage modifier (`INLINE`): the value is kept beside the
    /// element in the graph's own storage rather than with its other properties. Allowed on
    /// node and edge properties; which types and how many a host stores inline is the host's.
    #[cfg(feature = "gleaph")]
    pub inline: bool,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub default_value: Option<Expr>,
}

/// A type whose values are texts among those that it has, in an order of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct Enumeration {
    name: String,
    labels: Vec<String>,
}

impl Enumeration {
    /// The one called `name` that has `labels`, the least of them first.
    #[must_use]
    pub const fn new(name: String, labels: Vec<String>) -> Self {
        Self { name, labels }
    }

    /// What it is called.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its labels, the least of them first.
    #[must_use]
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Whether `text` is one of them.
    #[must_use]
    pub fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|label| label == text)
    }
}

// ──── Value types (§18.9) ────

/// GQL value type covering all types defined in GQL §18.9.
///
/// This enum represents type declarations, not runtime values. It is used
/// in DDL (property definitions, CAST targets, etc.).
///
/// Variants with keyword synonyms carry a [`Keyword`] field that preserves
/// the original source spelling for formatting / round-tripping.  `Keyword`
/// always compares equal, so semantic `PartialEq` is unaffected.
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
pub enum ValueType {
    // — Boolean —
    /// BOOL / BOOLEAN
    Bool { keyword: Keyword },

    // — Character string types —
    /// STRING [( `max_length` )]
    String {
        min_length: Option<u64>,
        max_length: Option<u64>,
    },
    /// CHAR [( length )] / CHARACTER [( length )]
    Char {
        keyword: Keyword,
        length: Option<u64>,
    },
    /// VARCHAR [( `max_length` )] / CHARACTER VARYING [( `max_length` )]
    Varchar {
        keyword: Keyword,
        max_length: Option<u64>,
    },

    // — Byte string types —
    /// BYTES [( `max_length` )]
    Bytes { max_length: Option<u64> },
    /// BINARY [( length )]
    Binary { length: Option<u64> },
    /// VARBINARY [( `max_length` )] / BINARY VARYING [( `max_length` )]
    Varbinary {
        keyword: Keyword,
        max_length: Option<u64>,
    },
    /// One of the labels of an enumerated type, which ISO GQL does not have: the host declares it,
    /// so that GQL has no spelling of it.
    Enumerated(Box<Enumeration>),
    /// UUID, which ISO GQL does not have
    Uuid,
    /// INET, an address of the Internet in a network, which ISO GQL does not have
    Inet,
    /// CIDR, a network of the Internet, which ISO GQL does not have
    Cidr,
    /// JSON, a document, which ISO GQL does not have
    Json,
    /// TSVECTOR, what of a text is searched, which ISO GQL does not have
    TsVector,
    /// TSQUERY, what is searched for in one, which ISO GQL does not have
    TsQuery,
    /// VECTOR [( `dimensions` )], floats of 32 bits that something is near by, which ISO GQL does not
    /// have
    Vector { dimensions: Option<u64> },

    // — Exact numeric types (signed binary) —
    /// INT8 / INTEGER8 / TINYINT / SIGNED INTEGER8 / ...
    Int8 { keyword: Keyword },
    /// INT16 / INTEGER16 / SMALLINT / SMALL INTEGER / SIGNED ... / ...
    Int16 { keyword: Keyword },
    /// INT32 / INT / INTEGER / INT32 / INTEGER32 / SIGNED ... / ...
    Int32 { keyword: Keyword },
    /// INT64 / INTEGER64 / BIGINT / BIG INTEGER / SIGNED ... / ...
    Int64 { keyword: Keyword },
    /// INT(precision) / INTEGER(precision) / SIGNED INT(p) / ...
    IntPrecision { keyword: Keyword, precision: u64 },
    /// INT128 / INTEGER128 / SIGNED INTEGER128 / ...
    Int128 { keyword: Keyword },
    /// INT256 / INTEGER256 / SIGNED INTEGER256 / ...
    Int256 { keyword: Keyword },

    // — Exact numeric types (unsigned binary) —
    /// UINT8 / UNSIGNED INTEGER8 / ...
    Uint8 { keyword: Keyword },
    /// UINT16 / USMALLINT / UNSIGNED SMALLINT / ...
    Uint16 { keyword: Keyword },
    /// UINT32 / UINT / UNSIGNED INT / UNSIGNED INTEGER / ...
    Uint32 { keyword: Keyword },
    /// UINT64 / UBIGINT / UNSIGNED BIGINT / ...
    Uint64 { keyword: Keyword },
    /// UINT(precision) / UNSIGNED INT(p) / UNSIGNED INTEGER(p) / ...
    UintPrecision { keyword: Keyword, precision: u64 },
    /// UINT128 / UNSIGNED INTEGER128 / ...
    Uint128 { keyword: Keyword },
    /// UINT256 / UNSIGNED INTEGER256 / ...
    Uint256 { keyword: Keyword },

    // — Approximate numeric types —
    /// FLOAT16 / HALF
    Float16 { keyword: Keyword },
    /// FLOAT32 / FLOAT / REAL
    Float32 { keyword: Keyword },
    /// `FLOAT64 / DOUBLE [PRECISION]`
    Float64 { keyword: Keyword },
    /// FLOAT128
    Float128,
    /// FLOAT256
    Float256,
    /// FLOAT( precision [, scale ] )
    FloatPrecision { precision: u64, scale: Option<u64> },

    // — Decimal types —
    /// DECIMAL [( precision [, scale ] )] / DEC / NUMERIC
    Decimal {
        keyword: Keyword,
        precision: Option<u64>,
        scale: Option<u64>,
    },

    // — Date/Time types —
    /// DATE
    Date,
    /// TIME — UTC time without timezone info
    Time,
    /// LOCAL TIME / TIME WITHOUT TIME ZONE / `LOCAL_TIME`
    LocalTime {
        keyword: Keyword,
        /// How many digits of a second values are rounded to, if it says.
        precision: Option<u8>,
    },
    /// ZONED TIME / TIME WITH TIME ZONE / `ZONED_TIME`
    ZonedTime {
        keyword: Keyword,
        /// How many digits of a second values are rounded to, if it says.
        precision: Option<u8>,
    },
    /// DATETIME
    DateTime,
    /// LOCAL DATETIME / LOCAL TIMESTAMP / TIMESTAMP WITHOUT TIME ZONE /
    /// `LOCAL_DATETIME` / `LOCAL_TIMESTAMP`
    LocalDateTime {
        keyword: Keyword,
        /// How many digits of a second values are rounded to, if it says.
        precision: Option<u8>,
    },
    /// ZONED DATETIME / TIMESTAMP WITH TIME ZONE / `ZONED_DATETIME`
    ZonedDateTime {
        keyword: Keyword,
        /// How many digits of a second values are rounded to, if it says.
        precision: Option<u8>,
    },
    /// bare TIMESTAMP (no WITH/WITHOUT qualifier; those go through
    /// `ZonedDateTime` / `LocalDateTime` respectively)
    Timestamp,

    // — Duration types —
    /// DURATION — general duration
    Duration,
    /// DURATION YEAR TO MONTH
    DurationYearToMonth,
    /// DURATION DAY TO SECOND
    DurationDayToSecond,

    // — Constructed types —
    /// LIST / ARRAY ( `element_type` ) [( `max_length` )]
    List {
        keyword: Keyword,
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        element_type: Box<ValueType>,
        max_length: Option<u64>,
    },
    /// PATH
    Path,
    /// `[RECORD] { fields... }`
    Record {
        record_keyword: bool,
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        fields: Vec<RecordFieldType>,
    },

    // — Dynamic union types —
    /// ANY
    Any,
    /// ANY VALUE
    AnyValue,
    /// ANY PROPERTY VALUE
    AnyPropertyValue,
    /// NOTHING (the empty type — no value inhabits it)
    Nothing,
    /// NULL type
    Null,

    // — Reference types —
    /// `GRAPH / PROPERTY GRAPH / ANY [PROPERTY] GRAPH`
    GraphRef { keyword: Keyword },
    /// NODE / VERTEX / ANY NODE / ANY VERTEX (optionally typed)
    NodeRef {
        keyword: Keyword,
        label: Option<String>,
    },
    /// EDGE / RELATIONSHIP / ANY EDGE / ANY RELATIONSHIP (optionally typed)
    EdgeRef {
        keyword: Keyword,
        label: Option<String>,
    },
    /// BINDING TABLE reference, optionally with field type specification.
    BindingTableRef {
        fields: Option<Vec<RecordFieldType>>,
    },

    // — Closed dynamic union —
    /// Union of multiple value types
    ClosedDynamicUnion(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Vec<ValueType>),

    // — Host extension type —
    /// Host-defined scalar/type name accepted by parser and resolved by host runtime.
    ExtensionType { name: ObjectName },

    // — NOT NULL wrapper —
    /// A value type with a NOT NULL constraint.
    NotNull(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Box<ValueType>),
}

/// A field in a RECORD type definition.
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
pub struct RecordFieldType {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub name: String,
    /// How the type was introduced (`::`, `TYPED`, or none).
    pub typed_prefix: TypedPrefix,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub value_type: ValueType,
}

// ──── Graph type changes (Gleaph extension) ────

/// `ALTER GRAPH TYPE <name> <alteration> [, <alteration>]...`, or `ALTER GRAPH <name> …` for the
/// type a graph has of its own: changes a graph type in place, one difference at a time, instead
/// of replacing it whole. A Gleaph extension: ISO GQL has no statement that changes a graph type.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct AlterGraphTypeStatement {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub target: AlteredType,
    /// The changes, applied in order. Parsed text has at least one; a statement built by a front
    /// end (SQL `CREATE TABLE IF NOT EXISTS` of a declared table) may have none.
    pub alterations: Vec<GraphTypeAlteration>,
}

/// Which graph type an `ALTER` changes.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum AlteredType {
    /// `ALTER GRAPH TYPE <name>`: a named type, and every graph bound to it.
    Named(ObjectName),
    /// `ALTER GRAPH <name>`: the type the graph has of its own. A graph with no type gets one; a
    /// graph bound to a named type is refused, since other graphs may share that type.
    OfGraph(ObjectName),
}

#[cfg(feature = "gleaph")]
impl AlteredType {
    /// The type or graph name.
    #[must_use]
    pub const fn name(&self) -> &ObjectName {
        match self {
            Self::Named(name) | Self::OfGraph(name) => name,
        }
    }
}

/// One change to a graph type.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum GraphTypeAlteration {
    /// `ADD <graph type element>`: a new node or edge type.
    AddElement(GraphTypeElement),
    /// `DROP NODE TYPE <name>` or `DROP EDGE TYPE <name>`.
    DropElement(ElementTypeRef),
    /// `ALTER NODE|EDGE TYPE <name> ADD PROPERTY <property definition>`.
    AddProperty {
        element: ElementTypeRef,
        property: PropertyDef,
    },
    /// `ALTER NODE|EDGE TYPE <name> DROP PROPERTY <property name>`.
    DropProperty {
        element: ElementTypeRef,
        property: String,
    },
    /// `ALTER NODE|EDGE TYPE <name> ALTER PROPERTY <property name> <change>`.
    AlterProperty {
        element: ElementTypeRef,
        property: String,
        change: PropertyChange,
    },
}

/// The node or edge type an alteration names: `NODE TYPE <name>` or `EDGE TYPE <name>`. The name
/// is a type name or alias, or else a key label, which names every type of that kind whose only
/// key label it is (an edge label that connects several pairs of node types has one edge type per
/// pair).
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct ElementTypeRef {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub kind: ElementKind,
    pub name: String,
}

/// Whether a graph type element is a node type or an edge type.
#[cfg(feature = "gleaph")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum ElementKind {
    Node,
    Edge,
}

/// A change to one declared property.
#[cfg(feature = "gleaph")]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum PropertyChange {
    /// `SET DEFAULT <expression>`
    SetDefault(Expr),
    /// `DROP DEFAULT`
    DropDefault,
    /// `SET NOT NULL`
    SetNotNull,
    /// `DROP NOT NULL`
    DropNotNull,
    /// `SET TYPE <value type>`
    SetType(ValueType),
}
