# Changelog

All notable changes to **Recodeing** are documented in this file.

## [Unreleased]

### Added
- **`/mcp` turns an MCP server off or on for one conversation.** In the terminal session and the TUI, `/mcp` lists the conversation's servers with whether each is on, its state and its tool count; `/mcp off <server>` takes its tools out from the next model request and `/mcp on <server>` offers them again. A call to a tool of a server that is off is refused with its name and how to turn it back on. A server that is off is not checked before a turn, so one that fails to start no longer stops every turn. Nothing is stopped. The choice is saved with the take, so a resumed conversation keeps it and a handoff carries it over. Turning a server on offers only what settings, trust and approvals already allow.
- **`/name` runs a riff.** Typing `/name` or `/name arguments` as a message runs the riff (skill) called `name` for that turn, from your own riff folders or the project's, with your riff kept over a project's of the same name. Before, a riff reached the model only when picked at startup with `--skill` or `--discover-skills`, and only the model could load it. A notice names the riff's file; your line is kept as typed and the riff's text follows it at your authority, never as system text, with `$ARGUMENTS` filled in. It grants no permissions, `allowed-tools` and `model` in it are ignored, credential-like text is redacted, and a riff over 64 KiB, or one that can't be read, stops the turn with nothing sent. A `/word` that names no riff is handled as before.

### Benchmarks
- **`bench/terminal-bench` compares unplugged mode with the default on Terminal-Bench.** A Harbor agent installs the released `recode` Linux binary into each task container (checked against the release's SHA-256) and runs one headless turn per task; the arms differ only by `--unplugged`. `run.sh` has a free smoke mode with a scripted model, a one-trial cost probe, and a 20-trial pilot; paid modes set a spend ceiling per trial, show the most they can spend and wait for `yes`. `compare.py` applies the decision rule in its README, fixed before any paid run. A trial that stopped for a reason that isn't the model's (settings, key, an unpriced model, the provider or the connection) counts as an error, not a failed task, and a cost cut short by a timeout is used only as a lower bound. No paid run yet.

### Changed
- **With `--provider claude-agent`, the model's scratchpad works.** Claude Code's prompt offers the model a scratchpad folder outside the project for throwaway files, and the model used it, but Recodeing's file tools refused every path there, so each throwaway script cost a refused call. The provider now makes a fresh folder for each connection, has `claude` keep its scratchpad under it (`CLAUDE_CODE_TMPDIR`), and removes it when the connection closes. `write_file` and `read_file` work inside it with the folder as their root, so the file tools' own checks hold there; a file there can be written again without being read first. Every other path outside the project is still refused, and the refusal now names the scratch folder. Other providers have no scratch folder and nothing changes for them.
- **`read_file` returns the page the model asked for.** A read without `limit` used to stop at 200 lines, and any page stopped at 24 KiB, so a request for 700 lines could come back with 460. Now a read returns up to 2,000 lines and 96 KiB, about 25,000 tokens, which is the whole file when it fits; a longer file still ends with where to continue. In the Dec 10 hard-suite run these two limits made 25 of Recodeing's 31 cut results, and 13 of those reads were followed by another read of the same file.
- **File tools and `patch` follow `..` when the path ends inside the project.** `src/../a.rs` and `../<project folder>/a.rs` now name `a.rs`, where both used to fail with "parent traversal is not allowed". A `..` step back out of a symlink or a missing folder is still refused, as is any path that ends outside the project, and that error now says to give the path from the project root; for an absolute path it adds that a throwaway script can run through `execute_command` without saving it, since Claude Code's own prompt points the model at a scratchpad folder outside the project. The gate already judged such paths by where they end. In the Dec 10 hard-suite run the model wrote `../click/...` from inside the `click` project once.
- **`patch` can edit a file that holds credential-like text, as long as that text stays exactly as it was.** It used to refuse any edit to such a file, so the model could not fix code next to a test token or a sample key. Now it refuses only an edit that would change, remove or add credential-like text, including by joining new text onto old, and the error says to edit around it. Replacement text with credential-like text is still refused, files holding such text are still never deleted, and diffs, previews and errors are still redacted. This caused 2 of Recodeing's 16 failed edits in the Dec 10 hard-suite run.
- **A direct `patch` can change any number of files you have read.** With `dry_run=false` and no `review_id`, a patch used to stop at 2 files and send the model back for a dry run. Each file still needs an unchanged `read_file` of it, which is what makes a direct patch safe, and deletes still need a reviewed dry run. A file that was not read is refused by name. In the Dec 10 hard-suite run the cap caused 2 of Recodeing's 16 failed edits.
- **The pedal spec says a pedal never replaces the sandbox or the log.** A `modify` answer that changes, adds or removes a call's `preset` or `network` is refused and the call does not run; a pedal cannot write, replace or remove log entries, the tape or stored history, and its stderr lines in the log are marked with its name. Nothing starts pedals yet, so this binds the host that will.
- **A pedal is defined once.** A second definition of the same name, later in your settings file or with a `command` on the command line, stops settings from loading with an error naming the pedal, unless it says `"override": true`. A settings file used to keep the last one without a word. A command-line entry that only changes a field of your pedal, such as `disabled`, is not a second definition. A project's pedals are never applied, so they cannot stop your settings from loading.
- **A project cannot add pedals, even once you trust its settings file.** Pedals see and can change every tool call, so they load only from your own settings, never from a folder the model can write. A project's `pedals` key is ignored with a notice, trusted or not, and the pedal spec no longer reads `<project>/.recode/pedals/`. Pedals are still planned: Recodeing reads the setting but does not start pedals yet, and the docs that described them as working now say so.
- **The spend ceiling holds every request's worst case while it is in flight.** Before a request is sent, Recodeing works out the most it could cost: every byte of input as a token and the whole output cap, at list price. It is sent only when what the take has spent, the worst cases of its requests in flight and its own fit under `limits.max_cost_micro_usd`; when it finishes, its measured cost takes the worst case's place. Before, a request was checked against an estimate of the others in flight and not its own, so the last one sent could pass the ceiling. With a saved take, each request claims its worst case in the take's database (schema 6), so the session, its helpers, summaries and the dashboard's Oracle and Librarian count against each other at once, from any process, not at the session's next turn. Helpers' and summaries' costs stay in the database, so a resumed take counts them. Under a ceiling, a request to a model with no price is no longer sent: it stops with `spend_unpriced`, where the first request used to go and the next stopped with `spend_unknown`. A request can now be refused well before the spend reaches the ceiling, since a byte a token counts high, and the refusal says the next request could cost more than is left. A turn cancelled while its reply is being saved keeps the take's spend known, a claim whose end cannot be written is tried again, and a request refused by a run limit leaves nothing claimed. On the ChatGPT plan, Claude Code and Gemini CLI connections, which do not send the output cap, a request's worst case counts the model's longest reply, so a reply there can no longer cost more than was held for it. Second Ear reviews now count too: they were sent with nothing held and their cost was never added. Helpers that run through an external CLI worker, which reports no cost, are not started under a ceiling: the call fails with `spend_unmetered`. After `/handoff`, the session's meter counts what the Oracle and Librarian spend for the new take in full; it used to take off what they had spent for the old one, and missed what they spent for the old one since its last turn. Tests send 50 requests at once that would pass the ceiling together, from one budget, from separate store connections and through the dashboard.
- **The citation check reads more forms.** Besides `path:line`, it checks `path#L12` and `path#L12-L14`, Windows paths with `\`, and a bare name such as `Makefile:3` when the helper could read that file (`note:3` stays prose). A line reference in a form it cannot check, such as `a.rs:L12`, `a.rs#12`, `a.rs line 12` or `line 12 of a.rs`, is now bad, and the correction asks for `path:line`. Fixed: a citation of a line that exists was reported bad when the same report cited a later, missing line of the same file.
- **An empty helper report fails the call, never the turn.** For the search helper, read-only helpers (native or external CLI, alone or in a batch) and editable helpers, an empty report, first or corrected, fails that call with code `empty_report` and the conversation goes on. Before, an empty report from a native helper stopped the turn, and the search helper answered "No conclusion returned". A read-only batch marks the helper's row; an editable batch fails as a whole. Swarm roles still stop on an empty report.
- **One bad report no longer sinks a helper batch.** `delegate_investigations` returns `recode-helper-batch@v2`: every row has a `status`, `ok` with its report or `failed` with a code, an error and, for `bad_citations`, the list. The good reports come back; the call is an error only when every helper failed.
- **Helper output has one way out.** The search helper, read-only helpers and editable helpers' summaries are redacted and cut to their limit by one function, however their turn ended. A search helper that ran out of steps used to return its text uncut and unredacted; it now gets the same 8 KiB cut and redaction, and the call's data says `stopped_at_step_limit`.
- **A route's `max_output_tokens` of 0 is refused when settings load.** On `routing.channels.ear`, `routing.channels.needle` or any `gain.modes` entry, Recodeing stops and names the key and the file, where before every request on that route failed at the provider.
- **The Oracle and the Librarian give up after 15 seconds again.** A model that has not finished its answer within `limits.dashboard_ask_timeout_ms` (default 15000) is abandoned and not asked again; they answer from their local scan and say why. The move to the shared provider setup had dropped the old 15-second limit. The request's cost is unknown, since the provider may have done the work. A setting of 0 is refused when settings load.
- **Helpers can run on a fast Needle model.** The search helper, read-only helpers and editable helpers now use, in order: the helper model you chose (`--fast-model`, the pair partner or `ui.subagent_*`), a model named under `routing.channels.needle` (with its effort and output limit), the built-in Needle model of your connection when `--needle` or `"routing": {"needle": true}` turns it on (`claude-haiku-5-5`, `gpt-6-luna` or `gemini-3.5-flash-lite`, at low effort), and otherwise the conversation's model, as before. Needle is off by default. If it is asked for and cannot be used, a notice says why and helpers use the conversation's model.
- **Helper reports must cite lines that exist.** Every `path:line` and `path:start-end` in a report from the search helper or a read-only helper is checked against the files it read. Citations that name no line go back to the helper once, with the reason for each, within the requests the helper had left; if any are still wrong, the call fails with code `bad_citations` and the list, and the conversation goes on. An external CLI helper is run once more with its report and the list.
- **The `bounce`, `scope`, `sleeve` and `aside` routes are gone.** Nothing sent requests on them. A settings file that still names one under `routing.channels`, or any name other than `ear` and `needle`, now stops Recodeing with the key and file instead of being ignored. Summaries keep the `bounce` label in the journal.

### Fixed
- **An edit of files the model has not read names all of them.** A `patch` or `write_file` refused for an unread file used to name only the first, so a patch touching three unread files took three rounds of reads and refusals. Both refusals, the agent's and a direct patch's, now list every unread file in the call, say nothing was written, and say to send the same call again once they are read. A direct patch no longer suggests `patch(dry_run=true)` instead, which the agent refuses for an unread file too.
- **A tool call whose input is not valid JSON says so and asks for the call again.** When the model sent input that did not parse, such as a `patch` with one `}` too many, the error used to name an internal field (`unexpected patch input field(s): __unparsedToolInput`) or say only "input must be an object". Now every tool answers such a call the same way, without running it: the input was not valid JSON, where the parser stopped, that nothing ran, and to send the call again as one JSON object. The `claude-agent` provider now passes on input the Claude CLI could not parse as its raw text, as the direct API provider does, instead of the CLI's wrapper.
- **Web search fees count toward the spend ceiling.** Each search a provider runs costs $10 for 1,000 on Anthropic and OpenAI, on top of the tokens, and Recodeing left that out: of a request's worst case, so a request that searched could pass the ceiling, and of its measured cost. A request's worst case now counts every search its server tools may run at that fee, a web fetch the same, and its cost counts the searches the provider reports, or, on an Anthropic connection whose usage leaves the count out, as some gateways do, the searches the reply shows. Under a ceiling, a search tool with no use limit of its own is given 5 uses a request; on OpenAI the request also sends `max_tool_calls`, since OpenAI does not take a limit for each tool. Without a ceiling, nothing changes. The search results the provider reads in are billed as input and are still not in the worst case.
- **A take's export includes what its helpers, summaries and Second Ear reviews cost.** The `recode-store` JSON export is now `recode-take@v2`, with a `settled_claims` list: each such request's cost (absent when unknown) and when it ended. Importing it writes them back, so the imported take counts them. A `recode-take@v1` file still imports, with none of that spend, since it never held it. The Markdown export's cost line also counts that spend and the dashboard's Oracle and Librarian requests, and its token line counts the Oracle's and the Librarian's tokens. `recode --export-take` is unchanged: its transcript shows no cost.
- **A resumed conversation counts what its helpers, summaries and Second Ear reviews spent before.** Their cost was saved only under a spend ceiling, and a resumed conversation's meter left it out even then, so its cost read low. It is now saved with or without a ceiling and counted at the start of the resumed conversation's first turn. As with the conversation's own earlier requests, only the cost carries over, not the tokens.
- **The dashboard's Oracle and Librarian ask your model and count toward your spend.** They used to send their own HTTP requests to Anthropic, OpenAI or OpenRouter, whichever key was set, with fixed model names, outside the spend ceiling and the meter. They now go through the same provider setup as a conversation (now shared by the `recode` binary and the dashboard), with the session's provider and model, plans included. Each request is saved as an overdub of the open conversation and counts against its spend ceiling as it is sent; the session's meter shows its tokens from its next turn. Without an open conversation, with the ceiling reached, or with a ceiling and an unpriced model, they answer from their local scan and say why no model answered. The prompts are unchanged.
- **A small terminal no longer shows a context size cut mid-number.** Below 40 columns or 12 rows the top line cut its right side at the edge, so `12K / 200K` could read `12K / 2`, and the gate could be drawn over the `recode` wordmark (`recgate free`). Each part now shows whole or not at all: the gate, an open network and `unplugged` first, then the context size, the wordmark and the project.
- **The dashboard's meter line leaves with its conversation.** The latest unplugged meter line above the message box stayed after you started, resumed, forked or switched conversations, showing another chat's numbers. It now clears with the conversation, and still stays after a turn ends.

## [1.5.5] - 2026-12-09

### Unplugged mode
- **`recode --unplugged` leaves the decisions to the model and keeps every limit.** The model gets a prompt of about 250 words that describes the runtime and sets no rules, `execute_command` as its only built-in tool, and one meter line after each step: step, context size, tokens with the cached share, cost against the spend ceiling, and elapsed time. Effort is no longer lowered after routine steps, a turn may make up to 400 requests, and the context is bounced only as a last resort at 95% of the window. The booth, the gate, the spend ceiling, redaction and the append-only take are unchanged. The idea comes from Microsoft's Freehand, which has no sandbox. See [UNPLUGGED.md](docs/UNPLUGGED.md).
- **Comp: the model edits its own context.** Before each request the context is written to an owner-only `recode-context@v1` file in the temp folder. If the model changed it, the edit is checked and becomes the context the next request sends. Your messages and project guidance are pinned; calls stay with their results; nothing can be added; text that looks like a credential is refused, with the reason on the next meter line. Stored messages are never edited: an adopted edit is stored like a bounce, as a marker and copies behind a bounce point, in one transaction (`Store::reframe_context`). If the provider refuses a request built from an edit as invalid, the context from before the edit comes back once, with the refusal quoted.
- **You can always see when it is on.** The terminal UI writes `unplugged` next to the gate on the prompt box, in the accent colour, and kept on screen like the gate; the welcome card says what it changes; and each meter line shows in the conversation. A plain `recode -p` run prints each meter line to stderr, and `--stream-json` sends it as a notice.
- **The dashboard and the Mac app have an Unplugged switch.** It sits under Permissions next to UltraSpeed and restarts the chat with `--unplugged`. While it is on, the permission pill says `· Unplugged` with a dashed outline, an Unplugged chip sits next to the effort pill, and the latest meter line stays in view above the message box.
- **With Claude Code, unplugged mode is the whole prompt.** Recodeing added its prompt after Claude Code's own, so the model still read Claude Code's long prompt. In unplugged mode the short prompt now replaces it (`ModelRequest::system_is_whole`). The Gemini CLI connection already replaced its prompt.
- Not measured yet: no benchmark compares unplugged mode with the default. See the Limits in UNPLUGGED.md.

### Fixed
- **A rewritten history is no longer lost on the Claude Code and Gemini CLI connections.** Both keep the CLI running between requests and send it only the new messages, without checking that the earlier ones are unchanged. After unplugged mode's comp rewrote the context, the CLI could keep the old conversation and the edit was dropped without a word; the Gemini CLI resumed its stored session the same way. Each live session now remembers a digest of the history it was sent, and a request whose history does not start with it goes to a fresh process that is sent the history as it now is. A normal turn, which only adds messages, keeps one process as before.
- **The unplugged tests no longer fail now and then.** Each finds its context file with `grep` across every `recode-comp-*` folder; when another test's folder vanished mid-search, `grep` exited 2 although it had found the file, and the edit never ran. The search now ignores that status, as does `examples/mock-unplugged.json`.

## [1.5.4] - 2026-12-09

### Requests in flight count toward the spend ceiling

- **Helpers sent at once no longer all start on the same room under a spend ceiling.** The ceiling was checked against finished requests only, so eight helpers admitted together could each pass it. Now each request in flight holds an estimate (its input, doubled, at the dearer of the input and cache-write rates, plus its full output cap), and a new request goes only while the measured spend plus the estimates already held is below the ceiling. A single request is checked as before. The estimate is a guess: the last request sent can still pass the ceiling. `in_flight_estimate_micro_usd` reports what is held.
- **A request the provider refused before replying no longer stops a spend ceiling.** Credential and plan refusals, invalid requests and unknown models cost nothing, as rate limits and overloads already did; before, they made the take's spend unknown and stopped every later request with `spend_unknown`. Server errors, timeouts, broken streams, context overflows and cancellations after sending still count as unknown.
- **An error after Claude Code, the Gemini CLI or a ChatGPT plan began its reply is never counted as free.** They named a failed request by its cause (an invalid request, a plan or usage limit, an overload, a rate limit) even when part of the reply had already arrived, so it was counted as costing nothing. Once the reply has begun, such a failure is now a broken stream (`stream_error`) of unknown cost, with the same words and not retried, as the Anthropic connection already did. A ChatGPT usage limit reached before any output is still `plan_refused` and costs nothing.
- **A turn that returns early or is cancelled no longer leaves a request counted as in flight forever.** Each admitted request is now a permit that is settled once: dropped before it was sent it costs nothing, dropped after it costs unknown. Before, the run's token totals stayed unknown for the rest of the run.

## [1.5.3] - 2026-12-09

### Credential stores unreadable to commands
- **The macOS sandbox now hides your credential stores:** with `gate.deny_secret_reads` (on with `--full-auto` and `--gate dev`), a command in the booth can no longer read, change or move `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.azure`, `~/.kube`, `~/.config/gcloud`, `~/.docker/config.json`, `~/.config/gh`, `~/.config/glab-cli`, `~/.git-credentials`, `~/.netrc`, `~/.pypirc`, `~/.cargo/credentials` and `credentials.toml`, `~/.gem/credentials`, `~/.dockercfg`, and Recodeing's saved keys and sign-ins (`secrets.json`, `chatgpt-auth.json`, `mcp-logins`). Where a link inside a store leads elsewhere, as with a dotfiles manager, that place is hidden too, and so is a copy of the saved keys left by an unfinished save. Before, only Recodeing's file tools and commands that named those files were refused, so a short script could read a key and put it in the conversation. Commands still read `~/.gitconfig`, `~/.npmrc` and a project's `.env` and key files, which git, npm and test suites need; cargo, git, npm and docker were checked inside the booth with these stores hidden. Linux's sandbox cannot hide a path, so there nothing changes, and `recode --doctor` says so. A commit signed with a key in `~/.ssh` or `~/.gnupg` now fails inside the booth; lift the store with `gate.unguarded_files` if you need it. With `--booth-network allow`, commands can still reach the keychain and your ssh agent; [SAFETY.md](https://github.com/New1Direction/Recodeing/blob/main/docs/SAFETY.md#permissions-are-separate-from-isolation) lists what is not covered.
- **The refusal says why:** a command refused a read of one of those stores is told it holds credentials, instead of being told where it may write.
- **Recodeing's own settings and data folders are guarded in every run:** the agent built its gate without them, so the `product_settings` guard covered only a project's `.recode/settings.json`, not your settings file or the data folder with your saved keys. A project that lives in the data folder, such as a bot's working copy, can still change its own files; the rest of the folder stays guarded.

### Local models under a spend ceiling
- **Declare a price on a connection:** a model Recodeing's price table does not know, such as a local one, had no known cost, so a spend ceiling stopped the run after its first request. Now `routing.connections.<name>.price` in your own settings file (micro-dollars per million tokens) prices it: `{ "input": 0, "output": 0 }` for a model on your own machine. A project's settings cannot declare one.
- **The `spend_unknown` error says how to fix it:** it names the setting, or removing the ceiling.

### Fixes
- **A Pressings server stops once its data folder is gone.** One started for a temporary home (a test run, a scripted session) used to run until the machine restarted; now it checks every 30 seconds and stops when its folder has been deleted or replaced.
- **Streamed text is redacted however a key is split across deltas.** A new test streams every secret shape Recodeing knows, split at every pair of points and one character at a time; the output always matches redacting the whole text.

## [1.5.2] - 2026-12-08

### Local models that work, or say why not
- **A cut request stops the run:** Ollama keeps only the end of a request longer than its context window (4,096 tokens by default on many machines) and answers what is left, with no error. Recodeing's instructions and tools alone are about 4,500 tokens, so a local model never saw the task: it called a Pressings tool and ended without touching a file. Now, when a server on this machine reports reading under two thirds of what Recodeing sent, the run stops with `context_overflow` and says how to raise the window (`OLLAMA_CONTEXT_LENGTH=32768`, or the setting in the Ollama app or LM Studio). Hosted services, requests under about 1,000 tokens, images, and servers that report no count are not judged.
- **`recode setup --check` names local models:** it lists the models Ollama and LM Studio have, prints a command ready to paste for the first one that can chat (skipping embedding models, and naming LM Studio's port when that is the server), and says when the server's context window needs raising.
- **`patch` takes an absolute path inside the project,** as `read_file`, `write_file`, `move_file` and `delete_file` already did. A model that read a file by its absolute path no longer has its first edit refused. Paths outside the project are still refused.
- **Tested end to end:** on a 16 GB M4 Mac, `qwen3:8b` through Ollama with a 32,768-token window fixed a one-line bug with `--full-auto` in about eight minutes. [Try it in five minutes](https://github.com/New1Direction/Recodeing/blob/main/docs/TRY_IT.md#a-local-model) has the steps.

### A clearer front page
- **One sentence:** the README and the site now lead with "A coding agent you can leave running" and a table of what `--full-auto` keeps it inside, with each limit's gaps: the OS sandbox, no network, credential files refused, no `git push`, and a spend ceiling.
- **No broken install line:** the README no longer offers `npx recodeing`; the npm package has not been published.
- **Benchmarks marked rough at the top:** the "1,521 trials" badge is gone, and the note that these runs predate the grader fixes now comes before the chart instead of after the table.

### Releases are published whole, with signed provenance
- **No more release without its files:** the release used to be created first and filled over about 20 minutes as each build finished, so `install.sh`, `recode update` and the update check found a newest release with nothing in it, and a failed build left it that way. Builds now hand their files to one last job, which checks all 12 against their checksums and publishes the release with every file at once.
- **Signed build provenance:** each release has `SHA256SUMS` and a provenance attestation signed through GitHub (Sigstore), so `gh attestation verify <file> --repo New1Direction/Recodeing` shows the commit and workflow run that built a file. The release notes come from this file.
- **Dry runs without pull requests:** the release build also runs, without publishing, on a push to main that changes a release file, and by hand (`gh workflow run release.yml`).
- **One version tool:** `node scripts/version.cjs set X.Y.Z` writes the version everywhere and dates this section; `check` (run by CI on every push) names any file and line that disagrees. A release also checks that its tag matches and is on main. The release workflow's actions are pinned to exact commits, and its build jobs can no longer write to the repository.

---

## [1.5.1] - 2026-12-08

### Terminal UI polish: words wrap whole, commands show their result
- **Text wraps between words:** replies, your messages and the approval popup in the terminal UI break lines at spaces instead of in the middle of a word. A word longer than half the row still breaks where the row ends.
- **A finished command's line shows its result:** in the terminal UI, `execute_command` now shows how the command ended (`exit 0`, `timed out`, or `exit code unknown`) and the last line it printed, such as `exit 0 · test result: ok. 3 passed`, instead of the sandbox note that came first in its output.

---

## [1.5.0] - 2026-12-08

### A new terminal look, the Studio Black theme, and booth settings that reach the booth
- **Terminal UI restyle (`fe5e47e`..`785631a`):** the full-screen UI paints its theme's background, shows the project and context size on a thin top line, and opens on a welcome card naming the model, mode, gate, booth and network. The prompt sits in a bordered box with the model, mode and gate on its bottom edge and the keys under it. The conversation has no box: your messages are shaded blocks, replies get light markdown (headings, bullets, code), tools and notices get marks, and a scrollbar shows when it overflows. The approval popup uses theme colours and is only as tall as its question; long questions give way in the detail, never in the options. On a small terminal the gate and an open booth network move to the top line, so they are always on screen.
- **Studio Black theme (`studio-black`):** a near-black built-in theme with quiet greys and one indigo accent. Pick it with `/theme studio-black` or `"theme": "studio-black"` in settings.
- **`--booth-network` and `booth.network` reach the booth (`28be585`, `74dcb0b`):** `deny`, `loopback` and `allow` now apply to commands in the booth; before, the booth's network was always off. `loopback` on a host that cannot enforce it (Linux) stops the run before it starts instead of running with different access.
- **`booth.writable` reaches the booth (`2c1f38f`):** the folders it lists can be written from the booth. Each entry must be absolute or start with `~/` and must exist; otherwise the run stops with `booth_writable_invalid`. A project's own settings file still cannot widen it until you trust that file.
- **Limits:** the terminal UI re-wraps the whole conversation on each frame; very long sessions may draw more slowly. Wrapped lines do not keep their indent. The Mac app's dashboard command palette lists the first 14 themes, so Studio Black is chosen there through the theme picker.

---

## [1.4.1] - 2026-12-07

### Harness Reliability, Swarm Merge Safety, Guided CLI Onboarding, & Visual Polish
- **Single-phase direct `patch` & post-write hash sync (`21f642c`):** Aligned `recode-agent`'s system prompt with direct one-call `patch(dry_run: false, edits)` for small non-delete edits on already-read files in `workspace`/`free`/`bypass` mode, and replaced per-call patch hash refreshing with `refresh_post_write_paths` across every successful write tool (`write_file`, `move_file`, `delete_file`, and `review_id`-only `patch`), preventing stale-hash errors on back-to-back edits.
- **Hardened Swarm worktree merging (`swarm_runtime.rs`):** `merge_member` now refuses dirty main workspaces (uncommitted changes or active `MERGE_HEAD`) before touching files, and cleanly runs `git merge --abort` on conflicts while reporting exact conflicting file paths and preserving the worker branch for inspection.
- **Guided subscription CLI onboarding & UI polish (`models-panel.js`, `swarms.js`, `dashboard.css`):** Added structured recovery cards with copyable install/sign-in commands and retry buttons when `claude` or `gemini` CLIs are missing, outdated, or logged out; widened Swarm Flow Graph cluster separation (`arena-fx` / `vfx-combat`) and fitted the Composer Orchestrator popover cleanly (`recodeing-browser-os-v24`).
- **Editor parity, Linear × OpenCode visuals, & launch hygiene (`3b40802`, `c9eee87`, `21f642c`):** Updated VS Code and Neovim integrations to all 8 `v1.4` providers plus `--pair opus+neon|neon+opus`, redesigned all 10 `docs/assets/*.svg` diagrams in the Linear × OpenCode obsidian/zinc system with new `interactive-swarms.svg` + live `v1.4` screenshots, added `THIRD_PARTY_NOTICES.md` + `orbd` license metadata, and enabled GitHub Private Vulnerability Reporting.

---

## [1.4.0] - 2026-12-07

### Gemini Plan (`gemini-agent`) Subscription Support & 1-Click Composer Orchestration
- **Gemini plan (`gemini-agent`) via local Gemini CLI (`b3bce9f`..`1e359a0`):** Users can now connect their Google account via local `@google/gemini-cli` (`gemini` → Login with Google) right alongside **Claude plan (`claude-agent`)** and **ChatGPT plan (`chatgpt`)** — with an ephemeral authenticated localhost Streamable HTTP MCP bridge (`McpBridge`), `tools.core = []` isolation, `GEMINI_API_KEY`/`GOOGLE_API_KEY` stripping, zero OAuth token scraping, `--resume` session continuity, and full CLI (`--provider gemini-agent`, `--pair opus+neon`), Dashboard, and Swarms parity.
- **1-Click SOTA Orchestration from the Composer (`b99641b`):** Added **Opus 5.5 + Gemini 4 Neon** and **Gemini 4 Neon + Opus 5.5** quick-switch buttons directly inside the composer's Orchestrator popover and a `SOTA Orchestration` optgroup at the top of the model switcher dropdown (`recodeing-browser-os-v22`), automatically opening Models with missing-account guidance when an account still needs connecting.

---

## [1.3.0] - 2026-12-07

### Cross-Model Second Ear, Plan → Execute, `--pair` CLI, & Portable Skills
- **Runtime Cross-Model `Second Ear` Diff Review (`010e3cb`):** Automatically audits modified files on `Channel::Ear` using the partner model (`pr-brief` verdict contract) at the end of edits — looping blocking `CHANGES REQUIRED` findings back once to the lead model and auto-wiring cross-provider Dashboard sessions (`RECODE_SECOND_EAR=1`).
- **Cross-Model Plan → Execute Handoff (`010e3cb`):** Plan approval bar in Dashboard now adds **`Execute on <partner>`** (switching lead execution to the partner model while keeping the planner as `Second Ear` reviewer), alongside `/pair` (`/sota`) and `/catch-up` commands (`recodeing-browser-os-v20`).
- **CLI/TUI Parity & Dual-Model Setup (`010e3cb`):** Added `recode --pair opus+neon|neon+opus`, `--second-ear`, `recode open --pair ...`, option 5 (`SOTA Dual-Model Setup: Claude + Google Gemini`) in `recode setup`, and TUI `/pair` + `/brief`.
- **Portable Engineering Skills (`010e3cb`):** Added 7 zero-bloat on-demand skills under `.agents/skills/*/SKILL.md` (`first-principles`, `api-design`, `simplify`, `swarm`, `decisions`, `catch-up`, `pr-brief`).

---

## [1.2.0] - 2026-12-07

### Cross-Provider SOTA: Claude Opus 5.5 + Gemini 4 Neon
- **Native `gemini-4-neon` capabilities, `XHIGH` thinking, and routing (`7b5167b`):** Added `gemini-4-neon` (`LOW_TO_XHIGH`, \$3/\$15 per 1M tokens, \$0.15 cached input) to `recode-llm`, enabled `"XHIGH"` `thinkingLevel` emission for `Effort::Xhigh`/`Max`, and updated `GOOGLE_TABLE` (`warm`/`hot`/`overdrive`/`ear`).
- **Catalogs, escalation, & live Swarm roster (`7b5167b`):** Added `Gemini 4 Neon` to the built-in catalog, prioritized `claude-opus-5-5` & `gemini-4-neon` on CLI/dashboard startup, enabled `gemini`/`google` escalation targets in `router_api`, and introduced `live_available_models` so Swarms pick up newly connected accounts immediately.
- **True cross-provider Swarms & 1-click SOTA pairing (`7b5167b`):** Added explicit `provider` + `model` selection and safe prefix-based provider inference across `swarm_api`/`swarm_runtime`/`swarms.js`, team pairing options in the New Swarm modal and `/swarm` coordinator prompt, and one-click **`Opus 5.5 + Gemini 4 Neon`** / **`Gemini 4 Neon + Opus 5.5`** Lead + Helper + Escalation presets in the Models panel (`recodeing-browser-os-v19`).

---

## [1.1.0] - 2026-12-07

### Performance, Swarms & Reliability
- **Lazy-loaded wallpaper stills & smaller release binary (`58f0a03`):** Deferred `wallpaper-stills.js` (`558.5 kB`) until the Appearance popover opens (-57% first-load JS) and tuned `[profile.release]` (`opt-level = "s"`, thin LTO, stripped symbols), cutting release binary size from 67.5 MB to 35.8 MB (-47%).
- **Live Swarm streaming & pre-merge verification (`c76b9ae`):** Added live `--partial-messages` streaming into Swarm member `live_stream` and the Inspector live output card, plus optional pre-merge `check_cmd` verification (`Verify & Merge` in the Swarms Inspector and `merge_member`).
- **Showcase & test stability (`c76b9ae`, `d14fd0e`):** Refreshed `site/index.html` for v1.0 Swarms and fixed a race condition in `recode-bots` parallel integration tests.

---

## [1.0.0] - 2026-12-07

### Highlights & Reliability
- **`recode-line@v1` final `result` guarantee (`#95`):** Emits a bounded terminal `result` line (`subtype: "error_during_execution"`, `error_code: "output_too_large"`) when serialized `stream-json` output exceeds `MAX_LINE_BYTES` (1 MiB), dropping oversized `res.result` payloads if needed so readers never see a stream end without `result` (`44cfd93`).
- **Inline & code-block copy in chat UI:** Added one-click copy (`⧉`) controls for inline code values, standalone hex/base58 addresses, external links, and fenced code blocks (`Copy`) in `dashboard.js`, without polluting `textContent` or splitting URLs/paths (`2f3bb1f`).
- **Live Swarms hardening & footprint optimization:**
  - Added bounded 4 KiB child `stderr` draining (`read_stderr_tail`) so worker stderr pipes cannot block execution, surfaced structured `OutMessage::Result` errors, and broadcast real-time tool-activity updates over SSE (`2f3bb1f`).
  - Added git worktree `member_diff` and `merge_member` round-trip test coverage (`2f3bb1f`).
  - Switched `swarms.js` and `swarms.css` to on-demand relative loading (`ensureSwarmsLoaded`), updated service worker cache (`recodeing-browser-os-v17`), and added `swarms.test.cjs` to `scripts/check.sh` (`2f3bb1f`).
- **Documentation & cleanup:** Closed stale PR `#110` (`brew/v0.9.2`), refreshed `README.md`, `docs/SWARM_GUIDE.md`, `docs/COMPETITIVE_GAPS.md`, `docs/LAUNCH_CHECKLIST.md`, `CHANGELOG.md`, `docs/V1_RELEASE.md`, and the `docs-site` Fumadocs index (`8e18f19`).

---

## [0.9.8] - 2026-12-07

### UI & Branding
- **Hex-hive Swarms icon & member crest medallions:** Upgraded `#nav-swarms`, `.sw-brand-icon`, empty-state hero badge `.sw-hero-logo`, and per-member hexagonal crest avatars (`createAvatarSvg`) using CSP-safe `createElementNS` SVG geometry (`dc880d4`).

---

## [0.9.7] - 2026-12-06

### Added
- **Interactive Multi-Agent Swarms (`/swarm` & Swarms rail view):** Added the Coordinator + dynamic worker runtime (`swarm_runtime.rs`, `swarm_api.rs`, built-in `swarm` agent tool), public `@mention` board with reactive worker wakeups, isolated `share` and `branch` git worktrees, live Flow & Mentions canvas graph with step replay scrubber, Capture visual verification timeline, Inspector diff/merge drawer, and disk persistence under `<data_dir>/swarms/` (`c97b28d`, `1962f0e`).

---

## [0.9.6] - 2026-12-06

### Added
- **Codex-style cached update notifications & `recode update --check`:** Added daily cached bare `HEAD` release checks (`RECODE_NO_UPDATE_CHECK=1` / `ui.check_updates = false` opt-out, zero tracking headers) and non-mutating `--check` inspection alongside `recode update` (`8ebe43a`).

---

## [0.9.5] - 2026-12-06

### Added & Fixed
- **Live spend & cache telemetry (`recode top`):** Surfaced real-time session spend, prompt cache hit rate, and channel cost breakdown in `recode top` (`4f76980`).
- **CI, Docs & Release builds:** Fixed `dashboard_cli` test hang, deployed static `docs-site` on GitHub Pages, and mounted Cargo cache subdirs so `rust:1-alpine` Linux musl release builds keep `rustc` (`6640b64`, `80ade8f`).

---

## [0.9.0] - [0.9.4] - 2026-12-01 to 2026-12-06

- **Performance & cost waves:** Eliminated `orbd` daemon polling storms, reused helper sessions, deduplicated diffs, tightened prompt cache hygiene, added single-phase `patch` editing, cliff compaction, deferred MCP loading, APFS CoW sandbox staging, and static Docs export (`03746e2`, `f8b66ea`, `7dd466f`, `cac83a4`).
- **QA & Automation tooling:** Added split-screen QA checklist TUI, headless `snapshot`/`act`/`find`/`cell` engine (`recode mcp serve`), Bots, Pressings gallery, Trace Vault redacted dataset exports, Looks & 24 live wallpapers, and Uphill/Climb score targets (`165ab98`).
