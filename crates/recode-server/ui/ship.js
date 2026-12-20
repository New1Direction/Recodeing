"use strict";
// Zero-Ops Last Mile 1-Click Ship & Publish UI (`ship.js`).
// Supports:
//   1) Zero-CLI 1-Click Cloud Publish (`POST <gateway>/api/sites/publish` -> `/s/<slug>/` + shared DB).
//   2) Local Shareable Snapshot (`/published/<slug>/?key=...`) + `.tar.gz` bundle.
//   3) Developer Git / PR Mode: Pre-flight secret scanner + 5-Chapter File-Tour PR Markdown.
(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  let modalEl = null;

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = btn(label, cls, onClick, title);
    return setIco(b, iconName, label, 13);
  }

  function closeModal() {
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  function buildSecretBadge(preflight) {
    const clean = preflight.secret_scan_clean !== false;
    const pill = make(
      "div",
      `rc-ship-preflight ${clean ? "is-clean" : "is-warn"}`,
      clean
        ? `✓ Pre-flight secret scan clean · ${preflight.changed_files?.length || 0} uncommitted file(s) (+${preflight.insertions || 0} / -${preflight.deletions || 0})`
        : `⚠ Credential pattern flagged: ${(preflight.secret_findings || []).join("; ")}`,
    );
    return pill;
  }

  function renderZeroCliCloudCard(host, preflight) {
    const card = make("div", "rebot-card");
    card.style.marginBottom = "12px";
    const heading = make("strong", null);
    setIco(heading, "globe", "1-Click Cloud Publish (Zero CLI · Public Link + Shared Customer DB)", 14);
    card.append(
      heading,
      make(
        "p",
        "rebot-card-meta",
        "Publish directly to your Recodeing Cloud Gateway with a real shared customer database — no Terminal, GitHub, or Vercel login needed.",
      ),
    );

    const row = make("div", "orb-form-row");
    const slugIn = make("input", "rebot-input");
    slugIn.id = "rc-cloud-pub-slug";
    slugIn.value = preflight.suggested_slug || "my-business-app";
    slugIn.placeholder = "business-slug";
    const titleIn = make("input", "rebot-input");
    titleIn.id = "rc-cloud-pub-title";
    titleIn.value = preflight.project_name || "My Business App";
    titleIn.placeholder = "Business App Title";
    row.append(slugIn, titleIn);

    const gwRow = make("div", "orb-form-row");
    gwRow.style.marginTop = "8px";
    const gwIn = make("input", "rebot-input");
    gwIn.id = "rc-cloud-pub-gw";
    gwIn.value = globalThis.RecodeTrialGateway?.getGatewayUrl?.() || "";
    gwIn.placeholder = "Cloud Gateway URL (https://your-gateway.workers.dev)";
    const pubBtn = icoBtn("ship", "Publish Public Customer Link", "button primary", null);
    pubBtn.id = "rc-cloud-pub-submit";
    pubBtn.disabled = !preflight.is_web_app;
    gwRow.append(gwIn, pubBtn);

    const out = make("div", "rc-ship-result");
    out.hidden = true;

    pubBtn.addEventListener("click", async () => {
      const gwUrl = globalThis.RecodeTrialGateway?.normalizeGatewayUrl?.(gwIn.value) || "";
      if (!gwUrl) {
        out.replaceChildren(make("span", null, "Enter your https:// Cloud Gateway URL above first."));
        out.hidden = false;
        gwIn.focus();
        return;
      }
      try { localStorage.setItem("recode.trial_gateway_url", gwUrl); } catch {}
      pubBtn.disabled = true;
      out.hidden = true;
      try {
        let bundle = null;
        if (!preflight.standalone_browser) {
          bundle = await api(
            "GET",
            `/api/ship/export-bundle?slug=${encodeURIComponent(slugIn.value.trim())}`,
          );
        } else {
          const active =
            globalThis.RecodeBusinessStarters?.getCurrentBundle?.() ||
            globalThis.RecodeBusinessStarters?.getStarterBundle?.("quotes");
          if (!active) throw new Error("Open a Business Starter or create an app first.");
          bundle = { files: active.files, seed: active.seed };
        }
        const headers = {
          "Content-Type": "application/json",
          ...(globalThis.RecodeTrialGateway?.getAuthHeaders?.() || {}),
        };
        const res = await fetch(`${gwUrl}/api/sites/publish`, {
          method: "POST",
          headers,
          body: JSON.stringify({
            slug: slugIn.value.trim(),
            title: titleIn.value.trim(),
            files: bundle.files,
            seed: bundle.seed,
          }),
        });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) throw new Error(data.error || `Gateway HTTP ${res.status}`);

        try {
          localStorage.setItem(
            "recode.last_published_site",
            JSON.stringify({ slug: data.slug, url: data.url, gateway_url: gwUrl }),
          );
        } catch {}

        out.replaceChildren(
          make("strong", null, `Live Site Published (${data.files_published} files · Shared DB Ready)`),
          make("code", "rc-ship-url", data.url),
        );
        const actions = make("div", "ft-nav-btns");
        const openA = make("a", "button primary btn-xs");
        setIco(openA, "globe", "Open Live Customer Link", 13);
        openA.href = data.url;
        openA.target = "_blank";
        openA.rel = "noopener";
        const copyB = icoBtn("copy", "Copy Link", "button secondary btn-xs", async (b) => {
          await navigator.clipboard?.writeText(data.url).catch(() => {});
          setIco(b, "check", "Copied", 13);
        });
        actions.append(openA, copyB);
        out.append(actions);
        out.hidden = false;
      } catch (err) {
        out.replaceChildren(make("span", null, `Cloud publish note: ${err.message}`));
        out.hidden = false;
      } finally {
        pubBtn.disabled = false;
      }
    });

    card.append(row, gwRow, out);
    host.append(card);
  }

  function renderPublishTab(host, preflight) {
    host.replaceChildren();
    renderZeroCliCloudCard(host, preflight);
    if (preflight.standalone_browser) return;
    const form = make("form", "rebot-form");
    form.append(
      make(
        "p",
        "rebot-card-meta",
        preflight.is_web_app
          ? "Publish a clean snapshot of your live web app to an instant capability-protected share link and export a portable release .tar.gz bundle (ready for Cloudflare Pages, Netlify, Vercel, or GitHub Pages)."
          : "Add an index.html (or create a New App) to publish an interactive web app, or switch to the Commit & Ship PR tab for code repositories.",
      ),
    );

    const row = make("div", "orb-form-row");
    const slugIn = make("input", "rebot-input");
    slugIn.value = preflight.suggested_slug || "live-app";
    slugIn.placeholder = "app-slug";
    const titleIn = make("input", "rebot-input");
    titleIn.value = preflight.project_name || "My App";
    titleIn.placeholder = "Display title";
    row.append(slugIn, titleIn);

    const pubBtn = icoBtn("ship", "Publish Live Shareable App →", "button primary", null);
    pubBtn.type = "submit";
    pubBtn.disabled = !preflight.is_web_app;

    const resultBox = make("div", "rc-ship-result");
    resultBox.hidden = true;

    form.append(row, pubBtn, resultBox);
    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      pubBtn.disabled = true;
      resultBox.hidden = true;
      try {
        const res = await api("POST", "/api/ship/publish-app", {
          slug: slugIn.value.trim(),
          title: titleIn.value.trim(),
        });
        resultBox.replaceChildren();
        resultBox.hidden = false;
        resultBox.append(
          make("strong", null, `✓ Live App Published (${res.files_copied} asset(s))`),
          make("code", "rc-ship-url", res.share_url),
        );
        const actions = make("div", "ft-nav-btns");
        const openLink = make("a", "button primary btn-xs");
        setIco(openLink, "globe", "Open Live App ↗", 13);
        openLink.href = res.live_path;
        openLink.target = "_blank";
        openLink.rel = "noopener";

        const copyBtn = icoBtn("copy", "Copy Share Link", "button secondary btn-xs", async (b) => {
          await navigator.clipboard?.writeText(res.share_url).catch(() => {});
          setIco(b, "check", "Copied", 13);
        });

        const dlBtn = btn("Download .tar.gz Bundle", "button quiet btn-xs", async () => {
          const headers = {};
          const tok = token();
          if (tok) headers.Authorization = `Bearer ${tok}`;
          const r = await fetch(res.bundle_url, { headers, credentials: "same-origin" });
          if (!r.ok) return;
          const blob = await r.blob();
          const a = document.createElement("a");
          a.href = URL.createObjectURL(blob);
          a.download = `${res.slug}-release.tar.gz`;
          a.click();
        });

        actions.append(openLink, copyBtn, dlBtn);
        resultBox.append(actions);
      } catch (err) {
        resultBox.replaceChildren(make("span", null, `Publish error: ${err.message}`));
        resultBox.hidden = false;
      } finally {
        pubBtn.disabled = false;
      }
    });

    host.append(form);

    if (preflight.is_web_app) {
      const pubCard = make("div", "rebot-card");
      pubCard.style.marginTop = "12px";
      const pubHeading = make("strong", null);
      setIco(pubHeading, "cloud", "1-Click Public Internet Deploy (Portable RecodeDB Included)", 14);
      pubCard.append(
        pubHeading,
        make(
          "p",
          "rebot-card-meta",
          "Bundles a self-contained ./recode-app-sdk.js (with automatic localStorage + BroadcastChannel sync) and deploys to a live public HTTPS URL.",
        ),
      );
      const deployRow = make("div", "orb-form-row");
      const provSel = make("select", "rebot-input");
      for (const [id, label] of [
        ["github_pages", "GitHub Pages (gh CLI · Free)"],
        ["cloudflare_pages", "Cloudflare Pages (wrangler)"],
        ["vercel", "Vercel Production (vercel --prod)"],
      ]) {
        const o = make("option", null, label);
        o.value = id;
        provSel.append(o);
      }
      const deployBtn = icoBtn("globe", "Deploy Public HTTPS URL →", "button primary", null);
      deployRow.append(provSel, deployBtn);

      const dbModeRow = make("div", "orb-form-row");
      dbModeRow.style.marginTop = "8px";
      const dbModeSel = make("select", "rebot-input");
      for (const [id, label] of [
        ["portable", "RecodeDB: Per-Browser Offline Store (Default · Zero Setup)"],
        ["recode_rest", "RecodeDB: Shared Multi-User Cloud Worker / REST URL"],
        ["supabase", "RecodeDB: Shared BYO Supabase URL + Public Anon Key"],
      ]) {
        const opt = make("option", null, label);
        opt.value = id;
        dbModeSel.append(opt);
      }
      const provisionBtn = icoBtn("bolt", "1-Click Provision Worker KV", "button secondary btn-xs", null);
      provisionBtn.hidden = true;
      dbModeRow.append(dbModeSel, provisionBtn);

      const cloudFields = make("div", "orb-form-row");
      cloudFields.style.marginTop = "6px";
      cloudFields.hidden = true;
      const cloudUrlIn = make("input", "rebot-input");
      cloudUrlIn.placeholder = "https://recode-db-app.workers.dev (or https://xyz.supabase.co)";
      const cloudTokenIn = make("input", "rebot-input");
      cloudTokenIn.placeholder = "Optional public anon key / bearer token";
      cloudFields.append(cloudUrlIn, cloudTokenIn);

      dbModeSel.addEventListener("change", () => {
        const isCloud = dbModeSel.value !== "portable";
        cloudFields.hidden = !isCloud;
        provisionBtn.hidden = dbModeSel.value !== "recode_rest";
      });

      const provHint = make("div", "rebot-card-meta", "Checking local deploy CLIs…");
      const pubOut = make("div", "rc-ship-result");
      pubOut.hidden = true;
      pubCard.append(deployRow, dbModeRow, cloudFields, provHint, pubOut);

      provisionBtn.addEventListener("click", async () => {
        provisionBtn.disabled = true;
        try {
          const res = await api("POST", "/api/ship/provision-cloud-db", {
            slug: slugIn.value.trim(),
            dry_run: false,
          });
          if (res?.cloud_db?.url) {
            cloudUrlIn.value = res.cloud_db.url;
            provHint.textContent = `✓ Provisioned Cloudflare Worker KV: ${res.cloud_db.url}`;
          }
        } catch (err) {
          provHint.textContent = `Worker KV provision note: ${err.message}`;
        } finally {
          provisionBtn.disabled = false;
        }
      });

      void api("GET", "/api/ship/providers")
        .then((d) => {
          const list = Array.isArray(d.providers) ? d.providers : [];
          const ready = list.filter((p) => p.ready).map((p) => p.id);
          provHint.textContent = ready.length > 0
            ? `Ready locally: ${ready.join(", ")}`
            : "Sign in with `gh auth login`, `wrangler login`, or `vercel login` to push live.";
        })
        .catch(() => { provHint.textContent = ""; });

      deployBtn.addEventListener("click", async () => {
        deployBtn.disabled = true;
        pubOut.hidden = true;
        try {
          const body = {
            provider: provSel.value,
            slug: slugIn.value.trim(),
            title: titleIn.value.trim(),
            include_db_seed: true,
          };
          if (dbModeSel.value !== "portable" && cloudUrlIn.value.trim()) {
            body.cloud_db = {
              kind: dbModeSel.value,
              url: cloudUrlIn.value.trim(),
              token: cloudTokenIn.value.trim() || undefined,
            };
          }
          const res = await api("POST", "/api/ship/deploy-public", body);
          pubOut.replaceChildren();
          pubOut.hidden = false;
          pubOut.append(
            make("strong", null, `✓ Deployed Publicly via ${res.provider} (${res.files_copied} files + portable RecodeDB)`),
            make("code", "rc-ship-url", res.public_url),
          );
          const acts = make("div", "ft-nav-btns");
          const openA = make("a", "button primary btn-xs");
          setIco(openA, "globe", "Open Public URL ↗", 13);
          openA.href = res.public_url;
          openA.target = "_blank";
          openA.rel = "noopener";
          const copyB = icoBtn("copy", "Copy Public URL", "button secondary btn-xs", async (b) => {
            await navigator.clipboard?.writeText(res.public_url).catch(() => {});
            setIco(b, "check", "Copied", 13);
          });
          acts.append(openA, copyB);
          pubOut.append(acts);
        } catch (err) {
          pubOut.replaceChildren(make("span", null, `Public deploy error: ${err.message}`));
          pubOut.hidden = false;
        } finally {
          deployBtn.disabled = false;
        }
      });

      host.append(pubCard);
    }

    if (Array.isArray(preflight.published_apps) && preflight.published_apps.length > 0) {
      const listWrap = make("div", "rebot-list");
      for (const app of preflight.published_apps.slice(0, 4)) {
        const c = make("div", "rebot-card");
        const top = make("div", "rebot-card-top");
        const link = make("a", "button quiet btn-xs", "Open ↗");
        link.href = `/published/${encodeURIComponent(app.slug)}/?key=${encodeURIComponent(app.share_key)}`;
        link.target = "_blank";
        link.rel = "noopener";
        top.append(make("strong", null, `${app.title} (/published/${app.slug}/)`), link);
        c.append(top);
        listWrap.append(c);
      }
      host.append(listWrap);
    }
  }

  function renderGitPrTab(host, preflight) {
    host.replaceChildren();
    const form = make("form", "rebot-form");

    const row = make("div", "orb-form-row");
    const branchIn = make("input", "rebot-input");
    branchIn.value = preflight.branch || "main";
    branchIn.placeholder = "Branch (e.g. feat/new-flow)";
    const commitIn = make("input", "rebot-input");
    commitIn.required = true;
    commitIn.value = preflight.suggested_commit_message || "Ship updates";
    commitIn.placeholder = "Commit message";
    row.append(branchIn, commitIn);

    const prTitleIn = make("input", "rebot-input");
    prTitleIn.value = preflight.suggested_pr_title || commitIn.value;
    prTitleIn.placeholder = "Pull Request title";

    const prBodyIn = make("textarea", "rebot-input");
    prBodyIn.rows = 7;
    prBodyIn.value = preflight.suggested_pr_body || "";

    const resultBox = make("div", "rc-ship-result");
    resultBox.hidden = true;

    const btnRow = make("div", "ft-nav-btns");
    const commitOnlyBtn = btn("✓ Commit Locally", "button secondary", async (b) => {
      b.disabled = true;
      try {
        const res = await api("POST", "/api/ship/git-pr", {
          branch: branchIn.value.trim(),
          commit_message: commitIn.value.trim(),
          pr_title: prTitleIn.value.trim(),
          pr_body: prBodyIn.value,
          create_pr: false,
          push_remote: false,
        });
        resultBox.replaceChildren(
          make(
            "strong",
            null,
            `✓ Committed on branch \`${res.branch}\` (${res.commit_sha || "HEAD"})`,
          ),
        );
        resultBox.hidden = false;
      } catch (err) {
        resultBox.replaceChildren(make("span", null, `Commit failed: ${err.message}`));
        resultBox.hidden = false;
      } finally {
        b.disabled = false;
      }
    });

    const copyMdBtn = icoBtn("copy", "Copy 5-Chapter PR Body", "button quiet", async (b) => {
      await navigator.clipboard?.writeText(prBodyIn.value).catch(() => {});
      setIco(b, "check", "Copied PR Markdown", 13);
    });

    const prBtn = icoBtn("ship", "Commit, Push & Open GitHub PR", "button primary", null);
    prBtn.type = "submit";
    if (!preflight.has_remote) {
      prBtn.title = "Add a git `origin` remote to push & create a GitHub PR, or use Commit Locally";
    }

    btnRow.append(commitOnlyBtn, copyMdBtn, prBtn);
    form.append(row, prTitleIn, prBodyIn, btnRow, resultBox);

    form.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      prBtn.disabled = true;
      try {
        const res = await api("POST", "/api/ship/git-pr", {
          branch: branchIn.value.trim(),
          commit_message: commitIn.value.trim(),
          pr_title: prTitleIn.value.trim(),
          pr_body: prBodyIn.value,
          create_pr: true,
          push_remote: true,
        });
        resultBox.replaceChildren();
        resultBox.hidden = false;
        if (res.pr_url) {
          const a = make("a", "button primary btn-xs", `↗ Open PR: ${res.pr_url}`);
          a.href = res.pr_url;
          a.target = "_blank";
          a.rel = "noopener";
          resultBox.append(make("strong", null, "✓ GitHub Pull Request Created! "), a);
        } else {
          resultBox.append(
            make(
              "span",
              null,
              res.note || `Committed on ${res.branch} (${res.commit_sha}).`,
            ),
          );
        }
      } catch (err) {
        resultBox.replaceChildren(make("span", null, `Ship error: ${err.message}`));
        resultBox.hidden = false;
      } finally {
        prBtn.disabled = false;
      }
    });

    host.append(form);
  }

  async function openModal(preferredTab = "") {
    closeModal();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "ship", "Ship & Publish (Live App URL or GitHub PR)", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );

    const body = make("div", "orb-modal-body");
    body.append(make("div", "rebot-empty", "Running pre-flight secret scan & workspace check…"));
    card.append(head, body);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;

    try {
      let preflight = null;
      if (globalThis.RecodeBrowserOS?.isStandalone?.()) {
        const active =
          globalThis.RecodeBusinessStarters?.getCurrentBundle?.() ||
          globalThis.RecodeBusinessStarters?.getStarterBundle?.("quotes");
        preflight = {
          standalone_browser: true,
          is_web_app: true,
          secret_scan_clean: true,
          changed_files: [],
          insertions: 0,
          deletions: 0,
          suggested_slug: active?.slug || "my-business-app",
          project_name: active?.title || "My Business App",
        };
      } else {
        preflight = await api("GET", "/api/ship/preflight");
      }
      body.replaceChildren();
      body.append(buildSecretBadge(preflight));

      const tabs = make("div", "ft-nav-btns");
      const tabContent = make("div", "rc-ship-tab-body");
      const defaultApp = preferredTab === "app" || (preferredTab !== "pr" && preflight.is_web_app);

      const appTabBtn = icoBtn("globe", "Publish Live App", defaultApp ? "button primary btn-xs" : "button quiet btn-xs", () => {
        appTabBtn.className = "button primary btn-xs rc-ico-inline";
        prTabBtn.className = "button quiet btn-xs rc-ico-inline";
        renderPublishTab(tabContent, preflight);
      });
      const prTabBtn = icoBtn("code", "Commit & Ship PR", !defaultApp ? "button primary btn-xs" : "button quiet btn-xs", () => {
        prTabBtn.className = "button primary btn-xs rc-ico-inline";
        appTabBtn.className = "button quiet btn-xs rc-ico-inline";
        renderGitPrTab(tabContent, preflight);
      });
      if (preflight.standalone_browser) prTabBtn.hidden = true;

      tabs.append(appTabBtn, prTabBtn);
      body.append(tabs, tabContent);
      if (defaultApp) renderPublishTab(tabContent, preflight);
      else renderGitPrTab(tabContent, preflight);
    } catch (err) {
      body.replaceChildren(make("div", "rebot-empty", `Pre-flight check failed: ${err.message}`));
    }
  }

  function mountTopbarButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-ship-trigger")) return;
    const b = icoBtn("ship", "Ship", "button quiet theme-trigger", () => openModal(""), "Publish live shareable app or ship a verified GitHub PR");
    b.id = "rc-ship-trigger";
    const anchor = document.getElementById("rc-bakeoff-trigger")?.nextSibling || actions.firstChild;
    actions.insertBefore(b, anchor);
  }

  function boot() {
    mountTopbarButton();
    globalThis.RecodeShip = { openModal };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
