"use strict";
// Jam: one live canvas that several agents and several people draw on at once. The Swarms view
// mounts it in its Canvas tab (RecodeJam.mount), and a guest's link opens the same thing on a page
// of its own (/jam/<token>). swarms.js loads this file the first time the Canvas tab opens.
//
// The server decides the order of every change and sends it as an event; this file only shows it.
// Marks that arrive together are played out one after another so that people can follow the hand
// that made them. Playing out is for show: the canvas on the server already has them all.
//
// Limits: the picture a person saves and the one an agent looks at are drawn by the server, and can
// differ from this one by a shade along an edge.
(() => {
  const SVG_NS = "http://www.w3.org/2000/svg";
  const LAYERS = 10;
  const PEOPLE_LAYER = 9;
  const PLAY_MS = 70; // between two marks of one painter
  const CATCH_UP_MS = 2400; // a longer queue than this is played faster
  const CURSOR_MS = 60;
  // One for each member a swarm can have, so that no two share one.
  const PAINTS = [
    "#d9482b", "#1f8a7d", "#b97a08", "#4a5fd0", "#b83b82", "#4d8a2c", "#1b7ab8", "#8a5a34",
    "#7a4bb8", "#a8323f", "#2f7d57", "#5c6b7a", "#c0562f", "#0f7f95", "#93487a", "#6d7420",
  ];
  const INKS = ["#1b1b1b", "#d9482b", "#e0a526", "#2f8f5b", "#2b6cb8", "#7a4bb0", "#f4efe4"];

  // ---- What is on the canvas. No page needed, so the tests can run it. ----

  /** `guest:Sam.ab12cd` is Sam, a guest. */
  function readName(by) {
    if (by === "host") return { name: "Host", kind: "person" };
    if (by.startsWith("guest:")) return { name: by.slice(6).replace(/\.[0-9a-f]{6}$/, ""), kind: "person" };
    return { name: by, kind: "agent" };
  }

  const keyOf = (mark) => `${mark.by}/${mark.id}`;

  /** Where `mark` goes among the marks of its layer: before the first that is further forward. */
  function placeInLayer(zs, z) {
    let at = zs.length;
    while (at > 0 && zs[at - 1] > z) at -= 1;
    return at;
  }

  /** A hand-drawn line as path data: curves through the middles of its points. */
  function smoothPath(points) {
    const n = (value) => Math.round(value * 10) / 10;
    if (points.length === 0) return "";
    const [first] = points;
    if (points.length === 1) return `M${n(first[0])} ${n(first[1])}l0.1 0`;
    let out = `M${n(first[0])} ${n(first[1])}`;
    for (let i = 1; i < points.length - 1; i += 1) {
      const [a, b] = [points[i], points[i + 1]];
      out += `Q${n(a[0])} ${n(a[1])} ${n((a[0] + b[0]) / 2)} ${n((a[1] + b[1]) / 2)}`;
    }
    const last = points[points.length - 1];
    return `${out}L${n(last[0])} ${n(last[1])}`;
  }

  /** Drops points closer than `gap` to the last one kept, and widens the gap until few enough are left. */
  function thin(points, gap, most) {
    for (let width = gap; ; width *= 1.5) {
      const kept = points.filter((p, i) => i === 0 || i === points.length - 1);
      const out = [kept[0]];
      for (const p of points.slice(1, -1)) {
        const last = out[out.length - 1];
        if (Math.hypot(p[0] - last[0], p[1] - last[1]) >= width) out.push(p);
      }
      if (points.length > 1) out.push(kept[kept.length - 1]);
      if (out.length <= most) return out;
    }
  }

  // ---- The page ----

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function button(label, className, onClick) {
    const node = el("button", `jam-button ${className || ""}`.trim(), label);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  function svg(tag, attrs) {
    const node = document.createElementNS(SVG_NS, tag);
    for (const [key, value] of Object.entries(attrs)) node.setAttribute(key, String(value));
    return node;
  }

  const stillness = () => globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;

  /** One canvas on the page. `link` says how to reach the server as the host or as a guest. */
  function createJam(link) {
    const s = {
      size: null,
      me: "",
      mayDraw: false,
      marks: new Map(), // key -> { mark, node, filter }
      painters: new Map(), // by -> { colour, queue, timer, cursor, count, row, busy }
      people: [],
      members: new Map(),
      drawing: null,
      mine: [], // ids this window drew, newest last
      ink: INKS[0],
      width: 8,
      solo: null,
      stream: null,
      lastCursor: 0,
      says: [],
      invites: [],
    };

    const root = el("div", "jam");
    const stage = el("div", "jam-stage");
    const paper = el("div", "jam-paper");
    const board = svg("svg", { class: "jam-board", role: "img", "aria-label": "Shared canvas" });
    const defs = svg("defs", {});
    const layers = Array.from({ length: LAYERS }, () => svg("g", {}));
    const hands = el("div", "jam-hands");
    const note = el("div", "jam-note");
    const rail = el("aside", "jam-rail");
    const status = el("p", "jam-status", "Connecting…");
    status.setAttribute("role", "status");
    const roster = el("ul", "jam-roster");
    const tools = el("div", "jam-tools");
    const extra = el("div", "jam-extra");
    board.append(defs, ...layers);
    paper.append(board, hands);
    stage.append(paper, note);
    if (!link.host) rail.append(el("h1", "jam-title", "Recodeing jam"));
    rail.append(status, roster, tools, extra);
    root.append(stage, rail);

    function fit() {
      if (!s.size) return;
      const room = stage.getBoundingClientRect();
      const scale = Math.min((room.width - 32) / s.size.width, (room.height - 32) / s.size.height);
      if (scale <= 0) return;
      paper.style.width = `${Math.floor(s.size.width * scale)}px`;
      paper.style.height = `${Math.floor(s.size.height * scale)}px`;
    }
    new ResizeObserver(fit).observe(stage);

    function say(text) {
      status.textContent = text;
    }

    // ---- Painters ----

    function painter(by) {
      let found = s.painters.get(by);
      if (found) return found;
      const { name, kind } = readName(by);
      const colour = PAINTS[s.painters.size % PAINTS.length];
      const cursor = el("div", `jam-hand is-${kind}`);
      cursor.style.setProperty("--hand", colour);
      cursor.append(el("span", "jam-hand-name", name));
      cursor.hidden = true;
      hands.append(cursor);
      const row = el("li", "jam-painter");
      row.style.setProperty("--hand", colour);
      const pick = button("", "jam-painter-name", () => solo(s.solo === by ? null : by));
      pick.append(
        el("span", "jam-swatch"),
        el("span", "jam-painter-label", name),
        el("span", "jam-painter-doing", ""),
        el("span", "jam-painter-count", "0"),
      );
      pick.title = `Show only what ${name} drew`;
      row.append(pick);
      found = { colour, queue: [], timer: null, playedAt: 0, cursor, row, count: 0, restTimer: null };
      s.painters.set(by, found);
      roster.append(row);
      return found;
    }

    function describe(by) {
      const p = painter(by);
      const { name, kind } = readName(by);
      const here = s.people.includes(by);
      const member = s.members.get(by);
      p.row.querySelector(".jam-painter-label").textContent = by === s.me ? `${name} (you)` : name;
      p.row.querySelector(".jam-painter-count").textContent = String(p.count);
      p.row.querySelector(".jam-painter-doing").textContent =
        p.queue.length > 0 ? "drawing" : kind === "agent" ? member || "" : here ? "here" : "left";
      p.row.classList.toggle("is-away", kind === "person" && !here);
      p.row.classList.toggle("is-solo", s.solo === by);
      if (kind === "person" && !here) p.cursor.hidden = true;
    }

    function moveHand(by, x, y) {
      if (!s.size) return;
      const p = painter(by);
      p.cursor.hidden = false;
      p.cursor.style.left = `${(x / s.size.width) * 100}%`;
      p.cursor.style.top = `${(y / s.size.height) * 100}%`;
      p.cursor.classList.remove("is-resting");
      clearTimeout(p.restTimer);
      p.restTimer = setTimeout(() => p.cursor.classList.add("is-resting"), 4000);
    }

    /** Fades everything but one painter's marks. */
    function solo(by) {
      s.solo = by;
      board.classList.toggle("is-solo", by !== null);
      for (const { mark, node } of s.marks.values()) node.classList.toggle("is-lit", mark.by === by);
      for (const each of s.painters.keys()) describe(each);
    }

    // ---- Marks ----

    function removeMark(key) {
      const there = s.marks.get(key);
      if (!there) return;
      there.node.remove();
      there.filter?.remove();
      s.marks.delete(key);
      painter(there.mark.by).count -= 1;
    }

    function showMark(mark) {
      const key = keyOf(mark);
      removeMark(key);
      const node = svg("path", {
        d: mark.d,
        fill: mark.fill || "none",
        "stroke-linecap": "round",
        "stroke-linejoin": "round",
      });
      if (mark.stroke) {
        node.setAttribute("stroke", mark.stroke);
        node.setAttribute("stroke-width", mark.width ?? 0);
      }
      if (mark.opacity !== undefined) node.setAttribute("opacity", mark.opacity);
      let filter = null;
      if (mark.blur) {
        // Each soft mark has a filter the size of its own box: one the size of the canvas is slow,
        // and one sized from the shape's box vanishes for a straight line.
        const reach = mark.blur * 3 + (mark.width || 0);
        const [x, y, w, h] = mark.box;
        const id = `jam-soft-${(createJam.filters = (createJam.filters || 0) + 1)}`;
        filter = svg("filter", {
          id, filterUnits: "userSpaceOnUse", "color-interpolation-filters": "sRGB",
          x: x - reach, y: y - reach, width: w + reach * 2, height: h + reach * 2,
        });
        filter.append(svg("feGaussianBlur", { stdDeviation: mark.blur }));
        defs.append(filter);
        node.setAttribute("filter", `url(#${id})`);
      }
      node.classList.toggle("is-lit", mark.by === s.solo);
      const layer = layers[mark.layer];
      node.jamZ = mark.z;
      const at = placeInLayer(Array.from(layer.children, (child) => child.jamZ), mark.z);
      layer.insertBefore(node, layer.children[at] || null);
      s.marks.set(key, { mark, node, filter });
      painter(mark.by).count += 1;
    }

    /** Shows the next mark of a painter's queue, with their hand on it, and comes back for the rest. */
    function play(by) {
      const p = painter(by);
      const now = performance.now();
      const wait = Math.min(PLAY_MS, CATCH_UP_MS / (p.queue.length + 1));
      // A page that draws slowly shows several at once, so that it never falls far behind.
      const ready = p.queue.splice(0, Math.max(1, Math.floor((now - p.playedAt) / wait)));
      for (const mark of ready) showMark(mark);
      p.timer = null;
      if (ready.length > 0) {
        const [x, y, w, h] = ready[ready.length - 1].box;
        moveHand(by, x + w / 2, y + h / 2);
        p.playedAt = now;
        p.timer = setTimeout(() => play(by), wait);
      }
      describe(by);
    }

    function finish(by) {
      const p = painter(by);
      clearTimeout(p.timer);
      p.timer = null;
      for (const mark of p.queue.splice(0)) showMark(mark);
      describe(by);
    }

    function applyOp(op) {
      if (op.open) {
        setSize(op.open);
      } else if (op.put) {
        const p = painter(op.by);
        p.queue.push(...op.put);
        const own = op.by === s.me;
        if (own || stillness() || document.hidden) finish(op.by);
        else if (!p.timer) {
          p.playedAt = performance.now();
          play(op.by);
        }
      } else if (op.erase) {
        for (const by of new Set(op.erase.map(([owner]) => owner))) finish(by);
        for (const [by, id] of op.erase) removeMark(`${by}/${id}`);
        for (const by of new Set(op.erase.map(([owner]) => owner))) describe(by);
      }
      showNote();
    }

    function setSize(size) {
      s.size = size;
      paper.hidden = !size;
      if (!size) return;
      board.setAttribute("viewBox", `0 0 ${size.width} ${size.height}`);
      paper.style.background = size.background;
      fit();
    }

    function showNote() {
      note.replaceChildren();
      note.hidden = Boolean(s.size);
      if (s.size) return;
      note.append(el("p", "", "No canvas yet. The coordinator can open one, or you can."));
      if (link.host) note.append(button("Open a blank canvas", "is-main", () => attempt(link.open())));
    }

    // ---- Events ----

    function applyAll(all) {
      for (const p of s.painters.values()) {
        clearTimeout(p.timer);
        p.timer = null;
        p.queue.length = 0;
      }
      for (const key of [...s.marks.keys()]) removeMark(key);
      s.me = all.me;
      s.mayDraw = all.may_draw;
      s.people = all.people;
      for (const by of all.names) painter(by); // In the order they came, which decides their colours.
      setSize(all.canvas);
      for (const mark of all.marks) showMark(mark);
      for (const by of [...s.people, ...s.painters.keys()]) describe(by);
      s.says = all.says || [];
      s.invites = all.invites || [];
      say(link.host ? "Live" : s.mayDraw ? "Live. You can draw." : "Live. Watching only.");
      showNote();
      renderTools();
      renderExtra();
    }

    function apply(event) {
      if (event.type === "all") applyAll(event);
      else if (event.type === "op") applyOp(event.op);
      else if (event.type === "cursor") {
        if (event.by !== s.me) moveHand(event.by, event.x, event.y);
      } else if (event.type === "people") {
        s.people = event.people;
        for (const by of new Set([...s.people, ...s.painters.keys()])) describe(by);
      } else if (event.type === "says") {
        s.says = event.says;
        renderExtra();
      } else if (event.type === "invites") {
        s.invites = event.invites;
        renderExtra();
      }
    }

    /**
     * Listens until told to stop, and comes back by itself when the line drops. It uses EventSource:
     * WebKit hands a fetch stream over late, so a page that read one could sit still for seconds.
     */
    function follow() {
      const run = { done: false, source: null };
      s.stream = run;
      let wait = 1000;
      const again = () => {
        if (run.done) return;
        say("Reconnecting…");
        setTimeout(connect, wait);
        wait = Math.min(wait * 2, 10_000);
      };
      async function connect() {
        let address;
        try {
          address = await link.live();
        } catch (error) {
          if (error.status !== 404 && error.status !== 403) return again();
          say(link.host ? "This canvas cannot be opened." : "This link is closed.");
          s.mayDraw = false;
          renderTools();
          renderExtra();
          return;
        }
        if (run.done) return;
        run.source = new EventSource(address);
        run.source.onmessage = (message) => {
          wait = 1000;
          apply(JSON.parse(message.data));
        };
        // Its own retry would use the same address, and a host's address works once.
        run.source.onerror = () => { run.source.close(); again(); };
      }
      void connect();
    }

    /** Runs a request and says what went wrong, if anything did. */
    async function attempt(request) {
      try {
        const answer = await request;
        if (answer?.refused) say(answer.refused[0]);
        return answer;
      } catch (error) {
        say(error.message);
        return null;
      }
    }

    // ---- Drawing by hand ----

    function pointAt(event) {
      const box = board.getBoundingClientRect();
      return [
        ((event.clientX - box.left) / box.width) * s.size.width,
        ((event.clientY - box.top) / box.height) * s.size.height,
      ];
    }

    function startLine(event) {
      if (!s.mayDraw || !s.size || event.button !== 0) return;
      event.preventDefault();
      const node = svg("path", {
        fill: "none", stroke: s.ink, "stroke-width": s.width,
        "stroke-linecap": "round", "stroke-linejoin": "round",
      });
      layers[PEOPLE_LAYER].append(node);
      node.jamZ = Number.MAX_SAFE_INTEGER;
      s.drawing = { points: [pointAt(event)], node, pointer: event.pointerId };
      node.setAttribute("d", smoothPath(s.drawing.points));
    }

    function moveLine(event) {
      if (!s.size || !root.isConnected) return;
      const [x, y] = pointAt(event);
      const over = x >= 0 && y >= 0 && x <= s.size.width && y <= s.size.height;
      const now = performance.now();
      if (over && now - s.lastCursor > CURSOR_MS && s.people.length > 1) {
        s.lastCursor = now;
        void link.cursor(x, y).catch(() => {}); // A lost pointer move is replaced by the next one.
      }
      if (!s.drawing || s.drawing.pointer !== event.pointerId) return;
      s.drawing.points.push([x, y]);
      s.drawing.node.setAttribute("d", smoothPath(s.drawing.points));
    }

    async function endLine(event) {
      if (!s.drawing || s.drawing.pointer !== event.pointerId) return;
      const { points, node } = s.drawing;
      s.drawing = null;
      const id = `hand-${Date.now().toString(36)}-${s.mine.length}`;
      const mark = {
        id, d: smoothPath(thin(points, s.size.width / 400, 280)),
        stroke: s.ink, width: s.width, layer: PEOPLE_LAYER,
      };
      const answer = await attempt(link.draw({ marks: [mark] }));
      if (answer?.drawn) s.mine.push(id);
      node.remove(); // The server's copy has come, or the line was refused and the status says why.
      renderTools();
    }

    board.addEventListener("pointerdown", startLine);
    globalThis.addEventListener("pointermove", moveLine);
    globalThis.addEventListener("pointerup", endLine);
    globalThis.addEventListener("pointercancel", endLine);

    function renderTools() {
      tools.replaceChildren();
      board.classList.toggle("can-draw", s.mayDraw);
      if (!s.mayDraw) return;
      const inks = el("div", "jam-inks");
      inks.setAttribute("role", "group");
      inks.setAttribute("aria-label", "Ink");
      for (const ink of INKS) {
        const pick = button("", `jam-ink${ink === s.ink ? " is-on" : ""}`, () => { s.ink = ink; renderTools(); });
        pick.style.setProperty("--ink", ink);
        pick.setAttribute("aria-label", `Ink ${ink}`);
        pick.setAttribute("aria-pressed", String(ink === s.ink));
        inks.append(pick);
      }
      const width = el("input", "jam-width");
      width.type = "range";
      width.min = "2";
      width.max = "60";
      width.value = String(s.width);
      width.setAttribute("aria-label", "Brush width");
      width.addEventListener("input", () => { s.width = Number(width.value); });
      const undo = button("Undo my last line", "", async () => {
        const id = s.mine.pop();
        await attempt(link.draw({ erase: [id] }));
        renderTools();
      });
      undo.disabled = s.mine.length === 0;
      tools.append(inks, width, undo);
      if (link.host) tools.append(button("Save as PNG", "", () => attempt(link.save())));
    }

    // ---- Guests ----

    function renderExtra() {
      if (extra.contains(document.activeElement) && document.activeElement.value) return;
      extra.replaceChildren();
      if (link.host) renderHostExtra();
      else if (s.mayDraw) renderGuestExtra();
    }

    function renderHostExtra() {
      for (const waiting of s.says) {
        const item = el("div", "jam-say");
        item.append(
          el("p", "", `${readName(waiting.by).name}: ${waiting.text}`),
          button("Pass on to the agents", "is-main", () => attempt(link.passOn(waiting.id))),
          button("Drop", "", () => attempt(link.drop(waiting.id))),
        );
        extra.append(item);
      }
      const draw = el("input");
      const network = el("input");
      const row = (box, text) => {
        const label = el("label", "jam-check");
        box.type = "checkbox";
        label.append(box, document.createTextNode(text));
        return label;
      };
      draw.checked = true;
      extra.append(
        el("h3", "", "Invite someone"),
        row(draw, "They can draw"),
        row(network, "From another machine"),
        button("Make a link", "", () => attempt(link.invite(draw.checked, network.checked))),
      );
      for (const invite of s.invites) {
        const [url] = invite.urls;
        const item = el("div", "jam-invite");
        const field = el("input");
        field.readOnly = true;
        field.value = url;
        field.setAttribute("aria-label", "Link");
        field.addEventListener("focus", () => field.select());
        const copy = button("Copy", "", async () => {
          await attempt(navigator.clipboard.writeText(url));
          copy.textContent = "Copied";
        });
        item.append(field, copy, el("p", "", `${invite.may_draw ? "Can draw" : "Can watch"}, ${invite.minutes_left} min left`));
        extra.append(item);
      }
      if (s.invites.length > 0) extra.append(button("Close all links", "", () => attempt(link.closeInvites())));
    }

    function renderGuestExtra() {
      const form = el("form", "jam-message");
      const words = el("textarea");
      words.rows = 3;
      words.maxLength = 600;
      words.setAttribute("aria-label", "Message to the agents");
      words.placeholder = "Tell the agents something. The host passes it on.";
      const send = el("button", "jam-button is-main", "Send to the host");
      send.type = "submit";
      form.append(words, send);
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        if (!words.value.trim()) return;
        if (await attempt(link.say(words.value))) {
          words.value = "";
          say("Sent. The host decides what the agents see.");
        }
      });
      extra.append(form);
    }

    /** What the swarm says each member is doing, for the names on the right. */
    function setMembers(members) {
      for (const member of members) {
        if (member.state === "killed" || member.name === "coordinator") continue;
        s.members.set(member.name, member.state === "working" ? member.current_activity || "working" : member.state);
        describe(member.name);
      }
    }

    showNote();
    paper.hidden = true;
    return {
      root,
      setMembers,
      start() { if (!s.stream) follow(); },
      stop() {
        if (!s.stream) return;
        s.stream.done = true;
        s.stream.source?.close();
        s.stream = null;
      },
    };
  }

  async function request(path, init) {
    const response = await fetch(path, { credentials: "same-origin", ...init });
    const data = await response.json().catch(() => ({}));
    if (!response.ok) {
      const problem = new Error(data.message || data.error || `HTTP ${response.status}`);
      problem.status = response.status;
      throw problem;
    }
    return data;
  }

  /** The host's way to the server. `headers(true)` gives the headers for a request with a body. */
  function hostLink(swarmId, headers) {
    const at = `/api/swarms/${encodeURIComponent(swarmId)}`;
    const send = (method, path, body) => request(path, { method, headers: headers(true), body: JSON.stringify(body) });
    return {
      host: true,
      live: async () => `/api/canvas/${(await send("POST", `${at}/canvas/ticket`, {})).ticket}/live`,
      open: () => send("POST", `${at}/action`, { action: "canvas" }),
      draw: (change) => send("POST", `${at}/action`, { action: "draw", ...change }),
      cursor: (x, y) => send("POST", `${at}/canvas/cursor`, { x, y }),
      passOn: (id) => send("POST", `${at}/canvas/says/${id}`, {}),
      drop: (id) => send("DELETE", `${at}/canvas/says/${id}`, {}),
      invite: (mayDraw, network) =>
        send("POST", "/api/jam/invites", { swarm_id: swarmId, may_draw: mayDraw, network }),
      closeInvites: () => send("DELETE", `/api/jam/invites/${encodeURIComponent(swarmId)}`, {}),
      async save() {
        const response = await fetch(`${at}/canvas/picture`, { headers: headers(false) });
        if (!response.ok) throw new Error("The picture could not be made.");
        const url = URL.createObjectURL(await response.blob());
        const anchor = el("a");
        anchor.href = url;
        anchor.download = `${swarmId}.png`;
        anchor.click();
        setTimeout(() => URL.revokeObjectURL(url), 10_000);
      },
    };
  }

  function guestLink(token, name, windowId) {
    const at = `/api/jam/${encodeURIComponent(token)}`;
    const who = `?name=${encodeURIComponent(name)}&window=${windowId}`;
    const send = (part, body) =>
      request(`${at}/${part}${who}`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    return {
      host: false,
      async live() {
        // EventSource does not say why it failed, so whether the link is still good is asked first.
        await request(`/jam/${encodeURIComponent(token)}`, { method: "HEAD" });
        return `${at}/live${who}`;
      },
      draw: (change) => send("draw", change),
      cursor: (x, y) => send("cursor", { x, y }),
      say: (text) => send("say", { text }),
    };
  }

  // ---- In the dashboard ----

  let mounted = null; // { swarmId, jam }

  /** Puts the swarm's canvas into `body`. The Swarms view rebuilds its page often; the canvas and its stream are kept. */
  function mount(body, { swarmId, headers, members }) {
    if (!document.getElementById("jam-css")) {
      const css = el("link");
      css.id = "jam-css";
      css.rel = "stylesheet";
      css.href = "./jam.css";
      document.head.append(css);
    }
    if (mounted?.swarmId !== swarmId) {
      mounted?.jam.stop();
      mounted = { swarmId, jam: createJam(hostLink(swarmId, headers)) };
    }
    body.classList.add("is-jam-tab");
    body.append(mounted.jam.root);
    mounted.jam.setMembers(members || []);
    mounted.jam.start();
    // Leaving the tab takes the canvas off the page. Its stream is closed once it stays off.
    clearInterval(mounted.watch);
    const { jam } = mounted;
    mounted.watch = setInterval(() => { if (!jam.root.isConnected) jam.stop(); }, 5000);
  }

  function setMembers(swarm) {
    if (mounted && mounted.swarmId === swarm?.id) mounted.jam.setMembers(swarm.members || []);
  }

  // ---- On a guest's own page ----

  function openAsGuest(root) {
    const token = location.pathname.split("/").pop();
    const windowId = Array.from(crypto.getRandomValues(new Uint8Array(3)), (n) => n.toString(16).padStart(2, "0")).join("");
    const form = el("form", "jam-door");
    const field = el("input");
    field.required = true;
    field.maxLength = 24;
    field.autocomplete = "nickname";
    field.setAttribute("aria-label", "Your name");
    field.placeholder = "Your name";
    const go = el("button", "jam-button is-main", "Join the canvas");
    go.type = "submit";
    form.append(el("h1", "", "You are invited to a jam"), el("p", "", "Agents and people are drawing on one canvas. Pick a name for the others to see."), field, go);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      const jam = createJam(guestLink(token, field.value, windowId));
      root.replaceChildren(jam.root);
      jam.start();
    });
    root.append(form);
    field.focus();
  }

  const api = { mount, setMembers, readName, placeInLayer, smoothPath, thin };
  globalThis.RecodeJam = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  if (typeof document !== "undefined") {
    const guestRoot = document.getElementById("jam-guest");
    if (guestRoot) openAsGuest(guestRoot);
  }
})();
