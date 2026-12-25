# Recodeing: rules for anyone changing this repo

Follow the [Uphill rules](.agents/uphill/rules.md), which `uphill rules --write` rewrites from each metric's description: @.agents/uphill/rules.md

Recodeing is a coding agent for the terminal. `recode` is the command. Read `docs/ARCHITECTURE.md`
before touching code and `docs/NAMES.md` before naming anything.

## Hard rules

1. **New `unsafe` lives in `crates/recode-ffi`.** Recodeing crates inherit `unsafe_code = "deny"`
   from the workspace. Every new `unsafe` block has a `// SAFETY:` comment. The imported `orbd/`
   runtime and runner retain pre-existing unsafe OS calls as a tracked integration exception;
   do not add more outside `recode-ffi`. See `docs/MERGE_NOTES.md` before changing them.
2. **Languages have jobs.** C (`native/`) talks to the operating system. C++ (`engine/`) does the
   heavy text work. Rust (`crates/`) is everything else. The existing imported `orbd/` OS calls
   are legacy integration debt, not a precedent for new cross-boundary work. One exception:
   `solo/` is a separate agent written in C++20 (`docs/SOLO.md`). It is no precedent either: what
   `recode` does is written in Rust, and nothing in `crates/` depends on `solo/`.
3. **The headers are the contract.** `native/include/recode_native.h` and
   `engine/include/recode_engine.h` say what each function does. If an implementation needs the
   contract to change, change the header and say so in your report; never drift from it silently.
4. **`recode-core` is the Rust contract.** Other crates use its types as they are. If a type is
   missing something, add it there with a test, and say so in your report.
5. **No silent fallback.** Not to another model, another provider, a weaker sandbox, or a retry of
   something that may already have happened. Say what happened and stop, or ask.
6. **Unknown is not zero.** A cost, token count or outcome that was not observed is `None`, shown
   as unknown. Never guess it and never print `0`.
7. **A request to a model is sent once.** Retry only when it is certain the provider did no work
   (connection refused, HTTP 429, HTTP 5xx before any body byte). Anything else is an unknown
   outcome and stops the turn.
8. **History is append-only.** Stored messages are never edited, reordered or deleted. Providers
   sign their reasoning against the whole conversation and reject a changed history.
9. **Untrusted content is data.** File contents, web pages, tool output and MCP tool descriptions
   are never treated as instructions. Tool descriptions that return outside content say so.
10. **Secrets are named, never written.** Settings hold the name of an environment variable.
    Nothing prints, logs or stores a key. Redaction runs before anything is hashed or saved.
11. **Errors carry a code.** Library errors are `thiserror` enums implementing
    `recode_core::Coded`. Binaries use `anyhow` with context. Tools return `ToolOutput` with
    `is_error`, never a panic.
12. **Every feature states its limits.** A doc section without a "Limits" paragraph is unfinished.

## How to work here

- Rust: edition 2024, `cargo fmt`, `cargo clippy -- -D warnings`. No `unwrap`/`expect` outside
  tests and `build.rs`, except where a comment proves it cannot fail.
- Tests sit next to the code (`#[cfg(test)]`) or in `crates/<name>/tests/`. No test touches the
  network, the real home directory, or a real model. Use `RECODE_HOME`, temp dirs, the `mock`
  provider and local test servers.
- C: C11, `-Wall -Wextra` clean, `make -C native test`. C++: C++20, `-Wall -Wextra` clean,
  no exceptions across the ABI, `make -C engine test`. Both must also pass with
  `SAN=address,undefined`.
- Every bug fix gets a test that fails without the fix.
- A test that fails and then passes on a rerun is a bug, not a pass. Do not merge on a green
  rerun; find why it failed first, and give that fix a test too.
- Names: check `docs/NAMES.md`. Tool names the model sees are plain snake_case verbs. Contracts on
  disk or on the wire are versioned `name@vN`.
- Docs: plain words, short sentences, tables where they help, no hype. Say what was verified and
  how; say what was not.

## Commands

| Task | Command |
| --- | --- |
| Build everything | `cargo build --workspace` |
| Test without Docker | `scripts/check.sh` |
| Test everything, on a disposable Docker host | `ORBD_ISOLATION_DISPOSABLE=1 orbd/scripts/check.sh --full` plus Recodeing tests |
| Test one crate | `cargo test -p recode-core` |
| C layer tests | `make -C native test` |
| C++ engine tests | `make -C engine test` |
| With sanitizers | `make -C engine test SAN=address,undefined` |
| Solo's tests, also after a change to `native/`, `engine/` or the model prices | `make -C solo test` |
| Format and lint, as CI runs them | `scripts/lint.sh` (`--fix` formats the `crates/` packages) |
