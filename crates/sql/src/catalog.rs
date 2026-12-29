//! The tables in which PostgreSQL tells of its own: `pg_catalog` and `information_schema`.
//!
//! Tools and drivers read them to learn what tables there are. A host keeps no such tables: it
//! makes the rows of those that a statement reads of its own schema, as vertices with the labels
//! and the properties that [`tables`] has, and runs the statement over them.
//! [`Source`](crate::Source) tells which statements want that.
//!
//! Every column is there under the name and with the type that PostgreSQL 16 gives it, so that a
//! statement which reads one that a host knows nothing of gets a NULL and no error.

mod named;
mod tables;

use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::type_check::PropertySchema;

pub use self::named::{name_parts, own_name};

/// The schema of PostgreSQL that a client finds its own tables in, which is no graph that a
/// statement would have to name.
pub(crate) const OWN_SCHEMA: &str = "public";

/// The schema that a table of the system is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(clippy::exhaustive_enums, reason = "PostgreSQL has these two")]
pub enum Namespace {
    /// `pg_catalog`
    System,
    /// `information_schema`
    Information,
}

impl Namespace {
    /// Its name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::System => "pg_catalog",
            Self::Information => "information_schema",
        }
    }

    /// The one that is called `name`.
    pub(crate) fn named(name: &str) -> Option<Self> {
        let all = [Self::System, Self::Information];
        all.into_iter().find(|namespace| namespace.name() == name)
    }
}

/// The type of a column of a table of the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever makes the rows must notice a new one"
)]
pub enum ColumnType {
    /// `oid`: what an object is known by.
    Object,
    /// `regproc`: the `oid` of a function, shown by its name.
    Function,
    /// `regtype`: the `oid` of a type, shown by its name.
    Type,
    /// `oid[]`, or an array of the like.
    Objects,
    /// `oidvector`: an array from 0 on, shown with spaces between.
    ObjectVector,
    /// `name`
    Name,
    /// `name[]`
    Names,
    /// `text`, and what is shown as one.
    Text,
    /// `text[]`
    Texts,
    /// `"char"`
    Letter,
    /// `boolean`
    Truth,
    /// `smallint`
    Int2,
    /// `smallint[]`
    Int2s,
    /// `int2vector`: an array from 0 on, shown with spaces between.
    Int2Vector,
    /// `integer`
    Int4,
    /// `bigint`
    Int8,
    /// `real`
    Float4,
    /// `real[]`
    Float4s,
    /// `double precision`
    Float8,
    /// `timestamptz`
    Instant,
    /// `interval`
    Interval,
    /// `bytea`
    Bytes,
    /// `inet`
    Address,
}

impl ColumnType {
    /// The type of its values.
    #[must_use]
    pub fn value_type(self) -> ValueType {
        let list = |element: Self| ValueType::List {
            keyword: Keyword::new("LIST"),
            element_type: Box::new(element.value_type()),
            max_length: None,
        };
        match self {
            Self::Object | Self::Function | Self::Type => ValueType::Uint32 {
                keyword: Keyword::new("UINT32"),
            },
            Self::Objects | Self::ObjectVector => list(Self::Object),
            Self::Name | Self::Text | Self::Letter => ValueType::String {
                min_length: None,
                max_length: None,
            },
            Self::Names => list(Self::Name),
            Self::Texts => list(Self::Text),
            Self::Truth => ValueType::Bool {
                keyword: Keyword::new("BOOL"),
            },
            Self::Int2 => ValueType::Int16 {
                keyword: Keyword::new("INT16"),
            },
            Self::Int2s | Self::Int2Vector => list(Self::Int2),
            Self::Int4 => ValueType::Int32 {
                keyword: Keyword::new("INT32"),
            },
            Self::Int8 => ValueType::Int64 {
                keyword: Keyword::new("INT64"),
            },
            Self::Float4 => ValueType::Float32 {
                keyword: Keyword::new("FLOAT32"),
            },
            Self::Float4s => list(Self::Float4),
            Self::Float8 => ValueType::Float64 {
                keyword: Keyword::new("FLOAT64"),
            },
            Self::Instant => ValueType::ZonedDateTime {
                keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
                precision: None,
            },
            Self::Interval => ValueType::Duration,
            Self::Address => ValueType::Inet,
            Self::Bytes => ValueType::Bytes { max_length: None },
        }
    }
}

/// A table of the system.
#[derive(Debug, PartialEq, Eq)]
pub struct SystemTable {
    namespace: Namespace,
    name: &'static str,
    columns: &'static [(&'static str, ColumnType)],
}

impl SystemTable {
    /// The schema that it is in.
    #[must_use]
    pub const fn namespace(&self) -> Namespace {
        self.namespace
    }

    /// Its name there.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Its columns, in their order.
    #[must_use]
    pub const fn columns(&self) -> &'static [(&'static str, ColumnType)] {
        self.columns
    }

    /// The label of its rows in the statements that read it. No label that a client declares is
    /// the same, as a name of SQL's has no dot in it unless it is quoted.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}.{}", self.namespace.name(), self.name)
    }

    /// The parameter that a host is to give a statement which reads it and tables of the graph:
    /// a list of its rows, each a record of the columns that are not NULL.
    #[must_use]
    pub fn parameter(&self) -> String {
        format!("system.{}", self.label())
    }

    /// The type of its column `name`.
    #[must_use]
    pub fn column_type(&self, name: &str) -> Option<ColumnType> {
        let mut columns = self.columns.iter();
        let column = columns.find(|(known, _)| *known == name)?;
        Some(column.1)
    }
}

/// Every table of the system.
#[must_use]
pub const fn tables() -> &'static [SystemTable] {
    tables::TABLES
}

/// The table `name` in `namespace`.
pub(crate) fn named(namespace: Namespace, name: &str) -> Option<&'static SystemTable> {
    let mut all = tables().iter();
    all.find(|table| table.namespace == namespace && table.name == name)
}

/// The schema that [`tables`] declares: a host plans the statements over them by it.
#[derive(Clone, Copy, Debug, Default)]
#[expect(clippy::exhaustive_structs, reason = "there is nothing to it")]
pub struct SystemSchema;

impl PropertySchema for SystemSchema {
    fn node_property_types(&self, labels: &[String]) -> Vec<(String, ValueType, bool)> {
        let mut found = Vec::new();
        for table in tables() {
            if labels.contains(&table.label()) {
                let columns = table.columns.iter();
                found.extend(columns.map(|(name, column_type)| {
                    ((*name).to_owned(), column_type.value_type(), false)
                }));
            }
        }
        found
    }

    fn node_labels(&self) -> Vec<String> {
        tables().iter().map(SystemTable::label).collect()
    }

    fn edge_property_types(&self, _label: &str) -> Vec<(String, ValueType, bool)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{ColumnType, Namespace, named, tables};

    #[test]
    fn each_table_and_column_is_there_once() {
        let labels: BTreeSet<_> = tables().iter().map(super::SystemTable::label).collect();
        assert_eq!(labels.len(), tables().len());
        for table in tables() {
            let names: BTreeSet<_> = table.columns().iter().map(|(name, _)| name).collect();
            assert_eq!(names.len(), table.columns().len(), "{}", table.name());
            assert_eq!(named(table.namespace(), table.name()), Some(table));
        }
    }

    #[test]
    fn a_table_is_found_by_its_schema_and_name() {
        let classes = named(Namespace::System, "pg_class").expect("a table");
        assert_eq!(classes.label(), "pg_catalog.pg_class");
        assert_eq!(classes.column_type("oid"), Some(ColumnType::Object));
        assert_eq!(classes.column_type("nothing"), None);
        assert_eq!(named(Namespace::Information, "pg_class"), None);
        for namespace in [Namespace::System, Namespace::Information] {
            assert_eq!(Namespace::named(namespace.name()), Some(namespace));
        }
        assert_eq!(Namespace::named("public"), None);
    }
}
