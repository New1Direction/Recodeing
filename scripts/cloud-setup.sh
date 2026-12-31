#!/usr/bin/env bash
# Provision a dedicated Linux cloud host (Ubuntu/Debian) for Recodeing Cloud + ImOrb (`orbd`) +
# Tailscale HTTPS phone access.
#
# Usage:
#   bash scripts/cloud-setup.sh --project /srv/my-app --origin https://box.tail123.ts.net
#
# What it does (idempotent, never stores secrets in Git or SQLite):
#   1. Checks Linux prerequisites (Docker, nftables, bridge-nf, git, tailscale, optional vercel/gh)
#   2. Builds release `recode` and `orbd` binaries (or reuses existing release binaries)
#   3. Initializes `~/.orbd` (`orbd host init`) if missing
#   4. Creates `~/.config/recode/cloud.env` (`chmod 600`) template for API/Vercel/push tokens
#   5. Generates systemd user services via `recode cloud init-systemd`
#   6. Prints exact `systemctl` and `tailscale serve` activation commands.
set -euo pipefail

PROJECT="${PWD}"
ORIGIN=""
PORT="7842"
ORBD_HOME="${ORBD_HOME:-$HOME/.orbd}"
SKIP_BUILD="0"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --project) PROJECT="$2"; shift 2 ;;
    --origin) ORIGIN="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --orbd-home) ORBD_HOME="$2"; shift 2 ;;
    --skip-build) SKIP_BUILD="1"; shift ;;
    -h|--help)
      sed -n '2,15p' "$0"
      exit 0
      ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
  esac
done

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
echo "==> Recodeing Cloud setup (repo: $REPO_ROOT)"

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "Note: running outside Linux; orbd Docker+nftables isolation requires a Linux host." >&2
fi

for cmd in git cargo curl; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Missing required tool: $cmd" >&2
    exit 1
  fi
done

for opt in docker nft tailscale gh vercel; do
  if command -v "$opt" >/dev/null 2>&1; then
    echo "  [ok] $opt ($(command -v "$opt"))"
  else
    echo "  [--] $opt not found (optional depending on backend/adapter)"
  fi
done

if command -v gh >/dev/null 2>&1; then
  if gh auth status >/dev/null 2>&1; then
    echo "  [ok] GitHub CLI authenticated (private repositories are ready for Add a project)"
  else
    echo "  [--] GitHub CLI not signed in yet — run 'gh auth login' once to clone/push private repos"
  fi
fi

if [[ -z "$ORIGIN" ]] && command -v tailscale >/dev/null 2>&1; then
  TS_DNS="$(tailscale status --json 2>/dev/null | sed -n 's/.*"DNSName"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 | sed 's/\.$//')"
  if [[ -n "$TS_DNS" ]]; then
    ORIGIN="https://${TS_DNS}"
    echo "  [ok] Auto-detected Tailscale HTTPS origin: $ORIGIN"
  fi
fi

if [[ "$SKIP_BUILD" != "1" ]]; then
  echo "==> Building release binaries (recode + orbd)..."
  (cd "$REPO_ROOT" && cargo build --locked --release -p recode -p orbd)
fi

BIN_DIR="$HOME/.local/bin"
mkdir -p "$BIN_DIR"
if [[ -f "$REPO_ROOT/target/release/recode" ]]; then
  install -m 0755 "$REPO_ROOT/target/release/recode" "$BIN_DIR/recode"
fi
if [[ -f "$REPO_ROOT/target/release/orbd" ]]; then
  install -m 0755 "$REPO_ROOT/target/release/orbd" "$BIN_DIR/orbd"
fi

if [[ ! -f "$ORBD_HOME/host.db" ]] && [[ -x "$BIN_DIR/orbd" ]]; then
  echo "==> Initializing ImOrb host home at $ORBD_HOME..."
  "$BIN_DIR/orbd" host --home "$ORBD_HOME" init || true
fi

ENV_DIR="$HOME/.config/recode"
ENV_FILE="$ENV_DIR/cloud.env"
mkdir -p "$ENV_DIR"
if [[ ! -f "$ENV_FILE" ]]; then
  (
    umask 077
    cat >"$ENV_FILE" <<'EOF'
# Recodeing Cloud secrets (chmod 600). Referenced by env var NAME in Bot Cloud Settings.
# Never commit this file.
#
# Model provider API keys (for orbd Docker workers and/or local recode workers):
# ANTHROPIC_API_KEY=sk-ant-...
# OPENROUTER_API_KEY=sk-or-...
#
# Deployment adapter token (Vercel staged --prod --skip-domain -> promote):
# VERCEL_TOKEN=...
#
# Phone push notifications (create a private topic at https://ntfy.sh or self-host ntfy):
# RECODE_NOTIFY_URL=https://ntfy.sh/recode-your-random-secret-topic
EOF
  )
  echo "==> Wrote $ENV_FILE (chmod 600) — fill in your tokens before starting."
fi

if [[ -x "$BIN_DIR/recode" ]]; then
  INIT_ARGS=(cloud init-systemd --project "$PROJECT" --port "$PORT" --orbd-home "$ORBD_HOME")
  if [[ -n "$ORIGIN" ]]; then
    INIT_ARGS+=(--allow-origin "$ORIGIN")
  fi
  "$BIN_DIR/recode" "${INIT_ARGS[@]}"
fi

echo
echo "==> Done! Verify readiness anytime with:"
echo "    $BIN_DIR/recode cloud status"
TOKEN_FILE="${XDG_DATA_HOME:-$HOME/.local/share}/recode/cloud.token"
if [[ -n "$ORIGIN" ]] && [[ -f "$TOKEN_FILE" ]]; then
  echo
  echo "==> Open this private link on your iPhone, browser, or Mac app (⌘⇧K):"
  echo "    ${ORIGIN}/#$(tr -d '\r\n' < "$TOKEN_FILE")"
fi
echo
echo "==> Next in Rebot Home (zero SSH needed):"
echo "    1. Press 'Add a project' to clone any GitHub repository, with a cap on what it may spend"
echo "    2. Tap 'Phone Alerts' to wire iPhone/Android push pings (ntfy, Discord, or Slack)"
