//! What a plan's expressions compute, shared by every host that executes `leaph-gql` plans.
//!
//! Two hosts that answer the same query must agree on `NULL`, on how numbers widen, on which
//! comparisons are errors and on how rows sort. Those rules are here once. This crate knows no
//! physical plan, storage or binding: it takes [`Value`](leaph_gql::Value)s and returns them.

#![cfg_attr(test, feature(f128))]

pub mod aggregate;
pub mod attempt;
pub mod cast;
pub mod construct;
#[cfg(feature = "cypher")]
pub mod cypher;
pub mod first;
pub mod json;
pub mod part;
pub mod postgres;
pub mod scalar;
pub mod sort_order;
mod state;
pub mod store;
mod temporal;
pub mod window;
pub mod wrong;
