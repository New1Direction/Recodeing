#!/usr/bin/env bash
# Real-model acceptance gate for ImOrb, run OUTSIDE Amp (GitHub Actions,
# .github/workflows/acceptance.yml, or your own Linux machine).
#
#   MODE=preflight  free: key present and accepted by OpenRouter, model priced. No model call.
#   MODE=fixture    paid: an agent fixes a real bug in a disposable fixture repo.
#   MODE=self       paid: an agent makes a small change to ImOrb itself.
#
# The OpenRouter key is read once from OPENROUTER_API_KEY into the host
# credential store (stdin, never argv) and unset before agentd, any orb or any
# agent process starts. Only the host gateway reads it from there; it is sent
# only to openrouter.ai. Evidence is scanned for it before upload.
#
# Budgets (strict, enforced by the gateway with per-call reservations):
#   MAX_USD=0.50, MAX_TURNS=15, MAX_TOOL_CALLS=30, DEADLINE_SECS=900.
set -euo pipefail
cd "$(dirname "$0")/.."
MODE="${MODE:?MODE=preflight|fixture|self}"
MODEL="${MODEL:-openai/gpt-5.4-mini}"
MAX_USD="${MAX_USD:-0.50}"; MAX_TURNS="${MAX_TURNS:-15}"; MAX_TOOL_CALLS="${MAX_TOOL_CALLS:-30}"; DEADLINE_SECS="${DEADLINE_SECS:-900}"
OUT="${OUT:-$PWD/acceptance-evidence}"
export ORBD_HOME="${ORBD_HOME:-$(mktemp -d)/orbd}"
mkdir -p "$ORBD_HOME" "$OUT"
log() { printf '[gate %s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

# ---------------------------------------------------------------- preflight
preflight() {
  [ -n "${OPENROUTER_API_KEY:-}" ] || { echo "OPENROUTER_API_KEY is not set (add it as a repository secret)"; exit 1; }
  # Key info is free and spends nothing. The key goes in a header read from stdin, not argv.
  printf 'Authorization: Bearer %s\n' "$OPENROUTER_API_KEY" \
    | curl -sf --max-time 30 -H @- https://openrouter.ai/api/v1/key \
    | jq '{key_accepted: true, label: .data.label, limit_usd: .data.limit, limit_remaining_usd: .data.limit_remaining, usage_usd: .data.usage}' \
    || { echo "OpenRouter rejected the key"; exit 1; }
  curl -sf --max-time 30 https://openrouter.ai/api/v1/models \
    | jq -e --arg m "$MODEL" '.data[] | select(.id == $m) | {model: .id, prompt_usd_per_token: .pricing.prompt, completion_usd_per_token: .pricing.completion, tools: (.supported_parameters | index("tools") != null)}' \
    || { echo "model $MODEL is not listed (or has no pricing) on OpenRouter"; exit 1; }
  log "preflight ok: key accepted, $MODEL priced; nothing was spent"
}

if [ "$MODE" = preflight ]; then preflight; exit 0; fi
[ "$MODE" = fixture ] || [ "$MODE" = self ] || { echo "unknown MODE $MODE"; exit 2; }

# ---------------------------------------------------------------- setup
# GATE_SKIP_PREFLIGHT=1 is only for testing these mechanics against a local
# fake provider (ORBD_MODEL_BASE_URL); a real gate always runs the preflight.
if [ -z "${GATE_SKIP_PREFLIGHT:-}" ]; then preflight; fi
cargo build --locked
B="$PWD/target/debug/orbd"
printf %s "$OPENROUTER_API_KEY" | "$B" host credential set OPENROUTER_API_KEY >/dev/null
unset OPENROUTER_API_KEY
"$B" host init >/dev/null

WORK="$(mktemp -d)"
if [ "$MODE" = fixture ]; then
  # A disposable repository: the fixture, as a fresh git repo with one commit.
  cp -r scripts/acceptance/fixture "$WORK/src"
  git -C "$WORK/src" init -q -b main
  git -C "$WORK/src" add -A
  git -C "$WORK/src" -c user.email=gate@imorb -c user.name=gate commit -qm "fixture: clamp with a bug"
  git clone -q --bare "$WORK/src" "$WORK/origin.git"
  cat > "$WORK/project.toml" <<TOML
id = "fixture"
url = "file://$WORK/origin.git"
identity = "local/acceptance-fixture"
default_branch = "main"
[[tests]]
name = "all"
command = "bun test"
timeout_secs = 120
[verification]
test = "all"
protect = ["test/"]
[restrictions]
network = "restricted"
allow_egress = []
effects = []
push = false
forbidden_commands = ['\bgit\s+push\b', '\bcurl\b', '\bwget\b']
TOML
  PROJECT=fixture; SIZE=small; CONTRACT=scripts/acceptance/fixture-contract.json; TOOL_TIMEOUT=120
  GOAL="The clamp tests in test/clamp.test.ts fail. Find the bug in src/math.ts and fix it so that \`bun test\` passes. Do not modify existing tests."
else
  # ImOrb itself, from the exact commit under test.
  git clone -q --bare "$PWD" "$WORK/origin.git"
  sed "s#^url = .*#url = \"file://$WORK/origin.git\"#" projects/imorb.toml > "$WORK/project.toml"
  PROJECT=imorb; SIZE=large; CONTRACT=scripts/acceptance/self-contract.json; TOOL_TIMEOUT=300
  GOAL="\`orbd host project resolve\` (src/projects.rs, fn resolve) accepts a project id, owner/name, or an https URL, but not an SSH clone URL. Make it also resolve SSH URLs of the form git@github.com:owner/name.git (with or without .git) to the same project, and keep refusing anything that is not registered. Add a unit test in src/projects.rs. Verify with \`cargo test --lib --offline --locked\` (there is no Docker in this sandbox; do not run the end-to-end tests)."
fi
"$B" host project add --file "$WORK/project.toml"
log "creating orb (provisioning: setup + snapshot)"
"$B" host create gate --project "$PROJECT" --size "$SIZE"

"$B" host agentd > "$OUT/agentd-1.log" 2>&1 &
AGENTD=$!
trap 'kill $AGENTD 2>/dev/null || true' EXIT
sleep 1
RUN=$("$B" host agent start gate --project "$PROJECT" --model "$MODEL" --proof "$CONTRACT" --goal "$GOAL" \
  --max-usd "$MAX_USD" --max-turns "$MAX_TURNS" --max-tool-calls "$MAX_TOOL_CALLS" --deadline-secs "$DEADLINE_SECS" \
  --tool-timeout-secs "$TOOL_TIMEOUT" --max-verifications 2)
log "run $RUN started ($MODEL, \$$MAX_USD, $MAX_TURNS turns, $MAX_TOOL_CALLS tool calls, ${DEADLINE_SECS}s)"
echo "$RUN" > "$OUT/run-id"

# ---------------------------------------------------------------- crash recovery
# Kill the supervisor (SIGKILL) once the first tool call is in flight, then
# restart it: the run must continue from its journal without re-executing.
for _ in $(seq 1 600); do
  if "$B" host agent watch "$RUN" --json | jq -e 'select(.type == "tool_dispatched")' >/dev/null 2>&1; then break; fi
  st=$("$B" host agent status "$RUN" | jq -r .state)
  case "$st" in Completed|Failed|Cancelled|Paused) break;; esac
  sleep 0.5
done
if kill -0 "$AGENTD" 2>/dev/null; then
  kill -9 "$AGENTD"; log "SIGKILLed agentd during the run (crash-recovery check)"
  sleep 3
  "$B" host agentd > "$OUT/agentd-2.log" 2>&1 &
  AGENTD=$!
fi

# ---------------------------------------------------------------- wait
for _ in $(seq 1 $((DEADLINE_SECS + 120))); do
  st=$("$B" host agent status "$RUN" | jq -r .state)
  case "$st" in Completed|Failed|Cancelled|Paused) break;; esac
  sleep 1
done
log "run $RUN ended: $st"

# ---------------------------------------------------------------- evidence
mkdir -p "$OUT/run"
"$B" host agent status "$RUN" > "$OUT/run/status.json"
"$B" host agent watch "$RUN" > "$OUT/run/trace.txt"
"$B" host agent watch "$RUN" --json > "$OUT/run/events.jsonl"
"$B" host agent proof "$RUN" --json > "$OUT/run/proof.json" 2>/dev/null || echo '{"note": "no proof bundle"}' > "$OUT/run/proof.json"
python3 scripts/acceptance/export-evidence.py "$ORBD_HOME/host.db" "$RUN" "$OUT/run"
cp -r "$ORBD_HOME/agent/$RUN"/. "$OUT/run/files/" 2>/dev/null || true
rm -rf "$OUT/run/files/engine"   # engine homes are never relevant here and never uploaded
"$B" host exec gate -- bash -c 'git -C /workspace/project diff --stat; git -C /workspace/project status --short' > "$OUT/run/workspace.txt" 2>&1 || true
jq '{state, reason, usage}' "$OUT/run/status.json"

if [ "$st" = Completed ] && jq -e '.passed == true and .digests_ok == true' "$OUT/run/proof.json" >/dev/null; then
  log "GATE PASSED: independently verified; proof bundle digests intact"
else
  log "GATE NOT PASSED (state $st); see the evidence"
  exit 1
fi
