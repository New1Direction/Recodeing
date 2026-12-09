#!/usr/bin/env bash
# Terminal-Bench, default against unplugged, same model and tasks. See README.md.
#
#   MODE=smoke ./run.sh                                  # free: scripted model, 1 task, no key
#   MODE=probe MODEL=anthropic/<model> ./run.sh          # 1 real trial per arm: the cost of a trial
#   MODE=pilot MODEL=anthropic/<model> ./run.sh          # 10 tasks x 2 samples per arm
#
# Paid modes read the provider's key from the environment (ANTHROPIC_API_KEY for anthropic/...),
# show the most they can spend, and wait for "yes".
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
mode=${MODE:-smoke}
harbor=${HARBOR:-harbor}
dataset=${DATASET:-terminal-bench-sample@2.0}
probe_task=${PROBE_TASK:-regex-log}
ceiling=${MAX_COST_USD_PER_TRIAL:-3}
concurrency=${CONCURRENCY:-2}
version=${RECODE_VERSION:-1.5.5}
jobs=${JOBS_DIR:-$here/jobs}
stamp=$(date +%Y%m%d-%H%M%S)

case "$mode" in
  smoke) select=(-i "$probe_task" -k 1); trials=1 ;;
  probe) select=(-i "$probe_task" -k 1); trials=1 ;;
  pilot)
    # terminal-bench-sample@2.0 has 10 tasks; another dataset must say how many it has.
    [ "$dataset" = terminal-bench-sample@2.0 ] || : "${PILOT_TASKS:?set PILOT_TASKS for $dataset}"
    select=(-k "${SAMPLES:-2}"); trials=$((${PILOT_TASKS:-10} * ${SAMPLES:-2})) ;;
  *) echo "MODE must be smoke, probe or pilot" >&2; exit 2 ;;
esac

command -v "$harbor" >/dev/null || { echo "harbor not found: uv tool install 'harbor==0.28.0'" >&2; exit 2; }
docker info >/dev/null 2>&1 || { echo "Docker is not running" >&2; exit 2; }

agent_args=(--ak "version=$version")
if [ "$mode" = smoke ]; then
  agent_args+=(--ak "mock_script=$here/smoke-mock.json")
  model_args=()
else
  : "${MODEL:?set MODEL, for example anthropic/<model id>}"
  provider=${MODEL%%/*}
  key_name=$(printf '%s_API_KEY' "$provider" | tr '[:lower:]' '[:upper:]')
  [ -n "${!key_name:-}" ] || { echo "set $key_name first" >&2; exit 2; }
  agent_args+=(--ak "max_cost_usd=$ceiling")
  model_args=(-m "$MODEL")
  worst=$(awk -v t="$trials" -v c="$ceiling" 'BEGIN { printf "%.2f", 2 * t * c }')
  echo "$mode: $trials trial(s) per arm, 2 arms, a \$$ceiling ceiling each: about \$$worst at most in all."
  echo "(A trial can pass its ceiling by about one request.)"
  read -r -p 'Type yes to start: ' answer
  [ "$answer" = yes ] || { echo "Not started."; exit 1; }
fi

for arm in default unplugged; do
  unplugged=false
  [ "$arm" = unplugged ] && unplugged=true
  PYTHONPATH="$here${PYTHONPATH:+:$PYTHONPATH}" "$harbor" run \
    -d "$dataset" "${select[@]}" \
    -a recodeing_agent:Recodeing ${model_args[@]+"${model_args[@]}"} \
    "${agent_args[@]}" --ak "unplugged=$unplugged" \
    -n "$concurrency" -o "$jobs" --job-name "$stamp-$mode-$arm" -q
done

python3 "$here/compare.py" "$jobs/$stamp-$mode-default" "$jobs/$stamp-$mode-unplugged"
