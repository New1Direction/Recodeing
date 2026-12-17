/* Diagrams in the chat: the flowchart subset of Mermaid, read and laid out here and drawn as SVG.
 *
 * chat-visuals.js does the rest (the fence, Show source, errors, the shadow root) and lends its
 * SVG and text helpers; this file adds the ```diagram and ```mermaid reader to it. It loads after
 * chat-visuals.js. Without it, a diagram block stays code and says it was not drawn. The same
 * rules hold: labels go in with textContent only. Tested in tests/chat-visuals.test.cjs. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) {
    module.exports = factory(require("./chat-visuals.js"));
  } else factory(root.RecodeChatVisuals);
})(typeof self !== "undefined" ? self : this, function (visuals) {
  "use strict";

  if (!visuals) return null;
  const { LIMITS, fail, oneLine, r1, clamp, shorten, wrapWords, svgEl, svgText, svgRoot, tip } =
    visuals.parts;

  const DIRECTIONS = { TD: "TD", TB: "TD", BT: "BT", LR: "LR", RL: "RL" };
  const HEADER = /^(?:graph|flowchart)(?:\s+([A-Za-z]{2}))?\s*;?$/i;
  const SKIPPED = /^(?:%%|classDef\s|class\s|style\s|linkStyle\s|click\s|subgraph\b|end\s*;?$|direction\s)/;
  const OTHER_MERMAID =
    /^(?:sequenceDiagram|classDiagram|stateDiagram|erDiagram|gantt|pie|journey|gitGraph|mindmap|timeline|quadrantChart|xychart|sankey|C4\w*|block|requirementDiagram|kanban|architecture|packet)\b/;
  const NODE_ID = /^[\p{L}\p{N}_]+/u;
  /** Mermaid's `A:::name` styling shorthand, skipped. */
  const CLASS_SUFFIX = /^:::[\w-]+/;
  /** Openers to closers. Two-character openers come first so `((` is not read as `(`. */
  const SHAPES = [
    ["([", "])", "round"],
    ["((", "))", "round"],
    ["[[", "]]", "box"],
    ["[(", ")]", "box"],
    ["{{", "}}", "choice"],
    ["[", "]", "box"],
    ["(", ")", "round"],
    ["{", "}", "choice"],
    [">", "]", "box"],
  ];
  const LABELLED_EDGE = /^(--|==|-\.)\s+(.+?)\s+(-{2,}>|={2,}>|\.-+>|-{3,}|={3,}|\.-+)/;
  const EDGE = /^(-{2,}>|={2,}>|-\.+->|-{3,}|={3,}|-\.+-)(?:\s*\|([^|]*)\|)?/;

  /** One line split at `;` outside brackets, quotes and edge labels. */
  function statements(line) {
    const out = [];
    let depth = 0;
    let quote = false;
    let pipe = false;
    let start = 0;
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (ch === '"') quote = !quote;
      else if (quote) continue;
      else if (ch === "[" || ch === "(" || ch === "{") depth++;
      else if (ch === "]" || ch === ")" || ch === "}") depth = Math.max(0, depth - 1);
      else if (ch === "|" && depth === 0) pipe = !pipe;
      else if (ch === ";" && depth === 0 && !pipe) {
        out.push(line.slice(start, i));
        start = i + 1;
      }
    }
    out.push(line.slice(start));
    return out.map((s) => s.trim()).filter(Boolean);
  }

  function labelText(raw, where) {
    let value = String(raw).trim();
    if (value.length >= 2 && value.startsWith('"') && value.endsWith('"')) value = value.slice(1, -1);
    const lines = value.split(/<br\s*\/?>/i).map(oneLine).filter(Boolean);
    const joined = lines.join("\n");
    if (joined.length > LIMITS.textChars) fail(`${where}: a label is longer than ${LIMITS.textChars} characters`);
    return joined;
  }

  /** The end of a bracketed label that starts at `from`, allowing nested single brackets. */
  function closingIndex(stmt, from, open, close) {
    if (open.length > 1 || close.length > 1) return stmt.indexOf(close, from);
    let depth = 0;
    for (let i = from; i < stmt.length; i++) {
      if (stmt[i] === open) depth++;
      else if (stmt[i] === close) {
        if (depth === 0) return i;
        depth--;
      }
    }
    return -1;
  }

  function parseDiagram(source) {
    const graph = { direction: "TD", nodes: new Map(), edges: [] };
    const lines = String(source).split("\n");
    let headerSeen = false;
    const addNode = (id, label, shape) => {
      let node = graph.nodes.get(id);
      if (!node) {
        if (graph.nodes.size >= LIMITS.nodes) fail(`it has more than ${LIMITS.nodes} nodes`);
        node = { id, label: id, shape: "box", named: false };
        graph.nodes.set(id, node);
      }
      if (label !== null) {
        node.label = label || id;
        node.shape = shape;
        node.named = true;
      }
      return node;
    };
    lines.forEach((rawLine, index) => {
      const line = rawLine.trim();
      const where = `line ${index + 1}`;
      if (!line || SKIPPED.test(line)) return;
      if (!headerSeen) {
        headerSeen = true;
        const header = HEADER.exec(line);
        if (header) {
          const dir = DIRECTIONS[(header[1] || "TD").toUpperCase()];
          if (!dir) fail(`${where}: the direction must be TD, LR, BT or RL`);
          graph.direction = dir;
          return;
        }
        if (OTHER_MERMAID.test(line) && !/--|==/.test(line)) {
          fail("only flowcharts (graph TD or graph LR) are drawn");
        }
      }
      for (const stmt of statements(line)) {
        let pos = 0;
        const skip = () => {
          while (pos < stmt.length && /\s/.test(stmt[pos])) pos++;
        };
        const readNode = () => {
          skip();
          const match = NODE_ID.exec(stmt.slice(pos));
          if (!match) fail(`${where}: expected a node name at "${shorten(stmt.slice(pos), 24)}"`);
          pos += match[0].length;
          const skipClass = () => {
            const suffix = CLASS_SUFFIX.exec(stmt.slice(pos));
            if (suffix) pos += suffix[0].length;
          };
          const rest = stmt.slice(pos);
          const shape = SHAPES.find(([open]) => rest.startsWith(open));
          if (!shape) {
            skipClass();
            return addNode(match[0], null, null);
          }
          const [open, close, kind] = shape;
          const start = pos + open.length;
          let end;
          let label;
          if (stmt[start] === '"') {
            const quote = stmt.indexOf('"', start + 1);
            if (quote < 0) fail(`${where}: a label's quote is not closed`);
            end = stmt.indexOf(close, quote + 1);
            label = stmt.slice(start, quote + 1);
          } else {
            end = closingIndex(stmt, start, open, close);
            label = stmt.slice(start, end);
          }
          if (end < 0) fail(`${where}: "${open}" is not closed with "${close}"`);
          pos = end + close.length;
          skipClass();
          return addNode(match[0], labelText(label, where), kind);
        };
        const readEdge = () => {
          skip();
          const rest = stmt.slice(pos);
          let match = LABELLED_EDGE.exec(rest);
          let token;
          let label = "";
          if (match) {
            token = match[1] + match[3];
            label = match[2];
          } else {
            match = EDGE.exec(rest);
            if (!match) return null;
            token = match[1];
            label = match[2] || "";
          }
          pos += match[0].length;
          return {
            arrow: token.endsWith(">"),
            dashed: token.includes("."),
            thick: token.startsWith("="),
            label: labelText(label, where),
          };
        };
        let from = readNode();
        for (;;) {
          skip();
          if (pos >= stmt.length) break;
          const edge = readEdge();
          if (!edge) fail(`${where}: cannot read "${shorten(stmt.slice(pos), 24)}"`);
          const to = readNode();
          if (graph.edges.length >= LIMITS.edges) fail(`it has more than ${LIMITS.edges} links`);
          graph.edges.push({ from: from.id, to: to.id, ...edge });
          from = to;
        }
      }
    });
    if (graph.nodes.size === 0) fail("there is nothing to draw");
    return graph;
  }

  function nodeSize(node) {
    const lines = wrapWords(node.label, 22, 3);
    const longest = Math.max(...lines.map((line) => line.length));
    let w = clamp(longest * 7 + 24, 48, 190);
    let h = lines.length * 16 + 14;
    if (node.shape === "choice") {
      w = w * 1.5 + 12;
      h = h * 1.5 + 8;
    }
    return { lines, w, h };
  }

  /** A layered layout: longest-path layers, cycles broken by reversing back links, waypoints on
   *  links that skip layers, and a few barycenter sweeps to cut crossings. */
  function layoutDiagram(graph) {
    const nodes = [...graph.nodes.values()];
    const index = new Map(nodes.map((node, i) => [node.id, i]));
    const edges = graph.edges.map((edge, i) => ({ ...edge, i, u: index.get(edge.from), v: index.get(edge.to) }));
    const out = nodes.map(() => []);
    for (const edge of edges) if (edge.u !== edge.v) out[edge.u].push(edge);
    const state = new Array(nodes.length).fill(0);
    const reversed = new Set();
    const visit = (u) => {
      state[u] = 1;
      for (const edge of out[u]) {
        if (state[edge.v] === 1) reversed.add(edge.i);
        else if (state[edge.v] === 0) visit(edge.v);
      }
      state[u] = 2;
    };
    nodes.forEach((_, u) => {
      if (!state[u]) visit(u);
    });
    const links = edges
      .filter((edge) => edge.u !== edge.v)
      .map((edge) => (reversed.has(edge.i) ? { edge, a: edge.v, b: edge.u } : { edge, a: edge.u, b: edge.v }));
    const layer = new Array(nodes.length).fill(0);
    const indegree = new Array(nodes.length).fill(0);
    const next = nodes.map(() => []);
    for (const link of links) {
      indegree[link.b]++;
      next[link.a].push(link.b);
    }
    const queue = nodes.map((_, i) => i).filter((i) => indegree[i] === 0);
    while (queue.length) {
      const u = queue.shift();
      for (const v of next[u]) {
        layer[v] = Math.max(layer[v], layer[u] + 1);
        if (--indegree[v] === 0) queue.push(v);
      }
    }
    const items = nodes.map((node, i) => ({ node, layer: layer[i], up: [], down: [], ...nodeSize(node) }));
    const all = [...items];
    const chains = links.map((link) => {
      const chain = [items[link.a]];
      for (let l = layer[link.a] + 1; l < layer[link.b]; l++) {
        const waypoint = { node: null, layer: l, up: [], down: [], w: 8, h: 8, lines: [] };
        all.push(waypoint);
        chain.push(waypoint);
      }
      chain.push(items[link.b]);
      for (let k = 0; k + 1 < chain.length; k++) {
        chain[k].down.push(chain[k + 1]);
        chain[k + 1].up.push(chain[k]);
      }
      return { link, chain };
    });
    const rows = [];
    for (const item of all) (rows[item.layer] ||= []).push(item);
    for (let l = 0; l < rows.length; l++) rows[l] ||= [];
    const number = () => rows.forEach((row) => row.forEach((item, p) => (item.pos = p)));
    number();
    const center = (list) => (list.length ? list.reduce((sum, item) => sum + item.pos, 0) / list.length : null);
    for (let pass = 0; pass < 6; pass++) {
      const down = pass % 2 === 0;
      for (const row of down ? rows : [...rows].reverse()) {
        const key = new Map(row.map((item) => [item, center(down ? item.up : item.down) ?? item.pos]));
        row.sort((a, b) => key.get(a) - key.get(b));
        row.forEach((item, p) => (item.pos = p));
      }
    }

    // Positions along the flow (main) and across it (cross); turned into x and y at the end.
    const across = graph.direction === "LR" || graph.direction === "RL";
    const mainSize = (item) => (across ? item.w : item.h);
    const crossSize = (item) => (across ? item.h : item.w);
    const labelled = graph.edges.some((edge) => edge.label);
    const mainGap = (across ? 64 : 46) + (labelled ? 22 : 0);
    const crossGap = across ? 16 : 26;
    let main = 0;
    const rowMain = rows.map((row) => Math.max(8, ...row.map(mainSize)));
    const rowStart = rowMain.map((size) => {
      const start = main;
      main += size + mainGap;
      return start;
    });
    const totalMain = main - mainGap;
    const rowCross = rows.map((row) => row.reduce((sum, item) => sum + crossSize(item), 0) + crossGap * Math.max(0, row.length - 1));
    const widest = Math.max(...rowCross);
    rows.forEach((row, l) => {
      let c = (widest - rowCross[l]) / 2;
      for (const item of row) {
        item.main = rowStart[l] + rowMain[l] / 2;
        item.cross = c + crossSize(item) / 2;
        c += crossSize(item) + crossGap;
      }
    });
    const flip = graph.direction === "BT" || graph.direction === "RL";
    const point = (m, c) => {
      const mm = flip ? totalMain - m : m;
      return across ? { x: mm, y: c } : { x: c, y: mm };
    };
    const paths = [];
    for (const { link, chain } of chains) {
      const pts = chain.map((item, k) => {
        if (item.node === null) return { m: item.main, c: item.cross };
        const half = mainSize(item) / 2;
        return { m: k === 0 ? item.main + half : item.main - half, c: item.cross };
      });
      const segments = [];
      for (let k = 0; k + 1 < pts.length; k++) {
        const p = pts[k];
        const q = pts[k + 1];
        const dm = (q.m - p.m) / 2;
        segments.push([point(p.m, p.c), point(p.m + dm, p.c), point(q.m - dm, q.c), point(q.m, q.c)]);
      }
      if (reversed.has(link.edge.i)) {
        segments.reverse();
        for (const seg of segments) seg.reverse();
      }
      paths.push({ edge: link.edge, segments });
    }
    for (const edge of edges) {
      if (edge.u !== edge.v) continue;
      const item = items[edge.u];
      const m = item.main;
      const c = item.cross + crossSize(item) / 2;
      const h = mainSize(item) / 4;
      paths.push({ edge, segments: [[point(m - h, c), point(m - h * 3, c + 34), point(m + h * 3, c + 34), point(m + h, c)]] });
    }
    const boxes = items.map((item) => {
      const p = point(item.main, item.cross);
      return { ...item, x: p.x, y: p.y };
    });
    return { boxes, paths };
  }

  function drawDiagram(doc, graph) {
    const { boxes, paths } = layoutDiagram(graph);
    const parts = [];
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    const grow = (x, y, w = 0, h = 0) => {
      minX = Math.min(minX, x - w / 2);
      maxX = Math.max(maxX, x + w / 2);
      minY = Math.min(minY, y - h / 2);
      maxY = Math.max(maxY, y + h / 2);
    };
    const links = svgEl(doc, "g", { fill: "none", stroke: "currentColor", "stroke-opacity": 0.6 });
    const heads = svgEl(doc, "g", { "fill-opacity": 0.75 });
    const labels = svgEl(doc, "g", { "font-size": 11 });
    for (const { edge, segments } of paths) {
      let d = `M${r1(segments[0][0].x)} ${r1(segments[0][0].y)}`;
      for (const [, c1, c2, q] of segments) {
        d += `C${r1(c1.x)} ${r1(c1.y)} ${r1(c2.x)} ${r1(c2.y)} ${r1(q.x)} ${r1(q.y)}`;
        grow(c1.x, c1.y);
        grow(c2.x, c2.y);
        grow(q.x, q.y);
      }
      links.append(
        svgEl(doc, "path", {
          d,
          "stroke-width": edge.thick ? 2.5 : 1.5,
          "stroke-dasharray": edge.dashed ? "5 4" : null,
        }),
      );
      const [, , c2, end] = segments[segments.length - 1];
      if (edge.arrow) {
        const dx = end.x - c2.x;
        const dy = end.y - c2.y;
        const len = Math.hypot(dx, dy) || 1;
        const ux = dx / len;
        const uy = dy / len;
        const bx = end.x - ux * 8;
        const by = end.y - uy * 8;
        heads.append(
          svgEl(doc, "polygon", {
            points: `${r1(end.x)},${r1(end.y)} ${r1(bx - uy * 4)},${r1(by + ux * 4)} ${r1(bx + uy * 4)},${r1(by - ux * 4)}`,
          }),
        );
      }
      if (edge.label) {
        const [p, c1, cc, q] = segments[Math.floor((segments.length - 1) / 2)];
        const mx = (p.x + 3 * c1.x + 3 * cc.x + q.x) / 8;
        const my = (p.y + 3 * c1.y + 3 * cc.y + q.y) / 8;
        const lines = wrapWords(edge.label, 20, 2);
        const w = Math.max(...lines.map((line) => line.length)) * 6.2 + 10;
        const h = lines.length * 14 + 4;
        const group = svgEl(doc, "g");
        group.append(svgEl(doc, "rect", { x: r1(mx - w / 2), y: r1(my - h / 2), width: r1(w), height: h, rx: 4, class: "cv-bg", fill: "none" }));
        lines.forEach((line, k) => {
          group.append(svgText(doc, mx, my - h / 2 + 13 + k * 14, line, { "text-anchor": "middle", "fill-opacity": 0.85 }));
        });
        labels.append(tip(doc, group, edge.label.replace(/\n/g, " ")));
        grow(mx, my, w, h);
      }
    }
    const shapes = svgEl(doc, "g");
    for (const box of boxes) {
      const { x, y, w, h } = box;
      grow(x, y, w, h);
      const group = svgEl(doc, "g");
      const attrs = { class: "cv-node", fill: "none", stroke: "currentColor", "stroke-opacity": 0.55, "stroke-width": 1.2 };
      if (box.node.shape === "choice") {
        group.append(svgEl(doc, "polygon", { ...attrs, points: `${r1(x)},${r1(y - h / 2)} ${r1(x + w / 2)},${r1(y)} ${r1(x)},${r1(y + h / 2)} ${r1(x - w / 2)},${r1(y)}` }));
      } else {
        const rx = box.node.shape === "round" ? Math.min(h / 2, 16) : 4;
        group.append(svgEl(doc, "rect", { ...attrs, x: r1(x - w / 2), y: r1(y - h / 2), width: r1(w), height: r1(h), rx }));
      }
      box.lines.forEach((line, k) => {
        group.append(svgText(doc, x, y - ((box.lines.length - 1) * 16) / 2 + 4, line, { "text-anchor": "middle", dy: k * 16 }));
      });
      shapes.append(tip(doc, group, box.node.label.replace(/\n/g, " ")));
    }
    parts.push(links, heads, shapes, labels);
    const pad = 8;
    const svg = svgRoot(doc, minX - pad, minY - pad, maxX - minX + pad * 2, maxY - minY + pad * 2, "Diagram");
    svg.append(...parts);
    return svg;
  }

  visuals.addDiagrams({ parse: parseDiagram, draw: drawDiagram });
  return { parseDiagram, drawDiagram };
});
