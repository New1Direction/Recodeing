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

## Limits

The scripts run on macOS: request times come from ApacheBench (`ab`), which macOS includes, and
the first run builds the release binary, which takes several minutes. Times depend on the machine,
so the speed targets were set on one Apple Silicon Mac and compare well only on similar machines;
sizes, counts and checks are exact anywhere. The correctness category runs the server's tests and
clippy on every Recodeing crate, about two minutes once Cargo has built them. The binary-size
target is an estimate made before anyone tried to shrink the binary.
