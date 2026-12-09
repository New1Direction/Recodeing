# Unplugged

`recode --unplugged` gives the model almost nothing to follow and keeps every limit around it.

The idea comes from [Freehand](https://github.com/microsoft/FreeHand) (Microsoft Research,
arXiv 2612.02442): a frontier model does better with a shell, its own memory and a meter than with
a long prompt, a rack of tools and compaction at a fixed threshold. Freehand has no sandbox. In
Recodeing the booth, the gate, the spend ceiling, redaction and the append-only take stay exactly
as they are. The harness makes fewer decisions and keeps all of its guarantees.

```sh
recode --unplugged --full-auto -p "make the failing tests pass"
```

Set a spend ceiling first (`"limits": {"max_cost_micro_usd": 5000000}` in
`~/.config/recode/settings.json` for $5). The model sees it on the meter.

## Where you see it

Unplugged mode removes checks you otherwise get, so every front end that offers it says when it is on:

- **Terminal UI:** `unplugged` next to the gate on the prompt box, in the accent colour and kept on
  screen like the gate; a line on the welcome card; and each meter line in the conversation
  (`meter step 3 · context …`).
- **`recode -p`:** the summary line ends `; unplugged`, and each meter line goes to stderr. With
  `--stream-json` each meter line is a `notice` whose text starts `[meter]`.
- **Dashboard and Mac app:** turn it on under Permissions, **Unplugged** (it restarts the chat with
  `--unplugged`). While it is on, the permission pill says `· Unplugged`, an Unplugged chip sits
  next to the effort pill, and the latest meter line shows above the message box. It stays there
  after the turn ends, and goes when you start, resume, fork or switch to another conversation, or
  turn Unplugged off. Every meter line is also in the chat's activity.

## What changes

| | Default | Unplugged |
| --- | --- | --- |
| System prompt | How to work: read before editing, batch reads, preview then apply | About 250 words that describe the runtime and set no rules |
| Built-in tools | Up to 24 (files, search, patch, helpers, notes, recall, ...) | `execute_command` only. MCP servers you select are still offered |
| Context | Bounce at a threshold, if turned on | The model edits its own context file (a **comp**). A bounce runs only as a last resort at 95% of the window |
| After each step | Nothing | One meter line: step, context size, tokens (cached share), cost against the ceiling, elapsed time |
| Effort | Lowered to `low` after routine steps | Left where the model and the person set it |
| Requests per turn | 20 (more with `--max-requests`) | 400 (more with `--max-requests`). The spend ceiling is the stop that matters |

## What stays

- **The booth.** Commands run in the operating-system sandbox you chose, with the network you
  chose. The prompt describes it in one sentence built from the booth's real settings.
- **The gate.** Every command goes through it. In `ask` mode you approve each one.
- **The spend ceiling and run budget.** Unchanged, and now visible to the model on the meter.
- **Redaction.** Tool output is redacted before the model sees it. An edit that puts
  credential-like text into the context is refused.
- **The take.** Stored messages are never edited (AGENTS.md rule 8). See below.

## The context file (comp)

Before each request Recodeing writes the context it is about to send to
`$TMPDIR/recode-comp-*/context.json` (owner-only folder and file, removed when the run ends). The
prompt names the path. The model can edit the file with any command. If the file changed when a
step ends, Recodeing checks the edit and, if it is valid, the edited context is what the next
request sends.

The file is `recode-context@v1`:

```json
{
  "format": "recode-context@v1",
  "rules": "...",
  "items": [
    { "id": "msg_...", "role": "user", "pinned": true, "text": "Fix the build" },
    { "id": "msg_...", "role": "assistant", "blocks": [
        { "type": "text", "text": "Looking." },
        { "type": "tool_call", "id": "c1", "name": "execute_command", "input": { "command": "cargo build" } } ] },
    { "id": "msg_...", "role": "tool_results", "blocks": [
        { "type": "tool_result", "call_id": "c1", "is_error": false, "parts": [ { "type": "text", "text": "..." } ] },
        { "type": "text", "text": "[meter] step 1 · ..." } ] }
  ]
}
```

An edit may:

- delete any item that is not pinned;
- shorten or rewrite text in assistant items, tool results and summaries, including a tool call's input;
- delete blocks inside those items.

An edit may not, and is refused with the reason on the next meter line:

- delete a pinned item: your messages, steering, project guidance, harness and pedal text. Changes
  to a pinned item's text are ignored and the meter says so;
- add items, add blocks, add tool calls or rename them, or move items;
- leave a tool call without its result, or a result without its call, or two assistant items next
  to each other;
- change a result's `is_error`, or invent a `kept` block (`kept` stands for an image, a document
  or provider data, which can only be kept or deleted);
- add text that looks like a credential.

An edited assistant message loses the provider's own copy of it, so its reasoning is not sent
again. Unchanged messages keep theirs.

**How it is stored.** An adopted edit is stored like a bounce: a marker message
(`[Recodeing comp] ...`), a bounce point, then copies of the messages the context now holds, with
new ids, in one transaction (`Store::reframe_context`). Everything stored before stays, so the full
record, including what the model cut, is still in the take, in exports and in the Trace Vault.

**If the provider refuses the edited context.** A request built from an edit that fails with
`invalid_request` did no work at the provider, so Recodeing puts back the context from before the
edit, with a marker that quotes the refusal, and sends once more. This happens at most once per
edit. Any other failure stops the turn as usual.

## Limits

- **Anything that can write the file can edit the context.** That includes a script the model runs
  from the project. It can delete or rewrite tool results and the model's own earlier words. It
  cannot change, remove or add your messages or guidance, and it cannot add tool calls. Tool output
  was already untrusted data; this makes the model's own earlier replies untrusted in the same way.
- **The file is only read between steps.** An edit is noticed when a step ends, checked against
  what was written before that step, and refused if the context changed meanwhile (for example, by
  the last-resort bounce).
- **Storage grows with each edit.** Every adopted edit stores a full copy of the context. Copies are
  not indexed for search.
- **A VM booth gets no file.** With `--booth vm` commands cannot see the temp folder, so no file is
  offered and the meter says so once.
- **One tool means no dedicated edit or search tools.** The model edits files with shell commands.
  The read-before-edit check, patch review IDs and per-file guarded-path checks of the file tools do
  not apply. The gate's command guard and the booth still do.
- **Background jobs are not wired.** A command ends when it finishes or reaches its timeout (at most
  30 minutes). Freehand lets the model detach jobs; Recodeing's process runner does not yet.
- **Weaker models may do worse.** Freehand's own results show the order reversing for smaller
  models. Use unplugged mode with frontier models and compare on your own tasks.
- **Not wired in every front end yet.** The command line, the terminal UI, the dashboard and the Mac
  app offer it. ACP, swarms and worktree tasks do not.
- **Claude Code and the Gemini CLI.** Both connections run another agent's CLI. The unplugged
  prompt replaces that CLI's own prompt, and its built-in tools stay off. Both keep the CLI running
  between requests; after an adopted edit the CLI is started again and sent the edited context, so
  each edit costs a restart. A dashboard started with `--mock` has no live chat to restart, so its
  switches, Unplugged included, do not reach the scripted chat.
- **Not yet measured.** No benchmark run compares unplugged mode with the default or with
  Freehand. [`bench/terminal-bench`](../bench/terminal-bench/README.md) runs the comparison with the
  default on Terminal-Bench, with the decision rule written down before any paid run; a Freehand
  arm is not wired up yet.
