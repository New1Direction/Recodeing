# Combined project notes

The ImOrb source lives in `orbd/` inside the Recodeing repository. The root Cargo
workspace builds the terminal, the ImOrb host and its optional runner; the root
`Cargo.lock` is authoritative. The runtime's original Git history was imported
from ImOrb at commit `16ae04a9d743d60033880789bc9bc11fc4ddb4fd`, and its local
changes were carried into the combined tree.

The runtime previously used a different `rusqlite` version. The combined
workspace uses the Recodeing version so that Cargo links one SQLite library.
The runtime's fast tests and stored-goal controls must pass after changes to
this dependency; the Docker and live-model suites need separate qualification.

## Legacy operating-system code

The imported `orbd/` runtime and `orbd/runner/` retain their existing Rust
`unsafe` calls for process supervision, signals, file locking and sandbox
boundaries. This is a **legacy exception** to Recodeing's rule that new unsafe
code belongs in `crates/recode-ffi`. It preserves the existing host and
standalone runner behavior; it is not a claim that those calls have been audited
or migrated to the native layer. Do not add new unsafe calls outside that layer.
Moving the old calls requires platform-specific tests, including the runner's
macOS build and the disposable-host Docker suite.

## Checks and limits

`scripts/check.sh` runs the Recodeing tests and the runtime's fast checks without
Docker or provider credentials. The runtime's full Docker suite is restricted to
a disposable host with `ORBD_ISOLATION_DISPOSABLE=1`; see
[`orbd/AGENTS.md`](../orbd/AGENTS.md) and the runtime's security documentation.
The root `.agents/setup` builds the combined workspace and requires Rust and Bun
to be installed already; it does not install system packages or start Docker.

The original ImOrb workflows are retained under `orbd/.github/` as historical
files; GitHub only runs workflows under the repository-root `.github/workflows/`.
The historical paid acceptance script assumed ImOrb was the Git root. It now
stops before provider setup in the combined checkout until that gate is
redesigned and independently qualified. The separate runtime documentation may
contain historical links to its original repository or previous test evidence.
