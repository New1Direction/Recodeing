#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
bun build crates/recode-server/ui/src/backdrop.ts \
  --outfile=crates/recode-server/ui/backdrop.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/commands.ts \
  --outfile=crates/recode-server/ui/commands.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/webmcp.ts \
  --outfile=crates/recode-server/ui/webmcp.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/aside.ts \
  --outfile=crates/recode-server/ui/aside.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/rl.ts \
  --outfile=crates/recode-server/ui/rl.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/webgpu.ts \
  --outfile=crates/recode-server/ui/webgpu.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/browser_linux.ts \
  --outfile=crates/recode-server/ui/browser_linux.js \
  --target=browser \
  --format=iife \
  --minify
bun build crates/recode-server/ui/src/browser_os.ts \
  --outfile=crates/recode-server/ui/browser_os.js \
  --target=browser \
  --format=iife \
  --minify
node --check crates/recode-server/ui/backdrop.js
node --check crates/recode-server/ui/commands.js
node --check crates/recode-server/ui/webmcp.js
node --check crates/recode-server/ui/aside.js
node --check crates/recode-server/ui/rl.js
node --check crates/recode-server/ui/webgpu.js
node --check crates/recode-server/ui/browser_linux.js
node --check crates/recode-server/ui/browser_os.js
