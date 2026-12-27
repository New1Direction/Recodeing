#!/usr/bin/env bash
# The page's TypeScript has no type errors, and the built files in the repository are the ones it gives. Without
# this a variable that does not exist reached three of the web version's screens, and a change to a source could
# be merged without its built file. Needs bun and the network, for the TypeScript compiler.
set -euo pipefail
cd "$(dirname "$0")/.."
ui=crates/recode-server/ui
bunx --package typescript@5.9.3 tsc -p "$ui"
built="$(mktemp -d)"
trap 'rm -rf "$built"' EXIT
scripts/build-ui.sh "$built" > /dev/null
for file in "$built"/*.js; do
  cmp "$file" "$ui/$(basename "$file")" || {
    echo "$ui/$(basename "$file") is not what its source gives: run scripts/build-ui.sh with bun $(sed -n 's/^ *bun-version: //p' .github/workflows/ci.yml | head -1)" >&2
    exit 1
  }
done
echo "page sources: types and built files agree"
