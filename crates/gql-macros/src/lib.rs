//! Proc macros for `leaph-gql`.

use proc_macro::TokenStream;

mod gql_extension_impl;

/// Declares vendor GQL extensions: wire [`ExtensionValue`](::leaph_gql::value::ExtensionValue)
/// types, binary decode tables, optional expression intrinsics, and optional path extensions.
///
/// See `leaph_gql::extensions` module documentation for the DSL.
#[proc_macro]
pub fn define_gql_extension(input: TokenStream) -> TokenStream {
    gql_extension_impl::expand(input)
}
