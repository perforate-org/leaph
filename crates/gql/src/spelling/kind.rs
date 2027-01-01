//! The names that PostgreSQL has for the kinds of values.

use std::fmt;

use crate::Value;
use crate::ast::ValueType;

/// What kind a value is of, or an array of them, by the name that PostgreSQL has for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    each: Each,
    many: Many,
}

/// Whether it is an array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Many {
    One,
    Array,
}

/// What kind one value is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Each {
    Boolean,
    Smallint,
    Integer,
    Bigint,
    Oid,
    Numeric,
    Real,
    Double,
    Text,
    Varying,
    Character,
    Bytea,
    Uuid,
    Inet,
    Cidr,
    Json,
    Vector,
    Query,
    Date,
    Time,
    TimeWithZone,
    Timestamp,
    TimestampWithZone,
    Interval,
    Record,
    Unknown,
}

impl Each {
    const fn name(self) -> &'static str {
        match self {
            Self::Boolean => "boolean",
            Self::Smallint => "smallint",
            Self::Integer => "integer",
            Self::Bigint => "bigint",
            Self::Oid => "oid",
            Self::Numeric => "numeric",
            Self::Real => "real",
            Self::Double => "double precision",
            Self::Text => "text",
            Self::Varying => "character varying",
            Self::Character => "character",
            Self::Bytea => "bytea",
            Self::Uuid => "uuid",
            Self::Inet => "inet",
            Self::Cidr => "cidr",
            Self::Json => "jsonb",
            Self::Vector => "tsvector",
            Self::Query => "tsquery",
            Self::Date => "date",
            Self::Time => "time without time zone",
            Self::TimeWithZone => "time with time zone",
            Self::Timestamp => "timestamp without time zone",
            Self::TimestampWithZone => "timestamp with time zone",
            Self::Interval => "interval",
            Self::Record => "record",
            Self::Unknown => "unknown",
        }
    }

    /// That of `value`, which is no list.
    fn of(value: &Value) -> Self {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the numbers that are not named are wider than those of PostgreSQL"
        )]
        match value {
            Value::Null | Value::List(_) => Self::Unknown,
            Value::Bool(_) => Self::Boolean,
            Value::Int8(_) | Value::Int16(_) | Value::Uint8(_) => Self::Smallint,
            Value::Int32(_) | Value::Uint16(_) => Self::Integer,
            Value::Int64(_) => Self::Bigint,
            Value::Uint32(_) => Self::Oid,
            Value::Float32(_) => Self::Real,
            Value::Float64(_) => Self::Double,
            Value::Text(_) => Self::Text,
            Value::Bytes(_) => Self::Bytea,
            Value::Uuid(_) => Self::Uuid,
            Value::Inet(_) => Self::Inet,
            Value::Cidr(_) => Self::Cidr,
            Value::Json(_) => Self::Json,
            Value::TsVector(_) => Self::Vector,
            Value::TsQuery(_) => Self::Query,
            Value::Date(_) => Self::Date,
            Value::Time(_) | Value::LocalTime(_) => Self::Time,
            Value::ZonedTime(..) => Self::TimeWithZone,
            Value::LocalDateTime(..) => Self::Timestamp,
            Value::DateTime(..) | Value::ZonedDateTime(..) => Self::TimestampWithZone,
            Value::Duration(..) => Self::Interval,
            Value::Path(_) | Value::Record(_) | Value::Extension(_) => Self::Record,
            _ => Self::Numeric,
        }
    }

    /// That of what is `declared`, if PostgreSQL has one of its kind.
    fn declared(declared: &ValueType) -> Option<Self> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "PostgreSQL has none of the others"
        )]
        Some(match declared {
            ValueType::Bool { .. } => Self::Boolean,
            ValueType::String { .. } | ValueType::Enumerated(_) => Self::Text,
            ValueType::Varchar { .. } => Self::Varying,
            ValueType::Char { .. } => Self::Character,
            ValueType::Bytes { .. } => Self::Bytea,
            ValueType::Uuid => Self::Uuid,
            ValueType::Inet => Self::Inet,
            ValueType::Cidr => Self::Cidr,
            ValueType::TsVector => Self::Vector,
            ValueType::TsQuery => Self::Query,
            ValueType::Json => Self::Json,
            ValueType::Int16 { .. } => Self::Smallint,
            ValueType::Int32 { .. } => Self::Integer,
            ValueType::Int64 { .. } => Self::Bigint,
            ValueType::Uint32 { .. } => Self::Oid,
            ValueType::Float32 { .. } => Self::Real,
            ValueType::Float64 { .. } => Self::Double,
            ValueType::Decimal { .. } => Self::Numeric,
            ValueType::Date => Self::Date,
            ValueType::Time | ValueType::LocalTime { .. } => Self::Time,
            ValueType::ZonedTime { .. } => Self::TimeWithZone,
            ValueType::Timestamp | ValueType::LocalDateTime { .. } => Self::Timestamp,
            ValueType::DateTime | ValueType::ZonedDateTime { .. } => Self::TimestampWithZone,
            ValueType::Duration => Self::Interval,
            _ => return None,
        })
    }
}

impl Kind {
    /// The kind of `value`. That of an array is told by the first of its entries that is not
    /// NULL, and so is that of an array of arrays, which PostgreSQL tells from no other.
    #[must_use]
    pub fn of(value: &Value) -> Self {
        let Value::List(entries) = value else {
            return Self {
                each: Each::of(value),
                many: Many::One,
            };
        };
        let mut within = entries.iter();
        while let Some(entry) = within.find(|entry| **entry != Value::Null) {
            let Value::List(entries) = entry else {
                return Self {
                    each: Each::of(entry),
                    many: Many::Array,
                };
            };
            within = entries.iter();
        }
        Self {
            each: Each::Unknown,
            many: Many::Array,
        }
    }

    /// The kind of what is `declared`, if PostgreSQL has one: that of an enumerated type is a
    /// text.
    #[must_use]
    pub fn declared(declared: &ValueType) -> Option<Self> {
        let (mut declared, mut many) = (declared, Many::One);
        loop {
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "nothing else is of what another is"
            )]
            match declared {
                ValueType::NotNull(inner) => declared = inner,
                ValueType::List { element_type, .. } => {
                    (declared, many) = (element_type, Many::Array);
                }
                _ => return Each::declared(declared).map(|each| Self { each, many }),
            }
        }
    }

    /// The name that PostgreSQL has for it where it tells what it cannot read or has no room for:
    /// one without a zone is the plain one.
    #[must_use]
    pub const fn plain_name(self) -> &'static str {
        match self.each {
            Each::Time => "time",
            Each::Timestamp => "timestamp",
            // Both types of documents are read alike.
            Each::Json => "json",
            each => each.name(),
        }
    }

    /// Whether it is a date, a time or both.
    #[must_use]
    pub const fn is_time(self) -> bool {
        matches!(
            self.each,
            Each::Date
                | Each::Time
                | Each::TimeWithZone
                | Each::Timestamp
                | Each::TimestampWithZone
        ) && matches!(self.many, Many::One)
    }

    /// Whether it is an array.
    #[must_use]
    pub const fn is_array(self) -> bool {
        matches!(self.many, Many::Array)
    }

    /// Whether it is an integer.
    #[must_use]
    pub const fn is_integer(self) -> bool {
        matches!(
            self.each,
            Each::Smallint | Each::Integer | Each::Bigint | Each::Oid
        ) && matches!(self.many, Many::One)
    }

    /// Whether it is any number.
    #[must_use]
    pub const fn is_number(self) -> bool {
        self.is_integer()
            || matches!(self.each, Each::Numeric | Each::Real | Each::Double)
                && matches!(self.many, Many::One)
    }

    /// Whether values of it and of `other` are compared with each other.
    #[must_use]
    pub const fn is_comparable(self, other: Self) -> bool {
        /// Which of them are.
        const fn family(each: Each) -> u8 {
            match each {
                Each::Boolean => 0,
                Each::Smallint
                | Each::Integer
                | Each::Bigint
                | Each::Oid
                | Each::Numeric
                | Each::Real
                | Each::Double => 1,
                Each::Text | Each::Varying | Each::Character => 2,
                Each::Bytea => 3,
                Each::Uuid => 4,
                Each::Inet | Each::Cidr => 5,
                Each::Vector => 6,
                Each::Query => 7,
                Each::Date | Each::Timestamp | Each::TimestampWithZone => 8,
                Each::Time | Each::TimeWithZone => 9,
                Each::Interval => 10,
                Each::Record => 11,
                Each::Json | Each::Unknown => 12,
            }
        }
        if matches!(self.each, Each::Json | Each::Unknown)
            || matches!(other.each, Each::Json | Each::Unknown)
        {
            return true;
        }
        family(self.each) == family(other.each) && self.is_array() == other.is_array()
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.each.name())?;
        if self.is_array() {
            f.write_str("[]")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_value_type;

    #[test]
    fn a_kind_goes_by_the_name_that_postgresql_has() {
        let list = Value::List;
        for (value, name) in [
            (Value::Int32(1), "integer"),
            (Value::Uint64(1), "numeric"),
            (Value::Text(String::new()), "text"),
            (Value::ZonedDateTime(0, 0, 0), "timestamp with time zone"),
            (list(vec![Value::Null, Value::Bool(true)]), "boolean[]"),
            (
                list(vec![list(vec![]), list(vec![Value::Int64(1)])]),
                "unknown[]",
            ),
            (list(vec![list(vec![Value::Int64(1)])]), "bigint[]"),
            (list(vec![]), "unknown[]"),
        ] {
            assert_eq!(Kind::of(&value).to_string(), name, "{value}");
        }
        for (declared, name, plain) in [
            ("INT32 NOT NULL", "integer", "integer"),
            ("LIST<LIST<STRING>>", "text[]", "text"),
            ("LOCAL DATETIME", "timestamp without time zone", "timestamp"),
            ("ZONED TIME", "time with time zone", "time with time zone"),
            ("LOCAL TIME", "time without time zone", "time"),
            ("JSON", "jsonb", "json"),
        ] {
            let declared = parse_value_type(declared).expect("a type");
            let kind = Kind::declared(&declared).expect(name);
            assert_eq!(
                (kind.to_string().as_str(), kind.plain_name()),
                (name, plain)
            );
        }
        let path = parse_value_type("PATH").expect("a type");
        assert_eq!(Kind::declared(&path), None);
    }

    #[test]
    fn some_kinds_are_compared_with_others() {
        let kind = |declared| {
            let declared = parse_value_type(declared).expect("a type");
            Kind::declared(&declared).expect("a kind")
        };
        for (one, other, are) in [
            ("INT32", "DECIMAL", true),
            ("STRING", "VARCHAR(3)", true),
            ("DATE", "ZONED DATETIME", true),
            ("DATE", "LOCAL TIME", false),
            ("INT32", "STRING", false),
            ("INT32", "BOOL", false),
            ("INT32", "LIST<INT32>", false),
            ("LIST<INT64>", "LIST<INT32>", true),
            ("LIST<INT64>", "LIST<STRING>", false),
            ("JSON", "INT32", true),
        ] {
            let (one, other) = (kind(one), kind(other));
            assert_eq!(one.is_comparable(other), are, "{one} {other}");
            assert_eq!(other.is_comparable(one), are, "{other} {one}");
        }
    }
}
