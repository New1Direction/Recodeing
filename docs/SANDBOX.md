# Instant Sandbox

The Instant Sandbox runs Linux commands in a small virtual machine on your computer. It uses
[`unkernel`](https://github.com/pithings/unkernel), a Linux kernel built for WebAssembly, run by
Node.js: no Docker and no root. The machine works on a copy of your project, so nothing it does
changes your files.

It is not the booth. The booth confines the commands the model runs with `execute_command` (see
[SAFETY.md](SAFETY.md)). The sandbox is a Node.js process of its own, started outside the booth;
what keeps a command in it is the virtual machine.

There are three ways in:

1. In the **dashboard**, open **Sandbox** in the sidebar and click **Start Sandbox**.
2. In the **terminal UI**, `/sandbox start [preset] [--net]` starts one, `/sb <command>` runs a
   command in it (starting `quick`, offline, if none is running), and `/sandbox reset`,
   `/sandbox stop` and `/sandbox` (its status) do what they say.
3. The model can use the **`vm_exec`** tool, which the gate treats like a command.

## Built-in presets

| Preset | Id | What it is | Memory | Network |
| --- | --- | --- | --- | --- |
| **Quick Sandbox** | `quick` | Alpine Linux, downloaded once and cached. Used when no preset, or an unknown one, is named. | 256 MiB | Off |
| **Full Dev Box** | `full` | Debian, downloaded once and cached. | 512 MiB | Off |
| **Instant Shell** | `minimal` | No distribution to download: `unkernel`'s own base system. | 128 MiB | Off |

## What the machine sees

Before the machine starts, Recodeing copies the project into a temporary folder only you can read
(`0700`) and mounts it at `/work`. Nothing is copied back. The copy leaves out `.git`, files your
`.gitignore` ignores, links, and the files Recodeing treats as secrets anywhere in the project, by
name: `.env` and `.env.*`, `.envrc`, `.ssh`, `.aws`, `.gnupg`, `.kube`, `.azure`, `.recode`,
`.npmrc`, `.pypirc`, `.netrc`, `.htpasswd`, `.dockercfg`, `.git-credentials`, `.gitconfig`,
`credentials.json`, `secrets.json`, `id_rsa`, `id_dsa`, `id_ecdsa`, `id_ed25519`, `*.pem`, `*.key`,
`*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `.docker/config.json`, `.cargo/credentials` and
`credentials.toml`, `.gem/credentials` and `.config/{gcloud,gh,glab-cli,git}`. The copy stops at
5,000 files, 256 KiB a file and 32 MiB in all; what is skipped is counted, not listed.

## Network

The built-in presets are offline. A sandbox you start gets the network when you tick **Allow
internet access** in the dashboard or pass `--net` in the terminal UI. In the dashboard, choosing
a preset sets that box to the preset's own `network` value, so a preset of yours that asks for the
network starts with the box ticked.

A `vm_exec` call can ask for the network with `"network": true`. It gets it only where the run's
own commands may use the network: with `--booth off`, or with `--booth-network allow` (or
`booth.network: allow` in your settings). Otherwise the call is refused (`vm_network_refused`) and
nothing starts. What the machine can reach once it has the network is up to `unkernel`.

## Your own presets

Put `.json` or `.jsonc` files in `~/.config/recode/sandboxes/` (every project) or
`<project>/.recode/sandboxes/` (one project). See
[`examples/sandboxes/python-lab.json`](../examples/sandboxes/python-lab.json). A preset names a
distribution (`alpine`, `debian` or `none`), its memory (48 to 2048 MiB), whether it has the
network, and up to 8 setup commands of 256 characters each, run in order when it starts.

Your own preset can replace a built-in one with the same id. A project preset cannot replace a
built-in preset or one of yours, so give it its own id. A project preset's network and setup
commands apply only once you trust that exact file (`recode mcp project-trust inspect`, then
`grant --file-review-id ID`); until then it starts without them, with a notice. See
[trusting a toolbox script or sandbox preset](SAFETY.md#trusting-a-toolbox-script-or-sandbox-preset).
`vm_exec` never runs a project preset's setup commands, trusted or not, and says so in its result.

## Requirements

- macOS or Linux, with **Node.js 24 or newer** and `npm` beside it or on your `PATH`
  (`brew install node` on macOS). `RECODE_NODE_BIN` names the Node.js to use.
- The internet, the first time: Recodeing installs `unkernel` `0.3.0-261129-61519ce` with npm into
  `~/.cache/recode/sandbox-runtime/`, telling npm to run none of the package's install scripts.
  Recodeing asks `unkernel` to cache downloaded distributions in `~/.cache/recode/sandbox-images/`.

## Limits

- **It runs outside the booth.** `--booth`, `booth.writable` and `gate.deny_secret_reads` do not
  apply to the sandbox's Node.js process, which gets your full environment, API keys included,
  where `execute_command` gets a scrubbed one. The protection is the virtual machine, and keeping
  the guest in it is `unkernel`'s job, not Recodeing's: whether a link made inside the guest can
  lead out of `/work` cannot be checked from this repository.
- **The dashboard has one sandbox, for one project.** It belongs to the project folder that was open
  when you started it. After a switch to another folder it is not shown or used, and it is there
  again when you come back. Starting one in the other folder ends it, and what was done in it is lost.
- **Under `--full-auto` the model runs `vm_exec` without asking.** The gate decides on `vm_exec`
  as it does on `execute_command`: `--gate ask` asks every time, and `free`, which `--full-auto`
  uses, never asks. The gate reads the guest command as if it ran on your computer, so a rule for
  your computer can block a harmless guest command. `vm_exec` is offered to the model in every
  normal run, even when Node.js is missing; the call then fails.
- **Approving a command once also approves it with the network.** `network` is not part of what a
  remembered approval matches, so where the network rule allows it, the same command with
  `"network": true` runs without a new question.
- **The model's machines persist and go stale.** `vm_exec` keeps one machine for each project,
  preset and network choice, and reuses it: files and processes from one call are there for the
  next, and edits you make to the project after it started are not seen. At most 4 are kept. One
  idle for 5 minutes is stopped only when a later `vm_exec` call notices.
- **Temporary copies can outlive the run.** Nothing stops the model's machines or removes their
  copies when Recodeing exits, so `recode-sandbox-work-*` folders can stay in your temporary
  folder until the system clears it.
- **Large projects are cut short.** Past 5,000 files, 256 KiB a file or 32 MiB in all, files are
  left out of the copy, and only a count says so.
- **Run as root on Linux, the copy is an overlay instead.** With the right to mount, Recodeing
  mounts an overlay of the live project rather than copying it. Its hiding of secrets skips files
  `.gitignore` ignores, so a gitignored `.env` or key file is visible at `/work`, and it stops
  hiding after 5,000 files. The overlay has no size caps. A process killed with `SIGKILL` leaves
  it mounted.
- **Timeouts are soft.** A `vm_exec` command may run 1 to 300 seconds (60 by default), enforced
  inside the Node.js process; one that ignores it hangs the call. Starting the machine,
  downloading a distribution, setup commands and the first `npm install` have no time limit. A
  `/sb` command in the terminal UI always gets 60 seconds.
- **Sizes are capped.** A command is at most 64 KiB (16 KiB through the dashboard). Output is cut
  at 65,536 characters a stream, and at 48 KiB after redaction for `vm_exec`. `/sb` shows output
  without redaction. Memory is 48 to 2048 MiB, with no CPU limit. A failed setup command stops the
  machine from starting.
- **A project preset gets some settings without trust.** Its distribution, memory and mount apply
  before you trust it. `--net` in the terminal UI and the dashboard's box turn the network on for
  an untrusted project preset, because you asked. A preset file over 32 KiB is skipped, and only
  the first 32 files of a folder are read.
- **The browser build is a different sandbox.** The Browser OS build of the dashboard runs its own
  in-browser Linux, with different presets, and none of the above describes it.
- **Windows is not supported**, like the rest of Recodeing.
