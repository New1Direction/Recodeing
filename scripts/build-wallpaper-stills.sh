#!/usr/bin/env bash
# Draw the wallpaper picker's stills and the appearance presets' stills ahead of time into
# crates/recode-server/ui/wallpaper-stills.js. Run after adding or changing a scene (after
# scripts/build-wallpapers.sh), a preset, or a built-in theme's colours. Needs macOS, swiftc and
# node: the stills are drawn in WebKit, the engine of the macOS app, in a window never shown.
set -euo pipefail
cd "$(dirname "$0")/.."
ui=crates/recode-server/ui
tool_dir=$(mktemp -d)
trap 'rm -rf "$tool_dir"' EXIT
swiftc -O -o "$tool_dir/wallpaper-stills" scripts/wallpaper-stills.swift
node scripts/theme-colors.cjs > "$tool_dir/theme-colors.json"
"$tool_dir/wallpaper-stills" "$ui/wallpaper-scenes.js" "$ui/appearance-presets.js" "$tool_dir/theme-colors.json" "$ui/wallpaper-stills.js"
node --check "$ui/wallpaper-stills.js"
