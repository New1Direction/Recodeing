/* Charts, diagrams and timelines in the chat, and a card for each page the agent publishes.
 *
 * A reply's fenced block whose language is `chart`, `diagram` (or `mermaid`) or `timeline` is
 * drawn as an SVG picture once its closing fence has arrived. Every part of the picture is made
 * with createElementNS, and the model's words go in with textContent only: they never become
 * markup, and no attribute holds them. Each picture has "Show source", which shows the block as
 * written with its Copy button. A block that cannot be drawn stays a code block, with one plain
 * line above it that says why.
 *
 * The picture and that line sit in a shadow root, so the reply's own Copy (its text) gets the
 * block's source, not the picture's labels.
 *
 * Diagrams are read and laid out in chat-diagrams.js, which loads next and adds itself here.
 * dashboard.js calls wrap() where it renders a fenced block and pressingCard() when a
 * publish_pressing or edit_pressing result arrives. Tested in tests/chat-visuals.test.cjs. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RecodeChatVisuals = factory();
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  const SVG_NS = "http://www.w3.org/2000/svg";
  /** The stylesheet each shadow root links, so the picture follows the dashboard's theme. */
  const STYLESHEET = "/chat-visuals.css";
  /** The most each block may hold. A block over any of them is not drawn, and the line says so. */
  const LIMITS = Object.freeze({
    sourceChars: 20000,
    textChars: 120,
    longTextChars: 240,
    labels: 60,
    series: 8,
    values: 480,
    bars: 160,
    slices: 8,
    nodes: 40,
    edges: 80,
    events: 40,
  });
  const KINDS = { chart: "chart", diagram: "diagram", mermaid: "diagram", timeline: "timeline" };
  const NOUNS = { chart: "Chart", diagram: "Diagram", timeline: "Timeline" };
  /** Rough width of one character at 12 px, for laying text out without measuring it. */
  const CHAR_W = 6.6;

  /** A problem with the block itself; its message is shown to the person. */
  class SpecError extends Error {}
  function fail(message) {
    throw new SpecError(message);
  }

  // ---- small helpers -------------------------------------------------------------------------

  const isObject = (value) => Boolean(value) && typeof value === "object" && !Array.isArray(value);
  const r1 = (n) => Math.round(n * 10) / 10;
  const clamp = (n, lo, hi) => Math.min(hi, Math.max(lo, n));

  /** One line with no control, direction or separator characters. */
  function oneLine(value) {
    return String(value ?? "")
      .replace(/[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]/gu, " ")
      .replace(/\s+/g, " ")
      .trim();
  }

  /** Text from the spec, checked: a string or number, at most `max` characters once cleaned. */
  function specText(value, what, max = LIMITS.textChars) {
    if (value === undefined || value === null) return "";
    if (typeof value === "number" && Number.isFinite(value)) value = String(value);
    if (typeof value !== "string") fail(`${what} is not text`);
    const clean = oneLine(value);
    if (clean.length > max) fail(`${what} is longer than ${max} characters`);
    return clean;
  }

  function shorten(value, max) {
    return value.length > max ? `${value.slice(0, Math.max(1, max - 1)).trimEnd()}…` : value;
  }

  /** Words wrapped into lines of at most `width` characters; at most `maxLines`, the last cut. */
  function wrapWords(value, width, maxLines) {
    const lines = [];
    for (const part of String(value).split("\n")) {
      let line = "";
      for (let word of part.split(" ").filter(Boolean)) {
        while (word.length > width) {
          if (line) lines.push(line);
          lines.push(word.slice(0, width));
          word = word.slice(width);
          line = "";
        }
        if (!line) line = word;
        else if (line.length + 1 + word.length <= width) line += ` ${word}`;
        else {
          lines.push(line);
          line = word;
        }
      }
      if (line || !lines.length) lines.push(line);
    }
    if (lines.length <= maxLines) return lines;
    const kept = lines.slice(0, maxLines);
    const last = kept[maxLines - 1];
    kept[maxLines - 1] = `${last.length >= width ? last.slice(0, width - 1).trimEnd() : last}…`;
    return kept;
  }

  function formatNumber(value) {
    const abs = Math.abs(value);
    const round = (n) => String(Math.round(n * 100) / 100);
    if (abs >= 1e12) return `${round(value / 1e12)}T`;
    if (abs >= 1e9) return `${round(value / 1e9)}B`;
    if (abs >= 1e6) return `${round(value / 1e6)}M`;
    if (abs >= 1e4) return `${round(value / 1e3)}k`;
    return round(value);
  }

  function parseJson(source) {
    try {
      return JSON.parse(source);
    } catch (error) {
      return fail(`it is not valid JSON (${shorten(oneLine(error.message), 90)})`);
    }
  }

  // ---- building SVG ----------------------------------------------------------------------------

  /** An SVG element. Attribute names are this file's own and values are numbers or fixed words. */
  function svgEl(doc, name, attrs) {
    const node = doc.createElementNS(SVG_NS, name);
    if (attrs) {
      for (const [key, value] of Object.entries(attrs)) {
        if (value !== undefined && value !== null) node.setAttribute(key, String(value));
      }
    }
    return node;
  }

  function svgText(doc, x, y, content, attrs) {
    const node = svgEl(doc, "text", { x: r1(x), y: r1(y), ...attrs });
    node.textContent = content;
    return node;
  }

  /** A hover tooltip (and an accessible name) for `node`. */
  function tip(doc, node, content) {
    const title = svgEl(doc, "title");
    title.textContent = content;
    node.append(title);
    return node;
  }

  function svgRoot(doc, x, y, width, height, name) {
    const svg = svgEl(doc, "svg", {
      viewBox: `${r1(x)} ${r1(y)} ${r1(width)} ${r1(height)}`,
      width: Math.ceil(width),
      height: Math.ceil(height),
      role: "img",
      class: "cv-svg",
      "font-size": 12,
      fill: "currentColor",
    });
    return tip(doc, svg, name);
  }

  const seriesClass = (index) => `cv-c${(index % LIMITS.series) + 1}`;

  // ---- charts ----------------------------------------------------------------------------------

  const CHART_TYPES = ["bar", "line", "pie", "donut"];

  function parseChart(source) {
    const spec = parseJson(source);
    if (!isObject(spec)) fail("a chart is a JSON object with labels and series");
    const type = spec.type === undefined ? "bar" : spec.type;
    if (!CHART_TYPES.includes(type)) fail("type must be bar, line, pie or donut");
    const title = specText(spec.title, "the title");
    const units = specText(spec.units, "units", 24);
    if (!Array.isArray(spec.labels) || spec.labels.length === 0) fail("labels must be a list");
    if (spec.labels.length > LIMITS.labels) {
      fail(`it has ${spec.labels.length} labels; the most is ${LIMITS.labels}`);
    }
    const labels = spec.labels.map((label, i) => specText(label, `label ${i + 1}`));
    let rawSeries = spec.series;
    if (rawSeries === undefined && spec.values !== undefined) rawSeries = [{ values: spec.values }];
    if (isObject(rawSeries)) rawSeries = [rawSeries];
    if (!Array.isArray(rawSeries) || rawSeries.length === 0) {
      fail('series must be a list of {"name", "values"}');
    }
    if (rawSeries.length > LIMITS.series) {
      fail(`it has ${rawSeries.length} series; the most is ${LIMITS.series}`);
    }
    if (rawSeries.length * labels.length > LIMITS.values) {
      fail(`it has ${rawSeries.length * labels.length} values; the most is ${LIMITS.values}`);
    }
    const series = rawSeries.map((item, s) => {
      if (!isObject(item) || !Array.isArray(item.values)) fail(`series ${s + 1} has no values list`);
      const name = specText(item.name, `the name of series ${s + 1}`) || `Series ${s + 1}`;
      if (item.values.length !== labels.length) {
        fail(`series ${s + 1} has ${item.values.length} values for ${labels.length} labels`);
      }
      const values = item.values.map((value, i) => {
        if (value === null && type !== "pie" && type !== "donut") return null;
        if (typeof value !== "number" || !Number.isFinite(value)) {
          fail(`value ${i + 1} of series ${s + 1} is not a number`);
        }
        return value;
      });
      return { name, values };
    });
    if (type === "pie" || type === "donut") {
      if (series.length > 1) fail(`a ${type} chart shows one series`);
      if (labels.length > LIMITS.slices) {
        fail(`a ${type} chart shows at most ${LIMITS.slices} slices; put the rest in "Other"`);
      }
      if (series[0].values.some((v) => v < 0)) fail(`a ${type} chart cannot show negative values`);
      if (!series[0].values.some((v) => v > 0)) fail(`a ${type} chart needs a value above zero`);
    } else {
      if (!series.some((item) => item.values.some((v) => v !== null))) fail("every value is null");
      if (type === "bar" && series.length * labels.length > LIMITS.bars) {
        fail(`a bar chart shows at most ${LIMITS.bars} bars; use a line chart`);
      }
    }
    return { type, title, units, labels, series };
  }

  function niceStep(range, count) {
    const raw = range / Math.max(1, count);
    const power = 10 ** Math.floor(Math.log10(raw));
    const f = raw / power;
    return (f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 ? 2.5 : f <= 5 ? 5 : 10) * power;
  }

  function niceScale(min, max) {
    if (min === max) {
      const pad = Math.abs(min) / 10 || 1;
      if (min !== 0) {
        min -= pad;
        max += pad;
      } else max = 1;
    }
    const step = niceStep(max - min, 4);
    const lo = Math.floor(min / step) * step;
    const hi = Math.ceil(max / step) * step;
    const ticks = [];
    for (let i = 0; i <= Math.round((hi - lo) / step); i++) ticks.push(Number((lo + i * step).toPrecision(12)));
    return { lo, hi, ticks };
  }

  /** The chart's heading and legend, from the top; returns the y where the plot may start. */
  function drawHeading(doc, svg, width, chart) {
    let y = 4;
    if (chart.title) {
      svg.append(svgText(doc, 0, y + 14, shorten(chart.title, 80), { "font-size": 14, "font-weight": 600 }));
      y += 24;
    }
    if (chart.series.length > 1) {
      let x = 0;
      y += 4;
      chart.series.forEach((item, s) => {
        const name = shorten(item.name, 28);
        const w = 16 + name.length * CHAR_W + 14;
        if (x > 0 && x + w > width) {
          x = 0;
          y += 18;
        }
        svg.append(svgEl(doc, "rect", { x, y: y + 1, width: 10, height: 10, rx: 2, class: seriesClass(s), fill: "currentColor" }));
        const text = svgText(doc, x + 15, y + 10, name, { "fill-opacity": 0.85 });
        svg.append(name === item.name ? text : tip(doc, text, item.name));
        x += w;
      });
      y += 20;
    }
    return y;
  }

  /** A bar with a rounded end away from the baseline. */
  function barPath(x, w, yValue, yBase) {
    const h = Math.abs(yBase - yValue);
    const r = Math.min(4, w / 2, h);
    const up = yValue < yBase;
    const edge = up ? yValue + r : yValue - r;
    return [
      `M${r1(x)} ${r1(yBase)}V${r1(edge)}`,
      `Q${r1(x)} ${r1(yValue)} ${r1(x + r)} ${r1(yValue)}`,
      `H${r1(x + w - r)}`,
      `Q${r1(x + w)} ${r1(yValue)} ${r1(x + w)} ${r1(edge)}`,
      `V${r1(yBase)}Z`,
    ].join("");
  }

  function drawAxesChart(doc, chart) {
    const width = 560;
    const svg = svgRoot(doc, 0, 0, width, 10, chart.title || `${chart.type} chart`);
    let top = drawHeading(doc, svg, width, chart);
    const values = chart.series.flatMap((item) => item.values.filter((v) => v !== null));
    let min = Math.min(...values);
    let max = Math.max(...values);
    if (chart.type === "bar") {
      min = Math.min(0, min);
      max = Math.max(0, max);
    }
    const scale = niceScale(min, max);
    const tickLabels = scale.ticks.map(formatNumber);
    const left = clamp(Math.max(...tickLabels.map((t) => t.length)) * CHAR_W + 10, 28, 90);
    if (chart.units) {
      svg.append(svgText(doc, 0, top + 10, shorten(chart.units, 24), { "font-size": 11, "fill-opacity": 0.65 }));
      top += 16;
    }
    const plotTop = top + 6;
    const plotHeight = 190;
    const plotBottom = plotTop + plotHeight;
    const right = width - 6;
    const y = (v) => plotBottom - ((v - scale.lo) / (scale.hi - scale.lo)) * plotHeight;
    const grid = svgEl(doc, "g", { stroke: "currentColor", "stroke-width": 1 });
    scale.ticks.forEach((tick, i) => {
      const ty = y(tick);
      grid.append(svgEl(doc, "line", { x1: left, x2: right, y1: r1(ty), y2: r1(ty), "stroke-opacity": tick === 0 ? 0.45 : 0.12 }));
      svg.append(svgText(doc, left - 6, ty + 4, tickLabels[i], { "text-anchor": "end", "font-size": 11, "fill-opacity": 0.65 }));
    });
    svg.append(grid);

    const n = chart.labels.length;
    const band = (right - left) / n;
    const unit = chart.units ? ` ${chart.units}` : "";
    const longest = Math.min(18, Math.max(...chart.labels.map((l) => l.length)));
    const every = Math.max(1, Math.ceil((longest * CHAR_W + 8) / band));
    const fits = Math.max(2, Math.floor((band * every - 6) / CHAR_W));
    chart.labels.forEach((label, i) => {
      if (i % every !== 0) return;
      const shown = shorten(label, fits);
      const node = svgText(doc, left + band * (i + 0.5), plotBottom + 16, shown, { "text-anchor": "middle", "font-size": 11, "fill-opacity": 0.75 });
      svg.append(shown === label ? node : tip(doc, node, label));
    });

    const describe = (i, s, v) =>
      `${chart.labels[i] || `Point ${i + 1}`} · ${chart.series[s].name}: ${formatNumber(v)}${unit}`;
    if (chart.type === "bar") {
      const count = chart.series.length;
      const group = band * 0.72;
      const barW = Math.max(1, (group - (count - 1) * 2) / count);
      const base = y(Math.max(scale.lo, Math.min(0, scale.hi)));
      chart.series.forEach((item, s) => {
        const marks = svgEl(doc, "g", { class: seriesClass(s), fill: "currentColor" });
        item.values.forEach((v, i) => {
          if (v === null) return;
          const x = left + band * i + (band - group) / 2 + s * (barW + 2);
          const yv = y(v);
          if (Math.abs(yv - base) < 0.5) return;
          marks.append(tip(doc, svgEl(doc, "path", { d: barPath(x, barW, yv, base) }), describe(i, s, v)));
        });
        svg.append(marks);
      });
    } else {
      const showDots = n <= 24;
      chart.series.forEach((item, s) => {
        const marks = svgEl(doc, "g", { class: seriesClass(s) });
        let d = "";
        let pen = false;
        item.values.forEach((v, i) => {
          if (v === null) {
            pen = false;
            return;
          }
          d += `${pen ? "L" : "M"}${r1(left + band * (i + 0.5))} ${r1(y(v))}`;
          pen = true;
        });
        marks.append(
          tip(doc, svgEl(doc, "path", { d, fill: "none", stroke: "currentColor", "stroke-width": 2, "stroke-linejoin": "round", "stroke-linecap": "round" }), item.name),
        );
        if (showDots) {
          item.values.forEach((v, i) => {
            if (v === null) return;
            const dot = svgEl(doc, "circle", { cx: r1(left + band * (i + 0.5)), cy: r1(y(v)), r: 4, fill: "currentColor", class: "cv-ring", "stroke-width": 1.5 });
            marks.append(tip(doc, dot, describe(i, s, v)));
          });
        }
        svg.append(marks);
      });
    }
    const height = plotBottom + 26;
    svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
    svg.setAttribute("height", String(height));
    return svg;
  }

  function polar(cx, cy, r, angle) {
    return `${r1(cx + r * Math.cos(angle))} ${r1(cy + r * Math.sin(angle))}`;
  }

  function drawPie(doc, chart) {
    const width = 560;
    const svg = svgRoot(doc, 0, 0, width, 10, chart.title || `${chart.type} chart`);
    const top = drawHeading(doc, svg, width, chart);
    const values = chart.series[0].values;
    const total = values.reduce((sum, v) => sum + v, 0);
    const r = 100;
    const inner = chart.type === "donut" ? 60 : 0;
    const cx = 110;
    const cy = top + 8 + r;
    const unit = chart.units ? ` ${chart.units}` : "";
    let angle = -Math.PI / 2;
    values.forEach((v, i) => {
      const share = v / total;
      const label = `${chart.labels[i]}: ${formatNumber(v)}${unit} (${Math.round(share * 1000) / 10}%)`;
      const cls = `${seriesClass(i)} cv-gap`;
      if (share <= 0) return;
      let mark;
      if (share >= 0.99999) {
        mark = inner
          ? svgEl(doc, "circle", { cx, cy, r: (r + inner) / 2, fill: "none", stroke: "currentColor", "stroke-width": r - inner, class: seriesClass(i) })
          : svgEl(doc, "circle", { cx, cy, r, fill: "currentColor", class: seriesClass(i) });
      } else {
        const end = angle + share * Math.PI * 2;
        const large = share > 0.5 ? 1 : 0;
        const d = inner
          ? `M${polar(cx, cy, r, angle)}A${r} ${r} 0 ${large} 1 ${polar(cx, cy, r, end)}L${polar(cx, cy, inner, end)}A${inner} ${inner} 0 ${large} 0 ${polar(cx, cy, inner, angle)}Z`
          : `M${cx} ${r1(cy)}L${polar(cx, cy, r, angle)}A${r} ${r} 0 ${large} 1 ${polar(cx, cy, r, end)}Z`;
        mark = svgEl(doc, "path", { d, fill: "currentColor", class: cls, "stroke-width": 2, "stroke-linejoin": "round" });
        angle = end;
      }
      svg.append(tip(doc, mark, label));
    });
    if (inner) {
      svg.append(svgText(doc, cx, cy + 6, formatNumber(total), { "text-anchor": "middle", "font-size": 18, "font-weight": 600 }));
      if (chart.units) svg.append(svgText(doc, cx, cy + 22, shorten(chart.units, 14), { "text-anchor": "middle", "font-size": 11, "fill-opacity": 0.65 }));
    }
    const rows = chart.labels.length;
    const legendTop = cy - (rows * 22) / 2;
    chart.labels.forEach((name, i) => {
      const ly = legendTop + i * 22;
      const share = values[i] / total;
      svg.append(svgEl(doc, "rect", { x: 250, y: r1(ly + 2), width: 10, height: 10, rx: 2, class: seriesClass(i), fill: "currentColor" }));
      const shown = shorten(name, 26);
      const line = svgText(doc, 266, ly + 11, shown, { "fill-opacity": 0.9 });
      const tail = svgEl(doc, "tspan", { "fill-opacity": 0.6 });
      tail.textContent = `  ${formatNumber(values[i])}${unit} · ${Math.round(share * 1000) / 10}%`;
      line.append(tail);
      svg.append(shown === name ? line : tip(doc, line, name));
    });
    const height = Math.max(cy + r + 8, legendTop + rows * 22 + 8);
    svg.setAttribute("viewBox", `0 0 ${width} ${r1(height)}`);
    svg.setAttribute("height", String(Math.ceil(height)));
    return svg;
  }

  function drawChart(doc, chart) {
    return chart.type === "pie" || chart.type === "donut" ? drawPie(doc, chart) : drawAxesChart(doc, chart);
  }

  // ---- timelines -------------------------------------------------------------------------------

  function parseTimeline(source) {
    const spec = parseJson(source);
    let title = "";
    let events = spec;
    if (isObject(spec)) {
      title = specText(spec.title, "the title");
      events = spec.events;
    }
    if (!Array.isArray(events) || events.length === 0) {
      fail('a timeline is a JSON list of {"when", "what"}');
    }
    if (events.length > LIMITS.events) fail(`it has ${events.length} events; the most is ${LIMITS.events}`);
    return {
      title,
      events: events.map((item, i) => {
        if (!isObject(item)) fail(`event ${i + 1} is not an object with "when" and "what"`);
        const when = specText(item.when, `"when" of event ${i + 1}`, 60);
        const what = specText(item.what, `"what" of event ${i + 1}`, LIMITS.longTextChars);
        if (!when && !what) fail(`event ${i + 1} has neither "when" nor "what"`);
        return { when, what };
      }),
    };
  }

  function drawTimeline(doc, timeline) {
    const width = 560;
    const svg = svgRoot(doc, 0, 0, width, 10, timeline.title || "Timeline");
    let y = 4;
    if (timeline.title) {
      svg.append(svgText(doc, 0, y + 14, shorten(timeline.title, 80), { "font-size": 14, "font-weight": 600 }));
      y += 28;
    }
    const rail = svgEl(doc, "line", { x1: 8, x2: 8, stroke: "currentColor", "stroke-opacity": 0.25, "stroke-width": 2 });
    svg.append(rail);
    const firstDot = y + 8;
    let lastDot = firstDot;
    for (const event of timeline.events) {
      lastDot = y + 8;
      svg.append(svgEl(doc, "circle", { cx: 8, cy: r1(lastDot), r: 5, class: "cv-c1 cv-ring", fill: "currentColor", "stroke-width": 2 }));
      let line = y + 12;
      if (event.when) {
        svg.append(svgText(doc, 24, line, shorten(event.when, 60), { "font-weight": 600, "fill-opacity": 0.7 }));
        line += 18;
      }
      const lines = event.what ? wrapWords(event.what, 72, 4) : [];
      const group = svgEl(doc, "g", { "font-size": 13 });
      lines.forEach((text, k) => group.append(svgText(doc, 24, line + k * 17, text)));
      if (lines.length) svg.append(tip(doc, group, event.what));
      y = line + Math.max(0, lines.length - 1) * 17 + 18;
    }
    rail.setAttribute("y1", String(r1(firstDot)));
    rail.setAttribute("y2", String(r1(lastDot)));
    svg.setAttribute("viewBox", `0 0 ${width} ${r1(y)}`);
    svg.setAttribute("height", String(Math.ceil(y)));
    return svg;
  }

  // ---- the chat's side -------------------------------------------------------------------------

  /** chat-diagrams.js's reader and drawer, once it has loaded. */
  let diagrams = null;
  /** Called once by chat-diagrams.js; later calls are ignored. */
  function addDiagrams(reader) {
    if (!diagrams && typeof reader?.parse === "function" && typeof reader.draw === "function") {
      diagrams = { parse: reader.parse, draw: reader.draw };
    }
  }
  /** The helpers chat-diagrams.js builds with. */
  const parts = Object.freeze({
    LIMITS,
    fail,
    oneLine,
    r1,
    clamp,
    shorten,
    wrapWords,
    svgEl,
    svgText,
    svgRoot,
    tip,
  });

  /** `chart`, `diagram` or `timeline` for a fence's language, else null. */
  function kindOf(lang) {
    const word = String(lang || "").trim().split(/\s+/)[0].toLowerCase();
    return Object.prototype.hasOwnProperty.call(KINDS, word) ? KINDS[word] : null;
  }

  /** The SVG for a block, or a SpecError saying why it cannot be drawn. */
  function draw(kind, source, doc) {
    if (source.length > LIMITS.sourceChars) {
      fail(`the block is longer than ${LIMITS.sourceChars} characters`);
    }
    if (kind === "chart") return drawChart(doc, parseChart(source));
    if (kind === "diagram") {
      if (!diagrams) fail("the diagram reader (chat-diagrams.js) did not load");
      return diagrams.draw(doc, diagrams.parse(source));
    }
    return drawTimeline(doc, parseTimeline(source));
  }

  /** A box whose contents sit in a shadow root that links the visuals' stylesheet. */
  function isolate(doc, className, nodes) {
    const host = doc.createElement("div");
    host.className = className;
    let target = host;
    if (typeof host.attachShadow === "function") {
      target = host.attachShadow({ mode: "open" });
      const link = doc.createElement("link");
      link.setAttribute("rel", "stylesheet");
      link.setAttribute("href", STYLESHEET);
      target.append(link);
    }
    target.append(...nodes);
    return host;
  }

  /**
   * The picture for a fenced block, with the block itself (its Copy button and code) kept behind
   * "Show source"; or, when it cannot be drawn, the block under one line saying why. Null when the
   * language is not one this draws. `block` is the page's own code block element.
   */
  function wrap(block, lang, source) {
    const kind = kindOf(lang);
    if (!kind || !block) return null;
    const doc = block.ownerDocument || globalThis.document;
    if (!doc || typeof doc.createElementNS !== "function") return null;
    const box = doc.createElement("div");
    let svg;
    try {
      svg = draw(kind, String(source ?? ""), doc);
    } catch (error) {
      const reason = error instanceof SpecError ? error.message : "something went wrong while drawing it";
      box.className = "chat-visual is-invalid";
      const line = doc.createElement("p");
      line.className = "cv-error";
      line.textContent = shorten(oneLine(`${NOUNS[kind]} not drawn: ${reason}.`), 240);
      box.append(isolate(doc, "chat-visual-note", [line]), block);
      return box;
    }
    box.className = `chat-visual is-${kind}`;
    const bar = doc.createElement("div");
    bar.className = "chat-visual-bar";
    // A button input's label stays out of the reply's text, as the Copy button's does.
    const toggle = doc.createElement("input");
    toggle.type = "button";
    toggle.className = "entry-action-btn";
    toggle.value = "Show source";
    toggle.setAttribute("aria-expanded", "false");
    block.hidden = true;
    toggle.addEventListener("click", () => {
      block.hidden = !block.hidden;
      toggle.value = block.hidden ? "Show source" : "Hide source";
      toggle.setAttribute("aria-expanded", String(!block.hidden));
    });
    bar.append(toggle);
    box.append(isolate(doc, "chat-visual-figure", [svg]), bar, block);
    return box;
  }

  const PRESSING_TOOLS = new Set(["publish_pressing", "edit_pressing"]);
  const PRESSING_ID = /^[a-z2-7]{26}$/;
  const PAGE_URL = /^http:\/\/127\.0\.0\.1:(\d{1,5})\/p\/([a-z2-7]{26})\/v\/(\d{1,9})\/$/;

  /**
   * What a Pressings tool result says was published: the tool's data when the event carries it
   * (a live turn), else the JSON at the start of its text (a saved chat opened again). Null for
   * any other tool or anything that does not check out.
   */
  function readPressing(tool, resultText) {
    if (!isObject(tool) || !PRESSING_TOOLS.has(tool.name)) return null;
    let data = isObject(tool.data) ? tool.data : null;
    if (!data && typeof resultText === "string" && resultText.startsWith("{")) {
      const end = resultText.indexOf("\n}");
      try {
        data = JSON.parse(end > 0 ? resultText.slice(0, end + 2) : resultText);
      } catch {
        data = null;
      }
    }
    if (!isObject(data) || typeof data.id !== "string" || !PRESSING_ID.test(data.id)) return null;
    if (!Number.isSafeInteger(data.version) || data.version < 1) return null;
    const title = typeof data.title === "string" ? shorten(oneLine(data.title), 200) : "";
    let local = null;
    const url = isObject(data.url) ? data.url.local : null;
    const match = typeof url === "string" ? PAGE_URL.exec(url) : null;
    if (match && match[2] === data.id && Number(match[3]) === data.version) {
      const port = Number(match[1]);
      if (port > 0 && port < 65536) local = url;
    }
    return { id: data.id, version: data.version, title, local };
  }

  /**
   * A chat card for a page the agent published: its title and version, the page in a sandboxed
   * frame, and "Open full size", which opens the gallery. Null when `tool` is not a Pressings
   * publish. `options`: `{openGallery, document, pageHost}`.
   */
  function pressingCard(tool, resultText, options = {}) {
    const info = readPressing(tool, resultText);
    if (!info) return null;
    const doc = options.document || globalThis.document;
    if (!doc) return null;
    const host = options.pageHost ?? globalThis.location?.hostname ?? "";
    const card = doc.createElement("article");
    card.className = "entry status chat-pressing";
    const head = doc.createElement("div");
    head.className = "chat-pressing-head";
    const kind = doc.createElement("span");
    kind.className = "chat-pressing-kind";
    kind.textContent = "Published a page";
    const title = doc.createElement("strong");
    title.className = "chat-pressing-title";
    title.textContent = info.title || "Untitled page";
    const version = doc.createElement("span");
    version.className = "chat-pressing-version";
    version.textContent = `version ${info.version}`;
    head.append(kind, title, version);
    card.append(head);
    // Pages allow framing only from 127.0.0.1, so the preview shows only there.
    if (info.local && host === "127.0.0.1") {
      const frame = doc.createElement("iframe");
      frame.className = "chat-pressing-frame";
      // Set before src, so the first load is sandboxed too. Scripts only: no same origin, no
      // top navigation, no pop-ups, no forms.
      frame.setAttribute("sandbox", "allow-scripts");
      frame.setAttribute("referrerpolicy", "no-referrer");
      frame.setAttribute("loading", "lazy");
      frame.setAttribute("title", "Preview of the published page");
      frame.setAttribute("src", info.local);
      card.append(frame);
    } else {
      const note = doc.createElement("p");
      note.className = "chat-pressing-note";
      note.textContent = info.local
        ? "The preview shows only when the dashboard is open at 127.0.0.1 on the Mac that runs Recodeing."
        : "No preview: the Pressings server was not running when the page was published.";
      card.append(note);
    }
    const open = doc.createElement("button");
    open.type = "button";
    open.className = "chat-pressing-open";
    open.textContent = "Open full size";
    open.addEventListener("click", () => options.openGallery?.(info));
    card.append(open);
    return card;
  }

  return {
    LIMITS,
    kindOf,
    parseChart,
    parseTimeline,
    readPressing,
    wrap,
    pressingCard,
    parts,
    addDiagrams,
  };
});
