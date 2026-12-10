# Background helpers

Phase 4 of making Recodeing measurably better than Claude Code on the same model.

## Why

Recodeing's helpers (a read-only investigation, or an edit proposal made in a copy of the
project) stop the main agent's turn until they finish. Claude Code's agent can start a sub-agent
in the background and keep working. Letting Recodeing's agent do the same should cut wall time on
tasks where it uses helpers, without costing pass rate. No number backs that yet; this design
includes how to get one.

## Decisions

The owner chose these on Dec 10:

- **A helper finishes within its turn.** It never outlives the reply that started it, and it never
  starts a turn by itself.
- **Both helper kinds can run in the background:** investigations and edit proposals.

## Approaches considered

1. **Within the turn, results delivered automatically (chosen).** Recodeing hands over each report
   at the next safe point. It waits for helpers that are still running before the turn can end.
2. **Outlive the turn, like Claude Code.** A report would start a new turn by itself. That needs
   agent-started turns in every front end, a rule for one-shot runs, and spending while nobody
   watches.
3. **The agent collects results with a wait tool.** The agent can forget, and Recodeing would have
   to decide what happens to reports nobody collected.

## Goals

- The agent can start a helper and keep working.
- Every report reaches the agent before the turn ends, or the turn says which one did not and why.
- Nothing a helper does continues after the turn returns: no requests, no spending, no temporary
  copies left behind (except after a crash, as today).
- Same limits as today: the same model, the shared request budget, at most three helper attempts
  per turn, the same report bounds and citation check.

## Non-goals

- No new helper kinds. `search_subagent` and the batch tools (`delegate_investigations`,
  `delegate_edits`) stay as they are; the batch tools already run their helpers at the same time.
- No change to the gate, the booth, redaction or which helpers are on by default.
- No new commands in the front ends.

## Design

### What the agent sees

`delegate_investigation` and `delegate_edit` get an optional `background` field (default false).
When it is false, nothing changes.

When it is true, the call does everything it does today up to the point the helper would start:
- input checks,
- the gate decision and any approval,
- admitting the attempt against the limit of three,
- the snapshot or copy.

Any refusal there is returned as today. Once the helper starts, the call returns at once:

> Started background helper bg1 (investigation). Its report will be added to this conversation
> when it finishes, before this turn ends. Keep working; do not repeat its task.

Ids are `bg1`, `bg2` and so on within a turn.

### Running

Each background helper runs as its own task that owns everything it needs:
- the helper agent,
- its snapshot or copy,
- its share of the request budget,
- a cancel token that is a child of the turn's.

So the main agent's turn is free to continue. Everything inside the helper is the same code as
the blocking path: same prompt, report bounds, citation check, verification retries and
proposal comparison.

An edit proposal compares its changed paths with the real files when it finishes. A file the main
agent changed in the meantime shows up as different, as today.

### Delivery: the guarantee

Recodeing delivers steering messages at two points: after a batch of tool results, and when the
model ends its reply. At both points it also adds the report of every helper that has finished, in
the order they finished, as a harness message. That message carries the same "untrusted; verify
its claims" framing and the same text the blocking tool result would have had, headed with the
helper's id and task.

If the model ends its reply while helpers are still running, Recodeing waits for the next one to
finish, adds its report, and asks the model again. While it waits, it shows the notice "waiting
for background helper bg1". So a turn ends normally only when no helper is running and every
report was delivered.

### Failure, stop and limits

- **A helper error** is handled the way the blocking path handles it. A failed citation check
  becomes an error report. An error that stops the turn today ("the helper did not finish") stops
  it at the next delivery point.
- **Cancelling the turn** cancels every running helper. Recodeing waits for them to remove their
  copies before the turn returns.
- **Any other early end** (the request limit, an error) cancels and awaits helpers the same way,
  with one notice naming each helper whose report was not delivered.
- **A per-turn request cap reached at the end** works the same way: the turn ends, and the
  running helpers are cancelled with that notice.

### Storage and resume

- The tool call is saved with its "started" output, and each report as a saved harness message.
- If the process dies while a helper runs, that helper is lost. Its copy may remain, as today, and
  a resumed conversation shows that the helper started but has no report.

### Front ends

The terminal, the TUI, the app and one-shot runs show three notices: "background helper bg1
started (investigation)", "… finished", and "waiting for …". Background helpers are offered only
where helpers are already on (`--delegate-readonly`, `--delegate-edit`, and the app modes that
turn them on), and only with `--delegate-background`. That flag stays off by default until a
measured run shows it helps; see the next section.

### Settled after the builder check

A fresh reviewer read this design as a builder would and asked six questions. These are the
builder's calls, made on Dec 10:

- **A report is a message of its own kind (helper report), not a harness message.**
  - Compaction keeps every harness message word for word, and refuses to run once eight have
    piled up. So reports filed as harness messages would quietly stop compaction.
  - A helper report is treated like tool results: it can be summarized, the app's history shows
    it, and trace exports include it.
  - Its text names the helper's id and the call that started it. No new metadata field: nothing
    would read one, since relinking after a crash is a limit.
- **The person sees the report as they do today.** Front ends get a new observation carrying the
  helper's output, and show it the way they show a helper's tool result now, including an edit
  proposal's diff. "Finished" is shown when the report is delivered, not the instant the helper
  stops.
- **Background helpers are refused when a spend ceiling is set.** The call says so, and the
  blocking helper still works.
  - The reason: when the worst case of the requests already in flight would pass the ceiling,
    the budget refuses a new request rather than waiting for them. So a helper's request could get
    the main agent's request refused and end the turn.
  - The external CLI worker is already refused this way.
  - The eval sets no spend ceiling, so measuring is not affected.
- **A report that can't be delivered is replaced by a saved note.** On any early end (cancel,
  limit, error), each undelivered helper gets a helper-report message saying it was stopped and
  why, so the model knows on its next turn. The "started" text promises a report "when it
  finishes" and says the helper is stopped if the turn ends first. After a crash nothing is saved;
  that is a limit.
- **When the person closes a question without answering,** Recodeing waits for running helpers,
  saves their reports and ends the turn without asking the model again. The rule that the model
  never chooses for the person still holds, and the next turn's request includes the reports.
- **Order at the end of a reply:** wait for helpers first, then verify-before-done and Second Ear.
  `eval/run_matrix.py` gets a way to pass the helper flags.

## Measuring it

1. **Free tests** use the mock provider, with no spending. They prove:
   - delivery order;
   - waiting before the end;
   - cancellation;
   - the request-limit notice;
   - that nothing runs after the turn returns;
   - that edit proposals compare with files the main agent changed.
2. **A paid paired run on the hard suite**, on the same model:
   - Both arms run with helpers on. They differ only by `--delegate-background`.
   - Measures: pass rate, failed edit %, truncation %, tokens per task and wall time, each with
     paired 95% CIs from `eval/stats_v2.py`. Also how often the model started a background
     helper.
   - If the model rarely starts one, the run gives no verdict, and the default stays off.
   - The cost estimate comes first and waits for the owner's OK.
3. If the run shows background wins on wall time with pass rate inside the non-inferiority
   margin, a separate change turns it on by default.

## Limits

- A helper's report can arrive several of the agent's steps after it started. The agent may have
  done the same work by then. The tool result asks it not to.
- Waiting at the end of the reply listens for helpers and for cancellation, not for new steering
  messages. A message typed while Recodeing waits is delivered at the next point, as today.
- Up to three helpers per turn, background or not.
- Helpers share the request budget with the main agent, so a busy helper can use up requests the
  main agent wanted.
- Not available under a spend ceiling (see above).
- A conversation that holds a helper report can't be opened by an older Recodeing, which doesn't
  know that message kind.

## Left to the builder

- Internal names.
- How `run_helper` and `run_editor` stop borrowing the agent, so a helper can own its inputs.
- The exact notice and report wording, kept to the meaning above.
