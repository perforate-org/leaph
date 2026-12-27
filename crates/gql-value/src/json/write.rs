//! A document as text.

use std::fmt;

use super::{Json, JsonRef, Node};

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

impl JsonRef<'_> {
    /// It as `PostgreSQL`'s `jsonb_pretty` writes it: with each field and each value of an array
    /// in a line of its own.
    #[must_use]
    pub const fn pretty(&self) -> Pretty<'_> {
        Pretty {
            part: *self,
            depth: 0,
        }
    }
}

/// What [`JsonRef::pretty`] gives.
#[derive(Clone, Copy, Debug)]
pub struct Pretty<'a> {
    part: JsonRef<'a>,
    /// How many arrays and objects it lies in.
    depth: usize,
}

impl<'a> Pretty<'a> {
    /// Begins the line of the part that is at `place` in it.
    fn line(self, place: usize, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if place == 0 { "\n" } else { ",\n" })?;
        self.within(self.part).indent(f)
    }

    /// `part`, which lies in it.
    const fn within(self, part: JsonRef<'a>) -> Self {
        Self {
            part,
            depth: self.depth.saturating_add(1),
        }
    }

    fn indent(self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (0..self.depth).try_for_each(|_| f.write_str("    "))
    }
}

impl fmt::Display for Pretty<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let end = match self.part.node() {
            Node::Array(items) => {
                f.write_str("[")?;
                for (place, item) in items.enumerate() {
                    self.line(place, f)?;
                    self.within(item).fmt(f)?;
                }
                "]"
            }
            Node::Object(fields) => {
                f.write_str("{")?;
                for (place, (key, value)) in fields.enumerate() {
                    self.line(place, f)?;
                    quote(key, f)?;
                    f.write_str(": ")?;
                    self.within(value).fmt(f)?;
                }
                "}"
            }
            Node::Null | Node::Bool(_) | Node::Number(_) | Node::Text(_) => {
                return self.part.fmt(f);
            }
        };
        f.write_str("\n")?;
        self.indent(f)?;
        f.write_str(end)
    }
}
