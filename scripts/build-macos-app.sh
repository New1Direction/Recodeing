#!/usr/bin/env bash
set -euo pipefail

# Build a native macOS .app bundle wrapping `recode desktop`.
# Usage:
#   ./scripts/build-macos-app.sh [output_dir] [binary_path]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/target/macos-app}"
BIN_PATH="${2:-$ROOT_DIR/target/release/recode}"
APP_NAME="Recodeing.app"
BUNDLE_DIR="$OUT_DIR/$APP_NAME"
VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-0.4.0}"

if [[ ! -x "$BIN_PATH" ]]; then
  if [[ -x "$ROOT_DIR/target/debug/recode" ]]; then
    BIN_PATH="$ROOT_DIR/target/debug/recode"
  else
    echo "Binary not found at $BIN_PATH; building release binary..."
    (cd "$ROOT_DIR" && cargo build --release -p recode)
    BIN_PATH="$ROOT_DIR/target/release/recode"
  fi
fi

rm -rf "$BUNDLE_DIR"
mkdir -p "$BUNDLE_DIR/Contents/MacOS" "$BUNDLE_DIR/Contents/Resources"

cp "$BIN_PATH" "$BUNDLE_DIR/Contents/MacOS/recode"
chmod +x "$BUNDLE_DIR/Contents/MacOS/recode"

cat > "$BUNDLE_DIR/Contents/MacOS/Recodeing" <<'LAUNCHER'
#!/usr/bin/env bash
# Starts Recodeing's desktop window when the app is opened from Finder, the Dock or Spotlight.
#
# An app opened that way gets no shell environment and no working directory, so the project
# and model come from a small settings file:
#   ~/Library/Application Support/Recodeing/launch.conf
# With no project and model set there, the scripted offline demo opens instead, so the app
# always shows a window. Output goes to ~/Library/Logs/Recodeing.log.
set -euo pipefail
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SUPPORT_DIR="$HOME/Library/Application Support/Recodeing"
CONF="$SUPPORT_DIR/launch.conf"
LOG="$HOME/Library/Logs/Recodeing.log"
mkdir -p "$SUPPORT_DIR" "$(dirname "$LOG")"

if [[ ! -f "$CONF" ]]; then
  cat > "$CONF" <<'TEMPLATE'
# Recodeing desktop app settings. Lines are name=value; lines starting with # are ignored.
#
# Until both project and model are set, the app opens the offline demo.
#
# project   the folder to work in
# provider  anthropic, openai, gemini, openrouter or local
# model     a model id your account can use
#
# The API key is not stored here. Connect a provider once from the Models button in the app,
# or run `recode setup` in a terminal.
#
# project=/Users/you/code/my-app
# provider=anthropic
# model=
TEMPLATE
fi

project=""
provider=""
model=""
# Read name=value pairs as plain text; nothing in the file is ever executed.
while IFS='=' read -r name value || [[ -n "$name" ]]; do
  case "$name" in
    project) project="$value" ;;
    provider) provider="$value" ;;
    model) model="$value" ;;
  esac
done < <(grep -v '^[[:space:]]*#' "$CONF" || true)

# Arguments given on a command line replace the settings file entirely.
if [[ $# -gt 0 ]]; then
  exec "$SELF_DIR/recode" desktop "$@" >> "$LOG" 2>&1
fi

if [[ -n "$project" && -d "$project" && -n "$model" ]]; then
  args=(desktop --exit-after-session --project "$project" --model "$model")
  case "$provider" in
    anthropic | openai | gemini | openrouter | local) args+=(--provider "$provider") ;;
  esac
  cd "$project"
else
  args=(desktop --exit-after-session --demo)
  cd "$HOME"
fi
printf '%s starting: recode %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "${args[*]}" >> "$LOG"
exec "$SELF_DIR/recode" "${args[@]}" >> "$LOG" 2>&1
LAUNCHER
chmod +x "$BUNDLE_DIR/Contents/MacOS/Recodeing"

cat > "$BUNDLE_DIR/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Recodeing</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>dev.recodeing.app</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Recodeing</string>
  <key>CFBundleDisplayName</key>
  <string>Recodeing</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

# App icon from the orb artwork, when the macOS image tools are present.
ICON_SOURCE="$ROOT_DIR/crates/recode-server/ui/orb.png"
if [[ -f "$ICON_SOURCE" ]] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
  ICONSET="$(mktemp -d)/AppIcon.iconset"
  mkdir -p "$ICONSET"
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$ICON_SOURCE" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    sips -z "$((size * 2))" "$((size * 2))" "$ICON_SOURCE" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$BUNDLE_DIR/Contents/Resources/AppIcon.icns" || true
  rm -rf "$(dirname "$ICONSET")"
fi

if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$BUNDLE_DIR" >/dev/null 2>&1 || true
fi

echo "Built macOS app bundle: $BUNDLE_DIR"
