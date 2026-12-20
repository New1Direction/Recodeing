#!/usr/bin/env bash
# Turnkey 1-Command Deployer for Recodeing's Cloudflare Free-Trial, Cloud Hosting & Stripe Gateway.
#
# Automates:
#   1. Cloudflare OAuth sign-in (`npx wrangler login`, skipped if already signed in)
#   2. Creating (or reusing) the `RECODE_TRIAL_KV` namespace and wiring its ID into `wrangler.toml`
#   3. Generating & storing a 32-byte HMAC `LICENSE_SIGNING_SECRET`
#   4. Deploying `recodeing-trial-gateway` (`worker.js` + `sites.js`)
#   5. Verifying `/api/trial/status` health and stamping `DEFAULT_GATEWAY_URL` into `trial-gateway-client.js`
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GW_DIR="$ROOT_DIR/cloud/trial-gateway"
TOML="$GW_DIR/wrangler.toml"
CLIENT_JS="$ROOT_DIR/crates/recode-server/ui/trial-gateway-client.js"

cd "$GW_DIR"

echo "==> 1/5 Checking Cloudflare Wrangler authentication..."
if ! npx --yes wrangler whoami >/dev/null 2>&1; then
  npx --yes wrangler login
fi

echo "==> 2/5 Ensuring RECODE_TRIAL_KV namespace exists..."
KV_LIST="$(npx --yes wrangler kv namespace list 2>/dev/null || echo "[]")"
KV_ID="$(python3 - "$KV_LIST" <<'PY'
import json, sys
raw = sys.argv[1]
start = raw.find("[")
end = raw.rfind("]")
if start >= 0 and end > start:
    for item in json.loads(raw[start:end + 1]):
        title = str(item.get("title", ""))
        if "RECODE_TRIAL_KV" in title:
            print(item.get("id", ""))
            break
PY
)"

if [[ -z "$KV_ID" ]]; then
  CREATE_OUT="$(npx --yes wrangler kv namespace create RECODE_TRIAL_KV 2>&1)"
  echo "$CREATE_OUT"
  KV_ID="$(printf '%s\n' "$CREATE_OUT" | grep -Eo '[0-9a-f]{32}' | head -n 1 || true)"
fi

if [[ -z "$KV_ID" ]]; then
  echo "error: could not determine RECODE_TRIAL_KV namespace ID" >&2
  exit 1
fi
echo "    Using RECODE_TRIAL_KV id: $KV_ID"

python3 - "$TOML" "$KV_ID" <<'PY'
import re, sys
from pathlib import Path

path = Path(sys.argv[1])
kv_id = sys.argv[2]
text = path.read_text(encoding="utf-8")
block = f'[[kv_namespaces]]\nbinding = "RECODE_TRIAL_KV"\nid = "{kv_id}"\n'
if re.search(r'(?m)^#?\s*\[\[kv_namespaces\]\][\s\S]*?id\s*=\s*"[^"]*"\n?', text):
    text = re.sub(r'(?m)^#?\s*\[\[kv_namespaces\]\][\s\S]*?id\s*=\s*"[^"]*"\n?', block, text, count=1)
else:
    text = text.rstrip() + "\n\n" + block
path.write_text(text, encoding="utf-8")
PY

echo "==> 3/5 Setting 32-byte HMAC LICENSE_SIGNING_SECRET (if not already set)..."
EXISTING_SECRETS="$(npx --yes wrangler secret list 2>/dev/null || true)"
if ! printf '%s' "$EXISTING_SECRETS" | grep -q '"LICENSE_SIGNING_SECRET"'; then
  openssl rand -hex 32 | tr -d '\n' | npx --yes wrangler secret put LICENSE_SIGNING_SECRET
else
  echo "    LICENSE_SIGNING_SECRET already configured."
fi

echo "==> 4/5 Deploying recodeing-trial-gateway to Cloudflare Workers..."
DEPLOY_OUT="$(npx --yes wrangler deploy 2>&1)"
echo "$DEPLOY_OUT"

WORKER_URL="$(printf '%s\n' "$DEPLOY_OUT" | grep -Eo 'https://[a-z0-9.-]+\.workers\.dev' | head -n 1 || true)"
if [[ -z "$WORKER_URL" ]]; then
  echo "error: deployed, but could not parse https://*.workers.dev URL from wrangler output" >&2
  exit 1
fi

echo "==> 5/5 Verifying live gateway ($WORKER_URL/api/trial/status) & wiring DEFAULT_GATEWAY_URL..."
curl -fsSL "$WORKER_URL/api/trial/status" && echo ""

python3 - "$CLIENT_JS" "$WORKER_URL" <<'PY'
import re, sys
from pathlib import Path

p = Path(sys.argv[1])
url = sys.argv[2]
txt = p.read_text(encoding="utf-8")
txt, n = re.subn(r'const DEFAULT_GATEWAY_URL = "[^"]*";', f'const DEFAULT_GATEWAY_URL = "{url}";', txt, count=1)
if n != 1:
    raise SystemExit("Could not update DEFAULT_GATEWAY_URL in trial-gateway-client.js")
p.write_text(txt, encoding="utf-8")
PY

echo ""
echo "LIVE GATEWAY READY: $WORKER_URL"
echo "Wired DEFAULT_GATEWAY_URL in crates/recode-server/ui/trial-gateway-client.js."
echo ""
echo "Next, paste your upstream AI key (and optional Stripe keys) privately:"
echo "  cd $GW_DIR"
echo "  npx wrangler secret put UPSTREAM_API_KEY      # OpenRouter (sk-or-...) API key for the 3 free builds"
echo "  # Optional Stripe Pro (\$20/mo) & Business (\$39/seat) billing:"
echo "  npx wrangler secret put STRIPE_SECRET_KEY     # sk_live_..."
echo "  npx wrangler secret put STRIPE_PRO_PRICE_ID   # price_..."
echo "  npx wrangler secret put STRIPE_TEAM_PRICE_ID  # price_..."
echo "  npx wrangler secret put STRIPE_WEBHOOK_SECRET # whsec_..."
