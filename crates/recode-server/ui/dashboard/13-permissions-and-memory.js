
function permissionModeLabel(mode) {
  if (mode === "free") return "Full access";
  if (mode === "full_auto") return "On its own";
  if (mode === "workspace") return "This project";
  if (mode === "dev") return "Safe commands";
  return "Ask first";
}

// The folder whose network the switch shows. Another window can open a different one.
let networkFolder = null;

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
    networkFolder = network.folder;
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
