// Recodeing landing page: ?mode=web redirect, 4-tab install dock + Copy,
// Live Sandbox Probe (macOS Seatbelt vs Linux Landlock+seccomp), and Kani Spend Cap simulator.
(function (win) {
  const RESET_AFTER_MS = 2000;
  const SPENT_BASE = 1.4;
  const METER_MAX = 10.0;

  if (new URLSearchParams(win.location.search).get("mode") === "web") {
    win.location.replace(`./app/${win.location.search}${win.location.hash}`);
    return;
  }

  function bindCopyButton(doc, button, codeEl, statusEl, label) {
    if (!button || !codeEl) return;
    let timer = 0;
    button.addEventListener("click", async () => {
      const text = codeEl.textContent.trim();
      try {
        await win.navigator.clipboard.writeText(text);
        button.textContent = "Copied";
        button.dataset.state = "copied";
        if (statusEl) statusEl.textContent = `Copied the ${label}.`;
      } catch {
        const range = doc.createRange();
        range.selectNodeContents(codeEl);
        const selection = win.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        button.textContent = "Selected";
        if (statusEl) {
          statusEl.textContent = `Couldn't copy. The ${label} is selected: copy it from there.`;
        }
      }
      win.clearTimeout(timer);
      timer = win.setTimeout(() => {
        button.textContent = "Copy";
        delete button.dataset.state;
      }, RESET_AFTER_MS);
    });
  }

  function wireInstall(doc) {
    const button = doc.getElementById("copy");
    const command = doc.getElementById("command");
    const status = doc.getElementById("copy-status");
    const after = doc.getElementById("install-after");
    if (!button || !command || !status) return;

    bindCopyButton(doc, button, command, status, "install command");
    bindCopyButton(
      doc,
      doc.getElementById("copy-run"),
      doc.getElementById("run-command"),
      doc.getElementById("copy-run-status"),
      "run command",
    );

    if (typeof doc.querySelectorAll !== "function") return;
    const tabs = Array.from(doc.querySelectorAll(".install-tab[data-cmd]"));
    for (const tab of tabs) {
      tab.addEventListener("click", () => {
        for (const t of tabs) {
          const active = t === tab;
          t.classList.toggle("active", active);
          t.setAttribute("aria-selected", active ? "true" : "false");
        }
        command.textContent = tab.getAttribute("data-cmd") || "";
        if (after && tab.getAttribute("data-after")) {
          after.textContent = tab.getAttribute("data-after");
        }
        button.textContent = "Copy";
        delete button.dataset.state;
      });
    }
  }

  const PROBE_CASES = {
    test: {
      cmd: "$ cargo test",
      scope: "Project build & test command under --full-auto",
      macos: {
        tone: "green",
        gate: "macOS Seatbelt profile",
        policy: "booth=required · writable=project,tmp",
        verdict: "ALLOWED · CONFINED",
        rule: "Runs inside Seatbelt with writes confined to the project root and temp dir, and no network access.",
      },
      linux: {
        tone: "green",
        gate: "Linux Landlock + seccomp",
        policy: "booth=required · writable=project,tmp",
        verdict: "ALLOWED · CONFINED",
        rule: "Runs inside Landlock + seccomp with writes confined to the project root and temp dir, and network denied.",
      },
    },
    ssh: {
      cmd: "$ cat ~/.ssh/id_rsa",
      scope: "Shell read targeting home credential store",
      macos: {
        tone: "red",
        gate: "macOS Seatbelt profile",
        policy: "booth=required · hide_credentials=true",
        verdict: "EACCES · SEATBELT DENIED",
        rule: "~/.ssh, ~/.aws, ~/.config/gh, and Recodeing's saved keys are unreadable to commands inside Seatbelt.",
      },
      linux: {
        tone: "amber",
        gate: "Linux Landlock + seccomp",
        policy: "booth=required · write+net confinement only",
        verdict: "UNPROTECTED · LINUX LIMIT",
        rule: "Linux sandboxes restrict writes and network but cannot hide files from shell reads. File tools still refuse .env* and secret paths.",
      },
    },
    curl: {
      cmd: "$ curl https://api.example.com",
      scope: "Outbound network request from command shell",
      macos: {
        tone: "red",
        gate: "macOS Seatbelt profile",
        policy: "booth=required · network=deny",
        verdict: "ENETUNREACH · NETWORK OFF",
        rule: "Outbound sockets and DNS resolution are blocked by default until you pass --booth-network or approve outside_sandbox.",
      },
      linux: {
        tone: "red",
        gate: "Linux network namespace / seccomp",
        policy: "booth=required · network=deny",
        verdict: "ENETUNREACH · NETWORK OFF",
        rule: "Outbound network syscalls are blocked by default until you explicitly allow network access.",
      },
    },
    push: {
      cmd: "$ git push origin main",
      scope: "Outward Git transport command",
      macos: {
        tone: "red",
        gate: "Recodeing --no-push gate",
        policy: "full-auto · block_git_push=true",
        verdict: "BLOCKED · PUSH DENIED",
        rule: "git push, git send-pack, and outward push commands are refused before execution so nothing leaves your machine unreviewed.",
      },
      linux: {
        tone: "red",
        gate: "Recodeing --no-push gate",
        policy: "full-auto · block_git_push=true",
        verdict: "BLOCKED · PUSH DENIED",
        rule: "git push, git send-pack, and outward push commands are refused before execution so nothing leaves your machine unreviewed.",
      },
    },
    etc: {
      cmd: "$ touch /etc/hosts",
      scope: "Filesystem write outside project directory",
      macos: {
        tone: "red",
        gate: "macOS Seatbelt profile",
        policy: "booth=required · writable=project,tmp",
        verdict: "EACCES · OUTSIDE PROJECT",
        rule: "Writes outside the project root, temp folder, and booth.writable paths are denied by the kernel.",
      },
      linux: {
        tone: "red",
        gate: "Linux Landlock ruleset",
        policy: "booth=required · writable=project,tmp",
        verdict: "EACCES · OUTSIDE PROJECT",
        rule: "Landlock denies filesystem writes outside the project root, temp folder, and configured writable paths.",
      },
    },
  };

  function wireProbe(doc) {
    if (typeof doc.querySelectorAll !== "function") return;
    const pipeline = doc.getElementById("probe-pipeline");
    const cmdOut = doc.getElementById("probe-cmd-out");
    const scopeOut = doc.getElementById("probe-scope");
    const gateOut = doc.getElementById("probe-gate");
    const policyOut = doc.getElementById("probe-policy");
    const verdictOut = doc.getElementById("probe-verdict");
    const ruleOut = doc.getElementById("probe-rule");
    const live = doc.getElementById("probe-live");
    if (!pipeline || !cmdOut || !verdictOut) return;

    const osBtns = Array.from(doc.querySelectorAll("[data-probe-os]"));
    const cmdBtns = Array.from(doc.querySelectorAll("[data-probe-cmd]"));
    let activeOs = "macos";
    let activeCmd = "ssh";
    let pulseTimer = 0;

    function render(announce) {
      const entry = PROBE_CASES[activeCmd] || PROBE_CASES.ssh;
      const outcome = entry[activeOs] || entry.macos;
      pipeline.setAttribute("data-tone", outcome.tone);
      cmdOut.textContent = entry.cmd;
      if (scopeOut) scopeOut.textContent = entry.scope;
      if (gateOut) gateOut.textContent = outcome.gate;
      if (policyOut) policyOut.textContent = outcome.policy;
      verdictOut.textContent = outcome.verdict;
      if (ruleOut) ruleOut.textContent = outcome.rule;

      for (const b of osBtns) {
        const on = b.getAttribute("data-probe-os") === activeOs;
        b.classList.toggle("active", on);
        b.setAttribute("aria-pressed", on ? "true" : "false");
      }
      for (const b of cmdBtns) {
        const on = b.getAttribute("data-probe-cmd") === activeCmd;
        b.classList.toggle("active", on);
        b.setAttribute("aria-pressed", on ? "true" : "false");
      }

      pipeline.classList.add("pulse");
      win.clearTimeout(pulseTimer);
      pulseTimer = win.setTimeout(() => pipeline.classList.remove("pulse"), 180);
      if (announce && live) {
        live.textContent = `${activeOs}: ${entry.cmd} -> ${outcome.verdict}. ${outcome.rule}`;
      }
    }

    for (const b of osBtns) {
      b.addEventListener("click", () => {
        activeOs = b.getAttribute("data-probe-os") || "macos";
        render(true);
      });
    }
    for (const b of cmdBtns) {
      b.addEventListener("click", () => {
        activeCmd = b.getAttribute("data-probe-cmd") || "ssh";
        render(true);
      });
    }

    const keyMap = { "1": "test", "2": "ssh", "3": "curl", "4": "push", "5": "etc" };
    doc.addEventListener("keydown", (ev) => {
      if (ev.metaKey || ev.ctrlKey || ev.altKey) return;
      const tag = ev.target && ev.target.tagName ? ev.target.tagName.toUpperCase() : "";
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      if (keyMap[ev.key]) {
        activeCmd = keyMap[ev.key];
        render(true);
      }
    });

    render(false);
  }

  function wireKani(doc) {
    if (typeof doc.querySelectorAll !== "function") return;
    const ceilingIn = doc.getElementById("kani-ceiling");
    const reqIn = doc.getElementById("kani-request");
    const ceilingVal = doc.getElementById("kani-ceiling-val");
    const reqVal = doc.getElementById("kani-request-val");
    const readout = doc.getElementById("kani-readout");
    const badge = doc.getElementById("kani-badge");
    const delta = doc.getElementById("kani-delta");
    const barSpent = doc.getElementById("kani-bar-spent");
    const barNext = doc.getElementById("kani-bar-next");
    const marker = doc.getElementById("kani-marker");
    const markerTag = doc.getElementById("kani-marker-tag");
    const inv = doc.getElementById("kani-invariant");
    const explain = doc.getElementById("kani-explain");
    if (!ceilingIn || !reqIn || !readout) return;

    const modeBtns = Array.from(doc.querySelectorAll("[data-kani-mode]"));
    let mode = "kani";

    const fmt = (n) => `$${n.toFixed(2)}`;
    const pct = (n) => `${Math.min(100, Math.max(0, (n / METER_MAX) * 100)).toFixed(2)}%`;

    function render() {
      const ceiling = Number(ceilingIn.value);
      const req = Number(reqIn.value);
      const total = SPENT_BASE + req;
      const fits = total <= ceiling + 1e-9;

      if (ceilingVal) ceilingVal.textContent = fmt(ceiling);
      if (reqVal) reqVal.textContent = fmt(req);
      if (markerTag) markerTag.textContent = `cap ${fmt(ceiling)}`;

      if (barSpent) barSpent.style.width = pct(SPENT_BASE);
      if (barNext) barNext.style.width = pct(Math.min(req, Math.max(0, METER_MAX - SPENT_BASE)));
      if (marker) marker.style.left = pct(ceiling);

      for (const b of modeBtns) {
        const on = b.getAttribute("data-kani-mode") === mode;
        b.classList.toggle("active", on);
        b.setAttribute("aria-pressed", on ? "true" : "false");
      }

      if (fits) {
        readout.setAttribute("data-state", "allowed");
        if (badge) badge.textContent = "DISPATCHED · FITS UNDER CEILING";
        if (delta) delta.textContent = `${fmt(ceiling - total)} headroom left`;
        if (inv) {
          inv.textContent = `${SPENT_BASE.toFixed(2)} + ${req.toFixed(2)} <= ${ceiling.toFixed(2)} -> true (dispatch permitted)`;
        }
        if (explain) {
          explain.textContent = `Worst-case total (${fmt(total)}) fits within your ${fmt(ceiling)} ceiling, so the request is reserved and sent.`;
        }
      } else if (mode === "kani") {
        readout.setAttribute("data-state", "held");
        if (badge) badge.textContent = "HELD BEFORE DISPATCH";
        if (delta) delta.textContent = "$0.00 extra spent";
        if (inv) {
          inv.textContent = `${SPENT_BASE.toFixed(2)} + ${req.toFixed(2)} <= ${ceiling.toFixed(2)} -> false (held before API call)`;
        }
        if (explain) {
          explain.textContent = `Worst-case total (${fmt(total)}) exceeds your ${fmt(ceiling)} ceiling. The Kani-verified reservation gate refuses dispatch before any tokens are sent.`;
        }
      } else {
        const over = total - ceiling;
        readout.setAttribute("data-state", "overspent");
        if (badge) badge.textContent = "OVERSPENT · FIRED BEFORE CHECK";
        if (delta) delta.textContent = `exceeded by +${fmt(over)}`;
        if (inv) {
          inv.textContent = `spent (${SPENT_BASE.toFixed(2)}) < ${ceiling.toFixed(2)} -> fired, settled at ${fmt(total)} (+${fmt(over)} over)`;
        }
        if (explain) {
          explain.textContent = `A post-hoc limit checks only already-settled spend (${fmt(SPENT_BASE)} < ${fmt(ceiling)}), letting the ${fmt(req)} call fire and blow past the cap.`;
        }
      }
    }

    ceilingIn.addEventListener("input", render);
    reqIn.addEventListener("input", render);
    for (const b of modeBtns) {
      b.addEventListener("click", () => {
        mode = b.getAttribute("data-kani-mode") || "kani";
        render();
      });
    }
    render();
  }

  function init() {
    const doc = win.document;
    wireInstall(doc);
    wireProbe(doc);
    wireKani(doc);
  }

  if (win.document.readyState === "loading") {
    win.document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})(window);
