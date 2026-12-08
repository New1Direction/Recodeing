# Recodeing-chan

An optional original studio mascot, inspired by [Gemini-chan](https://github.com/OrangeOrcaDraws/gemini-chan-antigravity-pet). The vector character and implementation are original; no upstream images, videos or software were copied.

## Use

1. Start `recode dashboard --demo` or open Recodeing.app.
2. Click the small headphones button beside Models in the workspace header.
3. Send a task. Chan reacts to the main session's actual line events. Click the character to give a headpat. Click × or the toolbar button to hide her.
4. On macOS, click ↗ to open or close the independent floating desktop panel. Drag its title bar to move it. Closing it leaves the in-app companion active.

The character has animated idle, thinking, reading, searching, coding, running, waiting, responding, completed, error, stopped, sleeping and headpat poses. Context and take cost show observed meter values only. A finished turn is not proof that the code works: inspect the receipt and checks. Unknown values show a dash.

## Architecture

The optional UI is loaded on demand. It consumes the existing dashboard's `recode-line@v1` events; it does not call the model, open another session or poll a provider. Parallel tools are tracked by call ID with a bounded map. Nested helper messages are ignored. An approval takes priority over ordinary work, but the companion has no way to approve anything. The native panel gets only a whitelisted pose and three numeric-or-null meter fields through the existing local WebKit bridge. It has no native message handler of its own. The panel closes on project switch or main-page reload. No conversation text, tool input/output, paths, credentials, provider keys or usage analytics are persisted or sent.

No npm or Cargo dependencies, prompt changes, tool permissions, kernel changes or new endpoints capable of changing agent state. CSS and the vector art are bundled locally. The companion is disabled on each page load and respects reduced-motion preferences.

## Limits

The companion follows the currently displayed main dashboard session, not every independent TUI, bot, helper or swarm worker. If enabled mid-turn, it knows only the current coarse status until new events arrive. It does not infer test success, provider quota or unseen usage. A separate floating window is macOS-only; other platforms use the dashboard panel. No external artwork, generated video loops, audio, toy physics or automatic launch are included.

## Verification

`node --test crates/recode-server/tests/recodeing-chan.test.cjs` checks the event projection, parallel tools, unknown meters, waiting, cancellation, nested events and sanitized desktop snapshots. The dashboard and native Mac panel also need a visual smoke test: open the demo, toggle, send a task, close, reopen, float, move, switch project, and verify reduced motion.
