#!/usr/bin/env bash
# Lays out the GitHub Pages site from files already built in the repo: the landing page (site/)
# at the root and the browser app (crates/recode-server/ui) under app/. It compiles nothing and
# downloads nothing; scripts/build-web.sh builds the app first and adds the optional extras.
#
# Usage: scripts/assemble-web.sh <out-dir>
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <out-dir>" >&2
  exit 2
fi
OUT="$1"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
UI="$ROOT_DIR/crates/recode-server/ui"
APP="$OUT/app"

# The out-dir is deleted and rebuilt, so it must be a folder of its own: never empty, /, the
# home folder, the checkout, or the folder this runs in.
real_out="$(cd "$OUT" 2>/dev/null && pwd -P || true)"
for keep in / "$HOME" "$ROOT_DIR" "$PWD"; do
  if [[ -z "$OUT" || "$real_out" == "$(cd "$keep" && pwd -P)" ]]; then
    echo "assemble-web: refusing to replace '$OUT'; give a new folder, such as dist-web" >&2
    exit 2
  fi
done

rm -rf "$OUT"
mkdir -p "$APP/wasm"

# The browser app.
cp "$UI/index.html" "$UI"/*.css "$UI"/*.js "$UI/manifest.webmanifest" "$UI/orb.png" \
  "$UI/space-grotesk.woff2" "$APP/"
cat "$UI"/dashboard/*.js >"$APP/dashboard.js"  # one script in parts: src/page_script.rs
cp "$UI/wasm/recode_wasm.js" "$UI/wasm/recode_wasm_bg.wasm" "$APP/wasm/"

# The app's page uses root paths (/dashboard.css) for the local server. The site lives under a
# path (/Recodeing/app/), so they become relative.
python3 - "$APP/index.html" <<'PY'
import re
import sys
from pathlib import Path

page = Path(sys.argv[1])
html = page.read_text(encoding="utf-8")
html = re.sub(r'(href|src)="/(?!/)', r'\1="./', html)
page.write_text(html, encoding="utf-8")
PY

# The landing page, with the few files it shares with the app and the README.
cp "$ROOT_DIR/site/index.html" "$ROOT_DIR"/site/landing*.css "$ROOT_DIR"/site/landing*.js \
  "$ROOT_DIR"/site/booth*.js "$ROOT_DIR"/site/booth*.webp "$ROOT_DIR/site/booth-card.jpg" \
  "$ROOT_DIR/site/booth.woff2" "$ROOT_DIR/site/sw.js" "$OUT/"
if [[ -f "$ROOT_DIR/site/CNAME" ]]; then
  cp "$ROOT_DIR/site/CNAME" "$OUT/CNAME"
fi
cp "$UI/orb.png" "$UI/space-grotesk.woff2" "$OUT/"
cp "$ROOT_DIR/docs/assets/walkaway-proof.mp4" "$ROOT_DIR/docs/assets/walkaway-proof-receipt.png" "$OUT/"

# Placeholder docs directory for standalone assemble-web builds; pages.yml replaces dist-web/docs
# with the full Next.js + Fumadocs static export from docs-site/out.
mkdir -p "$OUT/docs"
cat >"$OUT/docs/index.html" <<'EOF'
<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>Recodeing Documentation</title>
  </head>
  <body>
    <p><a href="https://github.com/New1Direction/Recodeing/tree/main/docs">Recodeing Documentation</a></p>
  </body>
</html>
EOF

: >"$OUT/.nojekyll"
cat >"$OUT/_headers" <<'EOF'
/*
  Cross-Origin-Opener-Policy: same-origin
  Cross-Origin-Embedder-Policy: credentialless
  X-Content-Type-Options: nosniff
EOF
