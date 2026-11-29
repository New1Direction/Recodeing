#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bun build crates/recode-server/ui/src/backdrop.ts \
  --outfile=crates/recode-server/ui/backdrop.js \
  --target=browser \
  --format=iife
node --check crates/recode-server/ui/backdrop.js
