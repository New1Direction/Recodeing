#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
CARGO_INCREMENTAL=0 cargo build -p recode-wasm --target wasm32-unknown-unknown --release
mkdir -p crates/recode-server/ui/wasm
wasm-bindgen \
  --target web \
  --no-typescript \
  --out-dir crates/recode-server/ui/wasm \
  target/wasm32-unknown-unknown/release/recode_wasm.wasm
