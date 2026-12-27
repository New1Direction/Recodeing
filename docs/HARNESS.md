# Harness Hygiene and Config Sync

Recodeing includes built-in harness controls so you do not need fragile wrapper scripts or external `PreToolUse` shell hooks to protect your context window or sync preferences across machines.

## Bounded Command Output (6 KB Cap) & Auto-Pruned Logs

Set `tools.max_command_output_bytes` in `~/.config/recode/settings.json` (or pass `--max-output-bytes 6144` on the CLI) to keep shell output compact:

```jsonc
{
  "tools": {
    "max_command_output_bytes": 6144
  }
}
```

- Any value smaller than `output_head_bytes + output_tail_bytes` splits `1/3` head + `2/3` tail (`2048 B` + `4096 B` for `6144`).
- Captured `stdout` and `stderr` are **redacted first** before any trimming or saving so fragments and overflow logs never write recognized credentials.
- When either stream exceeds the budget, the full redacted output is written to `~/.cache/recode/cmd-logs/cmd-*.log` (or `$RECODE_HOME/cache/cmd-logs/`) with the path shown inline, and old logs are auto-pruned (retaining at most **32** files or **7 days**).

## Built-in Giant Shell Dump Blocker

Enable `gate.block_giant_dumps` in `~/.config/recode/settings.json` (or pass `--block-giant-dumps`) to block unbounded context-flooding commands at Stage 3 of the gate before execution:

- **Blocked when unbounded:** bare `env` / `printenv`, `find` without `-maxdepth`, `tree` without `-L`, `ls -R`, `git log -p` / `--stat` without `-n` or a commit range, unbounded `base64`, and `cat` / `nl` / `hexdump` / `xxd` / `od` / `strings` on lockfiles, minified bundles, source maps, or files larger than **64 KiB**.
- **Allowed when bounded:** commands piped to narrowing sinks (`head`, `tail`, `wc`, `grep`, `rg`, `awk`, `sed`, `cut`, `jq`, `sort`, `uniq`, `tr`, `less`, `more`) or redirected to a file (`>` / `>>`), or bounded directly (`find . -maxdepth 2`, `git log -p -n 5`).

## Git-Backed Config Sync (`recode config`)

Keep preferences (`settings.json`), custom themes (`themes/`), skills (`riffs/`), presets (`presets/`), and non-secret MCP definitions in one Git repository (`~/.config/recode` by default; separate from credentials in `~/.local/share/recode`):

```sh
recode config init --remote git@github.com:you/recode-config.git
recode config push -m "update harness settings"
recode config pull
recode config status --json
```

- `recode config init` writes/updates a hardened `.gitignore` (`*.key`, `*.pem`, `.env*`, `*secret*`, `*token*`, `*auth*`, `*.db*`, etc.).
- `recode config push` scans all tracked and unignored files for forbidden credential filenames and secret token patterns before committing or pushing—and refuses immediately without printing secret bytes if any match is found. Of a link it looks at where it leads, which is what Git sends. Before the push it also looks at every commit that the remote does not have ([how](SAFETY.md#before-anything-is-pushed)). Pass `--dry-run` to audit without committing. What could not be looked at, such as a file over 100 MB, is listed by `--dry-run` and `status`; if Git cannot list the files at all, that is an error. In `status --json`, `secret_check` is `clean`, `found`, `incomplete` or `not_run`, and `not_scanned` has the files.
- `recode config init --remote` with another address than before forgets the branches that the old one had (`refs/remotes/origin/*`). The next push asks the new one what it has. An address for pushes alone (`remote.origin.pushurl`) goes with the old one, and `init` says where pushes went before and go now. If you set such an address yourself later, `recode config status` shows it as `Pushes go to`, and as `push_remote` with `--json`.
- The first `recode config pull` into a folder that already has a branch of that name with commits of its own stops, and does not move that branch.

## Limits

- **Built-in command truncation scope:** `max_output_bytes` applies to built-in `execute_command` tool runs. Of a capture that is not whole (timeouts, kills, or more than 64 KiB in a stream) the overflow log holds only what was captured, and unfinished lines beside each cut are left out for redaction safety. `recode` VM execution omits an incomplete capture whole.
- **Overflow log retention:** Auto-pruning runs when a new overflow log is written, ignores symlinks and files not matching `cmd-*.log`, and uses best-effort directory/file permissions (`0700`/`0600` on Unix).
- **AST dump blocker scope:** Uses `recode_gate::shell::parse` (same syntax model as the command guard); aliases, runtime shell functions, or commands generated inside scripts are not visible prior to execution, and stdout size of arbitrary custom scripts cannot be predicted statically.
- **Config sync hygiene:** `recode config push` blocks recognized secret patterns and credential-like filenames, and redacts embedded credentials in remote URLs shown by `status`; secrets in custom unrecognized formats can still slip through if explicitly placed in an unignored file, and `pull`/`push` require `git` on `PATH` and pre-configured SSH/Git auth.
- **Settings trust:** Untrusted project `.recode/settings.json` files can only make `tools.max_command_output_bytes` smaller and `gate.block_giant_dumps` `true` (stricter only), never looser.
