
// ---------- Codebase Knowledge Graph ----------
let codeGraphData = null;
let codeGraphLoading = false;
let codeGraphLayout = [];
let codeGraphHover = null;

function graphBasename(p) {
  const parts = String(p || "").split("/");
  return parts[parts.length - 1] || p;
}

function buildBrowserGraphFallback() {
  const nodes = (workspaceFilesList || [])
    .filter((f) => /\.(rs|ts|tsx|js|jsx|mjs|cjs|py|go)$/i.test(String(f.path || "")))
    .slice(0, 160)
    .map((f) => ({ id: f.path, path: f.path, lang: "", symbols: 0, imports: 0, imported_by: 0 }));
  return { nodes, edges: [], scanned_files: nodes.length, truncated: false };
}

async function loadCodeGraph(force) {
  if (codeGraphLoading) return;
  if (codeGraphData && !force) {
    renderCodeGraph();
    return;
  }
  codeGraphLoading = true;
  if (ui["files-graph-meta"]) ui["files-graph-meta"].textContent = "Indexing local module dependencies…";
  try {
    if (standaloneBrowserOs) {
      if (!workspaceFilesList || workspaceFilesList.length === 0) await loadFilesList();
      codeGraphData = buildBrowserGraphFallback();
    } else {
      const res = await fetch("/api/graph", { credentials: "same-origin", headers: apiHeaders(false) });
      const data = await res.json().catch(() => ({}));
      if (!res.ok || !data.graph) throw new Error(safe(data.message || `HTTP ${res.status}`));
      codeGraphData = data.graph;
    }
  } catch (err) {
    codeGraphData = null;
    if (ui["files-graph-meta"]) {
      ui["files-graph-meta"].textContent = `Could not build graph: ${safe(err?.message || "request failed")}`;
    }
    codeGraphLoading = false;
    return;
  }
  codeGraphLoading = false;
  renderCodeGraph();
}

function filteredGraph() {
  const g = codeGraphData || { nodes: [], edges: [] };
  const q = safe(ui["files-graph-filter"]?.value || "").trim().toLowerCase();
  if (!q) return g;
  const seed = new Set(g.nodes.filter((n) => n.path.toLowerCase().includes(q)).map((n) => n.id));
  const keep = new Set(seed);
  for (const e of g.edges) {
    if (seed.has(e.from) || seed.has(e.to)) {
      keep.add(e.from);
      keep.add(e.to);
    }
  }
  return {
    nodes: g.nodes.filter((n) => keep.has(n.id)),
    edges: g.edges.filter((e) => keep.has(e.from) && keep.has(e.to)),
  };
}

function renderCodeGraph() {
  const g = filteredGraph();
  const meta = ui["files-graph-meta"];
  if (meta) {
    const total = codeGraphData?.nodes?.length || 0;
    meta.textContent = `${g.nodes.length} of ${total} modules · ${g.edges.length} local edges${codeGraphData?.truncated ? " · truncated" : ""}`;
  }
  drawCodeGraphCanvas(g);
  const list = ui["files-graph-list"];
  if (!list) return;
  list.replaceChildren();
  const ranked = g.nodes
    .slice()
    .sort((a, b) => b.imported_by + b.imports - (a.imported_by + a.imports) || b.symbols - a.symbols)
    .slice(0, 60);
  for (const n of ranked) {
    const li = document.createElement("li");
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "graph-hub-btn";
    btn.title = safe(n.path);
    const path = document.createElement("span");
    path.className = "graph-hub-path";
    path.textContent = safe(n.path);
    const m = document.createElement("span");
    m.className = "graph-hub-meta";
    m.textContent = `↓${Number(n.imported_by) || 0} ↑${Number(n.imports) || 0}`;
    btn.append(path, m);
    btn.addEventListener("click", () => void openEditorFile(n.path));
    li.append(btn);
    list.append(li);
  }
  if (ranked.length === 0) {
    const li = document.createElement("li");
    li.className = "files-search-meta";
    li.textContent = "No modules match this filter.";
    list.append(li);
  }
}

function drawCodeGraphCanvas(g) {
  const canvas = ui["files-graph-canvas"];
  if (!canvas) return;
  const rect = canvas.getBoundingClientRect();
  const w = Math.max(1, Math.round(rect.width));
  const h = Math.max(1, Math.round(rect.height));
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);

  const nodes = g.nodes.slice(0, 120);
  const ids = new Set(nodes.map((n) => n.id));
  const deg = (n) => (Number(n.imported_by) || 0) + (Number(n.imports) || 0);
  const sorted = nodes.slice().sort((a, b) => deg(b) - deg(a));
  const cx = w / 2;
  const cy = h / 2;
  const maxR = Math.min(w, h) / 2 - 14;
  const pos = new Map();
  sorted.forEach((n, i) => {
    // Golden-angle spiral: hubs at center, leaves on the rim.
    const t = sorted.length > 1 ? i / (sorted.length - 1) : 0;
    const r = maxR * Math.sqrt(t);
    const a = i * 2.39996;
    pos.set(n.id, { x: cx + r * Math.cos(a), y: cy + r * Math.sin(a), n });
  });
  codeGraphLayout = Array.from(pos.values());

  const hoverId = codeGraphHover?.n?.id || null;
  const dark = document.documentElement.dataset.themeMode !== "light";
  for (const e of g.edges) {
    if (!ids.has(e.from) || !ids.has(e.to)) continue;
    const a = pos.get(e.from);
    const b = pos.get(e.to);
    const hot = hoverId && (e.from === hoverId || e.to === hoverId);
    ctx.strokeStyle = hot
      ? "rgba(167,139,250,0.9)"
      : dark
        ? "rgba(148,163,184,0.18)"
        : "rgba(71,85,105,0.2)";
    ctx.lineWidth = hot ? 1.4 : 0.8;
    ctx.beginPath();
    ctx.moveTo(a.x, a.y);
    ctx.lineTo(b.x, b.y);
    ctx.stroke();
  }
  for (const p of codeGraphLayout) {
    const r = 2.5 + Math.min(6, Math.sqrt(deg(p.n)) * 1.6);
    const hot = p.n.id === hoverId;
    ctx.fillStyle = hot ? "#c4b5fd" : deg(p.n) > 2 ? "#60a5fa" : dark ? "#94a3b8" : "#64748b";
    ctx.beginPath();
    ctx.arc(p.x, p.y, r, 0, Math.PI * 2);
    ctx.fill();
  }
  if (codeGraphHover) {
    const label = graphBasename(codeGraphHover.n.path);
    ctx.font = "11px ui-monospace, SFMono-Regular, Menlo, monospace";
    const tw = ctx.measureText(label).width;
    const lx = Math.min(w - tw - 10, Math.max(4, codeGraphHover.x + 8));
    const ly = Math.max(14, codeGraphHover.y - 8);
    ctx.fillStyle = dark ? "rgba(15,17,24,0.92)" : "rgba(255,255,255,0.95)";
    ctx.fillRect(lx - 4, ly - 11, tw + 8, 16);
    ctx.fillStyle = dark ? "#e2e8f0" : "#0f172a";
    ctx.fillText(label, lx, ly);
  }
}

function graphNodeAt(ev) {
  const canvas = ui["files-graph-canvas"];
  if (!canvas) return null;
  const rect = canvas.getBoundingClientRect();
  const x = ev.clientX - rect.left;
  const y = ev.clientY - rect.top;
  let best = null;
  let bestD = 144;
  for (const p of codeGraphLayout) {
    const d = (p.x - x) ** 2 + (p.y - y) ** 2;
    if (d < bestD) {
      bestD = d;
      best = p;
    }
  }
  return best;
}

ui["files-graph-canvas"]?.addEventListener("mousemove", (ev) => {
  const hit = graphNodeAt(ev);
  if (hit?.n?.id === codeGraphHover?.n?.id) return;
  codeGraphHover = hit;
  drawCodeGraphCanvas(filteredGraph());
});
ui["files-graph-canvas"]?.addEventListener("mouseleave", () => {
  codeGraphHover = null;
  drawCodeGraphCanvas(filteredGraph());
});
ui["files-graph-canvas"]?.addEventListener("click", (ev) => {
  const hit = graphNodeAt(ev);
  if (hit) void openEditorFile(hit.n.path);
});
ui["files-graph-filter"]?.addEventListener("input", () => {
  codeGraphHover = null;
  renderCodeGraph();
});
