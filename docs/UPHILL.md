# Uphill: Recodeing's own scores

[Uphill](https://github.com/wevm/uphill) runs a set of scripts, scores each measurement from 0 to
100 against a target, and lists the changes worth the most points. Recodeing measures itself with
it, so a change that makes the app slower, heavier or less correct shows up as a lower score.

## What is measured

The configuration is `.agents/uphill/uphill.yaml`. Each metric's comment there says what it
measures and where its target comes from.

| Category | Metrics |
| --- | --- |
| Footprint | Bytes the page loads before it is usable, bytes of each file it loads, the release binary's size, and the count of third-party crates |
| Speed | How long `recode --version` and `recode --help` take, how long `recode dashboard` takes to print its link, and how long the dashboard takes to answer a request |
| Correctness | Each server test, each test of the page's scripts, and each Rust source file checked for `unwrap`/`expect` and for clippy findings |

The scripts start `recode dashboard` on the mock provider, with the home folder, Recodeing's state
folder and the temporary folder all in a new temporary folder. A run never touches your real
home, a real model or the network.

## Run it

Install Uphill 0.0.14 or later (its install script, `npx uphill`, or a release from GitHub), then
from the repository:

```sh
# Score every category and list the changes worth the most points.
uphill

# Score only one category.
uphill speed

# After a change: what got worse than the recorded baseline.
uphill --compare HEAD --compact
```

Each run writes `.uphill/report.html`, a page with a gauge per category, and `.uphill/report.json`.

## Change a target

Targets are in `.agents/uphill/uphill.baseline.yaml`, one `target:` per metric, such as
`first-load: { baseline: 968741B, target: 150kB }`. Edit the number, run `uphill`, and the scores
move. `uphill --update` records the current values as the new baseline, and keeps the targets.
After a change to a target or a metric's description, run `uphill rules --write`: AGENTS.md loads
the rules from `.agents/uphill/rules.md`.

## Project scores: the scores inside Recodeing

Project scores shows any project's Uphill scores inside the dashboard. Open the command palette and run
**Project scores**. It reads the project's last report, `.uphill/report.json`, and shows:

- the project score, and each category and metric with its value, its target and its score;
- the worst items of each list, with the note the tool wrote, such as the failing test's message;
- the changes worth the most points, each with **Improve this**;
- what changed since the baseline.

Each size, time and count has its target in a box. Type an exact target, such as `120kB`, and the
line under it says where the value stands against it ("968.7 kB now: 8.1× over 120 kB"). **Save**
writes it to `uphill.baseline.yaml`. If the file's target changed since the report, nothing is
saved and the sheet says so. **Run all**, or **Run** beside a category, runs `uphill` in the project and
shows its output as it goes; **Stop** ends it and every script it started.

**Improve this** puts one opportunity in the message box: where it is, its value and target, and
the command that checks the result. What the project's files say about it (the metric's rule, the
tool's note, the worst items) goes in a block marked as data from the project, one line each, cut
at 200 characters, so a report cannot write instructions into the message. Nothing is sent until
you send it, so you can change the ask first. A project without an Uphill setup gets **Ask the agent to
set it up**, which asks for proposed metrics and targets to approve before anything is committed.

It runs `uphill` with the environment the agent's commands get: `PATH`, `HOME`, the locale and
proxies, never a key, token or secret. Its output is redacted line by line before the page sees
it; a private-key block is dropped whole, and a line is cut at 2,000 characters.

## Limits

The scripts run on macOS: request times come from ApacheBench (`ab`), which macOS includes, and
the first run builds the release binary, which takes several minutes. Times depend on the machine,
so the speed targets were set on one Apple Silicon Mac and compare well only on similar machines;
sizes, counts and checks are exact anywhere. The correctness category runs the server's tests and
clippy on every Recodeing crate, about two minutes once Cargo has built them. The binary-size
target is an estimate made before anyone tried to shrink the binary.

Project scores shows a value against a typed target, not the score it would get: Uphill scores it on the
next run. It saves targets only to a YAML baseline file in the shapes Uphill writes and its
documentation shows; for anything else, such as a TOML setup or a quoted value, it says to edit
the file by hand. It does not change `poor` (in `uphill.yaml`), and Uphill refuses a target worse
than `poor`, which shows in the next run's output. A run is not confined: Uphill and the scripts
in the configuration run as you, with your files, outside the agent's sandbox and permission
mode, as they would from a terminal, and the sheet says so beside **Run all**. Run only a project
whose scripts you trust. A run stops after an hour; a process a script leaves running after a
normal finish is not stopped. The Mac app starts
with a short `PATH` (`~/.local/bin`, Homebrew and the system folders), so a script that needs
`cargo` from `~/.cargo/bin`, as this repository's do, fails in the app with "cargo: not found" in
its output; it runs from `recode dashboard` started in a terminal.
