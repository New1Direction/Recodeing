# Amp behavior research (public sources only)

Date: 2026-10-14. Scope: how Amp (ampcode.com) behaves in agent execution and steering, orbs and
runners, Puck, threads, the Changes view, GitHub PR follow-up, portals and desktop, and
proof-driven end-to-end verification. The goal is to tell ImOrb what to build.

Method: public pages fetched anonymously with a fetch tool. No login, no authenticated pages,
no decompilation, no traffic interception. The fetch tool converts each page to markdown and
extracts passages with a small model, so a quote may differ slightly in punctuation from the
live page. Check a quote against the page before citing it outside this repo. Where a page
says nothing about a topic, this document says so and does not fill the gap.

## 1. Sources

| URL | Fetched | Date |
|---|---|---|
| https://ampcode.com/docs/orbs | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/getting-started | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/customizing | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/shipping | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/portals | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/desktop | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/agent-to-agent | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/automations | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/event-driven | yes | 2026-10-14 |
| https://ampcode.com/docs/orbs/files-and-attachments | yes | 2026-10-14 |
| https://ampcode.com/docs/puck | yes | 2026-10-14 |
| https://ampcode.com/docs/threads | yes | 2026-10-14 |
| https://ampcode.com/docs/github | yes | 2026-10-14 |
| https://ampcode.com/docs/cli/runners | yes | 2026-10-14 |
| https://ampcode.com/docs/macos-and-ios/runner | yes | 2026-10-14 |
| https://ampcode.com/docs/cli/streaming-json | yes | 2026-10-14 |
| https://ampcode.com/docs/cli/remote-control | yes | 2026-10-14 |
| https://ampcode.com/docs/customize/agents-md | yes | 2026-10-14 |
| https://ampcode.com/docs/customize/skills | yes | 2026-10-14 |
| https://ampcode.com/docs/the-dial | yes | 2026-10-14 |
| https://ampcode.com/docs/models-and-subagents | yes | 2026-10-14 |
| https://ampcode.com/docs/prompting | yes | 2026-10-14 |
| https://ampcode.com/docs/designing-ui | yes | 2026-10-14 |
| https://ampcode.com/docs/tools | yes | 2026-10-14 |
| https://ampcode.com/notes/what-i-want-to-tell-you-about-orbs | yes (Thorsten Ball, 2026-08-04) | 2026-10-14 |
| https://ampcode.com/chronicle | yes (index; entries followed below) | 2026-10-14 |
| https://ampcode.com/news/github-listeners ("You've Got Comments", 2026-10-12) | yes | 2026-10-14 |
| https://ampcode.com/news/intelligently-ordered-diffs (2026-09-01) | yes | 2026-10-14 |
| https://ampcode.com/news/first-things-first-faster (2026-10-12) | yes | 2026-10-14 |
| https://ampcode.com/news/fable-5.1 (2026-09-01) | yes | 2026-10-14 |
| https://ampcode.com/news/steer-dont-queue (2026-09-08) | yes | 2026-10-14 |
| https://ampcode.com/news/desktop (2026-09-04) | yes | 2026-10-14 |
| https://ampcode.com/news/portals (2026-08-06) | yes | 2026-10-14 |
| https://ampcode.com/news/event-driven-orbs (2026-07-23) | yes | 2026-10-14 |
| https://ampcode.com/notes/orbs-explained (Thorsten Ball, 2026-08-25) | yes | 2026-10-14 |
| https://ampcode.com/notes/feedback-loopable (Lewis Metcalf, 2026-02-05) | yes | 2026-10-14 |
| https://ampcode.com/time-capsules/6 ("How Thorsten Ball Uses Amp", 2026-10-13) | yes | 2026-10-14 |
| https://ampcode.com/time-capsules/3 ("Iterating With Agents in Orbs Using Portals") | yes | 2026-10-14 |
| X posts by @thorstenball (2026-08-06, 2026-09-11, 2026-09-23) | no; text supplied by the requester and quoted as given. Videos not viewed | 2026-10-14 |

No requested page failed to load.

Three X posts by @thorstenball (2026-08-06, 2026-09-11, 2026-09-23) were read through X's
public embed endpoint (`cdn.syndication.twimg.com/tweet-result`). This endpoint needs no
login; x.com itself returned HTTP 402 to automated fetches. The posts' videos were not viewed.

## 2. Areas

### 2.1 Agent execution and steering (queued and steering messages, modes)

Observed (documented):
- Steering is the default. "any message you send is steered: it is sent after the current step" (https://ampcode.com/docs/threads)
- Queueing is opt-in. "Press ⌘+Enter or Ctrl+Enter to instead queue the message until the agent completely finishes" (https://ampcode.com/docs/threads)
- Interrupting: "Press Esc Esc to forcibly stop the agent and send your message immediately" (https://ampcode.com/docs/prompting); a queued message can be promoted with "Press Enter Enter on a queued message to steer it sooner." (same URL)
- Why steering is the default: "the agent acts on your feedback sooner and doesn't waste time on unnecessary verification steps." Built-in actions are exempt: "`Ship`, `Review`, and other builtin actions still queue" (https://ampcode.com/news/steer-dont-queue)
- Streaming JSON input supports steering. "Set the top-level `steer` field to `true`"; "a final `result` message contains the result and run statistics." The format "tries to be compatible with Claude Code's format as much as possible." (https://ampcode.com/docs/cli/streaming-json)
- Modes are fixed per thread. "A thread keeps the mode you chose when you sent its first message." "You cannot change the mode later in that thread." "Amp chooses the model, reasoning effort, system prompt, tools, and oracle for each mode." (https://ampcode.com/docs/the-dial)
- Subagents: "Task carries out delegated coding and verification work end to end and reports back." They "work in isolation, so they can't communicate with each other, you can't guide them mid-task" (https://ampcode.com/docs/models-and-subagents)
- No approval prompts by default. "By default, Amp does not ask for approval before running tools." (https://ampcode.com/docs/tools)
- Guidance files: "Amp looks in `AGENTS.md` files for guidance on codebase structure, build/test commands, and conventions." (https://ampcode.com/docs/customize/agents-md). Skills load lazily: "Amp loads the rest of `SKILL.md` only when the skill is invoked." (https://ampcode.com/docs/customize/skills)

Inferred (not documented):
- A steered message is probably injected between tool calls, so the agent sees it before its next model call. The docs say "after the current step" and do not define a step.
- The pages do not say whether a steered message can cancel an in-flight tool call. Only Esc Esc is documented as a forced stop.

### 2.2 Orbs and runners

Observed (documented):
- "Orbs are remote machines where Amp agents work without using your computer." "Every orb thread gets a fresh, isolated environment with your code, plugins, development tools." (https://ampcode.com/docs/orbs)
- When an orb sleeps and wakes: "Once the agent is idle, the orb will go to sleep." "we've had orbs asleep for weeks and then came back to them." (https://ampcode.com/notes/orbs-explained); "When you send another prompt, the orb wakes up with your conversation, files, and services still in place." (https://ampcode.com/docs/orbs)
- Snapshots: "later threads in the project reuse a snapshot and start faster." (https://ampcode.com/docs/orbs/getting-started)
- Hooks: "Keep setup fast and idempotent." "Amp waits for `.agents/resume` for up to 10 seconds before the agent continues." Services are declared in `.amp/services.yaml`. (https://ampcode.com/docs/orbs/customizing)
- Runners: "A runner runs on a machine you already have." "Every thread you create on it shares that one machine." "Threads in Claude Code mode run the `claude` program on the runner's machine." (https://ampcode.com/docs/cli/runners)
- Runner risks: "Threads from other members run on your machine as the operating-system user that started the runner." "Threads can work in the same directory at the same time and overwrite each other's changes." (https://ampcode.com/docs/cli/runners)
- Worktrees: "Uncommitted changes stay in the original checkout." "A worktree with uncommitted or untracked changes is kept, and the toast tells you why." (https://ampcode.com/docs/cli/runners)
- Mac runner: "Your Mac can run threads only while it is awake." "Commands and file edits wait for the runner, and the thread shows that it is waiting." (https://ampcode.com/docs/macos-and-ios/runner)
- "Portals are not available on runners." (https://ampcode.com/docs/threads)

Inferred (not documented):
- A runner thread probably has none of an orb's isolation. The docs describe a shared OS user and a shared directory, and they do not mention a sandbox.

### 2.3 Puck coordination

Observed (documented):
- "Puck can split a request across several agents and gather their reports." "Puck can keep track of the agents it starts, send them more instructions, and bring their results back to you." (https://ampcode.com/docs/puck)
- "Ask Puck to ship a thread and it sends the `ship` prompt: the same text as that thread's Ship button." (https://ampcode.com/docs/puck)
- "Puck can find previous conversations, check active threads, archive completed work" (https://ampcode.com/docs/puck)
- Chronicle: "Puck is your new meta-agent, your Amp helper"; "You can now use Puck in other agents via MCP" (https://ampcode.com/chronicle)
- Agent-to-agent: "The new thread gets its own conversation, context window, working copy, and orb." "A message does not transfer files or commits by itself." "Ask each one to report its result with a screenshot, then summarize all four results here." (https://ampcode.com/docs/orbs/agent-to-agent)
- In practice, from the transcript: "it calls create thread, then it calls wait for threads." (https://ampcode.com/time-capsules/6)

Inferred (not documented):
- Puck appears to have no executor of its own. It acts through thread tools (create, message, read, ship). The docs do not describe its internals.

### 2.4 Searchable threads

Observed (documented):
- "Ask the agent to find threads by keyword, file, author, label, or date" (https://ampcode.com/docs/threads)
- "The filters live in the URL, so `/feed?time=7d&q=label:bug` is a link you can bookmark or share." (https://ampcode.com/docs/threads)
- "Paste a thread URL or type `@T-…` in a prompt and the agent reads that thread" (https://ampcode.com/docs/threads)
- "Archive removes the thread from your active lists." "The URL still works and the agent can still reference it." (https://ampcode.com/docs/threads)
- "When a thread gets long, ask the agent to "Handoff and …"" (https://ampcode.com/docs/threads)

Inferred (not documented):
- The pages do not say whether search ranks results by relevance or by recency.

### 2.5 Changes view and file ordering

Observed (documented):
- "Changes lists committed and uncommitted changes." "Review walks through the diff, and Sync pulls the orb's branch to your machine." (https://ampcode.com/docs/threads)
- "The Changes pane orders files intelligently: Amp reads the diff, moves the files that best explain the change to the top" and "mutes less important files such as generated code." (https://ampcode.com/docs/threads)
- Stable while working: "Amp keeps that order while the agent works" and "computes an updated order when the turn finishes." "If the new order would rearrange files, a blue dot appears on the file order button." (https://ampcode.com/docs/threads)
- Limit: "Intelligent ordering is unavailable when a diff contains more than 500 files"; "files are then listed alphabetically." (https://ampcode.com/docs/threads)
- "Less relevant files, such as tests, fixtures, and generated code, will be shown in muted colors below the important ones." "The first challenge in code review is figuring out which files to read first." (https://ampcode.com/news/intelligently-ordered-diffs)
- Restack: "Restacking rewrites local commit history while keeping the final file contents the same." "It does not push your changes." (https://ampcode.com/docs/orbs/shipping)

Inferred (not documented):
- Ordering is done by a model ("reads the diff"). The criteria and the model are not published.

### 2.6 GitHub PR follow-up (CI and comment events back to the same thread)

Observed (documented):
- "When Amp opens a PR, the agent can now subscribe to the PR's comments, reviews, and CI for its latest commit." "A failing check or a reviewer's question shows up in the same thread, and Amp already has the context to deal with it." (https://ampcode.com/news/github-listeners)
- "These events continue the subscribed thread rather than spawning another orb." "PR subscriptions also receive submitted reviews and inline review comments." (https://ampcode.com/docs/github)
- Subscriptions are on by default: "Amp's instructions tell it to subscribe before reporting a PR as complete, unless you opt out." (https://ampcode.com/docs/github)
- Lifecycle: "Automatic comment subscriptions stop when the issue or PR closes and resume if it reopens, unless you paused them." "Deleting an automatic subscription opts out of automatic follow-ups for that thread and target." (https://ampcode.com/docs/github)
- "CI messages steer an active agent rather than waiting for its turn to finish." "Queued and running checks appear in a row at the end of the thread, grouped by workflow with links to their runs." (https://ampcode.com/docs/github)
- Ship flow: "The agent commits any uncommitted changes, rebases onto the latest base branch, runs the tests"; it "ignores a failing test only after confirming that the same test also fails on the base branch"; "the agent also gets a pull request URL after pushing and reports it to you." (https://ampcode.com/docs/orbs/shipping)
- Generic webhooks: "Delivery is at least once." "HTTP 200 means that Amp queued the event. It does not mean that the handler finished." "Amp does not verify signatures from the external service." (https://ampcode.com/docs/orbs/event-driven). The news post adds a GitHub path: "Amp verifies it and starts a fresh orb thread with the trusted repository, event, issue, and actor metadata." "The issue itself remains untrusted input, not agent instructions" (https://ampcode.com/news/event-driven-orbs)
- Automations: "If a run fails, Amp pauses the automation and shows the error." (https://ampcode.com/docs/orbs/automations)

Inferred (not documented):
- A sleeping orb probably wakes when a subscribed event arrives, as it does for webhooks ("An orb that stopped because it was idle is resumed automatically.", event-driven docs). The GitHub page does not say this.
- Not documented: deduplication of repeated CI events, and the rule that limits events to the "latest commit" after a force-push.

### 2.7 Portals and desktop

Observed (documented):
- "Portals are authenticated URLs that expose web servers running inside an orb" "By default, only people who can view the thread can access its portals." (https://ampcode.com/docs/orbs/portals)
- "The public link does not grant access to the thread or its review tools." "Portal access is separate from application authentication." (https://ampcode.com/docs/orbs/portals)
- Review widget: "The floating review button lets you select an element and send a comment to the thread." "Amp receives your comment with the selected text and page location." (https://ampcode.com/docs/orbs/portals)
- Readiness caveat: "A printed portal URL means Amp configured the public route." "It does not prove that the service passed its readiness check." (https://ampcode.com/docs/orbs/portals)
- "Portal comments work well for visual fixes because you can point at the exact part of the running app" (https://ampcode.com/docs/orbs/portals); "Review the running app as well as the screenshots." (https://ampcode.com/docs/designing-ui)
- Desktop: "Amp knows how to use the Desktop, so you can ask it to do things there while you watch." "Amp records the run and reports what it did with screenshots." "use the window yourself when Amp asks you to take over" (https://ampcode.com/docs/orbs/desktop)
- "It's useful for verifying the agent's work when developing for Linux, Android, or the Chrome extension API" (https://ampcode.com/news/desktop)

Inferred (not documented):
- The portal review widget is probably an injected overlay. How it is injected (proxy rewrite or script) is not documented.

## 3. Proof presentation in Amp

**How agents communicate what they tested.** Proof is a prompting practice, not a product
object. No page documents a "proof" data type, schema or panel. What the public material says:
- Users are told to ask for it. "Tell it to prove that its changes work before you look at them." (https://ampcode.com/docs/orbs); "Tell the agent how to best review its work: what command or test to run, what URL to open, which logs to read." (https://ampcode.com/docs/prompting); "Tell it what done looks like, and how to prove it." (https://ampcode.com/news/fable-5.1)
- The evidence is visual and comparative. "a side-by-side video of the old and new builds typing the same sentence on an iPhone simulator"; "with screenshots and demo videos" (https://ampcode.com/news/fable-5.1); "it did create multiple variations in screenshots"; "it even recorded a video of this" (https://ampcode.com/time-capsules/6)
- Agents check their own proof: "when the proof doesn't hold up, it goes back and fixes the work, then proves it again." The model caught "a two-pixel height difference in its own comparison, corrected it, and re-recorded." (https://ampcode.com/news/fable-5.1)
- Regression proof, not just feature proof: "test this fully end-to-end here and provide irrefutable proof that you haven't broken anything." (https://ampcode.com/time-capsules/6)
- Posts as given: thorstenball 2026-08-06, "Give me irrefutable proof that this is now fixed. That prompt and orbs - biggest game changer for me in the last 3 weeks." thorstenball 2026-09-23, "I've gotten more out of using orbs and asking agents 'test this e2e & give me irrefutable proof it works' than out of 80% of tests I've written and ran over the last 15 years. It's truly remarkable that we can now ask machines: 'Did you manually test it?'" (quoting nateberkopec: heavy e2e, black box and golden-master testing; lower levels only if necessary).
- Original framing: "I want you to give me 100% proof that what you did works. Test this end to end." "Show me a screenshot, a video, anything that's solid proof! Dazzle me." (https://ampcode.com/notes/what-i-want-to-tell-you-about-orbs)

**How users inspect evidence.** Users inspect evidence through the thread. The
documented places are:
- Thread attachments and the Files pane. "Amp can inspect images, PDFs, audio, and video directly." "Files created in the orb stay in its workspace unless Amp attaches or publishes them." "Regular thread attachments remain protected by Amp's access checks." (https://ampcode.com/docs/orbs/files-and-attachments)
- Publishing for outside readers is explicit: "Publish the finished demo video so I can share it outside this thread." "Only publish a file when it is safe for anyone with the URL to access it." (same URL)
- The Changes pane, ordered to put explanatory files first (section 2.5).
- The thread as the container: "the thread contains the conversation, the code changes, the running services, and the proof" (https://ampcode.com/docs/orbs)
- Proof changes how code is reviewed. Thorsten reads code "completely differently", reviews "only load-bearing code", and asks "Does it work? Do I understand how it works?" (https://ampcode.com/time-capsules/6)

**Role of portals and recordings in review.**
- A portal is live evidence: the reviewer runs the real app instead of trusting a screenshot. "A mockup or prototype cannot tell you whether your app's menu works or focus moves correctly with your real components." (https://ampcode.com/docs/designing-ui). A portal comment returns to the same thread with "the selected text and page location" (https://ampcode.com/docs/orbs/portals). Thorsten: "comment on stuff, which is better than annotating screenshots" (https://ampcode.com/time-capsules/3)
- Portal URL is not proof of health: "It does not prove that the service passed its readiness check." (https://ampcode.com/docs/orbs/portals)
- Desktop runs are recorded: "Amp records the run and reports what it did with screenshots." (https://ampcode.com/docs/orbs/desktop)
- Requester-supplied post (2026-09-11 video, described not viewed): an agent fixes a UI flicker and tests the result in a portal; agents spawn other agents to check whether performance improvements helped in production.

**How follow-up failures return to the same thread.**
- PR comments, reviews and CI for the latest commit are delivered to the thread that opened the PR (https://ampcode.com/news/github-listeners, https://ampcode.com/docs/github). They steer an active agent. Subscriptions are created automatically before a PR is reported complete, and they pause and resume as the PR closes and reopens.
- Portal comments go to the same thread (https://ampcode.com/docs/designing-ui).
- Scheduled checks run in the same thread: "The same thread checks the job until it reaches the completion condition." (https://ampcode.com/docs/orbs/automations)
- Webhooks can do either: "Continue the owning thread with its context intact by appending the event to ctx.thread." or start a fresh orb thread (https://ampcode.com/news/event-driven-orbs).

Inferred (not documented):
- No structured proof report: no checklist, no before/after schema, no signed receipt. Proof is free-form text plus attachments in the final reply. Trust rests on the reviewer reading or running the evidence.
- Amp's own instructions or skills probably push agents toward recordings and screenshots. This is only implied by the "proof" vocabulary in public posts; no public doc describes it.
- Amp's public team practice skips PRs entirely ("No pull requests, no code review. We push to main.", https://ampcode.com/time-capsules/6). In that workflow, proof stands in for PR review.

## 4. Behaviors ImOrb can implement independently

Ordered by value to ImOrb relative to cost. "Has" refers to ImOrb today (`docs/agent.md`,
`docs/threads.md`, `docs/platform.md`, `docs/pilot.md`, `docs/knowledge.md`).

1. **Structured proof bundle on every completed run.**
   - Amp: proof is free-form screenshots, videos and text that the user asks for.
   - Has: independent verification in a fresh sandbox, `receipt.json` (hashes of model and tool calls, verify criteria, diff hash), and the journal.
   - Build: extend the receipt with a `proof` section. Include the scenario run on the unchanged base (reproduce first), the same scenario on the change, the commands with exit codes, log excerpts, artifact files (PNG or WebM) referenced by sha256, and controls. The verifier re-runs the scenario commands, so proof is checked, not just claimed. This is where ImOrb can beat Amp: verified proof versus asserted proof.
2. **Evidence capture in orbs.**
   - Amp: agent-browser, desktop recordings, screenshots.
   - Has: sandboxed orbs, live services, portals.
   - Build: a headless browser in the base image plus tools for screenshot and screencast to `artifacts/`, collected through the fenced receipt path so hashes are checked. Start with screenshots. Video later.
3. **Steering and queueing for runs.**
   - Amp: steer by default; queue is opt-in; Esc Esc interrupts; built-in actions queue.
   - Has: `agent continue <run>` (persistent session), a journal at message granularity.
   - Build: a durable `agent_inbox` table. The loop drains steered messages between tool calls and journals them as user messages, so replay stays deterministic. Queued messages are delivered at turn end. Interrupt sets a cancel flag, and the in-flight tool's result is still journaled. Ship and verify actions always queue.
4. **Follow-up events to the same run or thread.**
   - Amp: PR comments, reviews and CI for the latest commit; auto-subscribe before reporting a PR; CI events steer.
   - Has: thread links (`github_pr`), provenance, an approval-gated push effect.
   - Build: a `subscriptions` table (target, thread, commit SHA, state). A poller using `gh` is enough at first: no inbound webhook and no public endpoint. Events land in the inbox from item 3. Treat event bodies as untrusted data. When the PR closes, pause the subscription. When it reopens, resume it.
5. **Portal review comments into the thread.**
   - Amp: floating review button that sends the selected text and page location.
   - Has: a token-authenticated portal proxy.
   - Build: an opt-in overlay script injected by the proxy on HTML responses. It POSTs `{selector, text, url, note}` to the host, which writes a thread event and an inbox message. Keep "portal URL issued" separate from "service passed readiness", as Amp does.
6. **Ordered Changes view.**
   - Amp: model-ordered files with generated and test files muted; order stable during a turn; recomputed at turn end; falls back to alphabetical above 500 files.
   - Has: the final diff and the diff hash in the receipt.
   - Build: a deterministic heuristic first. Source files that the verify command exercises go first, then the rest. Tests, fixtures, lockfiles and generated files are muted. Compute the order only at turn end and store it with the run. A model-based ordering is optional later.
7. **Thread search parity.**
   - Amp: filters by keyword, file, author, label and date in shareable query strings; `@T-` references.
   - Has: FTS5 search with provenance and git linkage.
   - Build: a `label:`/`after:`/`file:` query DSL over the existing index, and `thread ref` resolution inside prompts. Small effort.
8. **Coordinator (Pilot) like Puck.**
   - Amp: create, message, wait for and read threads; ship via the same prompt as the button.
   - Has: the Pilot design (`docs/pilot.md`), `root_goal_id`, handoff, runners with `delegate_job`.
   - Build: implement Pilot on items 3 and 4 (inbox and subscriptions). Add `wait_for_runs` over `agent_events`. Fan-out reports must carry receipts, not prose.
9. **Ship flow with base-branch failure check.**
   - Amp: rebase, run tests, ignore a failure only if it also fails on the base branch, report the PR URL.
   - Has: approval-gated pushes executed once, independent verification.
   - Build: run verify on the base snapshot when a test fails and record "pre-existing failure" in the receipt. Then push, behind an approval.
10. **Scheduled re-checks in the same thread.**
    - Amp: one schedule per thread; the automation pauses on failure.
    - Has: durable runs and failure-learning investigations.
    - Build: a `schedules` row per thread that enqueues an inbox message. On failure, open a failure-learning investigation instead of retrying silently.

Already ahead of the documented Amp behavior: completion is decided by an independent
verifier, not by the agent's word; effects run once and survive crashes; egress is restricted
during runs; failure learning has a human review gate. Section 3 shows that Amp's public
material relies on the reviewer judging free-form proof. ImOrb's differentiator is proof that
the host has re-checked.

## 5. Observed in our own Amp threads (agent-side contract)

Source: the instructions Amp gives the agent in this project's own thread
(T-01a1387e-d5b0-7126-8052-5596d7033142). These are **observations of what the agent is told
to do**, not of Amp's implementation.

- **Evidence in the final answer, cheapest first:** "the command with its decisive output
  and, for UI work, the inspected screenshots". Each screenshot is embedded under a label
  naming its state, with before/after captures "when the comparison matters". A plain path,
  or saying a capture exists, "does not count".
- **Recordings only when needed:** clips (`agent-browser`) are "only for what screenshots
  cannot show, such as motion, transitions, dragging, or interaction timing".
- **Live pages:** a portal can be embedded in the transcript "only when the user needs the
  live page itself", for example to explore it or leave review comments. Portal pages carry
  a review widget whose comments arrive in the same thread.
- **Proof is separate from illustration:** "Visuals illustrate; only an executed check
  verifies, so never present a visual as proof of behavior you did not exercise."
- **Validation is separate from committed tests:** validation shows the change works now;
  committed tests are "a permanent cost". Agents are told to design tests "to find mistakes,
  not to pass", using asymmetric inputs and both sides of a boundary.
- **Diffs carry the reasoning:** final answers show "annotated diff excerpts" for judgment
  calls, with a note per range explaining why. Routine edits are left to the Changes view.
- **PR follow-up:** before reporting a PR complete, the agent subscribes the same thread to the
  PR's comments, reviews and CI for the exact head commit. Events return to that thread and
  are treated as untrusted data, not as permission to push.

Inferred (not documented): Amp relies on agent behaviour (prompting plus tool affordances such
as screenshots, portals and subscriptions) to produce proof, rather than on a verifier that
re-runs checks. ImOrb's proof bundles move that responsibility to the host.

