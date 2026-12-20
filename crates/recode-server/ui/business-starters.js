"use strict";
// Instant `<1s` Interactive Business Starter Bundles (`quotes`, `inventory`, `booking`) +
// RFC-4180 CSV Exporter for both Desktop (`Recodeing.app`) and Standalone Browser Studio.
// Pure DOM APIs only; zero color emojis.
(() => {
  const SHARED_CSS = `:root {
  --bg: #0b0e14; --panel: #131822; --panel-2: #19202d; --border: rgba(255,255,255,.1);
  --text: #f3f5f8; --muted: #94a3b8; --accent: #4ade80; --warn: #fbbf24; --danger: #f87171;
}
* { box-sizing: border-box; }
body {
  margin: 0; min-height: 100dvh; padding: 22px 16px 44px;
  background: radial-gradient(circle at 50% 0%, rgba(74,222,128,.1), transparent 55%), var(--bg);
  color: var(--text); font-family: -apple-system, BlinkMacSystemFont, "Inter", system-ui, sans-serif;
}
.wrap { max-width: 900px; margin: 0 auto; display: flex; flex-direction: column; gap: 16px; }
.top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 10px; }
.brand-sub { margin: 4px 0 0; color: var(--muted); font-size: 13px; }
h1 { margin: 0; font-size: 22px; letter-spacing: -0.02em; }
.kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(165px, 1fr)); gap: 10px; }
.kpi { padding: 13px 15px; border-radius: 14px; background: var(--panel); border: 1px solid var(--border); }
.kpi span { display: block; font-size: 12px; color: var(--muted); }
.kpi strong { display: block; margin-top: 4px; font-size: 21px; }
.card { padding: 16px; border-radius: 15px; background: var(--panel); border: 1px solid var(--border); }
.card h2 { margin: 0 0 11px; font-size: 14.5px; }
.grid-form { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: 9px; }
input, select {
  width: 100%; padding: 8px 10px; border-radius: 9px; border: 1px solid var(--border);
  background: var(--panel-2); color: var(--text); font-size: 13px;
}
button {
  padding: 8px 13px; border-radius: 9px; border: 1px solid var(--border);
  background: var(--panel-2); color: var(--text); font-weight: 600; font-size: 12.5px; cursor: pointer;
}
button.primary { background: var(--accent); color: #052e16; border-color: transparent; }
button.sm { padding: 4px 9px; font-size: 11.5px; }
.toolbar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; justify-content: space-between; margin-bottom: 10px; }
.banner-warn {
  padding: 10px 13px; border-radius: 11px; background: rgba(251,191,36,.12);
  border: 1px solid rgba(251,191,36,.35); color: var(--warn); font-size: 12.5px; font-weight: 600;
}
.banner-ok {
  padding: 10px 13px; border-radius: 11px; background: rgba(74,222,128,.12);
  border: 1px solid rgba(74,222,128,.35); color: var(--accent); font-size: 12.5px; font-weight: 600;
}
.table-wrap { overflow-x: auto; }
table { width: 100%; border-collapse: collapse; font-size: 13px; }
th, td { text-align: left; padding: 9px 7px; border-bottom: 1px solid var(--border); }
th { color: var(--muted); font-weight: 600; font-size: 11.5px; }
.pill { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 11px; font-weight: 600; }
.pill.ok { background: rgba(74,222,128,.14); color: var(--accent); }
.pill.warn { background: rgba(251,191,36,.14); color: var(--warn); }
.pill.low { background: rgba(248,113,113,.16); color: var(--danger); }
.row-actions, .tabs { display: flex; gap: 6px; flex-wrap: wrap; }
.tabs button.active { background: var(--accent); color: #052e16; border-color: transparent; }
@media print {
  body { background: #fff; color: #111; padding: 0; }
  .no-print { display: none !important; }
  .card, .kpi { background: #fff; border-color: #ddd; color: #111; }
}`;

  const PORTABLE_SDK_SNIPPET = `(() => {
  if (globalThis.RecodeDB) return;
  const slug = globalThis.__RECODE_APP_SLUG__ || "starter";
  const key = "recode_portable_db_" + slug;
  const load = () => {
    try { const r = localStorage.getItem(key); if (r) return JSON.parse(r); } catch {}
    return JSON.parse(JSON.stringify(globalThis.__RECODE_DB_SEED__ || { kv: {}, collections: {} }));
  };
  const save = (db) => { try { localStorage.setItem(key, JSON.stringify(db)); } catch {} };
  globalThis.RecodeDB = {
    slug,
    mode: () => "portable",
    collection(name) {
      return {
        async list() { const db = load(); return [...(db.collections[name] || [])]; },
        async add(doc) {
          const db = load();
          const list = db.collections[name] || (db.collections[name] = []);
          const item = { ...(doc || {}), id: (doc && doc.id) || ("doc_" + Math.random().toString(36).slice(2, 9)) };
          list.push(item); save(db); return item;
        },
        async update(id, patch) {
          const db = load();
          const hit = (db.collections[name] || []).find((r) => r && r.id === id);
          if (hit) Object.assign(hit, patch || {});
          save(db); return hit || null;
        },
        async remove(id) {
          const db = load();
          db.collections[name] = (db.collections[name] || []).filter((r) => !r || r.id !== id);
          save(db); return { deleted: true };
        },
      };
    },
  };
})();`;

  const APP_HELPER_JS = `function toCsvCell(v) {
  const raw = v === null || v === undefined ? "" : String(v);
  const safe = /^[=+\\-@]/.test(raw) ? ("'" + raw) : raw;
  return /[",\\r\\n]/.test(safe) ? ('"' + safe.replace(/"/g, '""') + '"') : safe;
}
function dlCsv(file, cols, rows) {
  const lines = [cols.map(toCsvCell).join(",")];
  for (const r of rows) lines.push(cols.map((c) => toCsvCell(r[c])).join(","));
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([lines.join("\\r\\n")], { type: "text/csv;charset=utf-8" }));
  a.download = file; a.click();
}
function el(t, c, txt) {
  const n = document.createElement(t);
  if (c) n.className = c;
  if (txt !== undefined && txt !== null) n.textContent = String(txt);
  return n;
}`;

  function buildStarterData(tplId) {
    const today = new Date().toISOString().slice(0, 10);
    if (tplId === "quotes") {
      const seedRows = [
        { id: "q_1", client: "Northstar Dental", service: "Quarterly HVAC Maintenance", qty: 1, rate: 850, tax: 8.25, status: "Paid" },
        { id: "q_2", client: "Oakridge Bakery", service: "Walk-In Cooler Repair", qty: 2, rate: 320, tax: 8.25, status: "Sent" },
      ];
      const bodyMarkup = `<main class="wrap">
  <header class="top">
    <div><h1>Client Quotes &amp; Invoices</h1><p class="brand-sub">Create itemized quotes, track Paid vs Pending, and print clean client PDFs.</p></div>
    <div class="row-actions no-print"><button type="button" id="export-csv">Export CSV</button><button type="button" id="print-btn">Print / PDF</button></div>
  </header>
  <section class="kpis" id="kpis"></section>
  <section class="card no-print"><h2>New Quote / Invoice</h2>
    <form id="add-form" class="grid-form">
      <input name="client" placeholder="Client Name" required /><input name="service" placeholder="Service / Item" required />
      <input name="qty" type="number" min="1" value="1" required /><input name="rate" type="number" min="0" step="0.01" placeholder="Rate ($)" required />
      <input name="tax" type="number" min="0" step="0.1" value="8.25" /><button type="submit" class="primary">+ Create Quote</button>
    </form>
  </section>
  <section class="card"><div class="toolbar"><h2>Quotes &amp; Invoices</h2></div>
    <div class="table-wrap"><table><thead><tr><th>Client</th><th>Item</th><th>Total</th><th>Status</th><th class="no-print">Actions</th></tr></thead><tbody id="rows"></tbody></table></div>
  </section>
</main>`;
      const appJs = `"use strict";\n${APP_HELPER_JS}\nconst col = globalThis.RecodeDB.collection("quotes");
const SEED = ${JSON.stringify(seedRows)};
let items = [];
const totalOf = (q) => Number(q.qty || 1) * Number(q.rate || 0) * (1 + Number(q.tax || 0) / 100);
const fmt = (n) => "$" + Number(n || 0).toFixed(2);
function render() {
  const kpis = document.getElementById("kpis"); kpis.replaceChildren();
  const paid = items.filter((i) => i.status === "Paid").reduce((s, i) => s + totalOf(i), 0);
  const pend = items.filter((i) => i.status !== "Paid").reduce((s, i) => s + totalOf(i), 0);
  for (const [l, v] of [["Total Quoted", fmt(paid + pend)], ["Collected (Paid)", fmt(paid)], ["Outstanding", fmt(pend)]]) {
    const c = el("div", "kpi"); c.append(el("span", null, l), el("strong", null, v)); kpis.append(c);
  }
  const tb = document.getElementById("rows"); tb.replaceChildren();
  for (const it of items) {
    const tr = el("tr");
    tr.append(el("td", null, it.client), el("td", null, it.service + " (x" + it.qty + ")"), el("td", null, fmt(totalOf(it))));
    const st = el("td"); st.append(el("span", "pill " + (it.status === "Paid" ? "ok" : "warn"), it.status || "Sent"));
    const act = el("td", "row-actions no-print");
    const tBtn = el("button", "sm", it.status === "Paid" ? "Mark Sent" : "Mark Paid");
    tBtn.onclick = async () => { await col.update(it.id, { status: it.status === "Paid" ? "Sent" : "Paid" }); await load(); };
    const dBtn = el("button", "sm", "Delete");
    dBtn.onclick = async () => { await col.remove(it.id); await load(); };
    act.append(tBtn, dBtn); tr.append(st, act); tb.append(tr);
  }
}
async function load() { items = await col.list(); if (!items.length) { for (const s of SEED) await col.add(s); items = await col.list(); } render(); }
document.getElementById("add-form")?.addEventListener("submit", async (e) => {
  e.preventDefault(); const fd = new FormData(e.currentTarget);
  await col.add({ client: fd.get("client"), service: fd.get("service"), qty: Number(fd.get("qty") || 1), rate: Number(fd.get("rate") || 0), tax: Number(fd.get("tax") || 0), status: "Sent" });
  e.currentTarget.reset(); await load();
});
document.getElementById("print-btn")?.addEventListener("click", () => window.print());
document.getElementById("export-csv")?.addEventListener("click", () => dlCsv("quotes.csv", ["id", "client", "service", "qty", "rate", "tax", "status"], items));
void load();`;
      return wrapStarter("quotes", "client-quotes", "Client Quotes & Invoices", "quotes", seedRows, bodyMarkup, appJs,
        "Customize my live Client Quotes & Invoices app: set our company name, brand colors, default tax rate, and payment terms.");
    }

    if (tplId === "inventory") {
      const seedRows = [
        { id: "inv_1", sku: "FLT-204", name: "HEPA Air Filter Pack", category: "Filters", qty: 18, reorder_at: 6 },
        { id: "inv_2", sku: "VLV-108", name: "Brass Shutoff Valve 3/4in", category: "Plumbing", qty: 3, reorder_at: 5 },
      ];
      const bodyMarkup = `<main class="wrap">
  <header class="top"><div><h1>Inventory &amp; Order Tracker</h1><p class="brand-sub">Live SKU counts, low-stock reorder alerts, and 1-click CSV export.</p></div><button type="button" id="export-csv">Export CSV</button></header>
  <div id="low-alert" class="banner-warn" hidden></div>
  <section class="kpis" id="kpis"></section>
  <section class="card"><h2>Add SKU / Product</h2>
    <form id="add-form" class="grid-form">
      <input name="sku" placeholder="SKU Code" required /><input name="name" placeholder="Product Name" required />
      <input name="category" placeholder="Category" value="Parts" /><input name="qty" type="number" min="0" value="10" required />
      <input name="reorder_at" type="number" min="0" value="5" required /><button type="submit" class="primary">+ Add SKU</button>
    </form>
  </section>
  <section class="card"><h2>Stock Ledger</h2>
    <div class="table-wrap"><table><thead><tr><th>SKU</th><th>Product</th><th>Stock</th><th>Status</th><th>Adjust</th></tr></thead><tbody id="rows"></tbody></table></div>
  </section>
</main>`;
      const appJs = `"use strict";\n${APP_HELPER_JS}\nconst col = globalThis.RecodeDB.collection("inventory");
const SEED = ${JSON.stringify(seedRows)};
let items = [];
function render() {
  const low = items.filter((i) => Number(i.qty) <= Number(i.reorder_at));
  const al = document.getElementById("low-alert"); al.hidden = !low.length;
  if (low.length) al.textContent = "Low-stock reorder alert: " + low.map((i) => i.sku + " (" + i.qty + " left)").join(", ");
  const kpis = document.getElementById("kpis"); kpis.replaceChildren();
  const units = items.reduce((s, i) => s + Number(i.qty || 0), 0);
  for (const [l, v] of [["Active SKUs", items.length], ["Total Units", units], ["Need Reorder", low.length]]) {
    const c = el("div", "kpi"); c.append(el("span", null, l), el("strong", null, v)); kpis.append(c);
  }
  const tb = document.getElementById("rows"); tb.replaceChildren();
  for (const it of items) {
    const isLow = Number(it.qty) <= Number(it.reorder_at);
    const tr = el("tr"); tr.append(el("td", null, it.sku), el("td", null, it.name), el("td", null, it.qty));
    const st = el("td"); st.append(el("span", "pill " + (isLow ? "low" : "ok"), isLow ? "Reorder" : "In Stock"));
    const act = el("td", "row-actions");
    const m = el("button", "sm", "-1"); m.onclick = async () => { await col.update(it.id, { qty: Math.max(0, Number(it.qty) - 1) }); await load(); };
    const p = el("button", "sm", "+1"); p.onclick = async () => { await col.update(it.id, { qty: Number(it.qty) + 1 }); await load(); };
    const d = el("button", "sm", "Delete"); d.onclick = async () => { await col.remove(it.id); await load(); };
    act.append(m, p, d); tr.append(st, act); tb.append(tr);
  }
}
async function load() { items = await col.list(); if (!items.length) { for (const s of SEED) await col.add(s); items = await col.list(); } render(); }
document.getElementById("add-form")?.addEventListener("submit", async (e) => {
  e.preventDefault(); const fd = new FormData(e.currentTarget);
  await col.add({ sku: String(fd.get("sku") || "").toUpperCase(), name: fd.get("name"), category: fd.get("category"), qty: Number(fd.get("qty") || 0), reorder_at: Number(fd.get("reorder_at") || 5) });
  e.currentTarget.reset(); await load();
});
document.getElementById("export-csv")?.addEventListener("click", () => dlCsv("inventory.csv", ["id", "sku", "name", "category", "qty", "reorder_at"], items));
void load();`;
      return wrapStarter("inventory", "inventory-tracker", "Inventory & Order Tracker", "inventory", seedRows, bodyMarkup, appJs,
        "Customize my live Inventory & Order Tracker: add supplier names, unit cost/margin columns, and our warehouse categories.");
    }

    if (tplId === "booking") {
      const seedRows = [
        { id: "bk_1", customer: "Maya Lin", contact: "555-0148", service: "Standard Service (60m) - $165", date: today, slot: "11:30 AM", status: "Confirmed" },
        { id: "bk_2", customer: "Jordan Vance", contact: "jordan@example.com", service: "Consultation (30m) - $75", date: today, slot: "02:00 PM", status: "Requested" },
      ];
      const bodyMarkup = `<main class="wrap">
  <header class="top"><div><h1>Booking &amp; Lead Portal</h1><p class="brand-sub">Accept client bookings from any phone and manage your schedule.</p></div>
    <div class="tabs"><button type="button" id="tab-book" class="active">Customer Booking</button><button type="button" id="tab-owner">Owner Schedule</button><button type="button" id="export-csv">Export CSV</button></div>
  </header>
  <div id="booked-msg" class="banner-ok" hidden>Booking received — your time slot is requested!</div>
  <section class="card" id="book-view"><h2>Book an Appointment</h2>
    <form id="book-form" class="grid-form">
      <input name="customer" placeholder="Your Full Name" required /><input name="contact" placeholder="Phone or Email" required />
      <select name="service"><option>Consultation (30m) - $75</option><option>Standard Service (60m) - $165</option><option>Priority Visit (90m) - $260</option></select>
      <input name="date" type="date" value="${today}" required /><select name="slot"><option>09:00 AM</option><option>11:30 AM</option><option>02:00 PM</option><option>04:30 PM</option></select>
      <button type="submit" class="primary">Request Booking</button>
    </form>
  </section>
  <section id="owner-view" hidden><div class="kpis" id="kpis" style="margin-bottom:12px"></div>
    <div class="card"><h2>Incoming Bookings</h2><div class="table-wrap"><table><thead><tr><th>Customer</th><th>Contact</th><th>Service</th><th>When</th><th>Status</th><th>Action</th></tr></thead><tbody id="rows"></tbody></table></div></div>
  </section>
</main>`;
      const appJs = `"use strict";\n${APP_HELPER_JS}\nconst col = globalThis.RecodeDB.collection("bookings");
const SEED = ${JSON.stringify(seedRows)};
let items = [];
function setTab(w) {
  const b = w === "book";
  document.getElementById("book-view").hidden = !b; document.getElementById("owner-view").hidden = b;
  document.getElementById("tab-book").classList.toggle("active", b); document.getElementById("tab-owner").classList.toggle("active", !b);
}
function render() {
  const kpis = document.getElementById("kpis"); kpis.replaceChildren();
  for (const [l, v] of [["Total Bookings", items.length], ["Awaiting Confirm", items.filter((i) => i.status === "Requested").length], ["Confirmed", items.filter((i) => i.status === "Confirmed").length]]) {
    const c = el("div", "kpi"); c.append(el("span", null, l), el("strong", null, v)); kpis.append(c);
  }
  const tb = document.getElementById("rows"); tb.replaceChildren();
  for (const it of items) {
    const tr = el("tr"); tr.append(el("td", null, it.customer), el("td", null, it.contact), el("td", null, it.service), el("td", null, it.date + " " + it.slot));
    const st = el("td"); st.append(el("span", "pill " + (it.status === "Confirmed" ? "ok" : "warn"), it.status || "Requested"));
    const act = el("td", "row-actions");
    const cBtn = el("button", "sm", it.status === "Confirmed" ? "Complete" : "Confirm");
    cBtn.onclick = async () => { await col.update(it.id, { status: it.status === "Confirmed" ? "Completed" : "Confirmed" }); await load(); };
    act.append(cBtn); tr.append(st, act); tb.append(tr);
  }
}
async function load() { items = await col.list(); if (!items.length) { for (const s of SEED) await col.add(s); items = await col.list(); } render(); }
document.getElementById("tab-book")?.addEventListener("click", () => setTab("book"));
document.getElementById("tab-owner")?.addEventListener("click", () => setTab("owner"));
document.getElementById("book-form")?.addEventListener("submit", async (e) => {
  e.preventDefault(); const fd = new FormData(e.currentTarget);
  await col.add({ customer: fd.get("customer"), contact: fd.get("contact"), service: fd.get("service"), date: fd.get("date"), slot: fd.get("slot"), status: "Requested" });
  e.currentTarget.reset(); const m = document.getElementById("booked-msg"); m.hidden = false; setTimeout(() => { m.hidden = true; }, 3200); await load();
});
document.getElementById("export-csv")?.addEventListener("click", () => dlCsv("bookings.csv", ["id", "customer", "contact", "service", "date", "slot", "status"], items));
void load();`;
      return wrapStarter("booking", "client-booking", "Booking & Lead Portal", "bookings", seedRows, bodyMarkup, appJs,
        "Customize my live Booking & Lead Portal: set our business name, real services & prices, business hours, and address.");
    }
    return null;
  }

  function wrapStarter(id, slug, title, collection, seedRows, bodyMarkup, appJs, customizePrompt) {
    const indexHtml = `<!DOCTYPE html>\n<html lang="en">\n<head>\n<meta charset="UTF-8" />\n<meta name="viewport" content="width=device-width, initial-scale=1.0" />\n<title>${title}</title>\n<link rel="stylesheet" href="styles.css" />\n<script src="./recode-app-sdk.js"></script>\n<script src="app.js" defer></script>\n</head>\n<body>\n${bodyMarkup}\n</body>\n</html>\n`;
    const seed = { kv: {}, collections: { [collection]: seedRows } };
    return {
      id,
      slug,
      title,
      collection,
      files: {
        "index.html": indexHtml,
        "styles.css": SHARED_CSS,
        "app.js": appJs,
      },
      seed,
      customizePrompt,
    };
  }

  function toCsvCell(val) {
    const raw = val === null || val === undefined ? "" : typeof val === "object" ? JSON.stringify(val) : String(val);
    const safe = /^[=+\-@]/.test(raw) ? `'${raw}` : raw;
    return /[",\r\n]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
  }

  function rowsToCsv(rows, preferredCols) {
    const list = Array.isArray(rows) ? rows : [];
    const colSet = new Set(Array.isArray(preferredCols) ? preferredCols : []);
    for (const r of list) {
      if (r && typeof r === "object") {
        for (const k of Object.keys(r)) colSet.add(k);
      }
    }
    const cols = colSet.size > 0 ? Array.from(colSet) : ["id"];
    const lines = [cols.map(toCsvCell).join(",")];
    for (const r of list) {
      const obj = r && typeof r === "object" ? r : { id: r };
      lines.push(cols.map((c) => toCsvCell(obj[c])).join(","));
    }
    return lines.join("\r\n");
  }

  function downloadCsv(filename, rows, preferredCols) {
    const csv = rowsToCsv(rows, preferredCols);
    const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = filename;
    a.click();
    return csv;
  }

  let currentBundle = null;
  let lastBlobUrl = "";

  function openInstantBrowserPreview(tplId) {
    const bundle = buildStarterData(tplId);
    if (!bundle) return null;
    currentBundle = bundle;
    const inlineHtml = `<!DOCTYPE html><html lang="en"><head><meta charset="UTF-8" /><meta name="viewport" content="width=device-width, initial-scale=1.0" /><title>${bundle.title}</title><style>${SHARED_CSS}</style></head><body>${bundle.files["index.html"].split("<body>")[1].split("</body>")[0]}<script>globalThis.__RECODE_APP_SLUG__=${JSON.stringify(bundle.slug)};globalThis.__RECODE_DB_SEED__=${JSON.stringify(bundle.seed)};${PORTABLE_SDK_SNIPPET}</script><script>${bundle.files["app.js"]}</script></body></html>`;
    if (lastBlobUrl && typeof URL.revokeObjectURL === "function") {
      try { URL.revokeObjectURL(lastBlobUrl); } catch {}
    }
    if (typeof Blob !== "undefined" && typeof URL.createObjectURL === "function") {
      lastBlobUrl = URL.createObjectURL(new Blob([inlineHtml], { type: "text/html;charset=utf-8" }));
      globalThis.RecodeAppCreator?.openPreview?.(lastBlobUrl);
    }
    const wsLabel = document.getElementById("workspace-name");
    if (wsLabel) wsLabel.textContent = bundle.slug;
    return bundle;
  }

  globalThis.RecodeBusinessStarters = {
    getStarterBundle: buildStarterData,
    openInstantBrowserPreview,
    getCurrentBundle: () => currentBundle,
    setCurrentBundle: (b) => { currentBundle = b; },
    rowsToCsv,
    downloadCsv,
  };
})();
