"use strict";
// Flow dispatch chart for the Swarms Graph tab (ui/swarms-flow.js). swarms.js loads this file the
// first time the Graph tab draws the Flow view, and calls RecodeSwarmsFlow.draw on every frame.

(() => {
  // Pure helper for the Flow dispatch chart: one lane per member, with the post index at which each
  // lane changes state. `first` is the post index where the member first appears (-1 = from the start).
  function buildFlowTracks(swarm) {
    const members = Array.isArray(swarm?.members) ? swarm.members.filter((m) => m.state !== "killed") : [];
    const posts = Array.isArray(swarm?.posts) ? swarm.posts : [];
    const rows = new Map();
    for (const m of members) rows.set(m.name, { member: m, first: null, changes: [] });
    const touch = (name, i, state) => {
      const row = rows.get(name);
      if (!row) return;
      if (row.first === null) row.first = i;
      const last = row.changes[row.changes.length - 1];
      if (!last || last.state !== state) row.changes.push({ i, state });
    };
    touch("coordinator", -1, "working");
    posts.forEach((p, i) => {
      if (p.kind === "done") touch(p.author, i, "done");
      else if (p.kind !== "system") touch(p.author, i, "working");
      for (const target of p.mentions || []) {
        if (target === "all" || target === p.author) continue;
        const row = rows.get(target);
        if (row && (p.kind === "brief" || row.first === null)) touch(target, i, "working");
      }
    });
    const ordered = Array.from(rows.values());
    const rank = (r) => (r.member.name === "coordinator" ? -2 : r.first === null ? Infinity : r.first);
    return ordered
      .map((r, k) => [r, k])
      .sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1])
      .map(([r]) => r);
  }

  function formatElapsed(ms) {
    const t = Math.max(0, Math.round((Number(ms) || 0) / 1000));
    return `+${Math.floor(t / 60)}:${String(t % 60).padStart(2, "0")}`;
  }

  let fontCache = null;
  function canvasFonts(stage) {
    if (!fontCache) {
      const cs = getComputedStyle(stage || document.body);
      const pick = (name, fallback) => (cs.getPropertyValue(name) || "").replace(/\s+/g, " ").trim() || fallback;
      fontCache = {
        mono: pick("--font-mono", "ui-monospace, Menlo, monospace"),
        ui: pick("--font-ui", "system-ui, sans-serif"),
      };
    }
    return fontCache;
  }

  const FLOW_INK = "226, 232, 240";
  const FLOW_MSG = "#38bdf8";
  const FLOW_DONE = "#34d399";
  const FLOW_WAIT = "#fbbf24";

  // Flow = dispatch chart. One lane per member, posts left to right in order, hand-offs drop from the
  // author's lane to the lanes they mention. Everything right of the playhead is ghosted, not hidden.
  // env: { s (the Swarms panel state), stage (the canvas's parent), avatarPalette, reconstructGraphAtStep }
  function draw(ctx, w, h, swarm, env) {
    const { s, avatarPalette, reconstructGraphAtStep } = env;
    const F = canvasFonts(env.stage);
    const snap = reconstructGraphAtStep(swarm, s.timelineStep);
    const allRows = buildFlowTracks(swarm);
    const posts = swarm.posts || [];
    const n = posts.length;
    const compact = w < 560;

    // ---- layout -----------------------------------------------------------
    ctx.font = `500 11.5px ${F.mono}`;
    let nameW = 0;
    for (const r of allRows) nameW = Math.max(nameW, ctx.measureText(r.member.name).width);
    const gutL = compact ? Math.min(118, nameW + 34) : Math.min(210, Math.max(132, nameW + 48));
    const gutR = compact ? 18 : 88;
    const axisY = 27;
    const top = 42;
    const bottom = h - 14;
    const avail = Math.max(13, bottom - top);
    const maxRows = Math.max(1, Math.floor(avail / 13));
    let rows = allRows;
    let hiddenRows = 0;
    if (rows.length > maxRows) {
      hiddenRows = rows.length - Math.max(1, maxRows - 1);
      rows = rows.slice(0, Math.max(1, maxRows - 1));
    }
    const rowH = Math.max(13, Math.min(62, avail / Math.max(1, rows.length + (hiddenRows ? 1 : 0))));
    const yOf = new Map();
    rows.forEach((r, k) => yOf.set(r.member.name, top + rowH * (k + 0.5)));

    const gx0 = gutL;
    const gx1 = w - gutR;
    const px0 = gx0 + 28;
    const px1 = Math.max(px0 + 40, gx1 - 50);
    const t0 = n ? posts[0].created_at_ms : 0;
    const span = n > 1 ? posts[n - 1].created_at_ms - t0 : 0;
    // Half order, half real time: bursts stay readable, long gaps still look long.
    const xs = posts.map((p, i) => {
      const ord = n > 1 ? i / (n - 1) : 0;
      const tt = span > 0 ? (p.created_at_ms - t0) / span : ord;
      return px0 + (px1 - px0) * (0.5 * ord + 0.5 * tt);
    });
    const startX = gx0 + 8;
    const tailX = n ? xs[n - 1] + 12 : startX;
    const xAt = (i) => (i < 0 ? startX : xs[i]);

    const headTarget = snap.isLive ? gx1 : snap.cursor > 0 ? xs[snap.cursor - 1] + 12 : startX;
    if (s.playing && Number.isFinite(s.flowHeadX)) s.flowHeadX += (headTarget - s.flowHeadX) * 0.3;
    else s.flowHeadX = headTarget;
    const headX = s.flowHeadX;

    const hovered = s.hoveredNode && yOf.has(s.hoveredNode) ? s.hoveredNode : null;
    const hoverPost = s.hoveredPost !== null && posts[s.hoveredPost] ? posts[s.hoveredPost] : null;
    const rowDim = (name) => (hovered && hovered !== name ? 0.38 : 1);

    const hits = { posts: [], rows: [], gutterX: gx0 };
    rows.forEach((r, k) => hits.rows.push({ name: r.member.name, y0: top + rowH * k, y1: top + rowH * (k + 1) }));

    // ---- chrome: header, axis, lanes, names --------------------------------
    ctx.save();
    ctx.textBaseline = "middle";
    const caps = (text, x, y, align) => {
      ctx.font = `600 9px ${F.mono}`;
      ctx.fillStyle = `rgba(${FLOW_INK}, 0.36)`;
      ctx.textAlign = align;
      if ("letterSpacing" in ctx) ctx.letterSpacing = "1.2px";
      ctx.fillText(text, x, y);
      if ("letterSpacing" in ctx) ctx.letterSpacing = "0px";
    };
    caps(`${rows.length + hiddenRows} MEMBERS`, 16, 15, "left");
    if (!compact) caps("STATE", gx1 + 14, 15, "left");

    if (hovered) {
      const y = yOf.get(hovered);
      ctx.fillStyle = "rgba(255, 255, 255, 0.035)";
      ctx.fillRect(0, y - rowH / 2, w, rowH);
    }

    ctx.lineWidth = 1;
    ctx.strokeStyle = "rgba(255, 255, 255, 0.08)";
    ctx.beginPath();
    ctx.moveTo(gx0 + 0.5, axisY);
    ctx.lineTo(gx0 + 0.5, bottom);
    ctx.moveTo(gx1 + 0.5, axisY);
    ctx.lineTo(gx1 + 0.5, bottom);
    ctx.moveTo(gx0, axisY + 0.5);
    ctx.lineTo(gx1, axisY + 0.5);
    ctx.stroke();

    // time ticks sit on real posts, so every label is a true elapsed time
    ctx.font = `500 9.5px ${F.mono}`;
    ctx.textAlign = "center";
    let lastLabelRight = -Infinity;
    const nowLabelW = ctx.measureText("now").width;
    for (let i = 0; i < n; i += 1) {
      const x = Math.round(xs[i]) + 0.5;
      ctx.strokeStyle = "rgba(255, 255, 255, 0.035)";
      ctx.beginPath();
      ctx.moveTo(x, axisY + 5);
      ctx.lineTo(x, bottom);
      ctx.stroke();
      ctx.strokeStyle = `rgba(${FLOW_INK}, 0.34)`;
      ctx.beginPath();
      ctx.moveTo(x, axisY - 3);
      ctx.lineTo(x, axisY + 1);
      ctx.stroke();
      const label = formatElapsed(posts[i].created_at_ms - t0);
      const lw = ctx.measureText(label).width;
      if (x - lw / 2 > lastLabelRight + 10 && x + lw / 2 < gx1 - nowLabelW - 10) {
        ctx.fillStyle = `rgba(${FLOW_INK}, ${i < snap.cursor ? 0.55 : 0.28})`;
        ctx.fillText(label, x, 15);
        lastLabelRight = x + lw / 2;
      }
    }
    ctx.textAlign = "right";
    ctx.fillStyle = snap.isLive ? FLOW_WAIT : `rgba(${FLOW_INK}, 0.28)`;
    ctx.fillText("now", gx1 - 2, 15);

    for (const r of rows) {
      const name = r.member.name;
      const y = Math.round(yOf.get(name)) + 0.5;
      const [accent] = avatarPalette(r.member);
      ctx.globalAlpha = rowDim(name);
      ctx.strokeStyle = "rgba(255, 255, 255, 0.04)";
      ctx.beginPath();
      ctx.moveTo(gx0, y);
      ctx.lineTo(gx1, y);
      ctx.stroke();

      const barH = Math.max(7, Math.min(22, rowH * 0.42));
      ctx.fillStyle = accent;
      ctx.fillRect(14, y - barH / 2, 2, barH);

      const showRole = rowH >= 36 && !compact && r.member.role;
      ctx.textAlign = "left";
      ctx.font = `${hovered === name ? 600 : 500} ${rowH < 18 ? 10 : 11.5}px ${F.mono}`;
      ctx.fillStyle = `rgba(${FLOW_INK}, 0.94)`;
      let label = name;
      const maxNameW = gx0 - 34;
      if (ctx.measureText(label).width > maxNameW) {
        while (label.length > 2 && ctx.measureText(`${label}…`).width > maxNameW) label = label.slice(0, -1);
        label = `${label}…`;
      }
      ctx.fillText(label, 24, showRole ? y - 7 : y);
      if (showRole) {
        ctx.font = `400 10px ${F.ui}`;
        ctx.fillStyle = "rgba(148, 163, 184, 0.72)";
        let role = String(r.member.role);
        while (role.length > 3 && ctx.measureText(role).width > maxNameW) role = `${role.slice(0, -2)}…`;
        ctx.fillText(role, 24, y + 8);
      }
    }
    ctx.globalAlpha = 1;
    if (hiddenRows) {
      ctx.font = `500 10px ${F.mono}`;
      ctx.fillStyle = `rgba(${FLOW_INK}, 0.45)`;
      ctx.textAlign = "left";
      ctx.fillText(`+${hiddenRows} more — expand graph`, 24, top + rowH * (rows.length + 0.5));
    }
    ctx.restore();

    // ---- content: lanes, hand-offs, post marks ------------------------------
    const cubic = (t, a, b, c, d) => {
      const it = 1 - t;
      return it * it * it * a + 3 * it * it * t * b + 3 * it * t * t * c + t * t * t * d;
    };
    const latestIdx = snap.cursor - 1;
    const edgeBase = Math.max(0.3, Math.min(0.62, 0.72 - n / 160));

    const drawContent = (base, ghost) => {
      const A = (a) => { ctx.globalAlpha = Math.max(0, Math.min(1, base * a)); };
      ctx.save();
      ctx.lineCap = "butt";

      // lanes
      for (const r of rows) {
        const name = r.member.name;
        const y = Math.round(yOf.get(name)) + 0.5;
        const live = r.member.state === "done" ? "done" : r.member.state === "working" ? "working" : "idle";
        const pts = r.changes.map((c) => ({ x: xAt(c.i), state: c.state }));
        const last = pts[pts.length - 1];
        if (!last) pts.push({ x: tailX, state: live });
        else if (last.state !== live) pts.push({ x: Math.max(tailX, last.x), state: live });
        for (let k = 0; k < pts.length; k += 1) {
          const xa = pts[k].x;
          const xb = k + 1 < pts.length ? pts[k + 1].x : gx1;
          if (xb - xa < 0.5) continue;
          ctx.beginPath();
          ctx.moveTo(xa, y);
          ctx.lineTo(xb, y);
          if (pts[k].state === "working") {
            ctx.setLineDash([]);
            ctx.lineWidth = hovered === name ? 2.2 : 1.6;
            ctx.strokeStyle = `rgba(${FLOW_INK}, 0.72)`;
          } else if (pts[k].state === "done") {
            ctx.setLineDash([]);
            ctx.lineWidth = 1;
            ctx.strokeStyle = "rgba(52, 211, 153, 0.34)";
          } else {
            ctx.setLineDash([2, 5]);
            ctx.lineWidth = 1;
            ctx.strokeStyle = `rgba(${FLOW_INK}, 0.26)`;
          }
          A(rowDim(name));
          ctx.stroke();
        }
      }
      ctx.setLineDash([]);

      // hand-offs
      for (let i = 0; i < n; i += 1) {
        const p = posts[i];
        const y1 = yOf.get(p.author);
        if (y1 === undefined) continue;
        const waiting = new Set(p.waiting_on || []);
        const isLatest = !ghost && i === latestIdx;
        const isHover = hoverPost === p;
        for (const target of p.mentions || []) {
          if (target === "all" || target === p.author) continue;
          const y2 = yOf.get(target);
          if (y2 === undefined) continue;
          const dir = y2 > y1 ? 1 : -1;
          const xa = xs[i];
          const xb = xs[i] + 9;
          const ya = y1 + dir * 6;
          const yb = y2 - dir * 6;
          const ym = (ya + yb) / 2;
          const color = waiting.has(target) ? FLOW_WAIT : p.kind === "done" ? FLOW_DONE : FLOW_MSG;
          const touches = !hovered || hovered === p.author || hovered === target;
          const strong = isLatest || isHover;
          A((strong ? 1 : edgeBase) * (touches ? 1 : 0.3));
          ctx.strokeStyle = color;
          ctx.fillStyle = color;
          ctx.lineWidth = strong ? 1.8 : 1.2;
          ctx.setLineDash(waiting.has(target) ? [4, 4] : []);
          if (strong) { ctx.shadowColor = color; ctx.shadowBlur = 8; }
          ctx.beginPath();
          ctx.moveTo(xa, ya);
          ctx.bezierCurveTo(xa, ym, xb, ym, xb, yb);
          ctx.stroke();
          ctx.setLineDash([]);
          ctx.beginPath();
          ctx.moveTo(xb, yb + dir * 4.5);
          ctx.lineTo(xb - 3.4, yb - dir * 1.5);
          ctx.lineTo(xb + 3.4, yb - dir * 1.5);
          ctx.closePath();
          ctx.fill();
          if (isLatest) {
            const t = s.particleClock % 1;
            ctx.beginPath();
            ctx.arc(cubic(t, xa, xa, xb, xb), cubic(t, ya, ym, ym, yb), 2.8, 0, Math.PI * 2);
            ctx.fillStyle = "#ffffff";
            ctx.fill();
          }
          ctx.shadowBlur = 0;
        }
      }

      // post marks
      const lastSeqX = new Map();
      for (let i = 0; i < n; i += 1) {
        const p = posts[i];
        const y = yOf.get(p.author);
        if (y === undefined) continue;
        const member = rows.find((r) => r.member.name === p.author)?.member;
        const [accent] = avatarPalette(member);
        const x = xs[i];
        const big = (!ghost && i === latestIdx) || hoverPost === p;
        const k = big ? 1.35 : 1;
        if (!ghost) hits.posts.push({ x, y, i });
        A(rowDim(p.author));
        // knock the lane out behind the mark so the shape reads
        ctx.fillStyle = "#090d14";
        ctx.fillRect(x - 6 * k, y - 2, 12 * k, 4);
        ctx.lineWidth = 1.6;
        if (big) { ctx.shadowColor = p.kind === "done" ? FLOW_DONE : accent; ctx.shadowBlur = 10; }
        if (p.kind === "done") {
          ctx.fillStyle = FLOW_DONE;
          ctx.fillRect(x - 4 * k, y - 4 * k, 8 * k, 8 * k);
        } else if (p.kind === "brief") {
          ctx.strokeStyle = accent;
          ctx.beginPath();
          ctx.moveTo(x, y - 5 * k);
          ctx.lineTo(x + 5 * k, y);
          ctx.lineTo(x, y + 5 * k);
          ctx.lineTo(x - 5 * k, y);
          ctx.closePath();
          ctx.stroke();
        } else if (p.kind === "post") {
          ctx.fillStyle = accent;
          ctx.beginPath();
          ctx.arc(x, y, 3.8 * k, 0, Math.PI * 2);
          ctx.fill();
        } else {
          ctx.strokeStyle = p.kind === "system" ? `rgba(${FLOW_INK}, 0.5)` : accent;
          ctx.beginPath();
          ctx.moveTo(x, y - 5 * k);
          ctx.lineTo(x, y + 5 * k);
          ctx.stroke();
        }
        ctx.shadowBlur = 0;

        if (rowH >= 26 && x - (lastSeqX.get(p.author) ?? -Infinity) >= 18) {
          const hasDown = (p.mentions || []).some((t) => t !== "all" && t !== p.author && (yOf.get(t) ?? -1) > y);
          const hasUp = (p.mentions || []).some((t) => t !== "all" && t !== p.author && yOf.has(t) && yOf.get(t) < y);
          const above = !hasUp || hasDown;
          ctx.font = `500 9px ${F.mono}`;
          ctx.textAlign = above ? "center" : "right";
          ctx.textBaseline = "middle";
          ctx.fillStyle = `rgba(${FLOW_INK}, ${big ? 0.95 : 0.46})`;
          const label = String(p.seq).padStart(2, "0");
          if (above && !hasUp) ctx.fillText(label, x, y - 13);
          else if (!hasDown) ctx.fillText(label, x, y + 14);
          else ctx.fillText(label, x - 8, y - 11);
          lastSeqX.set(p.author, x);
        }
      }
      ctx.restore();
    };

    if (headX < gx1 - 0.5) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(headX, 0, w - headX, h);
      ctx.clip();
      drawContent(0.2, true);
      ctx.restore();
    }
    ctx.save();
    ctx.beginPath();
    ctx.rect(0, 0, Math.min(headX, gx1) + 0.5, h);
    ctx.clip();
    drawContent(1, false);
    ctx.restore();
    s.flowHits = hits;

    // ---- playhead + current state -------------------------------------------
    ctx.save();
    if (!snap.isLive) {
      const x = Math.round(headX) + 0.5;
      ctx.strokeStyle = `rgba(${FLOW_INK}, 0.5)`;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(x, axisY - 6);
      ctx.lineTo(x, bottom);
      ctx.stroke();
      ctx.fillStyle = `rgba(${FLOW_INK}, 0.9)`;
      ctx.beginPath();
      ctx.moveTo(x - 4, axisY - 9);
      ctx.lineTo(x + 4, axisY - 9);
      ctx.lineTo(x, axisY - 3);
      ctx.closePath();
      ctx.fill();
    }
    const pulse = 0.5 + 0.5 * Math.sin(s.particleClock * 2.2);
    for (const r of rows) {
      const name = r.member.name;
      const y = Math.round(yOf.get(name)) + 0.5;
      const raw = snap.states.get(name) || r.member.state;
      const started = r.first !== null && (r.first < 0 || r.first < snap.cursor);
      const st = raw === "done" ? "done" : raw === "working" && (snap.isLive || started) ? "working" : raw === "stopped" ? "stopped" : "idle";
      const color = st === "working" ? FLOW_WAIT : st === "done" ? FLOW_DONE : st === "stopped" ? "#fb7185" : `rgba(${FLOW_INK}, 0.42)`;
      ctx.globalAlpha = rowDim(name);
      ctx.fillStyle = "#090d14";
      ctx.beginPath();
      ctx.arc(headX, y, 6, 0, Math.PI * 2);
      ctx.fill();
      ctx.strokeStyle = color;
      ctx.fillStyle = color;
      ctx.lineWidth = 1.6;
      if (st === "done") {
        ctx.fillRect(headX - 3.5, y - 3.5, 7, 7);
      } else if (st === "working") {
        ctx.beginPath();
        ctx.arc(headX, y, 2.6, 0, Math.PI * 2);
        ctx.fill();
        ctx.globalAlpha = rowDim(name) * (0.25 + 0.55 * pulse);
        ctx.beginPath();
        ctx.arc(headX, y, 5 + 2.5 * pulse, 0, Math.PI * 2);
        ctx.stroke();
        ctx.globalAlpha = rowDim(name);
      } else {
        ctx.beginPath();
        ctx.arc(headX, y, 3, 0, Math.PI * 2);
        ctx.stroke();
      }
      if (!compact) {
        ctx.font = `500 10.5px ${F.mono}`;
        ctx.textAlign = "left";
        ctx.textBaseline = "middle";
        ctx.fillText(st, gx1 + 14, y);
      }
    }
    ctx.restore();

    if (n === 0) {
      ctx.save();
      ctx.font = `500 11px ${F.mono}`;
      ctx.fillStyle = `rgba(${FLOW_INK}, 0.4)`;
      ctx.textAlign = "center";
      ctx.fillText("no posts yet", (gx0 + gx1) / 2, bottom - 6);
      ctx.restore();
    }

    // keep name → position in sync so Mentions mode animates out of the lane labels
    for (const r of rows) s.nodePositions.set(r.member.name, { x: 24, y: yOf.get(r.member.name) });
  }

  const api = { buildFlowTracks, formatElapsed, draw };
  if (typeof window === "undefined") {
    if (typeof module !== "undefined" && module.exports) module.exports = api;
    return;
  }
  globalThis.RecodeSwarmsFlow = api;
})();
