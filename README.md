# leaph

The GQL (ISO/IEC 39075) and SQL language crates shared by [Gleaph](https://github.com/perforate-org/gleaph)
and Oleaph. *leaph* is what the two names have in common.

| Crate                | Path                  | What it owns                                                                 |
| -------------------- | --------------------- | ---------------------------------------------------------------------------- |
| `leaph-gql`          | `crates/gql`          | Lexer, parser, AST, type checker, validator and formatter                    |
| `leaph-gql-value`    | `crates/gql-value`    | `Value` and its comparison, hashing and binary encoding                      |
| `leaph-gql-planner`  | `crates/gql-planner`  | Cost-based planner from the AST to a physical plan                           |
| `leaph-gql-eval`     | `crates/gql-eval`     | What expressions compute: operators, casts, `NULL`, aggregates, `ORDER BY`   |
| `leaph-gql-keywords` | `crates/gql-keywords` | Reserved and prereserved keywords, and the Gleaph dialect's qualified names  |
| `leaph-gql-macros`   | `crates/gql-macros`   | `gql_extension!`, which registers a host's extension types and functions     |
| `leaph-sql`          | `crates/sql`          | SQL front end: lowers SQL to the GQL AST so both languages share the planner |

`leaph-gql-keywords` and `leaph-gql-macros` are internal to `leaph-gql`; depend on `leaph-gql`.

Execution is not here: each database runs plans against its own storage, and takes the value-level
rules both must agree on from `leaph-gql-eval`.

SQL and GQL are equal entry points to the same data. A vertex label reads as a table whose columns
are its properties, and a SQL/PGQ `GRAPH_TABLE ( … MATCH … COLUMNS ( … ) )` reads one row per
match of a GQL pattern (its operand is parsed by `leaph-gql` with the `sql-pgq` feature).
`leaph-sql` parses SQL with `sqlparser` and lowers it to the GQL AST, so one planner serves both.
On a point read (`benches/point_query.rs`) parsing, lowering and planning SQL takes about 16 µs
against 12 µs for the same read written in GQL; a one-hop `GRAPH_TABLE` read takes about 31 µs
against 18 µs.

Cypher is a third entry point. With the `opencypher` feature, `leaph_gql::parser::parse_cypher`
reads an openCypher query into the GQL AST that means the same, so it plans exactly as that GQL
does (`crates/gql-planner/tests/cypher_plans.rs`). What it reads and refuses is in
[docs/syntax-support.md](docs/syntax-support.md#cypher).

## Using it

The crates are not published yet. Depend on them by git revision:

```toml
leaph-gql = { git = "https://github.com/perforate-org/leaph", rev = "<commit>" }
```

The toolchain is pinned nightly in `rust-toolchain.toml` (the `f128` feature needs it).

## Status

What the parser accepts is recorded in [`docs/syntax-support.md`](docs/syntax-support.md), and pinned
by `crates/gql/tests/syntax_conformance.rs`. "ADR NNNN" in comments refers to Gleaph's
[design records](https://github.com/perforate-org/gleaph/tree/main/design/adr), where these crates
were developed until they moved here.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
