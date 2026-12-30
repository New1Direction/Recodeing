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
[[ -n "$VERSION" ]] || { echo "build-macos-app.sh: no version in $ROOT_DIR/Cargo.toml" >&2; exit 1; }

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

# The app is a small native window (packaging/macos/RecodeingApp.swift) when the Swift compiler
# is present. Without it, a script launcher opens the dashboard in an installed browser.
NATIVE_WINDOW=0
# The window is built for the same processor as the bundled `recode` (a release builds the Intel
# app on an Apple Silicon Mac) and for the oldest macOS the app supports (LSMinimumSystemVersion).
SWIFT_TARGET=""
BIN_ARCH="$(lipo -archs "$BIN_PATH" 2>/dev/null || true)"
case "$BIN_ARCH" in
  arm64 | x86_64) SWIFT_TARGET="$BIN_ARCH-apple-macos13.0" ;;
esac
if command -v swiftc >/dev/null 2>&1 &&
  swiftc -O ${SWIFT_TARGET:+-target "$SWIFT_TARGET"} -o "$BUNDLE_DIR/Contents/MacOS/Recodeing" \
    "$ROOT_DIR/packaging/macos/RecodeingApp.swift" "$ROOT_DIR/packaging/macos/RecodeingFirstOpen.swift" \
    "$ROOT_DIR/packaging/macos/RecodeingWalkAway.swift" \
    "$ROOT_DIR/packaging/macos/RecodeingCloud.swift" "$ROOT_DIR/packaging/macos/RecodeingPage.swift" \
    "$ROOT_DIR/packaging/macos/RecodeingCloudWindow.swift" "$ROOT_DIR/packaging/macos/RecodeingMenuBar.swift" \
    "$ROOT_DIR/packaging/macos/RecodeingAgentStart.swift" "$ROOT_DIR/packaging/macos/RecodeingFolders.swift" \
    -framework Cocoa -framework WebKit -framework UserNotifications; then
  NATIVE_WINDOW=1
else
  echo "Swift compiler not available; building the browser launcher instead." >&2
fi

if [[ "$NATIVE_WINDOW" == 0 ]]; then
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
PID_FILE="$SUPPORT_DIR/desktop.pid"
mkdir -p "$SUPPORT_DIR" "$(dirname "$LOG")"

if [[ ! -f "$CONF" ]]; then
  cat > "$CONF" <<'TEMPLATE'
# Recodeing desktop app settings. Lines are name=value; lines starting with # are ignored.
#
# Until both project and model are set, the app opens the offline demo.
#
# project   the folder to work in
# provider  anthropic, claude-agent, chatgpt, openai, gemini, gemini-agent, deepseek, openrouter or local
#           (claude-agent uses your Claude Code login; chatgpt uses a ChatGPT plan)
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

# The log holds the private session link, so only the owner may read it.
touch "$LOG"
chmod 600 "$LOG"

# Opens a session link in an app window. The link goes through a private page, as
# `recode desktop` does, so it never appears in a process list.
open_window() {
  local link="$1" dir page bin
  dir="$(mktemp -d "${TMPDIR:-/tmp}/recode-open-XXXXXX")"
  chmod 700 "$dir"
  page="$dir/open.html"
  (umask 077 && printf '<!doctype html><meta charset="utf-8"><meta http-equiv="refresh" content="0;url=%s"><title>Recodeing</title>\n' "$link" > "$page")
  for bin in \
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge" \
    "/Applications/Arc.app/Contents/MacOS/Arc"; do
    if [[ -x "$bin" ]]; then
      "$bin" "--app=file://$page" > /dev/null 2>&1 &
      disown
      (sleep 30; rm -rf "$dir") > /dev/null 2>&1 &
      disown
      return 0
    fi
  done
  open "$page"
  (sleep 30; rm -rf "$dir") > /dev/null 2>&1 &
  disown
}

# Brings the window that already shows the session to the front. A session serves one window,
# so a second one would only say "disconnected". Falls back to opening a window when none shows
# the session, and to bringing the browser forward when macOS does not let this app ask it.
show_window() {
  local origin="$1" link="$2" app answer
  for app in "Google Chrome" "Microsoft Edge"; do
    pgrep -xq "$app" || continue
    # `origin` is http://127.0.0.1:<digits>, checked by the pattern that found the link.
    if answer="$(osascript -e "tell application \"$app\"
      repeat with w in windows
        if URL of active tab of w starts with \"$origin\" then
          set index of w to 1
          activate
          return \"shown\"
        end if
      end repeat
      return \"none\"
    end tell" 2> /dev/null)"; then
      if [[ "$answer" == "shown" ]]; then
        return 0
      fi
    else
      open -a "$app"
      return 0
    fi
  done
  open_window "$link"
}

# Opening the app while a session is running shows that session again instead of starting a
# second one. The launcher itself always exits at once: it is a script, and macOS reports a
# script that stays running behind a Dock icon as "not responding".
if [[ -f "$PID_FILE" ]]; then
  pid="$(cat "$PID_FILE" 2> /dev/null || true)"
  if [[ "$pid" =~ ^[0-9]+$ ]] && kill -0 "$pid" 2> /dev/null &&
    ps -p "$pid" -o command= | grep -q "/recode desktop"; then
    # Only a link printed by this run counts: the log also holds links from sessions that ended.
    link="$(awk '/ starting: recode desktop/ { link = "" }
      /^http:\/\/127\.0\.0\.1:[0-9]+\/#[0-9a-f]+$/ { link = $0 }
      END { print link }' "$LOG" | grep -xE 'http://127\.0\.0\.1:[0-9]+/#[0-9a-f]{64}' || true)"
    if [[ -n "$link" ]]; then
      printf '%s showing the running session (pid %s)\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$pid" >> "$LOG"
      show_window "${link%%/#*}" "$link"
      exit 0
    fi
  fi
  rm -f "$PID_FILE"
fi

if [[ -n "$project" && -d "$project" && -n "$model" ]]; then
  args=(desktop --exit-after-session --project "$project" --model "$model")
  case "$provider" in
    anthropic | claude-agent | chatgpt | openai | gemini | gemini-agent | deepseek | openrouter | local)
      args+=(--provider "$provider") ;;
  esac
  cd "$project"
else
  mkdir -p "$HOME/RecodeingApps/welcome"
  args=(desktop --exit-after-session --project "$HOME/RecodeingApps/welcome")
  cd "$HOME/RecodeingApps/welcome"
fi
printf '%s starting: recode %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "${args[*]}" >> "$LOG"
nohup "$SELF_DIR/recode" "${args[@]}" < /dev/null >> "$LOG" 2>&1 &
echo "$!" > "$PID_FILE"
disown
LAUNCHER
fi
chmod +x "$BUNDLE_DIR/Contents/MacOS/Recodeing"

# The native window is a normal app with a Dock icon. The script launcher has no window of its
# own, so it must not appear as a running app.
if [[ "$NATIVE_WINDOW" == 1 ]]; then
  MODE_KEYS='  <key>NSPrincipalClass</key>
  <string>NSApplication</string>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
  </dict>
  <key>NSMicrophoneUsageDescription</key>
  <string>Recodeing uses the microphone only when you press the voice button.</string>'
else
  MODE_KEYS='  <key>LSUIElement</key>
  <true/>'
fi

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
${MODE_KEYS}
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

# With RECODE_MAC_SIGN_IDENTITY set (a release with the Apple secrets, see docs/RELEASING.md),
# the app is signed with that Developer ID, inside out, with the hardened runtime, and any
# failure stops the build. Without it, the app is signed ad hoc, as it always was.
if [[ -n "${RECODE_MAC_SIGN_IDENTITY:-}" ]]; then
  if [[ "$NATIVE_WINDOW" == 0 ]]; then
    echo "build-macos-app: Developer ID signing needs the native window, and Swift is missing" >&2
    exit 1
  fi
  "$ROOT_DIR/scripts/macos-signing.sh" sign app "$BUNDLE_DIR"
elif command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$BUNDLE_DIR" >/dev/null 2>&1 || true
fi

echo "Built macOS app bundle: $BUNDLE_DIR"
