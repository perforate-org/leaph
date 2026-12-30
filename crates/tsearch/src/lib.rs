//! The full-text search of `PostgreSQL`: what `tsvector` and `tsquery` are, how a query matches a
//! vector, how well, and how a text becomes either.
//!
//! - [`TsVector`] is a text as the words that it is found by, each with where it stood.
//! - [`TsQuery`] says which words a text must have, and how near one another.
//! - [`TsVector::matches`] is `@@`, [`rank`] is `ts_rank` and [`rank_by_covers`] is `ts_rank_cd`.
//! - [`Language`] (feature `languages`) reads a text: `to_tsvector`, `to_tsquery`, `ts_headline`.
//!
//! The answers are those of `PostgreSQL` 18, down to the text of an error. The crate depends on
//! nothing but the stemmers.

mod bytes;
#[cfg(feature = "languages")]
mod language;
mod matching;
mod query;
mod rank;
mod scan;
mod sent;
#[cfg(feature = "languages")]
mod text;
mod vector;

#[cfg(feature = "languages")]
pub use language::{Language, Lexed};
pub use query::{Needed, Reach, Term, TooDeep, TsQuery, Weights};
pub use rank::{BadWeight, Factors, Scaling, rank, rank_by_covers};
pub use scan::Malformed;
#[cfg(feature = "languages")]
pub use text::{BadOption, Headline, Kind, Reading, Token, Tokens};
pub use vector::{Lexeme, Place, Places, TooLong, TsVector, Weight, Words};
