// Interactive machines: Kani spend leash, parallel /swarm + undo/redo, raw JSON receipt, HUD.
(function (win) {
  var doc = win.document;
  if (!doc) return;

  function sfx(kind) {
    if (win.__recodeSfx && typeof win.__recodeSfx.play === "function") {
      win.__recodeSfx.play(kind);
    }
  }

  // Unit 01: The Spend Leash (Kani-checked pre-flight admission vs naive post-hoc check).
  function bindSpendLeash() {
    var capInput = doc.getElementById("leash-cap");
    var capVal = doc.getElementById("leash-cap-val");
    var runBtn = doc.getElementById("leash-run");
    var stepBtn = doc.getElementById("leash-step");
    var resetBtn = doc.getElementById("leash-reset");
    var recLane = doc.getElementById("lane-recode");
    var recBadge = doc.getElementById("rec-badge");
    var recSpentEl = doc.getElementById("rec-spent");
    var recBar = doc.getElementById("rec-bar");
    var recHold = doc.getElementById("rec-hold");
    var recCapLine = doc.getElementById("rec-cap-line");
    var recInv = doc.getElementById("rec-inv");
    var naiveLane = doc.getElementById("lane-naive");
    var naiveBadge = doc.getElementById("naive-badge");
    var naiveSpentEl = doc.getElementById("naive-spent");
    var naiveBar = doc.getElementById("naive-bar");
    var naiveOver = doc.getElementById("naive-over");
    var naiveCapLine = doc.getElementById("naive-cap-line");
    var naiveInv = doc.getElementById("naive-inv");
    if (!capInput || !recLane || !naiveLane) return;

    var WORST_CASE = 0.35;
    var ACTUAL_TURN = 0.28;
    var cap = parseFloat(capInput.value) || 1.0;
    var recSpent = 0;
    var recReqs = 0;
    var recHeld = false;
    var naiveSpent = 0;
    var naiveReqs = 0;
    var naiveOverDone = false;
    var loopId = null;

    function fmt(n) {
      return "$" + n.toFixed(2);
    }

    function stopLoop() {
      if (loopId !== null) {
        win.clearInterval(loopId);
        loopId = null;
      }
      if (runBtn) runBtn.textContent = "SIMULATE RUNAWAY LOOP";
    }

    function render() {
      var scale = Math.max(cap * 1.45, naiveSpent + 0.15, recSpent + WORST_CASE + 0.15, 0.8);
      var capPct = Math.min(98, (cap / scale) * 100);
      if (capVal) capVal.textContent = fmt(cap);
      recCapLine.style.left = capPct.toFixed(1) + "%";
      naiveCapLine.style.left = capPct.toFixed(1) + "%";

      // Recodeing lane
      var recSpentPct = (recSpent / scale) * 100;
      recBar.style.width = recSpentPct.toFixed(1) + "%";
      recHold.style.width = recHeld
        ? Math.min(100 - recSpentPct, (WORST_CASE / scale) * 100).toFixed(1) + "%"
        : "0%";
      recSpentEl.textContent = fmt(recSpent) + " / " + fmt(cap);

      if (recHeld) {
        recLane.setAttribute("data-state", "held");
        recBadge.textContent = "HELD BEFORE DISPATCH · " + recReqs + " REQ" + (recReqs === 1 ? "" : "S");
        recInv.textContent =
          recSpent.toFixed(2) + " + " + WORST_CASE.toFixed(2) + " > " + cap.toFixed(2) +
          " -> REFUSED (0 overspent)";
      } else if (recReqs > 0) {
        recLane.setAttribute("data-state", "ok");
        recBadge.textContent = "ADMITTED · " + recReqs + " REQ" + (recReqs === 1 ? "" : "S");
        recInv.textContent =
          recSpent.toFixed(2) + " + " + WORST_CASE.toFixed(2) + " <= " + cap.toFixed(2) +
          " -> fits under ceiling";
      } else {
        recLane.setAttribute("data-state", "armed");
        recBadge.textContent = "ARMED · 0 REQUESTS";
        var okStart = WORST_CASE <= cap + 1e-9;
        recInv.textContent = okStart
          ? "0.00 + " + WORST_CASE.toFixed(2) + " <= " + cap.toFixed(2) + " -> ready"
          : "0.00 + " + WORST_CASE.toFixed(2) + " > " + cap.toFixed(2) + " -> will halt at 0 requests";
      }

      // Naive post-hoc lane
      var naiveBase = Math.min(naiveSpent, cap);
      var naiveExcess = Math.max(0, naiveSpent - cap);
      naiveBar.style.width = ((naiveBase / scale) * 100).toFixed(1) + "%";
      naiveOver.style.width = ((naiveExcess / scale) * 100).toFixed(1) + "%";
      naiveSpentEl.textContent = fmt(naiveSpent) + " / " + fmt(cap);

      if (naiveOverDone) {
        naiveLane.setAttribute("data-state", "over");
        naiveBadge.textContent = "OVERSPENT +" + fmt(naiveExcess) + " · " + naiveReqs + " REQS";
        naiveInv.textContent =
          "dispatched while spent < " + fmt(cap) + "; settled at " + fmt(naiveSpent) + " (too late)";
      } else if (naiveReqs > 0) {
        naiveLane.setAttribute("data-state", "ok");
        naiveBadge.textContent = "DISPATCHED · " + naiveReqs + " REQ" + (naiveReqs === 1 ? "" : "S");
        naiveInv.textContent =
          "checked " + naiveSpent.toFixed(2) + " < " + cap.toFixed(2) + " after reply settled";
      } else {
        naiveLane.setAttribute("data-state", "armed");
        naiveBadge.textContent = "IDLE · CHECKS AFTER BILLING";
        naiveInv.textContent = "checks spent < ceiling only after reply settles";
      }
    }

    function stepOnce() {
      var changed = false;
      if (!recHeld) {
        changed = true;
        if (recSpent + WORST_CASE <= cap + 1e-9) {
          recSpent = +(recSpent + ACTUAL_TURN).toFixed(2);
          recReqs += 1;
          sfx("click");
        } else {
          recHeld = true;
          sfx("warn");
        }
      }
      if (!naiveOverDone) {
        changed = true;
        if (naiveSpent < cap - 1e-9) {
          naiveSpent = +(naiveSpent + ACTUAL_TURN).toFixed(2);
          naiveReqs += 1;
          if (naiveSpent > cap + 1e-9) {
            naiveOverDone = true;
            sfx("deny");
          }
        } else {
          naiveOverDone = true;
        }
      }
      render();
      if (recHeld && naiveOverDone) {
        stopLoop();
      }
      return changed;
    }

    function resetState() {
      stopLoop();
      recSpent = 0;
      recReqs = 0;
      recHeld = false;
      naiveSpent = 0;
      naiveReqs = 0;
      naiveOverDone = false;
      render();
    }

    capInput.addEventListener("input", function () {
      cap = parseFloat(capInput.value) || 1.0;
      resetState();
    });

    doc.querySelectorAll("[data-cap-preset]").forEach(function (btn) {
      btn.addEventListener("click", function () {
        cap = parseFloat(btn.getAttribute("data-cap-preset")) || 1.0;
        capInput.value = cap.toFixed(2);
        sfx("click");
        resetState();
      });
    });

    if (stepBtn) {
      stepBtn.addEventListener("click", function () {
        stopLoop();
        stepOnce();
      });
    }

    if (resetBtn) {
      resetBtn.addEventListener("click", function () {
        sfx("click");
        resetState();
      });
    }

    if (runBtn) {
      runBtn.addEventListener("click", function () {
        if (loopId !== null) {
          stopLoop();
          return;
        }
        if (recHeld && naiveOverDone) resetState();
        runBtn.textContent = "RUNNING LOOP…";
        stepOnce();
        if (!(recHeld && naiveOverDone)) {
          loopId = win.setInterval(stepOnce, 420);
        }
      });
    }

    render();
  }

  // Unit 02: Parallel /swarm worktree runner + atomic recode undo / redo scrubber.
  function bindSwarmAndUndo() {
    var runBtn = doc.getElementById("swarm-run");
    var resetBtn = doc.getElementById("swarm-reset");
    var gateBtn = doc.getElementById("swarm-gate-btn");
    var statusEl = doc.getElementById("swarm-status");
    var nodeAuth = doc.getElementById("node-auth");
    var nodeParser = doc.getElementById("node-parser");
    var nodeTests = doc.getElementById("node-tests");
    var nodeGate = doc.getElementById("node-gate");
    var stAuth = doc.getElementById("st-auth");
    var stParser = doc.getElementById("st-parser");
    var stTests = doc.getElementById("st-tests");
    var stGate = doc.getElementById("st-gate");
    var stGate2 = doc.getElementById("st-gate2");
    var edgeAuth = doc.getElementById("edge-auth");
    var edgeParser = doc.getElementById("edge-parser");
    var edgeTests = doc.getElementById("edge-tests");
    var mergeAuth = doc.getElementById("merge-auth");
    var mergeTests = doc.getElementById("merge-tests");
    var edgeQuar = doc.getElementById("edge-quarantine");
    var edgeMainOut = doc.getElementById("edge-main-out");

    var timers = [];

    function clearTimers() {
      timers.forEach(function (id) { win.clearTimeout(id); });
      timers = [];
    }

    function setEdge(el, cls) {
      if (!el) return;
      el.classList.remove("ok", "fail");
      if (cls) el.classList.add(cls);
    }

    function resetSwarm() {
      clearTimers();
      [nodeAuth, nodeParser, nodeTests, nodeGate].forEach(function (n) {
        if (n) n.setAttribute("data-st", "idle");
      });
      [edgeAuth, edgeParser, edgeTests, mergeAuth, mergeTests, edgeQuar, edgeMainOut].forEach(
        function (e) { setEdge(e, ""); }
      );
      if (stAuth) stAuth.textContent = "standby · isolated worktree";
      if (stParser) stParser.textContent = "standby · isolated worktree";
      if (stTests) stTests.textContent = "standby · isolated worktree";
      if (stGate) stGate.textContent = "git push blocked";
      if (stGate2) stGate2.textContent = "awaiting /swarm";
      if (statusEl) statusEl.textContent = "IDLE · MAIN CLEAN";
      if (gateBtn) {
        gateBtn.disabled = true;
        gateBtn.textContent = "APPROVE LOCAL MERGE";
      }
    }

    if (runBtn && nodeAuth && nodeParser && nodeTests && nodeGate) {
      runBtn.addEventListener("click", function () {
        resetSwarm();
        sfx("click");
        if (statusEl) statusEl.textContent = "SPAWNING 3 ISOLATED WORKTREES…";

        timers.push(win.setTimeout(function () {
          nodeAuth.setAttribute("data-st", "run");
          nodeParser.setAttribute("data-st", "run");
          nodeTests.setAttribute("data-st", "run");
          stAuth.textContent = "sandboxed · net off · running tests";
          stParser.textContent = "sandboxed · net off · running tests";
          stTests.textContent = "sandboxed · net off · running tests";
          setEdge(edgeAuth, "ok");
          setEdge(edgeParser, "ok");
          setEdge(edgeTests, "ok");
        }, 120));

        timers.push(win.setTimeout(function () {
          nodeAuth.setAttribute("data-st", "pass");
          stAuth.textContent = "PASS · 14/14 tests · diff clean";
          setEdge(mergeAuth, "ok");
          sfx("pass");
        }, 560));

        timers.push(win.setTimeout(function () {
          nodeParser.setAttribute("data-st", "fail");
          stParser.textContent = "FAIL · 2 tests red · QUARANTINED";
          setEdge(edgeParser, "fail");
          setEdge(edgeQuar, "fail");
          sfx("deny");
        }, 900));

        timers.push(win.setTimeout(function () {
          nodeTests.setAttribute("data-st", "pass");
          stTests.textContent = "PASS · 9/9 tests · diff clean";
          setEdge(mergeTests, "ok");
          nodeGate.setAttribute("data-st", "ready");
          stGate.textContent = "2 ready · 1 quarantined";
          stGate2.textContent = "git push still blocked";
          if (statusEl) statusEl.textContent = "AWAITING HUMAN REVIEW · 1 QUARANTINED";
          if (gateBtn) gateBtn.disabled = false;
          sfx("pass");
        }, 1240));
      });
    }

    if (resetBtn) {
      resetBtn.addEventListener("click", function () {
        sfx("click");
        resetSwarm();
      });
    }

    if (gateBtn && nodeGate) {
      gateBtn.addEventListener("click", function () {
        nodeGate.setAttribute("data-st", "merged");
        stGate.textContent = "LOCAL MERGE APPLIED";
        stGate2.textContent = "not pushed · parser dropped";
        setEdge(edgeMainOut, "ok");
        if (statusEl) statusEl.textContent = "MERGED LOCALLY · ZERO REMOTE PUSH";
        gateBtn.disabled = true;
        gateBtn.textContent = "MERGED LOCALLY";
        sfx("pass");
      });
    }

    // Atomic recode undo / redo scrubber
    var undoBtn = doc.getElementById("btn-undo");
    var redoBtn = doc.getElementById("btn-redo");
    var diffBox = doc.getElementById("undo-diff");
    var testBadge = doc.getElementById("undo-test-badge");
    var codeEl = doc.getElementById("undo-code");

    function renderDiff(rev) {
      if (!diffBox || !codeEl || !testBadge) return;
      diffBox.setAttribute("data-rev", rev);
      codeEl.textContent = "";
      if (rev === "patched") {
        testBadge.textContent = "3/3 TESTS PASS";
        var del = doc.createElement("span");
        del.className = "d-del";
        del.textContent = "- const list = (this.hits.get(key) ?? []).filter((ts) => ts >= cutoff);\n";
        var add = doc.createElement("span");
        add.className = "d-add";
        add.textContent = "+ const list = (this.hits.get(key) ?? []).filter((ts) => ts > cutoff);";
        codeEl.appendChild(del);
        codeEl.appendChild(add);
        if (undoBtn) undoBtn.disabled = false;
        if (redoBtn) redoBtn.disabled = true;
      } else {
        testBadge.textContent = "1/3 PASS · 2 FAIL (REVERTED)";
        var orig = doc.createElement("span");
        orig.textContent = "  const list = (this.hits.get(key) ?? []).filter((ts) => ts >= cutoff); // restored baseline";
        codeEl.appendChild(orig);
        if (undoBtn) undoBtn.disabled = true;
        if (redoBtn) redoBtn.disabled = false;
      }
    }

    if (undoBtn) {
      undoBtn.addEventListener("click", function () {
        sfx("warn");
        renderDiff("undone");
      });
    }
    if (redoBtn) {
      redoBtn.addEventListener("click", function () {
        sfx("pass");
        renderDiff("patched");
      });
    }
  }

  function bindReceiptAndHud() {
    var rawBtn = doc.getElementById("toggle-raw-receipt");
    var rawPre = doc.getElementById("raw-receipt-json");
    if (rawBtn && rawPre) {
      rawBtn.addEventListener("click", function () {
        var open = rawPre.classList.contains("hidden");
        rawPre.classList.toggle("hidden", !open);
        rawBtn.setAttribute("aria-expanded", open ? "true" : "false");
        rawBtn.textContent = open ? "[COLLAPSE RAW JSON RECEIPT]" : "[EXPAND RAW JSON RECEIPT]";
        sfx("click");
      });
    }

    var hud = doc.getElementById("shortcut-hud");
    var openHelp = doc.getElementById("toggle-help");
    var closeHelp = doc.getElementById("close-help");

    function setHud(show) {
      if (!hud) return;
      hud.classList.toggle("hidden", !show);
      if (openHelp) openHelp.setAttribute("aria-expanded", show ? "true" : "false");
    }

    if (openHelp) {
      openHelp.addEventListener("click", function () {
        sfx("click");
        setHud(hud && hud.classList.contains("hidden"));
      });
    }
    if (closeHelp) {
      closeHelp.addEventListener("click", function () {
        sfx("click");
        setHud(false);
      });
    }
    if (hud) {
      hud.addEventListener("click", function (ev) {
        if (ev.target === hud) setHud(false);
      });
    }

    doc.addEventListener("keydown", function (ev) {
      var tag = ev.target && ev.target.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || ev.metaKey || ev.ctrlKey || ev.altKey) return;
      if (ev.key === "Escape") {
        setHud(false);
      } else if (ev.key === "?") {
        ev.preventDefault();
        setHud(hud && hud.classList.contains("hidden"));
      } else if (ev.key >= "1" && ev.key <= "6") {
        if (win.__recodeRig) win.__recodeRig.fireIndex(parseInt(ev.key, 10) - 1);
      } else if (ev.key === "o" || ev.key === "O") {
        if (win.__recodeRig) win.__recodeRig.toggleOs();
      } else if (ev.key === "c" || ev.key === "C") {
        var crt = doc.getElementById("toggle-crt");
        if (crt) crt.click();
      } else if (ev.key === "m" || ev.key === "M") {
        var sfxBtn = doc.getElementById("toggle-sfx");
        if (sfxBtn) sfxBtn.click();
      }
    });
  }

  function init() {
    bindSpendLeash();
    bindSwarmAndUndo();
    bindReceiptAndHud();
  }

  if (doc.readyState === "loading") {
    doc.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})(window);
