//! Tables that begin with the rows of a query.

use leaph_gql::ast::ValueType;
use leaph_gql::type_check::types::Type;

use super::{CreateView, OnExisting};
use crate::error::{Construct, Location, SqlError};
use crate::lower::type_name::type_name;
use crate::{Column, copying};

/// `CREATE TABLE name [(column, …)] AS query [WITH [NO] DATA]`, or `SELECT … INTO name …`, or
/// `CREATE MATERIALIZED VIEW` as the first.
///
/// Its columns are those of the query, so a host has the [`Shape`](crate::Shape) of
/// [`Self::query`] first, by what is declared then. [`Self::declaring`] and [`Self::filling`] are
/// statements that together do the same, one after the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FillTable {
    pub(crate) name: String,
    /// The name as the statement writes it.
    pub(crate) written: String,
    pub(crate) existing: OnExisting,
    pub(crate) columns: Vec<String>,
    pub(crate) query: String,
    pub(crate) rows: Filling,
    /// The view that it is, if it is one.
    pub(crate) view: Option<CreateView>,
    pub(crate) at: Location,
}

impl FillTable {
    /// The name of the table.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is one of that name.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }

    /// The query that gives its columns and rows, as it is written: [`crate::Parsed::with_views`]
    /// reads it, with the names that the statement was read with.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The rows that it begins with.
    #[must_use]
    pub const fn rows(&self) -> Filling {
        self.rows
    }

    /// The view whose rows the table keeps, if it is one: `CREATE MATERIALIZED VIEW`. The host is
    /// to refuse every change of them but a [`RefreshView`](super::RefreshView).
    #[must_use]
    pub const fn view(&self) -> Option<&CreateView> {
        self.view.as_ref()
    }

    /// The `CREATE TABLE` of a table with the `columns` of the query.
    ///
    /// # Errors
    ///
    /// [`SqlError::Unsupported`] when it names more columns than there are, and when no column can
    /// be of the type of one.
    pub fn declaring(&self, columns: &[Column]) -> Result<String, SqlError> {
        let refused = || SqlError::unsupported(Construct::Type, self.at);
        if columns.len() < self.columns.len() {
            return Err(refused());
        }
        let columns = self.named(columns).zip(columns).map(|(name, column)| {
            let declared = declared(&column.value_type).ok_or_else(refused)?;
            Ok([&copying::quoted(name), " ", &declared].concat())
        });
        let columns = columns.collect::<Result<Vec<_>, SqlError>>()?;
        Ok(format!(
            "CREATE TABLE {} ({})",
            self.written,
            columns.join(", ")
        ))
    }

    /// The `INSERT` that gives the table its rows, unless it is to have none.
    #[must_use]
    pub fn filling(&self, columns: &[Column]) -> Option<String> {
        match self.rows {
            Filling::Queried => {
                let columns = self.named(columns).map(copying::quoted);
                let columns = columns.collect::<Vec<_>>().join(", ");
                Some(format!(
                    "INSERT INTO {} ({columns}) {}",
                    self.written, self.query
                ))
            }
            Filling::Nothing => None,
        }
    }

    /// What the table calls the `columns` of the query: as the query does after those that it
    /// names itself.
    fn named<'a>(&'a self, columns: &'a [Column]) -> impl Iterator<Item = &'a str> {
        let left = columns.iter().skip(self.columns.len());
        let left = left.map(|column| column.name.as_str());
        self.columns.iter().map(String::as_str).chain(left)
    }
}

/// The rows that a table begins with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Filling {
    /// Those of its query.
    Queried,
    /// None (`WITH NO DATA`).
    Nothing,
}

/// How a column is declared that is to have values of the type `inferred`: one of which nothing is
/// known is a text, as a quoted literal is.
fn declared(inferred: &Type) -> Option<String> {
    match inferred {
        Type::NonNull(inner) => declared(inner),
        Type::Scalar(ValueType::Null) | Type::Unknown | Type::Never | Type::Union(_) => {
            Some("text".to_owned())
        }
        Type::Scalar(value_type) => written(value_type),
        Type::TypedList(entry) => {
            let entry = declared(entry)?;
            // An array of arrays is of the type of what is in these.
            Some([entry.trim_end_matches("[]"), "[]"].concat())
        }
        Type::Node(_) | Type::Edge(_) | Type::Path(_) | Type::Record(_) => None,
    }
}

/// `value_type`, with how long or precise its values are.
fn written(value_type: &ValueType) -> Option<String> {
    let name = type_name(value_type)?;
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the others say nothing else of their values"
    )]
    Some(match value_type {
        ValueType::Enumerated(_) => {
            let parts: Vec<_> = name.split('.').map(copying::quoted).collect();
            parts.join(".")
        }
        ValueType::Decimal {
            precision: Some(precision),
            scale,
            ..
        } => format!("{name}({precision}, {})", scale.unwrap_or(0)),
        ValueType::Varchar {
            max_length: Some(most),
            ..
        }
        | ValueType::Char {
            length: Some(most), ..
        } => format!("{name}({most})"),
        ValueType::LocalTime {
            precision: Some(digits),
            ..
        }
        | ValueType::ZonedTime {
            precision: Some(digits),
            ..
        }
        | ValueType::LocalDateTime {
            precision: Some(digits),
            ..
        }
        | ValueType::ZonedDateTime {
            precision: Some(digits),
            ..
        } => {
            let (kind, zone) = name.split_once(' ').unwrap_or((&name, ""));
            format!("{kind}({digits}) {zone}")
        }
        _ => name,
    })
}
