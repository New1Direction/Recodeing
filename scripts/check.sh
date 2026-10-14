#!/usr/bin/env bash
# Canonical verification for orbd. Fast by default; --full runs the Docker e2e suite.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --tests
if [ "${1:-}" = "--full" ]; then
  cargo test
else
  cargo test --lib
fi
(cd agent && bun test)
(cd worker && bun test)
