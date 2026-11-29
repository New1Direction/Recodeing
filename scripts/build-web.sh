#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/build-wasm.sh
./scripts/build-ui.sh

rm -rf dist-web
mkdir -p dist-web/wasm
cp crates/recode-server/ui/index.html dist-web/
cp crates/recode-server/ui/dashboard.css dist-web/
cp crates/recode-server/ui/*.js dist-web/
cp crates/recode-server/ui/wasm/recode_wasm.js dist-web/wasm/
cp crates/recode-server/ui/wasm/recode_wasm_bg.wasm dist-web/wasm/

cat > dist-web/_headers <<'EOF'
/*
  Cross-Origin-Opener-Policy: same-origin
  Cross-Origin-Embedder-Policy: require-corp
  X-Content-Type-Options: nosniff
EOF

printf 'Built Standalone Browser OS static bundle in %s/dist-web\n' "$PWD"
