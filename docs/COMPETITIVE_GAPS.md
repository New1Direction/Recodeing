# Competitive roadmap

Recodeing is an early coding assistant with a workspace runtime. It is not yet at
feature parity with Amp or Reason, and it has not been shown to outperform either product. This
page records a practical starting point for closing the gap; it is not an exhaustive inventory.
The [product direction](PRODUCT_DIRECTION.md) sets the intended everyday experience for beginners
and developers and a proposed way to compare outcomes, not just feature lists.

## What the comparison shows

The links below describe the products as reviewed on 14 November 2026. Their features can change.

| Area | Published reference | Recodeing today |
| --- | --- | --- |
| Model connections | [Amp's model documentation](https://ampcode.com/docs/models-and-subagents) describes its available models and modes. | The CLI has Anthropic, OpenAI Responses, local OpenAI-compatible chat and OpenRouter choices. The chat adapter is buffered and supports text and function calls; it has only scripted local HTTP tests, not live-provider verification. It is not a complete provider or model compatibility matrix. |
| Delegated work | [Amp's tools and subagents](https://ampcode.com/docs/tools) describe focused agents with separate context. | An ordinary conversation can opt into read-only helpers or separate editable-copy proposals, including parallel batches with exact-path overlap and bounded content comparisons, all with separate contexts and a shared request budget. Editable proposals include each helper's request and provider-reported token counts, and separate content and Unix permission-bit source comparisons. Single helpers can run in the background. Proposals require review and application. |
| Multi-file edits | [Amp's tools](https://ampcode.com/docs/tools) describe file editing as part of its agent workflow. | The normal agent and swarm builder can preview and make up to 32 exact, nonoverlapping replacements across up to eight existing files. A person can also inspect paged previews directly without a model. A review ID binds inputs, contents, metadata and redacted rendering; it is not authentication or proof of review. Application is not a cross-file transaction and does not support unified patches, creation, or deletion. |
| Asking for input | [Amp's tools](https://ampcode.com/docs/tools) include an interactive choice tool. | The normal agent can ask a bounded multiple-choice question in a terminal or live JSON; a dismissed question ends the turn so your next message answers it, a lost answer stops the turn, and in a one-shot run with nobody to ask the agent is told to decide, say what it chose, and continue. Live JSON also supports one-call gate approvals; swarm roles cannot ask questions. |
| Scripted use | [Amp execute mode](https://ampcode.com/docs/cli/execute-mode) documents one-shot use and streaming integrations. | Bounded text batches and live sessions with queued messages, mid-turn steering, unsend, cut and shutdown after the current turn produce completed-message `recode-line@v1` JSON, including per-request usage and known context-window meters. Content-free notices report response activity when available; live token deltas and other controls are not wired. Local swarm inspection and reviewed handoffs also have JSON output. |
| User interface and editors | [Amp's documentation](https://ampcode.com/docs) describes browser and editor workflows. | A loopback-only dashboard and Mac app show live normal-agent sessions (with questions, approvals, inline/code-block copy, and event receipts) alongside an interactive Multi-Agent Swarms view (public `@mention` board, isolated worker worktrees, diff/merge inspector, capture timeline, and live graph), saved sessions, Bots, and Pressings. VS Code and Neovim launchers provide a scripted demo and open the dashboard or a guarded terminal, and VS Code can offer a selected excerpt for review before sending. A deployed IDE extension is not yet published. |
| Conversation continuity | [Amp's documentation](https://ampcode.com/docs) describes finding and referencing earlier threads. | A person can carry a bounded text snapshot into a new conversation or swarm, or review and apply a written or model-drafted summary to a saved conversation. Bounded multi-request drafts cover larger contexts. An opted-in normal agent can search project-local previews and, with separate permission, read bounded pages. Automatic compaction, generated handoff summaries, and swarm-role history access are not wired. |
| Long-running work | [Amp's introduction](https://ampcode.com/docs) and [Reason Agent](https://github.com/reason-machines/reason-agent) describe managed sessions and remote access. | Recodeing has durable goals and workspaces on a configured host. The goal workflow does not dispatch its steps to the optional remote runner. |
| Evidence for changes | [Reason Agent](https://github.com/reason-machines/reason-agent) describes pull requests with supporting evidence. | Local swarms provide a bounded diff, optional check, reviewer report, and a plan with a content-bound ID. Optional apply policies require a fresh match to the host-check input and/or copied unchanged target context. The comparisons are bounded and unauthenticated and do not prove test coverage or whole-project equality. |
| Agent-to-agent communication | [Reason Network](https://github.com/reason-machines/reason-network) describes peer-to-peer communication for agents. | The local worker batch uses filtered copies on one machine. It is not a peer network and does not provide end-to-end encrypted agent messaging. |
| Integrations and customization | [Amp's documentation](https://ampcode.com/docs) lists skills, plugins, MCP, and apps. | The CLI can list and inspect project skills, select them by path or opt in to bounded project discovery, and use personal MCP servers or project servers with scoped trust and individual approval. Default or personal skill discovery, OAuth login, and other pieces are not wired. See [names and status](NAMES.md). |
| Measured quality | [Reason's benchmark repository](https://github.com/reason-machines/benchmark) publishes a benchmark harness and methodology. | Recodeing has small local evaluation fixtures and an offline comparison report for manually prepared runs, but no comparable independent benchmark result. Mock runs establish plumbing, not model quality. |

The Rust agent now offers an optional observer for accepted user messages, model request attempts,
and completed, checked assistant messages and tool results with their call IDs and elapsed times.
The CLI uses these observations for JSON output and can report content-free response activity.
**Limits:** Response content is buffered before checked-message observation; there are no live
token deltas or complete turn lifecycle events. Observers may receive model thinking and tool data and must handle them
carefully. The existing redaction policy detects common credential patterns, not every secret.
Queued JSON input uses a byte-bounded asynchronous line reader that keeps partial lines across
cancelled reads and waits for EOF. A separate live mode supports queued messages and `cut`; its stdin
reader can remain blocked in a detached thread until the process exits.

The MCP library binds project-server approval to the full configured definition, including
environment references and tool filters. Changing one requires approval again. It does not bind
the contents of a server program, files it reads or inherited environment values. The CLI can
start explicitly selected personal or approved project servers.

The public Reason Agent repository documents the product and results; it is not the product's
source code. A product's own description is evidence of its stated features, not independent proof
of its quality or security.

## Milestones

1. **Reliable review and handoff.** Keep proposal IDs bound to the files being applied; make the
   results understandable to people and scripts. Next, strengthen check provenance and independent
   verification, report unknown outcomes honestly, and test interrupted and changed-workspace cases.
2. **Scriptable agent runs.** Add more live controls and live token deltas to `recode-line@v1`.
   Small Python examples consume a completed stream, drive one session, or offer a basic live
   console for steering and questions, but no
   third-party client compatibility has been established. A JSON plan alone is not a streaming
   agent API.
3. **General-purpose delegation.** Build on the opt-in read-only helper batch with safely bounded
   editable and background helpers, explicit permissions, shared budgets, cancellation, and
   attributable results. Test concurrent calls, partial failures, and hostile project content.
4. **Durable execution.** Exercise complete durable goals on a disposable Docker host, including
   supervisor restart, provider errors, budget exhaustion, and recovery. Only add remote
   dispatch after defining authentication, permissions, replay handling, and failure semantics.
5. **Integrations people can control.** Expand selected skills and approved MCP servers with clear
   trust boundaries. Add other integrations with the same explicit
   permission and secret-handling rules.
6. **Repeatable measurement.** Run representative, independently scored coding tasks against
   the same baselines; retain versions, costs, failures, and outcomes. Publish methodology and
   uncertainty before making performance claims.
7. **Usable surfaces.** Build on the local dashboard and editor launchers with in-editor context,
   inline review, swarm visibility, and carefully scoped remote control. Make task state and
   evidence visible without turning reports into automatic approval.

Each milestone needs working code, failure-path tests, documentation, and a clear account of
what has not been tested. The order may change as evidence or user needs change.

## Limits

This roadmap is not a complete feature inventory or proof of parity. Snapshots and containers
have different security properties; neither is a blanket
security guarantee. Model output and external content remain untrusted. A passing check, hash, or
model review cannot prove a change is correct. Remote access and externally visible publishing
need their own authorization and threat model.
