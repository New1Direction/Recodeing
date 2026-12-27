#!/usr/bin/env python3
"""Controlled worker-command barrier. Never kills a process or calls a model.

prepare HOME ORB OUT prints the command a scripted/real agent must execute.
wait/check/release/verify HOME ORB OUT RUN bind worker evidence to its journaled tool.
"""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time

op, home, orb, out = sys.argv[1:5]
home, out = Path(home), Path(out)
out.mkdir(parents=True, exist_ok=True)
db = sqlite3.connect(f"file:{home / 'host.db'}?mode=ro", uri=True)
db.row_factory = sqlite3.Row
rec = db.execute("SELECT state_dir, container_id FROM orbs WHERE name=?", (orb,)).fetchone()
state = Path(rec['state_dir'])
barrier = state / 'runtime/acceptance-barrier'
command = 'orbd-acceptance-barrier'
script = '''#!/bin/bash
set -eu
d=/orb/state/runtime/acceptance-barrier
printf '%s\\n' "$$" >> "$d/starts"
sync "$d/starts"
for i in $(seq 1 900); do
  if [ -f "$d/release" ]; then
    printf 'finished\\n' >> "$d/finishes"
    sync "$d/finishes"
    exit 0
  fi
  sleep 0.1
done
exit 124
'''


def save(name, value):
    (out / name).write_text(json.dumps(value, indent=2) + '\n')


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


if op == 'prepare':
    barrier.mkdir()  # refuses stale markers, including an old release
    # Keep control-plane paths out of the coding goal and the source tree.
    # Only this disposable acceptance container receives the test helper.
    (barrier / 'probe.sh').write_text(script)
    subprocess.run(['docker', 'exec', '--user', '0', rec['container_id'],
                    'install', '-o', 'root', '-g', 'root', '-m', '755',
                    '/orb/state/runtime/acceptance-barrier/probe.sh',
                    '/usr/local/bin/' + command], check=True, timeout=30)
    (out / 'probe.sh').write_text(script)
    save('command.json', {'command': command, 'timeout_secs': 120,
                          'script_sha256': hashlib.sha256(script.encode()).hexdigest()})
    print(command)
    sys.exit(0)

run = sys.argv[5]
oc = sqlite3.connect(f"file:{state / 'orb.db'}?mode=ro", uri=True)
oc.row_factory = sqlite3.Row


def snapshot():
    tool = db.execute("SELECT * FROM agent_tool_calls WHERE run_id=? AND name='execute_command' ORDER BY started_at", (run,)).fetchall()
    tool = next((t for t in tool if json.loads(t['args']).get('command') == command), None)
    if tool is None or tool['orb_task_id'] is None or not (barrier / 'starts').exists():
        return None
    task = oc.execute('SELECT * FROM tasks WHERE id=?', (tool['orb_task_id'],)).fetchone()
    # The Docker worker publishes here on its own tmpfs. A host-side spool
    # file could be left over from a different boot. Never use it as proof.
    heartbeat = json.loads(subprocess.check_output(
        ['docker', 'exec', rec['container_id'], 'head', '-c', '4096',
         '/run/orb/heartbeat.json'], timeout=10))
    ledger_path = state / 'spool/ledger/executions.log'
    with ledger_path.open() as f:
        ledger = [s for s in f.read().splitlines() if s.split()[0] == str(task['id'])]
        os.fsync(f.fileno())
    container = json.loads(subprocess.check_output(['docker', 'inspect', rec['container_id']]))[0]
    starts = (barrier / 'starts').read_text().splitlines()
    command_running = len(starts) == 1 and starts[0].isdigit() and subprocess.run(
        ['docker', 'exec', rec['container_id'], 'bash', '-c', 'kill -0 "$1"', '_', starts[0]],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
    return {'container': container['Id'], 'container_started_at': container['State']['StartedAt'],
            'container_running': container['State']['Running'], 'task': task['id'],
            'worker_attempt': task['attempts'], 'fence': task['fence_token'],
            'worker_boot': heartbeat['boot_id'], 'busy': heartbeat['busy'],
            'task_state': task['state'], 'tool_state': tool['state'], 'tool_attempt': tool['attempt'],
            'call_id': tool['call_id'], 'ledger': ledger,
            'starts': starts, 'command_running': command_running,
            'epoch': db.execute('SELECT epoch FROM agent_lease WHERE id=1').fetchone()[0]}


def active(s):
    require(s is not None and len(s['starts']) == len(s['ledger']) == 1, 'worker did not start exactly once')
    require(s['command_running'], 'the barrier command process is no longer alive')
    require(s['container_running'] and s['tool_state'] == 'Dispatched' and s['tool_attempt'] == 1, 'tool is not actively dispatched')
    require(s['busy'] == f"{s['task']}-{s['fence']}" and s['task_state'] in ('Running', 'Dispatched'), 'worker is not executing this fenced task')
    require(s['ledger'][0].split()[1:3] == [str(s['fence']), s['worker_boot']], 'worker ledger identity mismatch')
    require(not (barrier / 'finishes').exists() and not (barrier / 'release').exists(), 'barrier already finished/released')


def same(before, after):
    for key in ('container', 'container_started_at', 'task', 'worker_attempt', 'fence', 'worker_boot', 'tool_attempt', 'call_id', 'ledger', 'starts'):
        require(before[key] == after[key], 'identity changed: ' + key)


if op == 'wait':
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        s = snapshot()
        if s is not None:
            active(s)
            save('before.json', s)
            break
        time.sleep(0.1)
    else:
        raise RuntimeError('barrier timeout: do not inject a crash')
elif op in ('check', 'release'):
    before = json.loads((out / 'before.json').read_text())
    s = snapshot()
    active(s)
    same(before, s)
    require(s['epoch'] > before['epoch'], 'replacement supervisor has not acquired its lease')
    save('reconnected.json', s)
    if op == 'release':
        with (barrier / 'release').open('x') as f:
            f.write('release\n')
            f.flush()
            os.fsync(f.fileno())
elif op == 'verify':
    before = json.loads((out / 'before.json').read_text())
    s = snapshot()
    same(before, s)
    require(s['tool_state'] == 'Completed' and s['task_state'] == 'Completed', 'result not completed')
    require((barrier / 'finishes').read_text().splitlines() == ['finished'], 'command did not finish exactly once')
    tool = db.execute('SELECT * FROM agent_tool_calls WHERE run_id=? AND call_id=?', (run, s['call_id'])).fetchone()
    result = json.loads(tool['result'])
    require(not result['is_error'] and result['data']['exit_code'] == 0, 'barrier command failed')
    require(tool['fence_token'] == s['fence'], 'journal result fence mismatch')
    receipts = list((state / 'spool/done').glob(f"{s['task']}-{s['fence']}.json"))
    require(len(receipts) == 1, 'missing unique fenced worker receipt')
    envelope = json.loads(receipts[0].read_text())
    require(hashlib.sha256(envelope['body'].encode()).hexdigest() == envelope['sha256'], 'worker receipt hash mismatch')
    body = json.loads(envelope['body'])
    require(body['task_id'] == s['task'] and body['fence_token'] == s['fence'] and body['boot_id'] == s['worker_boot'] and body['status'] == 'succeeded', 'worker receipt identity/result mismatch')
    for artifact in body['artifacts']:
        require(Path(artifact['name']).name == artifact['name'] and artifact['name'] not in ('.', '..'), 'invalid artifact name')
        path = state / 'artifacts' / str(s['task']) / artifact['name']
        data = path.read_bytes()
        require(hashlib.sha256(data).hexdigest() == artifact['sha256'], 'worker artifact hash mismatch')
        (out / 'worker-artifacts').mkdir(exist_ok=True)
        (out / 'worker-artifacts' / artifact['name']).write_bytes(data)
    results = [json.loads(r[0]) for r in db.execute("SELECT data FROM agent_events WHERE run_id=? AND type='tool_result'", (run,))]
    require(sum(r['call_id'] == s['call_id'] for r in results) == 1, 'duplicate/missing journal result')
    save('completed.json', s)
    save('tool-call.json', dict(tool))
    save('tool-results.json', results)
    save('worker-receipt.json', envelope)
    save('verified.json', {'passed': True, 'one_execution': True, 'one_result': True})
else:
    raise ValueError('prepare | wait | check | release | verify')
