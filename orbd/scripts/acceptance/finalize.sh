#!/usr/bin/env bash
# Read-only acceptance checks. Collect each independent recovery result even if
# coding or another check failed; exporting a receipt does not pass the gate.
set -euo pipefail
HOME_DIR=$1 ORB=$2 OUT=$3 RUN=$4 MODEL_RECOVERY=$5 RECOVERY_OK=$6
st=$(jq -r .state "$OUT/run/status.json")
model_ok=true
tool_ok=false
proof_ok=false

if [ "$MODEL_RECOVERY" = 1 ]; then
  model_ok=false
  if python3 scripts/acceptance/model-recovery.py verify "$HOME_DIR" "$RUN" "$OUT/model-recovery" \
      > "$OUT/model-recovery/final-verification.log" 2>&1; then
    model_ok=true
  fi
fi
# A failed coding run may still have a successfully completed barrier command.
# Do not short-circuit this export on the coding state or model verifier result.
if [ "$RECOVERY_OK" = 1 ]; then
  if python3 scripts/acceptance/tool-barrier.py verify "$HOME_DIR" "$ORB" "$OUT/tool-recovery" "$RUN" \
      > "$OUT/tool-recovery/final-verification.log" 2>&1; then
    tool_ok=true
  fi
fi
if jq -e '.passed == true and .digests_ok == true' "$OUT/run/proof.json" >/dev/null; then
  proof_ok=true
fi
jq -n --arg state "$st" --argjson model "$model_ok" --argjson tool "$tool_ok" --argjson proof "$proof_ok" \
  '{state:$state,model_check_ok:$model,tool_check_ok:$tool,proof_ok:$proof,
    passed:($state == "Completed" and $model and $tool and $proof)}' > "$OUT/finalization.json"
if jq -e '.passed' "$OUT/finalization.json" >/dev/null; then
  echo 'GATE PASSED: independently verified; proof bundle digests intact'
else
  echo "GATE NOT PASSED (state $st); see the evidence"
  exit 1
fi
