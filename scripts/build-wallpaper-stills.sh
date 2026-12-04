#!/usr/bin/env bash
# Draw the wallpaper picker's stills ahead of time into crates/recode-server/ui/wallpaper-stills.js.
# Run after adding or changing a scene (after scripts/build-wallpapers.sh). Needs macOS and swiftc:
# the stills are drawn in WebKit, the engine of the macOS app, in a window that is never shown.
set -euo pipefail
cd "$(dirname "$0")/.."
ui=crates/recode-server/ui
tool_dir=$(mktemp -d)
trap 'rm -rf "$tool_dir"' EXIT
swiftc -O -o "$tool_dir/wallpaper-stills" scripts/wallpaper-stills.swift
"$tool_dir/wallpaper-stills" "$ui/wallpaper-scenes.js" "$ui/wallpaper-stills.js"
node --check "$ui/wallpaper-stills.js"
