# Themes and mods

A theme sets the colours, font, ASCII banner and a few labels of the dashboard and the terminal
UI. Themes are data: a theme file cannot run code or load anything from the network. Mods are the
other ways to change Recodeing: presets, riffs (skills), project instructions, custom agent roles,
hooks and pedals. Hooks are different from themes: they are shell commands that run on your
machine, outside the sandbox.

## Where theme files go

Put `.json` or `.jsonc` files (JSON with `//` and `/* */` comments and trailing commas) in either
folder:

| Folder | Used for |
| --- | --- |
| `~/.config/recode/themes/` (`$XDG_CONFIG_HOME/recode/themes/`, or `$RECODE_HOME/config/themes/` when `RECODE_HOME` is set) | Every project |
| `<project>/.recode/themes/` | That project. A project theme replaces any theme with the same `id`, built-in ones included |

The project is the folder you start `recode` in, or `--project` for the dashboard. Recodeing does
not look further up for a `.git` folder.

Recodeing also reads two outside sources:

- Claude Code themes in `~/.claude/themes/*.json`, listed as `claude-<file name>`. They never
  replace a theme that already has that id.
- The current Omarchy theme (`$OMARCHY_THEME_DIR`, or `~/.config/omarchy/current/theme`), listed as
  `omarchy`.

To try the two example themes:

```sh
mkdir -p ~/.config/recode/themes
cp examples/themes/cyber-ascii.json examples/themes/retro-green.json ~/.config/recode/themes/
```

## Choosing a theme

In the dashboard:

1. Click the palette button in the top bar (its tooltip says "Themes, typography & mods"). The
   Appearance panel opens.
2. Click **Reload** to read the theme folders again. The server does not need a restart.
3. Under **Customize → Colours & fonts**, click a theme card or a typography pill: Clean sans,
   Geometric, Editorial or Studio mono.
4. **Show the banner of the theme in an empty chat** turns the banner on or off.

Clicking a theme saves `ui.theme` to your own settings file and removes `ui.font`; clicking a font
saves `ui.font`. The terminal UI reads the same `ui.theme`, so the choice changes its default too.

In the terminal UI:

- `/themes` or `/theme` lists the theme ids, with `*` on the current one.
- `/theme <id>` switches to that theme until you quit. It is not saved.

To set the default by hand, edit `~/.config/recode/settings.json`:

```json
{
  "ui": {
    "theme": "amber-crt",
    "font": "studio-mono"
  }
}
```

`ui.font` applies to the dashboard only.

## Theme file format

Only `id`, `name` and the 13 `colors` are required. Everything else has a default.

```jsonc
{
  "$schema": "recode-theme@v1",     // optional, not checked
  "id": "my-custom-theme",
  "name": "My Custom Theme",
  "description": "Custom palette and ASCII mascot",
  "author": "You",
  "mode": "dark",                   // "dark" (default) or "light"
  "font": "clean-sans",             // "clean-sans" (default), "geometric", "editorial", "studio-mono"
  "radius": 12,                     // corner radius in px, dashboard only
  "backdrop": "rainy-studio",       // optional built-in animated scene, dashboard only
  "colors": {
    "bg": "#131317",
    "rail": "#101014",
    "panel": "#18181f",
    "card": "#1d1d26",
    "border": "#2d2c3a",
    "border_soft": "#242330",
    "text": "#f3f1f8",
    "muted": "#a5a0b5",
    "dim": "#736e84",
    "accent": "#a7f3d0",
    "accent_ink": "#0a1f17",
    "secondary": "#c4b5fd",
    "danger": "#fda4af"
  },
  "ascii": {
    "art": "   /\\_/\\\n  ( o.o )  my studio\n   > ^ <",
    "caption": "Optional line below the art"
  },
  "ui": {
    "brand_subtitle": "Custom Deck",
    "empty_title": "Ready when you are.",
    "composer_placeholder": "Ask Recodeing anything…",
    "tui_prompt_prefix": "λ ",
    "tui_status_badge": "MOD"
  },
  "prompts": [
    { "label": "Quick Audit", "prompt": "Inspect this repo and list the 3 highest-impact fixes." }
  ]
}
```

| Field | Rule |
| --- | --- |
| `id` | Starts with a-z or 0-9, then a-z, 0-9, `-` or `_`; at most 48 characters. Upper case is turned into lower case |
| `name`, `description`, `author` | `name` must not be empty. Cut to 48, 140 and 48 characters |
| `colors` | All 13, each `#RGB` or `#RRGGBB`. Stored as lower-case `#rrggbb` |
| `radius` | A whole number from 0 to 255; anything over 20 counts as 20. Default 12 |
| `backdrop` | One of `rainy-studio`, `low-orbit`, `sunfield`, `moon-keep`, `deep-reef`, `gas-station`, `synth-grid`. Any other value is dropped |
| `ascii.art` | At most 14 lines of 72 characters and 2,048 bytes. `caption`: 80 characters |
| `ui` | `brand_subtitle` 32 characters, `empty_title` 72, `composer_placeholder` 96, `tui_prompt_prefix` 8, `tui_status_badge` 16 |
| `prompts` | At most 8. `label` 32 characters, `prompt` 1,024. A prompt fills the message box; it is never sent by itself |

Control characters and direction marks are removed from text fields, and a newline inside a `ui`
string or a prompt is removed, not turned into a space.

**Built-in themes:** `prism` (the default), `amber-crt`, `tokyo-night`, `catppuccin-mocha`,
`synthwave`, `paper-light`, `rainy-studio`, `low-orbit`, `sunfield`, `moon-keep`, `deep-reef`,
`gas-station`, `hermes-ares`, `nord-frost` and `studio-black`.

## What each front end uses

| Front end | Uses | Ignores |
| --- | --- | --- |
| Dashboard, and the Mac app's window content | Everything except the `tui_*` labels | `tui_prompt_prefix`, `tui_status_badge` |
| Terminal UI | The colours except `rail` and `border_soft`, the ASCII art and caption, `empty_title`, `composer_placeholder`, `tui_prompt_prefix`, `tui_status_badge` | `font`, `radius`, `mode`, `backdrop`, `prompts`, `brand_subtitle` |
| `recode monitor` | The colours, from your own settings only. With no `ui.theme` it uses `omarchy` when that theme exists | Project settings |

Plain-text output (`-x`, `--no-tui`, a prompt run) and `recode acp` have no theme. The Mac app's
own window frame stays dark whatever the theme.

## Mods

| Mod | Your folder or setting | Project folder or setting | What it does |
| --- | --- | --- | --- |
| **Presets** | `~/.config/recode/presets/*.md` | `.recode/presets/*.md` | Listed as chips in the dashboard (at most 24). Your preset is kept over a project preset with the same name, with a notice. A project preset that links outside the project, or to a file that looks like a secret, is not loaded. See Limits: a preset's text is not used yet |
| **Riffs (skills)** | `~/.config/recode/riffs/`, `~/.agents/skills/`, `~/.claude/skills/` and the folders in `riff_dirs` | `.recode/riffs/`, `.agents/skills/`, `.claude/skills/` | Folders with a `SKILL.md` (or `skill.md`). Type `/name` to run one in any front end ([how](REFERENCE.md#running-a-riff-by-name)). Your riff is kept over a project riff with the same name, with a notice. The dashboard's Mods list shows up to 24 and leaves out `riff_dirs` |
| **Project instructions** | `~/.config/recode/AGENTS.md` | `AGENTS.md`, else `AGENT.md`, else `CLAUDE.md`, in each folder from the one you start in up to your home folder | Added to the model's instructions |
| **Custom agent roles** | `players` in `~/.config/recode/settings.json` | `players` in `.recode/settings.json`, once you trust that file | Named helpers with their own description, model, effort, instructions and tool globs |
| **Hooks** | `gate.hooks` in `~/.config/recode/settings.json` | `.recode/settings.json`, once you trust that file | Shell commands run on `UserPromptSubmit`, `PreToolUse`, `PostToolUse` and `Stop`, on your machine, outside the sandbox ([how](REFERENCE.md#hooks)) |
| **Pedals** | `pedals` in `~/.config/recode/settings.json` | Never: a project cannot add pedals | `recode-pedal@v1` stdio plugins. A name is defined once: a second definition needs `"override": true`, or settings do not load. Planned: Recodeing reads the setting but does not start pedals yet |

## Limits

- **A bad theme file disappears without a word.** One wrong colour or a missing field rejects the
  whole file, and so does a file over 32 KiB. Only the first 64 files of a folder, in name order,
  are read, and subfolders are not read. The reasons are recorded, but neither the terminal UI nor
  the dashboard shows them, so the theme is just missing from the list. An unknown `ui.theme`
  falls back to `prism` without a notice.
- **Typos are not caught.** Unknown keys in a theme file are ignored, so a misspelt optional field
  does nothing and says nothing.
- **A project can change your theme.** A project's `.recode/settings.json` can set `ui.theme` and
  `ui.font` without being trusted, and it wins over your own choice each time you open that
  project. A project theme can also replace any theme with the same id, `prism` included.
- **Links in a project's themes folder are followed, even out of the project.** Presets and riffs
  refuse such links; themes do not. Only a file that is a valid theme is listed.
- **The terminal UI reads themes once, at start.** A new or changed file needs a restart, and
  `/theme` is not saved. It draws in 24-bit colour only, so a terminal without true colour shows
  wrong colours. The ASCII art needs a window of at least 52 × 14 cells and is drawn in the accent
  colour.
- **Some dashboard choices are not saved.** The ASCII banner switch goes back on when the page
  reloads. A failed save of a theme or font is not reported. A theme chosen from a project folder
  is still saved to your own settings file, where other projects will not find it.
- **Fonts and backdrops are fixed lists.** A theme picks one of the four font presets and one of the
  seven scenes; it cannot bring its own font or scene. The `glass` field is read but nothing uses
  it.
- **A preset's text is not used yet.** The dashboard lists presets, but clicking one only types
  `/name` into the message box, and sending that runs a riff with that name, not the preset. The
  `$ARGUMENTS` and `$1`..`$9` substitution exists in the library and its tests, but nothing calls it.
- **The browser-only build has no themes.** In the Browser OS build, the theme list is empty.
