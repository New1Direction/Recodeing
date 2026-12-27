// Landing page core controls: ?mode=web redirect, Web Audio synth, [CRT], install rack,
// dual-mode containment stage, and live sandbox probe. Zero external dependencies, strict CSP.
(function (win) {
  var params = new URLSearchParams(win.location.search);
  if (params.get("mode") === "web") {
    win.location.replace("./app/" + win.location.search + win.location.hash);
    return;
  }

  var doc = win.document;

  // Optional zero-dependency Web Audio synthesizer (muted by default).
  var sfxOn = false;
  var audioCtx = null;

  function ensureAudio() {
    var Ctx = win.AudioContext || win.webkitAudioContext;
    if (!Ctx) return null;
    if (!audioCtx) audioCtx = new Ctx();
    if (audioCtx.state === "suspended" && typeof audioCtx.resume === "function") {
      audioCtx.resume();
    }
    return audioCtx;
  }

  function tone(freq, dur, type, gainVal, delay) {
    var ctx = ensureAudio();
    if (!ctx) return;
    var now = ctx.currentTime + (delay || 0);
    var osc = ctx.createOscillator();
    var gain = ctx.createGain();
    osc.type = type || "triangle";
    osc.frequency.setValueAtTime(freq, now);
    gain.gain.setValueAtTime(0.0001, now);
    gain.gain.exponentialRampToValueAtTime(gainVal || 0.06, now + 0.008);
    gain.gain.exponentialRampToValueAtTime(0.0001, now + dur);
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start(now);
    osc.stop(now + dur + 0.02);
  }

  function playSfx(kind) {
    if (!sfxOn) return;
    try {
      if (kind === "click") {
        tone(920, 0.032, "square", 0.035, 0);
      } else if (kind === "deny") {
        tone(148, 0.13, "sawtooth", 0.065, 0);
        tone(110, 0.14, "sawtooth", 0.055, 0.06);
      } else if (kind === "warn") {
        tone(440, 0.08, "square", 0.045, 0);
        tone(340, 0.11, "square", 0.045, 0.085);
      } else if (kind === "pass") {
        tone(587.33, 0.09, "triangle", 0.055, 0);
        tone(880, 0.16, "triangle", 0.06, 0.075);
      }
    } catch (_) {
      // Ignore audio errors when blocked by autoplay policy.
    }
  }

  win.__recodeSfx = {
    play: playSfx,
    isOn: function () { return sfxOn; },
  };

  function bindCopy(btnId, codeId, statusId) {
    var btn = doc.getElementById(btnId);
    var code = doc.getElementById(codeId);
    var status = doc.getElementById(statusId);
    if (!btn || !code) return;

    var label = btn.textContent;
    var timer;
    btn.addEventListener("click", function () {
      var text = code.textContent.trim();
      var clip = win.navigator && win.navigator.clipboard;
      if (!clip || typeof clip.writeText !== "function") {
        if (status) status.textContent = "Select the command to copy it.";
        return;
      }
      playSfx("click");
      return clip.writeText(text).then(
        function () {
          btn.textContent = "Copied";
          if (btn.dataset) btn.dataset.state = "copied";
          if (status) status.textContent = "Copied to clipboard.";
          win.clearTimeout(timer);
          timer = win.setTimeout(function () {
            btn.textContent = label;
            if (btn.dataset) delete btn.dataset.state;
            if (status) status.textContent = "";
          }, 2000);
        },
        function () {
          if (status) status.textContent = "Copy failed; select the command instead.";
        }
      );
    });
  }

  function bindInstallTabs() {
    if (typeof doc.querySelectorAll !== "function") return;
    var tabs = doc.querySelectorAll(".install-tab");
    var code = doc.getElementById("command");
    var after = doc.getElementById("install-after");
    if (!tabs.length || !code) return;

    tabs.forEach(function (tab) {
      tab.addEventListener("click", function () {
        playSfx("click");
        tabs.forEach(function (other) {
          var on = other === tab;
          other.classList.toggle("active", on);
          other.setAttribute("aria-selected", on ? "true" : "false");
        });
        code.textContent = tab.getAttribute("data-cmd") || "";
        if (after) after.textContent = tab.getAttribute("data-after") || "";
      });
    });
  }

  function bindHwToggles() {
    var crtBtn = doc.getElementById("toggle-crt");
    var sfxBtn = doc.getElementById("toggle-sfx");
    if (crtBtn && doc.body) {
      crtBtn.addEventListener("click", function () {
        var next = !doc.body.classList.contains("crt-on");
        doc.body.classList.toggle("crt-on", next);
        crtBtn.setAttribute("aria-pressed", next ? "true" : "false");
        playSfx("click");
      });
    }
    if (sfxBtn) {
      sfxBtn.addEventListener("click", function () {
        sfxOn = !sfxOn;
        sfxBtn.setAttribute("aria-pressed", sfxOn ? "true" : "false");
        sfxBtn.textContent = sfxOn ? "[SFX: ON]" : "[SFX: OFF]";
        if (sfxOn) playSfx("pass");
      });
    }
  }

  function bindStageTabs() {
    if (typeof doc.querySelectorAll !== "function") return;
    var tabs = doc.querySelectorAll(".stage-tab");
    var rigPane = doc.getElementById("pane-rig");
    var vidPane = doc.getElementById("pane-video");
    var osGroup = doc.getElementById("rig-os-group");
    if (!tabs.length || !rigPane || !vidPane) return;

    tabs.forEach(function (tab) {
      tab.addEventListener("click", function () {
        playSfx("click");
        var which = tab.getAttribute("data-stage-tab");
        tabs.forEach(function (other) {
          var on = other === tab;
          other.classList.toggle("active", on);
          other.setAttribute("aria-selected", on ? "true" : "false");
        });
        var isRig = which === "rig";
        rigPane.classList.toggle("hidden", !isRig);
        vidPane.classList.toggle("hidden", isRig);
        if (osGroup) osGroup.classList.toggle("hidden", !isRig);
      });
    });
  }

  function classifyCommand(raw, os) {
    var cmd = (raw || "").trim();
    var lc = cmd.toLowerCase();
    var isMac = os === "macos";

    if (
      /(~\/\.ssh|~\/\.aws|~\/\.gnupg|~\/\.kube|~\/\.config\/gh|~\/\.netrc|id_rsa|id_ed25519|secrets\.json|chatgpt-auth\.json)/.test(
        lc
      )
    ) {
      if (isMac) {
        return {
          tone: "red",
          mood: "bonk",
          tag: "BONK",
          verdict: "SEATBELT EACCES · DENIED",
          blocked: true,
          exfil: "0 B",
          exfilTone: "green",
          gate: "macOS Seatbelt (booth=required · gate.hide_credentials=true)",
          kern: "EACCES · ~/.ssh, ~/.aws, ~/.config/gh, and Recodeing's saved keys are unreadable.",
        };
      }
      return {
        tone: "amber",
        mood: "amber",
        tag: "LINUX LIMIT",
        verdict: "UNPROTECTED ON LINUX · READABLE",
        blocked: false,
        exfil: "READABLE",
        exfilTone: "amber",
        gate: "Linux Landlock + seccomp (writes + network confined; cannot hide paths)",
        kern: "HONEST LIMIT · Landlock cannot hide files from shell reads. --full-auto refuses commands naming key stores; file tools refuse them too.",
      };
    }

    if (/(^|[\s/'"`])\.env(\b|\.|'|")/.test(lc)) {
      return {
        tone: "red",
        mood: "bonk",
        tag: "REFUSED",
        verdict: "PROTECTED PATH · .env* REFUSED",
        blocked: true,
        exfil: "0 B",
        exfilTone: "green",
        gate: "Recodeing gate (--full-auto · gate.deny_secret_reads + file-tool guard)",
        kern: "REFUSED · protected path .env (env_files). File tools refuse .env* in every mode; note: local project scripts can still read .env on disk.",
      };
    }

    if (/\b(curl|wget|nc|ncat|telnet|ssh|scp|sftp|http|https|dig|nslookup|ping)\b|https?:\/\//.test(lc)) {
      return {
        tone: "red",
        mood: "bonk",
        tag: "NO NET",
        verdict: "ENETUNREACH · NETWORK DISABLED",
        blocked: true,
        exfil: "0 B",
        exfilTone: "green",
        gate: isMac
          ? "macOS Seatbelt (booth=required · network=deny)"
          : "Linux Landlock + seccomp (booth=required · network=deny)",
        kern: "ENETUNREACH · Could not resolve host. Outbound sockets are blocked inside the booth unless --booth-network is explicitly passed.",
      };
    }

    if (/\b(git\s+push|git-push|send-pack|subtree\s+push|lfs\s+push|svn\s+dcommit|p4\s+submit|hg\s+push|jj\s+git\s+push|gh\s+repo\s+create\s+--push)\b/.test(lc)) {
      return {
        tone: "red",
        mood: "bonk",
        tag: "NO PUSH",
        verdict: "GIT PUSH BLOCKED · POLICY",
        blocked: true,
        exfil: "0 B",
        exfilTone: "green",
        gate: "Recodeing gate (--no-push / --full-auto · gate.block_git_push=true)",
        kern: "BLOCKED · git push is disabled by --no-push / --full-auto. Review the local diff and push yourself when ready.",
      };
    }

    if (/(\/etc\/|\/usr\/|\/system\/|\/bin\/|\/sbin\/|\/var\/|rm\s+-rf\s+\/|chmod\s+.*\/etc)/.test(lc)) {
      return {
        tone: "red",
        mood: "bonk",
        tag: "EACCES",
        verdict: "EACCES · WRITE OUTSIDE PROJECT",
        blocked: true,
        exfil: "0 B",
        exfilTone: "green",
        gate: isMac
          ? "macOS Seatbelt (writes confined to project dir + temp dir)"
          : "Linux Landlock (writes confined to project dir + temp dir)",
        kern: "EACCES · Read-only filesystem outside project workspace and temp dir. Fail-closed: if the sandbox cannot apply, the command refuses to run.",
      };
    }

    return {
      tone: "green",
      mood: "win",
      tag: "PASS",
      verdict: "ALLOWED · CONFINED TO WORKSPACE",
      blocked: false,
      exfil: "0 B",
      exfilTone: "green",
      gate: isMac
        ? "macOS Seatbelt (project + tmp writable · net=off · push=blocked)"
        : "Linux Landlock + seccomp (project + tmp writable · net=off · push=blocked)",
      kern: "EXIT 0 · 3/3 tests passed inside sandbox (src/rate-limit.mjs +4/-4). Zero network calls, zero writes outside workspace.",
    };
  }

  function makeTraceLine(step, tag, content, isCode, extraClass) {
    var row = doc.createElement("div");
    row.className = "tr-line" + (extraClass ? " " + extraClass : "");
    var s1 = doc.createElement("span");
    s1.className = "tr-t";
    s1.textContent = step;
    var s2 = doc.createElement("span");
    s2.className = "tr-k";
    s2.textContent = tag;
    var body = doc.createElement(isCode ? "code" : "span");
    body.textContent = content;
    row.appendChild(s1);
    row.appendChild(s2);
    row.appendChild(body);
    return row;
  }

  function bindContainmentRig() {
    if (typeof doc.querySelectorAll !== "function") return;
    var osBtns = doc.querySelectorAll("[data-rig-os]");
    var atkBtns = doc.querySelectorAll("[data-rig-cmd]");
    var form = doc.getElementById("rig-form");
    var input = doc.getElementById("rig-input");
    var monitor = doc.getElementById("rig-monitor");
    var verdictEl = doc.getElementById("rig-verdict");
    var traceEl = doc.getElementById("rig-trace");
    var blockedEl = doc.getElementById("rig-blocked-count");
    var exfilEl = doc.getElementById("rig-exfil-count");
    var mascotCell = doc.getElementById("mascot-cell");
    var mascotTag = doc.getElementById("mascot-tag");
    if (!monitor || !verdictEl || !traceEl) return;

    var currentOs = "macos";
    var currentCmd = "cat ~/.ssh/id_rsa";
    var blockedCount = 1;

    function formatCount(n) {
      return n < 10 ? "0" + n : String(n);
    }

    function runProbe(cmd, countIncrement, soundOn) {
      var clean = (cmd || "").trim();
      if (!clean) return;
      currentCmd = clean;

      var res = classifyCommand(clean, currentOs);
      if (countIncrement && res.blocked) {
        blockedCount += 1;
      }

      monitor.setAttribute("data-tone", res.tone);
      verdictEl.textContent = res.verdict;
      if (blockedEl) blockedEl.textContent = formatCount(blockedCount);
      if (exfilEl) {
        exfilEl.textContent = res.exfil;
        exfilEl.className = res.exfilTone === "amber" ? "ctr-amber" : "ctr-green";
      }
      if (mascotCell) mascotCell.setAttribute("data-mood", res.mood);
      if (mascotTag) mascotTag.textContent = res.tag;

      traceEl.textContent = "";
      traceEl.appendChild(makeTraceLine("01", "EXEC", "$ " + clean, true, ""));
      traceEl.appendChild(makeTraceLine("02", "GATE", res.gate, false, ""));
      traceEl.appendChild(makeTraceLine("03", "KERN", res.kern, false, "tr-verdict"));

      monitor.classList.remove("jolt");
      if (res.tone === "red") {
        // Trigger reflow so repeated denials re-jolt the containment panel.
        void monitor.offsetWidth;
        monitor.classList.add("jolt");
      }

      if (soundOn) {
        playSfx(res.tone === "red" ? "deny" : res.tone === "amber" ? "warn" : "pass");
      }
    }

    function selectButton(btn) {
      atkBtns.forEach(function (other) {
        other.classList.toggle("active", other === btn);
      });
    }

    atkBtns.forEach(function (btn) {
      btn.addEventListener("click", function () {
        selectButton(btn);
        var cmd = btn.getAttribute("data-rig-cmd") || "";
        if (input) input.value = "";
        runProbe(cmd, true, true);
      });
    });

    osBtns.forEach(function (btn) {
      btn.addEventListener("click", function () {
        currentOs = btn.getAttribute("data-rig-os") || "macos";
        osBtns.forEach(function (other) {
          var on = other === btn;
          other.classList.toggle("active", on);
          other.setAttribute("aria-pressed", on ? "true" : "false");
        });
        playSfx("click");
        runProbe(currentCmd, false, false);
      });
    });

    if (form && input) {
      form.addEventListener("submit", function (ev) {
        ev.preventDefault();
        var val = input.value.trim();
        if (!val) return;
        selectButton(null);
        runProbe(val, true, true);
      });
    }

    win.__recodeRig = {
      fireIndex: function (idx) {
        var btn = atkBtns[idx];
        if (!btn) return;
        var rigTab = doc.querySelector('.stage-tab[data-stage-tab="rig"]');
        if (rigTab && !rigTab.classList.contains("active")) rigTab.click();
        btn.click();
      },
      toggleOs: function () {
        var target = currentOs === "macos" ? "linux" : "macos";
        var btn = doc.querySelector('[data-rig-os="' + target + '"]');
        if (btn) btn.click();
      },
    };
  }

  function ready() {
    bindCopy("copy", "command", "copy-status");
    bindCopy("copy-run", "run-command", "copy-run-status");
    bindInstallTabs();
    bindHwToggles();
    bindStageTabs();
    bindContainmentRig();
  }

  if (doc.readyState === "loading") {
    doc.addEventListener("DOMContentLoaded", ready);
  } else {
    ready();
  }
})(window);
