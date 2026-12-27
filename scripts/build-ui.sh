#!/usr/bin/env bash
# Builds the page's files from their TypeScript: scripts/build-ui.sh [FOLDER]. Without FOLDER they go where the
# server and the web version take them from. Use the version of bun that .github/workflows/ci.yml names: another
# one writes other bytes, and scripts/check-ui.sh refuses them.
set -euo pipefail
cd "$(dirname "$0")/.."
ui=crates/recode-server/ui
out="${1:-$ui}"
for name in backdrop commands webmcp field webgpu browser_linux browser_os; do
  bun build "$ui/src/$name.ts" --outfile="$out/$name.js" --target=browser --format=iife --minify
  node --check "$out/$name.js"
done
