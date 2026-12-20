#!/usr/bin/env bash
# Consumer & Business Launch Preflight Doctor (`scripts/launch-preflight.sh`).
# Audits distribution readiness across Apple Developer ID notarization, npm (`npx recodeing`),
# VS Code Marketplace + OpenVSX (`.vsix`), Homebrew tap, GitHub Pages custom domain, and the
# Cloudflare "3 Free Builds + Stripe Pro" Trial Gateway — printing secret NAMES only (never values).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="$(node scripts/version.cjs print)"
echo "=== Recodeing v${VERSION} Launch & Distribution Preflight ==="
echo ""

echo "[1/4] Checking repository version & local packaging artifacts..."
node scripts/version.cjs check
echo "  OK: all 14 versioned manifests agree on v${VERSION}"

VSIX_OUT="$(mktemp -d)/recodeing-${VERSION}.vsix"
python3 -I -B scripts/package_vscode.py --out "$VSIX_OUT" >/dev/null
echo "  OK: VS Code / Cursor / Windsurf extension packaged ($(wc -c <"$VSIX_OUT" | tr -d ' ') bytes)"
rm -rf "$(dirname "$VSIX_OUT")"

if command -v npm >/dev/null 2>&1; then
  TMP_NPM_CACHE="$(mktemp -d)"
  (cd packages/recodeing && npm pack --dry-run --cache "$TMP_NPM_CACHE" >/dev/null 2>&1)
  rm -rf "$TMP_NPM_CACHE"
  echo "  OK: npm package (packages/recodeing) dry-run pack succeeded"
fi

echo ""
echo "[2/4] Checking GitHub repository distribution secrets (names only)..."
if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
  REPO="${RECODE_GH_REPO:-New1Direction/Recodeing}"
  SECRETS_LIST="$(gh secret list --repo "$REPO" --json name --jq '.[].name' 2>/dev/null || true)"
  check_secret() {
    local name="$1" purpose="$2"
    if printf '%s\n' "$SECRETS_LIST" | grep -qxF "$name"; then
      printf '  [SET]     %-36s (%s)\n' "$name" "$purpose"
    else
      printf '  [MISSING] %-36s (%s)\n' "$name" "$purpose"
    fi
  }
  check_secret APPLE_DEVELOPER_ID_CERT_P12_BASE64 "macOS .dmg & .app Developer ID cert"
  check_secret APPLE_DEVELOPER_ID_CERT_PASSWORD   "macOS .p12 export password"
  check_secret APPLE_TEAM_ID                      "10-char Apple Developer Team ID"
  check_secret APPLE_NOTARY_KEY_P8_BASE64         "App Store Connect Notary API .p8"
  check_secret APPLE_NOTARY_KEY_ID                "App Store Connect Key ID"
  check_secret APPLE_NOTARY_ISSUER_ID             "App Store Connect Issuer UUID"
  check_secret NPM_TOKEN                          "Automated npm publish (npx recodeing)"
  check_secret HOMEBREW_TAP_TOKEN                 "Automated brew install New1Direction/tap/recode"
  check_secret VSCE_PAT                           "Automated VS Code Marketplace .vsix publish"
  check_secret OVSX_PAT                           "Automated OpenVSX (Cursor & Windsurf) publish"
else
  echo "  SKIP: gh CLI not authenticated; run 'gh secret list' to inspect repo secrets."
fi

echo ""
echo "[3/4] Checking custom domain (site/CNAME)..."
if [[ -f site/CNAME ]]; then
  echo "  OK: custom domain configured -> $(cat site/CNAME)"
else
  echo "  NOTE: no site/CNAME yet (currently serving at github.io/Recodeing/)."
  echo "        Add your domain with: echo 'recodeing.com' > site/CNAME"
fi

echo ""
echo "[4/4] Checking Cloudflare Trial & Stripe Pro Worker (cloud/trial-gateway/)..."
if [[ -f cloud/trial-gateway/worker.js && -f cloud/trial-gateway/wrangler.toml ]]; then
  echo "  OK: cloud/trial-gateway/worker.js & wrangler.toml ready"
  if command -v curl >/dev/null 2>&1; then
    GW_JSON="$(curl -fsS --max-time 4 https://recodeing-trial-gateway.rebaserh-web.workers.dev/api/trial/status 2>/dev/null || true)"
    if [[ -n "$GW_JSON" ]]; then
      echo "  LIVE: $GW_JSON"
    fi
  fi
else
  echo "  MISSING: cloud/trial-gateway/"
fi

echo ""
echo "Run ./scripts/configure-live-launch.sh for interactive hidden-input secret & domain setup."
