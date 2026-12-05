#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/build-wasm.sh
./scripts/build-ui.sh

./scripts/assemble-web.sh dist-web

# Bundle same-origin Unkernel Alpine rootfs (3.86 MB) for zero-CORS python3/git/apk in Browser OS.
mkdir -p .cache/distros dist-web/app/distros
if [ ! -f .cache/distros/alpine.erofs ]; then
  curl -fsSL --retry 2 \
    "https://github.com/pithings/unkernel/releases/download/v0.3.0-261129-61519ce/alpine.erofs" \
    -o .cache/distros/alpine.erofs || rm -f .cache/distros/alpine.erofs
fi
if [ -f .cache/distros/alpine.erofs ]; then
  cp .cache/distros/alpine.erofs dist-web/app/distros/alpine.erofs
fi

if [ -d crates/recode-server/ui/node_modules/unkernel/dist ]; then
  mkdir -p dist-web/app/unkernel
  cp -R crates/recode-server/ui/node_modules/unkernel/dist/. dist-web/app/unkernel/
  rm -f dist-web/app/unkernel/cli.mjs dist-web/app/unkernel/cli.d.mts dist-web/app/unkernel/node.mjs dist-web/app/unkernel/node.d.mts
fi

printf 'Built the site in %s/dist-web: the landing page, and the browser app under app/\n' "$PWD"
