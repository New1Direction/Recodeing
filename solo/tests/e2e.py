#!/usr/bin/env python3
"""End-to-end tests: the real program against a scripted model. Usage: e2e.py BINARY [NAME ...]

Tests run side by side, each with its own home, project and model. No network, no key, no real home.
"""

import concurrent.futures
import os
import sys
import time
import traceback

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import harness  # noqa: E402


def main():
    harness.BINARY = os.path.abspath(sys.argv[1])
    import e2e_agent
    import e2e_back
    import e2e_crash
    import e2e_guard
    import e2e_hooks
    import e2e_leftover
    import e2e_protocol
    import e2e_secrets
    import e2e_spend
    import e2e_steer
    import e2e_swarm
    import e2e_terminal
    import e2e_text
    wanted = sys.argv[2:]
    tests = [(name, fn) for module in (e2e_agent, e2e_back, e2e_crash, e2e_guard, e2e_hooks, e2e_leftover, e2e_protocol, e2e_secrets, e2e_spend, e2e_steer, e2e_swarm, e2e_terminal, e2e_text) for name, fn in vars(module).items()
             if name.startswith("test_") and fn.__module__ == module.__name__ and (not wanted or any(w in name for w in wanted))]
    failed = []

    def run(test):
        name, fn = test
        started = time.monotonic()
        try:
            fn()
            return name, None, time.monotonic() - started
        except BaseException:  # noqa: BLE001 - reported below
            return name, traceback.format_exc(), time.monotonic() - started

    with concurrent.futures.ThreadPoolExecutor(int(os.environ.get("SOLO_E2E_JOBS", "4"))) as pool:
        for name, error, took in pool.map(run, tests):
            if error:
                failed.append(name)
                print(f"FAIL {name} ({took:.1f} s)\n{error}")
    print(f"end to end       {len(tests)} tests, {len(failed)} failed")
    sys.exit(1 if failed else 0)


main()
