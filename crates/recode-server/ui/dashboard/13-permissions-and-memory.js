
function permissionModeLabel(mode) {
  if (mode === "free") return "Full access";
  if (mode === "full_auto") return "On its own";
  if (mode === "workspace") return "This project";
  if (mode === "dev") return "Safe commands";
  return "Ask first";
}

function renderPermissionUi(data) {
  const mode = typeof data?.gate_mode === "string" ? data.gate_mode : currentPermissionMode;
  currentPermissionMode = mode;
  const ultraspeed = Boolean(data?.ultraspeed);
  const unplugged = Boolean(data?.unplugged);
  const noPush = Boolean(data?.no_push) || mode === "full_auto";

  const sandboxed = mode === "free" && data?.full_access_confirmed === false;
  const baseLabel = sandboxed ? "No questions, in the sandbox" : permissionModeLabel(mode);

  if (ui["perm-label"]) ui["perm-label"].textContent = baseLabel;
  if (ui["perm-trigger"]) {
    ui["perm-trigger"].classList.toggle(
      "is-workspace",
      mode === "workspace" || mode === "dev",
    );
    ui["perm-trigger"].classList.toggle("is-full", (mode === "free" && !sandboxed) || mode === "full_auto");
    ui["perm-trigger"].classList.toggle("is-unplugged", unplugged);
  }
  if (ui["cli-perm-badge"]) {
    ui["cli-perm-badge"].textContent = `Permissions: ${baseLabel}${unplugged ? ", unplugged" : ""}`;
    ui["cli-perm-badge"].classList.toggle("is-unplugged", unplugged);
  }
  ui["perm-options"]?.querySelectorAll(".perm-option").forEach((btn) => {
    const activeOpt = btn.dataset.gate === mode && !sandboxed;
    btn.classList.toggle("active", activeOpt);
    btn.setAttribute("aria-pressed", activeOpt ? "true" : "false");
  });
  // A choice from further down is in use: show it.
  if (ui["perm-more"] && (mode === "dev" || mode === "full_auto" || ultraspeed || unplugged)) ui["perm-more"].open = true;
  // Without the sandbox there is nothing to switch: commands have the internet.
  const network = data?.network;
  if (ui["perm-network-row"]) ui["perm-network-row"].hidden = !network || (mode === "free" && !sandboxed);
  if (ui["perm-network"] && network) {
    ui["perm-network"].checked = network.commands === "allow";
    // What a flag or the project's own settings say holds for the whole run.
    ui["perm-network"].disabled = network.from === "flag" || network.from === "project";
  }
  if (ui["perm-ultraspeed"]) {
    ui["perm-ultraspeed"].checked = ultraspeed;
  }
  if (ui["perm-unplugged"]) {
    ui["perm-unplugged"].checked = unplugged;
  }
  if (ui["composer-unplugged"]) {
    ui["composer-unplugged"].hidden = !unplugged;
  }
  if (!unplugged) hideUnpluggedMeter();
  if (ui["perm-no-push"]) {
    ui["perm-no-push"].checked = noPush;
    ui["perm-no-push"].disabled = mode === "full_auto";
  }
}

function closePermPopover() {
  if (ui["perm-popover"]) ui["perm-popover"].hidden = true;
  if (ui["perm-full-confirm"]) ui["perm-full-confirm"].hidden = true;
  ui["perm-trigger"]?.setAttribute("aria-expanded", "false");
}

function openPermPopover() {
  closeTransientPopovers("perm-popover");
  if (!ui["perm-popover"]) return;
  ui["perm-popover"].hidden = false;
  ui["perm-trigger"]?.setAttribute("aria-expanded", "true");
  setBanner(ui["perm-feedback"], "");
  void loadPermissions();
}

function closeVaultPopover() {
  if (ui["vault-popover"]) ui["vault-popover"].hidden = true;
  ui["vault-trigger"]?.setAttribute("aria-expanded", "false");
}

function closeMemoryPopover() {
  if (ui["memory-popover"]) ui["memory-popover"].hidden = true;
}

function openMemoryPopover(initialQuery = "") {
  closeTransientPopovers("memory-popover");
  if (!ui["memory-popover"]) return;
  ui["memory-popover"].hidden = false;
  setBanner(ui["memory-feedback"], "");
  if (ui["memory-query-input"]) {
    if (initialQuery) ui["memory-query-input"].value = initialQuery;
    ui["memory-query-input"].focus();
  }
  if (initialQuery) {
    void runMemorySearch();
  }
}

async function runMemorySearch() {
  const query = safe(ui["memory-query-input"]?.value || "").trim();
  const list = ui["memory-results"];
  if (!query) {
    setBanner(ui["memory-feedback"], "Enter a keyword or regex pattern to search.", "error");
    return;
  }
  const btn = ui["memory-search-btn"];
  if (btn) btn.disabled = true;
  setBanner(ui["memory-feedback"], "Searching Bitter-Lesson local Markdown memory…", "");
  try {
    const res = await fetch("/api/memory/search", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        query,
        regex: Boolean(ui["memory-regex-toggle"]?.checked),
        scope: ui["memory-all-scope-toggle"]?.checked ? "all" : "project",
        limit: 20,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["memory-feedback"], safe(data.error || "Memory search failed."), "error");
      return;
    }
    const matches = Array.isArray(data.matches) ? data.matches : [];
    setBanner(
      ui["memory-feedback"],
      matches.length > 0
        ? `Found ${matches.length} exact pointer match${matches.length === 1 ? "" : "es"}.`
        : "No matches in projected memory yet. Open Saved sessions and choose Sync Memory Index to search older conversations.",
      "ok",
    );
    if (!list) return;
    if (matches.length === 0) {
      const empty = document.createElement("div");
      empty.className = "vault-empty";
      empty.textContent = "No matching turns found.";
      list.replaceChildren(empty);
      return;
    }
    const nodes = matches.map((hit) => {
      const row = document.createElement("div");
      row.className = "memory-result-row";

      const meta = document.createElement("div");
      meta.className = "memory-result-meta";

      const ptr = document.createElement("strong");
      const seqLabel = hit.seq ? `#${Number(hit.seq)}` : "";
      ptr.textContent = hit.take_id
        ? `take:${safe(hit.take_id)}${seqLabel} · ${safe(hit.file || "")}:${Number(hit.line || 1)}`
        : `${safe(hit.file || "")}:${Number(hit.line || 1)}`;

      const snip = document.createElement("small");
      snip.textContent = safe(hit.snippet || "");

      meta.append(ptr, snip);
      row.append(meta);

      if (hit.take_id && sessionMode === "live") {
        const jump = document.createElement("button");
        jump.type = "button";
        jump.className = "button secondary btn-xs";
        jump.textContent = "Open";
        jump.addEventListener("click", () => {
          closeMemoryPopover();
          void resumeTake(hit.take_id);
        });
        row.append(jump);
      }
      return row;
    });
    list.replaceChildren(...nodes);
  } catch {
    setBanner(ui["memory-feedback"], "Memory search request failed.", "error");
  } finally {
    if (btn) btn.disabled = false;
  }
}

function openVaultPopover() {
  closeTransientPopovers("vault-popover");
  if (!ui["vault-popover"]) return;
  ui["vault-popover"].hidden = false;
  ui["vault-trigger"]?.setAttribute("aria-expanded", "true");
  setBanner(ui["vault-feedback"], "");
  void loadTraceVault();
}

function formatByteCount(bytes) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function formatRelativeOrDate(ms) {
  if (!ms) return "—";
  try {
    return new Date(Number(ms)).toLocaleString([], {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return String(ms);
  }
}

function renderTraceVault(data) {
  if (!data || typeof data !== "object") return;
  const cfg = data.config || {};
  const stats = data.stats || {};
  const enabled = Boolean(cfg.enabled);
  const cadence = Number(cfg.cadence_days) || 3;

  if (ui["vault-enabled"]) ui["vault-enabled"].checked = enabled;
  if (ui["vault-cadence"]) ui["vault-cadence"].value = String(cadence);
  if (ui["vault-license"]) ui["vault-license"].value = safe(cfg.license || "commercial-lab");
  if (ui["vault-anon-paths"]) ui["vault-anon-paths"].checked = cfg.anonymize_paths !== false;
  if (ui["vault-scrub-pii"]) ui["vault-scrub-pii"].checked = cfg.scrub_pii !== false;
  if (ui["vault-only-new"]) ui["vault-only-new"].checked = cfg.only_new !== false;

  if (ui["vault-trigger"]) ui["vault-trigger"].classList.toggle("active", enabled);
  if (ui["vault-pill-state"]) {
    const pending = Number(stats.pending_takes) || 0;
    ui["vault-pill-state"].textContent = enabled
      ? `Auto · ${cadence}d`
      : pending > 0
        ? `${pending} new`
        : "Off";
  }

  if (ui["vault-stat-total"]) ui["vault-stat-total"].textContent = String(Number(stats.total_takes) || 0);
  if (ui["vault-stat-pending"]) ui["vault-stat-pending"].textContent = String(Number(stats.pending_takes) || 0);
  if (ui["vault-stat-bundles"]) {
    ui["vault-stat-bundles"].textContent = String(
      Number(stats.total_bundles) || (Array.isArray(data.bundles) ? data.bundles.length : 0),
    );
  }
  if (ui["vault-verified-summary"]) {
    const vCount = Number(stats.verified_pass_takes) || 0;
    const pCount = Number(stats.total_preference_pairs) || 0;
    ui["vault-verified-summary"].textContent = pCount > 0
      ? `${vCount} verified RL · ${pCount} DPO pairs`
      : `${vCount} verified RL`;
  }
  if (ui["vault-dir-path"]) {
    const dir = safe(data.vault_dir || "~/Documents/Recodeing-Traces");
    ui["vault-dir-path"].textContent = `Folder: ${dir}`;
    ui["vault-dir-path"].title = dir;
  }
  if (ui["vault-next-run"]) {
    ui["vault-next-run"].textContent = enabled && stats.next_export_ms
      ? `Next auto: ${formatRelativeOrDate(stats.next_export_ms)}`
      : "Manual only";
  }

  const list = ui["vault-bundles"];
  if (!list) return;
  const bundles = Array.isArray(data.bundles) ? data.bundles : [];
  if (bundles.length === 0) {
    const empty = document.createElement("div");
    empty.className = "vault-empty";
    empty.textContent = "No .zip bundles created yet. Click Export .zip Now or turn Auto-Save on.";
    list.replaceChildren(empty);
    return;
  }
  const nodes = bundles.map((bundle) => {
    const row = document.createElement("div");
    row.className = "vault-bundle-row";

    const meta = document.createElement("div");
    meta.className = "vault-bundle-meta";

    const nameEl = document.createElement("strong");
    nameEl.textContent = safe(bundle.filename || "bundle.zip");

    const infoParts = [formatByteCount(bundle.size_bytes)];
    if (bundle.trace_count != null) infoParts.push(`${Number(bundle.trace_count)} traces`);
    if (bundle.created_ms) infoParts.push(formatRelativeOrDate(bundle.created_ms));
    const subEl = document.createElement("small");
    subEl.textContent = infoParts.join(" · ");

    meta.append(nameEl, subEl);

    const dlBtn = document.createElement("button");
    dlBtn.type = "button";
    dlBtn.className = "button secondary btn-xs";
    dlBtn.textContent = "Download";
    dlBtn.addEventListener("click", () => {
      void downloadVaultBundle(safe(bundle.filename));
    });

    row.append(meta, dlBtn);
    return row;
  });
  list.replaceChildren(...nodes);
}

async function loadTraceVault() {
  try {
    const res = await fetch("/api/traces/vault", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    const data = await res.json();
    if (!res.ok) return void setBanner(ui["vault-feedback"], safe(data.message || data.error), "error");
    renderTraceVault(data);
  } catch {
    // Non-fatal.
  }
}

async function saveTraceVaultConfig(overridePatch = null) {
  const payload = overridePatch || {
    enabled: Boolean(ui["vault-enabled"]?.checked),
    cadence_days: Number(ui["vault-cadence"]?.value) || 3,
    license: ui["vault-license"]?.value || "commercial-lab",
    anonymize_paths: Boolean(ui["vault-anon-paths"]?.checked),
    scrub_pii: Boolean(ui["vault-scrub-pii"]?.checked),
    only_new: Boolean(ui["vault-only-new"]?.checked),
  };
  try {
    const res = await fetch("/api/traces/vault/config", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(payload),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["vault-feedback"], safe(data.message || data.error || "Could not save the saved-sessions settings."), "error");
      return null;
    }
    renderTraceVault(data);
    const enabled = Boolean(data.config?.enabled);
    const cadence = Number(data.config?.cadence_days) || 3;
    setBanner(
      ui["vault-feedback"],
      enabled
        ? `Auto-Save enabled (every ${cadence} day${cadence === 1 ? "" : "s"}).`
        : "Auto-Save paused.",
      "ok",
    );
    return data;
  } catch {
    setBanner(ui["vault-feedback"], "Could not save the saved-sessions settings.", "error");
    return null;
  }
}

async function exportTraceVault(onlyNewOverride = null) {
  const btnNow = ui["vault-export-now"];
  const btnAll = ui["vault-export-all"];
  if (btnNow) btnNow.disabled = true;
  if (btnAll) btnAll.disabled = true;
  setBanner(ui["vault-feedback"], "Scrubbing & packaging .zip bundle…", "");
  try {
    const body = onlyNewOverride === null ? {} : { only_new: Boolean(onlyNewOverride) };
    const res = await fetch("/api/traces/vault/export", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(body),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["vault-feedback"], safe(data.message || data.error || "Could not export traces."), "error");
      return null;
    }
    if (data.status) renderTraceVault(data.status);
    else void loadTraceVault();

    if (data.exported && data.bundle) {
      const b = data.bundle;
      setBanner(
        ui["vault-feedback"],
        `Saved ${safe(b.filename)} (${Number(b.trace_count || 0)} traces, ${formatByteCount(b.size_bytes)}).`,
        "ok",
      );
      return b;
    }
    setBanner(
      ui["vault-feedback"],
      "No new unexported traces yet. Use Export All Traces to re-bundle previous sessions.",
      "ok",
    );
    return null;
  } catch {
    setBanner(ui["vault-feedback"], "Trace export failed.", "error");
    return null;
  } finally {
    if (btnNow) btnNow.disabled = false;
    if (btnAll) btnAll.disabled = false;
  }
}

async function syncMemoryIndex() {
  const btn = ui["vault-sync-memory"];
  if (btn) btn.disabled = true;
  setBanner(ui["vault-feedback"], "Projecting raw logs into Markdown memory…", "");
  try {
    const res = await fetch("/api/memory/backfill", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["vault-feedback"], safe(data.error || "Could not sync memory index."), "error");
      return;
    }
    setBanner(
      ui["vault-feedback"],
      `Projected ${Number(data.projected_takes || 0)} sessions into ${safe(data.memory_dir || "memory/")}.`,
      "ok",
    );
  } catch {
    setBanner(ui["vault-feedback"], "Memory index sync failed.", "error");
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function downloadVaultBundle(filename) {
  if (!filename) return;
  try {
    const res = await fetch(`/api/traces/vault/download/${encodeURIComponent(filename)}`, {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) {
      setBanner(ui["vault-feedback"], "Could not download bundle.", "error");
      return;
    }
    const blob = await res.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  } catch {
    setBanner(ui["vault-feedback"], "Could not download bundle.", "error");
  }
}

async function loadPermissions() {
  try {
    const res = await fetch("/api/permissions", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderPermissionUi(data);
  } catch {
    // Non-fatal in mock/unavailable state.
  }
}

async function setPermissionMode(mode, confirmFullAccess = false) {
  if (mode === "free" && !confirmFullAccess) {
    ui["perm-full-confirm"]?.removeAttribute("hidden");
    ui["perm-full-confirm"]?.scrollIntoView({ block: "nearest" });
    return false;
  }
  try {
    const res = await fetch("/api/permissions", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        gate_mode: mode,
        confirm_full_access: Boolean(confirmFullAccess),
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["perm-feedback"], safe(data.error || "The level could not be changed."), "error");
      return false;
    }
    if (ui["perm-full-confirm"]) ui["perm-full-confirm"].hidden = true;
    renderPermissionUi(data);
    setBanner(
      ui["perm-feedback"],
      `${safe(data.label || mode)}. ${data.kept ? "It stays that way, here and in the terminal." : "Until Recodeing is closed."}`,
      "ok",
    );
    void loadCliStatus();
    return true;
  } catch {
    setBanner(ui["perm-feedback"], "The level could not be changed: Recodeing did not answer.", "error");
    return false;
  }
}

async function updatePermissionFlags(flags) {
  try {
    const res = await fetch("/api/permissions", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify(flags),
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      setBanner(ui["perm-feedback"], safe(data.error || "That could not be changed."), "error");
      void loadPermissions();
      return false;
    }
    renderPermissionUi(data);
    setBanner(
      ui["perm-feedback"],
      "Saved.",
      "ok",
    );
    return true;
  } catch {
    setBanner(ui["perm-feedback"], "That could not be changed: Recodeing did not answer.", "error");
    return false;
  }
}

function hideSlashPalette() {
  slashSuggestions = [];
  slashActiveIndex = 0;
  if (ui["slash-palette"]) {
    ui["slash-palette"].hidden = true;
    ui["slash-palette"].replaceChildren();
  }
}
