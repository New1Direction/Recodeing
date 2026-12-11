# Instant Sandbox (`unkernel` Linux Workspace)

Recodeing includes a built-in **Instant Sandbox** powered by [`pithings/unkernel`](https://github.com/pithings/unkernel) — a real Linux 7.x kernel running locally inside WebAssembly with **zero Docker, zero root privileges, and ~0.3s boot time**.

You don't need to know anything about kernels, VMs, or containers:

1. Open the **Web Dashboard** → click **Sandbox** in the left sidebar → click **Start Sandbox**.
2. Or in the **Terminal UI (`recode`)**, type `/sandbox start` and `/sb ls -la`.
3. Or simply ask the AI assistant to test something inside an isolated Linux environment — it automatically uses the **`vm_exec`** tool (gated by your approval settings).

---

## Built-In Presets

| Preset | ID | What It Does | Memory | Network |
| --- | --- | --- | --- | --- |
| **Quick Sandbox** | `quick` | Fast Alpine workspace (~4 MB cached once) | 256 MiB | Off by default |
| **Full Dev Box** | `full` | Full Debian environment with `apt` (~57 MB cached once) | 512 MiB | Off by default |
| **Instant Shell** | `minimal` | Zero-download base BusyBox shell | 128 MiB | Off by default |

---

## Safety Model

- **Your real project files are never modified:** Recodeing stages an isolated `0700` temporary copy mounted at `/work`.
- **Secrets are skipped automatically:** `.git`, `.env*`, `.ssh`, `.aws`, `.recode`, private keys, and sensitive credential paths are stripped before copying.
- **Offline by default:** Enable internet access only when you toggle **Allow internet access** or pass `--net` in TUI (`/sandbox start quick --net`). A `vm_exec` call with `network: true` is refused (`vm_network_refused`) unless the run's commands may use the network: with `--booth off`, or with `--booth-network allow` or `booth.network: allow`.

---

## Drop-In Custom Presets

Just like themes, drop `.json` or `.jsonc` files into `~/.config/recode/sandboxes/` (all projects) or `<project>/.recode/sandboxes/` (per-project). See [`examples/sandboxes/python-lab.json`](../examples/sandboxes/python-lab.json).

Your own preset can replace a built-in one with the same id. A project preset cannot replace a built-in preset or one of yours; give it its own id. A project preset's network access and setup commands apply only once you trust that exact file (`recode mcp project-trust inspect`, then `grant --file-review-id ID`); until then it starts without them, with a notice. See [trusting a toolbox script or sandbox preset](SAFETY.md#trusting-a-toolbox-script-or-sandbox-preset).

---

## Requirements

- Runs on **macOS, Linux, and Windows** wherever **Node.js 24+** is installed (`brew install node` on macOS).
- First use automatically caches `unkernel` in `~/.cache/recode/sandbox-runtime/` and Linux images in `~/.cache/recode/sandbox-images/`.
