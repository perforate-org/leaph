#!/usr/bin/env bash
set -euo pipefail

# Dependency-direction gate: the crates in this repository are shared by Gleaph (an Internet
# Computer graph database) and Oleaph, so none of them may reach an Internet Computer crate,
# through normal and build edges, with every feature enabled. The check is transitive.

FORBIDDEN='^(ic[-_][a-z0-9_-]*|candid[a-z0-9_-]*|canbench[a-z0-9_-]*|pocket-ic)$'

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

status=0
for crate in leaph-decimal leaph-gql leaph-gql-eval leaph-gql-keywords leaph-gql-macros leaph-gql-planner leaph-gql-value leaph-sql; do
  while read -r name _rest; do
    if [[ "$name" =~ $FORBIDDEN ]]; then
      echo "error: $crate depends on Internet Computer crate $name" >&2
      status=1
    fi
  done < <(cargo tree -p "$crate" -e normal,build --all-features --prefix none --format '{p}' | awk '!seen[$1]++')
done

if [[ $status -eq 0 ]]; then
  echo "dependency direction: ok"
fi
exit "$status"
