"use strict";
// Multi-agent Swarm panel (ui/swarms.js): Overview, Board, Members, and live Flow/Mentions Graph.
// All DOM nodes are built via safe createElement/textContent primitives (no raw HTML injection).

(() => {
  const SVG_NS = "http://www.w3.org/2000/svg";
  const POLL_RUNNING_MS = 1200;
  const POLL_IDLE_MS = 4500;

  const AVATAR_PALETTES = [
    ["#10b981", "#064e3b", "#6ee7b7"],
    ["#38bdf8", "#0c4a6e", "#bae6fd"],
    ["#a78bfa", "#3b0764", "#ddd6fe"],
    ["#f472b6", "#500724", "#fbcfe8"],
    ["#fbbf24", "#451a03", "#fde68a"],
    ["#fb7185", "#4c0519", "#fecdd3"],
    ["#2dd4bf", "#134e4a", "#99f6e4"],
    ["#818cf8", "#1e1b4b", "#c7d2fe"],
    ["#34d399", "#065f46", "#a7f3d0"],
    ["#f97316", "#431407", "#fed7aa"],
    ["#22d3ee", "#164e63", "#a5f3fc"],
    ["#c084fc", "#3b0764", "#e9d5ff"],
  ];

  const PROVIDER_TAG_LABELS = {
    anthropic: "Claude",
    "claude-agent": "Claude plan",
    gemini: "Gemini",
    "gemini-agent": "Gemini plan",
    openai: "OpenAI",
    chatgpt: "ChatGPT", deepseek: "DeepSeek",
    openrouter: "OpenRouter",
    local: "Local",
  };

  function encodeProviderModel(provider, model) {
    const cleanModel = String(model || "").trim();
    const cleanProvider = String(provider || "").trim();
    return cleanProvider ? `${cleanProvider}::${cleanModel}` : cleanModel;
  }

  function parseProviderModel(raw) {
    const str = String(raw || "").trim();
    const idx = str.indexOf("::");
    if (idx === -1) return { provider: null, model: str };
    const provider = str.slice(0, idx).trim() || null;
    const model = str.slice(idx + 2).trim();
    return { provider, model };
  }

  function formatMemberModelBadge(member, hasMixedProviders) {
    const model = String(member?.model || "").trim() || "default";
    const prov = String(member?.provider || "").trim();
    if (hasMixedProviders && prov) {
      return `${PROVIDER_TAG_LABELS[prov] || prov} · ${model}`;
    }
    return model;
  }

  function detectFrontierPair(availableModels) {
    const list = Array.isArray(availableModels) ? availableModels : [];
    const opus =
      list.find((m) => m.provider === "anthropic" && m.model === "claude-opus-5-5") ||
      list.find(
        (m) =>
          m.provider === "claude-agent" &&
          (m.model === "opus" || m.model === "claude-opus-5-5"),
      ) ||
      list.find((m) => String(m.model || "").includes("opus-5-5")) ||
      null;
    const neon =
      list.find((m) => m.provider === "gemini" && m.model === "gemini-4-neon") ||
      list.find((m) => m.provider === "gemini-agent" && m.model === "gemini-4-neon") ||
      list.find((m) => String(m.model || "").includes("gemini-4-neon")) ||
      null;
    return opus && neon ? { opus, neon } : null;
  }

  function formatSwarmModelOption(optDef, multiProvider) {
    const base = optDef.label || optDef.model || "";
    if (!multiProvider || !optDef.provider) return base;
    const shortProv = PROVIDER_TAG_LABELS[optDef.provider] || optDef.provider;
    const lower = base.toLowerCase();
    if (
      lower.includes(optDef.provider.toLowerCase()) ||
      lower.includes(shortProv.toLowerCase())
    ) {
      return base;
    }
    return `${shortProv} · ${base}`;
  }

  function formatDuration(ms) {
    if (!Number.isFinite(ms) || ms < 0) return "0m";
    const totalSecs = Math.floor(ms / 1000);
    const hrs = Math.floor(totalSecs / 3600);
    const mins = Math.floor((totalSecs % 3600) / 60);
    const secs = totalSecs % 60;
    if (hrs > 0) return `${hrs}h ${String(mins).padStart(2, "0")}m`;
    if (mins > 0) return `${mins}m ${String(secs).padStart(2, "0")}s`;
    return `${secs}s`;
  }

  function formatClock(ms) {
    if (!ms) return "";
    return new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  }

  function avatarPalette(member) {
    if (member?.name === "coordinator") return ["#34d399", "#052e23", "#a7f3d0"];
    const seed = Number.isFinite(member?.avatar_seed)
      ? Math.abs(member.avatar_seed) % AVATAR_PALETTES.length
      : 0;
    return AVATAR_PALETTES[seed];
  }

  // Pure timeline reconstruction helper: derives station states & recent active edges at post `cursor` (1..posts.length).
  function reconstructGraphAtStep(swarm, stepCount) {
    const members = Array.isArray(swarm?.members) ? swarm.members : [];
    const allPosts = Array.isArray(swarm?.posts) ? swarm.posts : [];
    const total = allPosts.length;
    const cursor = stepCount === null || stepCount === undefined ? total : Math.max(0, Math.min(total, stepCount));
    const slice = allPosts.slice(0, cursor);
    const isLive = cursor >= total;

    const states = new Map();
    const lastPostSeq = new Map();
    for (const m of members) {
      if (isLive) {
        states.set(m.name, m.state || "waiting");
      } else if (m.name === "coordinator") {
        states.set(m.name, "working");
      } else {
        states.set(m.name, "waiting");
      }
    }

    if (!isLive) {
      for (const p of slice) {
        if (p.author && p.author !== "coordinator") {
          if (p.kind === "done") states.set(p.author, "done");
          else if (p.kind === "post" || p.kind === "status") states.set(p.author, "working");
        }
        if (p.kind === "brief" && Array.isArray(p.mentions)) {
          for (const target of p.mentions) {
            if (target !== "all" && states.has(target)) {
              states.set(target, "working");
            }
          }
        }
        lastPostSeq.set(p.author, p.seq);
      }
    } else {
      for (const p of slice) lastPostSeq.set(p.author, p.seq);
    }

    const latestPost = slice.length > 0 ? slice[slice.length - 1] : null;
    const recentEdges = [];
    if (latestPost) {
      const targets = (latestPost.mentions || []).filter((t) => t !== "all" && t !== latestPost.author);
      const kind = latestPost.kind === "done" ? "done" : "message";
      for (const target of targets) {
        recentEdges.push({ from: latestPost.author, to: target, kind });
      }
      if (targets.length === 0 && latestPost.author !== "coordinator") {
        recentEdges.push({ from: latestPost.author, to: "coordinator", kind });
      }
    }

    const waitingEdges = [];
    for (const p of slice) {
      for (const w of p.waiting_on || []) {
        if (w !== p.author) {
          waitingEdges.push({ from: p.author, to: w, kind: "waiting" });
        }
      }
    }

    return { cursor, total, isLive, states, latestPost, recentEdges, waitingEdges };
  }

  // Pure chord aggregation helper for Mentions graph.
  function aggregateMentions(swarm, stepCount) {
    const members = Array.isArray(swarm?.members) ? swarm.members.filter((m) => m.state !== "killed") : [];
    const allPosts = Array.isArray(swarm?.posts) ? swarm.posts : [];
    const total = allPosts.length;
    const cursor = stepCount === null || stepCount === undefined ? total : Math.max(0, Math.min(total, stepCount));
    const slice = allPosts.slice(0, cursor);

    const postCounts = new Map();
    const pairMap = new Map();
    for (const m of members) postCounts.set(m.name, 0);

    for (const p of slice) {
      postCounts.set(p.author, (postCounts.get(p.author) || 0) + 1);
      const waitingSet = new Set(p.waiting_on || []);
      for (const target of p.mentions || []) {
        if (target === "all" || target === p.author) continue;
        const key = `${p.author}->${target}`;
        const prev = pairMap.get(key) || { from: p.author, to: target, count: 0, waiting: false };
        prev.count += 1;
        if (waitingSet.has(target)) prev.waiting = true;
        pairMap.set(key, prev);
      }
    }

    return {
      members,
      postCounts,
      edges: Array.from(pairMap.values()),
      cursor,
      total,
    };
  }

  if (typeof window === "undefined") {
    if (typeof module !== "undefined" && module.exports) {
      module.exports = {
        formatDuration,
        reconstructGraphAtStep,
        aggregateMentions,
        avatarPalette,
        encodeProviderModel,
        parseProviderModel,
        detectFrontierPair,
      };
    }
    return;
  }

  const s = {
    headers: () => ({}),
    nav: null,
    badge: null,
    panel: null,
    openSplit: () => {},
    showChat: () => {},
    postChatStatus: null,
    list: [],
    activeId: null,
    detail: null,
    availableModels: [],
    tab: "overview", // overview | canvas | board | members | graph
    expandedGroups: new Set(["tasks"]),
    statusCollapsed: false,
    teamFilter: "all",
    spotlightName: "coordinator",
    boardFilter: "all",
    boardSearch: "",
    captureIndex: -1,
    compareCapture: false,
    graphMode: "flow", // flow | mentions
    showTimeline: true,
    timelineStep: null, // null = live
    playing: false,
    playSpeed: 1,
    playTimer: null,
    expandedFullscreen: false,
    hoveredNode: null,
    hoveredPos: null,
    hoveredPost: null,
    flowHits: null,
    flowHeadX: null,
    flowLoad: null, // null | "loading" | "failed"
    nodePositions: new Map(),
    particleClock: 0,
    rafId: null,
    inspectMember: null,
    inspectTab: "transcript",
    inspectDiff: null,
    mergeCheckCmd: "",
    modal: null, // null | 'new-swarm' | 'add-worker' | 'add-capture'
    pollTimer: null,
    busy: false,
    els: {},
  };

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function btn(label, className, onClick) {
    const node = el("button", `button ${className || "quiet"}`, label);
    node.type = "button";
    if (onClick) node.addEventListener("click", onClick);
    return node;
  }

  async function api(method, path, body) {
    const init = { method, credentials: "same-origin", headers: s.headers(body !== undefined) };
    if (body !== undefined) init.body = JSON.stringify(body);
    const res = await fetch(path, init);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw Object.assign(new Error(data.error || `Request failed (${res.status}).`), { code: data.code });
    return data;
  }

  function svgEl(tag, attrs = {}) {
    const node = document.createElementNS(SVG_NS, tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (v !== undefined && v !== null) node.setAttribute(k, String(v));
    }
    return node;
  }

  function createSwarmLogoSvg(size = 18, className = "sw-brand-icon") {
    const svg = svgEl("svg", {
      viewBox: "0 0 24 24",
      width: size,
      height: size,
      class: className,
      fill: "none",
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
      "aria-hidden": "true",
    });

    svg.appendChild(
      svgEl("polygon", {
        points: "12,4.2 15.8,6.4 15.8,10.8 12,13 8.2,10.8 8.2,6.4",
        fill: "#34d399",
        "fill-opacity": "0.24",
        stroke: "#34d399",
        "stroke-width": "1.6",
      }),
    );
    svg.appendChild(
      svgEl("polygon", {
        points: "8.2,10.8 12,13 12,17.4 8.2,19.6 4.4,17.4 4.4,13",
        fill: "#38bdf8",
        "fill-opacity": "0.14",
        stroke: "#38bdf8",
        "stroke-width": "1.5",
      }),
    );
    svg.appendChild(
      svgEl("polygon", {
        points: "15.8,10.8 19.6,13 19.6,17.4 15.8,19.6 12,17.4 12,13",
        fill: "#38bdf8",
        "fill-opacity": "0.14",
        stroke: "#38bdf8",
        "stroke-width": "1.5",
      }),
    );
    svg.appendChild(
      svgEl("circle", {
        cx: "12",
        cy: "13",
        r: "1.55",
        fill: "#f8fafc",
      }),
    );
    return svg;
  }

  function createAvatarSvg(member, size = 34) {
    const wrap = el("div", "sw-avatar-wrap");
    wrap.style.width = `${size}px`;
    wrap.style.height = `${size}px`;
    const [accent, bg, hi] = avatarPalette(member);

    const svg = svgEl("svg", {
      viewBox: "0 0 36 36",
      width: size,
      height: size,
      "aria-hidden": "true",
    });

    // Beveled hexagonal crest shield
    svg.appendChild(
      svgEl("polygon", {
        points: "18,1.8 32,9.9 32,26.1 18,34.2 4,26.1 4,9.9",
        fill: bg,
        stroke: accent,
        "stroke-width": "1.75",
        "stroke-linejoin": "round",
      }),
    );
    svg.appendChild(
      svgEl("polygon", {
        points: "18,4.6 29.5,11.2 29.5,24.8 18,31.4 6.5,24.8 6.5,11.2",
        fill: "none",
        stroke: hi,
        "stroke-opacity": "0.22",
        "stroke-width": "1",
        "stroke-linejoin": "round",
      }),
    );

    const name = String(member?.name || "").toLowerCase();
    const role = String(member?.role || "").toLowerCase();
    const isCoord = name === "coordinator" || role.includes("coordinator");
    const isMonitor = name === "monitor" || role.includes("monitor");

    if (isCoord) {
      svg.appendChild(
        svgEl("path", {
          d: "M11.5 22 L12.5 13.5 L16 17 L18 11 L20 17 L23.5 13.5 L24.5 22 Z",
          fill: accent,
          "fill-opacity": "0.3",
          stroke: hi,
          "stroke-width": "1.55",
          "stroke-linejoin": "round",
        }),
      );
      svg.appendChild(svgEl("circle", { cx: "18", cy: "24.8", r: "1.6", fill: hi }));
    } else if (isMonitor) {
      svg.appendChild(
        svgEl("circle", {
          cx: "18",
          cy: "18",
          r: "6.8",
          fill: accent,
          "fill-opacity": "0.18",
          stroke: hi,
          "stroke-width": "1.45",
        }),
      );
      svg.appendChild(
        svgEl("path", {
          d: "M18 18 L22.8 13.2 M18 11.2 V13.6 M11.2 18 H13.6",
          fill: "none",
          stroke: hi,
          "stroke-width": "1.45",
          "stroke-linecap": "round",
        }),
      );
      svg.appendChild(svgEl("circle", { cx: "18", cy: "18", r: "1.9", fill: hi }));
    } else {
      const kind = Math.abs(Number(member?.avatar_seed) || 1) % 6;
      const glyphs = [
        // 0: Cyber visor helmet
        {
          d: "M11.5 15 C11.5 11.5 24.5 11.5 24.5 15 L25.5 21.5 L21 24.5 H15 L10.5 21.5 Z",
          line: "M13.5 17.5 H22.5",
        },
        // 1: Lightning bolt
        {
          d: "M19.5 9.5 L12.5 19 H17.5 L16.2 26.5 L23.5 16.5 H18.5 Z",
          line: null,
        },
        // 2: Twin command chevrons
        {
          d: "M11.5 15 L18 10 L24.5 15 M11.5 21.5 L18 16.5 L24.5 21.5",
          line: null,
          noFill: true,
        },
        // 3: Hex-core shield
        {
          d: "M18 10 L24.5 13.5 V19.5 C24.5 22.8 18 26 18 26 C18 26 11.5 22.8 11.5 19.5 V13.5 Z",
          line: "M18 15.2 V20.4",
        },
        // 4: Faceted diamond prism
        {
          d: "M18 9.5 L25.5 18 L18 26.5 L10.5 18 Z",
          line: "M18 9.5 V26.5 M10.5 18 H25.5",
        },
        // 5: Orbital wings
        {
          d: "M18 12.2 L25.2 18.5 L21.6 23.2 L18 20.6 L14.4 23.2 L10.8 18.5 Z",
          line: null,
        },
      ];
      const spec = glyphs[kind];
      svg.appendChild(
        svgEl("path", {
          d: spec.d,
          fill: spec.noFill ? "none" : accent,
          "fill-opacity": spec.noFill ? "0" : "0.26",
          stroke: hi,
          "stroke-width": "1.5",
          "stroke-linecap": "round",
          "stroke-linejoin": "round",
        }),
      );
      if (spec.line) {
        svg.appendChild(
          svgEl("path", {
            d: spec.line,
            fill: "none",
            stroke: hi,
            "stroke-width": "1.4",
            "stroke-linecap": "round",
          }),
        );
      }
    }

    wrap.appendChild(svg);

    if (member?.state) {
      const dot = el("span", `sw-avatar-dot is-${member.state}`);
      wrap.appendChild(dot);
    }
    return wrap;
  }

  function renderRichBody(parent, text) {
    const lines = String(text || "").split("\n");
    let i = 0;
    while (i < lines.length) {
      if (/^\s*```/.test(lines[i])) {
        const block = [];
        i++;
        while (i < lines.length && !/^\s*```/.test(lines[i])) {
          block.push(lines[i]);
          i++;
        }
        if (i < lines.length) i++;
        const pre = el("pre", "");
        pre.textContent = block.join("\n");
        parent.appendChild(pre);
        continue;
      }
      const p = el("div", "");
      appendRichInline(p, lines[i]);
      parent.appendChild(p);
      i++;
    }
  }

  function appendRichInline(parent, text) {
    const re = /`([^`\n]+)`|(@[a-z0-9_-]{1,24})|\*\*([^*\n]+)\*\*/g;
    let last = 0;
    let m;
    while ((m = re.exec(text)) !== null) {
      if (m.index > last) parent.appendChild(document.createTextNode(text.slice(last, m.index)));
      if (m[1] !== undefined) {
        const code = el("code", "", m[1]);
        parent.appendChild(code);
      } else if (m[2] !== undefined) {
        const chip = el("span", "sw-mention-token", m[2]);
        parent.appendChild(chip);
      } else if (m[3] !== undefined) {
        const strong = el("strong", "", m[3]);
        parent.appendChild(strong);
      }
      last = re.lastIndex;
    }
    if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
  }

  function isVisible() {
    return Boolean(s.panel && !s.panel.hidden && !document.hidden);
  }

  function updateRailBadge() {
    const activeCount = s.list.reduce((acc, item) => acc + (item.working_count || 0), 0);
    if (s.badge) {
      s.badge.textContent = String(activeCount);
      s.badge.hidden = activeCount === 0;
    }
  }

  function measureTopOffset() {
    if (!s.panel) return;
    const rect = s.panel.getBoundingClientRect();
    if (rect.top > 0) {
      s.panel.style.setProperty("--swarms-top", `${Math.round(rect.top)}px`);
    }
  }

  async function refresh(silent = false) {
    if (s.busy && silent) return;
    s.busy = true;
    try {
      const listData = await api("GET", "/api/swarms");
      s.list = listData.swarms || [];
      if (Array.isArray(listData.available_models)) {
        s.availableModels = listData.available_models;
      }
      if (!s.activeId || !s.list.some((x) => x.id === s.activeId)) {
        s.activeId = listData.active_id || (s.list[0]?.id ?? null);
      }
      if (s.activeId) {
        const detail = await api("GET", `/api/swarms/${encodeURIComponent(s.activeId)}`);
        s.detail = detail;
        if (Array.isArray(detail.available_models)) s.availableModels = detail.available_models;
        if (detail.swarm && typeof s.onSwarmUpdate === "function") {
          s.onSwarmUpdate(detail.swarm, detail.metrics || {});
        }
      } else {
        s.detail = null;
      }
      const prevDigest = s.lastDigest || "";
      const nextDigest = JSON.stringify([s.activeId, s.list.map((x) => [x.id, x.status, x.member_count, x.working_count, x.post_count]), s.detail?.swarm?.status, s.detail?.swarm?.updated_at, s.detail?.swarm?.posts?.length, (s.detail?.swarm?.members || []).map((m) => [m.name, m.state, m.turns])]);
      s.lastDigest = nextDigest;
      updateRailBadge();
      // On the canvas a full redraw would cut a line being drawn, so only its names are updated.
      const calm = silent && s.tab === "canvas" && s.shownStatus === s.detail?.swarm?.status;
      if (calm) globalThis.RecodeJam?.setMembers(s.detail?.swarm);
      else if (isVisible() && (!silent || nextDigest !== prevDigest)) render();
    } catch {
      // Non-fatal in background poll
    } finally {
      s.busy = false;
      schedulePoll();
    }
  }

  function schedulePoll() {
    if (s.pollTimer) {
      clearTimeout(s.pollTimer);
      s.pollTimer = null;
    }
    if (!isVisible()) return;
    const swarm = s.detail?.swarm;
    const running = swarm?.status === "running" || s.list.some((x) => x.working_count > 0);
    s.pollTimer = setTimeout(() => {
      void refresh(true);
    }, running ? POLL_RUNNING_MS : POLL_IDLE_MS);
  }

  async function selectSwarm(id) {
    s.activeId = id;
    s.timelineStep = null;
    s.playing = false;
    s.nodePositions.clear();
    s.captureIndex = -1;
    await refresh(false);
  }

  async function createSwarm({ title, goal, demo, coordinatorProvider, coordinatorModel }) {
    const payload = { title, goal, demo: Boolean(demo) };
    if (coordinatorProvider) payload.coordinator_provider = coordinatorProvider;
    if (coordinatorModel) payload.coordinator_model = coordinatorModel;
    const data = await api("POST", "/api/swarms", payload);
    s.activeId = data.swarm?.id || null;
    s.detail = data;
    s.timelineStep = null;
    s.playing = false;
    s.nodePositions.clear();
    s.modal = null;
    await refresh(false);
    if (data.swarm && typeof s.onSwarmUpdate === "function") {
      s.onSwarmUpdate(data.swarm, data.metrics || {}, true);
    }
    return data;
  }

  async function sendAction(payload) {
    const targetId = s.activeId || "active";
    const data = await api("POST", `/api/swarms/${encodeURIComponent(targetId)}/action`, payload);
    if (data.swarm) {
      s.activeId = data.swarm.id;
      s.detail = {
        swarm: data.swarm,
        metrics: data.metrics || s.detail?.metrics || {},
        available_models: data.available_models || s.availableModels,
      };
      updateRailBadge();
      s.onSwarmUpdate?.(data.swarm, data.metrics || s.detail.metrics || {}, false);
      render();
    } else {
      await refresh(false);
    }
    return data;
  }

  // The server names the work that would be lost with a member's worktree, and the person decides.
  async function endMember(name, mayLose = false) {
    try {
      await sendAction({ action: "kill", name, ...(mayLose && { discard_work: true }) });
    } catch (error) {
      if (mayLose || error.code !== "unsaved_work") throw error;
      if (confirm(`${error.message}\n\nEnd @${name} and lose it?`)) await endMember(name, true);
    }
  }

  function stopPlayback() {
    s.playing = false;
    if (s.playTimer) {
      clearInterval(s.playTimer);
      s.playTimer = null;
    }
  }

  function startPlayback() {
    stopPlayback();
    const total = s.detail?.swarm?.posts?.length || 0;
    if (total === 0) return;
    if (s.timelineStep === null || s.timelineStep >= total) {
      s.timelineStep = 0;
    }
    s.playing = true;
    const interval = s.playSpeed >= 2 ? 450 : 900;
    s.playTimer = setInterval(() => {
      const len = s.detail?.swarm?.posts?.length || 0;
      if (!s.playing || s.timelineStep === null || s.timelineStep >= len) {
        s.timelineStep = null;
        stopPlayback();
        render();
        return;
      }
      s.timelineStep += 1;
      if (s.timelineStep >= len) {
        s.timelineStep = null;
        stopPlayback();
      }
      renderGraphControlsAndTimeline();
    }, interval);
    render();
  }

  function render() {
    if (!s.panel) return;
    measureTopOffset();

    // If Graph canvas is currently mounted and user didn't change tabs/data structure, update smoothly where possible;
    // otherwise rebuild the root container cleanly via safe DOM nodes.
    const wasBoardInputFocused =
      document.activeElement && document.activeElement.id === "sw-board-input";
    const boardDraft = wasBoardInputFocused ? document.activeElement.value : null;

    s.panel.replaceChildren();
    const root = el("div", `sw-root${s.expandedFullscreen ? " is-expanded" : ""}`);
    s.panel.appendChild(root);

    const swarm = s.detail?.swarm || null;
    const metrics = s.detail?.metrics || {};

    // Topbar
    const topbar = el("div", "sw-topbar");
    root.appendChild(topbar);

    const titleRow = el("div", "sw-title-row");
    topbar.appendChild(titleRow);

    const left = el("div", "sw-title-left");
    left.appendChild(createSwarmLogoSvg(18, "sw-brand-icon"));
    titleRow.appendChild(left);

    if (s.list.length > 1) {
      const picker = el("select", "sw-picker-select");
      picker.setAttribute("aria-label", "Select Swarm");
      for (const item of s.list) {
        const opt = el("option", "", `${item.title} (${item.member_count})`);
        opt.value = item.id;
        if (item.id === s.activeId) opt.selected = true;
        picker.appendChild(opt);
      }
      picker.addEventListener("change", () => void selectSwarm(picker.value));
      left.appendChild(picker);
    } else {
      const heading = el("h2", "sw-title-text", swarm ? swarm.title : "Multi-Agent Swarms");
      if (swarm?.title) heading.title = swarm.title;
      left.appendChild(heading);
    }

    const actions = el("div", "sw-actions-row");
    titleRow.appendChild(actions);

    actions.appendChild(
      btn("+ New", "quiet tiny", () => {
        s.modal = "new-swarm";
        render();
      }),
    );

    if (!swarm) {
      actions.appendChild(
        btn("Load Demo", "secondary tiny", () => {
          void createSwarm({ demo: true });
        }),
      );
    } else {
      actions.appendChild(
        btn("+ Worker", "secondary tiny", () => {
          s.modal = "add-worker";
          render();
        }),
      );
      if (swarm.status === "running") {
        actions.appendChild(
          btn("Stop", "quiet tiny", () => {
            void sendAction({ action: "stop" });
          }),
        );
      }
      actions.appendChild(
        btn(s.expandedFullscreen ? "Collapse" : "Expand", "quiet tiny", () => {
          s.expandedFullscreen = !s.expandedFullscreen;
          render();
        }),
      );
    }

    // Subtabs + Live status badge
    if (swarm) {
      const tabsRow = el("div", "sw-tabs-row");
      topbar.appendChild(tabsRow);

      const tabs = el("div", "sw-tabs");
      tabs.setAttribute("role", "tablist");
      tabsRow.appendChild(tabs);

      const activeMembersCount = (swarm.members || []).filter((m) => m.state !== "killed").length;
      const tabDefs = [
        ["overview", "Overview", null],
        ["canvas", "Canvas", null],
        ["board", "Board", (swarm.posts || []).length],
        ["members", "Members", activeMembersCount],
        ["graph", "Graph", null],
      ];
      for (const [key, label, count] of tabDefs) {
        const tabBtn = el("button", `sw-tab${s.tab === key ? " active" : ""}`);
        tabBtn.type = "button";
        tabBtn.setAttribute("role", "tab");
        tabBtn.setAttribute("aria-selected", s.tab === key ? "true" : "false");
        tabBtn.appendChild(document.createTextNode(label));
        if (count !== null) tabBtn.appendChild(el("span", "sw-tab-count", count));
        tabBtn.addEventListener("click", () => {
          s.tab = key;
          render();
        });
        tabs.appendChild(tabBtn);
      }

      const statusText = { running: "Live", done: "Done", stopped: "Paused" }[swarm.status] || "Standing by";
      const liveClass = { running: " is-running", done: " is-done" }[swarm.status] || "";
      const liveBadge = el("span", `sw-live-badge${liveClass}`);
      liveBadge.appendChild(el("span", "sw-live-dot"));
      liveBadge.appendChild(document.createTextNode(statusText));
      tabsRow.appendChild(liveBadge);
    }

    // Body
    const body = el(
      "div",
      `sw-body${s.tab === "graph" && swarm ? " is-graph-tab" : s.tab === "board" && swarm ? " is-board-tab" : ""}`,
    );
    root.appendChild(body);

    if (!swarm) {
      stopAnimation();
      renderEmptyState(body);
    } else if (s.tab === "overview") {
      stopAnimation();
      renderOverview(body, swarm, metrics);
    } else if (s.tab === "canvas") {
      stopAnimation();
      renderCanvas(body, swarm);
    } else if (s.tab === "board") {
      stopAnimation();
      renderBoard(body, swarm, boardDraft);
      if (wasBoardInputFocused) body.querySelector("#sw-board-input")?.focus();
    } else if (s.tab === "members") {
      stopAnimation();
      renderMembers(body, swarm);
    } else if (s.tab === "graph") {
      renderGraph(body, swarm);
    }

    // Slide-over Inspector Drawer
    if (swarm && s.inspectMember) {
      renderInspectDrawer(root, swarm);
    }

    // Modal overlay
    if (s.modal) {
      renderModal(root, swarm);
    }
  }

  function renderEmptyState(body) {
    const card = el("div", "sw-empty");
    const emblem = el("div", "sw-hero-logo");
    emblem.appendChild(createSwarmLogoSvg(46, "sw-hero-svg"));
    card.appendChild(emblem);
    card.appendChild(el("h2", "", "Launch a Multi-Agent Swarm"));
    card.appendChild(
      el(
        "p",
        "",
        "Coordinate parallel specialists with a public @mention board, isolated Git worktrees, live tool activity, visual verification timeline, and an animated Flow & Mentions Graph.",
      ),
    );
    const row = el("div", "sw-empty-actions");
    row.appendChild(
      btn("Start Swarm…", "primary", () => {
        s.modal = "new-swarm";
        render();
      }),
    );
    row.appendChild(
      btn("Load Live Demo Swarm", "secondary", () => {
        void createSwarm({ demo: true });
      }),
    );
    card.appendChild(row);
    body.appendChild(card);
  }

  function renderOverview(body, swarm, metrics) {
    const members = (swarm.members || []).filter((m) => m.state !== "killed");
    const working = members.filter((m) => m.state === "working");
    const waiting = members.filter((m) => m.state === "waiting");

    // 1. Live Status Card
    const statusCard = el("div", "sw-card");
    const statusHead = el("div", "sw-card-head");
    const leftPill = el("div", "sw-status-pill-inline");
    const dot = el("span", "sw-live-dot");
    if (swarm.status === "running") {
      dot.style.background = "#34d399";
      dot.style.boxShadow = "0 0 8px #34d399";
    } else if (swarm.status === "done") {
      dot.style.background = "#10b981";
    }
    leftPill.appendChild(dot);
    leftPill.appendChild(
      document.createTextNode(
        swarm.status === "running"
          ? "Running"
          : swarm.status === "done"
            ? "Completed"
            : swarm.status === "stopped"
              ? "Paused"
              : "Standing by",
      ),
    );
    statusHead.appendChild(leftPill);
    statusHead.appendChild(
      btn(s.statusCollapsed ? "Expand" : "Collapse", "quiet tiny", () => {
        s.statusCollapsed = !s.statusCollapsed;
        render();
      }),
    );
    statusCard.appendChild(statusHead);

    if (!s.statusCollapsed) {
      const repo = el("div", "sw-repo-line");
      repo.appendChild(el("span", "", "Repo:"));
      repo.appendChild(el("code", "", swarm.project || "(workspace)"));
      statusCard.appendChild(repo);

      const actStrip = el("div", "sw-active-strip");
      if (working.length > 0) {
        for (const w of working.slice(0, 4)) {
          const row = el("div", "sw-active-row");
          row.appendChild(el("span", "sw-active-name", `@${w.name}`));
          row.appendChild(
            el("span", "sw-active-cmd", w.current_activity || w.last_summary || "Working…"),
          );
          actStrip.appendChild(row);
        }
      } else {
        const row = el("div", "sw-active-row");
        row.appendChild(
          el(
            "span",
            "sw-active-cmd",
            waiting.length > 0
              ? `${waiting.length} member${waiting.length === 1 ? "" : "s"} standing by for @mentions.`
              : "All assigned slices settled.",
          ),
        );
        actStrip.appendChild(row);
      }
      statusCard.appendChild(actStrip);
    }
    body.appendChild(statusCard);

    // 2. Task Progress Card
    const doneCount = Number.isFinite(metrics.tasks_done) ? metrics.tasks_done : 0;
    const totalCount = Number.isFinite(metrics.tasks_total) ? metrics.tasks_total : 0;
    const openCount = Math.max(0, totalCount - doneCount);
    const pct = totalCount > 0 ? Math.round((doneCount / totalCount) * 100) : swarm.status === "done" ? 100 : 0;

    const progCard = el("div", "sw-card");
    const progMeta = el("div", "sw-progress-meta");
    progMeta.appendChild(el("strong", "", `${doneCount} of ${totalCount} tasks done`));
    progMeta.appendChild(el("span", "sw-post-time", `${openCount} open`));
    progCard.appendChild(progMeta);
    const track = el("div", "sw-progress-track");
    const fill = el("div", "sw-progress-fill");
    fill.style.width = `${pct}%`;
    track.appendChild(fill);
    progCard.appendChild(track);
    body.appendChild(progCard);

    // 3. Visual Capture Timeline (or attach capture link)
    const captures = swarm.captures || [];
    if (captures.length > 0) {
      if (s.captureIndex < 0 || s.captureIndex >= captures.length) {
        s.captureIndex = captures.length - 1;
      }
      const cur = captures[s.captureIndex];
      const latest = captures[captures.length - 1];
      const capCard = el("div", "sw-card");
      const capHead = el("div", "sw-card-head");
      capHead.appendChild(el("span", "sw-post-time", `Captured ${formatClock(cur.created_at_ms)}`));
      const capBtns = el("div", "sw-actions-row");
      if (captures.length > 1) {
        capBtns.appendChild(
          btn(
            s.compareCapture ? "Single view" : "Compare with new",
            s.compareCapture ? "secondary tiny" : "quiet tiny",
            () => {
              s.compareCapture = !s.compareCapture;
              render();
            },
          ),
        );
      }
      capBtns.appendChild(
        btn("+ Capture", "quiet tiny", () => {
          s.modal = "add-capture";
          render();
        }),
      );
      capHead.appendChild(capBtns);
      capCard.appendChild(capHead);

      const stage = el(
        "div",
        `sw-capture-stage${s.compareCapture && captures.length > 1 ? " is-compare" : ""}`,
      );
      const makeFrame = (cap, tagLabel) => {
        const frame = el("div", "sw-capture-frame");
        const img = el("img", "");
        img.src = `/api/swarms/${encodeURIComponent(swarm.id)}/captures/${encodeURIComponent(cap.id)}`;
        img.alt = cap.caption || "Swarm visual frame";
        frame.appendChild(img);
        if (tagLabel) frame.appendChild(el("span", "sw-capture-tag", tagLabel));
        return frame;
      };
      if (s.compareCapture && captures.length > 1 && cur.id !== latest.id) {
        stage.appendChild(makeFrame(cur, cur.run_label || "Selected"));
        stage.appendChild(makeFrame(latest, `${latest.run_label || "Latest"} (New)`));
      } else {
        stage.appendChild(makeFrame(cur, cur.run_label));
      }
      capCard.appendChild(stage);

      capCard.appendChild(el("div", "", cur.caption));
      const ctrl = el("div", "sw-capture-controls");
      ctrl.appendChild(
        el("span", "sw-post-time", `${s.captureIndex + 1} of ${captures.length}`),
      );
      const slider = el("input", "");
      slider.type = "range";
      slider.min = "0";
      slider.max = String(Math.max(0, captures.length - 1));
      slider.value = String(s.captureIndex);
      slider.addEventListener("input", () => {
        s.captureIndex = Number(slider.value) || 0;
        render();
      });
      ctrl.appendChild(slider);
      capCard.appendChild(ctrl);
      body.appendChild(capCard);
    }

    // 4. Threads / Task Groups
    const secHead = el("div", "sw-section-title");
    secHead.appendChild(el("span", "", "Threads"));
    if (captures.length === 0) {
      secHead.appendChild(
        btn("+ Capture", "quiet tiny", () => {
          s.modal = "add-capture";
          render();
        }),
      );
    }
    body.appendChild(secHead);

    for (const grp of swarm.groups || []) {
      const grpDone = (grp.items || []).filter((t) => t.status === "done").length;
      const grpTotal = (grp.items || []).length;
      const isExpanded = s.expandedGroups.has(grp.id);

      const gCard = el("div", "sw-group-card");
      const gHead = el("button", "sw-group-head");
      gHead.type = "button";
      gHead.appendChild(
        el("span", "", `${isExpanded ? "▾" : "▸"} ${grp.title}`),
      );
      const gRight = el("span", "sw-group-right");
      gRight.appendChild(
        el(
          "span",
          `sw-chip ${grpTotal > 0 && grpDone === grpTotal ? "is-mint" : "is-amber"}`,
          grpTotal > 0 && grpDone === grpTotal ? "Done" : working.length > 0 ? "Working" : "Open",
        ),
      );
      gRight.appendChild(el("span", "sw-post-time", `${grpDone}/${grpTotal}`));
      gHead.appendChild(gRight);
      gHead.addEventListener("click", () => {
        if (s.expandedGroups.has(grp.id)) s.expandedGroups.delete(grp.id);
        else s.expandedGroups.add(grp.id);
        render();
      });
      gCard.appendChild(gHead);

      if (isExpanded) {
        const list = el("div", "sw-task-list");
        for (const item of grp.items || []) {
          const row = el("div", `sw-task-row${item.status === "done" ? " is-done" : ""}`);
          const chk = el(
            "button",
            `sw-task-check is-${item.status}`,
            item.status === "done" ? "✓" : item.status === "in_progress" ? "●" : "",
          );
          chk.type = "button";
          chk.title = "Toggle task status";
          chk.addEventListener("click", () => {
            const next =
              item.status === "pending"
                ? "in_progress"
                : item.status === "in_progress"
                  ? "done"
                  : "pending";
            void sendAction({ action: "tasks", task_id: item.id, status: next });
          });
          row.appendChild(chk);
          row.appendChild(el("span", "sw-task-title", item.title));
          if (item.owner) {
            row.appendChild(el("span", "sw-chip", `@${item.owner}`));
          }
          list.appendChild(row);
        }

        const addForm = el("form", "sw-inline-add-task");
        const addInput = el("input", "");
        addInput.type = "text";
        addInput.placeholder = "Add task…";
        const addBtn = el("button", "button quiet tiny", "+");
        addBtn.type = "submit";
        addForm.appendChild(addInput);
        addForm.appendChild(addBtn);
        addForm.addEventListener("submit", (e) => {
          e.preventDefault();
          const title = addInput.value.trim();
          if (!title) return;
          void sendAction({ action: "tasks", group: grp.title, task_title: title, status: "pending" });
        });
        list.appendChild(addForm);
        gCard.appendChild(list);
      }
      body.appendChild(gCard);
    }

    const hasMixedProviders =
      new Set(members.map((m) => m.provider).filter(Boolean)).size > 1;
    body.appendChild(el("div", "sw-section-title", "The Team"));
    const spotMember =
      members.find((m) => m.name === s.spotlightName) || members[0] || null;
    if (spotMember) {
      const spot = el("div", "sw-spotlight");
      spot.appendChild(createAvatarSvg(spotMember, 40));
      const spotBody = el("div", "sw-spotlight-body");
      const spotHead = el("div", "sw-spotlight-head");
      const nameWrap = el("div", "sw-member-name-line");
      nameWrap.appendChild(el("span", "sw-spotlight-name", `@${spotMember.name}`));
      nameWrap.appendChild(el("span", "sw-chip", spotMember.role || "Worker"));
      nameWrap.appendChild(
        el(
          "span",
          spotMember.provider ? "sw-chip is-provider" : "sw-chip",
          formatMemberModelBadge(spotMember, hasMixedProviders || Boolean(spotMember.provider)),
        ),
      );
      spotHead.appendChild(nameWrap);

      const spotBtns = el("div", "sw-actions-row");
      spotBtns.appendChild(
        btn("Inspect", "quiet tiny", () => {
          s.inspectMember = spotMember.name;
          s.inspectTab = "transcript";
          s.inspectDiff = null;
          render();
        }),
      );
      if (spotMember.name !== "coordinator") {
        spotBtns.appendChild(
          btn("@Msg", "quiet tiny", () => {
            s.tab = "board";
            render();
            const inp = s.panel?.querySelector("#sw-board-input");
            if (inp) {
              inp.value = `@${spotMember.name} `;
              inp.focus();
            }
          }),
        );
      }
      spotHead.appendChild(spotBtns);
      spotBody.appendChild(spotHead);
      spotBody.appendChild(
        el(
          "p",
          "sw-spotlight-summary",
          spotMember.current_activity || spotMember.last_summary || spotMember.brief,
        ),
      );
      spot.appendChild(spotBody);
      body.appendChild(spot);
    }

    const strip = el("div", "sw-team-strip");
    const allTile = el(
      "button",
      `sw-team-tile${s.teamFilter === "all" ? " active" : ""}`,
    );
    allTile.type = "button";
    allTile.appendChild(createAvatarSvg({ name: "coordinator", state: working.length > 0 ? "working" : "waiting" }, 30));
    allTile.appendChild(el("span", "sw-team-tile-name", "All"));
    allTile.addEventListener("click", () => {
      s.teamFilter = "all";
      s.spotlightName = "coordinator";
      render();
    });
    strip.appendChild(allTile);

    for (const m of members) {
      const tile = el(
        "button",
        `sw-team-tile${s.teamFilter === m.name ? " active" : ""}`,
      );
      tile.type = "button";
      tile.title = `${m.name} (${m.role}) — ${m.state}`;
      tile.appendChild(createAvatarSvg(m, 30));
      tile.appendChild(el("span", "sw-team-tile-name", m.name));
      tile.addEventListener("click", () => {
        s.teamFilter = m.name;
        s.spotlightName = m.name;
        render();
      });
      strip.appendChild(tile);
    }
    body.appendChild(strip);
  }

  function renderBoard(body, swarm, preservedDraft) {
    const members = (swarm.members || []).filter((m) => m.state !== "killed");

    // Filters
    const bar = el("div", "sw-board-filters");
    const chips = el("div", "sw-board-filter-chips");
    const addFilter = (key, label) => {
      const f = el("button", `sw-filter-pill${s.boardFilter === key ? " active" : ""}`, label);
      f.type = "button";
      f.addEventListener("click", () => {
        s.boardFilter = key;
        render();
      });
      chips.appendChild(f);
    };
    addFilter("all", "All");
    for (const m of members) addFilter(m.name, `@${m.name}`);
    bar.appendChild(chips);

    const search = el("input", "sw-board-search");
    search.type = "search";
    search.placeholder = "Filter board…";
    search.value = s.boardSearch;
    search.addEventListener("input", () => {
      s.boardSearch = search.value;
      renderBoardPostsOnly(feed, swarm, members);
    });
    bar.appendChild(search);
    body.appendChild(bar);

    const feed = el("div", "sw-board-feed");
    renderBoardPostsOnly(feed, swarm, members);
    body.appendChild(feed);

    // Composer
    const comp = el("form", "sw-board-composer");
    const mBar = el("div", "sw-mention-bar");
    for (const m of members) {
      if (m.name === "coordinator") continue;
      const mb = el("button", "sw-mention-btn", `@${m.name}`);
      mb.type = "button";
      mb.addEventListener("click", () => {
        const prefix = `@${m.name} `;
        if (!textarea.value.includes(`@${m.name}`)) {
          textarea.value = textarea.value ? `${textarea.value} ${prefix}` : prefix;
        }
        textarea.focus();
      });
      mBar.appendChild(mb);
    }
    const allBtn = el("button", "sw-mention-btn", "@all");
    allBtn.type = "button";
    allBtn.addEventListener("click", () => {
      if (!textarea.value.includes("@all")) {
        textarea.value = `@all ${textarea.value}`;
      }
      textarea.focus();
    });
    mBar.appendChild(allBtn);
    comp.appendChild(mBar);

    const row = el("div", "sw-composer-row");
    const textarea = el("textarea", "");
    textarea.id = "sw-board-input";
    textarea.placeholder = "Post to board with @mentions to wake waiting workers (⌘Enter to send)…";
    if (preservedDraft !== null) textarea.value = preservedDraft;
    textarea.addEventListener("keydown", (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        e.preventDefault();
        comp.requestSubmit();
      }
    });
    row.appendChild(textarea);

    const sendBtn = el("button", "button primary tiny", "Post");
    sendBtn.type = "submit";
    row.appendChild(sendBtn);
    comp.appendChild(row);

    comp.addEventListener("submit", (e) => {
      e.preventDefault();
      const text = textarea.value.trim();
      if (!text) return;
      textarea.value = "";
      void sendAction({ action: "post", body: text, author: "coordinator" });
    });

    body.appendChild(comp);
  }

  function renderBoardPostsOnly(feed, swarm, members) {
    feed.replaceChildren();
    const memberMap = new Map(members.map((m) => [m.name, m]));
    const q = s.boardSearch.trim().toLowerCase();
    const posts = (swarm.posts || []).filter((p) => {
      if (
        s.boardFilter !== "all" &&
        p.author !== s.boardFilter &&
        !(p.mentions || []).includes(s.boardFilter)
      ) {
        return false;
      }
      if (q && !p.body.toLowerCase().includes(q) && !p.author.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });

    if (posts.length === 0) {
      feed.appendChild(el("div", "sw-member-summary", "No matching board posts yet."));
      return;
    }

    for (const p of posts) {
      const m = memberMap.get(p.author) || { name: p.author, avatar_seed: 1 };
      const card = el("div", `sw-post${p.kind === "system" ? " is-system" : ""}`);
      card.appendChild(createAvatarSvg(m, 30));

      const content = el("div", "sw-post-content");
      const head = el("div", "sw-post-head");
      const meta = el("div", "sw-post-meta");
      meta.appendChild(el("span", "sw-post-author", `@${p.author}`));
      if (Array.isArray(p.mentions) && p.mentions.length > 0) {
        meta.appendChild(el("span", "sw-post-arrow", "→"));
        for (const target of p.mentions) {
          meta.appendChild(el("span", "sw-mention-token", `@${target}`));
        }
      }
      if (p.kind === "done") meta.appendChild(el("span", "sw-chip is-mint", "DONE"));
      else if (p.kind === "brief") meta.appendChild(el("span", "sw-chip is-violet", "BRIEF"));
      else if (p.kind === "system") meta.appendChild(el("span", "sw-chip", "SYSTEM"));
      head.appendChild(meta);
      head.appendChild(el("span", "sw-post-time", `#${p.seq} · ${formatClock(p.created_at_ms)}`));
      content.appendChild(head);

      const bodyEl = el("div", "sw-post-body");
      renderRichBody(bodyEl, p.body);
      content.appendChild(bodyEl);
      card.appendChild(content);
      feed.appendChild(card);
    }
    feed.scrollTop = feed.scrollHeight;
  }

  function renderMembers(body, swarm) {
    const members = swarm.members || [];
    const groups = [
      ["WORKING", members.filter((m) => m.state === "working")],
      ["STANDING BY", members.filter((m) => m.state === "waiting")],
      ["DONE", members.filter((m) => m.state === "done")],
      ["STOPPED / ENDED", members.filter((m) => m.state === "stopped" || m.state === "killed")],
    ];

    for (const [label, items] of groups) {
      if (items.length === 0) continue;
      body.appendChild(el("div", "sw-member-group-label", `${label} (${items.length})`));

      for (const m of items) {
        const card = el("div", "sw-member-card");
        const top = el("div", "sw-member-top");
        top.appendChild(createAvatarSvg(m, 34));
        const info = el("div", "sw-member-info");
        const nameLine = el("div", "sw-member-name-line");
        nameLine.appendChild(el("strong", "", `@${m.name}`));
        nameLine.appendChild(el("span", "sw-chip", m.role || "Worker"));
        if (m.branch) nameLine.appendChild(el("span", "sw-chip is-mint", m.branch));
        else if (m.workspace !== "inherit") nameLine.appendChild(el("span", "sw-chip", m.workspace));
        const pCount = m.post_count || 0;
        nameLine.appendChild(el("span", "sw-post-time", `${pCount} ${pCount === 1 ? "post" : "posts"}`));
        info.appendChild(nameLine);
        info.appendChild(
          el(
            "p",
            "sw-member-summary",
            [m.access_note, m.current_activity || m.last_summary || m.brief || "(no summary yet)"].filter(Boolean).join(" · "),
          ),
        );
        top.appendChild(info);
        card.appendChild(top);

        const acts = el("div", "sw-member-actions");
        if (s.availableModels.length > 0 && m.state !== "killed") {
          const multiProvider =
            new Set(s.availableModels.map((o) => o.provider).filter(Boolean)).size > 1;
          const sel = el("select", "sw-model-select");
          sel.disabled = m.state === "working" && m.name !== "coordinator";
          sel.setAttribute("aria-label", `Model for ${m.name}`);
          let found = false;
          for (const optDef of s.availableModels) {
            const opt = el("option", "", formatSwarmModelOption(optDef, multiProvider));
            opt.value = encodeProviderModel(optDef.provider, optDef.model);
            const providerMatch =
              !m.provider || !optDef.provider || optDef.provider === m.provider;
            if (optDef.model === m.model && providerMatch && !found) {
              opt.selected = true;
              found = true;
            }
            sel.appendChild(opt);
          }
          if (!found && m.model) {
            const curLabel = formatMemberModelBadge(m, Boolean(m.provider));
            const curOpt = el("option", "", curLabel);
            curOpt.value = encodeProviderModel(m.provider, m.model);
            curOpt.selected = true;
            sel.prepend(curOpt);
          }
          sel.addEventListener("change", () => {
            const parsed = parseProviderModel(sel.value);
            const actionPayload = {
              action: "model",
              name: m.name,
              model: parsed.model,
              reason: "Switched in Members view",
            };
            if (parsed.provider) actionPayload.provider = parsed.provider;
            void sendAction(actionPayload);
          });
          acts.appendChild(sel);
        } else {
          acts.appendChild(
            el(
              "span",
              m.provider ? "sw-chip is-provider" : "sw-chip",
              formatMemberModelBadge(m, Boolean(m.provider)),
            ),
          );
        }

        acts.appendChild(
          btn("Inspect", "quiet tiny", () => {
            s.inspectMember = m.name;
            s.inspectTab = "transcript";
            s.inspectDiff = null;
            render();
          }),
        );
        if (m.name !== "coordinator" && m.state !== "killed") {
          acts.appendChild(
            btn("@Msg", "quiet tiny", () => {
              s.tab = "board";
              render();
              const inp = s.panel?.querySelector("#sw-board-input");
              if (inp) {
                inp.value = `@${m.name} `;
                inp.focus();
              }
            }),
          );
          acts.appendChild(
            btn("Kill", "quiet tiny", () => void endMember(m.name)),
          );
        }
        card.appendChild(acts);
        body.appendChild(card);
      }
    }
  }

  function renderGraph(body, swarm) {
    const posts = swarm.posts || [];
    const spanMs =
      posts.length >= 2
        ? posts[posts.length - 1].created_at_ms - posts[0].created_at_ms
        : Math.max(0, (swarm.updated_at_ms || 0) - (swarm.created_at_ms || 0));

    const bar = el("div", "sw-graph-bar");
    bar.appendChild(el("span", "sw-graph-stats", `${posts.length} posts over ${formatDuration(spanMs)}`));

    const controls = el("div", "sw-graph-controls");
    const seg = el("div", "sw-seg");
    const flowBtn = el("button", s.graphMode === "flow" ? "active" : "", "Flow");
    flowBtn.type = "button";
    flowBtn.addEventListener("click", () => {
      s.graphMode = "flow";
      render();
    });
    const menBtn = el("button", s.graphMode === "mentions" ? "active" : "", "Mentions");
    menBtn.type = "button";
    menBtn.addEventListener("click", () => {
      s.graphMode = "mentions";
      render();
    });
    seg.appendChild(flowBtn);
    seg.appendChild(menBtn);
    controls.appendChild(seg);

    const tlLabel = el("label", "sw-graph-check");
    const tlChk = el("input", "");
    tlChk.type = "checkbox";
    tlChk.checked = s.showTimeline;
    tlChk.addEventListener("change", () => {
      s.showTimeline = tlChk.checked;
      if (!s.showTimeline) {
        stopPlayback();
        s.timelineStep = null;
      }
      render();
    });
    tlLabel.appendChild(tlChk);
    tlLabel.appendChild(document.createTextNode("Show timeline"));
    controls.appendChild(tlLabel);

    controls.appendChild(
      btn(s.expandedFullscreen ? "Done" : "Expand Graph", "quiet tiny", () => {
        s.expandedFullscreen = !s.expandedFullscreen;
        render();
      }),
    );

    bar.appendChild(controls);
    body.appendChild(bar);

    const stage = el("div", "sw-canvas-stage");
    const canvas = el("canvas", "");
    stage.appendChild(canvas);
    const tooltip = el("div", "sw-graph-tooltip");
    tooltip.hidden = true;
    stage.appendChild(tooltip);
    body.appendChild(stage);

    s.els.graphCanvas = canvas;
    s.els.graphStage = stage;
    s.els.graphTooltip = tooltip;

    canvas.addEventListener("mousemove", (e) => {
      const rect = canvas.getBoundingClientRect();
      s.hoveredPos = { x: e.clientX - rect.left, y: e.clientY - rect.top };
      updateCanvasTooltip(swarm);
      redrawGraphIfIdle();
    });
    canvas.addEventListener("mouseleave", () => {
      s.hoveredPos = null;
      s.hoveredNode = null;
      s.hoveredPost = null;
      tooltip.hidden = true;
      redrawGraphIfIdle();
    });
    canvas.addEventListener("click", () => {
      if (s.graphMode === "flow" && s.hoveredPost !== null) {
        // Clicking a post mark scrubs the timeline to it.
        const total = (s.detail?.swarm?.posts || []).length;
        stopPlayback();
        s.timelineStep = s.hoveredPost + 1 >= total ? null : s.hoveredPost + 1;
        if (s.els.timelineBar) renderGraphControlsAndTimeline();
        else redrawGraphIfIdle();
        return;
      }
      if (s.hoveredNode) {
        s.inspectMember = s.hoveredNode;
        s.inspectTab = "transcript";
        s.inspectDiff = null;
        render();
      }
    });


    const legend = el("div", "sw-graph-legend");
    if (s.graphMode === "flow") {
      const items = [
        ["sw-legend-mark is-brief", "Brief"],
        ["sw-legend-mark is-post", "Post"],
        ["sw-legend-mark is-done", "Done"],
        ["sw-legend-line is-msg", "Message"],
        ["sw-legend-line is-done", "Hand-off"],
        ["sw-legend-line is-wait", "Waiting on"],
      ];
      for (const [cls, txt] of items) {
        const li = el("span", "sw-legend-item");
        li.appendChild(el("span", cls));
        li.appendChild(document.createTextNode(txt));
        legend.appendChild(li);
      }
    } else {
      legend.textContent = "Node: posts · Width: volume · Arc: chat · Dashed: waiting on mention";
    }
    body.appendChild(legend);

    if (s.showTimeline) {
      const tl = el("div", "sw-timeline-bar");
      tl.id = "sw-timeline-bar";
      body.appendChild(tl);
      s.els.timelineBar = tl;
      renderGraphControlsAndTimeline();
    } else {
      s.els.timelineBar = null;
    }

    startAnimation();
  }

  function renderGraphControlsAndTimeline() {
    const tl = s.els.timelineBar;
    const swarm = s.detail?.swarm;
    if (!tl || !swarm) return;
    tl.replaceChildren();
    const posts = swarm.posts || [];
    const total = posts.length;
    const cur = s.timelineStep === null ? total : Math.max(0, Math.min(total, s.timelineStep));

    tl.appendChild(
      btn("|◀", "quiet tiny", () => {
        stopPlayback();
        s.timelineStep = total > 0 ? 1 : 0;
        renderGraphControlsAndTimeline();
      }),
    );
    tl.appendChild(
      btn(s.playing ? "⏸" : "▶", "secondary tiny", () => {
        if (s.playing) stopPlayback();
        else startPlayback();
      }),
    );
    tl.appendChild(
      btn("Live ▶|", "quiet tiny", () => {
        stopPlayback();
        s.timelineStep = null;
        renderGraphControlsAndTimeline();
      }),
    );

    const slider = el("input", "");
    slider.type = "range";
    slider.min = "0";
    slider.max = String(total);
    slider.value = String(cur);
    slider.addEventListener("input", () => {
      stopPlayback();
      const val = Number(slider.value);
      s.timelineStep = val >= total ? null : val;
      renderGraphControlsAndTimeline();
    });
    tl.appendChild(slider);

    tl.appendChild(
      btn(`${s.playSpeed}x`, "quiet tiny", () => {
        s.playSpeed = s.playSpeed === 1 ? 2 : 1;
        renderGraphControlsAndTimeline();
      }),
    );

    tl.appendChild(
      el("span", "sw-post-time", s.timelineStep === null ? `LIVE (${total}/${total})` : `${cur}/${total}`),
    );

    const activePost = cur > 0 ? posts[cur - 1] : null;
    const preview = activePost
      ? `#${activePost.seq} @${activePost.author}: ${activePost.body.replace(/\s+/g, " ").slice(0, 96)}`
      : "Initial swarm state (no posts yet)";
    tl.appendChild(el("div", "sw-timeline-caption", preview));
    redrawGraphIfIdle();
  }

  // The rAF loop only runs while a swarm is active; paused swarms need an explicit repaint.
  function redrawGraphIfIdle() {
    const swarm = s.detail?.swarm;
    if (s.rafId === null && s.els.graphCanvas && swarm && s.tab === "graph") drawGraphCanvas(s.els.graphCanvas, swarm);
  }

  function stopAnimation() {
    if (s.rafId !== null) { cancelAnimationFrame(s.rafId); s.rafId = null; }
  }
  function startAnimation() {
    stopAnimation();
    let lastDraw = 0;
    const frame = (now) => {
      const swarm = s.detail?.swarm;
      if (!isVisible() || s.tab !== "graph" || !s.els.graphCanvas || !swarm) { s.rafId = null; return; }
      const active = swarm.status === "running" || s.playing || (swarm.members || []).some((m) => m.state === "working");
      if (!lastDraw || now - lastDraw >= 32) { lastDraw = now || 1; if (active) s.particleClock += 0.05; drawGraphCanvas(s.els.graphCanvas, swarm); }
      s.rafId = active ? requestAnimationFrame(frame) : null;
    };
    s.rafId = requestAnimationFrame(frame);
  }

  function updateCanvasTooltip(swarm) {
    const tooltip = s.els.graphTooltip;
    const canvas = s.els.graphCanvas;
    if (!tooltip || !canvas || !s.hoveredPos) {
      if (tooltip) tooltip.hidden = true;
      return;
    }
    const place = (text) => {
      tooltip.textContent = text;
      tooltip.hidden = false;
      const tw = tooltip.offsetWidth || 220;
      const th = tooltip.offsetHeight || 30;
      tooltip.style.left = `${Math.min(canvas.clientWidth - tw - 8, Math.max(8, s.hoveredPos.x + 14))}px`;
      const above = s.hoveredPos.y - th - 12;
      tooltip.style.top = `${above < 8 ? s.hoveredPos.y + 16 : above}px`;
    };

    if (s.graphMode === "flow") {
      const hits = s.flowHits;
      s.hoveredPost = null;
      s.hoveredNode = null;
      if (!hits) { tooltip.hidden = true; return; }
      let best = 11;
      for (const hit of hits.posts) {
        const d = Math.hypot(s.hoveredPos.x - hit.x, s.hoveredPos.y - hit.y);
        if (d < best) { best = d; s.hoveredPost = hit.i; }
      }
      for (const row of hits.rows) {
        if (s.hoveredPos.y >= row.y0 && s.hoveredPos.y < row.y1) s.hoveredNode = row.name;
      }
      canvas.style.cursor = s.hoveredPost !== null || s.hoveredNode ? "pointer" : "default";
      const posts = swarm.posts || [];
      if (s.hoveredPost !== null && posts[s.hoveredPost]) {
        const p = posts[s.hoveredPost];
        const to = (p.mentions || []).filter((t) => t !== p.author).map((t) => `@${t}`).join(" ");
        const body = String(p.body || "").replace(/\s+/g, " ");
        place(`#${p.seq} @${p.author}${to ? ` → ${to}` : ""} · ${globalThis.RecodeSwarmsFlow.formatElapsed(p.created_at_ms - posts[0].created_at_ms)}\n${body.length > 170 ? `${body.slice(0, 170)}…` : body}`);
        return;
      }
      const member = s.hoveredNode && s.hoveredPos.x < hits.gutterX ? (swarm.members || []).find((m) => m.name === s.hoveredNode) : null;
      if (member) place(`@${member.name} · ${member.role} (${member.state})\nclick to inspect`);
      else tooltip.hidden = true;
      return;
    }

    let nearest = null;
    let bestDist = 26;
    for (const [name, pos] of s.nodePositions.entries()) {
      const dx = s.hoveredPos.x - pos.x;
      const dy = s.hoveredPos.y - pos.y;
      const d = Math.hypot(dx, dy);
      if (d < bestDist) {
        bestDist = d;
        nearest = name;
      }
    }
    s.hoveredNode = nearest;
    canvas.style.cursor = nearest ? "pointer" : "default";
    const member = nearest ? (swarm.members || []).find((m) => m.name === nearest) : null;
    if (!member) {
      tooltip.hidden = true;
      return;
    }
    place(`@${member.name} · ${member.role} (${member.state}) — click to inspect`);
  }


  function drawGraphCanvas(canvas, swarm) {
    const stage = s.els.graphStage;
    if (!stage) return;
    const w = Math.max(240, stage.clientWidth);
    const h = Math.max(220, stage.clientHeight);
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, w, h);

    // Cached 24x24 dot-grid pattern (1 fillRect instead of ~2,000 per frame)
    if (!s.dotPattern && typeof document.createElement === "function") {
      const tile = document.createElement("canvas");
      tile.width = 24; tile.height = 24;
      const tctx = tile.getContext?.("2d");
      if (tctx) { tctx.fillStyle = "rgba(255, 255, 255, 0.055)"; tctx.fillRect(16, 16, 1.2, 1.2); s.dotPattern = ctx.createPattern?.(tile, "repeat"); }
    }
    if (s.dotPattern && s.graphMode !== "flow") { ctx.fillStyle = s.dotPattern; ctx.fillRect(0, 0, w, h); }

    if (s.graphMode === "flow") {
      const flow = globalThis.RecodeSwarmsFlow;
      if (flow) flow.draw(ctx, w, h, swarm, { s, stage, avatarPalette, reconstructGraphAtStep });
      else loadFlowChart(ctx, w, h);
    } else {
      drawMentionsGraph(ctx, w, h, swarm);
    }
    ctx.restore();
  }

  // The shared canvas lives in ui/jam.js, which loads the first time its tab opens.
  function renderCanvas(body, swarm) {
    s.shownStatus = swarm.status;
    if (globalThis.RecodeJam) return globalThis.RecodeJam.mount(body, { swarmId: swarm.id, headers: s.headers, members: swarm.members });
    const script = document.createElement("script");
    script.src = "./jam.js";
    script.onload = () => { if (s.tab === "canvas") render(); };
    script.onerror = () => { body.textContent = "The canvas did not load (jam.js). Reload the page to try again."; };
    document.head.append(script);
  }

  // The Flow chart lives in ui/swarms-flow.js and loads the first time the Graph tab draws it.
  // If it does not load, the canvas says so: there is no other Flow view to fall back to.
  function loadFlowChart(ctx, w, h) {
    if (!s.flowLoad) {
      s.flowLoad = "loading";
      const script = document.createElement("script");
      script.src = "./swarms-flow.js";
      script.onload = () => { s.flowLoad = null; startAnimation(); };
      script.onerror = () => { s.flowLoad = "failed"; script.remove(); startAnimation(); };
      document.head.append(script);
    }
    if (s.flowLoad !== "failed") return;
    ctx.fillStyle = "rgba(251, 113, 133, 0.9)";
    ctx.font = "500 12px ui-monospace, monospace";
    ctx.textAlign = "center";
    ctx.fillText("Flow view did not load (swarms-flow.js). Reload the page to try again.", w / 2, h / 2);
  }

  function drawCurvedArc(ctx, p1, p2, color, dashed, particleT, width = 2, pad = 18) {
    const mx = (p1.x + p2.x) / 2;
    const my = (p1.y + p2.y) / 2;
    const dx = p2.x - p1.x;
    const dy = p2.y - p1.y;
    const dist = Math.hypot(dx, dy);
    if (dist < pad * 2 + 4) return;
    const cx = mx - dy * 0.18;
    const cy = my + dx * 0.18;

    const unit = (ax, ay, bx, by) => {
      const len = Math.hypot(bx - ax, by - ay) || 1;
      return { x: ax + ((bx - ax) / len) * pad, y: ay + ((by - ay) / len) * pad };
    };
    const start = unit(p1.x, p1.y, cx, cy);
    const end = unit(p2.x, p2.y, cx, cy);

    ctx.save();
    ctx.beginPath();
    ctx.moveTo(start.x, start.y);
    ctx.quadraticCurveTo(cx, cy, end.x, end.y);
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    if (dashed) ctx.setLineDash([5, 5]);
    ctx.stroke();

    if (particleT !== null) {
      const t = particleT % 1;
      const it = 1 - t;
      const px = it * it * start.x + 2 * it * t * cx + t * t * end.x;
      const py = it * it * start.y + 2 * it * t * cy + t * t * end.y;
      ctx.beginPath();
      ctx.arc(px, py, 3.8, 0, Math.PI * 2);
      ctx.fillStyle = color;
      ctx.shadowColor = color;
      ctx.shadowBlur = 10;
      ctx.fill();
    }
    ctx.restore();
  }

  function drawMemberNode(ctx, x, y, r, member, highlight) {
    const [accent, bg, hi] = avatarPalette(member);
    ctx.save();
    ctx.beginPath();
    ctx.arc(x, y, r + (highlight ? 3 : 0), 0, Math.PI * 2);
    ctx.fillStyle = bg;
    ctx.fill();
    ctx.lineWidth = highlight ? 2.4 : 1.6;
    ctx.strokeStyle = highlight ? "#ffffff" : accent;
    ctx.shadowColor = accent;
    ctx.shadowBlur = highlight ? 14 : 6;
    ctx.stroke();

    ctx.fillStyle = hi;
    ctx.font = `700 ${Math.max(10, Math.round(r * 0.72))}px ui-monospace, monospace`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    const glyph = (member.name || "?").slice(0, 2).toUpperCase();
    ctx.fillText(glyph, x, y + 0.5);

    ctx.shadowBlur = 0;
    ctx.font = "500 10.5px ui-monospace, monospace";
    const tw = ctx.measureText(member.name).width;
    const lx = x - tw / 2 - 4;
    const ly = y + r + 4;
    ctx.fillStyle = "rgba(9, 13, 20, 0.88)";
    ctx.fillRect(lx, ly, tw + 8, 14);
    ctx.fillStyle = "rgba(226, 232, 240, 0.95)";
    ctx.textBaseline = "top";
    ctx.fillText(member.name, x, ly + 1.5);
    ctx.restore();
  }

  function drawMentionsGraph(ctx, w, h, swarm) {
    const agg = aggregateMentions(swarm, s.timelineStep);
    const members = agg.members;
    if (members.length === 0) return;

    const cx = w / 2;
    const cy = h / 2;
    const ringR = Math.max(60, Math.min(w, h) * 0.34);

    members.forEach((m, idx) => {
      const angle = -Math.PI / 2 + (idx * Math.PI * 2) / members.length;
      const x = cx + Math.cos(angle) * ringR;
      const y = cy + Math.sin(angle) * ringR;
      const cur = s.nodePositions.get(m.name) || { x, y };
      s.nodePositions.set(m.name, {
        x: cur.x + (x - cur.x) * 0.25,
        y: cur.y + (y - cur.y) * 0.25,
      });
    });

    for (const edge of agg.edges) {
      const p1 = s.nodePositions.get(edge.from);
      const p2 = s.nodePositions.get(edge.to);
      if (!p1 || !p2) continue;
      const dimmed =
        s.hoveredNode && s.hoveredNode !== edge.from && s.hoveredNode !== edge.to;
      const width = Math.min(5, 1.2 + edge.count * 0.6);
      const color = edge.waiting
        ? dimmed
          ? "rgba(251, 191, 36, 0.2)"
          : "rgba(251, 191, 36, 0.85)"
        : dimmed
          ? "rgba(148, 163, 184, 0.16)"
          : "rgba(56, 189, 248, 0.72)";
      drawCurvedArc(ctx, p1, p2, color, edge.waiting, dimmed ? null : s.particleClock * 0.65, width);
    }

    for (const m of members) {
      const pos = s.nodePositions.get(m.name);
      if (!pos) continue;
      const posts = agg.postCounts.get(m.name) || 0;
      const r = Math.min(24, 13 + Math.sqrt(posts) * 3.2);
      drawMemberNode(ctx, pos.x, pos.y, r, m, s.hoveredNode === m.name);
    }
  }

  function renderInspectDrawer(root, swarm) {
    const member = (swarm.members || []).find((m) => m.name === s.inspectMember);
    if (!member) return;

    const backdrop = el("div", "sw-drawer-backdrop");
    backdrop.addEventListener("click", (e) => {
      if (e.target === backdrop) {
        s.inspectMember = null;
        render();
      }
    });

    const drawer = el("div", "sw-drawer");
    const head = el("div", "sw-drawer-head");
    const titleWrap = el("div", "sw-member-name-line");
    titleWrap.appendChild(createAvatarSvg(member, 28));
    titleWrap.appendChild(el("strong", "", `@${member.name}`));
    titleWrap.appendChild(
      el(
        "span",
        member.provider ? "sw-chip is-provider" : "sw-chip",
        formatMemberModelBadge(member, Boolean(member.provider)),
      ),
    );
    head.appendChild(titleWrap);
    head.appendChild(
      btn("Close", "quiet tiny", () => {
        s.inspectMember = null;
        render();
      }),
    );
    drawer.appendChild(head);

    const tabs = el("div", "sw-tabs");
    tabs.style.padding = "0 14px";
    tabs.style.borderBottom = "1px solid var(--border)";
    for (const [k, label] of [
      ["transcript", "Transcript"],
      ["diff", "Worktree Diff"],
    ]) {
      const t = el("button", `sw-tab${s.inspectTab === k ? " active" : ""}`, label);
      t.type = "button";
      t.addEventListener("click", () => {
        s.inspectTab = k;
        if (k === "diff" && !s.inspectDiff) {
          void loadMemberDiff(swarm.id, member.name);
        } else {
          render();
        }
      });
      tabs.appendChild(t);
    }
    drawer.appendChild(tabs);

    const body = el("div", "sw-drawer-body");
    if (s.inspectTab === "transcript") {
      body.appendChild(el("div", "sw-member-group-label", "BRIEF"));
      const briefCard = el("div", "sw-turn-card", member.brief || "(none)");
      body.appendChild(briefCard);

      if (member.state === "working" && member.live_stream) {
        body.appendChild(el("div", "sw-member-group-label", "LIVE OUTPUT"));
        const liveBox = el("div", "sw-live-stream-box");
        const livePre = el("pre", "sw-live-stream-pre", member.live_stream);
        liveBox.appendChild(livePre);
        body.appendChild(liveBox);
      }

      body.appendChild(el("div", "sw-member-group-label", "TURNS & TOOL ACTIVITY"));
      const turns = member.transcript || [];
      if (turns.length === 0) {
        body.appendChild(el("div", "sw-member-summary", "No completed turns recorded yet."));
      } else {
        for (const turn of turns) {
          const tc = el("div", "sw-turn-card");
          tc.appendChild(el("span", "sw-post-time", `${turn.role} · ${formatClock(turn.timestamp_ms)}`));
          if (Array.isArray(turn.tools) && turn.tools.length > 0) {
            const trow = el("div", "sw-actions-row");
            for (const tool of turn.tools) {
              trow.appendChild(el("span", "sw-chip", tool));
            }
            tc.appendChild(trow);
          }
          const txt = el("div", "sw-post-body");
          renderRichBody(txt, turn.text);
          tc.appendChild(txt);
          body.appendChild(tc);
        }
      }
    } else {
      if (member.worktree_path) {
        const mergeWrap = el("div", "sw-merge-wrap");
        const mergeRow = el("div", "sw-card-head");
        mergeRow.appendChild(el("span", "sw-chip is-mint", member.branch || "isolated"));
        const verifyBtn = btn("Verify & Merge", "primary tiny", async () => {
          verifyBtn.disabled = true;
          try {
            const cmd = s.mergeCheckCmd.trim();
            const res = await api(
              "POST",
              `/api/swarms/${encodeURIComponent(swarm.id)}/members/${encodeURIComponent(member.name)}/merge`,
              cmd ? { check_cmd: cmd } : {},
            );
            s.inspectDiff = { diff: res.output || "Merged cleanly." };
            await refresh(false);
          } catch (err) {
            s.inspectDiff = { diff: err.message };
            render();
          } finally {
            verifyBtn.disabled = false;
          }
        });
        mergeRow.appendChild(verifyBtn);
        mergeWrap.appendChild(mergeRow);

        const checkInput = el("input", "sw-merge-check-input");
        checkInput.type = "text";
        checkInput.placeholder = "Optional verify command before merge (e.g. cargo test)";
        checkInput.value = s.mergeCheckCmd || "";
        checkInput.addEventListener("input", () => {
          s.mergeCheckCmd = checkInput.value;
        });
        mergeWrap.appendChild(checkInput);
        body.appendChild(mergeWrap);
      }
      const pre = el("pre", "sw-diff-pre", (globalThis.RecodeChangeReview?.orderUnifiedDiff(s.inspectDiff?.diff) ?? s.inspectDiff?.diff) || "Loading diff…");
      body.appendChild(pre);
    }

    drawer.appendChild(body);
    backdrop.appendChild(drawer);
    root.appendChild(backdrop);
  }

  async function loadMemberDiff(swarmId, memberName) {
    try {
      const data = await api(
        "GET",
        `/api/swarms/${encodeURIComponent(swarmId)}/members/${encodeURIComponent(memberName)}/diff`,
      );
      s.inspectDiff = data;
    } catch (err) {
      s.inspectDiff = { diff: err.message };
    }
    render();
  }

  function renderModal(root, swarm) {
    const backdrop = el("div", "sw-drawer-backdrop");
    backdrop.addEventListener("click", (e) => {
      if (e.target === backdrop) {
        s.modal = null;
        render();
      }
    });

    const card = el("form", "sw-modal-card");
    const errEl = el("div", "sw-error-line");

    if (s.modal === "new-swarm") {
      card.appendChild(el("h3", "", "Start New Swarm"));
      const fTitle = el("div", "sw-field");
      fTitle.appendChild(el("label", "", "Swarm title (optional)"));
      const inTitle = el("input", "");
      inTitle.placeholder = "e.g. Auth hardening & integration suite";
      fTitle.appendChild(inTitle);
      card.appendChild(fTitle);

      const fGoal = el("div", "sw-field");
      fGoal.appendChild(el("label", "", "Goal"));
      const inGoal = el("textarea", "");
      inGoal.rows = 3;
      inGoal.placeholder = "Describe the overarching goal for the coordinator and workers…";
      fGoal.appendChild(inGoal);
      card.appendChild(fGoal);

      const pair = detectFrontierPair(s.availableModels);
      let selPairing = null;
      if (pair) {
        const fPair = el("div", "sw-field");
        fPair.appendChild(el("label", "", "Team pairing (Coordinator + Workers)"));
        selPairing = el("select", "");
        const optCurrent = el("option", "", "Use current active model");
        optCurrent.value = "";
        selPairing.appendChild(optCurrent);

        const optOpusNeon = el(
          "option",
          "",
          "SOTA: Opus 5.5 lead + Gemini 4 Neon workers",
        );
        optOpusNeon.value = encodeProviderModel(pair.opus.provider, pair.opus.model);
        selPairing.appendChild(optOpusNeon);

        const optNeonOpus = el(
          "option",
          "",
          "Gemini 4 Neon lead + Opus 5.5 workers",
        );
        optNeonOpus.value = encodeProviderModel(pair.neon.provider, pair.neon.model);
        selPairing.appendChild(optNeonOpus);

        fPair.appendChild(selPairing);
        card.appendChild(fPair);
      }

      const foot = el("div", "sw-modal-foot");
      foot.appendChild(btn("Cancel", "quiet tiny", () => { s.modal = null; render(); }));
      foot.appendChild(
        btn("Create Swarm", "primary tiny", async () => {
          try {
            const chosenCoord = selPairing?.value
              ? parseProviderModel(selPairing.value)
              : { provider: null, model: null };
            await createSwarm({
              title: inTitle.value.trim(),
              goal: inGoal.value.trim(),
              demo: false,
              coordinatorProvider: chosenCoord.provider,
              coordinatorModel: chosenCoord.model,
            });
          } catch (err) {
            errEl.textContent = err.message;
          }
        }),
      );
      card.appendChild(errEl);
      card.appendChild(foot);
      card.addEventListener("submit", (e) => e.preventDefault());
    } else if (s.modal === "add-worker" && swarm) {
      card.appendChild(el("h3", "", "Add Swarm Worker"));

      const row1 = el("div", "sw-form-row");
      const fName = el("div", "sw-field");
      fName.appendChild(el("label", "", "Worker name (a-z, 0-9, -, _)"));
      const inName = el("input", "");
      inName.placeholder = "e.g. api-builder";
      fName.appendChild(inName);
      row1.appendChild(fName);

      const fRole = el("div", "sw-field");
      fRole.appendChild(el("label", "", "Role"));
      const inRole = el("input", "");
      inRole.value = "Worker";
      fRole.appendChild(inRole);
      row1.appendChild(fRole);
      card.appendChild(row1);

      const row2 = el("div", "sw-form-row");
      const fWs = el("div", "sw-field");
      fWs.appendChild(el("label", "", "Workspace"));
      const selWs = el("select", "");
      for (const [val, lbl] of [
        ["inherit", "Inherit (shared project)"],
        ["share", "Share (Git worktree)"],
        ["branch", "Branch (isolated Git worktree)"],
      ]) {
        const o = el("option", "", lbl);
        o.value = val;
        selWs.appendChild(o);
      }
      fWs.appendChild(selWs);
      row2.appendChild(fWs);

      const fModel = el("div", "sw-field");
      fModel.appendChild(el("label", "", "Model"));
      const selModel = el("select", "");
      if (s.availableModels.length === 0) {
        selModel.appendChild(el("option", "", "default"));
      } else {
        const multiProvider =
          new Set(s.availableModels.map((o) => o.provider).filter(Boolean)).size > 1;
        for (const optDef of s.availableModels) {
          const o = el("option", "", formatSwarmModelOption(optDef, multiProvider));
          o.value = encodeProviderModel(optDef.provider, optDef.model);
          selModel.appendChild(o);
        }
      }
      fModel.appendChild(selModel);
      row2.appendChild(fModel);
      card.appendChild(row2);

      const fFork = el("div", "sw-field");
      fFork.appendChild(el("label", "", "Fork context from (optional)"));
      const selFork = el("select", "");
      selFork.appendChild(el("option", "", "Fresh context (default)"));
      selFork.options[0].value = "";
      for (const m of swarm.members || []) {
        if (m.state === "killed") continue;
        const o = el("option", "", `@${m.name} (${m.role})`);
        o.value = m.name;
        selFork.appendChild(o);
      }
      fFork.appendChild(selFork);
      card.appendChild(fFork);

      const fBrief = el("div", "sw-field");
      fBrief.appendChild(el("label", "", "Assignment Brief"));
      const inBrief = el("textarea", "");
      inBrief.rows = 3;
      inBrief.placeholder = "Specify what files/scope this worker owns and what done looks like…";
      fBrief.appendChild(inBrief);
      card.appendChild(fBrief);

      const foot = el("div", "sw-modal-foot");
      foot.appendChild(btn("Cancel", "quiet tiny", () => { s.modal = null; render(); }));
      foot.appendChild(
        btn("Spawn Worker", "primary tiny", async () => {
          try {
            const parsedModel = parseProviderModel(selModel.value);
            const addPayload = {
              action: "add",
              name: inName.value.trim(),
              role: inRole.value.trim() || "Worker",
              workspace: selWs.value,
              model: parsedModel.model,
              brief: inBrief.value.trim(),
            };
            if (parsedModel.provider) addPayload.provider = parsedModel.provider;
            if (selFork.value) addPayload.fork = selFork.value;
            await sendAction(addPayload);
            s.modal = null;
            render();
          } catch (err) {
            errEl.textContent = err.message;
          }
        }),
      );
      card.appendChild(errEl);
      card.appendChild(foot);
      card.addEventListener("submit", (e) => e.preventDefault());
    } else if (s.modal === "add-capture" && swarm) {
      card.appendChild(el("h3", "", "Attach Visual Capture"));
      const fPath = el("div", "sw-field");
      fPath.appendChild(el("label", "", "Image path inside project"));
      const inPath = el("input", "");
      inPath.placeholder = "e.g. screenshots/verify.png";
      fPath.appendChild(inPath);
      card.appendChild(fPath);

      const fCap = el("div", "sw-field");
      fCap.appendChild(el("label", "", "Caption"));
      const inCap = el("input", "");
      inCap.placeholder = "e.g. Fixed wall-impact shockwave shader indicator";
      fCap.appendChild(inCap);
      card.appendChild(fCap);

      const foot = el("div", "sw-modal-foot");
      foot.appendChild(btn("Cancel", "quiet tiny", () => { s.modal = null; render(); }));
      foot.appendChild(
        btn("Capture from Field Browser", "secondary tiny", async () => {
          try {
            await sendAction({
              action: "capture",
              from_field: true,
              caption: inCap.value.trim() || "Field Browser visual capture",
            });
            s.modal = null;
            render();
          } catch (err) {
            errEl.textContent = err.message;
          }
        }),
      );
      foot.appendChild(
        btn("Add Path", "primary tiny", async () => {
          try {
            await sendAction({
              action: "capture",
              path: inPath.value.trim(),
              caption: inCap.value.trim(),
            });
            s.modal = null;
            render();
          } catch (err) {
            errEl.textContent = err.message;
          }
        }),
      );
      card.appendChild(errEl);
      card.appendChild(foot);
      card.addEventListener("submit", (e) => e.preventDefault());
    }

    backdrop.appendChild(card);
    root.appendChild(backdrop);
  }

  async function launchFromChat(goal) {
    const cleanGoal = String(goal || "").trim();
    const data = await createSwarm({ goal: cleanGoal || "Swarm session", demo: false });
    const swarmId = data.swarm?.id || s.activeId || "active";
    s.tab = "overview";
    s.openSplit();
    if (data.swarm && typeof s.onSwarmUpdate === "function") {
      s.onSwarmUpdate(data.swarm, data.metrics || {}, true);
    }
    const pair = detectFrontierPair(data.available_models || s.availableModels);
    const frontierHint = pair
      ? `\nBoth Claude Opus 5.5 (\`${pair.opus.provider}\` / \`${pair.opus.model}\`) and Gemini 4 Neon (\`${pair.neon.provider}\` / \`${pair.neon.model}\`) are connected: call \`action: "models"\` and pair Opus 5.5 (architecture, complex edits, final synthesis) with Gemini 4 Neon (high-throughput parallel implementation & deep verification) by passing explicit \`provider\` and \`model\` in \`action: "add"\`.`
      : "";
    return {
      swarmId,
      coordinatorPrompt:
        `You are the Coordinator for Swarm \`${swarmId}\`.\n` +
        `Goal: ${cleanGoal}\n\n` +
        `Use the built-in \`swarm\` tool now to orchestrate specialist workers:\n` +
        `1. Set a clear short \`title\` and define task \`groups\` via \`action: "tasks"\`.\n` +
        `2. Add 2–4 focused workers via \`action: "add"\` with clear ownership briefs and \`workspace: "share"\` when editing in parallel.${frontierHint}\n` +
        `3. Call \`action: "wait"\` to wake as workers post updates or finish with \`[DONE]\`, review their results, update tasks, and summarize clearly for the user.\n` +
        `If the goal is a picture or a diagram, call \`action: "canvas"\` first, then give each worker one part of it and its own layers: they all draw on that canvas at once.`,
    };
  }

  function init(opts) {
    s.headers = opts.apiHeaders || (() => ({}));
    s.nav = opts.nav || null;
    s.badge = opts.badge || null;
    s.panel = opts.panel || null;
    s.openSplit = opts.openSplit || (() => {});
    s.showChat = opts.showChat || (() => {});
    s.postChatStatus = opts.postChatStatus || null;
    s.onSwarmUpdate = opts.onSwarmUpdate || null;
    document.addEventListener("visibilitychange", () => {
      if (isVisible()) {
        void refresh(true);
        if (s.tab === "graph") startAnimation();
      } else {
        stopAnimation();
      }
    });
    void refresh(true);
  }

  function open() {
    render();
    void refresh(false);
  }

  function refreshNow() {
    void refresh(true);
  }

  globalThis.RecodeSwarms = {
    init,
    open,
    refreshNow, selectSwarm,
    launchFromChat,
    formatDuration,
    reconstructGraphAtStep,
    aggregateMentions,
    avatarPalette,
    encodeProviderModel,
    parseProviderModel,
    detectFrontierPair,
  };
})();
