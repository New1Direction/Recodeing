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
VERSION="${VERSION:-0.2.0}"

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
set -euo pipefail
SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec "$SELF_DIR/recode" desktop "$@"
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

if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$BUNDLE_DIR" >/dev/null 2>&1 || true
fi

echo "Built macOS app bundle: $BUNDLE_DIR"
