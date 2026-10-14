#!/usr/bin/env bash
# Real-model acceptance gate: Pilot investigates repo.ing (and, only if the
# operator pre-authorized it, runs the proposed fix), with every step verified
# by the host and the evidence collected. Meant to run OUTSIDE Amp (GitHub
# Actions: .github/workflows/acceptance.yml, or your own machine).
#
# Required: OPENROUTER_API_KEY, MODEL (an OpenRouter model id), Docker, Rust, Bun.
# Optional: MAX_USD (Pilot session ceiling, default 3; child runs cap at $2 each), ALLOW_FIX (true|false, default false), OUT (evidence dir).
set -euo pipefail
cd "$(dirname "$0")/.."
: "${OPENROUTER_API_KEY:?set OPENROUTER_API_KEY}" "${MODEL:?set MODEL to an OpenRouter model id}"
MAX_USD="${MAX_USD:-3}"; ALLOW_FIX="${ALLOW_FIX:-false}"; OUT="${OUT:-$PWD/acceptance-evidence}"
export ORBD_HOME="${ORBD_HOME:-$(mktemp -d)/orbd}"
mkdir -p "$ORBD_HOME" "$OUT"
cargo build --locked
B="$PWD/target/debug/orbd"

printf %s "$OPENROUTER_API_KEY" | "$B" host credential set OPENROUTER_API_KEY >/dev/null
unset OPENROUTER_API_KEY   # only the host credential store holds it from here on
"$B" host init
"$B" host project add --file projects/repo.ing.toml
"$B" host agentd > "$OUT/agentd.log" 2>&1 &
AGENTD=$!
trap 'kill $AGENTD 2>/dev/null || true' EXIT

wait_session() {
  for _ in $(seq 1 1440); do   # up to 2 h
    st=$("$B" pilot show "$1" --json | jq -r .state)
    [ "$st" != "Running" ] && return 0
    sleep 5
  done
  echo "pilot session $1 did not finish" >&2; return 1
}

SID=$("$B" pilot ask "Pilot, create an Orb for repo.ing, launch an agent to investigate the failing tests, and tell me what happened." \
  --model "$MODEL" --max-usd "$MAX_USD")
echo "pilot session $SID"
wait_session "$SID"
"$B" pilot show "$SID" | tee "$OUT/pilot-report-investigation.txt"

if [ "$ALLOW_FIX" = "true" ]; then
  ACT=$("$B" pilot show "$SID" --json | jq -r '.facts.actions[] | select(.state=="AwaitingConfirmation") | .id' | head -1)
  if [ -n "$ACT" ]; then
    echo "operator pre-authorized the fix at dispatch (ALLOW_FIX=true): confirming $ACT"
    "$B" pilot confirm "$ACT"
    wait_session "$SID"
    "$B" pilot show "$SID" | tee "$OUT/pilot-report-fix.txt"
  else
    echo "no fix was proposed"
  fi
fi

# Evidence: the session, every run's receipt, proof bundles (re-hashed) and traces.
"$B" pilot show "$SID" --json > "$OUT/pilot-session.json"
for RUN in $(jq -r '.facts.runs[].run' "$OUT/pilot-session.json"); do
  mkdir -p "$OUT/$RUN"
  "$B" host agent watch "$RUN" > "$OUT/$RUN/trace.txt"
  "$B" host agent proof "$RUN" --json > "$OUT/$RUN/proof.json" || true
  cp -r "$ORBD_HOME/agent/$RUN"/proof-* "$ORBD_HOME/agent/$RUN"/receipt.json "$OUT/$RUN/" 2>/dev/null || true
done
jq -e '.facts.runs | length > 0 and all(.verified)' "$OUT/pilot-session.json" >/dev/null \
  && echo "GATE: every run independently verified" || { echo "GATE: not every run verified (see evidence)"; exit 1; }
