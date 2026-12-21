# Ready-to-Send Launch Posts & Outreach Copy

**This is a draft that was never sent.** It was written when Recodeing was pitched as an app builder with paid plans, before the product was narrowed to the developer agent. The speeds in it are not measured, the prices are not for sale, and the install commands are not published. The [README](../README.md) says what holds today.

Attach **`docs/assets/hero-demo.mp4`** (18-second Retina H.264 walkthrough) to X, Product Hunt, and LinkedIn posts.

---

## 1. Hacker News (`Show HN`)

**Title:**
`Show HN: Recodeing – Build real web apps or run OS-sandboxed repo tasks (Rust)`

**Text:**
Hi HN — I built Recodeing (`https://github.com/New1Direction/Recodeing`, MIT / Apache-2.0), a native macOS app, browser builder, and Rust CLI that bridges two worlds:

1. **For everyday builders & small businesses (`Builder` mode):** Click a starter (Client Quotes & Invoices, Inventory & Order Tracker, or Booking & Lead Portal) and a complete, working app backed by a built-in JSON collection API (`RecodeDB`) opens in Split Preview in under a second — before spending a single LLM token. Customize anything in plain English, export customer submissions to formula-safe Excel `.csv`, and publish a live HTTPS link in 1 click without touching `git`, `wrangler`, or a terminal.
2. **For developers (`Pro Dev` mode + `recode` TUI):** Flip one switch (or run `recode` in Terminal) to get OS-level Seatbelt (macOS) and `bwrap`/Landlock (Linux/WSL2) command sandboxing with network off by default, a Kani-verified spend ceiling, per-hunk diff staging & single-line undo, headless CDP visual verification (`verify_ui`) with inline E2E video proofs, isolated remote agents, and live multiplayer `/shared/` rooms.

Under the hood, the workspace is Rust 1.92 (`#![forbid(unsafe_code)]` outside FFI), works with existing ChatGPT, Claude, or Gemini subscriptions, direct API keys, or local Ollama, and uses a zero-framework vanilla DOM + WebGL shader glass UI (`0ms` theme switching, strict `default-src 'none'` / `connect-src 'self'` CSP).

Try it in the browser with zero install: `https://new1direction.github.io/Recodeing/app/?mode=builder`
Repo & `.dmg` downloads: `https://github.com/New1Direction/Recodeing`

Happy to answer anything about the Seatbelt/Landlock sandbox, the zero-CLI site publisher, or the WebGL glass renderer.

---

## 2. X / Twitter Launch Thread (Attach `docs/assets/hero-demo.mp4` to Post 1)

**Post 1:**
Build and launch real apps you actually own — in 60 seconds.

Open a working Quotes, Inventory, or Booking app in `<1s`, tailor it in plain English, test live on your phone via QR, export customer CSVs, and publish a live HTTPS link in 1 click.

Open source (MIT/Apache-2.0), native Mac `.dmg` + Browser:
https://new1direction.github.io/Recodeing/

*(Attach `docs/assets/hero-demo.mp4`)*

**Post 2:**
Most "AI app builders" lock your data inside proprietary cloud silos or burn $10 in tokens before showing a working screen.

Recodeing renders real HTML/JS + `RecodeDB` apps in under a second, saves plain files you own forever, and connects to your existing Claude, ChatGPT, or Gemini plan (or 3 free hosted builds).

**Post 3:**
Need full engineering power? Flip from **Builder** to **Pro Dev** (or run `recode` in Terminal):
- macOS Seatbelt & Linux Landlock OS sandbox (network off by default)
- Automated browser UI verification + inline E2E video receipts
- Isolated remote agents & 5-Chapter File Tours
- WebGL live wallpapers + glass presets that switch in `0ms`

GitHub: https://github.com/New1Direction/Recodeing

---

## 3. Product Hunt Listing

- **Name:** Recodeing
- **Tagline:** Build and launch real business apps you actually own.
- **Short Description:** Launch a custom Booking, Quote, or Inventory app in 60 seconds in plain English—with live mobile preview, shared customer database, 1-click HTTPS publishing, and Excel CSV export. Built on an open-source Rust core with full Pro Developer mode one click away.
- **Maker's First Comment:**
  > Hey Product Hunt! Every small business owner I talked to wanted simple custom tools—a clean client quote generator, an inventory tracker with low-stock alerts, or a booking page—without paying $99/mo per SaaS tool or getting locked into an AI builder where they don't own the code.
  >
  > With **Recodeing**, clicking a starter opens a working app with a real database in `<1s`. You customize it by clicking elements and typing plain English, test on your phone via a 2-second QR code, publish to a live HTTPS link in 1 click, and export customer records to CSV anytime. And if you're an engineer, flipping to **Pro Dev** unlocks our full Rust CLI, OS-sandboxed autonomous runs, remote agents, and Git workflows. Your first 3 hosted builds + 1 live site are free (or bring your own Claude/ChatGPT/Gemini/Ollama account free forever). Would love your feedback!

---

## 4. Direct Small-Business / Agency Outreach (4 Sentences)

> Subject: Built a 1-click Quotes / Booking app builder you might find useful
>
> Hey [Name] — I made a small free tool where you can open a working **Client Quotes**, **Inventory**, or **Appointment Booking** app for your business in one click and customize it in plain English (zero coding): https://new1direction.github.io/Recodeing/
>
> You can publish a live customer link in 1 click and download every booking or order straight to Excel/CSV, and you own the files completely.
>
> Here's the instant Quotes template if you want to click around for 15 seconds: https://new1direction.github.io/Recodeing/app/index.html?mode=builder&template=quotes
>
> If there's a specific workflow your business wishes that template had, reply with one sentence and I'll add it for you today.

---

## Limits

- **Hosted Free Trial requires `UPSTREAM_API_KEY` on the Cloudflare Worker:** Until `UPSTREAM_API_KEY` is uploaded via `./scripts/configure-live-launch.sh --gateway`, the 3 instant starter apps (`quotes`, `inventory`, `booking`) and 1-click Cloud Site Publishing (`/s/<slug>/` + `RecodeDB`) work immediately without an API key, while free hosted LLM turns require the Worker's upstream key (or connecting a personal Claude, ChatGPT, Gemini, or Ollama plan).
- **macOS Gatekeeper notarization:** Direct `.dmg` downloads open without Gatekeeper's unidentified-developer dialog only after all 6 `APPLE_*` secrets are configured in GitHub Actions (`./scripts/configure-live-launch.sh --apple`).

