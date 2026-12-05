# SDD ledger — plan: docs/design/2026-12-04-pressings-slice-1-plan.md
Spec: docs/design/2026-12-04-pressings.md (approved 2026-12-04)
Executor: inline (executing-plans), owner said "do what is best" -> native
Pre-flight:
- T1→T2,T3: Press/PressingId/PressError/blobs::put consumed as declared. T3 adds PressError::Edit (plan already says so). OK.
- T3→T4: Summary.delete_requested_by + open_file NotFound when deleted; T4 un-ignores the T3 test. OK.
- T5→T6: saved_port defined in ops.rs then moved to instance.rs. OK (same crate).
- T5→T8,T9: tool_defs/is_tool/file_paths/ops::call/ToolEffect. OK.
- T6→T7: /api/pressings shape {pressings,counts:{all,page},recent} = sidebarCounts input. OK.
- T6→T10: saved_port(dir)/gallery_token(dir) take the pressings dir; dashboard has Dirs.data → instance::paths(data).dir. OK.
- T7→T10: message types recode:pressings:ask / recode:pressings:theme. OK.
Task 1: Ruling: base64 is already a workspace dependency at 0.23, so no new version is added — the plan said add 0.22 only if absent — none
Task 1: complete (commits 8b513c7..cbd95b4, tests: env CARGO_INCREMENTAL=0 cargo test -q -p recode-press --test it store → test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.05s)
Task 2: Ruling: removing a path the pressing doesn't hold is ignored, not an error — matches how Claude's artifacts treat remove — an agent typo in remove goes unnoticed
Task 2: Ruling: the 256-file limit counts the files one publish names, not the files the version ends up with — the spec says 'per publish' — a version could grow past 256 through republishes
Task 2: complete (commits cbd95b4..34a7daf, tests: env CARGO_INCREMENTAL=0 cargo test -q -p recode-press --test it → test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.09s)
Task 3: Ruling: a_deleted_pressing_is_not_listed_and_its_files_are_not_found is written in Task 4, not as an #[ignore] test here — it calls request_delete/confirm_delete, which don't exist until Task 4, so an ignored copy can't compile — none; the test lands one task later
Task 3: Ruling: get, read_text and open_file all answer NotFound for a deleted pressing (the brief only says so for open_file) — one rule is simpler for agents, and the gallery's deleted view uses list(deleted: true) — the gallery can't open a deleted pressing's detail before restoring it
Task 3: Ruling: one line longer than the 256 KiB read cap is returned cut at a character boundary and the next read starts at the line after it — the cap must hold and a byte offset isn't in the interface — the rest of a giant one-line minified page can't be read through read_text (Limits note in PRESSINGS.md)
Task 3: Ruling: an edit re-checks the size limits and, for index.html, the doctype, after the edits — the publish rules must hold for every version, however it was made — none
Task 3: complete (commits 34a7daf..c4caf32, tests: env CARGO_INCREMENTAL=0 cargo test -q -p recode-press --test it → test result: ok. 28 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.25s)
Task 4: Ruling: purge spares blobs written in the hour before now_ms, and blobs::put refreshes an existing blob's modified time — a publish stores blobs before committing the version that names them, so the 24-hourly purge in `press serve` could delete a blob a publish is about to name (data loss) — tests purge_spares_a_blob_written_moments_ago and storing_an_old_blob_again_makes_it_fresh (the latter seen RED with the refresh removed); cost if wrong: orphan blobs live up to one purge cycle longer
Task 4: Ruling: purge also removes leftover .tmp- files older than the grace hour — crash leftovers from blobs::put would otherwise pile up forever — none
Task 4: complete (commits c4caf32..b6c928f, tests: env CARGO_INCREMENTAL=0 cargo test -q -p recode-press → test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s)
Task 4: note: task-done's tail shows the doc-test line; the it binary ran 37 passed (t4.log)
Task 5: Ruling: publish_pressing refuses any files[].path that resolves (after symlinks) inside the Pressings folder — otherwise an agent could publish gallery.token as a page and read it back, defeating "the token never reaches a transcript" — test no_result_or_error_contains_the_gallery_token asserts the refusal; cost if wrong: none for real pages
Task 5: Ruling: list_pressings and get_pressing results carry a url per pressing (brief didn't fix their shape) — an agent needs the link to hand to the person — none
Task 5: Ruling: added test delete_pressing_only_asks (not in the brief) — pins that the agent tool hides nothing — none
Task 5: complete (commits b6c928f..cce575f, tests: env CARGO_INCREMENTAL=0 cargo test -q -p recode-press --test it → test result: ok. 47 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.25s)
Task 6: Ruling: the brief's test command `cargo test ... --test it serve instance` cannot run (cargo takes one filter) — ran the whole `--test it` binary instead — none
Task 6: Ruling: /api/wait watches data_version through a second Press connection — data_version only changes for commits from other connections, so the gallery's own writes (made through the server) would never wake other galleries — none
Task 6: Ruling: added tests the_gallery_shell_has_its_policy, the_list_carries_counts_and_recent, an_upload_publishes_as_you (routes the gallery uses), and Press::count(kind) for the sidebar counts — the brief's routes needed them — none
Task 6: security review (fresh security-reviewer): no CRITICAL/HIGH. Re-graded by effect and fixed:
Task 6: Ruling: the port lives in <dir>/port, which survives a clean stop; server.json (removed on stop) stays the running record and the crash fallback — the plan removed server.json, the only port record, so every restart moved the port and broke links agents had given out, against the spec's "the port stays put" — test a_clean_restart_keeps_the_port RED→GREEN
Task 6: Ruling: publish_pressing also refuses a file whose bytes contain the gallery token — a copy or hard link outside the folder passed the path check — test a_copy_of_the_token_is_refused RED→GREEN
Task 6: Ruling: ensure_running starts the server with env_clear() plus HOME, PATH, TMPDIR, RECODE_HOME, XDG_*_HOME only, in the pressings folder, stderr to <dir>/serve.log (0600) — no provider key reaches the long-lived server, and its errors are no longer lost — unit test the_server_gets_only_the_environment_it_needs RED→GREEN; cost if wrong: a setting that needs another variable must be added to PASSED_ENV
Task 6: Ruling: serve::run retries the lock 12 × 25 ms before stepping aside — running() probes by taking the lock, so a starting server could mistake a probe for another server and ensure_running would time out — test a_probe_during_start_does_not_turn_the_server_away RED→GREEN
Task 6: Ruling: reviewer item 7 (/api/wait on async threads holding the publish mutex) stands as is — wait uses the separate watch connection, whose mutex a publish never holds; data_version is microseconds — none
Task 6: minor (deferred): content files are read whole into memory per request; stream them or cap concurrency
Task 6: minor (deferred): frame-ancestors allows any 127.0.0.1 port; name the dashboard's port once it is known
Task 6: minor (deferred): an upload can use ~250 MiB; cap concurrent uploads at one
Task 6: minor (deferred): immutable caching keeps a deleted version in the browser cache; /healthz shows the pid; secret_eq is hand-rolled like the dashboard's; an existing pressings folder or token file is not re-tightened to 0700/0600; serve.log has no rotation
Task 6: minor (deferred): the 308 from /p/{id}/v/{n} drops ?theme=
Task 6: complete (commits cce575f..868bf3d, tests: env CARGO_INCREMENTAL=0 cargo test -q -p recode-press --test it → test result: ok. 66 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.69s)
Task 7: Ruling: the New menu has two upload items, "Upload files" and "Upload a folder" — one file input cannot take both several files and a folder (webkitdirectory makes it folder-only) — none
Task 7: Ruling: gallery-model.js also exports modeFromColor, placeUploads and uploadTitle (tested) — the theme message carries colours, not a mode, and the iframe needs ?theme=light|dark; uploads need index.html at the top — none
Task 7: Ruling: relativeTime says "1 day ago" (singular) — reads like a person wrote it — none
Task 7: Ruling: added tests "every element the script looks up is in the page" and "the gallery never writes HTML from data", each seen RED by breaking the page on purpose — titles are agent-written and the gallery holds the token — none
Task 7: note: drafted while Task 6's security review ran; RED seen in the worktree against the placeholders (6 fail) before the drafts were copied in
Task 7: complete (commits 868bf3d..35b856b, tests: node --test crates/recode-press/tests/gallery.test.cjs → # duration_ms 41.632833)
Task 8: Ruling: `recode press stop` uses a new instance::stop(data_dir) (a plain loopback POST, then waits for the lock to go) instead of reqwest in the recode crate — the Mac app's "Stop Serving Pressings" (Task 10) reuses it, and recode needs no new dependency — none
Task 8: Ruling: Publish skips hidden files (such as .DS_Store) and linked folders when walking a folder, defaults the title to the file or folder name, and accepts no paths with --id/--remove — validate_path refuses dot-files, so one .DS_Store would fail every folder publish — test publish_a_folder_keeps_its_layout
Task 8: Ruling: an MCP client name is cut to its first line, without control characters, at most 60 characters, before it becomes the author — a name with a newline would fail every publish (authors are one line) — test an_odd_client_name_still_publishes
Task 8: Ruling: `recode press mcp` keeps serving MCP when the gallery server fails to start (prints why on stderr) — the tools work without it; only url.local is affected — none
Task 8: note: TDD slip — the CLI tests were written before press.rs but not run RED first; checked afterwards by removing the count-before-read check: publish_refuses_a_folder_over_256_files_before_reading went RED with "Permission denied", then GREEN restored
Task 8: note: docs/MCP_GUIDE.md and spec link docs/PRESSINGS.md, written in Task 11
Task 8: complete (commits 35b856b..f7a1f17, tests: sh -c 'CARGO_INCREMENTAL=0 cargo test -q -p recode --test press_cli && CARGO_INCREMENTAL=0 cargo test -q -p recode-press --test it' → test result: ok. 70 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 8.07s)
Task 9: Ruling: file_paths_reach_the_gate_as_reads uses gate.deny_secret_reads with a .env file instead of "a gate rule that blocks reads outside the project" — no such gate feature exists (rules match input text, not CallFacts; the only read check is the secret-read guard), and a rule on files.0.path would pass without the facts; seen RED by passing empty reads — none
Task 9: Ruling: main.rs opens Pressings after the guidance block, outside the `!args.no_save` block that holds set_memory_dir, and reports a failure as a startup notice ("[pressings unavailable: …]") in the TUI, stderr otherwise — --no-save is about the conversation, not pages the person asks for; a raw eprintln would break the TUI — a --no-save run can publish pages
Task 9: Ruling: added a_recode_session_can_publish_a_pressing (press_cli.rs), a real `recode -p` session with a scripted model, seen RED ("No pressings yet.") before the main.rs wiring — the brief's tests cover the agent crate only, not that sessions get the tools — none
Task 9: Ruling: call_pressing returns Stop when the turn was cancelled before the tool ran, like external tools — publishing after an interrupt would surprise the person — none
Task 9: complete (commits f7a1f17..81ea522, tests: sh -c 'CARGO_INCREMENTAL=0 cargo test -q -p recode-agent && CARGO_INCREMENTAL=0 cargo test -q -p recode --test press_cli' → test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.56s)
Task 10: Ruling: the session route is POST /api/pressings/session, not GET — browsers (WebKit included) leave Origin off same-origin GETs, so a GET behind require_origin=true would always be refused; the dashboard's other origin-checked reads (files/read, ci-logs) are POST for the same reason — none
Task 10: Ruling: frame_origin() puts pressings_origin into frame-src only when it is exactly http://127.0.0.1:<1-65535>; anything else leaves frame-src 'self' (tested with "http://evil.example; script-src *") — the value lands in a CSP header — none
Task 10: Ruling: dashboard autostart has three outcomes (press::dashboard_plan, unit-tested): --demo → no view; --mock or RECODE_PRESS_AUTOSTART=0 → use a server that is already running, start none; otherwise start one — --mock dashboard tests (dashboard_cli.rs, dashboard-browser.cjs) would each leave a detached Pressings server running in a deleted temp home — a person running a --mock dashboard must start Pressings themselves
Task 10: Ruling: RecodePressings.open(panel, {apiHeaders, showChat, composer}) takes the dashboard's pieces as a second argument, and the module exports create(deps) for Node — keeps the view testable without dashboard.js — none
Task 10: Ruling: "Ask an agent" keeps a draft already in the message box (puts the starting line before it, once), and dispatches one input event so the box resizes; nothing else — overwriting a half-written message loses the person's words — none
Task 10: Ruling: when the session has no origin the view shows the server's message if any, else "Pressings isn't running on this Mac. Run `recode press serve` …"; the browser demo stub answers {origin:null, message:"Pressings isn't available in the demo."} — the view cannot tell a demo from a stopped server — none
Task 10: Ruling: extra tests in pressings-view.test.cjs: framing + theme on load, no-origin message, no HTML from data; the origin guard was seen RED by removing the origin check — none
Task 10: Ruling: the Swift change factors bundledRecode() and recodeEnvironment() out of startServer so `press stop` runs with the same RECODE_HOME/launch.conf environment; the result shows in a sheet; checked with swiftc -typecheck — stopping a different data folder's server would do nothing — none
Task 10: note: the session tests open a Press in the temp home first, because a dashboard gets an origin only after the server made its folder (first run gave 500 from gallery_token on a missing folder)
Task 10: note: browser_os.js rebuilt with scripts/build-ui.sh; the committed source rebuilds to the committed bundle byte for byte, so the diff is the stub only
Task 10: note: cargo fmt --all --check reports diffs in orbd/runner/src/daemon.rs, not touched by this branch
Task 10: fixed a Task 9 regression found by scripts/check.sh — skills_cli's discovery_refuses_too_many_or_invalid_skills_without_selecting_a_subset and reviewed_skill_snapshot_is_used_only_when_the_fingerprint_still_matches failed ("state" folder exists after a refused run) because main.rs opened Press (making <data>/pressings) at every session start. Now Agent::set_pressings_folder(data) opens it on the first Pressings call (pressings::Source::Folder); new test the_pressings_folder_is_made_only_when_a_tool_runs RED (no such method) → GREEN; skills_cli 17/17, press_cli 6/6
Task 10: Ruling: this replaces the Task 9 ruling's startup notice — an unopenable Pressings folder is now an error on the Pressings call itself, not a notice at start — a broken folder is found later, but only by a session that uses it — none
Task 10: note: check.sh run 1 exited 101 on the two skills_cli tests above, everything else green; disk fell to 3.8 GiB, so the worktree's debug build cache (18.4 GiB, mostly stale test binaries) was removed with cargo clean --profile dev after confirming nothing ran from it; also stopped the Task 6 background task bdq2rlfxm whose hung test (PID 35463) the earlier kill had not ended
Task 10: note: scripts/check.sh run 2 (after 4e4e987) exit 0; log t10-check2.log
Task 10: complete (commits 81ea522..4e4e987, tests: sh -c 'CARGO_INCREMENTAL=0 cargo test -q -p recode-server --lib pressings && node --test crates/recode-server/tests/pressings-view.test.cjs && CARGO_INCREMENTAL=0 cargo test -q -p recode --bin recode the_dashboard_starts && CARGO_INCREMENTAL=0 cargo test -q -p recode-agent --test pressings' → test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.11s)
Task 11: Step 1: scripts/check.sh exit 0 (t10-check2.log) and scripts/lint.sh exit 0 (t11-lint.log)
Task 11: fixed: in WebKit a sandboxed page's fetch("data.json") failed ("TypeError: Load failed"; securitypolicyviolation connect-src) because WebKit matches connect-src 'self' against nothing for an opaque origin; own script/style/image loaded fine. connect-src now names the pressing's folder (csp::content_policy(own_files), http://127.0.0.1:<port>/p/<id>/) and drops 'self'; test serve::a_page_may_connect_only_to_its_own_files RED → GREEN, recode-press 71/71; WebKit recheck: data arrives, sessionStorage blocked, API blocked by CSP, own script/style/image load
Task 11: Ruling: connect-src is the pressing's own folder only, not 'self' plus the origin — the spec says a page may fetch its own files; naming the folder also stops a page reaching /api or another pressing's files in Chromium, where 'self' had allowed both (the token and missing CORS still protected them) — a page cannot fetch another pressing even if it knows the id
Task 11: note: spec/recode-pressing-v1.md's sandbox block now shows connect-src <own files> with the reason
Task 11: fixed: in WebKit a gallery card's title was squeezed to 10px and clipped — the card button's implicit auto column grew to 236px inside a 223px button, so the 16:10 thumb came out 148px tall instead of the 140px the card had sized for. .card now has grid-template-columns: minmax(0, 1fr); WebKit recheck with the real CSS: thumb 140, title 18, not clipped
Task 11: Ruling: the regression test for the card fix reads gallery.css (gallery.test.cjs "a card's column is the card's own width", RED → GREEN) — the repo has no layout-test harness, so the real proof is the scratch WebKit measurement recorded above — a different CSS change that brings the overflow back would pass the test
Task 11: Steps 3-6: owner said yes to all three real-model runs. Run 1 (scratch home acc-home): all three published, but Claude Code and Codex pages were credited "an MCP client"
Task 11: fixed: both Claude Code 2.1.335 and Codex 0.174.0 speak stateless MCP 2026-07-28 (captured with a stdin shim): no initialize, server/discover first, clientInfo in every request's _meta; author_of read only peer_info() (set by initialize). Now uses RequestContext::client_info() (request _meta first, initialize as fallback); test mcp::a_stateless_client_is_named_from_each_request (Codex's captured lines) RED ("an MCP client") → GREEN, recode-press 72/72. Run 2 (fresh home acc2-home): authors Recodeing (sonnet), claude-code, codex-mcp-client
Task 11: note: run 2 repeated all three model calls (6 small sonnet/Codex runs in all, plus one one-word Codex call to capture its messages) so the screenshot and docs come from one clean store
Task 11: Step 7: run 2 store lists 3 pressings, authors Recodeing (sonnet), claude-code, codex-mcp-client; gallery in ego-browser shows 3 cards, token in neither URL nor DOM after load; each card opens its page in the frame (snapshot shows each page's heading); screenshots in scratchpad accept/ego/
Task 11: fixed: a labelled live version lost its "live" marker (Codex labelled its v1 "Initial publication", and the row showed only the label), so with several versions a person could not tell which was live before Restore. New model function versionCaption(version, liveNumber) → "live · <label>"; test "a version's caption says it is live even when it has a label" RED → GREEN, gallery tests 11/11; ego-browser recheck: "v1 live · Initial publication"
Task 11: Step 8: docs/PRESSINGS.md finished with the real authors (Recodeing (sonnet), claude-code, codex-mcp-client), the versions checked, the --mcp-config JSON form that ran, gallery.token (the draft said token), the connect-src change, and a Limits line on unnamed clients; MCP_GUIDE.md author line updated; docs/README.md index row added
Task 11: Ruling: the guide keeps `claude mcp add pressings -- recode press mcp` though acceptance ran the --mcp-config form — the plan forbade touching the owner's real Claude Code config, and both forms register the same command and args — if claude mcp add quoted args differently, the first line of the guide would fail and need the JSON form instead
Final: note: first reviewer dispatch (model fable) stopped on a usage limit (resets Dec 6); re-dispatched on opus, the next most capable model available
Task 11: Step 1 (again, at f6fdd2c): scripts/check.sh exit 0, 130 green suites (t11-check.log); scripts/lint.sh exit 0 (t11-lint2.log)
Task 11: complete (commits 4e4e987..f6fdd2c, tests: sh -c 'CARGO_INCREMENTAL=0 cargo test -q -p recode-press && node --test crates/recode-press/tests/gallery.test.cjs' → # duration_ms 44.612708)
Final: review by a fresh opus reviewer: no Critical; Important I1-I5; 16 Minor. Re-grade: I1-I4 stand as Important (a person hits each); I5 (no recode_core::Coded) kept Important though it has no runtime effect, because it breaks AGENTS.md hard rule 11; Minor 10 (read/get/list descriptions do not say their content is untrusted) raised to Important: AGENTS.md hard rule 9, and a prompt-injection path between agents. The other 15 stay Minor.
Final: fixed I1 publish_pressing read every file before the count/size limits (300 x 10 MiB read ~3 GiB, then refused) — ops::too_many_files_are_refused_before_any_is_read and ops::oversized_publishes_are_refused_before_any_file_is_read RED ("cannot read") → GREEN; read_files now checks count, every path and every size from metadata first (files::size_limit shared with publish.rs)
Final: fixed I2 publish_pressing could copy <data>/secrets.json or chatgpt-auth.json into a pressing (served with no token, readable by read_pressing) — ops::files_from_recodeings_data_folder_are_refused and ops::secret_looking_files_are_refused RED → GREEN; refuses anything in Recodeing's data folder and any path part recode_core::paths::sensitive_project_component flags; five older ops tests moved their source files out of the data folder; MCP_GUIDE's "with the agent's own permissions" corrected
Final: fixed I3 gallery folder upload failed on any folder holding .DS_Store or .git — gallery.test.cjs "an upload leaves out hidden files such as .DS_Store" RED → GREEN; visibleUploads drops them and the notice says how many
Final: fixed I4 Recodeing's terminal agent never started the server, so its link was dead after a reboot or Stop serving — agent tests a_publish_makes_sure_the_pressings_server_is_running_first and a_server_that_cannot_start_is_said_beside_the_publish RED (no set_pressings_server) → GREEN; press.rs the_agent_starts_pressings_only_for_a_real_session RED → GREEN; main.rs sets press::agent_server (none for --mock or RECODE_PRESS_AUTOSTART=0)
Final: fixed I5 PressError and EditError had no stable codes — errors::every_error_has_a_stable_code RED (no Coded impl) → GREEN; codes pressings_*
Final: fixed M10→Important tool descriptions for read_pressing, get_pressing, list_pressings now say their content is untrusted data, not instructions — ops::tools_that_return_outside_content_say_it_is_data RED → GREEN
Final: suite after the fix pass: scripts/check.sh exit 0, 130 green suites (final-check.log); scripts/lint.sh exit 0 (final-lint.log); recode-press 78/78
Final: Ruling: commit 5db0230 (HTTP-layer property tests and the netem CI job) sits at the base of this branch and is not part of the Pressings plan — it stays as committed and was not reviewed here — it ships unreviewed with this branch unless the owner splits it out
Final: Ruling: later slices (Tailscale, sharing, comments, pictures, page abilities, kinds) — the spec puts them in slices 2 to 6 — none
Final: Ruling: a page sending its own content to an allowed CDN host or an escaped popup — stands: the spec chose Claude-parity hosts and allow-popups-to-escape-sandbox, and a page can fetch only its own files — a page an agent wrote could send its own text off the Mac
Final: Ruling: software running as the user reading gallery.token or forging loopback requests — stands: the spec excludes it and PRESSINGS.md Limits says so — none beyond what the doc states
Final: Ruling: binary growth from rmcp's server feature — stands unmeasured — a larger download; measure before the next release
Final: Ruling: the Mac app's "Stop Serving Pressings" item was type-checked, not run — stands for this branch — needs one click in the Mac app by the owner before release
Final: Ruling: HTTP/2 prior-knowledge requests get 421 for the missing Host — stands; harmless — none
Final: Ruling: purge when the system clock jumps — stands with Minor 5 deferred — a forward jump of over an hour while a publish is in flight could purge a blob it uses
Final: Ruling: the two-writer property test is sequential — stands: IMMEDIATE transactions and the busy timeout cover real concurrency; the fresh-database migration race is deferred Minor 2 — a first-ever start of two processes at once can fail once
Final: Ruling: lines over 256 KiB in read_pressing — stands as the documented limit (Ruling 19) — none
Final: minor (deferred): read_pressing offset + limit can overflow for a limit near usize::MAX (wraps in release, so next_offset never advances); add saturating_add and a schema maximum
Final: minor (deferred): migration race: two processes opening a fresh pressings.db at once can re-run migration 1 and fail once with "table already exists"
Final: minor (deferred): the gallery's page frame has no sandbox attribute, so a page can navigate its frame to the gallery URL and sign the gallery tab out
Final: minor (deferred): content CSP still allows 'self' for script, style, img, font, media and worker, so a page that knows another pressing's id can run that pressing's scripts; three docs say a page cannot read another pressing
Final: minor (deferred): purge race: a re-store of the same bytes between purge's time check and its unlink can leave a version naming a deleted blob
Final: minor (deferred): recode press open puts the permanent token in browser history (fragment included); no rotation
Final: minor (deferred): the dashboard waits for ensure_running (up to 5 s) before it binds, against the 10 ms dashboard-ready rule
Final: minor (deferred): after Stop serving in the dashboard view nothing in the dashboard restarts Pressings, and the gallery keeps polling the stopped server every 2 s
Final: minor (deferred): expect outside tests in ids.rs:21, blobs.rs:30 and serve/mod.rs:216 without a comment proving they cannot fail
Final: minor (deferred): recode press publish: an unreadable subfolder says "cannot list" instead of the count refusal, and a server that cannot start fails the whole CLI publish
Final: minor (deferred): Press::get and the API list read through several statements without one read transaction, so a concurrent publish can mix versions
Final: minor (deferred): the gallery upload reads and base64-encodes every file before the server's limits apply (a big folder waits, then gets 413)
Final: minor (deferred): doc nits: DASHBOARD.md says pages are sandboxed "by the gallery" (it is the server's CSP); PRESSINGS.md Limits does not say versions are never pruned or that 64 MiB is per publish
Final: minor (deferred): a failure to read gallery.token is swallowed, which turns off the token-bytes check
Final: minor (deferred): reads_as_html accepts "<!doctype htmlx"

## After the review (Dec 4)

The owner had four deferred minors fixed before the merge and moved 5db0230 off the branch.

- Fixed (deferred minor: a failure to read gallery.token was swallowed): a token file that exists but cannot be read now refuses a publish from files — ops::a_token_that_cannot_be_read_refuses_the_publish RED → GREEN (332e072)
- Fixed (deferred minor: the page frame had no sandbox attribute): the gallery's page frame is sandbox="allow-scripts" — gallery.test.cjs "the page frame lets a page run scripts and nothing else" RED → GREEN; a page that sends its frame to the gallery with a made-up key signed the gallery out in Chromium before the fix and left the key alone after it, in Chromium and WebKit, and a page's fetch of its own files still worked (abf4562) — cost: inside the gallery a page's links that leave the page or open a new tab do nothing
- Fixed (deferred minor: reads_as_html accepted "<!doctype htmlx"): the doctype name must end in whitespace or ">" — publish::the_doctype_must_end_after_html RED → GREEN (8c9cfed)
- Docs (deferred minor: three docs said a page cannot read another pressing): PRESSINGS.md, TOOLS.md and the contract now say a page that knows another pressing's id can run that pressing's scripts and read its images and style sheets (ef38e5a)
- 5db0230 (HTTP-layer property tests, the netem CI job) moved to its own branch, model-http-tests. The Pressings commits were replayed onto main without it, each with the same change; c4caf32's replacement, 62e5ef3, declares hegeltest for the workspace and ignores .hegel/ itself, since Pressings' tests use it.
- Follow-up (owner, Dec 4): the page frame is now sandbox="allow-scripts allow-popups", never allow-popups-to-escape-sandbox. Checked in Chromium (ego-browser) and WebKit: a target=_blank link opens a new tab; that tab runs sandboxed (origin null, storage blocked) while the gallery opened on its own has a real origin and storage; the gallery keeps its key and stays signed in. Before the change, the same link opened nothing in either engine.

## Slice 2 list

- Page files are served to any origin, so any site can load another pressing's images and style sheets. Fix this before Tailscale or sharing ships. Likely fix: Cross-Origin-Resource-Policy: same-origin on page files.

## Commit hashes after the split

The hashes above were written before 5db0230 left the branch, which gave every Pressings commit a
new hash. 5db0230 itself was the base of Task 1; the base is now main (05686af).

| Before | After |
| --- | --- |
| 1d7f6c4 | f523b08 |
| 8b513c7 | 160554c |
| cbd95b4 | a8046b9 |
| 34a7daf | a9b62cb |
| c4caf32 | 62e5ef3 |
| b6c928f | 1acce19 |
| cce575f | 6ef2749 |
| 868bf3d | b8c2325 |
| 35b856b | 9c9b6d8 |
| f7a1f17 | db0e912 |
| 81ea522 | 1b5ee4a |
| 3b8dc31 | 45b93c3 |
| 4e4e987 | 3de17e7 |
| 86e8b07 | adc258a |
| 736697d | de33eaa |
| 49734b2 | a099795 |
| 984a026 | 120f877 |
| f6fdd2c | 3209e39 |
| 865a307 | 161e0a5 |
| db1438a | 332e072 |
| 9a58cec | abf4562 |
| f57d197 | 8c9cfed |
| 52e0165 | ef38e5a |
