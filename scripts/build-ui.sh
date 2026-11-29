#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bun build crates/recode-server/ui/src/backdrop.ts \
  --outfile=crates/recode-server/ui/backdrop.js \
  --target=browser \
  --format=iife
bun build crates/recode-server/ui/src/commands.ts \
  --outfile=crates/recode-server/ui/commands.js \
  --target=browser \
  --format=iife \
  --minify
node --check crates/recode-server/ui/backdrop.js
node --check crates/recode-server/ui/commands.js
