//! `COPY`, which sends the rows of a client to a table, or those of a query to a client.
//!
//! What a client sends and is sent goes beside the statements, so the host reads and writes it. The
//! statements that find the rows and add them are plain SQL, which [`CopyStatement`] gives.

use std::fmt;

use crate::error::SqlError;
use crate::syntax;

/// A `COPY … FROM STDIN` or `COPY … TO STDOUT`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyStatement {
    way: CopyWay,
    layout: CopyLayout,
    source: Copied,
}

/// Which way the rows go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third way")]
pub enum CopyWay {
    /// `FROM STDIN`: the client sends rows, which are added.
    In,
    /// `TO STDOUT`: the client is sent rows.
    Out,
}

/// How the rows are written.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CopyLayout {
    /// `text`: a line for each, whose values have `\` before what would be read otherwise.
    Text(CopyMarks),
    /// `csv`: a line for each, whose values may be in quotes and go over several lines then.
    Csv(CopyMarks, CopyQuotes),
    /// `binary`
    Binary,
}

/// What is common to rows that are lines.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CopyMarks {
    /// The byte between two values.
    pub delimiter: u8,
    /// How NULL is written.
    pub null: String,
    /// What the first line is.
    pub header: CopyHeader,
}

/// What the first line of the rows is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CopyHeader {
    /// A row like any other.
    Absent,
    /// The names of the columns, which nobody reads.
    Present,
    /// The names of the columns, which have to be those that the rows are for, in their order.
    Matching,
}

/// How values are quoted.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CopyQuotes {
    /// The byte before and after a value.
    pub quote: u8,
    /// The byte before one of the two within a value.
    pub escape: u8,
    /// The columns whose values are quoted whether or not they have to be.
    pub always: CopyColumns,
    /// Those in which what is written as NULL is, and is not quoted, is a text all the same.
    pub never_null: CopyColumns,
    /// Those in which what is written as NULL is, and is quoted, is NULL all the same.
    pub null_too: CopyColumns,
}

/// Some columns of the rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum CopyColumns {
    /// None of them.
    #[default]
    None,
    /// `*`
    All,
    /// Those of these names.
    These(Vec<String>),
}

/// What the rows are of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Copied {
    /// A table.
    Table {
        /// Its name as it is written, with that of its schema.
        written: String,
        /// Its own name.
        name: String,
        /// The columns that are named, if any are.
        columns: Vec<String>,
        /// The condition of the rows that are added, as it is written.
        filter: Option<String>,
    },
    /// A query, as it is written.
    Query(String),
}

impl CopyStatement {
    /// The `COPY` that `sql` is, or `None` when it is another statement.
    ///
    /// # Errors
    ///
    /// [`SqlError::Syntax`], [`SqlError::Unsupported`] and [`SqlError::Copy`], for one that begins
    /// as such a statement does and goes on otherwise.
    pub fn of(sql: &str) -> Result<Option<Self>, SqlError> {
        syntax::copy(sql)
    }

    /// The one of `source` that goes this `way` and is written as `options` say.
    pub(crate) fn new(
        (way, source): (CopyWay, Copied),
        options: CopyOptions,
    ) -> Result<Self, SqlError> {
        Ok(Self {
            way,
            layout: options.layout(way)?,
            source,
        })
    }

    /// Which way the rows go.
    #[must_use]
    pub const fn way(&self) -> CopyWay {
        self.way
    }

    /// How they are written.
    #[must_use]
    pub const fn layout(&self) -> &CopyLayout {
        &self.layout
    }

    /// The name of the table that they are of, if they are of one.
    #[must_use]
    pub fn table(&self) -> Option<&str> {
        match &self.source {
            Copied::Query(_) => None,
            Copied::Table { name, .. } => Some(name),
        }
    }

    /// This, whose rows have `columns` alone where they are all those of a table: as it names none,
    /// they are those that are not worked out from others.
    #[must_use]
    pub fn of_columns(mut self, columns: Vec<String>) -> Self {
        if let Copied::Table { columns: named, .. } = &mut self.source
            && named.is_empty()
        {
            *named = columns;
        }
        self
    }

    /// The statement whose rows are sent to the client. For those that a client sends, one whose
    /// columns are those that they are for.
    #[must_use]
    pub fn query(&self) -> String {
        match &self.source {
            Copied::Query(query) => query.clone(),
            Copied::Table {
                written, columns, ..
            } if columns.is_empty() => format!("SELECT * FROM {written}"),
            Copied::Table {
                written, columns, ..
            } => format!("SELECT {} FROM {written}", named(columns)),
        }
    }

    /// A statement that would add one row of the `columns` of [`query`](Self::query), whose values
    /// are its parameters `$1`, `$2` and so on, and are of the types that a client sends. `None`
    /// for one that adds none.
    #[must_use]
    pub fn insert_one(&self, columns: &[String]) -> Option<String> {
        let (CopyWay::In, Copied::Table { written, .. }) = (self.way, &self.source) else {
            return None;
        };
        let (parameters, named) = (numbered(columns), named(columns));
        Some(format!(
            "INSERT INTO {written} ({named}) OVERRIDING SYSTEM VALUE VALUES ({parameters})"
        ))
    }

    /// The statement that adds the rows that a client sent, whose `columns` are those of
    /// [`query`](Self::query): its parameters `$1`, `$2` and so on are the values of a column each,
    /// an array of as many as there are rows. `None` for one that adds none.
    #[must_use]
    pub fn insert(&self, columns: &[String]) -> Option<String> {
        let (
            CopyWay::In,
            Copied::Table {
                written,
                name,
                filter,
                ..
            },
        ) = (self.way, &self.source)
        else {
            return None;
        };
        let (parameters, named) = (numbered(columns), named(columns));
        let filter = filter.as_ref();
        Some(format!(
            "INSERT INTO {written} ({named}) OVERRIDING SYSTEM VALUE SELECT * FROM unnest({parameters}) AS {}({named}){}",
            quoted(name),
            filter.map_or_else(String::new, |filter| format!(" WHERE {filter}")),
        ))
    }
}

/// As many parameters as there are `columns`.
fn numbered(columns: &[String]) -> String {
    let parameters: Vec<_> = (1..=columns.len()).map(|n| format!("${n}")).collect();
    parameters.join(", ")
}

/// `names` as a list of names.
fn named(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| quoted(name)).collect();
    names.join(", ")
}

/// `name` in the quotes of a name.
pub(crate) fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What a format is called.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Format {
    /// `text`
    #[default]
    Text,
    /// `csv`
    Csv,
    /// `binary`
    Binary,
}

/// What a `COPY` says of how its rows are written, each as far as it does.
#[derive(Clone, Debug, Default)]
pub(crate) struct CopyOptions {
    /// `FORMAT`
    pub(crate) format: Option<Format>,
    /// `DELIMITER`
    pub(crate) delimiter: Option<String>,
    /// `NULL`
    pub(crate) null: Option<String>,
    /// `HEADER`
    pub(crate) header: Option<CopyHeader>,
    /// `QUOTE`
    pub(crate) quote: Option<String>,
    /// `ESCAPE`
    pub(crate) escape: Option<String>,
    /// `FORCE_QUOTE`
    pub(crate) always: Option<CopyColumns>,
    /// `FORCE_NOT_NULL`
    pub(crate) never_null: Option<CopyColumns>,
    /// `FORCE_NULL`
    pub(crate) null_too: Option<CopyColumns>,
}

/// An error that PostgreSQL would tell so.
pub(crate) fn wrong(what: impl fmt::Display) -> SqlError {
    SqlError::Copy(what.to_string())
}

impl CopyOptions {
    /// How the rows are written that go this `way`.
    fn layout(self, way: CopyWay) -> Result<CopyLayout, SqlError> {
        let format = self.format.unwrap_or_default();
        self.fits(format, way)?;
        let is_csv = match format {
            Format::Binary => return Ok(CopyLayout::Binary),
            Format::Csv => true,
            Format::Text => false,
        };
        let delimiter = one_byte(
            "delimiter",
            self.delimiter.as_deref(),
            if is_csv { b',' } else { b'\t' },
        )?;
        let null = self.null;
        let null = null.unwrap_or_else(|| if is_csv { "" } else { "\\N" }.to_owned());
        if matches!(delimiter, b'\n' | b'\r') {
            return Err(wrong("COPY delimiter cannot be newline or carriage return"));
        }
        if null.contains(['\n', '\r']) {
            return Err(wrong(
                "COPY null representation cannot use newline or carriage return",
            ));
        }
        let is_meant_otherwise = matches!(delimiter, b'\\' | b'.' | b'a'..=b'z' | b'0'..=b'9');
        if !is_csv && is_meant_otherwise {
            let delimiter = char::from(delimiter);
            return Err(wrong(format!("COPY delimiter cannot be \"{delimiter}\"")));
        }
        let is_in_null = |mark: u8| null.as_bytes().contains(&mark);
        if is_in_null(delimiter) {
            return Err(wrong(
                "COPY delimiter character must not appear in the NULL specification",
            ));
        }
        let quote = one_byte("quote", self.quote.as_deref(), b'"')?;
        let marks = CopyMarks {
            delimiter,
            null: null.clone(),
            header: self.header.unwrap_or(CopyHeader::Absent),
        };
        if !is_csv {
            return Ok(CopyLayout::Text(marks));
        }
        if delimiter == quote {
            return Err(wrong("COPY delimiter and quote must be different"));
        }
        if is_in_null(quote) {
            return Err(wrong(
                "CSV quote character must not appear in the NULL specification",
            ));
        }
        let quotes = CopyQuotes {
            quote,
            escape: one_byte("escape", self.escape.as_deref(), quote)?,
            always: self.always.unwrap_or_default(),
            never_null: self.never_null.unwrap_or_default(),
            null_too: self.null_too.unwrap_or_default(),
        };
        Ok(CopyLayout::Csv(marks, quotes))
    }

    /// Nothing, if each that is said means something for rows of `format` that go this `way`.
    fn fits(&self, format: Format, way: CopyWay) -> Result<(), SqlError> {
        if format == Format::Binary {
            for (is_said, name) in [
                (self.delimiter.is_some(), "DELIMITER"),
                (self.null.is_some(), "NULL"),
                (self.header.is_some(), "HEADER"),
            ] {
                if is_said {
                    return Err(wrong(format!("cannot specify {name} in BINARY mode")));
                }
            }
        }
        for (is_said, name, only) in [
            (self.quote.is_some(), "QUOTE", None),
            (self.escape.is_some(), "ESCAPE", None),
            (self.always.is_some(), "FORCE_QUOTE", Some(CopyWay::Out)),
            (
                self.never_null.is_some(),
                "FORCE_NOT_NULL",
                Some(CopyWay::In),
            ),
            (self.null_too.is_some(), "FORCE_NULL", Some(CopyWay::In)),
        ] {
            if is_said && format != Format::Csv {
                return Err(wrong(format!("COPY {name} requires CSV mode")));
            }
            if is_said && only.is_some_and(|only| only != way) {
                return Err(not_with(name, way));
            }
        }
        if self.header == Some(CopyHeader::Matching) && way == CopyWay::Out {
            return Err(wrong("cannot use \"match\" with HEADER in COPY TO"));
        }
        Ok(())
    }
}

/// The error for the option `name`, which rows that go this `way` do not have.
fn not_with(name: &str, way: CopyWay) -> SqlError {
    let way = match way {
        CopyWay::In => "COPY FROM",
        CopyWay::Out => "COPY TO",
    };
    wrong(format!("COPY {name} cannot be used with {way}"))
}

/// The byte that `said` is, or `usual` when nothing is said; `name` says what it is for.
fn one_byte(name: &str, said: Option<&str>, usual: u8) -> Result<u8, SqlError> {
    match said.map(str::as_bytes) {
        None => Ok(usual),
        Some(&[byte]) => Ok(byte),
        Some(_) => Err(wrong(format!(
            "COPY {name} must be a single one-byte character"
        ))),
    }
}
