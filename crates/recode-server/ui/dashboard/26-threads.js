
// Parallel Worktree Command Center & Verified PR Inbox
function threadMatchesFilter(t, filter) {
  if (!t || filter === "all") return true;
  if (filter === "verified") return t.status === "verified_ready";
  if (filter === "running") return t.status === "running";
  if (filter === "flagged") return t.status === "needs_review" || t.status === "failed" || t.review_status === "flagged";
  if (filter === "merged") return t.status === "merged" || t.human_verdict === "merged";
  return true;
}

function makeThreadBadge(text, extraClass = "") {
  const pill = document.createElement("span");
  pill.className = extraClass ? `provider-badge ${extraClass}` : "provider-badge";
  pill.textContent = text;
  return pill;
}

function renderThreadsUi(threads) {
  threadsState = Array.isArray(threads) ? threads : [];
  const runningCount = threadsState.filter((t) => t.status === "running").length;
  const verifiedCount = threadsState.filter((t) => t.status === "verified_ready").length;
  const totalCount = threadsState.length;

  for (const t of threadsState) {
    if (lastKnownRunningThreads.has(t.id) && t.status !== "running") {
      notifyUser(`Thread ${t.status}`, t.title || t.id);
    }
  }
  lastKnownRunningThreads = new Set(threadsState.filter((t) => t.status === "running").map((t) => t.id));

  if (ui["rail-threads-badge"]) {
    ui["rail-threads-badge"].textContent = String(totalCount);
    ui["rail-threads-badge"].hidden = totalCount === 0;
  }
  if (ui["threads-count-badge"]) {
    ui["threads-count-badge"].textContent = verifiedCount > 0
      ? `${verifiedCount} verified · ${runningCount} running · ${totalCount} total`
      : `${runningCount} running · ${totalCount} total`;
  }

  const mini = ui["rail-threads-list"];
  if (mini) {
    mini.replaceChildren();
    if (threadsState.length === 0) {
      mini.hidden = true;
    } else {
      mini.hidden = false;
      for (const t of threadsState.slice(0, 5)) {
        const pill = document.createElement("button");
        pill.type = "button";
        pill.className = "rail-thread-pill";
        const dot = document.createElement("span");
        dot.className = `thread-dot ${safe(t.status || "done")}`;
        const lbl = document.createElement("span");
        lbl.className = "rail-thread-pill-title";
        lbl.textContent = safe(t.title || t.branch || t.id);
        pill.append(dot, lbl);
        pill.addEventListener("click", () => switchView("sessions"));
        mini.append(pill);
      }
    }
  }

  const list = ui["threads-list"];
  if (list) {
    list.replaceChildren();
    const visible = threadsState.filter((t) => threadMatchesFilter(t, activeThreadsFilter));
    if (visible.length === 0 && threadsState.length > 0) {
      const empty = document.createElement("div");
      empty.className = "vault-empty";
      empty.textContent = `No threads match filter "${activeThreadsFilter}".`;
      list.append(empty);
    }
    for (const t of visible) {
      const card = document.createElement("div");
      card.className = "thread-card";
      const head = document.createElement("div");
      head.className = "thread-card-head";
      const titleWrap = document.createElement("div");
      titleWrap.className = "thread-card-title-wrap";
      const dot = document.createElement("span");
      dot.className = `thread-dot ${safe(t.status || "done")}`;
      const title = document.createElement("span");
      title.className = "thread-card-title";
      title.textContent = safe(t.title || t.prompt);
      titleWrap.append(dot, title);

      const meta = document.createElement("div");
      meta.className = "thread-meta";
      meta.append(makeThreadBadge(safe(t.branch || "workspace")));
      if (t.strategy && t.strategy !== "single") {
        const stratLabel = Array.isArray(t.attempts) && t.attempts.length > 1
          ? `${safe(t.strategy)} · ${t.attempts.length} arms`
          : safe(t.strategy);
        meta.append(makeThreadBadge(stratLabel));
      }
      meta.append(makeThreadBadge(
        t.diff_files > 0
          ? `${safe(t.status)} · +${t.diff_added}/-${t.diff_removed}`
          : safe(t.status),
      ));
      if (t.verify_status === "passed") {
        meta.append(makeThreadBadge("✓ Verified", "thread-badge-verified"));
      } else if (t.verify_status === "failed") {
        meta.append(makeThreadBadge("✗ Verify failed", "thread-badge-failed"));
      }
      const findings = Array.isArray(t.review_findings) ? t.review_findings : [];
      if (t.review_status === "clean") {
        meta.append(makeThreadBadge("✓ Clean diff", "thread-badge-review-ok"));
      } else if (t.review_status === "not_reviewed") {
        meta.append(makeThreadBadge("Not reviewed", "thread-badge-review-warn"));
      } else if (t.review_status === "flagged" || findings.length > 0) {
        meta.append(makeThreadBadge(`⚠ ${findings.length} finding${findings.length === 1 ? "" : "s"}`, "thread-badge-review-warn"));
      }
      const pc = Number(t.preference_pairs_recorded) || 0;
      if (pc > 0) meta.append(makeThreadBadge(`+${pc} DPO pair${pc === 1 ? "" : "s"}`, "thread-badge-dpo"));

      const btns = document.createElement("div");
      btns.className = "secondary-actions";
      const openBtn = document.createElement("button");
      openBtn.type = "button";
      openBtn.className = "button secondary tiny";
      openBtn.textContent = "Open in Chat";
      openBtn.addEventListener("click", () => {
        switchView("session");
        entry("assistant", `Thread (${safe(t.branch)})`, safe(t.status), safe(t.output_tail || t.prompt));
      });
      btns.append(openBtn);

      const diffPre = document.createElement("pre");
      diffPre.className = "thread-output";
      diffPre.hidden = true;

      const diffBtn = document.createElement("button");
      diffBtn.type = "button";
      diffBtn.className = "button secondary tiny";
      diffBtn.textContent = "Diff";
      diffBtn.addEventListener("click", async () => {
        if (!diffPre.hidden) {
          diffPre.hidden = true;
          return;
        }
        diffPre.hidden = false;
        diffPre.textContent = "Loading worktree diff…";
        try {
          const r = await fetch(`/api/threads/${encodeURIComponent(t.id)}/diff`, {
            credentials: "same-origin",
            headers: apiHeaders(false),
          });
          const d = await r.json().catch(() => ({}));
          diffPre.textContent = safe(d.diff || "No diff available.");
        } catch {
          diffPre.textContent = "Failed loading worktree diff.";
        }
      });
      btns.append(diffBtn);

      const isIsolated = Boolean(t.isolated_worktree && String(t.branch || "").startsWith("recode/"));
      const isFinalVerdict = t.status === "merged" || t.status === "rejected";
      if (t.status !== "running" && !isFinalVerdict) {
        const reVerifyBtn = document.createElement("button");
        reVerifyBtn.type = "button";
        reVerifyBtn.className = "button secondary tiny";
        reVerifyBtn.textContent = "Re-Verify";
        reVerifyBtn.addEventListener("click", () => void verifyWorktreeThread(t.id));
        btns.append(reVerifyBtn);
      }

      if (isIsolated && t.status !== "running" && !isFinalVerdict) {
        const mergeBtn = document.createElement("button");
        mergeBtn.type = "button";
        mergeBtn.className = "button primary tiny";
        mergeBtn.textContent = "Merge";
        mergeBtn.addEventListener("click", () => void mergeWorktreeThread(t.id, t.branch));
        btns.append(mergeBtn);

        const rejectBtn = document.createElement("button");
        rejectBtn.type = "button";
        rejectBtn.className = "button quiet tiny";
        rejectBtn.textContent = "Reject";
        rejectBtn.addEventListener("click", () => void rejectWorktreeThread(t.id));
        btns.append(rejectBtn);

        const prBtn = document.createElement("button");
        prBtn.type = "button";
        prBtn.className = "button secondary tiny";
        prBtn.textContent = "Open PR";
        prBtn.addEventListener("click", async () => {
          setBanner(ui["thread-feedback"], `Pushing ${safe(t.branch)} & opening PR…`);
          try {
            const r = await fetch(`/api/threads/${encodeURIComponent(t.id)}/pr`, {
              method: "POST",
              credentials: "same-origin",
              headers: apiHeaders(true),
              body: JSON.stringify({}),
            });
            const d = await r.json().catch(() => ({}));
            if (r.ok && d.url) {
              setBanner(ui["thread-feedback"], `PR opened: ${safe(d.url)}`, "ok");
              showMagicToast("PR opened", safe(d.url), "ok");
              await loadThreads();
            } else {
              setBanner(ui["thread-feedback"], safe(d.error || "Could not open PR."), "error");
            }
          } catch {
            setBanner(ui["thread-feedback"], "Network error opening PR.", "error");
          }
        });
        // A folder without a repository has nothing to open one from.
        if (!t.in_folder) btns.append(prBtn);
      }

      if (t.status === "running") {
        const stopBtn = document.createElement("button");
        stopBtn.type = "button";
        stopBtn.className = "button quiet tiny";
        stopBtn.textContent = "Stop";
        stopBtn.addEventListener("click", () => void cancelWorktreeThread(t.id));
        btns.append(stopBtn);
      } else {
        const rmBtn = document.createElement("button");
        rmBtn.type = "button";
        rmBtn.className = "button quiet tiny";
        rmBtn.textContent = t.isolated_worktree ? "Clean Worktree" : "Remove";
        rmBtn.addEventListener("click", () => void deleteWorktreeThread(t.id));
        btns.append(rmBtn);
      }
      meta.append(btns);
      head.append(titleWrap, meta);

      const out = document.createElement("pre");
      out.className = "thread-output";
      const verifyExcerpt = t.verify_output ? `\n\n[Verify: ${safe(t.verify_status)}]\n${safe(t.verify_output)}` : "";
      const notes = [t.copy_note, t.access_note].filter(Boolean).map((note) => `${safe(note)}\n\n`);
      out.textContent = `${notes.join("")}${safe(t.output_tail || t.error || "Working…")}${verifyExcerpt}`;
      card.append(head, out, diffPre);

      const attempts = Array.isArray(t.attempts) ? t.attempts : [];
      if (attempts.length > 0 || findings.length > 0) {
        const detailsBox = document.createElement("div");
        detailsBox.className = "thread-findings-box";
        const parts = [];
        for (const a of attempts) {
          parts.push(
            `${a.winner ? "★" : "·"} ${safe(a.label)} (${safe(a.model)}): ${a.verify_ok && a.verify_exit_code != null ? "pass" : a.verify_ok || a.verify_skipped ? "not checked" : "fail"} · +${a.diff_added}/-${a.diff_removed} · ${a.elapsed_ms}ms`,
          );
        }
        for (const f of findings) {
          const ln = f.line != null ? `:${f.line}` : "";
          parts.push(`[${safe(f.severity)}] ${safe(f.path)}${ln} — ${safe(f.title)}: ${safe(f.detail)}`);
        }
        const pre = document.createElement("pre");
        pre.className = "thread-output";
        pre.textContent = parts.join("\n");
        detailsBox.append(pre);
        card.append(detailsBox);
      }

      list.append(card);
    }
  }

  if (runningCount > 0 && !threadsPollTimer) {
    threadsPollTimer = setInterval(() => {
      void loadThreads();
    }, 3500);
  } else if (runningCount === 0 && threadsPollTimer) {
    clearInterval(threadsPollTimer);
    threadsPollTimer = null;
  }
}

async function loadThreads() {
  try {
    const res = await fetch("/api/threads", {
      credentials: "same-origin",
      headers: apiHeaders(false),
    });
    if (!res.ok) return;
    const data = await res.json();
    renderThreadsUi(data.threads || []);
  } catch {
    // Ignore non-fatal poll failures.
  }
}

async function spawnWorktreeThread(prompt, branch = "", isolated = true) {
  const strategy = ui["thread-strategy-select"]?.value || "cascade";
  const verifyCommand = String(ui["thread-verify-input"]?.value || "").trim();
  const isBatch = Boolean(ui["thread-batch-toggle"]?.checked);

  if (isBatch) {
    const rawBatch = String(ui["thread-batch-input"]?.value || "");
    const tasks = rawBatch
      .split(/\r?\n/).map((s) => s.trim())
      .filter(Boolean)
      .slice(0, 8);
    if (tasks.length === 0) {
      setBanner(ui["thread-feedback"], "Paste at least one task line in Batch Queue.", "error");
      return;
    }
    setBanner(ui["thread-feedback"], `Queueing ${tasks.length} parallel \`${safe(strategy)}\` worktrees…`);
    try {
      const res = await fetch("/api/threads/batch", {
        method: "POST",
        credentials: "same-origin",
        headers: apiHeaders(true),
        body: JSON.stringify({
          tasks,
          isolated_worktree: isolated,
          mode: activeOrchestrator,
          strategy,
          verify_command: verifyCommand || undefined,
          adversarial_review: true,
        }),
      });
      const data = await res.json().catch(() => ({}));
      if (res.ok) {
        const left = Array.isArray(data.not_started) ? data.not_started : [];
        if (ui["thread-batch-input"]) ui["thread-batch-input"].value = left.map((one) => one.task).join("\n");
        setBanner(ui["thread-feedback"], left.length ? `Queued ${data.count} of ${tasks.length}. ${safe(left[0].error)}` : `Queued ${Number(data.count || tasks.length)} verified worktree thread(s).`, left.length ? "error" : "ok");
        showMagicToast("Batch queued", `${Number(data.count || tasks.length)} verified worktrees started`, "ok");
        await loadThreads();
      } else {
        setBanner(ui["thread-feedback"], safe(data.error || "Could not enqueue batch threads."), "error");
      }
    } catch {
      setBanner(ui["thread-feedback"], "Network error queueing batch threads.", "error");
    }
    return;
  }

  const cleanPrompt = String(prompt || "").trim();
  if (!cleanPrompt) {
    setBanner(ui["thread-feedback"], "Enter a task prompt to spawn a thread.", "error");
    return;
  }
  setBanner(ui["thread-feedback"], `Spawning \`${safe(strategy)}\` verified thread…`);
  try {
    const res = await fetch("/api/threads", {
      method: "POST",
      credentials: "same-origin",
      headers: apiHeaders(true),
      body: JSON.stringify({
        prompt: cleanPrompt,
        branch: branch || undefined,
        isolated_worktree: isolated,
        mode: activeOrchestrator,
        strategy,
        verify_command: verifyCommand || undefined,
        adversarial_review: true,
      }),
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      if (ui["thread-prompt-input"]) ui["thread-prompt-input"].value = "";
      if (ui["thread-branch-input"]) ui["thread-branch-input"].value = "";
      setBanner(ui["thread-feedback"], `Thread started on branch \`${safe(data.thread?.branch || "worktree")}\`.`, "ok");
      showMagicToast("Thread started", safe(data.thread?.title || cleanPrompt), "ok");
      await loadThreads();
    } else {
      setBanner(ui["thread-feedback"], safe(data.error || "Could not spawn thread."), "error");
    }
  } catch {
    setBanner(ui["thread-feedback"], "Network error spawning thread.", "error");
  }
}

/** A request that changes a thread. The whole address stands at the call, where scripts/page_calls.py looks for it. */
function askThread(method, address, body = undefined) {
  const sent = body && { body: JSON.stringify(body) };
  return fetch(address, { method, credentials: "same-origin", headers: apiHeaders(true), ...sent });
}

async function verifyWorktreeThread(id) {
  setBanner(ui["thread-feedback"], "Re-running verification & diff hygiene gate…");
  try {
    const res = await askThread("POST", `/api/threads/${encodeURIComponent(id)}/verify`, {
      verify_command: String(ui["thread-verify-input"]?.value || "").trim() || undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      const st = data.thread?.verify_status || "done";
      setBanner(ui["thread-feedback"], `Verification finished: \`${safe(st)}\`.`, st === "passed" ? "ok" : "error");
      await loadThreads();
    } else {
      setBanner(ui["thread-feedback"], safe(data.error || "Could not verify thread."), "error");
    }
  } catch {
    setBanner(ui["thread-feedback"], "Network error verifying thread.", "error");
  }
}

async function mergeWorktreeThread(id, branch) {
  setBanner(ui["thread-feedback"], `Merging \`${safe(branch)}\` & recording RL approval…`);
  try {
    const res = await askThread("POST", `/api/threads/${encodeURIComponent(id)}/merge`, {});
    const data = await res.json().catch(() => ({}));
    if (res.ok && data.merged) {
      setBanner(ui["thread-feedback"], `Merged \`${safe(branch)}\` cleanly into \`${safe(data.into)}\`.`, "ok");
      showMagicToast(`Merged into ${safe(data.into)}`, `${safe(branch)} · DPO signal saved`, "ok");
      await loadThreads();
    } else {
      setBanner(ui["thread-feedback"], safe(data.error || "Could not merge thread."), "error");
    }
  } catch {
    setBanner(ui["thread-feedback"], "Network error merging thread.", "error");
  }
}

async function rejectWorktreeThread(id) {
  setBanner(ui["thread-feedback"], "Rejecting thread & recording preference signal…");
  try {
    const res = await askThread("POST", `/api/threads/${encodeURIComponent(id)}/reject`, { cleanup: true });
    const data = await res.json().catch(() => ({}));
    if (res.ok) {
      setBanner(ui["thread-feedback"], "Thread rejected & negative preference pair recorded.", "ok");
      await loadThreads();
    } else {
      setBanner(ui["thread-feedback"], safe(data.error || "Could not reject thread."), "error");
    }
  } catch {
    setBanner(ui["thread-feedback"], "Network error rejecting thread.", "error");
  }
}

async function cancelWorktreeThread(id) {
  await askThread("POST", `/api/threads/${encodeURIComponent(id)}/cancel`, {}).catch(() => {});
  await loadThreads();
}

/** Its worktree and branch go too. The server names the work that would be lost, and the person decides. */
async function deleteWorktreeThread(id, mayLose = false) {
  try {
    const agreed = mayLose ? "?discard_work=true" : "";
    const res = await askThread("DELETE", `/api/threads/${encodeURIComponent(id)}${agreed}`);
    const data = await res.json().catch(() => ({}));
    if (data.code === "unsaved_work" && !mayLose) {
      if (confirm(`${safe(data.error)}\n\nRemove the thread and lose it?`)) await deleteWorktreeThread(id, true);
      return;
    }
    if (!res.ok) setBanner(ui["thread-feedback"], safe(data.error || "Could not remove thread."), "error");
  } catch {
    setBanner(ui["thread-feedback"], "Network error removing thread.", "error");
  }
  await loadThreads();
}

ui["thread-batch-toggle"]?.addEventListener("change", () => {
  const isBatch = Boolean(ui["thread-batch-toggle"]?.checked);
  if (ui["thread-prompt-input"]) ui["thread-prompt-input"].hidden = isBatch;
  if (ui["thread-batch-input"]) ui["thread-batch-input"].hidden = !isBatch;
  if (ui["thread-spawn-btn"]) ui["thread-spawn-btn"].textContent = isBatch ? "Queue Batch" : "Spawn Verified";
});

ui["threads-filter-bar"]?.addEventListener("click", (event) => {
  const btn = event.target.closest("[data-filter]");
  if (!btn) return;
  activeThreadsFilter = btn.dataset.filter || "all";
  for (const child of ui["threads-filter-bar"].querySelectorAll(".threads-filter-btn")) {
    child.classList.toggle("active", child === btn);
  }
  renderThreadsUi(threadsState);
});

ui["thread-spawn-btn"]?.addEventListener("click", () => {
  void spawnWorktreeThread(
    ui["thread-prompt-input"]?.value || "",
    ui["thread-branch-input"]?.value || "",
    ui["thread-worktree-toggle"] ? Boolean(ui["thread-worktree-toggle"].checked) : true,
  );
});

for (const field of [ui["thread-prompt-input"], ui["thread-branch-input"], ui["thread-verify-input"]]) {
  field?.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    event.preventDefault();
    ui["thread-spawn-btn"]?.click();
  });
}

// Hooks & Permission Rules Editor
function renderGateConfigUi() {
  const hooks = Array.isArray(gateConfigState.hooks) ? gateConfigState.hooks : [];
  const rules = Array.isArray(gateConfigState.rules) ? gateConfigState.rules : [];
  if (ui["gate-hooks-count"]) ui["gate-hooks-count"].textContent = `${hooks.length} hook${hooks.length === 1 ? "" : "s"}`;
  if (ui["gate-rules-count"]) ui["gate-rules-count"].textContent = `${rules.length} rule${rules.length === 1 ? "" : "s"}`;

  const hList = ui["gate-hooks-list"];
  if (hList) {
    hList.replaceChildren();
    if (hooks.length === 0) {
      const li = document.createElement("li");
      li.className = "toolbox-empty";
      li.textContent = "No lifecycle hooks configured yet — add a preset above or custom hook below.";
      hList.append(li);
    } else {
      hooks.forEach((h, idx) => {
        const li = document.createElement("li");
        li.className = "gate-item-row";
        const info = document.createElement("div");
        const ev = document.createElement("strong");
        ev.textContent = `${safe(h.event)}${h.matcher ? ` (${safe(h.matcher)})` : ""}`;
        const cmd = document.createElement("div");
        cmd.className = "toolbox-item-desc";
        cmd.textContent = safe(h.command);
        info.append(ev, cmd);
        const rm = document.createElement("button");
        rm.type = "button";
        rm.className = "button quiet tiny";
        rm.textContent = "Remove";
        rm.addEventListener("click", () => {
          const nextHooks = hooks.filter((_, i) => i !== idx);
          void saveGateConfig(nextHooks, rules);
        });
        li.append(info, rm);
        hList.append(li);
      });
    }
  }

  const rList = ui["gate-rules-list"];
  if (rList) {
    rList.replaceChildren();
    if (rules.length === 0) {
      const li = document.createElement("li");
      li.className = "toolbox-empty";
      li.textContent = "No custom tool rules configured yet.";
      rList.append(li);
    } else {
      rules.forEach((r, idx) => {
        const li = document.createElement("li");
        li.className = "gate-item-row";
        const info = document.createElement("div");
        const badge = document.createElement("span");
        badge.className = `gate-badge ${safe(r.action || "ask")}`;
        badge.textContent = safe(r.action || "ask");
        const title = document.createElement("strong");
        const matchTxt = r.matches?.command ? ` · ${safe(r.matches.command)}` : "";
        title.textContent = ` ${safe(r.tool)}${matchTxt}`;
        info.append(badge, title);
        const rm = document.createElement("button");
        rm.type = "button";
        rm.className = "button quiet tiny";
        rm.textContent = "Remove";
        rm.addEventListener("click", () => {
          const nextRules = rules.filter((_, i) => i !== idx);
          void saveGateConfig(hooks, nextRules);
        });
        li.append(info, rm);
        rList.append(li);
      });
    }
  }
}
