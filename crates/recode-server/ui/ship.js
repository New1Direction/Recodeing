"use strict";
// Publish: a sheet that puts an app online with the person's own hosting account or makes a copy of it here, and one that
// commits the changes and opens a pull request for them.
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
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  const HOSTS = {
    github_pages: ["GitHub Pages", "Puts the files into a public repository of yours. Uses the gh program, signed in on this computer."],
    cloudflare_pages: ["Cloudflare Pages", "Uses the wrangler program, signed in on this computer."],
    vercel: ["Vercel", "Uses the vercel program, signed in on this computer."],
  };
  const STORES = {
    portable: ["Each visitor's own browser", "Nobody sees what another visitor writes."],
    recode_rest: ["A Cloudflare Worker of yours", WORKER_NOTE],
    supabase: ["Supabase", "What a visitor can read and change is what the rules of your tables allow."],
  };
  const choices = (all) => Object.entries(all).map(([value, [name]]) => [value, name]);

  const isSimpleView = () => Boolean(document.body?.classList?.contains("rc-mode-builder"));

  /** Shows the sentence about the choice of `field` below it. */
  function explain(field, all, label) {
    const box = sheetField(label, field, all[field.value][1]);
    const note = box.querySelector("small");
    note.setAttribute("role", "status");
    field.addEventListener("change", () => { note.textContent = all[field.value][1]; });
    return box;
  }

  /** For a second button of `form`: one thing at a time, and what went wrong stands above the main button. */
  const beside = (form, work) => async (b) => {
    const [main, wrong] = [form.querySelector("[type=submit]"), form.querySelector("[role=alert]")];
    if (main.disabled) return;
    main.disabled = b.disabled = true;
    wrong.hidden = true;
    try {
      await work();
    } catch (error) {
      wrong.textContent = error.message;
      wrong.hidden = false;
    } finally {
      main.disabled = b.disabled = false;
    }
  };

  /**
   * Does `send` and shows what came of it in `out`. When all that is wrong is a key that everyone could read, a button
   * asks for the same again with the person's word that this is meant.
   */
  async function sendOrAsk(form, out, body, send, show) {
    out.replaceChildren();
    try {
      out.replaceChildren(...show(await send(body)));
    } catch (error) {
      const { error: code, confirm } = error.data || {};
      if (code !== "public_token_unconfirmed" || !Array.isArray(confirm) || confirm.length === 0) throw error;
      const agree = btn("Everyone may read this key: publish", "button",
        beside(form, () => sendOrAsk(form, out, { ...body, confirm_public_keys: confirm }, send, show)));
      out.replaceChildren(make("p", "sheet-wrong", error.message), partOf("div", "sheet-actions", agree));
    }
  }

  // What was not published, or nothing.
  function leftOut(res) {
    const lines = Array.isArray(res.left_out) ? res.left_out : [];
    return lines.length > 0 ? [make("p", null, `Not published: ${lines.join("; ")}`)] : [];
  }

  /** The parts of the sheet for an app. `about` is what the project looks like now. */
  function appParts(about) {
    if (about.standalone_browser) return [make("p", null, "An app can be published from the Recodeing app, or from the page that recode dashboard opens.")];
    if (!about.is_web_app) return [make("p", null, "There is no web page in this folder, so there is nothing to publish. An app has an index.html, also in public, dist or build.")];

    const title = textField({ value: titleFrom(about.project_name), id: "rc-ship-title" });
    const slug = textField({ value: about.suggested_slug || "my-app", id: "rc-ship-slug" });
    const host = choiceField(choices(HOSTS));
    const store = choiceField(choices(STORES));
    const address = textField({ value: "", inputMode: "url", placeholder: "https://db.example.com" });
    const key = textField({ value: "", autocomplete: "off" });
    const setUp = btn("Set up the database", "button", async () => {
      setUp.disabled = true;
      said.textContent = "Setting it up. This can take a minute.";
      said.className = "";
      said.hidden = false;
      try {
        const res = await api("POST", "/api/ship/provision-cloud-db", { slug: slug.value.trim(), dry_run: false });
        if (res?.cloud_db?.url) address.value = res.cloud_db.url;
        said.textContent = "The database is ready, and its address is in the field.";
      } catch (error) {
        said.textContent = `The database was not set up. ${error.message}`;
        said.className = "sheet-wrong";
      } finally {
        setUp.disabled = false;
      }
    });
    const said = make("p", null);
    said.setAttribute("role", "status");
    said.hidden = true;
    const online = partOf("div", "sheet-form",
      partOf("div", "orch-field-pair", sheetField("Address of the database", address), sheetField("Its public key", key, "Not every database needs one. It is in the app, where everyone can read it.")),
      partOf("div", "sheet-actions", setUp), said);
    const showStore = () => {
      online.hidden = store.value === "portable";
      setUp.parentElement.hidden = store.value !== "recode_rest";
      said.hidden = true;
    };
    store.addEventListener("change", showStore);
    showStore();

    const out = partOf("div", "sheet-form");
    out.setAttribute("role", "status");
    const named = () => ({ slug: slug.value.trim(), title: title.value.trim() });
    const deploy = () => {
      const body = { provider: host.value, ...named(), include_db_seed: true };
      if (store.value !== "portable" && address.value.trim()) {
        body.cloud_db = { kind: store.value, url: address.value.trim(), token: key.value.trim() || undefined };
      }
      return sendOrAsk(form, out, body, (sent) => api("POST", "/api/ship/deploy-public", sent), (res) => [
        make("p", null, `The app is online at ${HOSTS[res.provider]?.[0] ?? res.provider}.`), addressOf(res.public_url), ...leftOut(res),
      ]);
    };
    const copy = () => sendOrAsk(form, out, named(), (sent) => api("POST", "/api/ship/publish-app", sent), (res) => [
      make("p", null, `A copy with ${res.files_copied} ${res.files_copied === 1 ? "file" : "files"} is on this computer. The link works here, for whoever has it.`),
      addressOf(res.share_url), ...leftOut(res), downloadRow(res, out),
    ]);
    const form = sheetForm([
      make("p", null, "This uses your own hosting account. Everyone with the address can open the app, and read the data that it has here now."),
      ...warnings(about),
      partOf("div", "orch-field-pair", sheetField("Name", title), sheetField("Short name for its address", slug)),
      explain(host, HOSTS, "Goes to"),
      explain(store, STORES, "Visitors' data is kept in"),
      online,
    ], "Publish", deploy);
    form.lastElementChild.prepend(btn("Make a copy here", "button", beside(form, copy), "Puts nothing online"));
    return [form, out];
  }

  /** What was found when the files were searched for secrets, before anything leaves this computer. */
  function warnings(about) {
    if (about.secret_scan_clean === false) return [make("p", "sheet-wrong", `There may be a secret in the files: ${(about.secret_findings || []).join("; ")}`)];
    return isSimpleView() ? [] : [make("p", null, "No secret was found in the files.")];
  }

  function addressOf(url) {
    const row = make("div", "field-with-button");
    const link = make("a", "sheet-address", url);
    link.href = url;
    link.target = "_blank";
    link.rel = "noopener";
    row.append(link, copyButton("Copy", url, "button"));
    return row;
  }

  function downloadRow(res, out) {
    const wrong = make("p", "sheet-wrong");
    wrong.hidden = true;
    const get = btn("Download as .tar.gz", "button", async (b) => {
      b.disabled = true;
      wrong.hidden = true;
      try {
        const tok = token();
        const answer = await fetch(res.bundle_url, { headers: tok ? { Authorization: `Bearer ${tok}` } : {}, credentials: "same-origin" });
        if (!answer.ok) throw new Error(`The file could not be loaded (HTTP ${answer.status}).`);
        const file = make("a");
        file.href = URL.createObjectURL(await answer.blob());
        file.download = `${res.slug}-release.tar.gz`;
        file.click();
      } catch (error) {
        wrong.textContent = error.message;
        wrong.hidden = false;
      } finally {
        b.disabled = false;
      }
    });
    return partOf("div", "sheet-form", wrong, partOf("div", "sheet-actions", get));
  }

  const titleFrom = (folder) => {
    const name = String(folder || "").trim();
    if (!name) return "My app";
    if (/[A-Z\s]/.test(name)) return name;
    return name.split(/[-_]+/).filter(Boolean).map((word) => word[0].toUpperCase() + word.slice(1)).join(" ");
  };

  /** The parts of the sheet for the changes: a commit, and a pull request for it. */
  function changesParts(about) {
    const branch = textField({ value: about.branch || "main" });
    const message = textField({ required: true, value: about.suggested_commit_message || "" });
    const title = textField({ value: about.suggested_pr_title || about.suggested_commit_message || "" });
    const text = textField({ rows: 7, value: about.suggested_pr_body || "" });
    const out = partOf("div", "sheet-form");
    out.setAttribute("role", "status");
    const send = async (isSent) => {
      out.replaceChildren();
      const res = await api("POST", "/api/ship/git-pr", {
        branch: branch.value.trim(),
        commit_message: message.value.trim(),
        pr_title: title.value.trim(),
        pr_body: text.value,
        create_pr: isSent,
        push_remote: isSent,
      });
      out.replaceChildren(make("p", null, res.note || `Committed on ${res.branch}.`), ...(res.pr_url ? [addressOf(res.pr_url)] : []));
    };
    const form = sheetForm([
      make("p", null, changesOf(about)),
      ...warnings(about),
      partOf("div", "orch-field-pair", sheetField("Branch", branch), sheetField("Message of the commit", message)),
      sheetField("Title of the pull request", title),
      sheetField("Its text", text),
      make("p", null, about.has_remote
        ? "A pull request sends the commits to GitHub. Everyone who can see the repository can read them there."
        : "This project has no address on GitHub yet (a Git remote called origin): its changes can be committed here, and not sent."),
    ], about.has_remote ? "Open pull request" : "Commit", () => send(Boolean(about.has_remote)));
    const copy = btn("Copy its text", "button", async () => {
      copy.textContent = await navigator.clipboard.writeText(text.value).then(() => "Copied", () => "Could not copy");
      setTimeout(() => { copy.textContent = "Copy its text"; }, 1500);
    });
    const actions = form.lastElementChild;
    if (about.has_remote) actions.prepend(btn("Only commit", "button", beside(form, () => send(false)), "Sends nothing"));
    actions.prepend(copy);
    return [form, out];
  }

  function changesOf(about) {
    if (about.is_git_repo === false) return "This folder is not a Git repository yet. The first commit makes it one.";
    const files = about.changed_files?.length || 0;
    if (files === 0) return "Nothing has changed since the last commit.";
    return `${files === 1 ? "1 file has" : `${files} files have`} changes that are not committed: ${about.insertions || 0} lines added, ${about.deletions || 0} removed.`;
  }

  /** What there is to publish. Without a server, that is the app that this browser holds. */
  async function lookAtFolder() {
    if (!globalThis.RecodeBrowserOS?.isStandalone?.()) return api("GET", "/api/ship/preflight");
    return { standalone_browser: true, is_web_app: true };
  }

  async function openModal(preferredTab = "") {
    const box = partOf("div", "sheet-form", make("p", null, "Looking at the folder…"));
    openSheet("Publish", box);
    let about;
    try {
      about = await lookAtFolder();
    } catch (error) {
      box.replaceChildren(make("p", "sheet-wrong", error.message));
      return;
    }
    const app = partOf("div", "sheet-form", ...appParts(about));
    if (isSimpleView() || about.standalone_browser) {
      box.replaceChildren(app);
      return startInSheet();
    }
    // Both are made once, so that nothing that was written is lost when the other one is looked at.
    const changes = partOf("div", "sheet-form", ...changesParts(about));
    const pages = [["An app", app], ["The changes", changes]].map(([name, page]) => [btn(name, "rebot-mode-opt", () => show(page)), page]);
    const show = (page) => {
      for (const [choice, one] of pages) {
        choice.classList.toggle("is-active", one === page);
        one.hidden = one !== page;
      }
    };
    const first = preferredTab === "app" || (preferredTab !== "pr" && about.is_web_app) ? app : changes;
    show(first);
    // The one in sight comes first: the sheet begins in its first field.
    box.replaceChildren(partOf("div", "rebot-mode-seg sheet-pages", ...pages.map(([choice]) => choice)), first, first === app ? changes : app);
    startInSheet();
  }

  function mountTopbarButton() {
    const actions = document.querySelector(".topbar .top-actions");
    if (!actions || document.getElementById("rc-ship-trigger")) return;
    const b = btn("Publish", "button quiet theme-trigger", () => openModal(""), "Put an app online, or open a pull request");
    globalThis.rcSetIconText?.(b, "ship", "Publish", 13);
    b.id = "rc-ship-trigger";
    actions.insertBefore(b, document.getElementById("rc-bakeoff-trigger")?.nextSibling || actions.firstChild);
  }

  function boot() {
    mountTopbarButton();
    globalThis.RecodeShip = { openModal };
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot, { once: true });
  else boot();
})();
