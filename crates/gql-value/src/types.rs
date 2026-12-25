//! Core type definitions for the GQL crate.
//!
//! These are GQL-centric types, independent of any specific platform (IC, etc.).

#[cfg(any(feature = "i256", feature = "u256", feature = "decimal"))]
#[cfg(any(feature = "i256", feature = "u256"))]
use std::fmt;
use std::ops::Deref;

// ──── 256-bit integer wrappers ────

#[cfg(any(feature = "i256", feature = "u256"))]
fn u256_decimal_digit_count(n: ethnum::U256) -> u64 {
    let ten = ethnum::U256::from(10u8);
    let zero = ethnum::U256::ZERO;
    let mut n = n;
    let mut digits = 0;
    while n > zero {
        digits += 1;
        n /= ten;
    }
    digits
}

/// 256-bit signed integer wrapping [`ethnum::I256`].
#[cfg(feature = "i256")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Int256(pub ethnum::I256);

#[cfg(feature = "i256")]
impl Int256 {
    /// Wraps a raw 256-bit integer.
    #[must_use]
    pub fn new(v: ethnum::I256) -> Self {
        Self(v)
    }

    /// Whether the value is zero.
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.0 == ethnum::I256::ZERO
    }

    /// Number of decimal digits in the magnitude, ignoring any sign; zero has one digit.
    #[must_use]
    pub fn unsigned_decimal_digit_count(self) -> u64 {
        if self.is_zero() {
            return 1;
        }
        // unsigned_abs() is panic-safe on I256::MIN (magnitude 2^255).
        u256_decimal_digit_count(self.0.unsigned_abs())
    }

    /// Parses an integer string, or returns `None` when it is malformed or out of range.
    pub fn parse(s: &str) -> Option<Self> {
        s.parse::<ethnum::I256>().ok().map(Int256)
    }
}

#[cfg(feature = "i256")]
impl std::str::FromStr for Int256 {
    type Err = <ethnum::I256 as std::str::FromStr>::Err;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<ethnum::I256>().map(Int256)
    }
}

#[cfg(feature = "i256")]
impl fmt::Display for Int256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// 256-bit unsigned integer wrapping [`ethnum::U256`].
#[cfg(feature = "u256")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uint256(pub ethnum::U256);

#[cfg(feature = "u256")]
impl Uint256 {
    /// Wraps a raw 256-bit integer.
    #[must_use]
    pub fn new(v: ethnum::U256) -> Self {
        Self(v)
    }

    /// Whether the value is zero.
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.0 == ethnum::U256::ZERO
    }

    /// Number of decimal digits in the magnitude, ignoring any sign; zero has one digit.
    #[must_use]
    pub fn unsigned_decimal_digit_count(self) -> u64 {
        if self.is_zero() {
            return 1;
        }
        u256_decimal_digit_count(self.0)
    }

    /// Parses an integer string, or returns `None` when it is malformed or out of range.
    pub fn parse(s: &str) -> Option<Self> {
        s.parse::<ethnum::U256>().ok().map(Uint256)
    }
}

#[cfg(feature = "u256")]
impl std::str::FromStr for Uint256 {
    type Err = <ethnum::U256 as std::str::FromStr>::Err;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<ethnum::U256>().map(Uint256)
    }
}

#[cfg(feature = "u256")]
impl fmt::Display for Uint256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

// ──── Decimal ────

#[cfg(feature = "decimal")]
pub use leaph_decimal::Decimal;

// ──── Label expression ────

/// A label expression used in node and edge patterns.
///
/// Supports AND (`&`), OR (`|`), NOT (`!`), wildcard (`%`), and plain names.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
#[cfg_attr(
    feature = "rkyv",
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
pub enum LabelExpr {
    /// A single label name, e.g. `:Person`
    Name(String),
    /// Wildcard `%` -- matches any entity that has at least one label.
    Wildcard,
    /// AND expression `A&B` -- entity must have both labels.
    And(
        #[cfg_attr(feature = "rkyv", rkyv(omit_bounds))] Box<LabelExpr>,
        #[cfg_attr(feature = "rkyv", rkyv(omit_bounds))] Box<LabelExpr>,
    ),
    /// OR expression `A|B` -- entity must have at least one of the labels.
    Or(
        #[cfg_attr(feature = "rkyv", rkyv(omit_bounds))] Box<LabelExpr>,
        #[cfg_attr(feature = "rkyv", rkyv(omit_bounds))] Box<LabelExpr>,
    ),
    /// NOT expression `!A` -- entity must not have the label.
    Not(#[cfg_attr(feature = "rkyv", rkyv(omit_bounds))] Box<LabelExpr>),
}

/// Evaluate a label expression against a single edge label string.
///
/// An edge has exactly one label (or none). For `And`, both sides must accept
/// that same label. `Wildcard` accepts any `Some(_)` label.
#[must_use]
pub fn matches_edge_label(expr: &LabelExpr, edge_label: Option<&str>) -> bool {
    match expr {
        LabelExpr::Name(name) => edge_label.is_some_and(|l| l == name),
        LabelExpr::Wildcard => edge_label.is_some(),
        LabelExpr::And(a, b) => {
            matches_edge_label(a, edge_label) && matches_edge_label(b, edge_label)
        }
        LabelExpr::Or(a, b) => {
            matches_edge_label(a, edge_label) || matches_edge_label(b, edge_label)
        }
        LabelExpr::Not(e) => !matches_edge_label(e, edge_label),
    }
}

// ──── Entity type ────

/// Specifies whether a pattern element refers to a vertex or an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum EntityType {
    /// A vertex (node) pattern.
    Vertex,
    /// An edge pattern.
    Edge,
}

// ──── Path element ────

/// Opaque runtime-owned identifier for an element in a path result.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct PathElementId(Box<[u8]>);

impl PathElementId {
    /// Takes the identifier bytes.
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.0.into_vec()
    }
}

impl From<Vec<u8>> for PathElementId {
    fn from(value: Vec<u8>) -> Self {
        Self(value.into_boxed_slice())
    }
}

impl From<Box<[u8]>> for PathElementId {
    fn from(value: Box<[u8]>) -> Self {
        Self(value)
    }
}

impl<const N: usize> From<[u8; N]> for PathElementId {
    fn from(value: [u8; N]) -> Self {
        Self(Box::from(value))
    }
}

impl AsRef<[u8]> for PathElementId {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Deref for PathElementId {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// An element along a path result: alternating vertices and edges.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum PathElement {
    /// A vertex on the path.
    Vertex(PathElementId),
    /// An edge on the path.
    Edge(PathElementId),
}

// ──── Edge direction ────

/// All seven edge directions defined in GQL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub enum EdgeDirection {
    /// `->` or `~>`
    PointingRight,
    /// `<-` or `<~`
    PointingLeft,
    /// `<->` or `<~>`
    LeftOrRight,
    /// `-` or `~`
    Undirected,
    /// `<~[…]~` — left or undirected
    LeftOrUndirected,
    /// `~[…]~>` — undirected or right
    UndirectedOrRight,
    /// `-[…]-`, `-` — any direction
    AnyDirection,
}

// ──── Narrow helpers ────

/// Narrow an i128 to the smallest signed integer of the given width.
/// Returns `None` on overflow.
pub fn narrow_signed(v: i128, width: u16) -> Option<crate::Value> {
    use crate::Value;
    match width {
        8 => i8::try_from(v).ok().map(Value::Int8),
        16 => i16::try_from(v).ok().map(Value::Int16),
        32 => i32::try_from(v).ok().map(Value::Int32),
        64 => i64::try_from(v).ok().map(Value::Int64),
        128 => Some(Value::Int128(v)),
        #[cfg(feature = "i256")]
        256 => Some(Value::Int256(Int256::new(ethnum::I256::from(v)))),
        _ => None,
    }
}

/// Narrow a u128 to the smallest unsigned integer of the given width.
/// Returns `None` on overflow.
pub fn narrow_unsigned(v: u128, width: u16) -> Option<crate::Value> {
    use crate::Value;
    match width {
        8 => u8::try_from(v).ok().map(Value::Uint8),
        16 => u16::try_from(v).ok().map(Value::Uint16),
        32 => u32::try_from(v).ok().map(Value::Uint32),
        64 => u64::try_from(v).ok().map(Value::Uint64),
        128 => Some(Value::Uint128(v)),
        #[cfg(feature = "u256")]
        256 => Some(Value::Uint256(Uint256::new(ethnum::U256::from(v)))),
        _ => None,
    }
}

// ──── rkyv remote defs (`rkyv` feature) ────

#[cfg(all(feature = "rkyv", feature = "i256"))]
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
#[rkyv(remote = Int256)]
pub(crate) struct Int256Def(#[rkyv(getter = int256_le_bytes)] [u8; 32]);

#[cfg(all(feature = "rkyv", feature = "i256"))]
fn int256_le_bytes(i: &Int256) -> [u8; 32] {
    i.0.to_le_bytes()
}

#[cfg(all(feature = "rkyv", feature = "i256"))]
impl From<Int256Def> for Int256 {
    fn from(Int256Def(bytes): Int256Def) -> Self {
        Int256(ethnum::I256::from_le_bytes(bytes))
    }
}

#[cfg(all(feature = "rkyv", feature = "u256"))]
#[derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
#[rkyv(remote = Uint256)]
pub(crate) struct Uint256Def(#[rkyv(getter = uint256_le_bytes)] [u8; 32]);

#[cfg(all(feature = "rkyv", feature = "u256"))]
fn uint256_le_bytes(i: &Uint256) -> [u8; 32] {
    i.0.to_le_bytes()
}

#[cfg(all(feature = "rkyv", feature = "u256"))]
impl From<Uint256Def> for Uint256 {
    fn from(Uint256Def(bytes): Uint256Def) -> Self {
        Uint256(ethnum::U256::from_le_bytes(bytes))
    }
}

/// A [`Decimal`] archived as its value bytes, with zeros after them.
#[cfg(all(feature = "rkyv", feature = "decimal"))]
pub(crate) struct DecimalAsBytes;

#[cfg(all(feature = "rkyv", feature = "decimal"))]
mod decimal_as_bytes {
    use super::{Decimal, DecimalAsBytes};
    use rkyv::rancor::{Fallible, Source, fail};
    use rkyv::with::{ArchiveWith, DeserializeWith, SerializeWith};
    use rkyv::{Archive, Place, Serialize};

    type Bytes = [u8; Decimal::MAX_BYTES];

    /// The bytes of an archive are not those of a decimal.
    #[derive(Debug, thiserror::Error)]
    #[error("invalid decimal in archived value")]
    struct NotADecimal;

    fn padded(decimal: Decimal) -> Bytes {
        let mut bytes = [0; Decimal::MAX_BYTES];
        bytes
            .iter_mut()
            .zip(decimal.to_bytes().as_slice())
            .for_each(|(out, byte)| *out = *byte);
        bytes
    }

    impl ArchiveWith<Decimal> for DecimalAsBytes {
        type Archived = <Bytes as Archive>::Archived;
        type Resolver = <Bytes as Archive>::Resolver;

        fn resolve_with(field: &Decimal, resolver: Self::Resolver, out: Place<Self::Archived>) {
            padded(*field).resolve(resolver, out);
        }
    }

    impl<S: Fallible + ?Sized> SerializeWith<Decimal, S> for DecimalAsBytes {
        fn serialize_with(field: &Decimal, serializer: &mut S) -> Result<Self::Resolver, S::Error> {
            padded(*field).serialize(serializer)
        }
    }

    impl<D> DeserializeWith<<Bytes as Archive>::Archived, Decimal, D> for DecimalAsBytes
    where
        D: Fallible + ?Sized,
        D::Error: Source,
    {
        fn deserialize_with(
            field: &<Bytes as Archive>::Archived,
            _: &mut D,
        ) -> Result<Decimal, D::Error> {
            match Decimal::from_bytes(field) {
                Some((decimal, _)) => Ok(decimal),
                None => fail!(NotADecimal),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(all(feature = "rkyv", feature = "decimal"))]
    fn an_archived_decimal_reads_back_and_a_broken_one_is_refused() {
        use crate::Value;
        use rkyv::rancor::Error;
        for text in ["0", "-1.5", "0.99999999999999999999999999999999999999"] {
            let value = Value::Decimal(text.parse().expect("a decimal"));
            let bytes = rkyv::to_bytes::<Error>(&value).expect("archived");
            assert_eq!(rkyv::from_bytes::<Value, Error>(&bytes).ok(), Some(value));
        }
        let archived = [0xff; Decimal::MAX_BYTES];
        let mut pool = rkyv::de::Pool::new();
        let read = <DecimalAsBytes as rkyv::with::DeserializeWith<_, Decimal, _>>::deserialize_with(
            &archived,
            rkyv::rancor::Strategy::<_, Error>::wrap(&mut pool),
        );
        assert!(read.is_err());
    }

    #[test]
    fn label_expr_matching() {
        let expr = LabelExpr::Or(
            Box::new(LabelExpr::Name("KNOWS".into())),
            Box::new(LabelExpr::Name("LIKES".into())),
        );
        assert!(matches_edge_label(&expr, Some("KNOWS")));
        assert!(matches_edge_label(&expr, Some("LIKES")));
        assert!(!matches_edge_label(&expr, Some("HATES")));
        assert!(!matches_edge_label(&expr, None));
    }

    #[test]
    fn label_wildcard() {
        assert!(matches_edge_label(&LabelExpr::Wildcard, Some("ANY")));
        assert!(!matches_edge_label(&LabelExpr::Wildcard, None));
    }

    #[test]
    fn label_not() {
        let expr = LabelExpr::Not(Box::new(LabelExpr::Name("BAD".into())));
        assert!(matches_edge_label(&expr, Some("GOOD")));
        assert!(!matches_edge_label(&expr, Some("BAD")));
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_display() {
        let v = Int256::new(ethnum::I256::from(42));
        assert_eq!(v.to_string(), "42");
    }

    #[test]
    #[cfg(feature = "u256")]
    fn uint256_display() {
        let v = Uint256::new(ethnum::U256::from(100u128));
        assert_eq!(v.to_string(), "100");
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_parse_valid() {
        let v = Int256::parse("12345678901234567890").unwrap();
        assert_eq!(v.to_string(), "12345678901234567890");
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_parse_negative() {
        let v = Int256::parse("-999").unwrap();
        assert_eq!(v.0, ethnum::I256::from(-999));
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_parse_invalid() {
        assert!(Int256::parse("not_a_number").is_none());
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_from_str() {
        let v: Int256 = "42".parse().unwrap();
        assert_eq!(v.0, ethnum::I256::from(42));
    }

    #[test]
    #[cfg(feature = "u256")]
    fn uint256_parse_valid() {
        let v = Uint256::parse("99999999999999999999").unwrap();
        assert_eq!(v.to_string(), "99999999999999999999");
    }

    #[test]
    #[cfg(feature = "u256")]
    fn uint256_parse_invalid() {
        assert!(Uint256::parse("abc").is_none());
    }

    #[test]
    #[cfg(feature = "u256")]
    fn uint256_from_str() {
        let v: Uint256 = "100".parse().unwrap();
        assert_eq!(v.0, ethnum::U256::from(100u128));
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_unsigned_decimal_digit_count() {
        let v = Int256::parse("1000000000000000").expect("int256");
        assert_eq!(v.unsigned_decimal_digit_count(), 16);
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_wrong_literal_is_not_min() {
        let wrong = Int256::parse("-170141183460469231731687303715884105728");
        assert_ne!(wrong, Some(Int256::new(ethnum::I256::MIN)));
        assert_eq!(wrong.map(Int256::unsigned_decimal_digit_count), Some(39));
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_min_unsigned_decimal_digit_count_does_not_panic() {
        let v = Int256::new(ethnum::I256::MIN);
        assert_eq!(v.unsigned_decimal_digit_count(), 77);
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_negative_unsigned_decimal_digit_count() {
        let v = Int256::new(ethnum::I256::from(-42));
        assert_eq!(v.unsigned_decimal_digit_count(), 2);
    }

    #[test]
    #[cfg(feature = "i256")]
    fn int256_is_zero() {
        assert!(Int256::new(ethnum::I256::ZERO).is_zero());
        assert!(!Int256::new(ethnum::I256::from(1)).is_zero());
    }

    #[test]
    fn narrow_signed_all_widths() {
        use crate::Value;
        assert!(matches!(narrow_signed(42, 8), Some(Value::Int8(42))));
        assert!(matches!(narrow_signed(1000, 16), Some(Value::Int16(1000))));
        assert!(matches!(
            narrow_signed(100_000, 32),
            Some(Value::Int32(100_000))
        ));
        assert!(matches!(narrow_signed(1, 64), Some(Value::Int64(1))));
        assert!(matches!(narrow_signed(1, 128), Some(Value::Int128(1))));
        #[cfg(feature = "i256")]
        assert!(matches!(narrow_signed(1, 256), Some(Value::Int256(_))));
        assert!(narrow_signed(1, 7).is_none());
    }

    #[test]
    fn narrow_signed_overflow() {
        assert!(narrow_signed(200, 8).is_none());
        assert!(narrow_signed(40000, 16).is_none());
    }

    #[test]
    fn narrow_unsigned_all_widths() {
        use crate::Value;
        assert!(matches!(narrow_unsigned(42, 8), Some(Value::Uint8(42))));
        assert!(matches!(
            narrow_unsigned(1000, 16),
            Some(Value::Uint16(1000))
        ));
        assert!(matches!(
            narrow_unsigned(100_000, 32),
            Some(Value::Uint32(100_000))
        ));
        assert!(matches!(narrow_unsigned(1, 64), Some(Value::Uint64(1))));
        assert!(matches!(narrow_unsigned(1, 128), Some(Value::Uint128(1))));
        #[cfg(feature = "u256")]
        assert!(matches!(narrow_unsigned(1, 256), Some(Value::Uint256(_))));
        assert!(narrow_unsigned(1, 7).is_none());
    }

    #[test]
    fn narrow_unsigned_overflow() {
        assert!(narrow_unsigned(300, 8).is_none());
        assert!(narrow_unsigned(70000, 16).is_none());
    }

    #[test]
    fn label_and_expression() {
        let expr = LabelExpr::And(
            Box::new(LabelExpr::Name("A".into())),
            Box::new(LabelExpr::Name("A".into())),
        );
        assert!(matches_edge_label(&expr, Some("A")));
        assert!(!matches_edge_label(&expr, Some("B")));
    }
}
