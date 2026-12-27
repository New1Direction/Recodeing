"use strict";
// Publish & Git PR modal (`ship.js`).
// One Publish card (title + URL slug) with the local `.tar.gz` bundle export and the CLI deploy
// in a `<details>` disclosure, plus the Developer Git / 5-Chapter PR tab in Pro Dev mode.
(() => {
  // The Worker checks no key: see `CLOUDFLARE_WORKER_KV_JS` in app_db_sdk.rs.
  const WORKER_NOTE =
    "Everyone who opens the app can read, change and delete all of its data: the Worker asks for no key. " +
    "Keep nothing private in it.";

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
    if (!res.ok) {
      throw Object.assign(new Error(data.message || data.error || `HTTP ${res.status}`), { data });
    }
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

  // What was not published, or nothing.
  function leftOut(res) {
    const lines = Array.isArray(res.left_out) ? res.left_out : [];
    if (lines.length === 0) return [];
    return [make("span", null, `Not published: ${lines.join("; ")}`)];
  }

  // What went wrong. If it is only a key that everyone could read, a button asks for the same again with
  // the person's word that this is meant. `again` gets what the server wants to hear.
  function showProblem(out, before, err, again) {
    out.replaceChildren(make("span", null, `${before}${err.message}`));
    const { error, confirm } = err.data || {};
    if (error === "public_token_unconfirmed" && Array.isArray(confirm) && confirm.length > 0) {
      out.append(
        btn("Everyone may read this key: publish", "button secondary btn-xs", (b) => {
          b.disabled = true;
          return again(confirm);
        }),
      );
    }
    out.hidden = false;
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

  function isBuilderMode() {
    return Boolean(document.body?.classList?.contains("rc-mode-builder"));
  }

  function buildSecretBadge(preflight) {
    const clean = preflight.secret_scan_clean !== false;
    if (clean && isBuilderMode()) return null;
    return make(
      "div",
      `rc-ship-preflight ${clean ? "is-clean" : "is-warn"}`,
      clean
        ? `Pre-flight secret scan clean · ${preflight.changed_files?.length || 0} uncommitted file(s) (+${preflight.insertions || 0} / -${preflight.deletions || 0})`
        : `Secret scan: ${(preflight.secret_findings || []).join("; ")}`,
    );
  }

  function humanizeTitle(raw) {
    const s = String(raw || "").trim();
    if (!s) return "My Business App";
    if (/[A-Z\s]/.test(s)) return s;
    return s
      .split(/[-_]+/)
      .filter(Boolean)
      .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
      .join(" ");
  }

  function labeledField(labelText, inputEl) {
    const col = make("label", "rc-ship-field");
    col.append(make("span", "rc-ship-field-label", labelText), inputEl);
    return col;
  }

  function renderPublishTab(host, preflight) {
    host.replaceChildren();

    const mainCard = make("div", "rebot-card rc-ship-main-card");
    mainCard.append(
      make(
        "p",
        "rebot-card-meta",
        "Name the app, then export a snapshot of it or deploy it with your own hosting account.",
      ),
    );

    const row = make("div", "orb-form-row");
    const titleIn = make("input", "rebot-input");
    titleIn.id = "rc-ship-title";
    titleIn.value = humanizeTitle(preflight.project_name);
    titleIn.placeholder = "App title";
    titleIn.setAttribute("aria-label", "App title");

    const slugIn = make("input", "rebot-input");
    slugIn.id = "rc-ship-slug";
    slugIn.value = preflight.suggested_slug || "my-business-app";
    slugIn.placeholder = "url-slug";
    slugIn.setAttribute("aria-label", "URL slug");
    row.append(labeledField("App Title", titleIn), labeledField("Public URL Slug", slugIn));

    mainCard.append(row);
    host.append(mainCard);

    if (preflight.standalone_browser || !preflight.is_web_app) {
      host.append(
        make(
          "p",
          "rebot-card-meta",
          preflight.standalone_browser
            ? "Exporting and deploying an app need the desktop app or `recode dashboard`."
            : "This project is not a web app, so there is nothing to export or deploy.",
        ),
      );
      return;
    }

    // Local .tar.gz bundle and CLI deploy targets.
    const advDetails = make("details", "rc-ship-advanced");
    advDetails.open = true;
    const advSummary = make(
      "summary",
      "rc-ship-advanced-summary",
      "Export and deploy (.tar.gz, GitHub Pages / Cloudflare / Vercel)",
    );
    const advBody = make("div", "rc-ship-advanced-body");

    {
      const snapRow = make("div", "ft-nav-btns");
      const snapOut = make("div", "rc-ship-result");
      snapOut.hidden = true;

      const snapshot = async (b, body) => {
        b.disabled = true;
        snapOut.hidden = true;
        try {
          const res = await api("POST", "/api/ship/publish-app", body);
          snapOut.replaceChildren(
            make("strong", null, `Snapshot ready (${res.files_copied} files)`),
            make("code", "rc-ship-url", res.share_url),
            ...leftOut(res),
          );
          const acts = make("div", "ft-nav-btns");
          const dlBtn = btn("Download .tar.gz", "button primary btn-xs", async () => {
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
          const copyBtn = icoBtn("copy", "Copy Local Link", "button quiet btn-xs", async (cb) => {
            await navigator.clipboard?.writeText(res.share_url).catch(() => {});
            setIco(cb, "check", "Copied", 13);
          });
          acts.append(dlBtn, copyBtn);
          snapOut.append(acts);
          snapOut.hidden = false;
        } catch (err) {
          showProblem(snapOut, "", err, (keys) => snapshot(b, { ...body, confirm_public_keys: keys }));
        } finally {
          b.disabled = false;
        }
      };
      const snapBtn = icoBtn("ship", "Export Local Snapshot & .tar.gz", "button secondary btn-xs", (b) =>
        snapshot(b, { slug: slugIn.value.trim(), title: titleIn.value.trim() }),
      );
      snapRow.append(snapBtn);
      advBody.append(snapRow, snapOut);

      const deployRow = make("div", "orb-form-row");
      const provSel = make("select", "rebot-input");
      for (const [id, label] of [
        ["github_pages", "GitHub Pages (gh CLI)"],
        ["cloudflare_pages", "Cloudflare Pages (wrangler)"],
        ["vercel", "Vercel Production (vercel --prod)"],
      ]) {
        const o = make("option", null, label);
        o.value = id;
        provSel.append(o);
      }
      const deployBtn = icoBtn("globe", "Deploy via CLI", "button secondary btn-xs", null);
      deployRow.append(provSel, deployBtn);

      const dbModeRow = make("div", "orb-form-row");
      const dbModeSel = make("select", "rebot-input");
      for (const [id, label] of [
        ["portable", "RecodeDB: Portable Browser Store"],
        ["recode_rest", "RecodeDB: Custom Worker REST URL"],
        ["supabase", "RecodeDB: Supabase URL + Anon Key"],
      ]) {
        const opt = make("option", null, label);
        opt.value = id;
        dbModeSel.append(opt);
      }
      const provisionBtn = icoBtn("bolt", "Provision Worker KV", "button quiet btn-xs", null);
      provisionBtn.hidden = true;
      dbModeRow.append(dbModeSel, provisionBtn);

      const cloudFields = make("div", "orb-form-row");
      cloudFields.hidden = true;
      const cloudUrlIn = make("input", "rebot-input");
      cloudUrlIn.placeholder = "https://your-db.workers.dev (or Supabase URL)";
      const cloudTokenIn = make("input", "rebot-input");
      cloudTokenIn.placeholder = "Optional anon key / token";
      cloudFields.append(cloudUrlIn, cloudTokenIn);
      const dbNote = make("p", "rebot-card-meta rc-ship-db-note");
      dbNote.setAttribute("role", "status");
      dbNote.hidden = true;

      dbModeSel.addEventListener("change", () => {
        cloudFields.hidden = dbModeSel.value === "portable";
        provisionBtn.hidden = dbModeSel.value !== "recode_rest";
        dbNote.hidden = provisionBtn.hidden;
        dbNote.textContent = WORKER_NOTE;
      });

      const pubOut = make("div", "rc-ship-result");
      pubOut.hidden = true;

      provisionBtn.addEventListener("click", async () => {
        provisionBtn.disabled = true;
        try {
          const res = await api("POST", "/api/ship/provision-cloud-db", {
            slug: slugIn.value.trim(),
            dry_run: false,
          });
          if (res?.cloud_db?.url) cloudUrlIn.value = res.cloud_db.url;
          dbNote.textContent = WORKER_NOTE;
        } catch (err) {
          dbNote.textContent = `The database was not set up: ${err.message}`;
        } finally {
          provisionBtn.disabled = false;
        }
      });

      const deploy = async (body) => {
        deployBtn.disabled = true;
        pubOut.hidden = true;
        try {
          const res = await api("POST", "/api/ship/deploy-public", body);
          pubOut.replaceChildren(
            make("strong", null, `Deployed via ${res.provider}`),
            make("code", "rc-ship-url", res.public_url),
            ...leftOut(res),
          );
          pubOut.hidden = false;
        } catch (err) {
          showProblem(pubOut, "Deploy error: ", err, (keys) => deploy({ ...body, confirm_public_keys: keys }));
        } finally {
          deployBtn.disabled = false;
        }
      };
      deployBtn.addEventListener("click", () => {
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
        return deploy(body);
      });

      advBody.append(deployRow, dbModeRow, cloudFields, dbNote, pubOut);
    }

    advDetails.append(advSummary, advBody);
    host.append(advDetails);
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
    const commitOnlyBtn = btn("Commit Locally", "button secondary", async (b) => {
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
          make("strong", null, res.note || `Committed on branch ${res.branch}`),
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
      prBtn.title = "Add a git origin remote to push & create a GitHub PR, or use Commit Locally";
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
          const a = make("a", "button primary btn-xs", `Open PR: ${res.pr_url}`);
          a.href = res.pr_url;
          a.target = "_blank";
          a.rel = "noopener";
          resultBox.append(make("strong", null, "GitHub Pull Request Created "), a);
        } else {
          resultBox.append(
            make("span", null, res.note || `Committed on branch ${res.branch}`),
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
    const builder = isBuilderMode();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card orb-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "globe", builder ? "Publish Live App" : "Publish & Ship", 16);
    head.append(hTitle, btn("Close", "button quiet btn-xs", closeModal, "Close"));

    const body = make("div", "orb-modal-body");
    body.append(make("div", "rebot-empty", "Checking workspace…"));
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
      const badge = buildSecretBadge(preflight);
      if (badge) body.append(badge);

      const tabContent = make("div", "rc-ship-tab-body");
      const defaultApp = builder || preferredTab === "app" || (preferredTab !== "pr" && preflight.is_web_app);

      if (!builder && !preflight.standalone_browser) {
        const tabs = make("div", "ft-nav-btns");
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
        tabs.append(appTabBtn, prTabBtn);
        body.append(tabs);
      }

      body.append(tabContent);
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
