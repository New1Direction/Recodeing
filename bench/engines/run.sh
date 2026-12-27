#!/usr/bin/env bash
# Compares the two engines on this machine. `--quick`, `--full`, `--only PROBE`; see PROTOCOL.md and --help.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# A machine that falls asleep in the middle would count its sleep. caffeinate stands beside Python and ends
# with it, so that a signal to this process reaches the program that has to clean up.
caffeinate -i -w $$ &
# -I hides this folder from Python, so it is put on the path by name.
exec python3 -I -B -c 'import runpy, sys; sys.path.insert(0, sys.argv.pop(1)); sys.argv[0] = "main"; runpy.run_module("main", run_name="__main__")' "$here" "$@"
