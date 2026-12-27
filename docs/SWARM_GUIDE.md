# Swarms: interactive multi-agent orchestration and CLI proposals

Recodeing supports two swarm workflows:

1. **Interactive Swarms (Dashboard & Mac App)**: Launch `/swarm <goal>` (or open **Swarms** in the left rail) to coordinate a dynamic Coordinator + cross-provider Worker roster (such as **Claude Opus 5.5 + Gemini 4 Neon**, including `claude-agent` and `gemini-agent`) with a public `@mention` board, optional isolated Git worktrees, live `--partial-messages` streaming, task-group tracking, a Capture verification timeline, an Inspector diff & **Verify & Merge** drawer, and a live Flow & Mentions Graph.
2. **CLI Swarm Proposals (`--swarm`)**: Run an isolated one-shot proposal pipeline where two investigators work in parallel, a builder edits a separate copy, and a reviewer checks the result before you inspect and apply.

## Part 1: Interactive Swarms UI (`/swarm`)

![Diagram of Recodeing v1.9 Interactive Multi-Agent Swarms (/swarm): Coordinator, public @mention board with reactive wakeups, parallel specialist workers in isolated git worktrees, and the Inspector Verify and Merge gate.](assets/interactive-swarms.svg)

### Launching a Swarm

- Click **Swarms** in the left navigation rail (or **Shift-click** to open Swarms split side-by-side next to chat), or type `/swarm <goal>` in chat.
- Inside the Swarms view, choose **Start Swarm…** to launch a Coordinator on a live goal, or click **Load Live Demo Swarm** to explore the board, graph, captures, and worktree inspector offline.
- Assets (`swarms.js` and `swarms.css`) lazy-load on demand (`ensureSwarmsLoaded()`), keeping initial dashboard load lean.

### The Five Views

| Tab | What it shows |
| --- | --- |
| **Overview** | Active status card, overall goal, grouped task checklists with progress counts, active worker strip, and visual **Captures** timeline. |
| **Canvas** | One live drawing that every member and every person draws on at once. See [Jam](#jam-one-canvas-for-agents-and-people). |
| **Board** | Chronological public feed of briefs, status posts, system notices, and `[DONE]` handoffs with `@mention` routing that wakes mentioned members automatically. |
| **Members** | Hex-crest roster cards showing each agent's role, model, workspace mode (`inherit`, `share`, `branch`), live tool activity, and controls to inspect, switch models, stop, or kill workers. |
| **Graph** | Two canvas views with a step-replay timeline scrubber. **Flow** is a dispatch chart: one lane per member, posts left to right, a line from each post to the members it mentions. **Mentions** shows pair mention counts. Flow shows as many lanes as fit and counts the rest as `+N more`. |

### Inspector Drawer: Diffs, Transcripts & Merging

Click any member card or graph node to open the slide-over **Inspector** drawer:
- Inspect the member's brief, turn transcripts, and live worktree status.
- View the bounded redacted **Git Diff** (`GET /api/swarms/{id}/members/{name}/diff`).
- Click **Merge Branch** (`POST /api/swarms/{id}/members/{name}/merge`) to commit uncommitted worktree edits and merge the worker branch cleanly back into your main workspace.
- **Kill** ends a member and removes its worktree. Its branch stays. When the worktree has work that is not on the branch, nothing is ended and the page asks first. Over HTTP, the `kill` action and `DELETE /api/swarms/{id}` answer with the code `unsaved_work`, and go on with `"discard_work": true` or `?discard_work=true`.
- A member that is to have a worktree (`share`, `branch`) and cannot get one is not added. In a project without a Git commit there are no worktrees, and its workers share the project folder.

### Coordinator Tool (`swarm`) & Limits

Live Swarm turns expose the built-in `swarm` loopback tool (`crates/recode-agent/src/swarm_tool.rs`) with actions `title`, `tasks`, `add`, `post`, `status`, `models`, `model`, `capture`, `wait`, `kill`, `canvas`, `draw` and `look`:
- Worker names are validated (`a-z`, `0-9`, `-`, `_`, max 24 chars, excluding `all` and `coordinator*`).
- Swarms persist to disk under `<data_dir>/swarms/` across restarts (`persistence_round_trip_resets_stuck_working_members`).
- Hard bounds (`swarm_runtime.rs`): max `32` swarms, `16` members per swarm, `500` board posts, `60` transcript turns per member, `48` captures, `30` reactive auto-wake hops, and a bounded 4 KiB stderr tail per child turn.
- An `@name` in a post wakes a member that is waiting or stopped. A member that finished with `[DONE]` is woken only when you, or the coordinator from its chat, name it.

### Jam: one canvas for agents and people

A swarm can have one live canvas. Several agents draw on it at the same time, you draw on it by hand, and other people join by a link. Everyone sees each change as it lands.

Ask for it in the goal, for example `/swarm three painters, one canvas: paint the Mona Lisa`. The coordinator opens the canvas and gives each worker a part and its layers. Then open **Swarms → Canvas**.

| Who | What they can do |
| --- | --- |
| An agent | `draw` up to 64 marks a call, `erase` its own marks, and `look`, which returns the picture as an image (`region` for a close-up). Each answer names what the others drew since its last call. |
| You | Draw, undo your lines, save a PNG, click a name to see only that painter's marks, make and close links, and pass on or drop what guests write. |
| A guest | Watch, and if you allowed it draw and write to you. |

**How it stays in order.** The server puts all changes in one order, so there is nothing to merge. A mark belongs to whoever drew it. An agent or a guest cannot change another's marks; you and the coordinator can erase any. Layers 0 (back) to 9 (front) decide what covers what, not who was first. What people draw by hand is on layer 9.

**A mark** is a path (`d`), an ellipse (`cx cy rx ry turn`) or a rectangle (`x y w h`), with `fill`, `stroke`, `width`, `opacity`, `blur`, `layer` and `id`. Drawing the same `id` again replaces the mark in place. The path text that was sent is never kept or passed on: the server reads the numbers and writes its own.

**Guests.** Under **Invite someone**, make a link. It is a [labs](STUDIO_AND_CLOUD.md#limits) feature, so labs must be on. **From another machine** opens a second listener that answers the canvas and nothing else: not the chat, the files, the dashboard or the agents. It closes with its last link. A guest's words never reach an agent by themselves; you press **Pass on to the agents**.

**The record.** Every change is a line in `<data_dir>/swarms/canvas/<swarm>.jsonl` (`recode-canvas@v1`), and lines are only added. Erasing adds a line. The canvas is rebuilt from it after a restart, and deleting the swarm deletes it.

**Limits:**

- Four agents work at a time, and the rest wait their turn. Start Recodeing with `RECODE_MAX_CONCURRENT_AGENTS=12` (up to 32) for more at once.
- Marks only: no text, images or gradients, so it is not a document or a code editor. The canvas is not a file in your project.
- 4,000 marks at once, 600 for each guest, canvases from 64 to 2,048 units a side, and 24 MiB of record. A full canvas refuses more and says so.
- `look` returns at most 640 pixels a side, drawn by Recodeing and not by a browser. Edges can differ from the page by a shade.
- The page plays marks out one after another so you can follow the hand. The server already has them all.
- Whoever has a link can use it for four hours, or until you close it. A guest's name is what they typed and proves nothing. The listener for other machines speaks plain HTTP on every network interface; on a network you do not trust, send the Tailscale address.
- What a guest draws is seen by agents that look. They cannot type text on the canvas, but they can draw letters, and a model may read them.
- The tests run real worker processes against a scripted model. How well a given model paints has not been measured.

---

## Part 2: Follow a CLI `--swarm` task

A CLI `--swarm` run turns a task into a **reviewable proposal**. Two investigators work in parallel, a builder changes a separate copy, and a reviewer examines the result. The original project is not changed by the swarm run itself.

![The original project creates a frozen base and a work copy. An optional check uses a third copy; applying is separate.](assets/copy-boundaries.svg)

## 1. Give the team a task

From the Recodeing checkout, build the binary and keep its absolute path in your shell. Then
move to the project you want to work on:

```sh
cargo build -p recode
RECODE_BIN="$PWD/target/debug/recode"
cd /path/to/your/project
"$RECODE_BIN" --provider openai --model YOUR_OPENAI_MODEL \
  --gate workspace --swarm -x "Fix the login bug"
```

Set the provider key in your environment first. A swarm cannot ask for approval, so it needs a
chosen permission mode: `--gate workspace` lets the builder change files in its copy without
asking. With no mode chosen, the run stops before any model request. The prompt and relevant project information are
sent to that provider. The model roles use file tools; they do not have a shell. The run reports
the private workspace and each phase as it progresses.

To follow the same flow without an account, use the [scripted demo](GETTING_STARTED.md#2-try-the-swarm-without-an-account).

## 2. Follow the work

| Stage | What happens | What to look for |
| --- | --- | --- |
| Investigation | Code and test scouts read the frozen copy in parallel. | Evidence, missing files, and uncertainty. |
| Build | The builder edits the work copy using those reports. | The changed paths and proposed diff. |
| Check, if requested | Your command runs in a separate copy with a required OS sandbox or a configured VM. | The exit and any failure or unknown outcome. |
| Review | A read-only reviewer examines the proposal. | Concrete concerns, including untested behavior. |
| Handoff | You inspect the retained files and decide what to do. | Conflicts, truncated or redacted diffs, and remaining risks. |

Add `--swarm-check "YOUR_TEST_COMMAND"` only when you want a check. It is not run automatically.
On Linux, native sandbox checks are refused when protected project or workspace paths are under
`/tmp` or `/dev/shm`; choose a supported location outside them or configure the VM. The sandbox
restricts writes and network, not reads. See the [check reference](REFERENCE.md#local-swarm).

For one additional round, add `--swarm-review-repair`. The builder considers the first review and
the reviewer looks again. A review is model output, not proof of correctness.

## 3. Inspect the retained workspace

The run prints a path such as `/path/to/swarm-workspace`. Use that actual path below:

```sh
"$RECODE_BIN" --swarm-inspect /path/to/swarm-workspace
```

Add `--swarm-inspect-json` to obtain the journal state and available preview as JSON for a script.

The workspace may contain `base/` (the frozen snapshot), `work/` (the proposal), a check copy,
a separate retained host-check input reference, a diff, `progress.jsonl`, and a content-free
`summary.json` for a completed run. The reference contains project files and uses additional disk
space; it is local evidence, not an authenticated receipt. The inspector
reads local records and reconstructs a bounded, redacted preview; it does not resume or replay
work. The records are editable local files, not authenticated evidence.

If you press Ctrl-C, the coordinator requests a stop and leaves the workspace. A phase that was
in flight can have an unknown outcome. Inspect the workspace and saved conversations before
continuing; no interrupted action is automatically retried.

## 4. Decide whether to apply

On Linux, from the **original project directory**, create a plan using the workspace path:

```sh
"$RECODE_BIN" --swarm-plan /path/to/swarm-workspace
```

Review the actual files as well as the displayed diff. A diff may be redacted or shortened.
The plan checks affected project files against the starting snapshot. A failed requested check,
an incomplete run, an existing application journal, or a conflict can prevent planning.

To also compare unchanged files that the swarm copied from the project, add
`--swarm-compare-context`. The report shows counts only; it does not cover files omitted from the
copy or later additions, and it does not stop an apply. Use `--swarm-context-json` with that flag
for a separate machine-readable report.

If you choose to proceed, stop other processes that might change the project and use the exact
plan ID printed by the preceding command:

```sh
"$RECODE_BIN" --swarm-apply /path/to/swarm-workspace --swarm-plan-id PLAN_ID
```

Add `--swarm-require-check-match` to refuse the apply unless a passed host check's retained input
still matches the reviewed plan. This policy does not run a check or authenticate its evidence;
VM checks and older runs without the retained input cannot satisfy it.

Add `--swarm-require-context-match` to also require a complete match for copied unchanged files.
It refuses unknown, incomplete, or empty comparisons. Files omitted from the copy and later
additions remain outside that check; it is not a whole-project or environment guarantee.

The ID binds the plan to its target and proposed changes. Application across multiple files is
not atomic; if it is interrupted, inspect the application journal and affected files before
acting again. You can instead inspect and apply the changes yourself. The [full handoff
reference](REFERENCE.md#review-and-apply-a-swarm-proposal) covers file and platform restrictions.

## Optional: local workers

`--local-workers` lets the model roles request small batches of read-only file operations. There
are two named workers, both on the same host, each using a filtered snapshot. A missing file in a
worker snapshot does not prove it is absent from the project. Workers can rank approximate filename
matches as part of a read batch. Results include individual status; unknown outcomes are not
automatically retried. [Explore example outcomes](explorer.html#workers), or see the
[worker reference](REFERENCE.md#local-worker-batch) for the commands and limits.

## Limits

Snapshots omit ignored, protected, credential-like, binary, oversized, symlinked, and hard-linked
content. Source files are opened relative to a directory handle without following links, and
bytes and permissions come from the same open file. Diff, check-copy, retained-file comparison,
handoff planning, existing-target reads, worker fingerprint reads, `list_files`, `read_file`,
`search_code` file reads and the reads from `patch` also use directory handles. Search traversal, handoff path
checks, later writes and other worker operations use separate operations that can race. The opened
root can still have ancestor links; mount changes, renames, concurrent writes and special-file
replacement during opening are not prevented. Snapshots are not operating-system sandboxes, and
concurrent filesystem changes can race the snapshot or handoff. Tests run only when
requested; a prior check may not cover later edits. A reviewer can
miss issues, and redaction cannot recognize every secret. [Safety and boundaries](SAFETY.md) and
the [CLI reference](REFERENCE.md#limits) give the full context.
