#!/usr/bin/env bash
# Enroll a Mac (e.g. Mac Mini) as a persistent macOS/iOS build satellite (`orbd-runner`)
# connected over Tailscale to your Recodeing Cloud Linux host (`orbd-runnerd`).
#
# Usage:
#   bash scripts/mac-satellite.sh \
#     --control http://100.89.94.117:7700 \
#     --name mac-mini \
#     --token orbdrt1....
set -euo pipefail

CONTROL=""
NAME="$(scutil --get LocalHostName 2>/dev/null || hostname -s)"
TOKEN=""
MAX_CONCURRENT="2"
STATE_DIR="$HOME/.orbd-runner"
SKIP_BUILD="0"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --control) CONTROL="$2"; shift 2 ;;
    --name) NAME="$2"; shift 2 ;;
    --token) TOKEN="$2"; shift 2 ;;
    --max-concurrent) MAX_CONCURRENT="$2"; shift 2 ;;
    --state-dir) STATE_DIR="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD="1"; shift ;;
    -h|--help)
      sed -n '2,10p' "$0"
      exit 0
      ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

if [[ -z "$CONTROL" || -z "$TOKEN" ]]; then
  echo "Usage: bash scripts/mac-satellite.sh --control http://<tailscale-ip>:7700 --name mac-mini --token <orbdrt1...>" >&2
  exit 1
fi

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
RUNNER_BIN="$BIN_DIR/orbd-runner"
mkdir -p "$BIN_DIR" "$STATE_DIR"

if [[ "$SKIP_BUILD" != "1" ]] || [[ ! -x "$RUNNER_BIN" ]]; then
  echo "==> Building release orbd-runner..."
  (cd "$REPO_ROOT" && CARGO_INCREMENTAL=0 cargo build --locked --release -p orbd-runner)
  install -m 0755 "$REPO_ROOT/target/release/orbd-runner" "$RUNNER_BIN"
fi

echo "==> Probing local macOS toolchains (swift, xcodebuild, bun, cargo)..."
"$RUNNER_BIN" probe

echo "==> Enrolling satellite '$NAME' against $CONTROL..."
printf '%s\n' "$TOKEN" | "$RUNNER_BIN" enroll \
  --control "$CONTROL" \
  --name "$NAME" \
  --state-dir "$STATE_DIR" \
  --max-concurrent "$MAX_CONCURRENT"

if [[ "$(uname -s)" == "Darwin" ]]; then
  PLIST_DIR="$HOME/Library/LaunchAgents"
  PLIST="$PLIST_DIR/com.recodeing.orbd-runner.plist"
  LOG_DIR="$HOME/Library/Logs/recodeing"
  mkdir -p "$PLIST_DIR" "$LOG_DIR"
  cat >"$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.recodeing.orbd-runner</string>
  <key>ProgramArguments</key>
  <array>
    <string>$RUNNER_BIN</string>
    <string>run</string>
    <string>--state-dir</string>
    <string>$STATE_DIR</string>
    <string>--max-concurrent</string>
    <string>$MAX_CONCURRENT</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:$HOME/.cargo/bin:$HOME/.bun/bin:$HOME/.local/bin</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>$LOG_DIR/orbd-runner.out.log</string>
  <key>StandardErrorPath</key>
  <string>$LOG_DIR/orbd-runner.err.log</string>
</dict>
</plist>
EOF
  launchctl bootout "gui/$(id -u)" "$PLIST" >/dev/null 2>&1 || true
  launchctl bootstrap "gui/$(id -u)" "$PLIST"
  echo "==> Installed and started LaunchAgent: $PLIST"
  echo "    Logs: $LOG_DIR/orbd-runner.{out,err}.log"
else
  echo "==> Enrolled! Start runner with: $RUNNER_BIN run --state-dir $STATE_DIR --max-concurrent $MAX_CONCURRENT"
fi
