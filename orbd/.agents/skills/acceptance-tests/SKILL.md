---
name: acceptance-tests
description: Run and debug orbd's Docker end-to-end acceptance tests without leaking processes or containers
---

- Run one test: `cargo test --test agent <name> -- --nocapture > .amp/in/t.txt 2>&1` in the
  background; the suite is serialized and can take minutes.
- Keep a failing run's files with `ORBD_KEEP_E2E=1`; the temp home is printed in failures.
- If an interrupted run leaked a daemon (egress proxy on :7720, portal), find it by port
  (`ss -ltnp`), confirm its `ORBD_HOME` in `/proc/<pid>/environ` points at a deleted test
  home, then kill that PID. Never kill by label or broad pattern.
- Evidence files are written under `target/*-evidence/`; failure-matrix rows under
  `target/failure-matrix.log`.
