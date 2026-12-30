
function hexToRgba(hex, alpha) {
  if (!HEX_COLOR_RE.test(hex)) return "";
  const r = parseInt(hex.slice(1, 3), 16);
  const g = parseInt(hex.slice(3, 5), 16);
  const b = parseInt(hex.slice(5, 7), 16);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

function closeThemePopover() {
  const pop = ui["theme-popover"];
  if (pop) pop.hidden = true;
  if (ui["theme-trigger"]) {
    ui["theme-trigger"].setAttribute("aria-expanded", "false");
  }
}

function openThemePopover() {
  closeTransientPopovers("theme-popover");
  const pop = ui["theme-popover"];
  if (!pop) return;
  pop.hidden = false;
  ui["theme-trigger"]?.setAttribute("aria-expanded", "true");
  if (loadedThemes.length === 0) void loadThemes();
}

let themeSwitchRaf1 = 0, themeSwitchRaf2 = 0;
function freezeThemeTransitions(root) {
  root.dataset.themeSwitching = "true";
  if (themeSwitchRaf1) cancelAnimationFrame(themeSwitchRaf1);
  if (themeSwitchRaf2) cancelAnimationFrame(themeSwitchRaf2);
  themeSwitchRaf1 = requestAnimationFrame(() => {
    themeSwitchRaf1 = 0;
    themeSwitchRaf2 = requestAnimationFrame(() => {
      themeSwitchRaf2 = 0;
      delete root.dataset.themeSwitching;
    });
  });
}

const syncWindowIdle = () => {
  const unfocused = typeof document.hasFocus === "function" ? !document.hasFocus() : false;
  document.documentElement.dataset.windowIdle = document.hidden || unfocused ? "true" : "false";
};
window.addEventListener("focus", syncWindowIdle, { passive: true });
window.addEventListener("blur", syncWindowIdle, { passive: true });
document.addEventListener("visibilitychange", syncWindowIdle);

function applyTheme(theme, fontOverride) {
  if (!theme || !theme.colors) return;
  const root = document.documentElement;
  freezeThemeTransitions(root);
  const c = theme.colors;
  const resolvedFont = fontOverride || theme.font || "clean-sans";
  root.dataset.themeMode = theme.mode === "light" ? "light" : "dark";
  root.dataset.font = FONT_LABELS[resolvedFont] ? resolvedFont : "clean-sans";

  for (const [prop, val] of [
    ["--bg", c.bg], ["--rail", c.rail], ["--panel", c.panel], ["--card", c.card],
    ["--border", c.border], ["--border-soft", c.border_soft], ["--text", c.text],
    ["--muted", c.muted], ["--dim", c.dim], ["--mint", c.accent],
    ["--mint-ink", c.accent_ink], ["--violet", c.secondary], ["--coral", c.danger],
  ]) {
    if (typeof val === "string" && HEX_COLOR_RE.test(val)) root.style.setProperty(prop, val);
  }
  if (HEX_COLOR_RE.test(c.rail)) root.style.setProperty("--rail-glass", hexToRgba(c.rail, 0.78));
  if (HEX_COLOR_RE.test(c.panel)) {
    root.style.setProperty("--panel-glass", hexToRgba(c.panel, 0.76));
    root.style.setProperty("--modal-glass", hexToRgba(c.panel, 0.94));
  }
  if (HEX_COLOR_RE.test(c.card)) root.style.setProperty("--card-glass", hexToRgba(c.card, 0.8));
  if (HEX_COLOR_RE.test(c.accent)) {
    root.style.setProperty("--mint-soft", hexToRgba(c.accent, 0.12));
    root.style.setProperty("--mint-border", hexToRgba(c.accent, 0.36));
  }
  if (HEX_COLOR_RE.test(c.secondary)) root.style.setProperty("--violet-soft", hexToRgba(c.secondary, 0.12));
  if (HEX_COLOR_RE.test(c.danger)) root.style.setProperty("--coral-soft", hexToRgba(c.danger, 0.12));
  const rad = Number(theme.radius);
  if (Number.isFinite(rad) && rad >= 0 && rad <= 20) root.style.setProperty("--radius", `${rad}px`);

  // A live wallpaper replaces the theme's scene; the glass surfaces stay on for either.
  const wallpaperActive = Boolean(wallpaper?.isActive());
  const rendered = Boolean(
    !wallpaperActive &&
      theme.backdrop &&
      backdropEnabled &&
      window.RecodeBackdrop?.render(ui["backdrop-layer"], theme.backdrop, sceneTimeOverride, latestMeterSnapshot),
  );
  root.dataset.backdropActive = rendered || wallpaperActive ? "true" : "false";
  wallpaper?.refreshColors();
  if (ui["backdrop-layer"]) {
    ui["backdrop-layer"].hidden = !rendered;
    if (!rendered) {
      delete ui["backdrop-layer"].dataset.bkSceneKey;
      ui["backdrop-layer"].replaceChildren();
    }
  }

  const themeUi = theme.ui || {};
  // A theme can say something under the name. Without one there is nothing to say.
  if (ui["brand-subtitle"]) {
    ui["brand-subtitle"].textContent = safe(themeUi.brand_subtitle || DEFAULT_SUBTITLE);
    ui["brand-subtitle"].hidden = ui["brand-subtitle"].textContent === DEFAULT_SUBTITLE;
  }
  if (ui["empty-title"]) ui["empty-title"].textContent = safe(themeUi.empty_title || DEFAULT_EMPTY_TITLE);
  if (ui.prompt) ui.prompt.placeholder = safe(themeUi.composer_placeholder || DEFAULT_PLACEHOLDER);

  const ascii = theme.ascii && typeof theme.ascii.art === "string" ? safe(theme.ascii.art) : "";
  const showArt = Boolean(showAsciiBanner && ascii);
  if (ui["ascii-banner"]) {
    ui["ascii-banner"].hidden = !showArt;
    ui["ascii-banner"].textContent = showArt ? ascii : "";
  }
  if (ui["ascii-caption"]) {
    const caption = showArt && theme.ascii?.caption ? safe(theme.ascii.caption) : "";
    ui["ascii-caption"].hidden = !caption;
    ui["ascii-caption"].textContent = caption;
  }
  if (ui["empty-logo"]) ui["empty-logo"].hidden = showArt;

  if (ui.suggestions) {
    ui.suggestions.querySelectorAll(".mod-prompt").forEach((el) => el.remove());
    if (Array.isArray(theme.prompts)) {
      for (const p of theme.prompts) {
        if (!p || !p.label || !p.prompt) continue;
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "suggestion mod-prompt";
        btn.dataset.prompt = safe(p.prompt);
        btn.textContent = safe(p.label);
        ui.suggestions.append(btn);
      }
    }
  }

  if (ui["theme-active-summary"]) {
    const fontName = FONT_LABELS[root.dataset.font] || "Clean sans";
    ui["theme-active-summary"].textContent = `${safe(theme.name)}, ${fontName}`;
  }
  renderThemePopoverControls();
}

function renderThemePopoverControls() {
  const grid = ui["theme-grid"];
  if (grid) {
    const visibleThemes = loadedThemes.filter((theme) => {
      if (themeFilter === "animated") return Boolean(theme.backdrop);
      if (themeFilter === "classic") return !theme.backdrop;
      return true;
    });
    const gridKey = `${themeFilter}:${visibleThemes.map((t) => `${t.id}:${t.name}:${t.font || ""}:${t.backdrop || ""}:${t.colors?.bg || ""}:${t.colors?.accent || ""}`).join("|")}`;
    if (grid.dataset.gridKey === gridKey && grid.children.length === visibleThemes.length) {
      for (const node of grid.children) node.classList.toggle("active", node.dataset.themeId === activeThemeId);
    } else {
      grid.dataset.gridKey = gridKey;
      grid.replaceChildren();
      for (const theme of visibleThemes) {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = `theme-swatch${theme.id === activeThemeId ? " active" : ""}`;
        btn.dataset.themeId = theme.id;

        const top = document.createElement("div");
        top.className = "theme-swatch-top";
        const dots = document.createElement("span");
        dots.className = "theme-dots";
        for (const hex of [theme.colors?.bg, theme.colors?.accent, theme.colors?.secondary]) {
          const dot = document.createElement("span");
          dot.className = "theme-dot";
          if (typeof hex === "string" && HEX_COLOR_RE.test(hex)) dot.style.background = hex;
          dots.append(dot);
        }
        const tag = document.createElement("span");
        if (theme.backdrop) {
          tag.className = "theme-swatch-badge scene";
          tag.textContent = "Scene";
        } else {
          tag.className = "theme-tag";
          tag.textContent = theme.ascii?.art ? "Banner" : theme.source && theme.source !== "builtin" ? safe(theme.source) : "";
        }
        top.append(dots, tag);

        const name = document.createElement("span");
        name.className = "theme-swatch-name";
        name.textContent = safe(theme.name);

        const meta = document.createElement("span");
        meta.className = "theme-swatch-meta";
        meta.textContent = safe(
          theme.source && theme.source !== "builtin"
            ? `${theme.source}, ${FONT_LABELS[theme.font] || "Clean sans"}`
            : FONT_LABELS[theme.font] || "Clean sans",
        );

        btn.append(top, name, meta);
        btn.addEventListener("click", () => {
          const chosen = loadedThemes.find((t) => t.id === theme.id);
          if (!chosen) return;
          activeThemeId = chosen.id;
          activeFontOverride = null;
          applyTheme(chosen, null);
          void persistThemeSelection(chosen.id, null);
        });
        grid.append(btn);
      }
    }
  }

  ui["theme-filter-pills"]?.querySelectorAll("[data-theme-filter]").forEach((pill) => {
    pill.classList.toggle("active", pill.dataset.themeFilter === themeFilter);
  });
  if (ui["backdrop-toggle"]) ui["backdrop-toggle"].checked = backdropEnabled;
  ui["scene-time-pills"]?.querySelectorAll("[data-scene-time]").forEach((pill) => {
    pill.classList.toggle("active", pill.dataset.sceneTime === sceneTimeOverride);
  });

  if (ui["theme-count"]) {
    const customCount = loadedThemes.filter((t) => t.source && t.source !== "builtin").length;
    ui["theme-count"].textContent =
      customCount > 0 ? `${loadedThemes.length} total (${customCount} custom)` : `${loadedThemes.length} built-in`;
  }

  const currentTheme = loadedThemes.find((t) => t.id === activeThemeId) || loadedThemes[0];
  const currentFont = activeFontOverride || currentTheme?.font || "clean-sans";
  ui["font-pills"]?.querySelectorAll(".font-pill").forEach((pill) => {
    pill.classList.toggle("active", pill.dataset.font === currentFont);
  });

  if (ui["mods-list"]) {
    const list = ui["mods-list"];
    const presets = Array.isArray(loadedMods.presets) ? loadedMods.presets : [];
    const riffs = Array.isArray(loadedMods.riffs) ? loadedMods.riffs : [];
    const total = presets.length + riffs.length;
    if (ui["mods-count"]) ui["mods-count"].textContent = `${total} active`;
    const modsKey = `${presets.map((p) => p.name).join(",")}|${riffs.map((r) => r.name).join(",")}|${loadedMods.notice || ""}`;
    if (list.dataset.modsKey !== modsKey) {
      list.dataset.modsKey = modsKey;
      list.replaceChildren();
      if (total === 0) {
        const p = document.createElement("p");
        p.className = "mods-empty";
        p.textContent = "Add .md files to .recode/presets/ or SKILL.md under .recode/riffs/.";
        list.append(p);
      } else {
        for (const preset of presets) {
          const chip = document.createElement("button");
          chip.type = "button";
          chip.className = "mod-chip";
          chip.title = safe(preset.summary || preset.name);
          const kind = document.createElement("span");
          kind.textContent = "cmd";
          chip.append(kind, document.createTextNode(`/${safe(preset.name)}`));
          chip.addEventListener("click", () => {
            ui.prompt.value = `/${safe(preset.name)} `;
            closeThemePopover();
            ui.prompt.focus();
          });
          list.append(chip);
        }
        for (const riff of riffs) {
          const chip = document.createElement("span");
          chip.className = "mod-chip";
          chip.title = safe(riff.description || riff.name);
          const kind = document.createElement("span");
          kind.textContent = "riff";
          chip.append(kind, document.createTextNode(safe(riff.name)));
          list.append(chip);
        }
      }
      if (typeof loadedMods.notice === "string" && loadedMods.notice) {
        const p = document.createElement("p");
        p.className = "mods-empty";
        p.textContent = safe(loadedMods.notice);
        list.append(p);
      }
    }
  }
}

async function persistThemeSelection(themeId, fontOverride) {
  try {
    await fetch("/api/theme", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        theme: themeId,
        font: fontOverride,
        save: sessionMode !== "demo",
      }),
    });
  } catch {
    // Visual state is already updated cleanly.
  }
}

async function loadThemes() {
  try {
    const res = await fetch("/api/themes", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    if (!data || !Array.isArray(data.themes)) return;
    loadedThemes = data.themes;
    loadedMods = data.mods || { presets: [], riffs: [] };
    activeThemeId = typeof data.active_theme === "string" ? data.active_theme : "prism";
    activeFontOverride = typeof data.active_font === "string" ? data.active_font : null;
    if (ui["themes-path-hint"]) {
      const userDir = safe(data.themes_dir || "~/.config/recode/themes");
      ui["themes-path-hint"].textContent = `${userDir}/*.json · .recode/themes/*.json`;
    }
    const current = loadedThemes.find((t) => t.id === activeThemeId) || loadedThemes[0];
    if (current) {
      applyTheme(current, activeFontOverride);
    } else {
      renderThemePopoverControls();
    }
  } catch {
    // Non-fatal in mock/unavailable state.
  }
}

// The colour theme and font as one setting, for the appearance presets.
const themeControl = {
  current: () => ({ id: activeThemeId, font: activeFontOverride }),
  has: (id) => loadedThemes.some((theme) => theme.id === id),
  colors: (id) => loadedThemes.find((theme) => theme.id === id)?.colors || null,
  ready: () => (loadedThemes.length > 0 ? Promise.resolve() : loadThemes()),
  set(id, font) {
    const chosen = loadedThemes.find((theme) => theme.id === id);
    if (!chosen) return false;
    activeThemeId = chosen.id;
    activeFontOverride = font && FONT_LABELS[font] && font !== chosen.font ? font : null;
    applyTheme(chosen, activeFontOverride);
    void persistThemeSelection(chosen.id, activeFontOverride);
    return true;
  },
};

ui["theme-trigger"]?.addEventListener("click", (event) => {
  event.stopPropagation();
  const pop = ui["theme-popover"];
  if (!pop) return;
  if (pop.hidden) openThemePopover();
  else closeThemePopover();
});

ui["theme-close"]?.addEventListener("click", closeThemePopover);
ui["theme-reload"]?.addEventListener("click", () => void loadThemes());

ui["font-pills"]?.querySelectorAll(".font-pill").forEach((pill) => {
  pill.addEventListener("click", () => {
    const font = pill.dataset.font;
    if (!font || !FONT_LABELS[font]) return;
    activeFontOverride = font;
    const current = loadedThemes.find((t) => t.id === activeThemeId);
    if (current) {
      applyTheme(current, activeFontOverride);
    } else {
      document.documentElement.dataset.font = font;
      renderThemePopoverControls();
    }
    void persistThemeSelection(activeThemeId, activeFontOverride);
  });
});

ui["ascii-toggle"]?.addEventListener("change", () => {
  showAsciiBanner = Boolean(ui["ascii-toggle"].checked);
  const current = loadedThemes.find((t) => t.id === activeThemeId);
  if (current) {
    applyTheme(current, activeFontOverride);
  }
});
