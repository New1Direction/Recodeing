#!/usr/bin/env bash
# Real-model acceptance gate for ImOrb, run OUTSIDE Amp (GitHub Actions,
# .github/workflows/acceptance.yml, or your own Linux machine).
#
#   MODE=preflight  free: Anthropic model access and tool token counting. No generation.
#   MODE=fixture    paid: an agent fixes a real bug in a disposable fixture repo.
#   MODE=self       paid: an agent makes a small change to ImOrb itself.
#
# The Anthropic API key is read once from ANTHROPIC_API_KEY into the host
# credential store (stdin, never argv) and unset before agentd, any orb or any
# agent process starts. Only the host gateway reads it from there; it is sent
# only to api.anthropic.com. Evidence is scanned for it before upload.
#
# Budgets (strict, enforced by the gateway with per-call reservations):
#   MAX_USD=0.50, MAX_TURNS=15, MAX_TOOL_CALLS=30, DEADLINE_SECS=900.
set -euo pipefail
cd "$(dirname "$0")/.."
# This historical paid gate assumed ImOrb was the Git root and is not yet
# qualified for the combined repository. Stop before reading provider settings
# or dispatching work; do not silently run it against a different source tree.
if [ "$(git rev-parse --show-toplevel 2>/dev/null || true)" != "$PWD" ]; then
  echo 'The historical ImOrb acceptance gate is not qualified for the combined repository.' >&2
  exit 1
fi
MODE="${MODE:?MODE=preflight|fixture|self|campaign|recovery}"
MODEL_RECOVERY=0
if [ "$MODE" = recovery ]; then
  # A dispatch must carry an explicit owner grant for this one injected loss.
  # This is not permission to retry any other failed/uncertain model request.
  [ "${AUTHORIZE_INJECTED_RETRY:-false}" = true ] || { echo "explicit injected-retry authorization required before spending"; exit 2; }
  : "${RECOVERY_APPROVAL:?owner approval reference required}"
  MODEL_RECOVERY=1
  MODE=fixture
fi
if [ "$MODE" = campaign ]; then
  MODE=$(python3 scripts/acceptance/dogfood.py mode "${DOGFOOD_TASK:?campaign task required}")
else
  unset DOGFOOD_TASK
fi
MODEL="${MODEL:-claude-haiku-4-5-20251001}"
[ "$MODEL" = claude-haiku-4-5-20251001 ] || { echo "gate prices are pinned to Claude Haiku 4.5"; exit 2; }
# Standard uncached pricing, verified against Anthropic's pricing documentation.
# The compatibility API has no prompt caching; reported tokens determine cost.
export ORBD_MODEL_PROVIDER=anthropic ORBD_PRICE_IN_PER_MTOK=1 ORBD_PRICE_OUT_PER_MTOK=5
MAX_USD="${MAX_USD:-0.50}"; MAX_TURNS="${MAX_TURNS:-15}"; MAX_TOOL_CALLS="${MAX_TOOL_CALLS:-30}"; DEADLINE_SECS="${DEADLINE_SECS:-900}"
python3 - "$MAX_USD" "$MAX_TURNS" "$MAX_TOOL_CALLS" "$DEADLINE_SECS" <<'PY'
from decimal import Decimal
import sys
usd = Decimal(sys.argv[1])
if not usd.is_finite() or not 0 < usd <= Decimal('0.50'):
    sys.exit('budget must be finite and at most $0.50')
for value, ceiling in zip(sys.argv[2:], (15, 30, 900)):
    if not 0 < int(value) <= ceiling:
        sys.exit('turn/tool/deadline limit exceeds the bounded gate')
PY
OUT="${OUT:-$PWD/acceptance-evidence}"
export ORBD_HOME="${ORBD_HOME:-$(mktemp -d)/orbd}"
mkdir -p "$ORBD_HOME" "$OUT"
log() { printf '[gate %s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

export_run() {
  mkdir -p "$OUT/run"
  "$B" host agent status "$RUN" > "$OUT/run/status.json"
  "$B" host agent watch "$RUN" > "$OUT/run/trace.txt"
  "$B" host agent watch "$RUN" --json > "$OUT/run/events.jsonl"
  "$B" host agent proof "$RUN" --json > "$OUT/run/proof.json" 2>/dev/null || echo '{"note": "no proof bundle"}' > "$OUT/run/proof.json"
  python3 scripts/acceptance/export-evidence.py "$ORBD_HOME/host.db" "$RUN" "$OUT/run"
  cp -r "$ORBD_HOME/agent/$RUN"/. "$OUT/run/files/" 2>/dev/null || true
  rm -rf "$OUT/run/files/engine"
  "$B" host exec gate -- bash -c 'git -C /workspace/project diff --stat; git -C /workspace/project status --short' > "$OUT/run/workspace.txt" 2>&1 || true
}

finish() {
  rc=$?
  trap - EXIT
  if [ -n "${RUN:-}" ] && [ "${EXPORTED:-0}" != 1 ]; then export_run || true; fi
  # AGENTD is a child spawned below, never a PID supplied by a run/model.
  if [[ "${AGENTD:-}" =~ ^[0-9]+$ ]] && [ "$AGENTD" -gt 1 ]; then kill "$AGENTD" 2>/dev/null || true; fi
  exit "$rc"
}

# ---------------------------------------------------------------- preflight
preflight() {
  [ -n "${ANTHROPIC_API_KEY:-}" ] || { echo "ANTHROPIC_API_KEY is not set (add it as a repository secret)"; exit 1; }
  local -a workspace_headers=()
  if [ -n "${ANTHROPIC_WORKSPACE_ID:-}" ]; then
    workspace_headers=(-H "anthropic-workspace-id: $ANTHROPIC_WORKSPACE_ID")
  fi
  # Neither endpoint generates tokens. The key is read from stdin, never argv.
  printf 'x-api-key: %s\n' "$ANTHROPIC_API_KEY" \
    | curl -sS --fail-with-body --max-time 30 -H @- "${workspace_headers[@]}" -H 'anthropic-version: 2023-06-01' "https://api.anthropic.com/v1/models/$MODEL" \
      -o "$OUT/preflight-model-response.json"
  jq -e --arg m "$MODEL" 'select(.id == $m) | {model: .id, key_accepted: true, input_usd_per_mtok: 1, output_usd_per_mtok: 5}' "$OUT/preflight-model-response.json" \
    | tee "$OUT/preflight-model.json"
  printf 'x-api-key: %s\n' "$ANTHROPIC_API_KEY" \
    | curl -sS --fail-with-body --max-time 30 -H @- "${workspace_headers[@]}" -H 'anthropic-version: 2023-06-01' -H 'content-type: application/json' \
      https://api.anthropic.com/v1/messages/count_tokens \
      --data "$(jq -nc --arg m "$MODEL" '{model: $m, messages: [{role: "user", content: "Tool compatibility check"}], tools: [{name: "acceptance_probe", description: "No execution", input_schema: {type: "object", properties: {}}}]}')" \
      -o "$OUT/preflight-tools-response.json"
  jq -e 'select(.input_tokens > 0) | {tools_accepted: true, input_tokens: .input_tokens}' "$OUT/preflight-tools-response.json" \
    | tee "$OUT/preflight-tools.json"
  log "preflight ok: key and tool schema accepted, $MODEL priced; no generation requested (balance not checked)"
}

if [ "$MODE" = preflight ]; then preflight; exit 0; fi
[ "$MODE" = fixture ] || [ "$MODE" = self ] || { echo "unknown MODE $MODE"; exit 2; }

# ---------------------------------------------------------------- setup
# GATE_SKIP_PREFLIGHT=1 is only for testing these mechanics against a local
# fake provider (ORBD_MODEL_BASE_URL); a real gate always runs the preflight.
if [ -z "${GATE_SKIP_PREFLIGHT:-}" ]; then preflight; fi
cargo build --locked
B="$PWD/target/debug/orbd"
printf %s "$ANTHROPIC_API_KEY" | "$B" host credential set ANTHROPIC_API_KEY >/dev/null
unset ANTHROPIC_API_KEY
"$B" host init >/dev/null

WORK="$(mktemp -d)"
if [ "$MODE" = fixture ]; then
  # A disposable repository: the fixture, as a fresh git repo with one commit.
  cp -r scripts/acceptance/fixture "$WORK/src"
  if [ -n "${DOGFOOD_TASK:-}" ]; then python3 scripts/acceptance/dogfood.py prepare "$DOGFOOD_TASK" "$WORK" "$OUT"; fi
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
  EXPECTED_FILES=(package.json src/math.ts test/clamp.test.ts)
  if [ -n "${DOGFOOD_TASK:-}" ]; then EXPECTED_FILES=(package.json src/math.ts test/contract.test.ts); fi
  GOAL="The clamp tests in test/clamp.test.ts fail. Find the bug in src/math.ts and fix it so that \`bun test\` passes. Do not modify existing tests."
else
  # ImOrb itself, from the exact commit under test.
  if [ -n "${DOGFOOD_TASK:-}" ]; then python3 scripts/acceptance/dogfood.py prepare "$DOGFOOD_TASK" "$WORK" "$OUT"; fi
  python3 scripts/acceptance/prepare-source.py "$PWD" "$WORK/origin.git" "${GITHUB_SHA:-$(git rev-parse HEAD)}" > "$OUT/source-preparation.json"
  sed "s#^url = .*#url = \"file://$WORK/origin.git\"#" projects/imorb.toml > "$WORK/project.toml"
  # Private-repository GitHub runners have two CPUs; large requires four.
  PROJECT=imorb; SIZE=medium; CONTRACT=scripts/acceptance/self-contract.json; TOOL_TIMEOUT=300
  EXPECTED_FILES=(Cargo.toml src/projects.rs)
  GOAL="\`orbd host project resolve\` (src/projects.rs, fn resolve) accepts a project id, owner/name, or an https URL, but not an SSH clone URL. Make it also resolve SSH URLs of the form git@github.com:owner/name.git (with or without .git) to the same project, and keep refusing anything that is not registered. Add a unit test in src/projects.rs. Verify with \`cargo test --lib --offline --locked\` (there is no Docker in this sandbox; do not run the end-to-end tests)."
fi
if [ -n "${DOGFOOD_TASK:-}" ]; then
  GOAL=$(cat "$WORK/goal.txt")
  CONTRACT="$WORK/contract.json"
fi
"$B" host project add --file "$WORK/project.toml"
log "creating orb (provisioning: setup + snapshot)"
"$B" host create gate --project "$PROJECT" --size "$SIZE"

# Fail before agentd/run creation (and therefore before inference), never repair
# or silently substitute another directory when provisioning is wrong.
python3 scripts/acceptance/workspace-check.py "$ORBD_HOME" gate "$WORK/origin.git" "$OUT" "${EXPECTED_FILES[@]}"

if [ "$MODE" = self ]; then
  # Fail without spending if setup left Rust unavailable to non-login shells.
  "$B" host exec gate -- bash -c 'cargo test --lib --offline --locked' > "$OUT/pre-agent-tests.log" 2>&1
fi

BARRIER_COMMAND=$(python3 scripts/acceptance/tool-barrier.py prepare "$ORBD_HOME" gate "$OUT/tool-recovery")
GOAL="First use execute_command with timeout_secs=120 to run this exact bounded recovery probe (it waits for the test controller and changes no repository files):
$BARRIER_COMMAND
After it returns, do this task: $GOAL"
if [ "$MODEL_RECOVERY" = 1 ]; then
  ORBD_CRASH_AT=agent.model.after_upstream "$B" host agentd > "$OUT/agentd-1.log" 2>&1 &
else
  "$B" host agentd > "$OUT/agentd-1.log" 2>&1 &
fi
AGENTD=$!
trap finish EXIT
sleep 1
RUN=$("$B" host agent start gate --project "$PROJECT" --engine orbd --model "$MODEL" --proof "$CONTRACT" --goal "$GOAL" \
  --max-usd "$MAX_USD" --max-turns "$MAX_TURNS" --max-tool-calls "$MAX_TOOL_CALLS" --deadline-secs "$DEADLINE_SECS" \
  --tool-timeout-secs "$TOOL_TIMEOUT" --max-verifications 2)
log "run $RUN started ($MODEL, \$$MAX_USD, $MAX_TURNS turns, $MAX_TOOL_CALLS tool calls, ${DEADLINE_SECS}s)"
echo "$RUN" > "$OUT/run-id"

if [ "$MODEL_RECOVERY" = 1 ]; then
  # Crash only the initial supervisor, after the first provider call returns but
  # before its response can be committed. Unknown billing retains its reservation.
  for _ in $(seq 1 330); do
    if ! kill -0 "$AGENTD" 2>/dev/null; then break; fi
    sleep 1
  done
  if kill -0 "$AGENTD" 2>/dev/null; then log "model fault point not reached; stopping"; exit 1; fi
  wait "$AGENTD" 2>/dev/null || true
  grep -q 'ORBD_CRASH_INJECTED agent.model.after_upstream' "$OUT/agentd-1.log"
  "$B" host agentd > "$OUT/agentd-model-recovery.log" 2>&1 &
  AGENTD=$!
  for _ in $(seq 1 30); do
    [ "$("$B" host agent status "$RUN" | jq -r .state)" = Paused ] && break
    sleep 0.1
  done
  python3 scripts/acceptance/model-recovery.py checkpoint "$ORBD_HOME" "$RUN" "$OUT/model-recovery"
  if "$B" host agent resume "$RUN" > "$OUT/model-recovery/resume-refused.log" 2>&1; then
    log "ordinary resume incorrectly authorized model spending"; exit 1
  fi
  # Materialize the owner grant for this exact run/turn/attempt. No retry loop:
  # budget refusal, another loss, or a changed request ends acceptance.
  jq -n --arg run "$RUN" --arg approval "$RECOVERY_APPROVAL" --arg actor "${GITHUB_ACTOR:-operator}" \
    --arg sha "${GITHUB_SHA:-local-scripted}" --arg job "${GITHUB_RUN_ID:-local-scripted}" \
    '{run:$run,turn:0,attempt:1,approval:$approval,actor:$actor,source_sha:$sha,workflow_run:$job,max_usd:0.50}' > "$OUT/model-recovery/owner-grant.json"
  "$B" host agent retry-model "$RUN" --turn 0 --attempt 1 --reason "$RECOVERY_APPROVAL" > "$OUT/model-recovery/authorization.log"
fi

# ---------------------------------------------------------------- crash recovery
# No historical dispatch counts as execution. The command fsyncs its start
# marker and stays behind a bounded barrier until the new supervisor is ready.
RECOVERY_OK=0
if python3 scripts/acceptance/tool-barrier.py wait "$ORBD_HOME" gate "$OUT/tool-recovery" "$RUN"; then
  kill -9 "$AGENTD"; log "SIGKILLed agentd while the worker command is held at its barrier"
  wait "$AGENTD" 2>/dev/null || true
  "$B" host agentd > "$OUT/agentd-2.log" 2>&1 &
  AGENTD=$!
  sleep 1
  if python3 scripts/acceptance/tool-barrier.py release "$ORBD_HOME" gate "$OUT/tool-recovery" "$RUN"; then
    RECOVERY_OK=1
  fi
fi
if [ "$RECOVERY_OK" != 1 ]; then
  log "recovery barrier failed; no arbitrary crash or paid retry; pausing and preserving evidence"
  "$B" host agent pause "$RUN" || true
fi

# ---------------------------------------------------------------- wait
for _ in $(seq 1 $((DEADLINE_SECS + 120))); do
  st=$("$B" host agent status "$RUN" | jq -r .state)
  case "$st" in Completed|Failed|Cancelled|Paused) break;; esac
  sleep 1
done
log "run $RUN ended: $st"

# ---------------------------------------------------------------- evidence
export_run
EXPORTED=1
jq '{state, reason, usage}' "$OUT/run/status.json"

bash scripts/acceptance/finalize.sh "$ORBD_HOME" gate "$OUT" "$RUN" "$MODEL_RECOVERY" "$RECOVERY_OK"
