use crate::Value;
use crate::token::Span;
use crate::types::LabelExpr;
#[cfg(feature = "cypher")]
use core::ops::RangeInclusive;

use super::catalog::ObjectName;
use super::graph_type::ValueType;
use super::pattern::{GraphPattern, NodePattern, PathPattern};
use super::query::{CompositeQueryExpr, Keyword, LetBinding, OrderByClause};

// ════════════════════════════════════════════════════════════════════════════════
// §19-20 — Expressions
// ════════════════════════════════════════════════════════════════════════════════

/// A GQL expression with source location.
///
/// Wraps an [`ExprKind`] variant with its [`Span`] in the source text.
/// `PartialEq` intentionally ignores the span so that semantic equality
/// comparisons (including tests) are unaffected by source positions.
#[derive(Clone, Debug)]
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
pub struct Expr {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
    pub kind: ExprKind,
}

impl PartialEq for Expr {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl Expr {
    /// Convenience constructor with a dummy span (for tests and synthetic nodes).
    #[must_use]
    pub fn new(kind: ExprKind) -> Self {
        Self {
            span: Span::DUMMY,
            kind,
        }
    }

    /// The name of a result column that holds this expression and is given none by `AS`: `v` for
    /// a variable, `v.p` for a property and `expr` for anything else.
    #[must_use]
    pub fn column_name(&self) -> String {
        self.own_column_name()
            .unwrap_or_else(|| Self::UNNAMED_COLUMN.to_owned())
    }

    /// The name of a result column whose expression gives it none. No later statement can refer to
    /// the column by it.
    pub(crate) const UNNAMED_COLUMN: &str = "expr";

    /// The name that this expression gives a result column, where it gives one.
    pub(crate) fn own_column_name(&self) -> Option<String> {
        match &self.kind {
            ExprKind::Variable(name) => Some(name.clone()),
            ExprKind::PropertyAccess { expr, property } => {
                Some(format!("{}.{property}", expr.column_name()))
            }
            _ => None,
        }
    }
}

/// How many elements of a list must satisfy a [`ExprKind::ListPredicate`] (Cypher extension).
#[cfg(feature = "cypher")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum ListQuantifier {
    /// `all(…)`: every element.
    All,
    /// `any(…)`: at least one element.
    Any,
    /// `none(…)`: no element.
    None,
    /// `single(…)`: exactly one element.
    Single,
}

#[cfg(feature = "cypher")]
impl ListQuantifier {
    /// The quantifier a function name spells (`all`, `any`, `none`, `single`, any case).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [
            ("all", Self::All),
            ("any", Self::Any),
            ("none", Self::None),
            ("single", Self::Single),
        ]
        .into_iter()
        .find_map(|(spelled, quantifier)| name.eq_ignore_ascii_case(spelled).then_some(quantifier))
    }

    /// The function name, lower case.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
            Self::None => "none",
            Self::Single => "single",
        }
    }
}

/// A function taken from Cypher (Cypher extension), named by a [`ExprKind::FunctionCall`]. The host
/// evaluates it; leaph checks its argument count.
#[cfg(feature = "cypher")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CypherFunction {
    /// `replace(original, search, replacement)`: every `search` in `original` replaced.
    Replace,
    /// `split(original, delimiter)`: the parts of `original` between delimiters.
    Split,
    /// `substring(original, start [, length])`: characters from `start`, counted from 0.
    Substring,
    /// `reverse(string_or_list)`: characters or elements in reverse order.
    Reverse,
    /// `keys(element_or_record)`: the property or field names.
    Keys,
    /// `properties(element_or_record)`: the properties as a record.
    Properties,
    /// `range(start, end [, step])`: the integers from `start` to `end` inclusive.
    Range,
    /// `head(list)`: the first element, or null.
    Head,
    /// `last(list)`: the last element, or null.
    Last,
    /// `tail(list)`: every element but the first.
    Tail,
    /// `isEmpty(string_or_list_or_record)`: whether nothing is in it.
    IsEmpty,
    /// `toBoolean(value)`: the truth value it says, or null.
    ToBoolean,
    /// `toFloat(value)`: the floating-point number it says, or null.
    ToFloat,
    /// `toInteger(value)`: the integer it says, without a fraction, or null.
    ToInteger,
    /// `toString(value)`: the text of it.
    ToString,
    /// `sign(number)`: -1, 0 or 1 for a number below, at or above 0.
    Sign,
    /// `date.truncate(unit [, when [, fields]])`: the first day of the `unit` that `when` is in.
    TruncateDate,
    /// `datetime.truncate(unit [, when [, fields]])`: when the `unit` that `when` is in began.
    TruncateDatetime,
    /// `localdatetime.truncate(unit [, when [, fields]])`: the same without a zone.
    TruncateLocalDatetime,
    /// `time.truncate(unit [, when [, fields]])`: the same of a time of day.
    TruncateTime,
    /// `localtime.truncate(unit [, when [, fields]])`: the same of a time of day without a zone.
    TruncateLocalTime,
    /// `datetime.fromepoch(seconds, nanoseconds)`: the moment so long after 1970 began.
    FromEpoch,
    /// `datetime.fromepochmillis(milliseconds)`: the same.
    FromEpochMillis,
    /// `duration.between(from, to)`: how long it is in months, and the rest in days and less.
    Between,
    /// `duration.inMonths(from, to)`: how many whole months it is.
    InMonths,
    /// `duration.inDays(from, to)`: how many whole days it is.
    InDays,
    /// `duration.inSeconds(from, to)`: how many days, hours, minutes and seconds it is.
    InSeconds,
}

#[cfg(feature = "cypher")]
impl CypherFunction {
    const ALL: [Self; 27] = [
        Self::Replace,
        Self::Split,
        Self::Substring,
        Self::Reverse,
        Self::Keys,
        Self::Properties,
        Self::Range,
        Self::Head,
        Self::Last,
        Self::Tail,
        Self::IsEmpty,
        Self::ToBoolean,
        Self::ToFloat,
        Self::ToInteger,
        Self::ToString,
        Self::Sign,
        Self::TruncateDate,
        Self::TruncateDatetime,
        Self::TruncateLocalDatetime,
        Self::TruncateTime,
        Self::TruncateLocalTime,
        Self::FromEpoch,
        Self::FromEpochMillis,
        Self::Between,
        Self::InMonths,
        Self::InDays,
        Self::InSeconds,
    ];

    /// The function a name spells (any case), with its namespace if it has one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|function| name.eq_ignore_ascii_case(function.name()))
    }

    /// The function a call names, without `DISTINCT`.
    #[must_use]
    pub fn of_call(name: &ObjectName, distinct: bool) -> Option<Self> {
        match (name.parts.as_slice(), distinct) {
            ([single], false) => Self::from_name(single),
            ([space, own], false) => Self::from_name(&format!("{space}.{own}")),
            _ => None,
        }
    }

    /// The function name as Cypher writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Split => "split",
            Self::Substring => "substring",
            Self::Reverse => "reverse",
            Self::Keys => "keys",
            Self::Properties => "properties",
            Self::Range => "range",
            Self::Head => "head",
            Self::Last => "last",
            Self::Tail => "tail",
            Self::IsEmpty => "isEmpty",
            Self::ToBoolean => "toBoolean",
            Self::ToFloat => "toFloat",
            Self::ToInteger => "toInteger",
            Self::ToString => "toString",
            Self::Sign => "sign",
            Self::TruncateDate => "date.truncate",
            Self::TruncateDatetime => "datetime.truncate",
            Self::TruncateLocalDatetime => "localdatetime.truncate",
            Self::TruncateTime => "time.truncate",
            Self::TruncateLocalTime => "localtime.truncate",
            Self::FromEpoch => "datetime.fromepoch",
            Self::FromEpochMillis => "datetime.fromepochmillis",
            Self::Between => "duration.between",
            Self::InMonths => "duration.inMonths",
            Self::InDays => "duration.inDays",
            Self::InSeconds => "duration.inSeconds",
        }
    }

    /// The fewest and the most arguments the function takes.
    #[must_use]
    pub const fn arity(self) -> RangeInclusive<usize> {
        match self {
            Self::Reverse
            | Self::Keys
            | Self::Properties
            | Self::Head
            | Self::Last
            | Self::Tail
            | Self::IsEmpty
            | Self::ToBoolean
            | Self::ToFloat
            | Self::ToInteger
            | Self::ToString
            | Self::Sign
            | Self::FromEpochMillis => 1..=1,
            Self::TruncateDate
            | Self::TruncateDatetime
            | Self::TruncateLocalDatetime
            | Self::TruncateTime
            | Self::TruncateLocalTime => 1..=3,
            Self::Split
            | Self::FromEpoch
            | Self::Between
            | Self::InMonths
            | Self::InDays
            | Self::InSeconds => 2..=2,
            Self::Substring | Self::Range => 2..=3,
            Self::Replace => 3..=3,
        }
    }
}

/// A GQL expression covering all expression forms from §19–§20.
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
pub enum ExprKind {
    // ── Parenthesized ──
    /// A parenthesized expression: `(expr)`
    Paren(Box<Expr>),

    // ── Literals & References ──
    /// A literal value (number, string, boolean, null, etc.).
    Literal(Value),
    /// A variable reference.
    Variable(String),
    /// A parameter reference (e.g., `$param` or `$$`).
    Parameter(String),

    // ── Property access ──
    /// Property access: `expr.property`
    PropertyAccess { expr: Box<Expr>, property: String },

    // ── Arithmetic (§20.3) ──
    /// Binary arithmetic operator.
    BinaryOp {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
    },
    /// Unary operator (negation, positive).
    UnaryOp { op: UnaryOp, expr: Box<Expr> },

    // ── Logical operators (§20.6) ──
    /// Logical AND.
    And(Box<Expr>, Box<Expr>),
    /// Logical OR.
    Or(Box<Expr>, Box<Expr>),
    /// Logical NOT.
    Not(Box<Expr>),
    /// Logical XOR.
    Xor(Box<Expr>, Box<Expr>),

    // ── Comparison (§20.7) ──
    /// Comparison operation.
    Compare {
        left: Box<Expr>,
        op: CmpOp,
        right: Box<Expr>,
    },

    // ── Null predicates (§20.8) ──
    /// IS NULL
    IsNull(Box<Expr>),
    /// IS NOT NULL
    IsNotNull(Box<Expr>),

    // ── IN predicate — dialect extension (not in GQL) ──
    /// expr IN (list-of-exprs) / expr IN [list-of-exprs].
    ///
    /// Produced by the `sql-compat` paren form and the `cypher` list/paren forms;
    /// the AST variant itself is dialect-independent so type checking, planning,
    /// and execution stay feature-combination independent.
    InList {
        expr: Box<Expr>,
        list: Vec<Expr>,
        negated: bool,
    },

    // ── String predicates (§20.10) ──
    /// String predicate: STARTS WITH, ENDS WITH, CONTAINS, LIKE, ILIKE.
    /// `escape` carries the optional SQL `ESCAPE <char>` clause (LIKE/ILIKE
    /// only; the parser never produces it for other kinds): `None` selects
    /// the default backslash escape, `Some(expr)` must evaluate to a
    /// single-character Text at execution (NULL yields UNKNOWN, anything
    /// else fails closed). A `$param` escape stays residual-only — prefix
    /// fusion requires a Text-literal escape.
    StringPredicate {
        expr: Box<Expr>,
        kind: StringPredicateKind,
        pattern: Box<Expr>,
        negated: bool,
        escape: Option<Box<Expr>>,
    },

    // ── Normalization predicate (§20.11) ──
    /// `IS [NOT] <normal-form> NORMALIZED`
    IsNormalized {
        expr: Box<Expr>,
        form: NormalForm,
        negated: bool,
    },

    // ── Truth-value test (§20.12) ──
    /// `IS [NOT] TRUE / FALSE / UNKNOWN`
    IsTruth {
        expr: Box<Expr>,
        value: TruthValue,
        negated: bool,
    },

    // ── Graph predicates (§20.13) ──
    /// `IS LABELED <label-expr>`
    IsLabeled {
        expr: Box<Expr>,
        label: LabelExpr,
        negated: bool,
    },
    /// `IS [NOT] SOURCE OF <edge-expr>`
    IsSourceOf {
        node: Box<Expr>,
        edge: Box<Expr>,
        negated: bool,
    },
    /// `IS [NOT] DESTINATION OF <edge-expr>`
    IsDestOf {
        node: Box<Expr>,
        edge: Box<Expr>,
        negated: bool,
    },
    /// `IS [NOT] TYPED <value-type>`
    IsTyped {
        expr: Box<Expr>,
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))]
        target: ValueType,
        negated: bool,
    },
    /// IS DIRECTED
    IsDirected { expr: Box<Expr>, negated: bool },
    /// `ALL_DIFFERENT`( expr1, expr2, ... )
    AllDifferent(Vec<Expr>),
    /// SAME( expr1, expr2, ... )
    Same(Vec<Expr>),
    /// `PROPERTY_EXISTS`( expr, property )
    PropertyExists { expr: Box<Expr>, property: String },

    // ── Existential subquery (§20.14) ──
    /// `EXISTS { <subquery> }`
    ExistsSubquery(
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Box<CompositeQueryExpr>,
    ),
    /// `EXISTS { <pattern> }`
    ExistsPattern(#[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Box<GraphPattern>),

    // ── Value subquery (§20.15) ──
    /// `VALUE { <subquery> }`
    ValueSubquery(
        #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(omit_bounds))] Box<CompositeQueryExpr>,
    ),

    // ── Let expression ──
    /// `LET <bindings> IN <expr>`
    LetIn {
        bindings: Vec<LetBinding>,
        expr: Box<Expr>,
    },

    // ── String concatenation (§20.16) ──
    /// String concatenation: expr || expr
    Concat(Box<Expr>, Box<Expr>),

    // ── CAST (§20.17) ──
    /// CAST( expr AS `value_type` )
    Cast { expr: Box<Expr>, target: ValueType },

    // ── Function call (§20.18) ──
    /// A named function call: name( args... )
    FunctionCall {
        name: ObjectName,
        args: Vec<Expr>,
        distinct: bool,
    },

    // ── Aggregate functions (§20.19) ──
    /// An aggregate function call.
    Aggregate {
        func: AggregateFunc,
        expr: Option<Box<Expr>>,
        /// Second argument for binary set functions (`PERCENTILE_CONT/DISC`).
        expr2: Option<Box<Expr>>,
        distinct: bool,
        order_by: Option<OrderByClause>,
        filter: Option<Box<Expr>>,
    },

    // ── CASE expression (§20.20) ──
    /// Simple CASE: CASE expr WHEN val THEN result ... [ELSE default] END
    CaseSimple {
        operand: Box<Expr>,
        when_clauses: Vec<WhenClause>,
        else_clause: Option<Box<Expr>>,
    },
    /// Searched CASE: CASE WHEN cond THEN result ... [ELSE default] END
    CaseSearched {
        when_clauses: Vec<WhenClause>,
        else_clause: Option<Box<Expr>>,
    },

    // ── COALESCE / NULLIF (§20.21) ──
    /// COALESCE( expr, expr, ... )
    Coalesce(Vec<Expr>),
    /// NULLIF( expr, expr )
    NullIf(Box<Expr>, Box<Expr>),

    // ── Constructed values (§20.22) ──
    /// List literal: [ expr, expr, ... ]
    ListLiteral(Vec<Expr>),
    /// Keyworded list constructor: LIST[ expr, ... ] or ARRAY[ expr, ... ]
    ListConstructor { keyword: Keyword, items: Vec<Expr> },
    /// List element access: `expr[index]` (Cypher extension)
    #[cfg(feature = "cypher")]
    ListIndex { list: Box<Expr>, index: Box<Expr> },
    /// List slice: expr[from..to] (Cypher extension)
    #[cfg(feature = "cypher")]
    ListSlice {
        list: Box<Expr>,
        from: Option<Box<Expr>>,
        to: Option<Box<Expr>>,
    },
    /// List comprehension: `[x IN list WHERE filter | project]` (Cypher extension). `variable`
    /// is bound to each element of `list` in `filter` and `project` only.
    #[cfg(feature = "cypher")]
    ListComprehension {
        variable: String,
        list: Box<Expr>,
        filter: Option<Box<Expr>>,
        project: Option<Box<Expr>>,
    },
    /// List predicate: `all|any|none|single(x IN list WHERE predicate)` (Cypher extension).
    /// `variable` is bound to each element of `list` in `predicate` only.
    #[cfg(feature = "cypher")]
    ListPredicate {
        quantifier: ListQuantifier,
        variable: String,
        list: Box<Expr>,
        predicate: Box<Expr>,
    },
    /// `reduce(accumulator = init, variable IN list | step)` (Cypher extension): `step` runs once
    /// per element with `accumulator` bound to the value so far and `variable` to the element;
    /// both are bound in `step` only.
    #[cfg(feature = "cypher")]
    Reduce {
        accumulator: String,
        init: Box<Expr>,
        variable: String,
        list: Box<Expr>,
        step: Box<Expr>,
    },
    /// `iterate(variable = init WHILE condition | step)` (extension): `variable` is `init` at first,
    /// and what `step` comes to for as long as `condition` is true of it. Both read it, and nothing
    /// else does; the whole is what it is at last.
    Iterate {
        variable: String,
        init: Box<Expr>,
        condition: Box<Expr>,
        step: Box<Expr>,
    },
    /// Record literal: { key: value, ... }
    RecordLiteral(Vec<(String, Expr)>),
    /// Keyworded record constructor: RECORD { key: value, ... }
    RecordConstructor(Vec<(String, Expr)>),
    /// PATH constructor (construct a path from elements).
    PathConstructor { elements: Vec<Expr> },
    /// `PATH_LENGTH`( path-expr )
    PathLength(Box<Expr>),

    // ── Session/datetime functions (§20.23) ──
    /// `SESSION_USER`
    SessionUser,
    /// `CURRENT_DATE`
    CurrentDate,
    /// `CURRENT_TIME`
    CurrentTime,
    /// `CURRENT_TIMESTAMP`
    CurrentTimestamp,
    /// `LOCAL_TIME`
    CurrentLocalTime,
    /// `LOCAL_TIMESTAMP` / `LOCAL_DATETIME`
    CurrentLocalTimestamp,

    // ── Element ID (§20.24) ──
    /// `ELEMENT_ID`( expr )
    ElementId(Box<Expr>),

    // ── Datetime constructors (§20.25) ──
    /// DATE 'string' — §20.25 dateLiteral
    DateLiteral(Vec<Expr>),
    /// DATE( args... ) — §20.25 dateFunction
    DateFunction(Vec<Expr>),
    /// TIME 'string' — §20.25 timeLiteral (not a function; no parens form)
    TimeLiteral(Vec<Expr>),
    /// TIME( args... ) — alias for `LOCAL_TIME`(...)
    TimeFunction(Vec<Expr>),
    /// DATETIME 'string' — §20.25 datetimeLiteral
    DatetimeLiteral(Vec<Expr>),
    /// TIMESTAMP 'string' — §20.25 datetimeLiteral
    TimestampLiteral(Vec<Expr>),
    /// `ZONED_TIME`( args... ) — §20.25 timeFunction
    ZonedTimeFunction(Vec<Expr>),
    /// `ZONED_DATETIME`( args... ) — §20.25 datetimeFunction
    ZonedDatetimeFunction(Vec<Expr>),
    /// `LOCAL_TIME`( args... ) — §20.25 localtimeFunction
    LocalTimeFunction(Vec<Expr>),
    /// `LOCAL_DATETIME`( args... ) — §20.25 localdatetimeFunction
    LocalDatetimeFunction(Vec<Expr>),
    /// DURATION 'string' — §20.25 durationLiteral
    DurationLiteral(Vec<Expr>),
    /// DURATION( args... ) — §20.25 durationFunction
    DurationFunction(Vec<Expr>),
    /// `DURATION_BETWEEN`( expr, expr )
    DurationBetween {
        left: Box<Expr>,
        right: Box<Expr>,
        qualifier: Option<DurationQualifier>,
    },

    // ── String functions (§20.26) ──
    /// NORMALIZE( expr, form )
    Normalize { expr: Box<Expr>, form: NormalForm },
    /// `TRIM( [spec] [char FROM] expr )` — string trim
    Trim {
        spec: Option<TrimSpec>,
        trim_char: Option<Box<Expr>>,
        expr: Box<Expr>,
    },
    /// TRIM( listExpr, numericExpr ) — list trim (trimListFunction)
    TrimList { list: Box<Expr>, count: Box<Expr> },
    /// UPPER( expr )
    Upper(Box<Expr>),
    /// LOWER( expr )
    Lower(Box<Expr>),
    /// LEFT( expr, n )
    Left(Box<Expr>, Box<Expr>),
    /// RIGHT( expr, n )
    Right(Box<Expr>, Box<Expr>),
    /// FOLD / BTRIM / LTRIM / RTRIM
    FoldString {
        kind: StringFoldKind,
        expr: Box<Expr>,
        chars: Option<Box<Expr>>,
    },

    // ── Length functions (§20.27) ──
    /// `CHAR_LENGTH`( expr ) / `CHARACTER_LENGTH`( expr )
    CharLength { keyword: Keyword, expr: Box<Expr> },
    /// `BYTE_LENGTH`( expr ) / `OCTET_LENGTH`( expr )
    ByteLength { keyword: Keyword, expr: Box<Expr> },
    /// CARDINALITY( expr ) / SIZE( expr )
    Cardinality { keyword: Keyword, expr: Box<Expr> },

    // ── Numeric functions (§20.28) ──
    /// ABS( expr )
    Abs(Box<Expr>),
    /// MOD( expr, expr )
    Mod(Box<Expr>, Box<Expr>),
    /// FLOOR( expr )
    Floor(Box<Expr>),
    /// CEIL / CEILING( expr )
    Ceil(Box<Expr>),
    /// SQRT( expr )
    Sqrt(Box<Expr>),
    /// EXP( expr )
    Exp(Box<Expr>),
    /// LN( expr )
    Ln(Box<Expr>),
    /// LOG( base, expr )
    Log(Box<Expr>, Box<Expr>),
    /// LOG10( expr )
    Log10(Box<Expr>),
    /// POWER( base, exponent )
    Power(Box<Expr>, Box<Expr>),
    /// SIN( expr )
    Sin(Box<Expr>),
    /// COS( expr )
    Cos(Box<Expr>),
    /// TAN( expr )
    Tan(Box<Expr>),
    /// ASIN( expr )
    Asin(Box<Expr>),
    /// ACOS( expr )
    Acos(Box<Expr>),
    /// ATAN( expr )
    Atan(Box<Expr>),
    // ── SQL-compat functions (not in GQL) ──
    /// ATAN2( y, x )
    #[cfg(feature = "sql-compat")]
    Atan2(Box<Expr>, Box<Expr>),
    /// SIGN( expr )
    #[cfg(feature = "sql-compat")]
    Sign(Box<Expr>),
    /// TRUNCATE / TRUNC( expr [, places] )
    #[cfg(feature = "sql-compat")]
    Truncate {
        expr: Box<Expr>,
        places: Option<Box<Expr>>,
    },
    /// ROUND( expr [, places] )
    #[cfg(feature = "sql-compat")]
    Round {
        expr: Box<Expr>,
        places: Option<Box<Expr>>,
    },
    /// DEGREES( expr )
    Degrees(Box<Expr>),
    /// RADIANS( expr )
    Radians(Box<Expr>),
    /// COT( expr )
    Cot(Box<Expr>),
    /// SINH( expr )
    Sinh(Box<Expr>),
    /// COSH( expr )
    Cosh(Box<Expr>),
    /// TANH( expr )
    Tanh(Box<Expr>),

    // ── Path/graph element functions (§20.29) ──
    /// ELEMENTS( path-expr ) — decompose a path into a list of elements.
    Elements(Box<Expr>),

    // ── Cypher-compat functions (not in GQL) ──
    /// NODES( path-expr ) — extract all nodes from a path.
    #[cfg(feature = "cypher")]
    Nodes(Box<Expr>),
    /// EDGES( path-expr ) — extract all edges from a path.
    #[cfg(feature = "cypher")]
    Edges(Box<Expr>),
    /// LABELS( node-or-edge-expr )
    #[cfg(feature = "cypher")]
    Labels(Box<Expr>),
    /// LABEL( node-or-edge-expr ) — single-label variant
    #[cfg(feature = "cypher")]
    Label(Box<Expr>),
    /// SOURCE( edge-expr )
    #[cfg(feature = "cypher")]
    Source(Box<Expr>),
    /// DESTINATION( edge-expr )
    #[cfg(feature = "cypher")]
    Destination(Box<Expr>),
}

// ──── Binary operators ──

/// Arithmetic binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
}

// ──── Unary operators ──

/// Unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum UnaryOp {
    /// Unary negation `-`
    Neg,
    /// Unary positive `+`
    Pos,
}

// ──── Comparison operators ──

/// Comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

// ──── String predicate kinds ──

/// The kind of string predicate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    all(feature = "ast-rkyv-no-span", feature = "cypher"),
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum StringPredicateKind {
    /// STARTS WITH (cypher extension)
    #[cfg(feature = "cypher")]
    StartsWith,
    /// ENDS WITH (cypher extension)
    #[cfg(feature = "cypher")]
    EndsWith,
    #[cfg(feature = "cypher")]
    Contains,
    #[cfg(feature = "cypher")]
    ILike,
    /// LIKE with SQL wildcard semantics (SQL-compat dialect extension,
    /// case-sensitive; ILIKE is its case-insensitive counterpart).
    #[cfg(feature = "cypher")]
    Like,
}

/// When `cypher` is disabled, [`StringPredicateKind`] is an empty enum; rkyv cannot derive
/// `Archive` for it, so we archive it as `()` and reject deserialization (the AST variant is
/// unreachable at runtime).
#[cfg(all(feature = "ast-rkyv-no-span", not(feature = "cypher")))]
impl rkyv::Archive for StringPredicateKind {
    type Archived = ();
    type Resolver = ();

    fn resolve(&self, (): Self::Resolver, _: rkyv::Place<Self::Archived>) {
        match *self {}
    }
}

#[cfg(all(feature = "ast-rkyv-no-span", not(feature = "cypher")))]
impl<S: rkyv::rancor::Fallible + ?Sized> rkyv::Serialize<S> for StringPredicateKind {
    fn serialize(&self, _: &mut S) -> Result<Self::Resolver, S::Error> {
        match *self {}
    }
}

#[cfg(all(feature = "ast-rkyv-no-span", not(feature = "cypher")))]
#[derive(Debug)]
struct StringPredicateKindDeserializeError;

#[cfg(all(feature = "ast-rkyv-no-span", not(feature = "cypher")))]
impl std::fmt::Display for StringPredicateKindDeserializeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "cannot deserialize StringPredicateKind without cypher feature"
        )
    }
}

#[cfg(all(feature = "ast-rkyv-no-span", not(feature = "cypher")))]
impl std::error::Error for StringPredicateKindDeserializeError {}

#[cfg(all(feature = "ast-rkyv-no-span", not(feature = "cypher")))]
impl<D: rkyv::rancor::Fallible + ?Sized> rkyv::Deserialize<StringPredicateKind, D> for ()
where
    D::Error: rkyv::rancor::Source,
{
    fn deserialize(&self, _: &mut D) -> Result<StringPredicateKind, D::Error> {
        rkyv::rancor::fail!(StringPredicateKindDeserializeError);
    }
}

// ──── Truth values ──

/// Truth value for IS TRUE / IS FALSE / IS UNKNOWN tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum TruthValue {
    True,
    False,
    Unknown,
}

/// Qualifier on a duration expression such as `YEAR TO MONTH`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum DurationQualifier {
    YearToMonth,
    DayToSecond,
}

// ──── Normal form ──

/// Unicode normalization form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum NormalForm {
    NFC,
    NFD,
    NFKC,
    NFKD,
}

// ──── Trim specification ──

/// Trim direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum TrimSpec {
    Leading,
    Trailing,
    Both,
}

// ──── String fold kind ──

/// String fold/trim variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum StringFoldKind {
    BTrim,
    LTrim,
    RTrim,
}

// ──── Aggregate functions ──

/// Aggregate function identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum AggregateFunc {
    Count,
    CountStar,
    Sum,
    Avg,
    Min,
    Max,
    Collect,
    StddevSamp,
    StddevPop,
    PercentileCont,
    PercentileDisc,
    /// The square of [`Self::StddevSamp`]. ISO GQL has none of these and the
    /// next, which are as in SQL.
    VarSamp,
    /// The square of [`Self::StddevPop`].
    VarPop,
    /// The bits that all integers have.
    BitAnd,
    /// The bits that any of the integers has.
    BitOr,
    /// The bits that an odd number of the integers has.
    BitXor,
    /// What is told of pairs of numbers.
    OfPairs(PairFunc),
}

/// What an aggregate tells of pairs of numbers, `(y, x)`, of which neither is null. These are as in
/// SQL, which ISO GQL does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum PairFunc {
    /// How many there are.
    Count,
    /// The mean of the `x`.
    MeanX,
    /// The mean of the `y`.
    MeanY,
    /// The sum of the squares of how far each `x` is from their mean.
    SquaresX,
    /// The same of the `y`.
    SquaresY,
    /// The sum of the products of how far the `x` and the `y` of each are from their means.
    Products,
    /// The mean of these products.
    CovariancePop,
    /// The same, where the pairs are a sample of all.
    CovarianceSamp,
    /// How well the one goes with the other, from -1 to 1.
    Correlation,
    /// How much of what sets the `y` apart the line explains: the square of the above.
    Fit,
    /// How steep the line is that lies closest to the pairs.
    Slope,
    /// The `y` of that line where `x` is 0.
    Intercept,
}

impl PairFunc {
    /// All of them.
    pub const ALL: [Self; 12] = [
        Self::Count,
        Self::MeanX,
        Self::MeanY,
        Self::SquaresX,
        Self::SquaresY,
        Self::Products,
        Self::CovariancePop,
        Self::CovarianceSamp,
        Self::Correlation,
        Self::Fit,
        Self::Slope,
        Self::Intercept,
    ];

    /// What it is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Count => "REGR_COUNT",
            Self::MeanX => "REGR_AVGX",
            Self::MeanY => "REGR_AVGY",
            Self::SquaresX => "REGR_SXX",
            Self::SquaresY => "REGR_SYY",
            Self::Products => "REGR_SXY",
            Self::CovariancePop => "COVAR_POP",
            Self::CovarianceSamp => "COVAR_SAMP",
            Self::Correlation => "CORR",
            Self::Fit => "REGR_R2",
            Self::Slope => "REGR_SLOPE",
            Self::Intercept => "REGR_INTERCEPT",
        }
    }

    /// The one that is called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|func| func.name().eq_ignore_ascii_case(name))
    }
}

impl AggregateFunc {
    /// Those that take a value, not all of a row, nor pairs of them.
    const OF_VALUES: [Self; 15] = [
        Self::Count,
        Self::Sum,
        Self::Avg,
        Self::Min,
        Self::Max,
        Self::Collect,
        Self::StddevSamp,
        Self::StddevPop,
        Self::PercentileCont,
        Self::PercentileDisc,
        Self::VarSamp,
        Self::VarPop,
        Self::BitAnd,
        Self::BitOr,
        Self::BitXor,
    ];

    /// What it is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Count | Self::CountStar => "COUNT",
            Self::Sum => "SUM",
            Self::Avg => "AVG",
            Self::Min => "MIN",
            Self::Max => "MAX",
            Self::Collect => "COLLECT_LIST",
            Self::StddevSamp => "STDDEV_SAMP",
            Self::StddevPop => "STDDEV_POP",
            Self::PercentileCont => "PERCENTILE_CONT",
            Self::PercentileDisc => "PERCENTILE_DISC",
            Self::VarSamp => "VAR_SAMP",
            Self::VarPop => "VAR_POP",
            Self::BitAnd => "BIT_AND",
            Self::BitOr => "BIT_OR",
            Self::BitXor => "BIT_XOR",
            Self::OfPairs(func) => func.name(),
        }
    }

    /// Whether it is of two values of each row.
    #[must_use]
    pub const fn takes_two(self) -> bool {
        matches!(
            self,
            Self::PercentileCont | Self::PercentileDisc | Self::OfPairs(_)
        )
    }

    /// The one of values that is called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::OF_VALUES.into_iter();
        all.find(|func| func.name().eq_ignore_ascii_case(name))
            .or_else(|| PairFunc::named(name).map(Self::OfPairs))
    }
}

// ──── CASE when clause ──

/// A single WHEN clause in a CASE expression.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "ast-rkyv-no-span",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct WhenClause {
    #[cfg_attr(feature = "ast-rkyv-no-span", rkyv(with = rkyv::with::Skip))]
    pub span: Span,
    pub condition: Expr,
    pub result: Expr,
}

// ════════════════════════════════════════════════════════════════════════════════
// Display implementations for key operator types
// ════════════════════════════════════════════════════════════════════════════════

impl std::fmt::Display for BinaryOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Add => write!(f, "+"),
            Self::Sub => write!(f, "-"),
            Self::Mul => write!(f, "*"),
            Self::Div => write!(f, "/"),
        }
    }
}

impl std::fmt::Display for CmpOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Eq => write!(f, "="),
            Self::Ne => write!(f, "<>"),
            Self::Lt => write!(f, "<"),
            Self::Le => write!(f, "<="),
            Self::Gt => write!(f, ">"),
            Self::Ge => write!(f, ">="),
        }
    }
}

impl std::fmt::Display for UnaryOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Neg => write!(f, "-"),
            Self::Pos => write!(f, "+"),
        }
    }
}

// ════════════════════════════════════════════════════════════════════════════════
// Convenience constructors
// ════════════════════════════════════════════════════════════════════════════════

impl Expr {
    /// Create a literal integer expression.
    #[must_use]
    pub fn int(v: i64) -> Self {
        Self::new(ExprKind::Literal(Value::Int64(v)))
    }

    /// Create a literal string expression.
    pub fn string(s: impl Into<String>) -> Self {
        Self::new(ExprKind::Literal(Value::Text(s.into())))
    }

    /// Create a literal boolean expression.
    #[must_use]
    pub fn bool(b: bool) -> Self {
        Self::new(ExprKind::Literal(Value::Bool(b)))
    }

    /// Create a NULL literal expression.
    #[must_use]
    pub fn null() -> Self {
        Self::new(ExprKind::Literal(Value::Null))
    }

    /// Create a variable reference expression.
    pub fn var(name: impl Into<String>) -> Self {
        Self::new(ExprKind::Variable(name.into()))
    }
}

impl NodePattern {
    /// Create a bare node pattern with no variable, label, properties, or where.
    #[must_use]
    pub fn bare() -> Self {
        Self {
            span: Span::DUMMY,
            variable: None,
            is_or_colon: None,
            label: None,
            properties: vec![],
            where_clause: None,
        }
    }
}

impl GraphPattern {
    /// Create a graph pattern with a single path and no modifiers.
    #[must_use]
    pub fn simple(paths: Vec<PathPattern>) -> Self {
        Self {
            span: Span::DUMMY,
            match_mode: None,
            paths,
            keep: None,
            where_clause: None,
        }
    }
}
