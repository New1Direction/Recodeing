"use strict";
// Background runs load their scripts the first time they are opened. Before that there is only their number, in the side
// bar and in the top bar.

(function () {
  let loading = null;

  function token() {
    try {
      return sessionStorage.getItem("recode-session-token") || "";
    } catch {
      return "";
    }
  }

  function loadStyle() {
    if (document.querySelector('link[href="/walkaway.css"]')) return;
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = "/walkaway.css";
    document.head.appendChild(link);
  }

  async function loadParts() {
    loadStyle();
    for (const part of ["walkaway-drawer", "walkaway-proof", "walkaway-app"]) await loadPart(part);
    window.RecodeWalkAwayApp.mount(document.getElementById("walkaway-view"), token);
  }

  /** Shows the runs as they are now. The page calls this each time the screen is opened. */
  async function load() {
    const isFirst = !loading;
    try {
      await (loading ??= loadParts());
      if (!isFirst) window.RecodeWalkAwayApp.onShow();
    } catch (error) {
      loading = null;
      document.getElementById("walkaway-view").textContent = `Background runs did not open: ${error.message}.`;
    }
  }

  async function openRun(id) {
    switchView("walkaway");
    await load();
    await window.RecodeWalkAwayApp?.selectRun(id, true);
  }

  /** How many run, in the side bar and in the top bar. */
  async function count() {
    const session = token();
    if (!session) return;
    const answer = await fetch("/api/walkaway/runs", { headers: { Authorization: `Bearer ${session}` } }).catch(() => null);
    const data = answer?.ok ? await answer.json() : null;
    if (!Array.isArray(data?.runs)) return;
    const active = data.runs.filter((one) => ["RUNNING", "RESUMED", "FUSE_BLOWN"].includes(one.state));
    const stopped = active.filter((one) => one.state === "FUSE_BLOWN").length;
    const badge = document.getElementById("rail-walkaway-badge");
    if (badge) {
      badge.textContent = String(active.length || data.runs.length);
      badge.hidden = data.runs.length === 0;
    }
    const pill = document.getElementById("wa-topbar-hud");
    if (!pill || active.length === 0) return;
    loadStyle();
    pill.hidden = false;
    pill.classList.toggle("tripped", stopped > 0);
    const words = stopped > 0 ? `${stopped} stopped at the limit` : `${active.length} in the background`;
    if (typeof globalThis.rcSetIconText === "function") globalThis.rcSetIconText(pill, stopped > 0 ? "alert" : "layers", words, 13);
    else pill.textContent = words;
  }

  document.getElementById("wa-topbar-hud")?.addEventListener("click", () => switchView("walkaway"));
  // From another screen the runs come back as they were left. On the screen itself its entry leads to all of them.
  document.getElementById("nav-walkaway")?.addEventListener("click", () => {
    if (!document.getElementById("walkaway-view").hidden) window.RecodeWalkAwayApp?.showAll();
  }, { capture: true });
  setTimeout(() => void count(), 350);

  window.RecodeWalkAway = { open: () => switchView("walkaway"), load, openRun };
})();
