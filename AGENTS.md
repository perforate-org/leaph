# leaph: rules for contributors and agents

Code, comments, commit messages and pull requests are in English.

## Scope

These crates define the GQL language for two databases, Gleaph and Oleaph DB. They stay free of any
host's storage, runtime or network: no Internet Computer crate (enforced by
`scripts/check-dependency-direction.sh`), no executor. Host-specific meaning belongs to the host;
what is shared here is syntax, values, validation, planning and value-level evaluation
(`leaph-gql-eval`: operators, casts, aggregates, `ORDER BY`). The Gleaph dialect (`gleaph`
feature) is part of the language both hosts accept.

## Design principles

- DRY: one definition per rule or name. A host that needs a name the planner recognises re-exports
  it from `leaph_gql::dialect` instead of spelling it again.
- Behaviour lives in types (enums, newtypes, typestates), not `bool` or strings.
  `max-struct-bools = 0` and `max-fn-params-bools = 0` enforce part of this.
- Encapsulation: private fields, narrow interfaces.
- No `mod.rs`; use `foo.rs` + `foo/`.
- Library code never panics: no `unwrap`, `expect` or indexing.

## Lints

`[workspace.lints]` in `Cargo.toml` is the single definition. Each crate names the lints it is not
yet clean of in a `#![expect(..., reason = "...")]` at its root; the expectation fails once the
crate is clean, so it is removed then and never comes back. Lints are not silenced with `allow`.

## Gate (CI runs these)

```sh
cargo fmt --all --check
scripts/check-dependency-direction.sh
cargo clippy --workspace --all-targets
cargo clippy --workspace --all-targets --all-features
cargo +stable check -p leaph-gql-planner -p leaph-gql-eval -p leaph-sql --no-default-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features
cargo test --workspace
cargo test --workspace --all-features
cargo test --no-run -p leaph-gql -p leaph-gql-eval --target wasm32-unknown-unknown --all-features
cargo kani -p leaph-decimal -Z stubbing
```
