# GQL syntax support

Which ISO/IEC 39075 surfaces Gleaph runs, and which part of the stack refuses the rest. The parser
accepting a construct is not a promise that it executes.

The machine-checked ledgers are the source of truth for the parse, format and plan axes:
`crates/gql/tests/syntax_conformance.rs` (one row per construct family; a missing §6–§21 family fails
the build) and `plan_time_rejections_match_the_ledger` in `crates/gql-planner/tests/planner_tests.rs`.
Both use the same construct ids, `s<grammar-section>-<construct>`. This page does not repeat their
rows.

## Who refuses what

| Class | Meaning | What the caller sees |
| --- | --- | --- |
| Supported | Parsed, planned and executed | a normal result |
| Parse error | The parser does not accept the construct | a parse error at the offending token |
| Validate-rejected | Parsed, then refused by `gleaph_gql::validate` before any plan or catalog write | a validation error |
| Plan-rejected | Parsed, but the planner does not lower its semantics | `PlannerError` with a stable message |
| Catalog-rejected | Planned as an empty plan; the Router catalog refuses the definition | `RouterError::InvalidArgument` |
| Exec-rejected | Planned; the executor refuses the operator or expression | `PlanQueryError::UnsupportedOp` / `UnsupportedExpression` |
| Format-unsupported | Runs, but the AST formatter refuses it | `FormatError::Unsupported(<reason>)`, never invented text |

Silent semantic degradation is not a class: a parsed clause either changes the plan or fails.

## Dialect choices

- The implicit match mode is REPEATABLE ELEMENTS, so writing it out, `WALK`, or a `KEEP` of the
  default prefix is a no-op ([ADR 0108](https://github.com/perforate-org/gleaph/blob/main/design/adr/0108-implicit-match-mode-and-no-op-prefixes.md)).
- `"..."` is always a delimited identifier, never a string literal, so `DATE "2024-01-01"` does not
  parse; write `DATE '2024-01-01'`.
- A `SELECT` result cannot end a data-modifying statement; `RETURN` and `FINISH` can. The parser
  enforces this once through the derived statement kind
  ([ADR 0105](https://github.com/perforate-org/gleaph/blob/main/design/adr/0105-linear-statements-one-container-derived-kind.md)). The AST stores `SELECT`
  as a result statement, whereas ISO lists it among the simple query statements.
- `SELECT ... FROM` is planned as the standard's rewrite into `CALL { ... RETURN ... }` for every
  source shape (ISO/IEC 39075:2024 §14.12).
- Quoted parameter names (`$"a b"`) are out of scope.
- The `gleaph` dialect changes a graph type in place with `ALTER GRAPH TYPE <name>` (a named type)
  or `ALTER GRAPH <name>` (the type a graph has of its own) followed by
  comma-separated `ADD <element>`, `DROP NODE|EDGE TYPE <name>` and
  `ALTER NODE|EDGE TYPE <name> ADD PROPERTY <definition> | DROP PROPERTY <name> |
  ALTER PROPERTY <name> SET DEFAULT <expr> | DROP DEFAULT | SET NOT NULL | DROP NOT NULL |
  SET TYPE <type>`. ISO GQL has no such statement. `leaph_gql::validate::alter_graph_type` applies
  the changes to a stored definition; the host checks its data against them.
- `UUID` is a value type of 16 bytes, which ISO GQL does not have. A value is written as
  `CAST('a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11' AS UUID)`.
- `INET` is a value type of an address of the Internet in a network, and `CIDR` one of a network,
  which ISO GQL does not have either: `CAST('10.1.2.3/8' AS INET)`. Both are as in PostgreSQL.
- `TSVECTOR` is a value type of the words that a text is found by, and `TSQUERY` one of what is
  searched for, as in PostgreSQL: `CAST('cat:1A sat:2' AS TSVECTOR)`. What makes them of a text,
  such as `to_tsvector('english', body)`, knows a language only where the host builds
  `leaph-gql-eval` with the feature `languages`. A statement of SQL that names no language goes by
  the parameter `session.search`.
- `VECTOR(n)` is a value type of `n` floats of 32 bits, up to 16,000, and `VECTOR` one of any number
  of them, which ISO GQL does not have. They are as in `pgvector`: `CAST('[1, 2.5]' AS VECTOR(2))`,
  with its functions `l2_distance`, `cosine_distance`, `inner_product`, `l1_distance`,
  `vector_dims`, `vector_norm`, `l2_normalize` and `subvector`, and in SQL with its operators `<->`,
  `<=>`, `<#>`, `<+>`, `+`, `-`, `*` and `||`. `SUM` and `AVG` are of vectors too. `CREATE INDEX …
  USING {hnsw | ivfflat} (column vector_cosine_ops)` is an index of vectors, which the host keeps in
  a way of its own.
- `JSON` is a value type of a document, which ISO GQL does not have. A value is written as
  `CAST('{"a": [1, null]}' AS JSON)`, and its parts are read by the functions that PostgreSQL has
  for `jsonb`, such as `jsonb_extract_path(doc, 'a', '0')` and `jsonb_contains(doc, other)`.
- In the `gleaph` dialect a property definition may end in `INLINE` (node or edge) and
  `DEFAULT <expr>`.
- In the `gleaph` dialect `CHEAPEST` stands wherever `SHORTEST` may: `ANY CHEAPEST
  (a)-[e:Road COST e.km]->+(b)` chooses the path whose edges come to the least. `COST <expr>` is the
  last thing in the brackets of an edge, after a `WHERE`, and each repeated edge has one. Spanner
  Graph and Ultipa write it so too. A path of more than one edge is not planned yet.
- The `cypher` feature adds Cypher's `MERGE <insert path pattern>` with any number of
  `ON MATCH SET <items>` and `ON CREATE SET <items>` actions. The pattern binds its variables as a
  `MATCH` in `DIFFERENT EDGES` mode would; each incoming row sees the writes of the rows before it,
  so a pattern repeated across rows is inserted once.
- The `cypher` feature adds the `SET v += <map>` item, which merges a map into the properties:
  the properties it names are set, the others are kept. A map literal plans as one `SET v.k = x`
  per property; any other map value (a parameter, a record) plans as one `AllProperties` item
  with `PropertyMapWrite::Merge`.

- The `cypher` feature adds list comprehensions `[x IN list WHERE filter | project]` (both parts
  optional) and the list predicates `all|any|none|single(x IN list WHERE predicate)`. The element
  variable is bound in the body only: it is not a row variable, and it hides a row variable of
  the same name there. In this feature `[x IN list]` is a comprehension, not a one-element list
  holding `x IN list`, and `RETURN all(x IN …)` is the predicate, not `RETURN ALL`.
- The `cypher` feature adds `reduce(acc = init, x IN list | step)`: `step` runs once per element
  with `acc` bound to the value so far and `x` to the element, both in `step` only.
- `iterate(x = init WHILE condition | step)`: `x` is `init` at first and then what `step` comes to,
  for as long as `condition` is true; the whole is what `x` is at last. `x` is bound in
  `condition` and `step` only. It is what a loop of a PL/pgSQL function becomes.
- The `cypher` feature names Cypher's string and list functions as `ast::CypherFunction`:
  `replace`, `split`, `substring` (start counted from 0), `reverse` (string or list), `keys`,
  `properties`, `range` (end inclusive), `head`, `last` and `tail`. They stay ordinary function
  calls; validation refuses a call with the wrong number of arguments, and the host evaluates
  them.

## Cypher

With the `opencypher` feature, `parser::parse_cypher` reads openCypher into the GQL AST. The table
in `crates/gql/src/parser/cypher.rs` lists each clause and the GQL it becomes; `WITH` becomes
`RETURN … NEXT`, `UNWIND` becomes `FOR`, `CREATE` becomes `INSERT`, and the Gleaph `SEARCH` clause
reads as it does in GQL. Inside patterns `:A:B` is `:A&B`, `-[*1..3]->` is `-[]->{1,3}`, `--` is
`-`, and `shortestPath(…)` is `ANY SHORTEST …`. `"…"` is a string literal, and `--` is an edge,
not a comment. Function names GQL spells differently are renamed (`toUpper`, `collect`,
`elementId`, `type`, `startNode`, `toInteger` and the other conversions).

- **`MERGE`:** `MERGE pattern [ON MATCH SET …] [ON CREATE SET …]` reads into the same statement
  as GQL's `cypher` extension (below) and plans to a `Merge` step: for each row it binds every
  match of the pattern, or inserts the elements the row does not bind when nothing matches. A
  bound edge variable cannot be merged.
- **Refused at parse:** `CALL`, `FOREACH`, `LOAD CSV`, `USE`, `id()` (use `elementId()`),
  and `WITH` inside a `UNION` branch.
- **Relationship uniqueness:** a Cypher `MATCH` never binds one relationship twice, so it is
  planned in `DIFFERENT EDGES` mode: a `DistinctEdges` step drops rows that bind one edge to two
  edge variables (variable-length groups included). Paths under `shortestPath(…)` are not checked.

## Variables cannot be rebound

`LET`, `FOR` and `LET ... IN ... END` introduce variables, and a name already in scope is rejected,
never rebound (§14.7 with §10.3 SR 7; §14.8 SR 10–11; §20.5 SR 3–4). The executor enforces the same
rule at run time, so a plan that bypasses validation cannot overwrite a binding either. A `LET` value
reads only the incoming working record, not an earlier item of the same list (§14.7 SR 7): write
`LET x = n.k + 1 LET y = x * 2`, not `LET x = n.k + 1, y = x * 2`.

`INSERT` binds the variables it names, for the rest of the statement and for the one after `NEXT`. A node variable that
is bound already, by the same `INSERT` too, is that node: it may not be given labels or properties
again. An edge is always new, so its variable may not be bound.

## Not supported

- **Plan-rejected:** a repeated part of a path that is more than one edge (`((a)-[]->(b)-[]->(c)){1,3}`); a
  variable, a path mode or alternatives for a part of a path; a path search over more than one edge;
  `DIFFERENT EDGES` mixed with a path search; the path search `ALL`; a path count given as a parameter (`SHORTEST $k`); ambient `SET`/`REMOVE`/`DELETE`; `CREATE`/`DROP SCHEMA`.
- **Catalog-rejected:** `CREATE GRAPH TYPE ... LIKE <graph>` and `AS COPY OF` sources
  ([ADR 0013](https://github.com/perforate-org/gleaph/blob/main/design/adr/0013-gql-graph-type-catalog-on-router.md)).
- **Exec-rejected:** the predicates `IS TYPED`, `IS NORMALIZED`, `IS DIRECTED`, `ALL_DIFFERENT`,
  `SAME`, `PROPERTY_EXISTS`, `IS SOURCE OF` / `IS DESTINATION OF`, `EXISTS { ... }`; the functions and
  expressions `UPPER`, `LOWER`, `TRIM`, `NORMALIZE`, `CHAR_LENGTH`, `BYTE_LENGTH`, `PATH_LENGTH`,
  `ELEMENTS`, `LET ... END`, `VALUE { ... }`, `PATH [ ... ]`; named `CALL <procedure>` outside the
  Gleaph procedures (inline `CALL { ... }` runs); edge-property aggregates over a variable-length
  edge group.
- **Parse errors** (valid ISO the parser does not accept yet, each a `Parse::Err` ledger row): bare
  `{ ... }` blocks; `OPTIONAL { ... }`; `RETURN *` with
  `ORDER BY`/`GROUP BY`/`LIMIT`; `NEXT` chains inside procedure bodies; several graph-type element
  forms (`NODE TYPE`, `IMPLIES`, multi-label edge endpoints); `TABLE`/closed reference types and
  `PROPERTY VALUE`; relative catalog references (`../s/g`); `VARIABLE` object expressions;
  `GRAPH`/`TABLE` value expressions; `CASE x WHEN = 1`; non-ASCII whitespace.

## Formatter canonicalizations

The formatter renders every expression the parser produces and re-parses to the same AST. Where the
AST does not keep which spelling was written, it picks one:

| Input | Rendered as |
| --- | --- |
| `IS :: T` | `IS TYPED T` |
| `COUNT(ALL x)` | `COUNT(x)` |
| `age :: INT64` in a graph type | `age INT64` |
| `CONNECTING (A -> B)` | `CONNECTING (A->B)` |
| `CALL p()` | `CALL p` |
| a reserved word used as a name | a quoted identifier |
| `PROPERTY GRAPH g = h` / `BINDING TABLE t = b` | `GRAPH g = h` / `TABLE t = b` |
| `MATCH ANY PATHS ...` with no count | `MATCH ANY ...` |
