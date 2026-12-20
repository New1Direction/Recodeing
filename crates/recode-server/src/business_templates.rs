//! Instant `<1s` Pre-Built Interactive Business App Templates (`quotes`, `inventory`, `booking`)
//! for `POST /api/apps/create`.
//!
//! Renders a complete, working, `RecodeDB`-persisted small-business web app immediately upon click
//! (before spending a single AI token) so everyday business owners get instant value and can then
//! customize branding, fields, or workflows in plain English.

use std::fs;
use std::path::Path;

const SHARED_CSS: &str = r#":root {
  --bg: #0b0e14;
  --panel: #131822;
  --panel-2: #19202d;
  --border: rgba(255, 255, 255, 0.1);
  --text: #f3f5f8;
  --muted: #94a3b8;
  --accent: #4ade80;
  --warn: #fbbf24;
  --danger: #f87171;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  min-height: 100dvh;
  padding: 24px 18px 48px;
  background: radial-gradient(circle at 50% 0%, rgba(74, 222, 128, 0.1), transparent 55%), var(--bg);
  color: var(--text);
  font-family: -apple-system, BlinkMacSystemFont, "Inter", system-ui, sans-serif;
}
.wrap { max-width: 920px; margin: 0 auto; display: flex; flex-direction: column; gap: 18px; }
.top { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 12px; }
.brand-sub { margin: 4px 0 0; color: var(--muted); font-size: 13.5px; }
h1 { margin: 0; font-size: 24px; letter-spacing: -0.02em; }
.kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; }
.kpi { padding: 14px 16px; border-radius: 14px; background: var(--panel); border: 1px solid var(--border); }
.kpi span { display: block; font-size: 12px; color: var(--muted); }
.kpi strong { display: block; margin-top: 4px; font-size: 22px; letter-spacing: -0.02em; }
.card { padding: 18px; border-radius: 16px; background: var(--panel); border: 1px solid var(--border); }
.card h2 { margin: 0 0 12px; font-size: 15px; }
.grid-form { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 10px; }
input, select {
  width: 100%; padding: 9px 11px; border-radius: 10px; border: 1px solid var(--border);
  background: var(--panel-2); color: var(--text); font-size: 13.5px;
}
button {
  padding: 9px 14px; border-radius: 10px; border: 1px solid var(--border);
  background: var(--panel-2); color: var(--text); font-weight: 600; font-size: 13px; cursor: pointer;
}
button.primary { background: var(--accent); color: #052e16; border-color: transparent; }
button.sm { padding: 5px 10px; font-size: 12px; }
.toolbar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; justify-content: space-between; margin-bottom: 12px; }
.banner-warn {
  padding: 11px 14px; border-radius: 12px; background: rgba(251, 191, 36, 0.12);
  border: 1px solid rgba(251, 191, 36, 0.35); color: var(--warn); font-size: 13px; font-weight: 600;
}
.banner-ok {
  padding: 11px 14px; border-radius: 12px; background: rgba(74, 222, 128, 0.12);
  border: 1px solid rgba(74, 222, 128, 0.35); color: var(--accent); font-size: 13px; font-weight: 600;
}
.table-wrap { overflow-x: auto; }
table { width: 100%; border-collapse: collapse; font-size: 13.5px; }
th, td { text-align: left; padding: 10px 8px; border-bottom: 1px solid var(--border); }
th { color: var(--muted); font-weight: 600; font-size: 12px; }
.pill { display: inline-block; padding: 3px 9px; border-radius: 999px; font-size: 11.5px; font-weight: 600; }
.pill.ok { background: rgba(74, 222, 128, 0.14); color: var(--accent); }
.pill.warn { background: rgba(251, 191, 36, 0.14); color: var(--warn); }
.pill.low { background: rgba(248, 113, 113, 0.16); color: var(--danger); }
.row-actions { display: flex; gap: 6px; flex-wrap: wrap; }
.tabs { display: flex; gap: 8px; }
.tabs button.active { background: var(--accent); color: #052e16; border-color: transparent; }
@media print {
  body { background: #fff; color: #111; padding: 0; }
  .no-print { display: none !important; }
  .card, .kpi { background: #fff; border-color: #ddd; color: #111; }
}
"#;

const CSV_HELPER_JS: &str = r#"
function toCsvCell(val) {
  const raw = val === null || val === undefined ? "" : String(val);
  const safe = /^[=+\-@]/.test(raw) ? `'${raw}` : raw;
  return /[",\r\n]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}
function downloadCsv(filename, cols, rows) {
  const lines = [cols.map(toCsvCell).join(",")];
  for (const r of rows) lines.push(cols.map((c) => toCsvCell(r[c])).join(","));
  const blob = new Blob([lines.join("\r\n")], { type: "text/csv;charset=utf-8" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = filename;
  a.click();
}
function el(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined && text !== null) n.textContent = String(text);
  return n;
}
"#;

fn quotes_bundle(title: &str) -> (String, String) {
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title}</title>
  <link rel="stylesheet" href="styles.css" />
  <script src="/recode-app-sdk.js"></script>
  <script src="app.js" defer></script>
</head>
<body>
  <main class="wrap">
    <header class="top">
      <div>
        <h1 id="biz-title">{title}</h1>
        <p class="brand-sub">Create itemized quotes, track Paid vs Pending invoices, and print clean PDFs.</p>
      </div>
      <div class="row-actions no-print">
        <button type="button" id="export-csv">Export CSV</button>
        <button type="button" id="print-btn">Print / Save PDF</button>
      </div>
    </header>
    <section class="kpis" id="kpis"></section>
    <section class="card no-print">
      <h2>New Quote / Invoice</h2>
      <form id="add-form" class="grid-form">
        <input name="client" placeholder="Client or Company" required />
        <input name="service" placeholder="Service or Line Item" required />
        <input name="qty" type="number" min="1" step="1" value="1" placeholder="Qty" required />
        <input name="rate" type="number" min="0" step="0.01" placeholder="Rate ($)" required />
        <input name="tax" type="number" min="0" max="50" step="0.1" value="8.25" placeholder="Tax %" />
        <button type="submit" class="primary">+ Create Quote</button>
      </form>
    </section>
    <section class="card">
      <div class="toolbar">
        <h2>Client Quotes &amp; Invoices</h2>
        <input id="search" class="no-print" style="max-width:220px" placeholder="Filter client or item..." />
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Client</th><th>Item</th><th>Total</th><th>Status</th><th class="no-print">Actions</th></tr></thead>
          <tbody id="rows"></tbody>
        </table>
      </div>
    </section>
  </main>
</body>
</html>
"#
    );
    let js = format!(
        r#""use strict";
{CSV_HELPER_JS}
const col = globalThis.RecodeDB.collection("quotes");
const SEED = [
  {{ client: "Northstar Dental", service: "Quarterly HVAC Maintenance", qty: 1, rate: 850, tax: 8.25, status: "Paid" }},
  {{ client: "Oakridge Bakery", service: "Walk-In Cooler Repair & Parts", qty: 2, rate: 320, tax: 8.25, status: "Sent" }},
];
let items = [];
const totalOf = (q) => Number(q.qty || 1) * Number(q.rate || 0) * (1 + Number(q.tax || 0) / 100);
const fmt = (n) => `$${{Number(n || 0).toFixed(2)}}`;

function render() {{
  const filter = (document.getElementById("search")?.value || "").toLowerCase();
  const kpis = document.getElementById("kpis");
  const paid = items.filter((i) => i.status === "Paid").reduce((s, i) => s + totalOf(i), 0);
  const pending = items.filter((i) => i.status !== "Paid").reduce((s, i) => s + totalOf(i), 0);
  kpis.replaceChildren();
  for (const [label, val] of [["Total Quoted", fmt(paid + pending)], ["Collected (Paid)", fmt(paid)], ["Outstanding", fmt(pending)]]) {{
    const card = el("div", "kpi");
    card.append(el("span", null, label), el("strong", null, val));
    kpis.append(card);
  }}
  const tbody = document.getElementById("rows");
  tbody.replaceChildren();
  for (const item of items.filter((i) => `${{i.client}} ${{i.service}}`.toLowerCase().includes(filter))) {{
    const tr = el("tr");
    tr.append(
      el("td", null, item.client),
      el("td", null, `${{item.service}} (x${{item.qty}})`),
      el("td", null, fmt(totalOf(item))),
    );
    const stTd = el("td");
    stTd.append(el("span", `pill ${{item.status === "Paid" ? "ok" : "warn"}}`, item.status || "Sent"));
    const actTd = el("td", "row-actions no-print");
    const toggleBtn = el("button", "sm", item.status === "Paid" ? "Mark Sent" : "Mark Paid");
    toggleBtn.onclick = async () => {{
      await col.update(item.id, {{ status: item.status === "Paid" ? "Sent" : "Paid" }});
      await load();
    }};
    const delBtn = el("button", "sm", "Delete");
    delBtn.onclick = async () => {{ await col.remove(item.id); await load(); }};
    actTd.append(toggleBtn, delBtn);
    tr.append(stTd, actTd);
    tbody.append(tr);
  }}
}}

async function load() {{
  items = await col.list();
  if (items.length === 0) {{
    for (const s of SEED) await col.add(s);
    items = await col.list();
  }}
  render();
}}

document.getElementById("add-form")?.addEventListener("submit", async (ev) => {{
  ev.preventDefault();
  const fd = new FormData(ev.currentTarget);
  await col.add({{
    client: String(fd.get("client") || "").trim(),
    service: String(fd.get("service") || "").trim(),
    qty: Number(fd.get("qty") || 1),
    rate: Number(fd.get("rate") || 0),
    tax: Number(fd.get("tax") || 0),
    status: "Sent",
  }});
  ev.currentTarget.reset();
  await load();
}});
document.getElementById("search")?.addEventListener("input", render);
document.getElementById("print-btn")?.addEventListener("click", () => window.print());
document.getElementById("export-csv")?.addEventListener("click", () => {{
  downloadCsv("quotes-invoices.csv", ["id", "client", "service", "qty", "rate", "tax", "status"], items);
}});
void load();
"#
    );
    (html, js)
}

fn inventory_bundle(title: &str) -> (String, String) {
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title}</title>
  <link rel="stylesheet" href="styles.css" />
  <script src="/recode-app-sdk.js"></script>
  <script src="app.js" defer></script>
</head>
<body>
  <main class="wrap">
    <header class="top">
      <div>
        <h1>{title}</h1>
        <p class="brand-sub">Track SKU stock levels, automatic low-stock reorder alerts, and CSV exports.</p>
      </div>
      <button type="button" id="export-csv">Export CSV</button>
    </header>
    <div id="low-alert" class="banner-warn" hidden></div>
    <section class="kpis" id="kpis"></section>
    <section class="card">
      <h2>Add SKU / Product</h2>
      <form id="add-form" class="grid-form">
        <input name="sku" placeholder="SKU (e.g. FLT-204)" required />
        <input name="name" placeholder="Item Name" required />
        <input name="category" placeholder="Category" value="Parts" />
        <input name="qty" type="number" min="0" step="1" value="12" placeholder="In Stock" required />
        <input name="reorder_at" type="number" min="0" step="1" value="5" placeholder="Reorder At" required />
        <button type="submit" class="primary">+ Add SKU</button>
      </form>
    </section>
    <section class="card">
      <div class="toolbar">
        <h2>Live Stock Ledger</h2>
        <input id="search" style="max-width:220px" placeholder="Search SKU or name..." />
      </div>
      <div class="table-wrap">
        <table>
          <thead><tr><th>SKU</th><th>Product</th><th>Category</th><th>Stock</th><th>Status</th><th>Adjust</th></tr></thead>
          <tbody id="rows"></tbody>
        </table>
      </div>
    </section>
  </main>
</body>
</html>
"#
    );
    let js = format!(
        r#""use strict";
{CSV_HELPER_JS}
const col = globalThis.RecodeDB.collection("inventory");
const SEED = [
  {{ sku: "FLT-204", name: "HEPA Air Filter Pack", category: "Filters", qty: 18, reorder_at: 6 }},
  {{ sku: "VLV-108", name: "Brass Shutoff Valve 3/4in", category: "Plumbing", qty: 3, reorder_at: 5 }},
  {{ sku: "SNS-410", name: "Smart Thermostat Sensor", category: "Controls", qty: 9, reorder_at: 4 }},
];
let items = [];

function render() {{
  const filter = (document.getElementById("search")?.value || "").toLowerCase();
  const low = items.filter((i) => Number(i.qty) <= Number(i.reorder_at));
  const alertEl = document.getElementById("low-alert");
  alertEl.hidden = low.length === 0;
  if (low.length > 0) {{
    alertEl.textContent = `Low-stock reorder alert: ${{low.map((i) => `${{i.sku}} (${{i.qty}} left)`).join(", ")}}`;
  }}
  const units = items.reduce((s, i) => s + Number(i.qty || 0), 0);
  const kpis = document.getElementById("kpis");
  kpis.replaceChildren();
  for (const [label, val] of [["Active SKUs", items.length], ["Total Units on Hand", units], ["Need Reorder", low.length]]) {{
    const card = el("div", "kpi");
    card.append(el("span", null, label), el("strong", null, val));
    kpis.append(card);
  }}
  const tbody = document.getElementById("rows");
  tbody.replaceChildren();
  for (const item of items.filter((i) => `${{i.sku}} ${{i.name}} ${{i.category}}`.toLowerCase().includes(filter))) {{
    const isLow = Number(item.qty) <= Number(item.reorder_at);
    const tr = el("tr");
    tr.append(el("td", null, item.sku), el("td", null, item.name), el("td", null, item.category), el("td", null, item.qty));
    const stTd = el("td");
    stTd.append(el("span", `pill ${{isLow ? "low" : "ok"}}`, isLow ? "Reorder Now" : "In Stock"));
    const actTd = el("td", "row-actions");
    const minus = el("button", "sm", "-1");
    minus.onclick = async () => {{ await col.update(item.id, {{ qty: Math.max(0, Number(item.qty) - 1) }}); await load(); }};
    const plus = el("button", "sm", "+1");
    plus.onclick = async () => {{ await col.update(item.id, {{ qty: Number(item.qty) + 1 }}); await load(); }};
    const del = el("button", "sm", "Delete");
    del.onclick = async () => {{ await col.remove(item.id); await load(); }};
    actTd.append(minus, plus, del);
    tr.append(stTd, actTd);
    tbody.append(tr);
  }}
}}

async function load() {{
  items = await col.list();
  if (items.length === 0) {{
    for (const s of SEED) await col.add(s);
    items = await col.list();
  }}
  render();
}}

document.getElementById("add-form")?.addEventListener("submit", async (ev) => {{
  ev.preventDefault();
  const fd = new FormData(ev.currentTarget);
  await col.add({{
    sku: String(fd.get("sku") || "").trim().toUpperCase(),
    name: String(fd.get("name") || "").trim(),
    category: String(fd.get("category") || "General").trim(),
    qty: Number(fd.get("qty") || 0),
    reorder_at: Number(fd.get("reorder_at") || 5),
  }});
  ev.currentTarget.reset();
  await load();
}});
document.getElementById("search")?.addEventListener("input", render);
document.getElementById("export-csv")?.addEventListener("click", () => {{
  downloadCsv("inventory-stock.csv", ["id", "sku", "name", "category", "qty", "reorder_at"], items);
}});
void load();
"#
    );
    (html, js)
}

fn booking_bundle(title: &str) -> (String, String) {
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title}</title>
  <link rel="stylesheet" href="styles.css" />
  <script src="/recode-app-sdk.js"></script>
  <script src="app.js" defer></script>
</head>
<body>
  <main class="wrap">
    <header class="top">
      <div>
        <h1>{title}</h1>
        <p class="brand-sub">Accept client bookings &amp; leads from any phone and manage your daily schedule.</p>
      </div>
      <div class="tabs">
        <button type="button" id="tab-book" class="active">Customer Booking</button>
        <button type="button" id="tab-owner">Owner Schedule</button>
        <button type="button" id="export-csv">Export CSV</button>
      </div>
    </header>
    <div id="booked-msg" class="banner-ok" hidden>Booking received — we have reserved your slot!</div>
    <section class="card" id="book-view">
      <h2>Book an Appointment</h2>
      <form id="book-form" class="grid-form">
        <input name="customer" placeholder="Your Full Name" required />
        <input name="contact" placeholder="Phone or Email" required />
        <select name="service">
          <option value="Consultation (30m) - $75">Consultation (30m) - $75</option>
          <option value="Standard Service Visit (60m) - $165">Standard Service Visit (60m) - $165</option>
          <option value="Priority On-Site Call (90m) - $260">Priority On-Site Call (90m) - $260</option>
        </select>
        <input name="date" type="date" required />
        <select name="slot">
          <option value="09:00 AM">09:00 AM</option>
          <option value="11:30 AM">11:30 AM</option>
          <option value="02:00 PM">02:00 PM</option>
          <option value="04:30 PM">04:30 PM</option>
        </select>
        <button type="submit" class="primary">Request Booking</button>
      </form>
    </section>
    <section id="owner-view" hidden>
      <div class="kpis" id="kpis" style="margin-bottom:14px"></div>
      <div class="card">
        <h2>Incoming Bookings &amp; Leads</h2>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Customer</th><th>Contact</th><th>Service</th><th>When</th><th>Status</th><th>Actions</th></tr></thead>
            <tbody id="rows"></tbody>
          </table>
        </div>
      </div>
    </section>
  </main>
</body>
</html>
"#
    );
    let js = format!(
        r#""use strict";
{CSV_HELPER_JS}
const col = globalThis.RecodeDB.collection("bookings");
const today = new Date().toISOString().slice(0, 10);
const SEED = [
  {{ customer: "Maya Lin", contact: "555-0148", service: "Standard Service Visit (60m) - $165", date: today, slot: "11:30 AM", status: "Confirmed" }},
  {{ customer: " Jordan Vance", contact: "jordan@example.com", service: "Consultation (30m) - $75", date: today, slot: "02:00 PM", status: "Requested" }},
];
let items = [];

function setTab(which) {{
  const isBook = which === "book";
  document.getElementById("book-view").hidden = !isBook;
  document.getElementById("owner-view").hidden = isBook;
  document.getElementById("tab-book").classList.toggle("active", isBook);
  document.getElementById("tab-owner").classList.toggle("active", !isBook);
}}

function render() {{
  const kpis = document.getElementById("kpis");
  kpis.replaceChildren();
  const reqCount = items.filter((i) => i.status === "Requested").length;
  const confCount = items.filter((i) => i.status === "Confirmed").length;
  for (const [label, val] of [["Total Bookings", items.length], ["Awaiting Confirmation", reqCount], ["Confirmed", confCount]]) {{
    const card = el("div", "kpi");
    card.append(el("span", null, label), el("strong", null, val));
    kpis.append(card);
  }}
  const tbody = document.getElementById("rows");
  tbody.replaceChildren();
  for (const item of items) {{
    const tr = el("tr");
    tr.append(
      el("td", null, item.customer),
      el("td", null, item.contact),
      el("td", null, item.service),
      el("td", null, `${{item.date}} · ${{item.slot}}`),
    );
    const stTd = el("td");
    stTd.append(el("span", `pill ${{item.status === "Confirmed" ? "ok" : "warn"}}`, item.status || "Requested"));
    const actTd = el("td", "row-actions");
    const cBtn = el("button", "sm", item.status === "Confirmed" ? "Mark Done" : "Confirm");
    cBtn.onclick = async () => {{
      const next = item.status === "Confirmed" ? "Completed" : "Confirmed";
      await col.update(item.id, {{ status: next }});
      await load();
    }};
    const del = el("button", "sm", "Remove");
    del.onclick = async () => {{ await col.remove(item.id); await load(); }};
    actTd.append(cBtn, del);
    tr.append(stTd, actTd);
    tbody.append(tr);
  }}
}}

async function load() {{
  items = await col.list();
  if (items.length === 0) {{
    for (const s of SEED) await col.add(s);
    items = await col.list();
  }}
  render();
}}

document.getElementById("tab-book")?.addEventListener("click", () => setTab("book"));
document.getElementById("tab-owner")?.addEventListener("click", () => setTab("owner"));
document.getElementById("book-form")?.addEventListener("submit", async (ev) => {{
  ev.preventDefault();
  const fd = new FormData(ev.currentTarget);
  await col.add({{
    customer: String(fd.get("customer") || "").trim(),
    contact: String(fd.get("contact") || "").trim(),
    service: String(fd.get("service") || ""),
    date: String(fd.get("date") || today),
    slot: String(fd.get("slot") || "09:00 AM"),
    status: "Requested",
  }});
  ev.currentTarget.reset();
  const msg = document.getElementById("booked-msg");
  msg.hidden = false;
  setTimeout(() => {{ msg.hidden = true; }}, 3500);
  await load();
}});
document.getElementById("export-csv")?.addEventListener("click", () => {{
  downloadCsv("client-bookings.csv", ["id", "customer", "contact", "service", "date", "slot", "status"], items);
}});
const dateIn = document.querySelector("input[name='date']");
if (dateIn && !dateIn.value) dateIn.value = today;
void load();
"#
    );
    (html, js)
}

pub(crate) fn scaffold_business_template(
    dir: &Path,
    safe_title: &str,
    safe_idea: &str,
    template: &str,
) -> Result<bool, String> {
    let (html, js, col_name) = match template {
        "quotes" => {
            let (h, j) = quotes_bundle(safe_title);
            (h, j, "quotes")
        }
        "inventory" => {
            let (h, j) = inventory_bundle(safe_title);
            (h, j, "inventory")
        }
        "booking" => {
            let (h, j) = booking_bundle(safe_title);
            (h, j, "bookings")
        }
        _ => return Ok(false),
    };
    let agents_md = format!(
        "# {safe_title}\n\nGoal: {safe_idea}\nStarter Template: `{template}` (`RecodeDB.collection(\"{col_name}\")`)\n\n## Live Preview & Persistence\n- `index.html`, `styles.css`, and `app.js` are already live in `/app-preview/` and wired to `/recode-app-sdk.js` (`RecodeDB`).\n- Preserve existing `RecodeDB.collection(\"{col_name}\")` records when customizing branding, columns, pricing, or workflows.\n"
    );
    fs::write(dir.join("index.html"), html).map_err(|e| e.to_string())?;
    fs::write(dir.join("styles.css"), SHARED_CSS).map_err(|e| e.to_string())?;
    fs::write(dir.join("app.js"), js).map_err(|e| e.to_string())?;
    fs::write(dir.join("AGENTS.md"), agents_md).map_err(|e| e.to_string())?;
    Ok(true)
}
