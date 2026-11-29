#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/build-wasm.sh
./scripts/build-ui.sh

rm -rf dist-web
mkdir -p dist-web/wasm
cp crates/recode-server/ui/index.html dist-web/
cp crates/recode-server/ui/dashboard.css dist-web/
cp crates/recode-server/ui/manifest.webmanifest dist-web/
cp crates/recode-server/ui/*.js dist-web/
cp crates/recode-server/ui/wasm/recode_wasm.js dist-web/wasm/
cp crates/recode-server/ui/wasm/recode_wasm_bg.wasm dist-web/wasm/

# Rewrite root-relative paths to relative `./` so `dist-web/` works on subpath hosts (e.g. GitHub Pages).
python3 - <<'PY'
from pathlib import Path
p = Path("dist-web/index.html")
html = p.read_text(encoding="utf-8")
html = html.replace('href="/dashboard.css"', 'href="./dashboard.css"')
html = html.replace('href="/manifest.webmanifest"', 'href="./manifest.webmanifest"')
html = html.replace('src="/', 'src="./')
p.write_text(html, encoding="utf-8")
PY

if [ -d crates/recode-server/ui/node_modules/unkernel/dist ]; then
  mkdir -p dist-web/unkernel
  cp -R crates/recode-server/ui/node_modules/unkernel/dist/. dist-web/unkernel/
  rm -f dist-web/unkernel/cli.mjs dist-web/unkernel/cli.d.mts dist-web/unkernel/node.mjs dist-web/unkernel/node.d.mts
fi

: > dist-web/.nojekyll

cat > dist-web/_headers <<'EOF'
/*
  Cross-Origin-Opener-Policy: same-origin
  Cross-Origin-Embedder-Policy: credentialless
  X-Content-Type-Options: nosniff
EOF

printf 'Built Standalone Browser OS static bundle in %s/dist-web\n' "$PWD"
