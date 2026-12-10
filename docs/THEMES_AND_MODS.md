# Themes, Custom ASCII Art, Typography & Mods

Recodeing lets you customize **both the Web Dashboard and the Terminal UI (`recode`)** with drop-in theme packs, custom ASCII art banners, typography presets, custom slash commands, skills/riffs, and agent hooks — with zero unsafe code execution.

---

## 1. Where to Put Custom Themes (`recode-theme@v1`)

Drop `.json` or `.jsonc` (JSON with `//` comments & trailing commas!) files into either folder:

- **Global (all projects):** `~/.config/recode/themes/*.json` (or `$XDG_CONFIG_HOME/recode/themes/`)
- **Project-local (wins on same `id`):** `<project>/.recode/themes/*.json`

Try the ready-made examples right away:

```bash
mkdir -p ~/.config/recode/themes
cp examples/themes/cyber-ascii.json ~/.config/recode/themes/
cp examples/themes/retro-green.json ~/.config/recode/themes/
```

Then in the **Web Dashboard**:
1. Click **Style** in the top-right bar.
2. Click **Reload** to scan `~/.config/recode/themes/` and `.recode/themes/` immediately (no server restart needed!).
3. Click any theme card or **Typography** pill (`Clean Sans`, `Geometric`, `Editorial`, `Studio Mono`).
4. Toggle **Show custom ASCII banner when idle** on or off anytime.

In the **Terminal UI (`recode`)**:
- Type `/themes` or `/theme` to see all discovered built-in + custom themes.
- Type `/theme cyber-ascii` (or `/theme amber-crt`) to switch live.
- Or set your default permanently in `~/.config/recode/settings.json`:

```json
{
  "ui": {
    "theme": "amber-crt",
    "font": "studio-mono"
  }
}
```

---

## 2. Theme JSON / JSONC Format

All 13 `colors` use `#RRGGBB` or `#RGB` hex values. `ascii`, `ui`, and `prompts` are optional:

```jsonc
{
  "$schema": "recode-theme@v1",
  "id": "my-custom-theme",          // lowercase slug: a-z, 0-9, '-', '_'
  "name": "My Custom Theme",
  "description": "Custom palette + ASCII mascot",
  "author": "You",
  "mode": "dark",                   // "dark" | "light"
  "font": "clean-sans",             // "clean-sans" | "geometric" | "editorial" | "studio-mono"
  "radius": 12,                     // corner radius 0..20 (px)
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
    "caption": "Optional tagline below ASCII art"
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

**Built-in themes shipped with Recodeing:** `prism`, `amber-crt`, `tokyo-night`, `catppuccin-mocha`, `synthwave`, `paper-light`, and `studio-black`.

---

## 3. Claude Code–Compatible Mods & Extensions

Recodeing already supports the rest of the customization stack natively:

| Mod Type | Global Location | Project Location | Notes |
| --- | --- | --- | --- |
| **Themes & ASCIIs** | `~/.config/recode/themes/*.json` | `.recode/themes/*.json` | Web Dashboard + TUI colors, font, ASCII banner, quick prompts |
| **Custom Slash Presets** | `~/.config/recode/presets/*.md` | `.recode/presets/*.md` | Markdown prompt templates with `$ARGUMENTS` and `$1..$9`, in the dashboard only. Your own preset is kept over a project preset with the same name, with a notice. A project preset that links outside the project is not loaded. |
| **Skills / Riffs** | `~/.config/recode/riffs/`, `~/.agents/skills/` & `~/.claude/skills/` | `.recode/riffs/`, `.agents/skills/` & `.claude/skills/` | `SKILL.md` agent skill folders (shown in Dashboard Style → Loaded mods). Type `/name` to run one in any front end ([how](REFERENCE.md#running-a-riff-by-name)). Your own skill is kept over a project skill with the same name, with a notice. |
| **Project Instructions** | `~/.config/recode/AGENTS.md` | `AGENTS.md` / `CLAUDE.md` | Automatically loaded workspace guidance |
| **Custom Agent Roles** | `~/.config/recode/settings.json` (`players`) | `.recode/settings.json` | Define custom named sub-agents with custom instructions, models & tool globs |
| **Hooks** | `~/.config/recode/settings.json` (`gate.hooks`) | `.recode/settings.json`, once you trust that file | Shell commands run around tool calls |
| **Pedals** | `~/.config/recode/settings.json` (`pedals`) | Never: a project cannot add pedals | `recode-pedal@v1` stdio plugins. A name is defined once: a second definition needs `"override": true`, or settings do not load. Planned: Recodeing reads the setting but does not start pedals yet |
