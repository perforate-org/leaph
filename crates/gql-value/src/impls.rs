use std::fmt;
use std::str;

use super::{DenyExtensionBinaryDecode, ExtensionBinaryDecode, Value, ValueBinaryError};
use crate::json::Json;
use crate::moment::Moment;
use crate::network::Network;
use crate::search::{TsQuery, TsVector};
#[cfg(feature = "decimal")]
use crate::types::Decimal;
#[cfg(feature = "i256")]
use crate::types::Int256;
use crate::types::PathElement;
#[cfg(feature = "u256")]
use crate::types::Uint256;
use crate::uuid::Uuid;
use crate::vector::Vector;

// ──── Clone ────

impl Clone for Value {
    fn clone(&self) -> Self {
        match self {
            Self::Null => Self::Null,
            Self::Bool(v) => Self::Bool(*v),
            Self::Int8(v) => Self::Int8(*v),
            Self::Int16(v) => Self::Int16(*v),
            Self::Int32(v) => Self::Int32(*v),
            Self::Int64(v) => Self::Int64(*v),
            Self::Int128(v) => Self::Int128(*v),
            #[cfg(feature = "i256")]
            Self::Int256(v) => Self::Int256(*v),
            Self::Uint8(v) => Self::Uint8(*v),
            Self::Uint16(v) => Self::Uint16(*v),
            Self::Uint32(v) => Self::Uint32(*v),
            Self::Uint64(v) => Self::Uint64(*v),
            Self::Uint128(v) => Self::Uint128(*v),
            #[cfg(feature = "u256")]
            Self::Uint256(v) => Self::Uint256(*v),
            #[cfg(feature = "f16")]
            Self::Float16(v) => Self::Float16(*v),
            Self::Float32(v) => Self::Float32(*v),
            Self::Float64(v) => Self::Float64(*v),
            #[cfg(feature = "f128")]
            Self::Float128(v) => Self::Float128(*v),
            #[cfg(feature = "f256")]
            Self::Float256(v) => Self::Float256(*v),
            #[cfg(feature = "decimal")]
            Self::Decimal(v) => Self::Decimal(*v),
            Self::Text(v) => Self::Text(v.clone()),
            Self::Bytes(v) => Self::Bytes(v.clone()),
            Self::Uuid(v) => Self::Uuid(*v),
            Self::Inet(v) => Self::Inet(*v),
            Self::Cidr(v) => Self::Cidr(*v),
            Self::Json(v) => Self::Json(v.clone()),
            Self::TsVector(v) => Self::TsVector(v.clone()),
            Self::TsQuery(v) => Self::TsQuery(v.clone()),
            Self::Vector(v) => Self::Vector(v.clone()),
            Self::Date(v) => Self::Date(*v),
            Self::Time(v) => Self::Time(*v),
            Self::LocalTime(v) => Self::LocalTime(*v),
            Self::DateTime(s, n) => Self::DateTime(*s, *n),
            Self::LocalDateTime(s, n) => Self::LocalDateTime(*s, *n),
            Self::ZonedDateTime(s, n, tz) => Self::ZonedDateTime(*s, *n, *tz),
            Self::ZonedTime(n, tz) => Self::ZonedTime(*n, *tz),
            Self::Duration(m, n) => Self::Duration(*m, *n),
            Self::List(v) => Self::List(v.clone()),
            Self::Path(v) => Self::Path(v.clone()),
            Self::Record(v) => Self::Record(v.clone()),
            Self::Extension(v) => Self::Extension(v.clone_box()),
        }
    }
}

// ──── Debug ────

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => write!(f, "Null"),
            Self::Bool(v) => write!(f, "Bool({v})"),
            Self::Int8(v) => write!(f, "Int8({v})"),
            Self::Int16(v) => write!(f, "Int16({v})"),
            Self::Int32(v) => write!(f, "Int32({v})"),
            Self::Int64(v) => write!(f, "Int64({v})"),
            Self::Int128(v) => write!(f, "Int128({v})"),
            #[cfg(feature = "i256")]
            Self::Int256(v) => write!(f, "Int256({v})"),
            Self::Uint8(v) => write!(f, "Uint8({v})"),
            Self::Uint16(v) => write!(f, "Uint16({v})"),
            Self::Uint32(v) => write!(f, "Uint32({v})"),
            Self::Uint64(v) => write!(f, "Uint64({v})"),
            Self::Uint128(v) => write!(f, "Uint128({v})"),
            #[cfg(feature = "u256")]
            Self::Uint256(v) => write!(f, "Uint256({v})"),
            #[cfg(feature = "f16")]
            Self::Float16(v) => write!(f, "Float16({v})"),
            Self::Float32(v) => write!(f, "Float32({v})"),
            Self::Float64(v) => write!(f, "Float64({v})"),
            #[cfg(feature = "f128")]
            Self::Float128(v) => write!(f, "Float128({v:?})"),
            #[cfg(feature = "f256")]
            Self::Float256(v) => write!(f, "Float256({v})"),
            #[cfg(feature = "decimal")]
            Self::Decimal(v) => write!(f, "Decimal({v})"),
            Self::Text(v) => write!(f, "Text({v:?})"),
            Self::Bytes(v) => write!(f, "Bytes(len={})", v.len()),
            Self::Uuid(v) => write!(f, "Uuid({v})"),
            Self::Inet(v) => write!(f, "Inet({v})"),
            Self::Cidr(v) => write!(f, "Cidr({v})"),
            Self::Json(v) => write!(f, "{v:?}"),
            Self::TsVector(v) => write!(f, "{v:?}"),
            Self::TsQuery(v) => write!(f, "{v:?}"),
            Self::Vector(v) => write!(f, "{v:?}"),
            Self::Date(v) => write!(f, "Date({v})"),
            Self::Time(v) => write!(f, "Time({v})"),
            Self::LocalTime(v) => write!(f, "LocalTime({v})"),
            Self::DateTime(s, n) => write!(f, "DateTime({s}, {n})"),
            Self::LocalDateTime(s, n) => write!(f, "LocalDateTime({s}, {n})"),
            Self::ZonedDateTime(s, n, tz) => write!(f, "ZonedDateTime({s}, {n}, {tz})"),
            Self::ZonedTime(n, tz) => write!(f, "ZonedTime({n}, {tz})"),
            Self::Duration(m, n) => write!(f, "Duration({m}, {n})"),
            Self::List(v) => write!(f, "List(len={})", v.len()),
            Self::Path(v) => write!(f, "Path(len={})", v.len()),
            Self::Record(v) => write!(f, "Record(len={})", v.len()),
            Self::Extension(v) => write!(f, "Extension({})", v.type_name()),
        }
    }
}

// ──── PartialEq ────

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int8(a), Self::Int8(b)) => a == b,
            (Self::Int16(a), Self::Int16(b)) => a == b,
            (Self::Int32(a), Self::Int32(b)) => a == b,
            (Self::Int64(a), Self::Int64(b)) => a == b,
            (Self::Int128(a), Self::Int128(b)) => a == b,
            #[cfg(feature = "i256")]
            (Self::Int256(a), Self::Int256(b)) => a == b,
            (Self::Uint8(a), Self::Uint8(b)) => a == b,
            (Self::Uint16(a), Self::Uint16(b)) => a == b,
            (Self::Uint32(a), Self::Uint32(b)) => a == b,
            (Self::Uint64(a), Self::Uint64(b)) => a == b,
            (Self::Uint128(a), Self::Uint128(b)) => a == b,
            #[cfg(feature = "u256")]
            (Self::Uint256(a), Self::Uint256(b)) => a == b,
            #[cfg(feature = "f16")]
            (Self::Float16(a), Self::Float16(b)) => a == b,
            (Self::Float32(a), Self::Float32(b)) => a == b,
            (Self::Float64(a), Self::Float64(b)) => a == b,
            #[cfg(feature = "f128")]
            (Self::Float128(a), Self::Float128(b)) => a == b,
            #[cfg(feature = "f256")]
            (Self::Float256(a), Self::Float256(b)) => a == b,
            #[cfg(feature = "decimal")]
            (Self::Decimal(a), Self::Decimal(b)) => a == b,
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::Uuid(a), Self::Uuid(b)) => a == b,
            (Self::Inet(a), Self::Inet(b)) | (Self::Cidr(a), Self::Cidr(b)) => a == b,
            (Self::Json(a), Self::Json(b)) => a == b,
            (Self::TsVector(a), Self::TsVector(b)) => a == b,
            (Self::TsQuery(a), Self::TsQuery(b)) => a == b,
            (Self::Vector(a), Self::Vector(b)) => a == b,
            (Self::Date(a), Self::Date(b)) => a == b,
            (Self::Time(a), Self::Time(b)) => a == b,
            (Self::LocalTime(a), Self::LocalTime(b)) => a == b,
            (Self::DateTime(s1, n1), Self::DateTime(s2, n2)) => s1 == s2 && n1 == n2,
            (Self::LocalDateTime(s1, n1), Self::LocalDateTime(s2, n2)) => s1 == s2 && n1 == n2,
            (Self::ZonedDateTime(s1, n1, t1), Self::ZonedDateTime(s2, n2, t2)) => {
                s1 == s2 && n1 == n2 && t1 == t2
            }
            (Self::ZonedTime(n1, t1), Self::ZonedTime(n2, t2)) => n1 == n2 && t1 == t2,
            (Self::Duration(m1, n1), Self::Duration(m2, n2)) => m1 == m2 && n1 == n2,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::Record(a), Self::Record(b)) => a == b,
            (Self::Extension(a), Self::Extension(b)) => a.eq_ext(b.as_ref()),
            _ => false,
        }
    }
}

// ──── Display ────

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => write!(f, "NULL"),
            Self::Bool(v) => write!(f, "{v}"),
            Self::Int8(v) => write!(f, "{v}"),
            Self::Int16(v) => write!(f, "{v}"),
            Self::Int32(v) => write!(f, "{v}"),
            Self::Int64(v) => write!(f, "{v}"),
            Self::Int128(v) => write!(f, "{v}"),
            #[cfg(feature = "i256")]
            Self::Int256(v) => write!(f, "{v}"),
            Self::Uint8(v) => write!(f, "{v}"),
            Self::Uint16(v) => write!(f, "{v}"),
            Self::Uint32(v) => write!(f, "{v}"),
            Self::Uint64(v) => write!(f, "{v}"),
            Self::Uint128(v) => write!(f, "{v}"),
            #[cfg(feature = "u256")]
            Self::Uint256(v) => write!(f, "{v}"),
            #[cfg(feature = "f16")]
            Self::Float16(v) => write!(f, "{v}"),
            Self::Float32(v) => write!(f, "{v}"),
            Self::Float64(v) => write!(f, "{v}"),
            #[cfg(feature = "f128")]
            Self::Float128(v) => write!(f, "{v:?}"),
            #[cfg(feature = "f256")]
            Self::Float256(v) => write!(f, "{v}"),
            #[cfg(feature = "decimal")]
            Self::Decimal(v) => write!(f, "{v}"),
            Self::Text(v) => write!(f, "{v}"),
            Self::Bytes(v) => write!(f, "0x{}", hex_encode(v)),
            Self::Uuid(v) => write!(f, "{v}"),
            Self::Inet(v) => write!(f, "{v}"),
            Self::Cidr(v) => write!(f, "{}", v.block()),
            Self::Json(v) => write!(f, "{v}"),
            Self::TsVector(v) => write!(f, "{v}"),
            Self::TsQuery(v) => write!(f, "{v}"),
            Self::Vector(v) => write!(f, "{v}"),
            Self::Date(v) => write!(f, "{}", crate::temporal::format_date(*v)),
            Self::Time(v) | Self::LocalTime(v) => {
                write!(f, "{}", crate::temporal::format_time(*v))
            }
            Self::DateTime(s, n) => {
                write!(f, "{}", crate::temporal::format_datetime(*s, *n))
            }
            Self::LocalDateTime(s, n) => {
                write!(f, "{}", crate::temporal::format_local_datetime(*s, *n))
            }
            Self::ZonedDateTime(s, n, tz) => {
                write!(
                    f,
                    "{}{}",
                    crate::temporal::format_local_datetime(s.saturating_add(i64::from(*tz)), *n),
                    format_tz_offset(*tz)
                )
            }
            Self::ZonedTime(n, tz) => {
                write!(
                    f,
                    "{}{}",
                    crate::temporal::format_time(*n),
                    format_tz_offset(*tz)
                )
            }
            Self::Duration(m, n) => write!(f, "{}", crate::temporal::format_duration(*m, *n)),
            Self::List(v) => {
                write!(f, "[")?;
                for (i, item) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            Self::Path(v) => write!(f, "<path len={}>", v.len()),
            Self::Record(v) => {
                write!(f, "{{")?;
                for (i, (k, val)) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{k}: {val}")?;
                }
                write!(f, "}}")
            }
            Self::Extension(v) => write!(f, "{v}"),
        }
    }
}

fn format_tz_offset(offset_secs: i32) -> String {
    if offset_secs == 0 {
        return "Z".to_string();
    }
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs = offset_secs.unsigned_abs();
    let h = abs / 3600;
    let m = (abs % 3600) / 60;
    // Those of before there were zones have seconds.
    match abs % 60 {
        0 => format!("{sign}{h:02}:{m:02}"),
        s => format!("{sign}{h:02}:{m:02}:{s:02}"),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn write_len(out: &mut Vec<u8>, len: usize) {
    out.extend_from_slice(&(len as u32).to_le_bytes());
}

fn write_len_prefixed_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    write_len(out, bytes.len());
    out.extend_from_slice(bytes);
}

/// Maximum nesting depth for the binary value decoder.
///
/// Each nested list/record adds one stack frame in [`Value::decode_binary_from`].
/// Without a bound, a small adversarial blob describing thousands of nested
/// collections (≈5 bytes per level) overflows the stack and traps the canister.
/// The bound also caps the nesting of the resulting [`Value`], protecting every
/// downstream recursive operation on it (comparison, index-key encoding,
/// display). Legitimate parameter records nest far below this.
const MAX_BINARY_NESTING_DEPTH: usize = 64;

struct BinaryCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> BinaryCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn peek_u8(&self) -> Option<u8> {
        self.bytes.get(self.offset).copied()
    }

    fn read_network(&mut self) -> Result<Network, ValueBinaryError> {
        let rest = self.bytes.get(self.offset..).unwrap_or_default();
        let (network, after) = Network::from_bytes(rest).ok_or(ValueBinaryError::InvalidNetwork)?;
        self.offset = self.bytes.len().saturating_sub(after.len());
        Ok(network)
    }

    #[cfg(feature = "decimal")]
    fn read_decimal(&mut self) -> Result<Decimal, ValueBinaryError> {
        let rest = self.bytes.get(self.offset..).unwrap_or_default();
        let (decimal, after) = Decimal::from_bytes(rest).ok_or(ValueBinaryError::InvalidDecimal)?;
        self.offset = self.bytes.len().saturating_sub(after.len());
        Ok(decimal)
    }

    fn read_u8(&mut self) -> Result<u8, ValueBinaryError> {
        let byte = *self
            .bytes
            .get(self.offset)
            .ok_or(ValueBinaryError::UnexpectedEof)?;
        self.offset += 1;
        Ok(byte)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ValueBinaryError> {
        let end = self
            .offset
            .checked_add(N)
            .ok_or(ValueBinaryError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(ValueBinaryError::UnexpectedEof)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        self.offset = end;
        Ok(out)
    }

    fn read_len(&mut self) -> Result<usize, ValueBinaryError> {
        Ok(u32::from_le_bytes(self.read_array()?) as usize)
    }

    /// Clamps an untrusted element count to a capacity safe to pre-allocate.
    ///
    /// A length prefix is attacker-controlled, so pre-allocating
    /// `Vec::with_capacity(len)` directly is a memory-amplification `DoS`: a tiny
    /// input can declare billions of elements and abort the canister with an
    /// out-of-memory trap before any element is read. Every element consumes at
    /// least one byte, so the number of bytes still in the buffer is a sound
    /// upper bound; the `Vec` still grows if the real count is genuinely large.
    fn bounded_capacity(&self, len: usize) -> usize {
        len.min(self.remaining())
    }

    fn read_len_prefixed_bytes(&mut self) -> Result<&'a [u8], ValueBinaryError> {
        let len = self.read_len()?;
        self.read_exact_slice(len)
    }

    fn read_exact_slice(&mut self, len: usize) -> Result<&'a [u8], ValueBinaryError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(ValueBinaryError::UnexpectedEof)?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or(ValueBinaryError::UnexpectedEof)?;
        self.offset = end;
        Ok(slice)
    }

    fn read_string(&mut self) -> Result<String, ValueBinaryError> {
        let bytes = self.read_len_prefixed_bytes()?;
        str::from_utf8(bytes)
            .map(ToOwned::to_owned)
            .map_err(|_| ValueBinaryError::InvalidUtf8)
    }
}

// ──── From impls ────

impl From<()> for Value {
    fn from(_v: ()) -> Self {
        Self::Null
    }
}
impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<i8> for Value {
    fn from(v: i8) -> Self {
        Self::Int8(v)
    }
}
impl From<i16> for Value {
    fn from(v: i16) -> Self {
        Self::Int16(v)
    }
}
impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Int32(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Int64(v)
    }
}
impl From<i128> for Value {
    fn from(v: i128) -> Self {
        Self::Int128(v)
    }
}
#[cfg(feature = "i256")]
impl From<ethnum::i256> for Value {
    fn from(v: ethnum::i256) -> Self {
        Self::Int256(Int256(v))
    }
}
impl From<u8> for Value {
    fn from(v: u8) -> Self {
        Self::Uint8(v)
    }
}
impl From<u16> for Value {
    fn from(v: u16) -> Self {
        Self::Uint16(v)
    }
}
impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::Uint32(v)
    }
}
impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Self::Uint64(v)
    }
}
impl From<u128> for Value {
    fn from(v: u128) -> Self {
        Self::Uint128(v)
    }
}
#[cfg(feature = "u256")]
impl From<ethnum::u256> for Value {
    fn from(v: ethnum::u256) -> Self {
        Self::Uint256(Uint256(v))
    }
}
#[cfg(feature = "f16")]
impl From<half::f16> for Value {
    fn from(v: half::f16) -> Self {
        Self::Float16(v)
    }
}
impl From<f32> for Value {
    fn from(v: f32) -> Self {
        Self::Float32(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Self::Float64(v)
    }
}
#[cfg(feature = "f128")]
impl From<f128> for Value {
    fn from(v: f128) -> Self {
        Self::Float128(v)
    }
}
#[cfg(feature = "f256")]
impl From<f256::f256> for Value {
    fn from(v: f256::f256) -> Self {
        Self::Float256(v)
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}
impl From<Vec<u8>> for Value {
    fn from(v: Vec<u8>) -> Self {
        Self::Bytes(v)
    }
}
#[cfg(feature = "decimal")]
impl From<Decimal> for Value {
    fn from(d: Decimal) -> Self {
        Self::Decimal(d)
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Self {
        match v {
            Some(inner) => inner.into(),
            None => Self::Null,
        }
    }
}

// ──── Value helper methods ────

/// Returns whether an `f128` is finite, using IEEE 754 binary128 exponent bits.
#[cfg(feature = "f128")]
#[must_use]
pub fn f128_is_finite(v: f128) -> bool {
    const EXPONENT_MASK: u128 = 0x7FFF << 112;
    (v.to_bits() & EXPONENT_MASK) != EXPONENT_MASK
}

#[cfg(feature = "f128")]
fn finite_f64_to_f128(f: f64) -> Option<f128> {
    if !f.is_finite() {
        return None;
    }
    let narrowed = f as f128;
    f128_is_finite(narrowed).then_some(narrowed)
}

/// The tags of a kind of datetime, by how many bytes its moment takes.
#[derive(Clone, Copy)]
struct MomentTags {
    /// Of nanoseconds in 8 bytes.
    near: u8,
    /// Of seconds in 8 bytes and nanoseconds in 4.
    far: u8,
}

const DATE_TIME: MomentTags = MomentTags { near: 35, far: 23 };
const LOCAL_DATE_TIME: MomentTags = MomentTags { near: 36, far: 24 };
const ZONED_DATE_TIME: MomentTags = MomentTags { near: 37, far: 25 };

impl MomentTags {
    const fn has(self, tag: u8) -> bool {
        tag == self.near || tag == self.far
    }
}

/// Writes the tag and the moment of a datetime, in the one form it has.
fn write_moment(
    out: &mut Vec<u8>,
    tags: MomentTags,
    (seconds, nanos): (i64, u32),
) -> Result<(), ValueBinaryError> {
    match Moment::of(seconds, nanos).ok_or(ValueBinaryError::InvalidDateTime)? {
        Moment::Within(nanos) => {
            out.push(tags.near);
            out.extend_from_slice(&nanos.to_le_bytes());
        }
        Moment::Before(far) | Moment::After(far) => {
            let (seconds, nanos) = far.parts();
            out.push(tags.far);
            out.extend_from_slice(&seconds.to_le_bytes());
            out.extend_from_slice(&nanos.to_le_bytes());
        }
    }
    Ok(())
}

/// Reads the moment after `tag`, one of `tags`: the long form only of a moment the short one does
/// not reach, so that no two byte strings are one value.
fn read_moment(
    cursor: &mut BinaryCursor<'_>,
    tags: MomentTags,
    tag: u8,
) -> Result<(i64, u32), ValueBinaryError> {
    if tag == tags.near {
        let nanos = i64::from_le_bytes(cursor.read_array()?);
        return Ok(Moment::Within(nanos).parts());
    }
    let seconds = i64::from_le_bytes(cursor.read_array()?);
    let nanos = u32::from_le_bytes(cursor.read_array()?);
    match Moment::of(seconds, nanos) {
        Some(Moment::Before(far) | Moment::After(far)) => Ok(far.parts()),
        Some(Moment::Within(_)) | None => Err(ValueBinaryError::InvalidDateTime),
    }
}

impl Value {
    /// Encodes this value to the rewrite-side binary byte format.
    ///
    /// # Errors
    ///
    /// Fails with [`ValueBinaryError::InvalidDateTime`] on a datetime whose nanoseconds are a second
    /// or more, and otherwise only on an extension value (possibly nested in a list or record):
    /// [`ValueBinaryError::InvalidExtensionType`] when it has neither a short blob nor a compact
    /// kind, [`ValueBinaryError::InvalidExtensionPayload`] when its short blob exceeds 255 bytes,
    /// or the error of its [`ExtensionValue::binary_payload`](crate::ExtensionValue::binary_payload).
    pub fn to_binary_bytes(&self) -> Result<Vec<u8>, ValueBinaryError> {
        let mut out = Vec::new();
        self.encode_binary_into(&mut out)?;
        Ok(out)
    }

    /// Decodes one value from the rewrite-side binary byte format.
    ///
    /// Extension values (**tags 33 / 34**) are rejected unless you use
    /// [`Self::from_binary_bytes_with_extensions`].
    ///
    /// # Errors
    ///
    /// As [`Self::from_binary_bytes_with_extensions`]; any extension tag fails with
    /// [`ValueBinaryError::UnknownEncodedExtension`].
    pub fn from_binary_bytes(bytes: &[u8]) -> Result<Self, ValueBinaryError> {
        Self::from_binary_bytes_with_extensions(bytes, &DenyExtensionBinaryDecode)
    }

    /// Like [`Self::from_binary_bytes`], but resolves [`Value::Extension`] using `decode`.
    ///
    /// # Errors
    ///
    /// Returns [`ValueBinaryError::UnexpectedEof`] on truncated bytes,
    /// [`ValueBinaryError::InvalidTag`] on an unknown tag or trailing bytes after the value,
    /// [`ValueBinaryError::InvalidUtf8`] on malformed text, [`ValueBinaryError::NestingTooDeep`]
    /// when collections nest past the decode depth limit, and the error of `decode` for an
    /// extension.
    pub fn from_binary_bytes_with_extensions(
        bytes: &[u8],
        decode: &dyn ExtensionBinaryDecode,
    ) -> Result<Self, ValueBinaryError> {
        let mut cursor = BinaryCursor::new(bytes);
        let value = Self::decode_binary_from(&mut cursor, decode, 0)?;
        if cursor.remaining() == 0 {
            Ok(value)
        } else {
            Err(ValueBinaryError::InvalidTag(
                cursor.peek_u8().unwrap_or_default(),
            ))
        }
    }

    fn encode_binary_into(&self, out: &mut Vec<u8>) -> Result<(), ValueBinaryError> {
        match self {
            Self::Null => out.push(0),
            Self::Bool(v) => {
                out.push(1);
                out.push(u8::from(*v));
            }
            Self::Int8(v) => {
                out.push(2);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Int16(v) => {
                out.push(3);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Int32(v) => {
                out.push(4);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Int64(v) => {
                out.push(5);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Int128(v) => {
                out.push(6);
                out.extend_from_slice(&v.to_le_bytes());
            }
            #[cfg(feature = "i256")]
            Self::Int256(v) => {
                out.push(7);
                out.extend_from_slice(&v.0.to_le_bytes());
            }
            Self::Uint8(v) => {
                out.push(8);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Uint16(v) => {
                out.push(9);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Uint32(v) => {
                out.push(10);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Uint64(v) => {
                out.push(11);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Uint128(v) => {
                out.push(12);
                out.extend_from_slice(&v.to_le_bytes());
            }
            #[cfg(feature = "u256")]
            Self::Uint256(v) => {
                out.push(13);
                out.extend_from_slice(&v.0.to_le_bytes());
            }
            #[cfg(feature = "f16")]
            Self::Float16(v) => {
                out.push(14);
                out.extend_from_slice(&v.to_bits().to_le_bytes());
            }
            Self::Float32(v) => {
                out.push(15);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Float64(v) => {
                out.push(16);
                out.extend_from_slice(&v.to_le_bytes());
            }
            #[cfg(feature = "decimal")]
            Self::Decimal(v) => {
                out.push(17);
                out.extend_from_slice(v.to_bytes().as_slice());
            }
            Self::Text(v) => {
                out.push(18);
                write_len_prefixed_bytes(out, v.as_bytes());
            }
            Self::Bytes(v) => {
                out.push(19);
                write_len_prefixed_bytes(out, v);
            }
            Self::Uuid(v) => {
                out.push(38);
                out.extend_from_slice(&v.into_bytes());
            }
            Self::Inet(v) => {
                out.push(40);
                out.extend_from_slice(&v.to_bytes());
            }
            Self::Cidr(v) => {
                out.push(41);
                out.extend_from_slice(&v.to_bytes());
            }
            Self::Json(v) => {
                out.push(39);
                write_len_prefixed_bytes(out, v.as_bytes());
            }
            Self::TsVector(v) => {
                out.push(42);
                write_len_prefixed_bytes(out, v.as_bytes());
            }
            Self::TsQuery(v) => {
                out.push(43);
                write_len_prefixed_bytes(out, &v.to_bytes());
            }
            Self::Vector(v) => {
                out.push(44);
                write_len_prefixed_bytes(out, &v.to_bytes());
            }
            Self::Date(v) => {
                out.push(20);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Time(v) => {
                out.push(21);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::LocalTime(v) => {
                out.push(22);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::DateTime(s, n) => write_moment(out, DATE_TIME, (*s, *n))?,
            Self::LocalDateTime(s, n) => write_moment(out, LOCAL_DATE_TIME, (*s, *n))?,
            Self::ZonedDateTime(s, n, tz) => {
                write_moment(out, ZONED_DATE_TIME, (*s, *n))?;
                out.extend_from_slice(&tz.to_le_bytes());
            }
            Self::ZonedTime(n, tz) => {
                out.push(26);
                out.extend_from_slice(&n.to_le_bytes());
                out.extend_from_slice(&tz.to_le_bytes());
            }
            Self::Duration(m, n) => {
                out.push(27);
                out.extend_from_slice(&m.to_le_bytes());
                out.extend_from_slice(&n.to_le_bytes());
            }
            Self::List(items) => {
                out.push(28);
                write_len(out, items.len());
                for item in items {
                    item.encode_binary_into(out)?;
                }
            }
            Self::Path(items) => {
                out.push(29);
                write_len(out, items.len());
                for item in items {
                    match item {
                        PathElement::Vertex(id) => {
                            out.push(0);
                            write_len_prefixed_bytes(out, id.as_ref());
                        }
                        PathElement::Edge(id) => {
                            out.push(1);
                            write_len_prefixed_bytes(out, id.as_ref());
                        }
                    }
                }
            }
            Self::Record(fields) => {
                out.push(30);
                write_len(out, fields.len());
                for (key, value) in fields {
                    write_len_prefixed_bytes(out, key.as_bytes());
                    value.encode_binary_into(out)?;
                }
            }
            #[cfg(feature = "f128")]
            Self::Float128(v) => {
                out.push(31);
                out.extend_from_slice(&v.to_bits().to_le_bytes());
            }
            #[cfg(feature = "f256")]
            Self::Float256(v) => {
                out.push(32);
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Extension(ext) => {
                if let Some(blob) = ext.short_blob() {
                    let blob = blob.as_ref();
                    let len = blob.len();
                    if len > 255 {
                        return Err(ValueBinaryError::InvalidExtensionPayload);
                    }
                    out.push(34);
                    out.push(len as u8);
                    out.extend_from_slice(blob);
                } else if let Some(kind) = ext.compact_kind() {
                    let payload = ext.binary_payload()?;
                    out.push(33);
                    out.push(kind);
                    write_len_prefixed_bytes(out, payload.as_ref());
                } else {
                    return Err(ValueBinaryError::InvalidExtensionType);
                }
            }
        }
        Ok(())
    }

    fn decode_binary_from(
        cursor: &mut BinaryCursor<'_>,
        decode: &dyn ExtensionBinaryDecode,
        depth: usize,
    ) -> Result<Self, ValueBinaryError> {
        if depth >= MAX_BINARY_NESTING_DEPTH {
            return Err(ValueBinaryError::NestingTooDeep);
        }
        match cursor.read_u8()? {
            0 => Ok(Self::Null),
            1 => Ok(Self::Bool(cursor.read_u8()? != 0)),
            2 => Ok(Self::Int8(i8::from_le_bytes([cursor.read_u8()?]))),
            3 => Ok(Self::Int16(i16::from_le_bytes(cursor.read_array()?))),
            4 => Ok(Self::Int32(i32::from_le_bytes(cursor.read_array()?))),
            5 => Ok(Self::Int64(i64::from_le_bytes(cursor.read_array()?))),
            6 => Ok(Self::Int128(i128::from_le_bytes(cursor.read_array()?))),
            #[cfg(feature = "i256")]
            7 => {
                let bytes = cursor.read_array::<32>()?;
                Ok(Self::Int256(Int256::new(ethnum::I256::from_le_bytes(
                    bytes,
                ))))
            }
            8 => Ok(Self::Uint8(cursor.read_u8()?)),
            9 => Ok(Self::Uint16(u16::from_le_bytes(cursor.read_array()?))),
            10 => Ok(Self::Uint32(u32::from_le_bytes(cursor.read_array()?))),
            11 => Ok(Self::Uint64(u64::from_le_bytes(cursor.read_array()?))),
            12 => Ok(Self::Uint128(u128::from_le_bytes(cursor.read_array()?))),
            #[cfg(feature = "u256")]
            13 => {
                let bytes = cursor.read_array::<32>()?;
                Ok(Self::Uint256(Uint256::new(ethnum::U256::from_le_bytes(
                    bytes,
                ))))
            }
            #[cfg(feature = "f16")]
            14 => Ok(Self::Float16(half::f16::from_bits(u16::from_le_bytes(
                cursor.read_array()?,
            )))),
            15 => Ok(Self::Float32(f32::from_le_bytes(cursor.read_array()?))),
            16 => Ok(Self::Float64(f64::from_le_bytes(cursor.read_array()?))),
            #[cfg(feature = "decimal")]
            17 => cursor.read_decimal().map(Self::Decimal),
            18 => Ok(Self::Text(cursor.read_string()?)),
            19 => Ok(Self::Bytes(cursor.read_len_prefixed_bytes()?.to_vec())),
            38 => Ok(Self::Uuid(Uuid::from_bytes(cursor.read_array()?))),
            40 => cursor.read_network().map(Self::Inet),
            41 => cursor.read_network().map(Self::Cidr),
            39 => Json::from_bytes(cursor.read_len_prefixed_bytes()?)
                .map(Self::Json)
                .map_err(|_| ValueBinaryError::InvalidJson),
            42 => TsVector::from_bytes(cursor.read_len_prefixed_bytes()?)
                .map(Self::TsVector)
                .ok_or(ValueBinaryError::InvalidSearch),
            43 => TsQuery::from_bytes(cursor.read_len_prefixed_bytes()?)
                .map(Self::TsQuery)
                .ok_or(ValueBinaryError::InvalidSearch),
            44 => Vector::from_bytes(cursor.read_len_prefixed_bytes()?)
                .map(Self::Vector)
                .ok_or(ValueBinaryError::InvalidVector),
            20 => Ok(Self::Date(i32::from_le_bytes(cursor.read_array()?))),
            21 => Ok(Self::Time(u64::from_le_bytes(cursor.read_array()?))),
            22 => Ok(Self::LocalTime(u64::from_le_bytes(cursor.read_array()?))),
            tag if DATE_TIME.has(tag) => {
                let (s, n) = read_moment(cursor, DATE_TIME, tag)?;
                Ok(Self::DateTime(s, n))
            }
            tag if LOCAL_DATE_TIME.has(tag) => {
                let (s, n) = read_moment(cursor, LOCAL_DATE_TIME, tag)?;
                Ok(Self::LocalDateTime(s, n))
            }
            tag if ZONED_DATE_TIME.has(tag) => {
                let (s, n) = read_moment(cursor, ZONED_DATE_TIME, tag)?;
                let tz = i32::from_le_bytes(cursor.read_array()?);
                Ok(Self::ZonedDateTime(s, n, tz))
            }
            26 => Ok(Self::ZonedTime(
                u64::from_le_bytes(cursor.read_array()?),
                i32::from_le_bytes(cursor.read_array()?),
            )),
            27 => Ok(Self::Duration(
                i32::from_le_bytes(cursor.read_array()?),
                i64::from_le_bytes(cursor.read_array()?),
            )),
            28 => {
                let len = cursor.read_len()?;
                let mut items = Vec::with_capacity(cursor.bounded_capacity(len));
                for _ in 0..len {
                    items.push(Self::decode_binary_from(cursor, decode, depth + 1)?);
                }
                Ok(Self::List(items))
            }
            29 => {
                let len = cursor.read_len()?;
                let mut items = Vec::with_capacity(cursor.bounded_capacity(len));
                for _ in 0..len {
                    let tag = cursor.read_u8()?;
                    let item = match tag {
                        0 => PathElement::Vertex(cursor.read_len_prefixed_bytes()?.to_vec().into()),
                        1 => PathElement::Edge(cursor.read_len_prefixed_bytes()?.to_vec().into()),
                        other => return Err(ValueBinaryError::InvalidTag(other)),
                    };
                    items.push(item);
                }
                Ok(Self::Path(items))
            }
            30 => {
                let len = cursor.read_len()?;
                let mut fields = Vec::with_capacity(cursor.bounded_capacity(len));
                for _ in 0..len {
                    let key = cursor.read_string()?;
                    let value = Self::decode_binary_from(cursor, decode, depth + 1)?;
                    fields.push((key, value));
                }
                Ok(Self::Record(fields))
            }
            #[cfg(feature = "f128")]
            31 => {
                let bytes = cursor.read_array::<16>()?;
                let bits = u128::from_le_bytes(bytes);
                Ok(Self::Float128(f128::from_bits(bits)))
            }
            #[cfg(feature = "f256")]
            32 => {
                let bytes = cursor.read_array::<32>()?;
                Ok(Self::Float256(f256::f256::from_le_bytes(bytes)))
            }
            33 => {
                let kind = cursor.read_u8()?;
                let payload = cursor.read_len_prefixed_bytes()?;
                let ext = decode.decode_extension_compact(kind, payload)?;
                Ok(Self::Extension(ext))
            }
            34 => {
                let len = cursor.read_u8()? as usize;
                let slice = cursor.read_exact_slice(len)?;
                let ext = decode.decode_extension_short_blob(slice)?;
                Ok(Self::Extension(ext))
            }
            tag => Err(ValueBinaryError::InvalidTag(tag)),
        }
    }

    /// Extract value as i64 (works for Int8 through Int64; Int128/Int256 if in range).
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int8(v) => Some(i64::from(*v)),
            Self::Int16(v) => Some(i64::from(*v)),
            Self::Int32(v) => Some(i64::from(*v)),
            Self::Int64(v) => Some(*v),
            Self::Int128(v) => i64::try_from(*v).ok(),
            #[cfg(feature = "i256")]
            Self::Int256(v) => v.0.try_into().ok(),
            _ => None,
        }
    }

    /// Extract value as i128 (works for Int8 through Int128).
    #[must_use]
    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Self::Int8(v) => Some(i128::from(*v)),
            Self::Int16(v) => Some(i128::from(*v)),
            Self::Int32(v) => Some(i128::from(*v)),
            Self::Int64(v) => Some(i128::from(*v)),
            Self::Int128(v) => Some(*v),
            _ => None,
        }
    }

    /// Extract value as u128 (works for Uint8 through Uint128).
    #[must_use]
    pub fn as_u128(&self) -> Option<u128> {
        match self {
            Self::Uint8(v) => Some(u128::from(*v)),
            Self::Uint16(v) => Some(u128::from(*v)),
            Self::Uint32(v) => Some(u128::from(*v)),
            Self::Uint64(v) => Some(u128::from(*v)),
            Self::Uint128(v) => Some(*v),
            _ => None,
        }
    }

    /// Extract an integer value as i256, when the value can be represented as signed 256-bit.
    #[cfg(any(feature = "i256", feature = "u256"))]
    pub fn as_i256(&self) -> Option<ethnum::I256> {
        match self {
            #[cfg(feature = "i256")]
            Self::Int256(v) => Some(v.0),
            #[cfg(feature = "u256")]
            Self::Uint256(v) => ethnum::I256::try_from(v.0).ok(),
            value => value
                .as_i128()
                .map(ethnum::I256::from)
                .or_else(|| value.as_u128().map(ethnum::I256::from)),
        }
    }

    /// Extract an integer value as u256, when the value can be represented as unsigned 256-bit.
    #[cfg(any(feature = "i256", feature = "u256"))]
    pub fn as_u256(&self) -> Option<ethnum::U256> {
        match self {
            #[cfg(feature = "u256")]
            Self::Uint256(v) => Some(v.0),
            #[cfg(feature = "i256")]
            Self::Int256(v) if !v.0.is_negative() => Some(v.0.as_u256()),
            value => value.as_u128().map(ethnum::U256::from).or_else(|| {
                value
                    .as_i128()
                    .and_then(|value| u128::try_from(value).ok())
                    .map(ethnum::U256::from)
            }),
        }
    }

    /// Convert numeric values to f128 when the `f128` feature is enabled.
    #[cfg(all(feature = "f128", feature = "f256"))]
    fn finite_f256_to_f128(v: f256::f256) -> Option<f128> {
        if !v.is_finite() {
            return None;
        }
        i128::try_from(&v)
            .ok()
            .map(|i| i as f128)
            .or_else(|| u128::try_from(&v).ok().map(|u| u as f128))
            // Last resort when not extractable as i128/u128; full significand narrowing is out of scope.
            .or_else(|| v.to_string().parse::<f64>().ok().map(|x| x as f128))
    }

    #[cfg(all(feature = "f128", any(feature = "i256", feature = "u256")))]
    fn i256_to_f128(v: ethnum::I256) -> Option<f128> {
        i128::try_from(v)
            .ok()
            .map(|i| i as f128)
            .or_else(|| {
                #[cfg(feature = "f256")]
                {
                    // Stable Rust has no f128::FromStr; decimal f256 parse preserves integers
                    // beyond f64 mantissa before narrowing to f128.
                    v.to_string()
                        .parse::<f256::f256>()
                        .ok()
                        .and_then(Self::finite_f256_to_f128)
                }
                #[cfg(not(feature = "f256"))]
                {
                    None
                }
            })
            .or_else(|| finite_f64_to_f128(v.as_f64()))
    }

    #[cfg(all(feature = "f128", any(feature = "i256", feature = "u256")))]
    fn u256_to_f128(v: ethnum::U256) -> Option<f128> {
        u128::try_from(v)
            .ok()
            .map(|u| u as f128)
            .or_else(|| {
                #[cfg(feature = "f256")]
                {
                    v.to_string()
                        .parse::<f256::f256>()
                        .ok()
                        .and_then(Self::finite_f256_to_f128)
                }
                #[cfg(not(feature = "f256"))]
                {
                    None
                }
            })
            .or_else(|| finite_f64_to_f128(v.as_f64()))
    }

    /// Convert numeric values to f128 when the `f128` feature is enabled.
    #[cfg(feature = "f128")]
    #[must_use]
    pub fn as_f128(&self) -> Option<f128> {
        match self {
            Self::Float128(v) => Some(*v),
            #[cfg(feature = "f256")]
            Self::Float256(_) => None,
            value if value.is_signed_int() => {
                value.as_i128().map(|value| value as f128).or_else(|| {
                    #[cfg(any(feature = "i256", feature = "u256"))]
                    {
                        value.as_i256().and_then(Self::i256_to_f128)
                    }
                    #[cfg(not(any(feature = "i256", feature = "u256")))]
                    {
                        None
                    }
                })
            }
            value if value.is_unsigned_int() => {
                value.as_u128().map(|value| value as f128).or_else(|| {
                    #[cfg(any(feature = "i256", feature = "u256"))]
                    {
                        value.as_u256().and_then(Self::u256_to_f128)
                    }
                    #[cfg(not(any(feature = "i256", feature = "u256")))]
                    {
                        None
                    }
                })
            }
            value => value.as_f64().map(|value| value as f128),
        }
    }

    /// Convert numeric values to f256 when the `f256` feature is enabled.
    #[cfg(feature = "f256")]
    #[must_use]
    pub fn as_f256(&self) -> Option<f256::f256> {
        match self {
            Self::Float256(v) => Some(*v),
            #[cfg(feature = "f128")]
            Self::Float128(_) => self
                .as_f64()
                .and_then(|value| value.to_string().parse::<f256::f256>().ok()),
            #[cfg(feature = "decimal")]
            Self::Decimal(v) => v.to_string().parse::<f256::f256>().ok(),
            value if value.is_signed_int() => {
                #[cfg(any(feature = "i256", feature = "u256"))]
                {
                    value
                        .as_i256()
                        .and_then(|value| value.to_string().parse::<f256::f256>().ok())
                }
                #[cfg(not(any(feature = "i256", feature = "u256")))]
                {
                    None
                }
            }
            value if value.is_unsigned_int() => {
                #[cfg(any(feature = "i256", feature = "u256"))]
                {
                    value
                        .as_u256()
                        .and_then(|value| value.to_string().parse::<f256::f256>().ok())
                }
                #[cfg(not(any(feature = "i256", feature = "u256")))]
                {
                    None
                }
            }
            #[cfg(feature = "f16")]
            Self::Float16(v) => Some(f256::f256::from(v.to_f64())),
            Self::Float32(v) => Some(f256::f256::from(*v)),
            Self::Float64(v) => Some(f256::f256::from(*v)),
            _ => None,
        }
    }

    /// Convert any numeric variant to f64.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int8(v) => Some(f64::from(*v)),
            Self::Int16(v) => Some(f64::from(*v)),
            Self::Int32(v) => Some(f64::from(*v)),
            Self::Int64(v) => Some(*v as f64),
            Self::Int128(v) => Some(*v as f64),
            #[cfg(feature = "i256")]
            Self::Int256(v) => Some(v.0.as_f64()),
            Self::Uint8(v) => Some(f64::from(*v)),
            Self::Uint16(v) => Some(f64::from(*v)),
            Self::Uint32(v) => Some(f64::from(*v)),
            Self::Uint64(v) => Some(*v as f64),
            Self::Uint128(v) => Some(*v as f64),
            #[cfg(feature = "u256")]
            Self::Uint256(v) => Some(v.0.as_f64()),
            #[cfg(feature = "f16")]
            Self::Float16(v) => Some(v.to_f64()),
            Self::Float32(v) => Some(f64::from(*v)),
            Self::Float64(v) => Some(*v),
            #[cfg(feature = "f128")]
            Self::Float128(v) => Some(*v as f64),
            #[cfg(feature = "f256")]
            Self::Float256(v) => {
                // f256 → f64 via string roundtrip (no direct cast available)
                v.to_string().parse::<f64>().ok()
            }
            #[cfg(feature = "decimal")]
            Self::Decimal(v) => Some(v.to_f64()),
            _ => None,
        }
    }

    /// Returns true for Int8..Int256.
    #[must_use]
    pub fn is_signed_int(&self) -> bool {
        matches!(
            self,
            Self::Int8(_) | Self::Int16(_) | Self::Int32(_) | Self::Int64(_) | Self::Int128(_)
        ) || {
            #[cfg(feature = "i256")]
            {
                matches!(self, Self::Int256(_))
            }
            #[cfg(not(feature = "i256"))]
            false
        }
    }

    /// Returns true for Uint8..Uint256.
    #[must_use]
    pub fn is_unsigned_int(&self) -> bool {
        matches!(
            self,
            Self::Uint8(_) | Self::Uint16(_) | Self::Uint32(_) | Self::Uint64(_) | Self::Uint128(_)
        ) || {
            #[cfg(feature = "u256")]
            {
                matches!(self, Self::Uint256(_))
            }
            #[cfg(not(feature = "u256"))]
            false
        }
    }

    /// Returns true for any integer variant.
    #[must_use]
    pub fn is_any_int(&self) -> bool {
        self.is_signed_int() || self.is_unsigned_int()
    }

    /// Returns the bit width for integer variants (8, 16, 32, 64, 128, 256).
    #[must_use]
    pub fn int_width(&self) -> Option<u16> {
        match self {
            Self::Int8(_) | Self::Uint8(_) => Some(8),
            Self::Int16(_) | Self::Uint16(_) => Some(16),
            Self::Int32(_) | Self::Uint32(_) => Some(32),
            Self::Int64(_) | Self::Uint64(_) => Some(64),
            Self::Int128(_) | Self::Uint128(_) => Some(128),
            #[cfg(any(feature = "i256", feature = "u256"))]
            Self::Int256(_) | Self::Uint256(_) => Some(256),
            _ => None,
        }
    }

    /// Returns true for any float variant (Float16, Float32, Float64, Float128, Float256).
    #[must_use]
    pub fn is_float(&self) -> bool {
        matches!(self, Self::Float32(_) | Self::Float64(_))
            || {
                #[cfg(feature = "f16")]
                {
                    matches!(self, Self::Float16(_))
                }
                #[cfg(not(feature = "f16"))]
                false
            }
            || {
                #[cfg(feature = "f128")]
                {
                    matches!(self, Self::Float128(_))
                }
                #[cfg(not(feature = "f128"))]
                false
            }
            || {
                #[cfg(feature = "f256")]
                {
                    matches!(self, Self::Float256(_))
                }
                #[cfg(not(feature = "f256"))]
                false
            }
    }

    /// Returns true for any numeric variant (integer, float, or decimal).
    #[must_use]
    pub fn is_numeric(&self) -> bool {
        self.is_any_int() || self.is_float() || {
            #[cfg(feature = "decimal")]
            {
                matches!(self, Self::Decimal(_))
            }
            #[cfg(not(feature = "decimal"))]
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::cmp::Ordering;

    use super::*;
    #[cfg(feature = "cmp")]
    use crate::cmp::compare_values;
    use crate::{Any, ExtensionValue};

    #[test]
    fn value_clone_and_eq() {
        let v = Value::Int64(42);
        assert_eq!(v, v.clone());
    }

    #[test]
    fn value_from_impls() {
        assert_eq!(Value::from(42i32), Value::Int32(42));
        assert_eq!(Value::from("hello"), Value::Text("hello".into()));
        assert_eq!(Value::from(true), Value::Bool(true));
    }

    // ── Binary decode: untrusted length must not amplify allocation ───────
    //
    // A length-prefixed collection (List/Path/Record) declares its element
    // count up front. Pre-allocating that count blindly is a memory-blowup DoS:
    // a 5-byte input can request billions of elements and abort the canister.
    // Decoding must instead fail gracefully (EOF) without a giant allocation.

    #[test]
    fn decode_list_with_huge_declared_length_errors_without_oom() {
        // tag 28 (List) + u32 length 0xFFFF_FFFF, but no element bytes follow.
        let bytes = [28u8, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(
            Value::from_binary_bytes(&bytes),
            Err(ValueBinaryError::UnexpectedEof)
        );
    }

    #[test]
    fn decode_record_with_huge_declared_length_errors_without_oom() {
        let bytes = [30u8, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(
            Value::from_binary_bytes(&bytes),
            Err(ValueBinaryError::UnexpectedEof)
        );
    }

    #[test]
    fn a_datetime_is_written_in_the_one_form_it_has() {
        type Datetime = fn(i64, u32) -> Value;
        let kinds: [(Datetime, u8, u8, usize); 3] = [
            (Value::DateTime, 35, 23, 0),
            (Value::LocalDateTime, 36, 24, 0),
            (|s, n| Value::ZonedDateTime(s, n, -3_600), 37, 25, 4),
        ];
        let near = [
            (-9_223_372_037, 145_224_192),
            (-1, 999_999_999),
            (0, 0),
            (1_700_000_000, 1),
            (9_223_372_036, 854_775_807),
        ];
        let far = [
            (i64::MIN, 0),
            (-9_223_372_037, 145_224_191),
            (9_223_372_036, 854_775_808),
            (253_402_300_799, 999_999_999),
        ];
        for (kind, near_tag, far_tag, offset) in kinds {
            for (s, n) in near {
                let value = kind(s, n);
                let bytes = value.to_binary_bytes().expect("encode");
                assert_eq!((bytes[0], bytes.len()), (near_tag, 9 + offset), "{value:?}");
                assert_eq!(Value::from_binary_bytes(&bytes), Ok(value));

                let mut long = vec![far_tag];
                long.extend_from_slice(&s.to_le_bytes());
                long.extend_from_slice(&n.to_le_bytes());
                long.extend_from_slice(&bytes[9..]);
                let refused = Err(ValueBinaryError::InvalidDateTime);
                assert_eq!(
                    Value::from_binary_bytes(&long),
                    refused,
                    "longer than need be"
                );
            }
            for (s, n) in far {
                let value = kind(s, n);
                let bytes = value.to_binary_bytes().expect("encode");
                assert_eq!((bytes[0], bytes.len()), (far_tag, 13 + offset), "{value:?}");
                assert_eq!(Value::from_binary_bytes(&bytes), Ok(value));
            }
            let refused = kind(0, 1_000_000_000).to_binary_bytes();
            assert_eq!(refused, Err(ValueBinaryError::InvalidDateTime));
            let mut whole = vec![far_tag];
            whole.extend_from_slice(&i64::MAX.to_le_bytes());
            whole.extend_from_slice(&1_000_000_000_u32.to_le_bytes());
            whole.extend_from_slice(&vec![0; offset]);
            let refused = Err(ValueBinaryError::InvalidDateTime);
            assert_eq!(Value::from_binary_bytes(&whole), refused, "a whole second");
        }
    }

    #[test]
    fn decode_path_with_huge_declared_length_errors_without_oom() {
        let bytes = [29u8, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(
            Value::from_binary_bytes(&bytes),
            Err(ValueBinaryError::UnexpectedEof)
        );
    }

    #[test]
    fn decode_list_roundtrips_after_capacity_bound() {
        let value = Value::List(vec![Value::Int64(1), Value::Text("x".into())]);
        let bytes = value.to_binary_bytes().expect("encode");
        assert_eq!(Value::from_binary_bytes(&bytes), Ok(value));
    }

    #[test]
    fn decode_deeply_nested_collections_error_without_stack_overflow() {
        // Each level is a single-element List (tag 28, u32 len = 1); the leaf is
        // Null. Far more levels than MAX_BINARY_NESTING_DEPTH, in a few hundred
        // bytes — must be rejected rather than overflowing the stack.
        let mut bytes = Vec::new();
        for _ in 0..(MAX_BINARY_NESTING_DEPTH * 4) {
            bytes.push(28u8);
            bytes.extend_from_slice(&1u32.to_le_bytes());
        }
        bytes.push(0u8); // Null leaf
        assert_eq!(
            Value::from_binary_bytes(&bytes),
            Err(ValueBinaryError::NestingTooDeep)
        );
    }

    #[test]
    fn decode_shallow_nested_collections_still_roundtrip() {
        let mut value = Value::Int64(7);
        for _ in 0..(MAX_BINARY_NESTING_DEPTH / 2) {
            value = Value::List(vec![value]);
        }
        let bytes = value.to_binary_bytes().expect("encode");
        assert_eq!(Value::from_binary_bytes(&bytes), Ok(value));
    }

    #[test]
    fn value_null_from_none() {
        let v: Value = None::<i64>.into();
        assert_eq!(v, Value::Null);
    }

    #[test]
    fn value_helpers() {
        assert_eq!(Value::Int8(42).as_i64(), Some(42));
        assert_eq!(Value::Uint64(100).as_u128(), Some(100));
        assert!(Value::Int32(1).is_signed_int());
        assert!(Value::Uint16(1).is_unsigned_int());
        assert!(Value::Float64(1.0).is_float());
        #[cfg(feature = "decimal")]
        assert!(Value::Decimal(Decimal::from(1_i64)).is_numeric());
    }

    #[test]
    fn value_display() {
        assert_eq!(format!("{}", Value::Null), "NULL");
        assert_eq!(format!("{}", Value::Int64(42)), "42");
        assert_eq!(format!("{}", Value::Text("hello".into())), "hello");
        assert_eq!(format!("{}", Value::Bool(true)), "true");
    }

    #[test]
    fn value_debug() {
        assert_eq!(format!("{:?}", Value::Int64(42)), "Int64(42)");
        assert_eq!(format!("{:?}", Value::Text("hi".into())), "Text(\"hi\")");
    }

    #[test]
    fn as_i64_all_signed() {
        assert_eq!(Value::Int8(-1).as_i64(), Some(-1));
        assert_eq!(Value::Int16(1000).as_i64(), Some(1000));
        assert_eq!(Value::Int32(-100).as_i64(), Some(-100));
        assert_eq!(Value::Int64(i64::MAX).as_i64(), Some(i64::MAX));
        assert_eq!(Value::Int128(42).as_i64(), Some(42));
        assert!(Value::Int128(i128::MAX).as_i64().is_none());
        assert_eq!(Value::Text("x".into()).as_i64(), None);
    }

    #[test]
    fn as_i128_all() {
        assert_eq!(Value::Int8(-1).as_i128(), Some(-1));
        assert_eq!(Value::Int16(200).as_i128(), Some(200));
        assert_eq!(Value::Int32(300).as_i128(), Some(300));
        assert_eq!(Value::Int64(400).as_i128(), Some(400));
        assert_eq!(Value::Int128(i128::MAX).as_i128(), Some(i128::MAX));
        assert_eq!(Value::Float64(1.0).as_i128(), None);
    }

    #[test]
    fn as_u128_all() {
        assert_eq!(Value::Uint8(1).as_u128(), Some(1));
        assert_eq!(Value::Uint16(2).as_u128(), Some(2));
        assert_eq!(Value::Uint32(3).as_u128(), Some(3));
        assert_eq!(Value::Uint64(4).as_u128(), Some(4));
        assert_eq!(Value::Uint128(u128::MAX).as_u128(), Some(u128::MAX));
        assert_eq!(Value::Int64(1).as_u128(), None);
    }

    #[test]
    fn as_f64_integers() {
        assert_eq!(Value::Int8(1).as_f64(), Some(1.0));
        assert_eq!(Value::Int16(2).as_f64(), Some(2.0));
        assert_eq!(Value::Int32(3).as_f64(), Some(3.0));
        assert_eq!(Value::Int64(4).as_f64(), Some(4.0));
        assert_eq!(Value::Int128(5).as_f64(), Some(5.0));
        assert_eq!(Value::Uint8(6).as_f64(), Some(6.0));
        assert_eq!(Value::Uint16(7).as_f64(), Some(7.0));
        assert_eq!(Value::Uint32(8).as_f64(), Some(8.0));
        assert_eq!(Value::Uint64(9).as_f64(), Some(9.0));
        assert_eq!(Value::Uint128(10).as_f64(), Some(10.0));
    }

    #[test]
    fn as_f64_floats() {
        #[cfg(feature = "f16")]
        assert_eq!(Value::Float16(half::f16::from_f64(1.5)).as_f64(), Some(1.5));
        assert_eq!(Value::Float32(2.5).as_f64(), Some(2.5));
        assert_eq!(Value::Float64(3.5).as_f64(), Some(3.5));
        #[cfg(feature = "decimal")]
        assert!(Value::Decimal(Decimal::from(7_i64)).as_f64().is_some());
        assert_eq!(Value::Null.as_f64(), None);
    }

    #[cfg(feature = "f128")]
    #[test]
    fn f128_is_finite_distinguishes_inf_from_large_finite() {
        let inf = f128::from_bits(0x7FFFu128 << 112);
        assert!(!f128_is_finite(inf));
        let nan = f128::from_bits((0x7FFFu128 << 112) | 1);
        assert!(!f128_is_finite(nan));
        let large = f128::from(f64::MAX) * 2.0f128;
        assert!(f128_is_finite(large));
    }

    #[cfg(all(feature = "f128", feature = "i256"))]
    #[test]
    fn as_f128_int256() {
        use crate::types::Int256;
        let v = Value::Int256(Int256::parse("1000000000000000").expect("int256"));
        assert_eq!(v.as_f128(), Some(1_000_000_000_000_000.0f128));
    }

    #[cfg(all(feature = "f128", feature = "f256", feature = "i256"))]
    #[test]
    fn as_f128_int256_beyond_f64_mantissa() {
        use crate::types::Int256;
        // i128 tier: 2^53 + 1 is not exactly representable in f64.
        let int256 = Int256::new(ethnum::I256::from(9_007_199_254_740_993i128));
        let v = Value::Int256(int256);
        let via_f128 = v.as_f128().expect("as_f128");
        let via_f64 = v.as_f64().expect("as_f64") as f128;
        assert_ne!(via_f128, via_f64);
        assert_eq!(via_f128, 9_007_199_254_740_993.0f128);
    }

    #[cfg(all(feature = "f128", feature = "f256", feature = "i256"))]
    #[test]
    fn as_f128_int256_via_f256_tier() {
        use crate::types::Int256;
        // Outside i128 range; low bits beyond f64 mantissa (2^53).
        let int256 = Int256::new(
            ethnum::I256::from(i128::MAX) + ethnum::I256::from(1i128 << 53) + ethnum::I256::from(1),
        );
        let v = Value::Int256(int256);
        let via_f128 = v.as_f128().expect("as_f128 via f256 tier");
        let via_f64 = v.as_f64().expect("as_f64") as f128;
        assert_ne!(via_f128, via_f64);
    }

    #[cfg(all(feature = "f128", feature = "f256", feature = "u256"))]
    #[test]
    fn as_f128_uint256_via_f256_tier() {
        use crate::types::Uint256;
        // Outside u128 range; must route through u256_to_f128 (f256 decimal parse tier).
        let uint256 = Uint256::new(ethnum::U256::from(u128::MAX) + ethnum::U256::from(1u8));
        let v = Value::Uint256(uint256);
        assert!(v.as_u128().is_none());
        let via_f128 = v.as_f128().expect("as_f128 via f256 tier");
        assert!(f128_is_finite(via_f128));
    }

    #[test]
    fn is_signed_int_all() {
        assert!(Value::Int8(0).is_signed_int());
        assert!(Value::Int16(0).is_signed_int());
        assert!(Value::Int64(0).is_signed_int());
        assert!(Value::Int128(0).is_signed_int());
        assert!(!Value::Uint8(0).is_signed_int());
        assert!(!Value::Float64(0.0).is_signed_int());
    }

    #[test]
    fn is_unsigned_int_all() {
        assert!(Value::Uint8(0).is_unsigned_int());
        assert!(Value::Uint32(0).is_unsigned_int());
        assert!(Value::Uint64(0).is_unsigned_int());
        assert!(Value::Uint128(0).is_unsigned_int());
        assert!(!Value::Int8(0).is_unsigned_int());
    }

    #[test]
    fn is_any_int_and_width() {
        assert!(Value::Int32(0).is_any_int());
        assert!(Value::Uint64(0).is_any_int());
        assert!(!Value::Float64(0.0).is_any_int());

        assert_eq!(Value::Int8(0).int_width(), Some(8));
        assert_eq!(Value::Uint16(0).int_width(), Some(16));
        assert_eq!(Value::Int32(0).int_width(), Some(32));
        assert_eq!(Value::Uint64(0).int_width(), Some(64));
        assert_eq!(Value::Int128(0).int_width(), Some(128));
        assert_eq!(Value::Float64(0.0).int_width(), None);
    }

    #[test]
    fn is_float_variants() {
        #[cfg(feature = "f16")]
        assert!(Value::Float16(half::f16::ZERO).is_float());
        assert!(Value::Float32(0.0).is_float());
        assert!(!Value::Int32(0).is_float());
    }

    #[test]
    fn is_numeric_all() {
        assert!(Value::Int8(0).is_numeric());
        assert!(Value::Uint64(0).is_numeric());
        assert!(Value::Float32(0.0).is_numeric());
        #[cfg(feature = "decimal")]
        assert!(Value::Decimal(Decimal::from(0_i64)).is_numeric());
        assert!(!Value::Text("x".into()).is_numeric());
        assert!(!Value::Null.is_numeric());
    }

    #[test]
    fn from_impls_comprehensive() {
        assert_eq!(Value::from(1i8), Value::Int8(1));
        assert_eq!(Value::from(2i16), Value::Int16(2));
        assert_eq!(Value::from(3i64), Value::Int64(3));
        assert_eq!(Value::from(4i128), Value::Int128(4));
        assert_eq!(Value::from(5u8), Value::Uint8(5));
        assert_eq!(Value::from(6u16), Value::Uint16(6));
        assert_eq!(Value::from(7u32), Value::Uint32(7));
        assert_eq!(Value::from(8u64), Value::Uint64(8));
        assert_eq!(Value::from(9u128), Value::Uint128(9));
        assert_eq!(Value::from(1.0f32), Value::Float32(1.0));
        assert_eq!(Value::from(2.0f64), Value::Float64(2.0));
        assert_eq!(Value::from(vec![1u8, 2]), Value::Bytes(vec![1, 2]));
        #[cfg(feature = "decimal")]
        assert_eq!(
            Value::from(Decimal::from(1_i64)),
            Value::Decimal(Decimal::from(1_i64))
        );
        let v: Value = Some(42i64).into();
        assert_eq!(v, Value::Int64(42));
    }

    #[test]
    fn display_more_variants() {
        assert_eq!(format!("{}", Value::Int8(1)), "1");
        assert_eq!(format!("{}", Value::Uint32(100)), "100");
        assert_eq!(format!("{}", Value::Float32(1.5)), "1.5");
        assert_eq!(format!("{}", Value::Bytes(vec![0xAB, 0xCD])), "0xabcd");
        assert_eq!(
            format!("{}", Value::List(vec![Value::Int64(1), Value::Int64(2)])),
            "[1, 2]"
        );
        assert_eq!(format!("{}", Value::List(vec![])), "[]");
        assert!(format!("{}", Value::Path(vec![])).contains("path"));
        assert_eq!(
            format!("{}", Value::Record(vec![("a".into(), Value::Int64(1))])),
            "{a: 1}"
        );
    }

    #[test]
    fn debug_more_variants() {
        assert_eq!(format!("{:?}", Value::Null), "Null");
        assert_eq!(format!("{:?}", Value::Bool(false)), "Bool(false)");
        assert_eq!(format!("{:?}", Value::Uint8(1)), "Uint8(1)");
        assert_eq!(format!("{:?}", Value::Float32(1.0)), "Float32(1)");
        assert!(format!("{:?}", Value::Bytes(vec![1, 2])).contains("Bytes"));
        assert!(format!("{:?}", Value::List(vec![])).contains("List"));
        assert!(format!("{:?}", Value::Record(vec![])).contains("Record"));
        assert!(format!("{:?}", Value::Date(0)).contains("Date"));
        assert!(format!("{:?}", Value::Duration(1, 2)).contains("Duration"));
    }

    #[test]
    fn clone_all_variants() {
        #[allow(unused_mut, reason = "pushes below are feature-gated")]
        let mut values: Vec<Value> = vec![
            Value::Null,
            Value::Bool(true),
            Value::Int8(1),
            Value::Int16(2),
            Value::Int32(3),
            Value::Int64(4),
            Value::Int128(5),
            Value::Uint8(1),
            Value::Uint16(2),
            Value::Uint32(3),
            Value::Uint64(4),
            Value::Uint128(5),
            Value::Float32(1.0),
            Value::Float64(1.0),
            Value::Text("hi".into()),
            Value::Bytes(vec![1]),
            Value::Date(0),
            Value::Time(0),
            Value::LocalTime(0),
            Value::DateTime(0, 0),
            Value::LocalDateTime(0, 0),
            Value::ZonedDateTime(0, 0, 0),
            Value::ZonedTime(0, 0),
            Value::Duration(0, 0),
            Value::List(vec![]),
            Value::Path(vec![]),
            Value::Record(vec![]),
        ];
        #[cfg(feature = "f16")]
        values.push(Value::Float16(half::f16::from_f64(1.0)));
        #[cfg(feature = "decimal")]
        values.push(Value::Decimal(Decimal::from(1_i64)));
        for v in &values {
            assert_eq!(v, &v.clone());
        }
    }

    #[test]
    fn eq_different_types() {
        assert_ne!(Value::Int32(1), Value::Int64(1));
        assert_ne!(Value::Int32(1), Value::Null);
        assert_ne!(Value::Text("a".into()), Value::Int32(1));
    }

    #[test]
    fn display_temporal() {
        let _ = format!("{}", Value::Date(0));
        let _ = format!("{}", Value::Time(0));
        let _ = format!("{}", Value::LocalTime(0));
        let _ = format!("{}", Value::DateTime(0, 0));
        let _ = format!("{}", Value::LocalDateTime(0, 0));
        let _ = format!("{}", Value::ZonedDateTime(0, 0, 3600));
        let _ = format!("{}", Value::ZonedDateTime(0, 0, 0));
        let _ = format!("{}", Value::ZonedTime(0, -3600));
        let _ = format!("{}", Value::Duration(1, 1_000_000_000));
    }

    // ---- Additional coverage tests ----

    #[test]
    fn display_temporal_values_verify() {
        assert_eq!(format!("{}", Value::Date(0)), "1970-01-01");
        assert_eq!(format!("{}", Value::Time(52_200_000_000_000)), "14:30:00");
        assert_eq!(
            format!("{}", Value::LocalTime(52_200_000_000_000)),
            "14:30:00"
        );
        assert_eq!(
            format!(
                "{}",
                Value::DateTime(19797 * 86400 + 14 * 3600 + 30 * 60, 0)
            ),
            "2024-03-15T14:30:00Z"
        );
        assert_eq!(
            format!(
                "{}",
                Value::LocalDateTime(19797 * 86400 + 14 * 3600 + 30 * 60, 0)
            ),
            "2024-03-15T14:30:00"
        );
        // ZonedDateTime with positive offset
        let zdt = format!("{}", Value::ZonedDateTime(0, 0, 9 * 3600));
        assert_eq!(zdt, "1970-01-01T09:00:00+09:00");
        // ZonedDateTime with zero offset uses Z
        let zdt_z = format!("{}", Value::ZonedDateTime(0, 0, 0));
        assert_eq!(zdt_z, "1970-01-01T00:00:00Z");
        // An offset of seconds too
        let old = format!("{}", Value::ZonedTime(0, -(7 * 3600 + 52 * 60 + 58)));
        assert_eq!(old, "00:00:00-07:52:58");
        // ZonedTime with negative offset
        let zt = format!("{}", Value::ZonedTime(52_200_000_000_000, -5 * 3600));
        assert!(zt.contains("-05:00"));
        // ZonedTime with zero offset
        let zt_z = format!("{}", Value::ZonedTime(0, 0));
        assert!(zt_z.contains('Z'));
        // Duration display
        assert_eq!(format!("{}", Value::Duration(0, 0)), "P0D");
        assert_eq!(format!("{}", Value::Duration(14, 0)), "P1Y2M");
    }

    #[test]
    fn display_bytes_empty() {
        assert_eq!(format!("{}", Value::Bytes(vec![])), "0x");
    }

    #[test]
    fn display_list_multiple_items() {
        let list = Value::List(vec![Value::Int64(1), Value::Int64(2), Value::Int64(3)]);
        assert_eq!(format!("{list}"), "[1, 2, 3]");
    }

    #[test]
    fn display_record_multiple_fields() {
        let rec = Value::Record(vec![
            ("a".into(), Value::Int64(1)),
            ("b".into(), Value::Text("hello".into())),
        ]);
        assert_eq!(format!("{rec}"), "{a: 1, b: hello}");
    }

    #[test]
    fn display_record_empty() {
        assert_eq!(format!("{}", Value::Record(vec![])), "{}");
    }

    #[test]
    fn debug_all_temporal_variants() {
        assert!(format!("{:?}", Value::Time(0)).contains("Time"));
        assert!(format!("{:?}", Value::LocalTime(0)).contains("LocalTime"));
        assert!(format!("{:?}", Value::DateTime(0, 0)).contains("DateTime"));
        assert!(format!("{:?}", Value::LocalDateTime(0, 0)).contains("LocalDateTime"));
        assert!(format!("{:?}", Value::ZonedDateTime(0, 0, 0)).contains("ZonedDateTime"));
        assert!(format!("{:?}", Value::ZonedTime(0, 0)).contains("ZonedTime"));
        assert!(format!("{:?}", Value::Path(vec![])).contains("Path"));
    }

    #[test]
    fn debug_integer_variants() {
        assert_eq!(format!("{:?}", Value::Int8(1)), "Int8(1)");
        assert_eq!(format!("{:?}", Value::Int16(2)), "Int16(2)");
        assert_eq!(format!("{:?}", Value::Int32(3)), "Int32(3)");
        assert_eq!(format!("{:?}", Value::Int128(5)), "Int128(5)");
        assert_eq!(format!("{:?}", Value::Uint16(2)), "Uint16(2)");
        assert_eq!(format!("{:?}", Value::Uint32(3)), "Uint32(3)");
        assert_eq!(format!("{:?}", Value::Uint64(4)), "Uint64(4)");
        assert_eq!(format!("{:?}", Value::Uint128(5)), "Uint128(5)");
        #[cfg(feature = "f16")]
        assert!(format!("{:?}", Value::Float16(half::f16::from_f64(1.0))).contains("Float16"));
        #[cfg(feature = "decimal")]
        assert!(format!("{:?}", Value::Decimal(Decimal::from(1_i64))).contains("Decimal"));
    }

    #[test]
    fn display_integer_variants() {
        assert_eq!(format!("{}", Value::Int16(100)), "100");
        assert_eq!(format!("{}", Value::Int128(999)), "999");
        assert_eq!(format!("{}", Value::Uint8(255)), "255");
        assert_eq!(format!("{}", Value::Uint16(1000)), "1000");
        assert_eq!(format!("{}", Value::Uint64(42)), "42");
        assert_eq!(format!("{}", Value::Uint128(99)), "99");
        #[cfg(feature = "f16")]
        assert_eq!(
            format!("{}", Value::Float16(half::f16::from_f64(1.5))),
            "1.5"
        );
        #[cfg(feature = "decimal")]
        let _ = format!("{}", Value::Decimal(Decimal::from(42_i64)));
    }

    #[cfg(feature = "i256")]
    #[test]
    fn as_i64_int256() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(42)));
        assert_eq!(v.as_i64(), Some(42));
        // Int256 out of i64 range
        let big = Value::Int256(Int256::new(ethnum::I256::MAX));
        assert!(big.as_i64().is_none());
    }

    #[cfg(all(feature = "i256", feature = "u256"))]
    #[test]
    fn as_f64_int256_uint256() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(100)));
        assert_eq!(v.as_f64(), Some(100.0));
        let u = Value::Uint256(Uint256::new(ethnum::U256::new(200)));
        assert_eq!(u.as_f64(), Some(200.0));
    }

    #[cfg(all(feature = "i256", feature = "u256"))]
    #[test]
    fn int_width_256() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(0)));
        assert_eq!(v.int_width(), Some(256));
        let u = Value::Uint256(Uint256::new(ethnum::U256::new(0)));
        assert_eq!(u.int_width(), Some(256));
        assert_eq!(Value::Uint128(0).int_width(), Some(128));
    }

    #[cfg(feature = "i256")]
    #[test]
    fn is_signed_int_256() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(0)));
        assert!(v.is_signed_int());
        assert!(v.is_any_int());
        assert!(v.is_numeric());
    }

    #[cfg(feature = "u256")]
    #[test]
    fn is_unsigned_int_256() {
        let u = Value::Uint256(Uint256::new(ethnum::U256::new(0)));
        assert!(u.is_unsigned_int());
        assert!(u.is_any_int());
        assert!(u.is_numeric());
        assert!(!u.is_signed_int());
        assert!(Value::Uint16(0).is_unsigned_int());
    }

    #[test]
    fn eq_same_type_temporal() {
        assert_eq!(Value::Date(100), Value::Date(100));
        assert_ne!(Value::Date(100), Value::Date(200));
        assert_eq!(Value::Time(1000), Value::Time(1000));
        assert_ne!(Value::Time(1000), Value::Time(2000));
        assert_eq!(Value::LocalTime(1000), Value::LocalTime(1000));
        assert_ne!(Value::LocalTime(1000), Value::LocalTime(2000));
        assert_eq!(Value::DateTime(100, 0), Value::DateTime(100, 0));
        assert_ne!(Value::DateTime(100, 0), Value::DateTime(100, 1));
        assert_eq!(Value::LocalDateTime(100, 0), Value::LocalDateTime(100, 0));
        assert_ne!(Value::LocalDateTime(100, 0), Value::LocalDateTime(200, 0));
        assert_eq!(
            Value::ZonedDateTime(100, 0, 3600),
            Value::ZonedDateTime(100, 0, 3600)
        );
        assert_ne!(
            Value::ZonedDateTime(100, 0, 3600),
            Value::ZonedDateTime(100, 0, 7200)
        );
        assert_eq!(Value::ZonedTime(1000, 3600), Value::ZonedTime(1000, 3600));
        assert_ne!(Value::ZonedTime(1000, 3600), Value::ZonedTime(1000, 7200));
        assert_eq!(Value::Duration(1, 100), Value::Duration(1, 100));
        assert_ne!(Value::Duration(1, 100), Value::Duration(2, 100));
    }

    #[test]
    fn eq_same_type_constructed() {
        assert_eq!(
            Value::List(vec![Value::Int64(1)]),
            Value::List(vec![Value::Int64(1)])
        );
        assert_ne!(
            Value::List(vec![Value::Int64(1)]),
            Value::List(vec![Value::Int64(2)])
        );
        assert_eq!(
            Value::Record(vec![("a".into(), Value::Int64(1))]),
            Value::Record(vec![("a".into(), Value::Int64(1))])
        );
        assert_ne!(
            Value::Record(vec![("a".into(), Value::Int64(1))]),
            Value::Record(vec![("b".into(), Value::Int64(1))])
        );
        use crate::types::PathElement;
        assert_eq!(
            Value::Path(vec![PathElement::Vertex(vec![1].into())]),
            Value::Path(vec![PathElement::Vertex(vec![1].into())])
        );
        assert_ne!(
            Value::Path(vec![PathElement::Vertex(vec![1].into())]),
            Value::Path(vec![PathElement::Vertex(vec![2].into())])
        );
    }

    #[test]
    fn eq_float_variants() {
        #[cfg(feature = "f16")]
        assert_eq!(
            Value::Float16(half::f16::from_f64(1.0)),
            Value::Float16(half::f16::from_f64(1.0))
        );
        #[cfg(feature = "f16")]
        assert_ne!(
            Value::Float16(half::f16::from_f64(1.0)),
            Value::Float16(half::f16::from_f64(2.0))
        );
        assert_eq!(Value::Float32(1.0), Value::Float32(1.0));
        assert_ne!(Value::Float32(1.0), Value::Float32(2.0));
        #[cfg(feature = "decimal")]
        assert_eq!(
            Value::Decimal(Decimal::from(1_i64)),
            Decimal::from(1_i64).into()
        );
    }

    #[test]
    fn eq_bytes_text() {
        assert_eq!(Value::Bytes(vec![1, 2]), Value::Bytes(vec![1, 2]));
        assert_ne!(Value::Bytes(vec![1, 2]), Value::Bytes(vec![3, 4]));
        assert_eq!(Value::Text("a".into()), Value::Text("a".into()));
        assert_ne!(Value::Text("a".into()), Value::Text("b".into()));
    }

    #[cfg(all(feature = "i256", feature = "u256"))]
    #[test]
    fn eq_256_variants() {
        let a = Value::Int256(Int256::new(ethnum::I256::new(42)));
        let b = Value::Int256(Int256::new(ethnum::I256::new(42)));
        let c = Value::Int256(Int256::new(ethnum::I256::new(99)));
        assert_eq!(a, b);
        assert_ne!(a, c);

        let ua = Value::Uint256(Uint256::new(ethnum::U256::new(42)));
        let ub = Value::Uint256(Uint256::new(ethnum::U256::new(42)));
        let uc = Value::Uint256(Uint256::new(ethnum::U256::new(99)));
        assert_eq!(ua, ub);
        assert_ne!(ua, uc);
    }

    #[cfg(all(feature = "i256", feature = "u256"))]
    #[test]
    fn display_256_variants() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(42)));
        assert_eq!(format!("{v}"), "42");
        assert!(format!("{v:?}").contains("Int256"));

        let u = Value::Uint256(Uint256::new(ethnum::U256::new(99)));
        assert_eq!(format!("{u}"), "99");
        assert!(format!("{u:?}").contains("Uint256"));
    }

    #[cfg(all(feature = "i256", feature = "u256"))]
    #[test]
    fn clone_256_and_temporal() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(42)));
        assert_eq!(v, v.clone());
        let u = Value::Uint256(Uint256::new(ethnum::U256::new(99)));
        assert_eq!(u, u.clone());
    }

    #[test]
    fn display_path_with_elements() {
        use crate::types::PathElement;
        let p = Value::Path(vec![
            PathElement::Vertex(vec![1].into()),
            PathElement::Edge(vec![1, 2].into()),
            PathElement::Vertex(vec![2].into()),
        ]);
        let s = format!("{p}");
        assert!(s.contains("path"));
        assert!(s.contains('3'));
    }

    #[test]
    fn from_string_owned() {
        let s = String::from("hello");
        let v: Value = s.into();
        assert_eq!(v, Value::Text("hello".into()));
    }

    #[test]
    fn from_option_none_various_types() {
        let v: Value = None::<i32>.into();
        assert_eq!(v, Value::Null);
        let v: Value = None::<String>.into();
        assert_eq!(v, Value::Null);
        let v: Value = None::<bool>.into();
        assert_eq!(v, Value::Null);
    }

    #[test]
    fn from_option_some_various() {
        let v: Value = Some(42i32).into();
        assert_eq!(v, Value::Int32(42));
        let v: Value = Some(true).into();
        assert_eq!(v, Value::Bool(true));
        let v: Value = Some("hello").into();
        assert_eq!(v, Value::Text("hello".into()));
    }

    // Test ExtensionValue trait with a mock implementation
    #[derive(Debug, Clone)]
    struct UnencodableExtension;

    impl fmt::Display for UnencodableExtension {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "UnencodableExtension")
        }
    }

    impl ExtensionValue for UnencodableExtension {
        fn type_name(&self) -> &'static str {
            "Unencodable"
        }

        fn clone_box(&self) -> Box<dyn ExtensionValue> {
            Box::new(self.clone())
        }

        fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
            other.as_any().downcast_ref::<Self>().is_some()
        }

        fn cmp_ext(&self, other: &dyn ExtensionValue) -> Option<Ordering> {
            other
                .as_any()
                .downcast_ref::<Self>()
                .map(|_| Ordering::Equal)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    /// Reserved compact kind for [`MockExt`] in tests (not for production use).
    const MOCK_EXT_COMPACT_KIND: u8 = 42;

    #[derive(Debug, Clone)]
    struct MockExt(String);

    impl fmt::Display for MockExt {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "MockExt({})", self.0)
        }
    }

    impl ExtensionValue for MockExt {
        fn type_name(&self) -> &'static str {
            "MockExt"
        }

        fn clone_box(&self) -> Box<dyn ExtensionValue> {
            Box::new(self.clone())
        }

        fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
            if let Some(o) = other.as_any().downcast_ref::<MockExt>() {
                self.0 == o.0
            } else {
                false
            }
        }

        fn cmp_ext(&self, other: &dyn ExtensionValue) -> Option<Ordering> {
            other
                .as_any()
                .downcast_ref::<MockExt>()
                .map(|o| self.0.cmp(&o.0))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn binary_payload(&self) -> Result<Cow<'_, [u8]>, ValueBinaryError> {
            Ok(Cow::Borrowed(self.0.as_bytes()))
        }

        fn compact_kind(&self) -> Option<u8> {
            Some(MOCK_EXT_COMPACT_KIND)
        }
    }

    #[derive(Debug, Clone)]
    struct MockShortBlob(Vec<u8>);

    impl fmt::Display for MockShortBlob {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "MockShortBlob({} bytes)", self.0.len())
        }
    }

    impl ExtensionValue for MockShortBlob {
        fn type_name(&self) -> &'static str {
            "MockShortBlob"
        }

        fn clone_box(&self) -> Box<dyn ExtensionValue> {
            Box::new(self.clone())
        }

        fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
            if let Some(o) = other.as_any().downcast_ref::<MockShortBlob>() {
                self.0 == o.0
            } else {
                false
            }
        }

        fn cmp_ext(&self, other: &dyn ExtensionValue) -> Option<Ordering> {
            other
                .as_any()
                .downcast_ref::<MockShortBlob>()
                .map(|o| self.0.cmp(&o.0))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn short_blob(&self) -> Option<Cow<'_, [u8]>> {
            Some(Cow::Borrowed(self.0.as_slice()))
        }
    }

    struct MockDecode;

    impl ExtensionBinaryDecode for MockDecode {
        fn decode_extension_compact(
            &self,
            kind: u8,
            payload: &[u8],
        ) -> Result<Box<dyn ExtensionValue>, ValueBinaryError> {
            if kind != MOCK_EXT_COMPACT_KIND {
                return Err(ValueBinaryError::UnknownEncodedExtension);
            }
            let s = str::from_utf8(payload).map_err(|_| ValueBinaryError::InvalidUtf8)?;
            Ok(Box::new(MockExt(s.to_owned())))
        }

        fn decode_extension_short_blob(
            &self,
            payload: &[u8],
        ) -> Result<Box<dyn ExtensionValue>, ValueBinaryError> {
            Ok(Box::new(MockShortBlob(payload.to_vec())))
        }
    }

    #[cfg(feature = "cmp")]
    #[derive(Debug, Clone)]
    struct NonOrderableExtension(&'static str);

    #[cfg(feature = "cmp")]
    impl fmt::Display for NonOrderableExtension {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "NonOrderableExtension({})", self.0)
        }
    }

    #[cfg(feature = "cmp")]
    impl ExtensionValue for NonOrderableExtension {
        fn type_name(&self) -> &'static str {
            "NonOrderableExtension"
        }

        fn clone_box(&self) -> Box<dyn ExtensionValue> {
            Box::new(self.clone())
        }

        fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
            other
                .as_any()
                .downcast_ref::<Self>()
                .is_some_and(|o| self.0 == o.0)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[cfg(feature = "cmp")]
    #[test]
    fn extension_ordering_and_sortable_key_are_opt_in() {
        let left = NonOrderableExtension("a");
        let right = NonOrderableExtension("b");
        assert_eq!(left.cmp_ext(&right), None);
        assert_eq!(left.sortable_index_key(), None);
        assert_eq!(
            compare_values(
                &Value::Extension(Box::new(left)),
                &Value::Extension(Box::new(right)),
            ),
            None
        );
    }

    #[cfg(feature = "cmp")]
    #[test]
    fn orderable_extension_controls_compare_values() {
        assert_eq!(
            compare_values(
                &Value::Extension(Box::new(MockExt("a".into()))),
                &Value::Extension(Box::new(MockExt("b".into()))),
            ),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_values(
                &Value::Extension(Box::new(MockExt("b".into()))),
                &Value::Extension(Box::new(MockExt("b".into()))),
            ),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_values(
                &Value::Extension(Box::new(MockExt("c".into()))),
                &Value::Extension(Box::new(MockExt("b".into()))),
            ),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn extension_value_clone_eq_display_debug() {
        let ext = Value::Extension(Box::new(MockExt("hello".into())));
        let ext2 = ext.clone();
        assert_eq!(ext, ext2);

        let ext3 = Value::Extension(Box::new(MockExt("world".into())));
        assert_ne!(ext, ext3);

        assert_eq!(format!("{ext}"), "MockExt(hello)");
        assert!(format!("{ext:?}").contains("Extension"));
        assert!(format!("{ext:?}").contains("MockExt"));
    }

    #[test]
    fn extension_not_eq_different_types() {
        let ext = Value::Extension(Box::new(MockExt("hello".into())));
        assert_ne!(ext, Value::Null);
        assert_ne!(ext, Value::Int64(42));
    }

    #[cfg(feature = "join_hash")]
    #[test]
    fn extension_hash_join_key_aligns_with_eq_for_short_blob_type() {
        #[cfg(feature = "join_hash")]
        use crate::join_hash::hash_value_for_join;
        use std::hash::{DefaultHasher, Hasher};

        let a = Value::Extension(Box::new(MockShortBlob(vec![1, 2, 3])));
        let b = Value::Extension(Box::new(MockShortBlob(vec![1, 2, 3])));
        assert_eq!(a, b);
        let mut ha = DefaultHasher::new();
        let mut hb = DefaultHasher::new();
        hash_value_for_join(&a, &mut ha);
        hash_value_for_join(&b, &mut hb);
        assert_eq!(ha.finish(), hb.finish());
    }

    #[cfg(feature = "join_hash")]
    #[test]
    fn extension_hash_join_key_aligns_with_eq_for_mock_ext_binary_payload() {
        #[cfg(feature = "join_hash")]
        use crate::join_hash::hash_value_for_join;
        use std::hash::{DefaultHasher, Hasher};

        let a = Value::Extension(Box::new(MockExt("same".into())));
        let b = Value::Extension(Box::new(MockExt("same".into())));
        assert_eq!(a, b);
        let mut ha = DefaultHasher::new();
        let mut hb = DefaultHasher::new();
        hash_value_for_join(&a, &mut ha);
        hash_value_for_join(&b, &mut hb);
        assert_eq!(ha.finish(), hb.finish());
    }

    #[test]
    fn a_uuid_is_kept_in_its_16_bytes() {
        let uuid = Value::Uuid(Uuid::from_bytes(*b"0123456789abcdef"));
        let kept = uuid.to_binary_bytes().unwrap();
        assert_eq!(kept.len(), 17);
        assert_eq!(Value::from_binary_bytes(&kept).unwrap(), uuid);
        assert_eq!(uuid.clone(), uuid);
        assert_ne!(uuid, Value::Uuid(Uuid::from_bytes([0; 16])));
        assert_eq!(uuid.to_string(), "30313233-3435-3637-3839-616263646566");
    }

    #[test]
    fn what_a_search_is_of_is_kept_whole() {
        let vector: TsVector = "'fox':3A,7 'jump'".parse().unwrap();
        let query: TsQuery = "fox:*a <2> !( jump | cat )".parse().unwrap();
        let shown = ["'fox':3A,7 'jump'", "'fox':*A <2> !( 'jump' | 'cat' )"];
        let empty = (TsVector::default(), TsQuery::default());
        for (value, shown) in [
            (Value::TsVector(vector), shown[0]),
            (Value::TsQuery(query), shown[1]),
            (Value::TsVector(empty.0), ""),
            (Value::TsQuery(empty.1), ""),
        ] {
            let kept = value.to_binary_bytes().unwrap();
            assert_eq!(Value::from_binary_bytes(&kept).unwrap(), value);
            assert_eq!(value.clone(), value);
            assert_eq!(value.to_string(), shown);
        }
        for tag in [42, 43] {
            let broken = Value::from_binary_bytes(&[tag, 2, 0, 0, 0, 255, 255]);
            assert_eq!(broken, Err(ValueBinaryError::InvalidSearch));
        }
    }

    #[test]
    fn a_vector_is_kept_in_four_bytes_a_number() {
        let value = Value::Vector("[1,-2.5]".parse().unwrap());
        let kept = value.to_binary_bytes().unwrap();
        assert_eq!(kept.len(), 13);
        assert_eq!(Value::from_binary_bytes(&kept).unwrap(), value);
        assert_eq!(value.clone(), value);
        assert_ne!(value, Value::Vector("[1,-2]".parse().unwrap()));
        assert_eq!(value.to_string(), "[1,-2.5]");
        let broken = Value::from_binary_bytes(&[44, 2, 0, 0, 0, 0, 0]);
        assert_eq!(broken, Err(ValueBinaryError::InvalidVector));
    }

    #[test]
    fn an_address_is_kept_in_as_few_bytes_as_it_has() {
        let long = Network::read("2001:db8::1/64").unwrap();
        let short = Network::read_block("10.1").unwrap();
        for (value, bytes, shown) in [
            (Value::Inet(long), 19, "2001:db8::1/64"),
            (Value::Inet(short), 7, "10.1.0.0/16"),
            (Value::Cidr(short), 7, "10.1.0.0/16"),
        ] {
            let kept = value.to_binary_bytes().unwrap();
            assert_eq!(kept.len(), bytes);
            assert_eq!(Value::from_binary_bytes(&kept).unwrap(), value);
            assert_eq!(value.clone(), value);
            assert_eq!(value.to_string(), shown);
        }
        assert_ne!(Value::Inet(short), Value::Inet(long));
        assert_ne!(Value::Cidr(short), Value::Inet(short));
        let host = Network::read("10.1.2.3").unwrap();
        assert_eq!(Value::Inet(host).to_string(), "10.1.2.3");
        assert_eq!(Value::Cidr(host).to_string(), "10.1.2.3/32");
        let broken = Value::from_binary_bytes(&[40, 33, 4, 1, 2, 3, 4]);
        assert_eq!(broken, Err(ValueBinaryError::InvalidNetwork));
        let short = Value::from_binary_bytes(&[41, 8, 4, 1, 2]);
        assert_eq!(short, Err(ValueBinaryError::InvalidNetwork));
    }

    #[test]
    fn binary_value_round_trips_nested_record() {
        let value = Value::Record(vec![
            ("uid".to_owned(), Value::Text("u1".to_owned())),
            ("weight".to_owned(), Value::Int64(5)),
            (
                "flags".to_owned(),
                Value::List(vec![
                    Value::Bool(true),
                    Value::Null,
                    Value::Bytes(vec![1, 2]),
                ]),
            ),
        ]);
        let restored =
            Value::from_binary_bytes(&value.to_binary_bytes().expect("encode")).expect("decode");
        assert_eq!(restored, value);
    }

    #[test]
    fn binary_value_round_trips_path_values() {
        use crate::types::PathElement;

        let values = [
            Value::Path(vec![]),
            Value::Path(vec![PathElement::Vertex(Vec::<u8>::new().into())]),
            Value::Path(vec![PathElement::Edge(vec![0, 1, 2].into())]),
            Value::Path(vec![
                PathElement::Vertex(vec![1].into()),
                PathElement::Edge(vec![2, 3].into()),
                PathElement::Vertex(vec![4, 5, 6].into()),
            ]),
        ];

        for value in values {
            let restored = Value::from_binary_bytes(&value.to_binary_bytes().expect("encode"))
                .expect("decode");
            assert_eq!(restored, value);
        }
    }

    #[cfg(feature = "i256")]
    #[test]
    fn binary_value_int256_fixed_len_roundtrips() {
        let v = Value::Int256(Int256::new(ethnum::I256::new(-123)));
        let bytes = v.to_binary_bytes().expect("encode");
        assert_eq!(bytes.first().copied(), Some(7));
        assert_eq!(bytes.len(), 1 + 32);
        let back = Value::from_binary_bytes(&bytes).expect("decode");
        assert_eq!(back, v);
    }

    #[cfg(feature = "u256")]
    #[test]
    fn binary_value_uint256_fixed_len_roundtrips() {
        let v = Value::Uint256(Uint256::new(ethnum::U256::new(123)));
        let bytes = v.to_binary_bytes().expect("encode");
        assert_eq!(bytes.first().copied(), Some(13));
        assert_eq!(bytes.len(), 1 + 32);
        let back = Value::from_binary_bytes(&bytes).expect("decode");
        assert_eq!(back, v);
    }

    #[cfg(feature = "decimal")]
    #[test]
    fn binary_value_decimal_roundtrips_at_the_length_it_says() {
        let v = Value::Decimal("123.456".parse::<Decimal>().expect("valid decimal"));
        let bytes = v.to_binary_bytes().expect("encode");
        assert_eq!(bytes.first().copied(), Some(17));
        assert_eq!(bytes.len(), 1 + 4);
        let back = Value::from_binary_bytes(&bytes).expect("decode");
        assert_eq!(back, v);
        let list = Value::List(vec![v, Value::Decimal(Decimal::ZERO), Value::Bool(true)]);
        let bytes = list.to_binary_bytes().expect("encode");
        assert_eq!(Value::from_binary_bytes(&bytes), Ok(list));
        assert_eq!(
            Value::from_binary_bytes(&[17]),
            Err(ValueBinaryError::InvalidDecimal)
        );
    }

    #[cfg(feature = "f128")]
    #[test]
    fn binary_value_float128_fixed_len_roundtrips() {
        let v = Value::Float128(f128::from_bits(0));
        let bytes = v.to_binary_bytes().expect("encode");
        assert_eq!(bytes.first().copied(), Some(31));
        assert_eq!(bytes.len(), 1 + 16);
        let back = Value::from_binary_bytes(&bytes).expect("decode");
        assert_eq!(back, v);
    }

    #[cfg(feature = "f256")]
    #[test]
    fn binary_value_float256_fixed_len_roundtrips() {
        let v = Value::Float256(f256::f256::from_le_bytes([0u8; 32]));
        let bytes = v.to_binary_bytes().expect("encode");
        assert_eq!(bytes.first().copied(), Some(32));
        assert_eq!(bytes.len(), 1 + 32);
        let back = Value::from_binary_bytes(&bytes).expect("decode");
        assert_eq!(back, v);
    }

    #[test]
    fn binary_value_rejects_extension_without_binary_payload() {
        let value = Value::Extension(Box::new(UnencodableExtension));
        assert_eq!(
            value.to_binary_bytes().expect_err("extension should fail"),
            ValueBinaryError::InvalidExtensionType
        );
    }

    #[test]
    fn binary_value_extension_compact_uses_tag_33() {
        let bytes = Value::Extension(Box::new(MockExt("hello".into())))
            .to_binary_bytes()
            .expect("encode");
        assert_eq!(bytes.first().copied(), Some(33));
    }

    #[test]
    fn binary_value_extension_short_blob_uses_tag_34() {
        let value = Value::Extension(Box::new(MockShortBlob(vec![1, 2, 3])));
        let bytes = value.to_binary_bytes().expect("encode");
        assert_eq!(bytes.first().copied(), Some(34));
        let back = Value::from_binary_bytes_with_extensions(&bytes, &MockDecode).expect("decode");
        assert_eq!(back, value);
    }

    #[test]
    fn binary_value_extension_round_trips_with_registry() {
        let value = Value::Extension(Box::new(MockExt("hello".into())));
        let bytes = value.to_binary_bytes().expect("encode");
        let back = Value::from_binary_bytes_with_extensions(&bytes, &MockDecode).expect("decode");
        assert_eq!(back, value);
    }

    #[test]
    fn binary_value_from_binary_bytes_rejects_extension_without_registry() {
        let value = Value::Extension(Box::new(MockExt("x".into())));
        let bytes = value.to_binary_bytes().expect("encode");
        assert_eq!(
            Value::from_binary_bytes(&bytes).expect_err("deny extensions"),
            ValueBinaryError::UnknownEncodedExtension
        );
    }

    #[cfg(feature = "rkyv")]
    static MOCK_DECODE_FOR_RKYV: MockDecode = MockDecode;

    /// [`crate::rkyv_support::ExtensionBinaryWire`] path round-trips when a thread-local decoder is installed.
    #[cfg(feature = "rkyv")]
    #[test]
    fn extension_rkyv_roundtrips_with_thread_decode_override() {
        let _guard = crate::rkyv_support::RkyvExtensionDecodeScopeGuard::set(&MOCK_DECODE_FOR_RKYV);
        let v: Value = Value::Extension(Box::new(MockExt("hello".into())));
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&v).expect("to_bytes");
        let back: Value =
            rkyv::from_bytes::<Value, rkyv::rancor::Error>(&bytes).expect("from_bytes");
        assert_eq!(back, v);
    }

    #[cfg(feature = "rkyv")]
    #[test]
    fn extension_rkyv_deserialize_fails_without_decode_hook() {
        let v: Value = Value::Extension(Box::new(MockExt("x".into())));
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&v).expect("to_bytes");
        let err = rkyv::from_bytes::<Value, rkyv::rancor::Error>(&bytes).expect_err("from_bytes");
        let s = err.to_string();
        assert!(
            s.contains("unknown or unsupported extension wire type"),
            "unexpected error: {s}"
        );
    }
}
