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

## Limits

- This is not the complete product in `docs/ARCHITECTURE.md`. The tape writer, background
  commands, multi-file patch tool, MCP tools, helpers, browser server, and full terminal UI remain
  unfinished. Commands are foreground-only and time out after two minutes by default.
- Only UTF-8 files up to 256 KiB are supported. File tools stay within the current directory and
  refuse symlinks; directory listings stop after 1,000 entries. Path checks are not an OS sandbox
  and can race with other processes changing the filesystem.
- Search uses the native regex engine with ignore-aware walking. It is bounded to 20 seconds,
  100,000 files, 32 directory levels, 8 MiB per file and 16 KiB per line; skipped or shortened
  work is reported. The full C++ tree-search API is not implemented, and `make -C engine test`
  cannot run its missing `tests/test_search.cpp` target. Exact edits do not yet use the looser
  matching modes or return a diff.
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
- OpenAI Responses currently supports text and function calls with buffered replies. OpenAI Chat
  and Gemini remain placeholders. Neither live provider was tested here without API keys.
