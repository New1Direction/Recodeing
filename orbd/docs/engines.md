# Historical external-engine adapter: currently disabled

> **Not an available runtime option.** Current managed-orb runs accept only the first-party
> `--engine orbd`. `--engine claude-code` is refused because that adapter runs unsandboxed on
> the host; disabling tools is not containment. Its two historical CLI integration tests are
> explicitly ignored in the hardened profile. Use [coding workflow](coding-workflow.md).

The remainder preserves the Spike 002C.3 design and earlier observations, **not** a claim
that these commands work or these tests establish current containment. The adapter used the
unmodified Claude Code CLI behind ImOrb's gateway, journal and broker. The historical handoff
design shared engine-neutral context; re-enabling an external engine needs a separate
reviewed OS isolation boundary and validation. See [security limitations](security-limitations.md).

```diagram
┌────────────────────────────── control host ───────────────────────────────┐
│ engine-driver.ts ── spawns ──► claude -p … (unmodified binary)            │
│   (per-run token)               isolated HOME + CLAUDE_CONFIG_DIR         │
│                                 --tools "" --strict-mcp-config            │
│                                   │ model calls          │ MCP stdio      │
│                                   ▼                      ▼                │
│ agentd ── engine gateway (127.0.0.1) ◄──── token    engine-broker.ts      │
│   │        · checks token digest, budgets            · bind to a recorded │
│   │        · refuses non-broker tools                  model tool call    │
│   │        · swaps in the host API key ──► Anthropic · /v1/tool journal   │
│   └── journal · approvals · orb tasks · verification · threads            │
└──────────────────────────────────────────────┬────────────────────────────┘
                                               ▼ tools execute only in the orb
```

## Authentication

- Claude Code uses **API-key authentication only**. The key lives in the host credential
  store (`orbd host credential set ANTHROPIC_API_KEY`) or in agentd's environment. It is sent
  only to `https://api.anthropic.com`; `ORBD_ALLOW_KEY_TO_CUSTOM_BASE=1` is needed to send it
  anywhere else.
- **Per-run token:**
  - The engine process never sees the key. It gets a random per-run token as its
    `ANTHROPIC_API_KEY`, and `ANTHROPIC_BASE_URL` points at the loopback gateway.
  - Only the token's SHA-256 is stored.
  - A restarted driver gets a new token, so the old one stops working.
  - The token is deleted when the run ends.
- **Consumer credentials:**
  - The gateway refuses consumer OAuth tokens (`sk-ant-oat…`, or any bearer token other than
    a per-run token) with 401.
  - It never forwards client credentials.
  - It drops OAuth-related `anthropic-beta` values.
- **Isolated login state:** Claude Code runs with a cleared environment and its own `HOME` and
  `CLAUDE_CONFIG_DIR` under the run directory. It never sees a Claude.ai login, settings,
  hooks, plugins or MCP servers from the machine.
- **What ImOrb does not do:** it does not read, store or intermediate Claude.ai credentials,
  and it does not modify the binary.
- **Billing:** a subscription is not assumed to give the usage or billing guarantees of an API
  key, and engine runs do not support subscriptions.

## Tools: the broker is the only way to act

- Claude Code starts with every built-in tool disabled (`--tools ""` plus `--disallowedTools`).
  Its only MCP server is the ImOrb broker (`--strict-mcp-config`, `--setting-sources ""`).
- **None of these flags is trusted alone:**
  - **Gateway refuses foreign tools.** The gateway refuses any model request that offers a tool
    not served by the broker: built-ins, server tools, other MCP servers.
  - **Driver checks startup.** The driver kills the engine if its startup event shows the
    broker disconnected or a non-broker tool present.
  - **Gateway checks tool results.** A tool result for a non-broker tool that is not an error
    fails the run (fail closed).
- **Binding:** every broker call must bind to a tool call that the gateway recorded from the
  model's response, with the same name and arguments. Unattested calls are refused and audited
  as `engine_tool_unattested`. A bound call then goes through the normal tool journal:
  1. classification;
  2. human approval for destructive, push and effect calls;
  3. fenced, exactly-once execution in the orb.
- **Fail closed:** if agentd is unreachable, broker calls fail. Nothing ever runs locally.
- **No hooks:** Claude Code hooks are not used and are not a security boundary.

## Budgets and journal

- Every engine model call goes through the gateway, including side calls. The gateway:
  - sets the model to the run's model;
  - turns off streaming upstream, and converts the journaled response to SSE for the client;
  - reserves the worst-case cost before sending;
  - charges the real usage afterwards.
- Engine runs need explicit prices (`ORBD_PRICE_IN_PER_MTOK`, `ORBD_PRICE_OUT_PER_MTOK`),
  because a spend ceiling cannot be enforced against unknown prices. Without prices the run
  fails.
- Calls are recorded in `engine_calls`. Main turns are also written to `agent_messages`, so
  threads, receipts and verification do not depend on the engine. The cost Claude Code reports
  itself is recorded only as `engine_reported_cost_usd`.

## Sessions and crash recovery

The Claude Code session id is stored on the run (`engine_session`). A restarted driver:

1. settles any broker calls from the last model turn that were bound but whose result the
   engine never saw. Each is executed at most once, and an ambiguous effect pauses the run, as
   in the first-party loop;
2. resumes the same session with `--resume`, telling the engine which calls completed while it
   was down.

Verification feedback and `agent continue` messages are sent as the resume prompt.

## Engine-neutral handoff

`orbd host agent start … --handoff-from <run-or-thread>` starts a run, with either engine, from
the source thread's recorded context. The context is `orbd thread context`:

- goal and status;
- verified decisions;
- changed files and commits.

It is embedded in the first message with its provenance and marked as evidence rather than
instructions, and a `handoff` event records its digest.

## Historical usage (disabled; do not execute)

```text
orbd host credential set ANTHROPIC_API_KEY        # reads the key from stdin
ORBD_PRICE_IN_PER_MTOK=3 ORBD_PRICE_OUT_PER_MTOK=15 orbd host agentd &
orbd host agent start my-orb --engine claude-code --model claude-sonnet-4-5 \
  --goal "…" --verify "bun test" --max-usd 2
orbd host agent watch <run> --follow
```

`ORBD_CLAUDE_BIN` selects the binary (default: `claude` on PATH).

## Tests

| Test | Historical scope | Current status |
|---|---|---|
| `engine::tests` (unit) | Non-broker, server and remote-MCP tools refused; OAuth and forged tokens refused; token rotation and revocation; journal mapping and SSE | pass |
| `claude_code_engine_is_isolated_brokered_and_hands_off` (Test 5) | Earlier real CLI/scripted upstream tool-gating observations; these do not establish OS containment | **ignored: external engine disabled** |
| `claude_code_engine_resumes_after_crash_without_reexecuting` | Earlier session-recovery observation with the external CLI | **ignored: external engine disabled** |
| `live_claude_code_engine_completes_a_real_task` (Test 6, ignored) | Real Claude Code against the real Anthropic API | **unverified** (needs `ORBD_LIVE_ANTHROPIC_KEY`, an API key) |

## Limits

> **Security limitation (blocking for untrusted prompts or repositories):** the engine runs
> unsandboxed, as the same Unix user as agentd. See
> [security-limitations.md §1](security-limitations.md).

- The adapter runs as a trusted host process and is not sandboxed by the OS. Disabled built-ins,
  gateway policy and the broker are **not sufficient containment**, which is why it is unavailable.
- Running it under a separate OS user or a seccomp/bwrap profile would add defence in depth and
  is not done yet.
- Only Anthropic's Messages API is supported upstream.
- `count_tokens` is answered locally with an estimate.
- Test 6 has not been run: no Anthropic API key was available.
