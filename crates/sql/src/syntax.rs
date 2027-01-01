//! SQL text as a tree: a lexer and a recursive-descent parser for the SQL this front end
//! lowers.
//!
//! A parser of its own, rather than a general SQL parser, keeps the code a host carries to the
//! size of what it lowers. An Internet Computer canister's code section is capped at 12 MiB, and
//! a parser for every dialect's every statement took 1.5 to 2.5 MB of it, many times the rest of
//! this crate.

pub(crate) mod ast;
mod lexer;
mod parser;

pub(crate) use lexer::{called, operator};
pub(crate) use parser::{copy, count, naming, script, session, split};
