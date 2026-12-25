//! [`Json`], a whole JSON document as one value.
//!
//! A document is kept in bytes that are read in place: a field is found by stepping over those
//! before it, and nothing but what is asked for is taken apart. Each value begins with a byte
//! whose lower half says of what kind it is and whose upper half how long the rest is: 0 to 11
//! bytes, or 12 to 15 for a length in the next 1, 2, 4 or 8 bytes, the lowest first. The rest is
//!
//! - nothing for `null`, `true` and `false`;
//! - an integer of 64 bits in as few bytes as it fits, the lowest first (0 in none);
//! - any other number as its digits, as [`Number`] shows them;
//! - a string as UTF-8, without escapes;
//! - an array as its values, one after another;
//! - an object as its keys, which are strings, each before its value: the shorter key first, and
//!   of two as long the one that sorts first, each once.
//!
//! No length is longer than it has to be, so that two documents are equal where their bytes are.
//! White space, the order of keys and zeros at the end of a fraction are not kept.

mod edit;
mod number;
mod order;
mod plain;
mod read;

use std::fmt;

pub use edit::Absent;
pub use number::Number;

/// How deep arrays and objects can lie in each other.
const MAX_DEPTH: usize = 128;

/// Why there is no [`Json`] of something.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NotJson {
    /// A text is none by the grammar of RFC 8259, or bytes are none as [`Json`] keeps them.
    #[error("not a JSON document")]
    Malformed,
    /// Arrays and objects lie in each other more than 128 deep.
    #[error("a JSON document nested too deeply")]
    TooDeep,
}

/// A JSON document: `null`, a truth value, a number, a string, an array or an object.
///
/// Two are equal if they say the same, whatever the order of their keys.
#[derive(Clone, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct Json(Vec<u8>);

/// A [`Json`], or a part of one, where it is kept.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct JsonRef<'a>(&'a [u8]);

/// What a [`JsonRef`] is.
#[derive(Clone, Debug)]
#[expect(clippy::exhaustive_enums, reason = "JSON has no other kinds of value")]
pub enum Node<'a> {
    /// `null`
    Null,
    /// `true` or `false`
    Bool(bool),
    /// A number.
    Number(Number<'a>),
    /// A string.
    Text(&'a str),
    /// The values of an array.
    Array(Items<'a>),
    /// The fields of an object.
    Object(Fields<'a>),
}

/// The values of an array, in order.
#[derive(Clone)]
pub struct Items<'a>(&'a [u8]);

/// The fields of an object, the shortest key first.
#[derive(Clone)]
pub struct Fields<'a>(&'a [u8]);

/// What the lower half of the first byte of a value says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Null,
    False,
    True,
    Integer,
    Decimal,
    Text,
    Array,
    Object,
}

impl Kind {
    const fn of(head: u8) -> Option<Self> {
        Some(match head & 0xf {
            0 => Self::Null,
            1 => Self::False,
            2 => Self::True,
            3 => Self::Integer,
            4 => Self::Decimal,
            5 => Self::Text,
            6 => Self::Array,
            7 => Self::Object,
            _ => return None,
        })
    }

    const fn code(self) -> u8 {
        match self {
            Self::Null => 0,
            Self::False => 1,
            Self::True => 2,
            Self::Integer => 3,
            Self::Decimal => 4,
            Self::Text => 5,
            Self::Array => 6,
            Self::Object => 7,
        }
    }
}

/// The most bytes whose number fits in the upper half of the first byte.
const SHORT: u8 = 11;

/// Writes the value of `kind` with `rest` to `out`.
fn put(kind: Kind, rest: &[u8], out: &mut Vec<u8>) {
    let length = rest.len().to_le_bytes();
    let fits = |bytes: usize| length.iter().skip(bytes).all(|byte| *byte == 0);
    let shortest = length.first().copied().unwrap_or(0);
    let (class, wide) = match () {
        () if fits(1) && shortest <= SHORT => (shortest, 0),
        () if fits(1) => (12, 1),
        () if fits(2) => (13, 2),
        () if fits(4) => (14, 4),
        () => (15, 8),
    };
    out.push(kind.code() | (class << 4));
    out.extend(length.iter().copied().chain([0; 8]).take(wide));
    out.extend_from_slice(rest);
}

/// The first value in `bytes`: its kind, what follows its head, and the bytes after it.
fn split(bytes: &[u8]) -> Option<(Kind, &[u8], &[u8])> {
    let (head, after) = bytes.split_first()?;
    let kind = Kind::of(*head)?;
    let class = head >> 4;
    let (length, after) = if class <= SHORT {
        (usize::from(class), after)
    } else {
        let (wide, least) = match class {
            12 => (1, u64::from(SHORT) + 1),
            13 => (2, 1 << 8),
            14 => (4, 1 << 16),
            _ => (8, 1 << 32),
        };
        let (said, after) = after.split_at_checked(wide)?;
        let mut whole = [0; 8];
        whole
            .iter_mut()
            .zip(said)
            .for_each(|(whole, said)| *whole = *said);
        let length = Some(u64::from_le_bytes(whole)).filter(|length| *length >= least)?;
        (usize::try_from(length).ok()?, after)
    };
    let (rest, after) = after.split_at_checked(length)?;
    Some((kind, rest, after))
}

/// Whether `one` comes before `other` as a key of an object.
fn is_before(one: &str, other: &str) -> bool {
    (one.len(), one) < (other.len(), other)
}

impl Json {
    /// The document that `bytes` keep, as [`Self::as_bytes`] gave them.
    ///
    /// # Errors
    ///
    /// [`NotJson`] if they are not as this module says.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotJson> {
        let after = checked(bytes, 0)?;
        if after.is_empty() {
            Ok(Self(bytes.to_vec()))
        } else {
            Err(NotJson::Malformed)
        }
    }

    /// The bytes that keep it.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The whole document, to look into.
    #[must_use]
    pub fn root(&self) -> JsonRef<'_> {
        JsonRef(&self.0)
    }

    /// `null`, which is something where `NULL` is nothing.
    #[must_use]
    pub fn null() -> Self {
        Self::made(Kind::Null, &[])
    }

    /// `true` or `false`.
    #[must_use]
    pub fn bool(value: bool) -> Self {
        Self::made(if value { Kind::True } else { Kind::False }, &[])
    }

    /// The number that `digits` spell, as JSON does.
    #[must_use]
    pub fn number(digits: &str) -> Option<Self> {
        let mut out = Vec::new();
        number::put(digits, &mut out)?;
        Some(Self(out))
    }

    /// A string.
    #[must_use]
    pub fn text(text: &str) -> Self {
        Self::made(Kind::Text, text.as_bytes())
    }

    /// The array of `items`.
    ///
    /// # Errors
    ///
    /// [`NotJson::TooDeep`].
    pub fn array<'a>(items: impl IntoIterator<Item = JsonRef<'a>>) -> Result<Self, NotJson> {
        let mut rest = Vec::new();
        for item in items {
            rest.extend_from_slice(item.0);
        }
        Self::holding(Kind::Array, &rest)
    }

    /// The object of `fields`, the last of those with the same key.
    ///
    /// # Errors
    ///
    /// [`NotJson::TooDeep`].
    pub fn object<'a>(
        fields: impl IntoIterator<Item = (&'a str, JsonRef<'a>)>,
    ) -> Result<Self, NotJson> {
        let fields = fields.into_iter().map(|(key, value)| (key, value.0));
        let mut rest = Vec::new();
        put_fields(fields.collect(), &mut rest);
        Self::holding(Kind::Object, &rest)
    }

    fn made(kind: Kind, rest: &[u8]) -> Self {
        let mut out = Vec::new();
        put(kind, rest, &mut out);
        Self(out)
    }

    /// The array or object with `rest`, whose values are whole.
    fn holding(kind: Kind, rest: &[u8]) -> Result<Self, NotJson> {
        let whole = Self::made(kind, rest);
        if whole.root().is_within(MAX_DEPTH) {
            Ok(whole)
        } else {
            Err(NotJson::TooDeep)
        }
    }
}

/// Writes `fields`, each a key and a whole value, in the order of an object.
fn put_fields<K: AsRef<str>, V: AsRef<[u8]>>(mut fields: Vec<(K, V)>, out: &mut Vec<u8>) {
    fields.sort_by(|(one, _), (other, _)| {
        let (one, other) = (one.as_ref(), other.as_ref());
        (one.len(), one).cmp(&(other.len(), other))
    });
    let mut fields = fields.iter().peekable();
    while let Some((key, value)) = fields.next() {
        let key = key.as_ref();
        if fields.peek().is_none_or(|(next, _)| next.as_ref() != key) {
            put(Kind::Text, key.as_bytes(), out);
            out.extend_from_slice(value.as_ref());
        }
    }
}

/// The bytes after the first value of `bytes`, which lies in `depth` others and is as this module
/// says.
fn checked(bytes: &[u8], depth: usize) -> Result<&[u8], NotJson> {
    let (kind, mut rest, after) = split(bytes).ok_or(NotJson::Malformed)?;
    let is_sound = match kind {
        Kind::Null | Kind::False | Kind::True => rest.is_empty(),
        Kind::Integer => number::is_integer(rest),
        Kind::Decimal => number::is_decimal(rest),
        Kind::Text => std::str::from_utf8(rest).is_ok(),
        Kind::Array | Kind::Object if depth >= MAX_DEPTH => return Err(NotJson::TooDeep),
        Kind::Array => {
            while !rest.is_empty() {
                rest = checked(rest, depth + 1)?;
            }
            true
        }
        Kind::Object => {
            let mut last: Option<&str> = None;
            while !rest.is_empty() {
                let Some((Kind::Text, key, value)) = split(rest) else {
                    return Err(NotJson::Malformed);
                };
                let key = std::str::from_utf8(key).map_err(|_| NotJson::Malformed)?;
                if last.is_some_and(|last| !is_before(last, key)) {
                    return Err(NotJson::Malformed);
                }
                last = Some(key);
                rest = checked(value, depth + 1)?;
            }
            true
        }
    };
    if is_sound {
        Ok(after)
    } else {
        Err(NotJson::Malformed)
    }
}

impl<'a> JsonRef<'a> {
    /// What it is.
    #[must_use]
    pub fn node(self) -> Node<'a> {
        let Some((kind, rest, _)) = split(self.0) else {
            return Node::Null;
        };
        match kind {
            Kind::Null => Node::Null,
            Kind::False => Node::Bool(false),
            Kind::True => Node::Bool(true),
            Kind::Integer => Node::Number(Number::integer(rest)),
            Kind::Decimal => Node::Number(Number::decimal(text(rest))),
            Kind::Text => Node::Text(text(rest)),
            Kind::Array => Node::Array(Items(rest)),
            Kind::Object => Node::Object(Fields(rest)),
        }
    }

    /// The value of the field `key`, if it is an object that has one.
    #[must_use]
    pub fn field(self, key: &str) -> Option<Self> {
        let Node::Object(mut fields) = self.node() else {
            return None;
        };
        fields
            .find(|(found, _)| !is_before(found, key))
            .filter(|(found, _)| *found == key)
            .map(|(_, value)| value)
    }

    /// The value at `place` of an array, counted from 0, or from -1 backwards from its end.
    #[must_use]
    pub fn item(self, place: i64) -> Option<Self> {
        let Node::Array(mut items) = self.node() else {
            return None;
        };
        let place = usize::try_from(place).ok().or_else(|| {
            let back = usize::try_from(place.unsigned_abs()).ok()?;
            items.clone().count().checked_sub(back)
        })?;
        items.nth(place)
    }

    /// It as a document of its own.
    #[must_use]
    pub fn to_json(self) -> Json {
        Json(self.0.to_vec())
    }

    /// Whether arrays and objects lie in each other no more than `most` deep.
    fn is_within(self, most: usize) -> bool {
        let inner = |value: Self| {
            most.checked_sub(1)
                .is_some_and(|most| value.is_within(most))
        };
        match self.node() {
            Node::Array(mut items) => most > 0 && items.all(inner),
            Node::Object(mut fields) => most > 0 && fields.all(|(_, value)| inner(value)),
            Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_) => true,
        }
    }
}

/// `bytes`, which were read as UTF-8 before.
fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap_or_default()
}

/// The first value of `rest`, which then begins after it.
fn first<'a>(rest: &mut &'a [u8]) -> Option<JsonRef<'a>> {
    let (_, _, after) = split(rest)?;
    let (value, _) = rest.split_at_checked(rest.len().checked_sub(after.len())?)?;
    *rest = after;
    Some(JsonRef(value))
}

impl<'a> Iterator for Items<'a> {
    type Item = JsonRef<'a>;

    fn next(&mut self) -> Option<JsonRef<'a>> {
        first(&mut self.0)
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = (&'a str, JsonRef<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let (_, key, after) = split(self.0)?;
        self.0 = after;
        Some((text(key), first(&mut self.0)?))
    }
}

impl fmt::Debug for Items<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.clone()).finish()
    }
}

impl fmt::Debug for Fields<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.clone()).finish()
    }
}

impl fmt::Debug for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Json({self})")
    }
}

impl fmt::Debug for JsonRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Json({self})")
    }
}

/// As `PostgreSQL` writes a `jsonb`: with one space after each `:` and `,`.
impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.root().fmt(f)
    }
}

/// As [`Json`] is written.
impl fmt::Display for JsonRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.node() {
            Node::Null => f.write_str("null"),
            Node::Bool(value) => write!(f, "{value}"),
            Node::Number(number) => write!(f, "{number}"),
            Node::Text(text) => quote(text, f),
            Node::Array(items) => {
                f.write_str("[")?;
                for (place, item) in items.enumerate() {
                    f.write_str(if place == 0 { "" } else { ", " })?;
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Node::Object(fields) => {
                f.write_str("{")?;
                for (place, (key, value)) in fields.enumerate() {
                    f.write_str(if place == 0 { "" } else { ", " })?;
                    quote(key, f)?;
                    write!(f, ": {value}")?;
                }
                f.write_str("}")
            }
        }
    }
}

/// Writes `text` as a string of JSON.
fn quote(text: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str("\"")?;
    for part in text.split_inclusive(|letter| matches!(letter, '"' | '\\' | '\0'..='\x1f')) {
        let mut letters = part.chars();
        let escaped = match letters.next_back() {
            Some('"') => "\\\"",
            Some('\\') => "\\\\",
            Some('\n') => "\\n",
            Some('\r') => "\\r",
            Some('\t') => "\\t",
            Some('\x08') => "\\b",
            Some('\x0c') => "\\f",
            Some(letter @ '\0'..='\x1f') => {
                write!(f, "{}\\u{:04x}", letters.as_str(), u32::from(letter))?;
                continue;
            }
            _ => {
                f.write_str(part)?;
                continue;
            }
        };
        write!(f, "{}{escaped}", letters.as_str())?;
    }
    f.write_str("\"")
}

#[cfg(test)]
mod tests;
