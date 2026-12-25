**run_trial** runs a study: it measures, keeps a change only when it is really better, puts files back when not, and writes `.recode/experiments/<study>/study.json`.

Start (measures the current version):
```json
{"study": "speed", "action": "start", "plan": {"goal": "Parse the sample in under 100 ms",
  "metric": {"command": "python3 bench.py", "name": "ms", "better": "lower", "unit": "ms", "least_effect": 0.02, "repeats": 5},
  "guards": ["python3 -m pytest -q"], "files": ["parser.py"], "locked": ["bench.py", "sample.txt"], "final_check": "python3 bench.py --holdout", "max_trials": 15}}
```
Try (after editing the files): `{"study": "speed", "action": "try", "hypothesis": "why it should help, and by how much", "change": "what you changed"}`
Also `"action": "status"` (what was tried) and `"action": "finish"` (measures first and best again, runs `final_check` once).

- `better`: `lower` or `higher`. `repeats`: 1 when the number never varies. `least_effect`: smallest gain worth keeping, as a share (0.02 is 2%).
- `files`: what a trial may change. Files named in the commands are locked by themselves.
- After a discarded trial the files are back at the best version: read them again before the next edit.
