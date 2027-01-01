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

For an early result on a pull request, look at `quick-feedback`. It collects the light checks
and, when their paths apply, the minimum Rust check, lint, end-to-end tests and release script
checks. These run alongside the longer jobs. The aim is feedback in five minutes.

With an authenticated GitHub CLI (`gh`), you can read the jobs directly while the summary
waits for a runner. From the repository root, run:

```sh
scripts/quick_feedback.py --watch
```

This follows the run for the current commit for up to five minutes. It reports a failed job
as soon as it sees one, or `early_success` when all six inputs pass and the summary is pending.
If a pull request skips a conditional job, only GitHub can confirm the path filters allowed it.
The command waits for that confirmation. It never starts a workflow.

Omit `--watch` for one read. Use `--run ID` to pick a specific run, `--timeout SECONDS` to
change the time limit or `--json` for one machine-readable result. Exit codes are 0 for
passed quick checks, 1 for failure or cancellation, 2 for an error and 3 for pending or timeout.

**Limits.** Wait for the full checks before merging. A quick result covers only the six inputs.
Runner queues, cold caches and the size of a change can put it over five minutes. Local edits
are not included. For a local check before pushing, run `scripts/check-light.sh`.

`scripts/check.sh` runs the whole fast suite locally. In CI, `rust-tests` runs
`scripts/check.sh --rust-only`, `orbd-tests` runs `orbd/scripts/check.sh`, and `light` runs
`scripts/check-light.sh --parallel` once. They run in parallel. The original `fast-checks` result
requires all three. The workspace Rust tests use
[cargo-nextest](https://nexte.st) when it is installed, as it is in the workflow, and plain
`cargo test` otherwise; nextest runs each test as its own process, so a test must not depend on
another test having run first in the same process.

`scripts/check-light.sh` needs no build. It runs the example, eval, script and Node tests in
sequence by default. Use `--parallel` to run them together on one machine. Each suite's output
stays together, and a failure in any suite fails the check. The optional Neovim check runs
after all four pass. Parallel runs can use more CPU and memory.

One Rust test starts a headless Chrome: recode-press's
`a_page_cannot_load_another_pressings_script_style_image_or_font`, which checks a page's policy in
a real browser. It finds Chrome from `CHROME_BIN` or the usual install places and fails when there
is none; `RECODE_TEST_NO_BROWSER=1` skips it and says so.

`scripts/lint.sh` runs rustfmt and clippy, and first `scripts/file_lines.py`: no source file git
tracks may pass 800 lines, and a file already past it, listed in `scripts/file-lines-baseline.txt`,
may not grow. To add to one, move code out of it first. When a listed file shrinks, the check
fails until `scripts/file_lines.py --update` lowers its number; `--update` never raises a number
or adds a file, so raising one is a hand edit that shows in the diff.
Last, `scripts/lint.sh` runs clippy again on the library and binary code of the crates under
`crates/`, refusing `unwrap` and `expect` there; tests are not checked, and a build script, or a
call that cannot fail, says so with `#[expect(clippy::expect_used, reason = "...")]`.

The C native layer and the C++ engine have their own test programs, which the workflow's
`native-tests` job runs with sanitizers and with warnings as errors:

```sh
make -C native test SAN=address,undefined WERROR=1
make -C engine test SAN=address,undefined WERROR=1
```

On macOS the `macos-native` workflow runs the same two suites. macOS runner minutes cost several
times Linux's, so it runs only for a change to `native/`, `engine/` or `crates/recode-ffi/`, or to a
Rust or Cargo file with macOS-only code, and nightly on main and for release tags;
`scripts/macos_native_needed.py` decides.

`tests/e2e` drives the built binaries through pipes and a terminal against mock model servers on
127.0.0.1, with a temporary home folder for each test. It needs Node and Python 3. The workflow's
`e2e` job runs it as:

```sh
cargo build -p recode -p orbd -p orbd-runner
node tests/e2e/run.mjs --harness --tier 1,2 --no-chrome --no-cargo
```

`--no-chrome` skips the dashboard tests, which start a headless Chrome; `--no-cargo` skips the tests
that run cargo themselves. Leave either flag out to run those tests locally. The suite also runs
the scripted examples in `docs/REFERENCE.md`, so a changed example must still work.

### Network properties

`crates/recode-llm/tests/it/net_properties.rs` checks three rules of the model HTTP layer with
property-based tests written with [Hegel](https://hegel.dev), which chooses the inputs and shrinks a
failure to its smallest case:

- A streamed reply decodes to the same events however the network splits it into pieces, with
  `\n` or `\r\n` line ends and keep-alive comments.
- A stream cut short anywhere, mid-body or by an early clean end, is never a shorter success: it
  ends as `Incomplete` with only whole events before it, or (when everything did arrive) as the
  full reply. It is never sent again.
- Whatever the server does on each attempt (answers, 429 with or without `retry-after`, 5xx,
  `x-should-retry: false`, 4xx, hangs up), the request is sent again only when the send-once table
  in `crates/recode-llm/src/http.rs` allows it, at most `max_retries` times, with the same bytes,
  and the last reply becomes the right error.

They run with the other tests (`cargo test -p recode-llm --test it net_properties`). The CI job
`network-faults` runs them again under [netem](https://man7.org/linux/man-pages/man8/tc-netem.8.html)
on the loopback interface, once per setting: delay with jitter, 7% loss, reordering, and
duplication with corruption. To do the same on a Linux machine you can spare:

```sh
sudo tc qdisc add dev lo root netem delay 80ms 40ms distribution normal
cargo test -p recode-llm --test it net_properties
sudo tc qdisc del dev lo root
```

When a property fails, Hegel prints a `#[hegel::reproduce_failure("…")]` line; put it under that
test's `#[hegel::test]` to replay the case. Locally, failures are also saved in `.hegel/` (ignored
by git) and tried first on the next run.

Limits: the properties cover the model HTTP layer only, not MCP over HTTP, the dashboard's
WebSocket, or the Claude Agent provider (a local process, not a network connection). netem needs
Linux and root, and it slows all loopback traffic on that machine, so it runs only in CI. TCP
repairs loss, reordering and corruption before Recodeing sees the bytes: what netem changes for
the code under test is timing and how reads are split, which is what the properties check. In CI
Hegel uses a fixed seed per test and keeps no failure files, so each run tries the same inputs
(the network faults still vary). Hegel is in beta, and a minor release may break the tests, so it
is pinned to 0.54.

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

## Changes to the eval suite are signed

A commit that changes what the eval suite measures must be signed with an SSH key listed in
`.github/allowed_signers`. Those files are the suite manifest (`eval/suite_manifest.sha256`),
every file it pins, `eval/tasks*.py`, everything under `eval/references/`, and the check's own
files: the signers file, `.github/workflows/eval-signatures.yml` and
`scripts/eval_signatures.py`. No other commit needs a signature, and the repository does not
require signed commits in general.

The `eval-signatures` workflow checks each pull request with the workflow and script from main
(`pull_request_target`), so a pull request cannot change the check that judges it. It reads the
signers file and the manifest from main, so a branch cannot add its own key. It reads the pull
request's commits with git and runs none of its files. It needs no secret: verifying uses only
the public keys. A merge commit needs no signature when each protected file in it matches one of
its parents.

When it refuses a commit, the key's owner signs the branch's commits and pushes again:

```sh
git config gpg.format ssh
git config user.signingkey <the key, or its public half when an agent holds the key>
git rebase --exec 'git commit --amend --no-edit -S' origin/main
git push --force-with-lease
```

`python3 scripts/eval_signatures.py origin/main HEAD` runs the same check locally.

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

## How the app looks and writes

- Buttons, fields, tabs, tags, panels and sheets are shared parts. Their look is in the "Parts" block of
  `crates/recode-server/ui/dashboard.css`, and a screen never gives one a look of its own.
- A script opens a sheet with `openSheet` and fills it with `sheetForm`, `sheetField`, `textField`, `choiceField` and
  `copyButton` (`ui/dashboard/03-sheets.js`). `ui/orb-fleet.js` is a good example.
- A name begins with a capital and goes on in small letters: "Start agent". Names of products keep theirs.
- Say what a person gets, not how it is built: "Runs on", not "Execution driver".
- Write commas and full stops. Signs such as `·`, `—`, `→`, `↗`, `✓` and `+` do not stand for words.
- A button says what happens when it is pressed. A sheet has one main button, at its end.
- Every field has its name above it. A placeholder is an example or a hint, never the name.
- What went wrong stands where the person pressed, in a sentence.
- An empty place says what it is for and how to begin.
- The names are: chat, background run, swarm, remote agent, folder (not workspace), Recent chats, History, Board, Rules and
  tools, Labs, Bots, Plugins, Pressings, Sandbox, CLI, Browser.

`tests/one-look.test.cjs`, `tests/screens.test.cjs` and `tests/sheets.test.cjs` in `crates/recode-server` check this.

## Limits

Passing tests does not prove a model response is correct or make untrusted code safe. The VM and
provider-backed evaluations have separate prerequisites and limits; the scripted examples do not
measure model quality. See [safety and boundaries](SAFETY.md) and the [CLI reference](REFERENCE.md).

Main requires the `eval-signatures` check to pass (the repository ruleset "Require
eval-signatures"), so every change reaches main through a pull request and a direct push to main
is refused. GitHub blocks `pull_request_target` on public repositories unless an Actions policy
allows it: the repository policy "Allow eval-signatures on pull requests" allows it for this
workflow's file only, so renaming the file or removing the policy stops every pull request from
merging. A signature shows that the key signed the commit, not that its owner read it: keep the
key where agents on the same machine cannot use it, such as a security key that needs a touch or
an SSH agent that asks before each use.

The 800-line check counts every line, tests and comments included, of files git tracks; an
untracked file is checked once it is added. Its baseline lives in the repository, so a commit
can still raise a number by hand: the check makes that visible, not impossible.
