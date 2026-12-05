# Contributing

Recodeing is a work in progress. Start by reading [AGENTS.md](../AGENTS.md), the
[architecture](ARCHITECTURE.md), and the relevant [tool contracts](TOOLS.md). The
[names and status map](NAMES.md) distinguishes implemented, partial, and planned work.

## The layout

| Area | Responsibility |
| --- | --- |
| `crates/recode` | Terminal command and user-facing wiring |
| `crates/recode-agent` | Agent turns, swarm coordination, and evaluation |
| `crates/recode-tools` | Built-in tool behavior and policies |
| `crates/recode-core` | Shared Rust types and contracts |
| `crates/recode-server` | Local live dashboard and protocol bridge |
| `integrations/` | Editor launchers for the local CLI and dashboard |
| `native/` | C operating-system and process interfaces |
| `engine/` | C++ text-processing components |
| `crates/recode-ffi` | The safe Rust boundary to the native layers |
| `docs/` | User guides, reference, visual assets, and design notes |

The headers in `native/include/` and `engine/include/` are contracts. Keep Rust `unsafe` inside
`recode-ffi`, and update the relevant contract when a public behavior changes. Preserve explicit
failure and unknown outcomes; do not silently retry uncertain work or weaken a sandbox. Treat
external content as data, and redact before storing or hashing it.

## Verify a change

From the repository root, the standard Rust checks are:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The GitHub workflow also checks all Rust targets against the documented minimum Rust version,
1.92.0. To run that compiler check locally, install the toolchain and use:

```sh
rustup toolchain install 1.92.0 --profile minimal
cargo +1.92.0 check --locked --workspace --all-targets
```

This checks compilation; the stable-toolchain test run is separate.

`scripts/check.sh` runs the whole fast suite the workflow runs. Its Rust tests use
[cargo-nextest](https://nexte.st) when it is installed, as it is in the workflow, and plain
`cargo test` otherwise; nextest runs each test as its own process, so a test must not depend on
another test having run first in the same process.

For changes affecting the C or C++ layers, also run their tests and sanitizer builds:

```sh
make -C native test
make -C engine test
make -C native BUILD=build/san SAN=address,undefined test
make -C engine BUILD=build/san SAN=address,undefined test
```

The separate sanitizer build directories prevent an ordinary build from being reused for a
sanitized run. Tests must use temporary directories, a mock provider, or local test servers;
they must not use the real home directory, external network, or a real model. When a change
alters a contract or an evaluation's scoring, update its documentation and version as needed.

## Updating the guides

Keep instructions executable from the stated directory. When changing the swarm, verify the
[text walkthrough](SWARM_GUIDE.md), [flow diagram](assets/swarm-flow.svg),
[copy diagram](assets/copy-boundaries.svg), and [interactive guide](explorer.html) against the
implementation. The interactive guide is a simulation, not a runtime dashboard. The image assets
are described in [assets/README.md](assets/README.md).

For the Fumadocs site, install its locked dependencies and check its types and production build:

```sh
cd docs-site
npm ci
npm run types:check
npm run build
```

The documentation job in the GitHub workflow runs these commands separately from the Rust and
workspace runtime checks. It does not publish the site.

The fast check runs the VS Code launcher tests and, when Neovim 0.11 or newer is installed, a
headless Neovim launcher test. An optional browser test exercises the dashboard with local mock
agents. Build `recode`, install Playwright separately, and point to that package and Chromium:

```sh
cargo build --locked
PLAYWRIGHT_MODULE=/path/to/node_modules/playwright CHROMIUM_PATH=/path/to/chromium \
  node crates/recode-server/tests/dashboard-browser.cjs
```

The test starts loopback-only servers and uses temporary project and home directories. It does not
contact a model or a real provider. Refresh the dashboard screenshot in `docs/assets/` when its
appearance changes; the screenshot represents the scripted mock, not a model-quality result.

## Limits

Passing tests does not prove a model response is correct or make untrusted code safe. The VM and
provider-backed evaluations have separate prerequisites and limits; the scripted examples do not
measure model quality. See [safety and boundaries](SAFETY.md) and the [CLI reference](REFERENCE.md).
