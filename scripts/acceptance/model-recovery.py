#!/usr/bin/env python3
"""Read-only checks for the single, owner-authorized injected model loss.

This never authorizes a retry or calls a provider. The controller must separately
invoke retry-model with the checked run/turn/attempt and the owner's approval.
"""
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import time

op, home, run, out = sys.argv[1:]
out = Path(out)
out.mkdir(parents=True, exist_ok=True)
c = sqlite3.connect(f"file:{Path(home) / 'host.db'}?mode=ro", uri=True)
c.row_factory = sqlite3.Row


def read():
    state = dict(c.execute('SELECT * FROM agent_runs WHERE id=?', (run,)).fetchone())
    calls = [dict(r) for r in c.execute('SELECT * FROM model_calls WHERE run_id=? ORDER BY turn,attempt', (run,))]
    return state, calls


def require(ok, why):
    if not ok:
        raise RuntimeError(why)


if op == 'checkpoint':
    for _ in range(2):
        state, calls = read()
        require(state['state'] == 'Paused' and state['engine'] == 'orbd', 'run must be paused first-party')
        require(0 < state['max_usd'] <= 0.50, 'cumulative ceiling exceeds authorization')
        require(len(calls) == 1, 'unexpected model dispatch; stop without replacement')
        first = calls[0]
        require((first['turn'], first['attempt'], first['state']) == (0, 1, 'Lost'), 'not the injected first attempt')
        require(first['cost_usd'] is None and first['retry_authorized_at'] is None, 'cost/grant is not unresolved')
        require(first['reserved_usd'] > 0 and abs(state['lost_cost_upper_usd'] - first['reserved_usd']) < 1e-9, 'lost reservation missing')
        require(state['cost_usd'] == 0 and state['lost_model_calls'] == 1, 'unexpected accounting')
        require(hashlib.sha256(first['request'].encode()).hexdigest() == first['request_sha256'], 'request hash mismatch')
        time.sleep(1)
    # Refuse overwriting an earlier attempt/checkpoint.
    with (out / 'checkpoint.json').open('x') as f:
        json.dump({'run': state, 'first_call': first, 'no_automatic_retry_observed': True}, f, indent=2)
elif op == 'verify':
    before = json.loads((out / 'checkpoint.json').read_text())
    state, calls = read()
    require(state['state'] == 'Completed', 'run did not complete')
    for key in ('max_usd', 'deadline_at', 'model', 'engine'):
        require(state[key] == before['run'][key], 'run boundary changed: ' + key)
    require(state['lost_model_calls'] == 1 and abs(state['lost_cost_upper_usd'] - before['run']['lost_cost_upper_usd']) < 1e-9, 'lost reservation changed')
    require(state['cost_usd'] + state['lost_cost_upper_usd'] <= state['max_usd'] + 1e-9, 'cumulative ceiling exceeded')
    require(len(calls) >= 2 and calls[1]['turn'] == 0 and calls[1]['attempt'] == 2, 'missing identity-bound replacement')
    for key in ('request', 'request_sha256', 'reserved_usd', 'cost_usd', 'turn', 'attempt', 'state'):
        require(calls[0][key] == before['first_call'][key], 'original call changed: ' + key)
    require(calls[1]['request_sha256'] == calls[0]['request_sha256'], 'replacement request changed')
    require(all(r['state'] == 'Completed' for r in calls[1:]), 'additional uncertain model execution')
    events = [dict(r) for r in c.execute('SELECT * FROM agent_events WHERE run_id=? ORDER BY seq', (run,))]
    grants = [e for e in events if e['type'] == 'model_retry_authorized']
    require(len(grants) == 1, 'expected exactly one explicit replacement authorization')
    grant = json.loads(grants[0]['data'])
    require((grant['turn'], grant['previous_attempt'], grant['next_attempt']) == (0, 1, 2), 'wrong authorization identity')
    request = next(e for e in events if e['type'] == 'model_request' and json.loads(e['data'])['attempt'] == 2)
    require(grants[0]['seq'] < request['seq'], 'replacement preceded authorization')
    (out / 'verified.json').write_text(json.dumps({'passed': True, 'run': run,
        'completed_response_cost_usd': state['cost_usd'], 'lost_upper_reservation_usd': state['lost_cost_upper_usd'],
        'conservative_total_usd': state['cost_usd'] + state['lost_cost_upper_usd'], 'actual_lost_charge_usd': None,
        'max_usd': state['max_usd'], 'authorization': grant}, indent=2) + '\n')
else:
    raise ValueError('checkpoint | verify')
