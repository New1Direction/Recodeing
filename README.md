# Recodeing

Recodeing is an early coding assistant for the terminal. It can talk to Anthropic or OpenAI,
search, read and edit project files, run foreground commands, and save conversations locally.

## Try it

You need Rust 1.92 or newer, a C/C++ toolchain, and a provider API key. Set
`ANTHROPIC_API_KEY` in your environment and choose a model available to your account. In the
Recodeing checkout, build and run it with:

```sh
cargo build -p recode
./target/debug/recode --model YOUR_ANTHROPIC_MODEL -x "Describe this project"
```

To work in another project, change to that project directory and invoke the built `recode` binary
by its absolute path. To start an interactive conversation, omit `-x` and its prompt; enter `/quit`
to leave. `RECODE_MODEL` can supply the model instead of
`--model`. Without either, Anthropic uses the repository's `claude-sonnet-5-5` default; model
availability depends on the provider and account. To use OpenAI, set `OPENAI_API_KEY` and pass
`--provider openai --model YOUR_OPENAI_MODEL`.

The default permission mode is `free`: the model can change files and run commands without asking.
For an interactive confirmation before changes, pass `--gate ask`; in one-shot mode a change that
needs confirmation is refused. Commands run with your ordinary permissions unless you select
`--booth required`, which refuses commands if the OS sandbox is unavailable. `--booth auto`
reports when it falls back to an unconfined command. The booth restricts writes and network, not
reads; temporary directories remain writable. Review changes before using them.

Conversations are saved to `~/.local/share/recode/recode.db` by default. `RECODE_HOME` moves the
data under that directory. The command prints the take ID; use `--list-takes` to list saved takes
and `--resume TAKE_ID` to continue a completed take from its original project with the same
provider and model. `--no-save` keeps a conversation in memory. A failed or interrupted turn
cannot be resumed automatically: start a new take and review any changes first.

## Offline demo

The mock provider needs no key and does not contact a model. From this repository, run:

```sh
cargo run -p recode -- --no-save --mock examples/mock-demo.json -x "List the project"
```

The mock follows a fixed script; its answer is not AI-generated. Tests also use mock providers
and local test servers rather than real credentials.

## Local swarm

Run a one-shot task with `--swarm` to create a private, separate project copy. Two read-only
agents investigate code and tests in parallel, a builder makes changes in the copy, and a
read-only reviewer examines the native diff. The coordinator prints each report, the workspace
path, and a `changes.diff` report when there are changes. The original project is not changed
by the file tools; review the copy and apply any changes yourself.

```sh
./target/debug/recode --provider openai --model YOUR_OPENAI_MODEL --swarm -x "Fix the login bug"
```

To run an explicit test command after building, add `--swarm-check "YOUR_TEST_COMMAND"`. This
command runs in a third copy, only if the OS sandbox can be applied, with a two-minute timeout.
The sandbox restricts writes and network, not reads; temporary directories remain writable. If
the sandbox is unavailable, the check is refused and its error is reported; there is no automatic
unconfined retry. A failed or unavailable requested check makes the CLI exit unsuccessfully after
showing the report. No checks run unless requested. The model roles themselves have no shell tool.
The original project and both swarm copies are requested as protected paths. On Linux the native
sandbox cannot protect paths inside `/tmp` or `/dev/shm`, so checks are refused if the project or
swarm copies are there. Use a project and an existing `--swarm-dir` outside those locations if the
host supports the sandbox.

Add `--swarm-review-repair` to have the builder consider the first review and then have the
reviewer inspect the result again. The original diff, final diff, and diff since the first review
are kept in the workspace when they have changes. If the repair attempts a write or changes files,
a completed check is repeated once in a fresh copy. The original and final check results are shown.
If the first check times out or its outcome is unknown, the run stops without repeating it. If a
check could not start and the run continues, any later edit makes it stale. A requested check that failed, could not run, or is stale causes the CLI to exit
unsuccessfully. Additional role turns use more model calls. A copy of the files as they stood
before repair remains in the workspace. The review is model output, not proof of correctness.

Each swarm has one shared limit of 32 admitted model calls by default. Override it with
`--max-requests N`. `--output-per-request N` changes the output-token cap requested for each
call, and `--max-requested-output N` caps the sum of those requested maxima across the run.
Concurrent agents reserve capacity atomically; reservations are not refunded after a failure.
The meter reports fresh input, cache reads and writes, output, and reasoning counts separately
only when every admitted call reported each count; otherwise it prints `unknown`. Reasoning may
already be included in output. On a normal conversation, specifying any of these flags enables the shared
limit for that CLI invocation. Budgets are not persisted across a resumed conversation or a new
invocation. The per-turn agent limits still apply.

For an optional, shared estimate-based guard, pass both `--max-reserved-micro-usd N` and
`--reserve-micro-usd-per-request N`. The second amount is the estimate you choose to reserve for
each logical call, in millionths of a US dollar. Reservations are atomic and never refunded,
including after an unknown outcome. For example, a 5,000,000 limit and a 100,000 per-call
reservation admit at most 50 calls by this guard. This is not a provider billing limit: actual
charges can exceed the amount you chose. Set a provider-side account limit for a hard spending
limit where your provider supports one. This guard is not available for `--eval`.

These limits do **not** cap dollars, input tokens, provider-side fees, or actual usage if a
provider does not honor the requested output maximum. A model call can incur charges even when
its outcome is unknown. The count is admitted logical calls; provider adapters may retry a call
only when their transport rules say the provider did no work.

The copies and diff report remain under the system temporary directory, or under your home
directory when a check was requested. `--swarm-dir` selects another existing parent directory;
remove the workspace when no longer needed. `--no-save` disables
conversation storage, but does not delete the copies. By default, each role and requested check
gets its own saved take. Each workspace also has an append-only `progress.jsonl` phase journal,
even with `--no-save`; it contains phase names and statuses, not task or model text. Run
`recode --swarm-inspect WORKSPACE` to inspect it without a provider or API key. A started phase
without a finished record has an unknown outcome. Inspection also reconstructs a redacted,
bounded diff from retained `base` and `work` copies when possible. It does not verify that the
copies are stable and does not replay any action. The journal is not tamper-evident, and
`--swarm` cannot automatically resume a prior swarm. One-shot `--gate ask` cannot ask for approval
and therefore refuses builder edits and checks that need approval.

### Review and apply a swarm proposal

From the target project directory, inspect a finished swarm workspace without contacting a model:

```sh
recode --swarm-plan /path/to/swarm-workspace
```

The plan lists created and updated files, shows a bounded diff, and prints a plan ID. It checks
each affected project file against the swarm's starting copy. A file changed in the project, an
already occupied new-file destination, or a symlink in an affected path is a conflict. If the
diff is truncated or control characters are replaced, inspect the actual files in the workspace
before deciding. A failed requested check or an incomplete swarm run prevents a plan. When a prior
check passed, the plan reports
that fact but cannot prove it tested the current retained files.

After reviewing the plan, stop other processes that might edit the project and run the command
it prints, with its exact ID:

```sh
recode --swarm-apply /path/to/swarm-workspace --swarm-plan-id PLAN_ID
```

The ID binds the target directory, workspace, affected file paths and contents, and new-file modes.
The command rebuilds the plan and refuses it if those details changed. It rechecks all affected project files
before writing the first one and rechecks each destination before replacing it. New files never
intentionally overwrite an existing path. The workspace gets an append-only `apply.jsonl` with a
record before and after each file. Use `recode --swarm-inspect WORKSPACE` to inspect an interrupted
attempt; an existing application journal blocks automatic retries. Review and test the result.

**Limits:** Handoff currently requires Linux. File deletions, changes to existing file permissions,
binary files, credential-like contents, protected paths, read-only targets, hard links, visible
extended attributes or ACLs on existing targets, and special permission bits are refused. New files
inherit the target directory's defaults. Replacement also stops if it cannot preserve the original
owner and group. Some attributes may be hidden by filesystem permissions, so their absence cannot be
proven. Up to 200 changed files and 100,000 entries per retained copy are supported; the scan has a
30-second limit checked between filesystem operations. Changes to other project files are not checked
and may invalidate a prior test. Filesystem checks can race
another process; stop concurrent writers. Each file replacement is atomic, but a multi-file apply
is not a transaction: a crash or I/O failure can leave some files changed, directories created or
temporary files behind. The journal says what was observed, and a file with a started but unfinished record has an unknown
outcome. Inspect and reconcile it manually; nothing is replayed or rolled back automatically. The
workspace and its journal are trusted local files, not tamper-evident evidence.

For the investigation of Nanocode's cross-machine approach and a proposed next step for Recodeing,
see [remote execution](docs/REMOTE_EXECUTION.md). Remote workers are not implemented here yet.

### Local worker batch

The first dispatcher runs read-only calls against two separately identified project copies on the
**same machine**. It takes a local JSON file, needs no model or API key, and returns one JSON report
with a result for each requested call. From the Recodeing checkout after building:

```sh
./target/debug/recode --worker-batch examples/worker-batch.json --worker-parallelism 2
```

The input format is `recode-worker-batch@v1`; each call names `local-a` or `local-b`, has a unique
ID, and requests `list_files`, `read_file` or `search_code`. Paths are relative to the snapshot.
An optional `timeout_ms` on each call is 1–30,000 milliseconds; it defaults to 20,000.

| Operation | Fields inside `operation` |
| --- | --- |
| `list_files` | Optional `path`, default `.`. |
| `read_file` | Required `path`. |
| `search_code` | Required `pattern`; optional `path` (default `.`), `literal` (default false), and `max_results` (default 20, maximum 100). |

The report names the worker instance and snapshot for each target. Both copies must have the same
fingerprint when attached. A missing worker, mismatched identity, protected path or changed
snapshot is refused without running that tool. The report keeps successful and unsuccessful calls
separate and preserves input order. The command exits unsuccessfully if any call was not completed.

The dispatcher limits a batch to 16 calls, four concurrent calls overall and two per worker; the
default overall limit is two. A call's timeout includes its time in the queue. Expiry after
dispatch is reported as an unknown outcome and is not retried. A timed-out call keeps its worker
slot until it actually finishes. Cancelling a batch abandons calls still queued; calls already
dispatched may continue. Results are redacted before they are returned, then cut at 8 KiB
per call; a raw result above 2 MiB is refused. Snapshot omission counts are included in the report.

**Limits:** This is local plumbing, not cross-machine execution. The swarm's model roles do not
automatically use this dispatcher, and it cannot run tests, shell commands, network calls or
model-written code. Worker snapshots are limited to 2,000 files, 4,000 entries, 8 MiB of file
contents and 32 levels; fingerprinting checks a 20-second deadline between filesystem operations.
The digest describes the filtered copy, not files omitted from it. Path checks, fingerprints and
redaction are not an OS sandbox and can race filesystem changes; secret scanning is incomplete.
A blocked filesystem operation may continue after its async timeout. Temporary copies are removed
after the report; an interrupted process may leave them behind. There is no durable batch journal:
if the process stops, results can be lost and calls are not automatically resumed.

Run `recode --doctor` to see the native sandbox capabilities detected on the current host. This
does not prove that a specific check can be confined: its paths and the actual launch are checked
separately. VM checks use a separate, explicit configuration and are not tested by `--doctor`.

### Disposable VM checks

On Linux x86-64, an experimental QEMU backend can run an explicit check without mounting the
host project or adding a network device. The check receives a bounded in-memory copy, runs as
an unprivileged guest user, and does not receive the host environment. For Debian-compatible
x86-64 hosts with Python, `gpg`, `dpkg-deb`, a Debian archive keyring, and compatible QEMU host
libraries, create a **new** directory outside the project:

```sh
python3 scripts/setup-vm.py --output /path/to/new-recode-vm
/path/to/recode --no-save --swarm --swarm-dir /path/to/workspaces \
  --swarm-check 'YOUR_TEST_COMMAND' --swarm-vm /path/to/new-recode-vm/config.json \
  -x 'YOUR_TASK'
```

The setup downloads Debian 13 packages after verifying the signed archive index and each package
hash; it extracts files without running package installation scripts. It includes BusyBox and a
small C compiler (TinyCC). The guest is not a complete development environment: it does not
include C++, Rust, standard development headers, or the project's usual dependencies. Checks
must fit the available tools. The installer does not update itself; create a fresh VM directory
with current trusted packages when updates are needed. `--swarm-check-timeout-ms N` sets the
per-check wall-clock timeout, including VM boot (default 120,000 ms).

**Limits:** The configuration pins the QEMU executable, guest kernel, BusyBox, firmware, and
optional guest files by SHA-256. These components and the selected configuration are trusted;
host shared libraries used by QEMU are not pinned. QEMU and the guest kernel can have security
bugs, and verification can race a local process changing files. This backend has not received an
independent security audit. Guest RAM is limited to 256 MiB and runtime has a wall-clock timeout,
but there is no host cgroup or hard host CPU and memory cap. There is no guest network device or
host mount, but this is defense in depth, not a guarantee against a hypervisor escape. A missing
asset, failed verification, failed boot, or unknown result fails closed with no unconfined retry.
The check command and its test inputs are visible to code running in the guest. No test room can
make malicious code trustworthy.

For an offline, scripted example, start in the Recodeing checkout after building the binary:

```sh
RECODE_CHECKOUT="$PWD"
RECODE_DEMO="$(mktemp -d)"
printf 'before\n' > "$RECODE_DEMO/hello.txt"
cd "$RECODE_DEMO"
"$RECODE_CHECKOUT/target/debug/recode" --no-save --swarm --mock "$RECODE_CHECKOUT/examples/mock-swarm.json" -x "Update hello.txt"
```

For a scripted review-and-repair demo, use the same setup with:

```sh
"$RECODE_CHECKOUT/target/debug/recode" --no-save --swarm --swarm-review-repair --mock "$RECODE_CHECKOUT/examples/mock-swarm-repair.json" -x "Change hello.txt to after"
```

## Compare the swarm

`recode --eval` compares a single builder and the fixed swarm using the same model on three
private, built-in file-editing fixtures. Each arm gets an independent copy and the same per-attempt
request limits. It reports passed, failed, and errored attempts separately, along with time,
admitted requests, fresh and cached token counts when known, and unknown cost. Nothing is saved from the model
conversations and the evaluation does not load the current project or user guidance. Generated
temporary directories are removed on completion; a killed process may leave them behind.

```sh
# Scripted plumbing demo: does not contact a model and is not a quality measurement.
./target/debug/recode --eval --mock examples/mock-eval.json --model offline

# Real comparison: the model is contacted and calls can cost money.
./target/debug/recode --eval --provider openai --model YOUR_OPENAI_MODEL --max-requests 72
```

`--eval-attempts N` sets repetitions per fixture and arm (1 to 5). `--max-requests` limits the
entire evaluation; it is split equally across all attempts before starting. The default is 12
requests per attempt. `--max-requested-output` is split the same way when supplied. Use
`--eval-json` for a `recode-eval@v1` JSON report. The command exits unsuccessfully after producing
the report if an attempt could not be scored; a scored failure is not an infrastructure error.

The default fixtures check JSON values, unchanged inputs, and an exact C source edit as text;
they do not compile or run model-written code and can reject equivalent C solutions. To run
three different, behavioral C exercises instead, supply a VM configuration with TinyCC:

```sh
./target/debug/recode --eval --eval-vm /path/to/new-recode-vm/config.json \
  --mock examples/mock-code-eval.json --model offline
```

This preflights the compiler before model calls, then compiles and runs candidate solutions and
fixed tests in a fresh guest per attempt. The report format is `recode-code-eval@v1`. A VM or
compiler preflight failure stops the evaluation, and an unknown guest outcome is an error rather
than a failed solution. The tests are not secret from adversarial guest code. Both suites are
small smoke comparisons, not evidence of general coding ability; neither covers real repositories,
C++, or Rust. Runs always try the single arm first, and real models can vary between attempts.
No live model was tested in this environment.

## Limits

- This is not the complete product in `docs/ARCHITECTURE.md`. The tape writer, background
  commands, multi-file patch tool, MCP tools, general-purpose helpers, browser server, and full
  terminal UI remain unfinished. Commands are foreground-only and time out after two minutes by default.
- Only UTF-8 files up to 256 KiB are supported. File tools stay within the current directory and
  refuse symlinks; directory listings stop after 1,000 entries. Path checks are not an OS sandbox
  and can race with other processes changing the filesystem.
- Search uses the native regex engine with ignore-aware walking. It is bounded to 20 seconds,
  100,000 files, 32 directory levels, 8 MiB per file and 16 KiB per line; skipped or shortened
  work is reported. The experimental C++ tree API implements serial listing, fuzzy ranking, and
  line search, but requires `no_ignore=1` and refuses symlink following; it does not yet support
  ignore files or multiline matches. The existing product search still uses the Rust walker.
  Exact edits do not yet use the looser matching modes or return a diff.
- File tools block known credential paths, and `korg-redact@v1` removes recognized credential
  shapes before sending or saving text. A shell command can still access files that the file tools
  block. No pattern-based redactor catches every secret. Responses are
  buffered before display so they can be checked.
- At the start of a conversation, the CLI loads user and ancestor `AGENTS.md` guidance (or its
  documented fallbacks), redacts recognized credentials, and keeps a snapshot when saving. A
  resumed conversation keeps its original snapshot; start a new one to pick up changes. `@`
  mentions, symlinked guidance files, and guidance below the working directory are not followed
  automatically. Guidance may contain instructions from whoever wrote the project; it is sent
  as user-message content rather than a system instruction. Project settings are not loaded.
- The swarm's snapshot contains only unignored UTF-8 files up to 256 KiB each, with a maximum of
  10,000 files, 64 MiB and 32 directory levels. A 30-second limit is checked between filesystem
  entries; a blocked filesystem operation may take longer. Known credential paths or values,
  symlinks, binary files, large files, `.git`, `.recode`, and common dependency/cache directories
  are omitted; omission counts are reported, but not every ignored file is counted. Pattern-based
  secret checks cannot identify every secret. The builder refuses to replace an existing source
  file omitted from its copy. Concurrent source changes can race the snapshot and later checks.
  Its copies are not an OS security boundary. The diff is capped at 128 KiB and may be redacted,
  incomplete or have terminal control characters replaced; inspect the actual files. The agents
  cannot delete files or run shell commands.
  Each role can make up to eight model requests per turn, including the optional repair turn,
  subject to the shared run limit. The optional cost reservation is an estimate, not a billing cap. The initial swarm
  guidance includes the user config and snapshot-root guidance, not the source's ancestor files.
- OpenAI Responses currently supports text and function calls with buffered replies. OpenAI Chat
  and Gemini remain placeholders. Neither live provider was tested here without API keys.
