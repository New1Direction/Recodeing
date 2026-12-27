# Monitor, Worktrees, and Omarchy

Recodeing includes a built-in read-only terminal monitor (`recode top`), a bar-widget JSON emitter (`recode status --bar`), managed worktree pruning (`recode worktrees`), and automatic [Omarchy](https://omarchy.org) system theme syncing—so you can see what active sessions and bots are doing, catch repeat tool failures, spot disk growth, and keep worktrees tidy from one binary.

## Live Monitor (`recode top`)

```sh
recode top                 # interactive 2x2 terminal dashboard (auto-refreshes every 1s)
recode top --once          # print one plain-text report and exit
recode top --project .     # filter sessions, tools, and worktrees to one repo
```

What each pane shows:

1. **Agents & Bots:** Active runs and recent takes (`recode.db`) plus running Bot jobs (`bots.db`). Unknown token or spend counts display as `—` (never `0`).
2. **Live Tool Calls:** In-flight calls (`outcome IS NULL`) and recent calls with durations.
3. **Repeat Failure Hotspots:** Tools ordered by total failed/retried calls so broken scripts or commands stand out quickly.
4. **Storage & Worktrees:** Breakdown across `.recode/worktrees/`, SQLite DBs (`recode.db*`, `bots.db*`), tapes/data, Pressings, and cache/desktop logs.

Header badges show active run counts, open tools, repeat failures, disk total, and **`Telemetry: OFF`** (Recodeing has no built-in analytics or background telemetry).

Keys inside `recode top`: `q` / `Esc` / `Ctrl-C` quit, `r` refreshes immediately, and `Tab` or `1`–`4` focuses panes.

## Bar Widget (`recode status --bar`) & JSON

```sh
recode status --bar    # Waybar / Omarchy / SketchyBar JSON (`return-type: json`)
recode status --json   # full machine-readable MonitorView JSON
recode status          # plain-text summary (same as `recode top --once`)
```

Example **Waybar** module (`~/.config/waybar/config.jsonc`):

```jsonc
"custom/recode": {
  "exec": "recode status --bar",
  "return-type": "json",
  "interval": 3,
  "format": "{}"
}
```

Example **Waybar / Omarchy CSS** (`style.css` importing Omarchy's current theme):

```css
#custom-recode {
  background-color: @theme_background;
  color: @foreground;
  padding: 0 8px;
}

#custom-recode.active {
  color: @accent;
}

#custom-recode.error {
  color: @red;
}
```

## Omarchy System Theme Auto-Sync

When `~/.config/omarchy/current/theme/colors.toml` exists (or `OMARCHY_THEME_DIR` is set), Recodeing automatically discovers it as theme id **`omarchy`** (`Omarchy (System)`). Dark/light mode polarity is derived from `background` luminance, with `accent` (or `color4`), `foreground`, `color5`/`color2`, and `color1` mapped to Recodeing's 13 theme tokens.

`recode top` uses `ui.theme` from `~/.config/recode/settings.json` if set, and automatically picks `omarchy` when present if no theme override is configured. Any theme pack in `~/.config/recode/themes/` with `"id": "omarchy"` overrides the auto-generated palette.

## Managed Worktree Lifecycle (`recode worktrees`)

Dashboard threads default to isolated worktrees (`isolated_worktree: true`), and merging or rejecting a thread (`POST /api/threads/{id}/merge` or `/reject` unless `"cleanup": false`) or deleting it cleans up its temporary worktree and branch automatically. When a thread has work that is nowhere else, deleting it removes nothing and the page asks first. Over HTTP, `DELETE /api/threads/{id}` answers with the code `unsaved_work`, and goes on with `?discard_work=true`. Rejecting a thread is a decision to drop its work, and does not ask.

To inspect or prune leftover worktrees in `<project>/.recode/worktrees/`:

```sh
recode worktrees list --project .
recode worktrees prune --project . --dry-run
recode worktrees prune --project . --days 7 --merged
```

- Clean worktrees older than `--days` (default: `ui.worktree_auto_prune_days` from `~/.config/recode/settings.json`, or `7` days when unset) or already merged into `HEAD` (`--merged`) are removed along with `recode/*` temporary branches. A branch that never had a commit of its own does not count as merged: its folder can be that of a thread that is running.
- Worktrees with work that is nowhere else are skipped unless `--force` is passed: with uncommitted changes (`skipped_dirty`), with commits that are on no branch and have no tag (`skipped_commits`), with a Git repository of their own or unpushed work in a submodule (`skipped_repository`), and those that Git cannot read (`skipped_unknown`). So are worktrees that you locked with `git worktree lock` (`skipped_locked`).

## Limits

- **Read-only SQLite snapshots:** `recode top` and `recode status` open `recode.db` and `bots.db` with `SQLITE_OPEN_READ_ONLY` and never create missing databases; numbers reflect committed WAL state at query time.
- **Bounded, non-following disk walk:** Disk scans use `symlink_metadata`, skip symbolic links, and stop after 200,000 filesystem entries per bucket (marking truncated sizes with `+`).
- **Scoped worktree pruning:** `recode worktrees` only inspects non-symlink directories strictly inside `<project>/.recode/worktrees/` and refuses paths outside it; `ui.worktree_auto_prune_days` is read from user settings (`~/.config/recode/settings.json`), never untrusted project files.
- **Omarchy live reload:** Theme discovery reads `colors.toml` at command/request time; the browser dashboard reflects an Omarchy theme switch on reload (`⌘R` / refresh), and the native macOS app does not listen for Linux filesystem events.
- **Live TUI loop check:** Layout and rendering were verified against `ratatui::backend::TestBackend` and `cargo run -- top --once` / `status --bar`; fullscreen keyboard interaction was not manually driven on Linux Waybar hardware in this environment.
