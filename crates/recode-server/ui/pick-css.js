"use strict";

// Pick and Set, the half without a page: read a stylesheet's source into rules with their file
// lines, work out which rules style an element and which declaration wins, and check a value
// before it is shown, saved or written to a file.
//
// The server checks the same things again before it changes a file (live_ui_css.rs), so this
// file decides what the panel offers, never what is allowed.
//
// Runs in the page (as `RecodePickCss`) and under Node for the tests.
//
// Limits: the reader understands the CSS this project writes: plain rules inside @media,
// @supports, @container and @layer blocks. It skips @keyframes, @font-face and other at-rules,
// and does not read nested rules (CSS nesting). Cascade layers are not ranked.

(function (root, factory) {
  const api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.RecodePickCss = api;
})(typeof globalThis !== "undefined" ? globalThis : this, () => {
  /** The properties the panel sets, each with the control it gets. */
  const EDITABLE = [
    { property: "color", kind: "color" },
    { property: "background-color", kind: "color" },
    { property: "border-color", kind: "color" },
    { property: "font-size", kind: "length" },
    { property: "font-weight", kind: "weight" },
    { property: "line-height", kind: "length" },
    { property: "letter-spacing", kind: "length" },
    { property: "padding", kind: "length" },
    { property: "margin", kind: "length" },
    { property: "gap", kind: "length" },
    { property: "border-width", kind: "length" },
    { property: "border-radius", kind: "length" },
    { property: "width", kind: "length" },
    { property: "height", kind: "length" },
    { property: "opacity", kind: "opacity" },
  ];
  const EDITABLE_PROPERTIES = EDITABLE.map((entry) => entry.property);

  /** The page's stylesheets a picked rule may come from. The panel's own (pick.css) is not one. */
  const EDITABLE_FILES = [
    "dashboard.css",
    "material.css",
    "appearance.css",
    "hover.css",
    "appearance-panel.css",
    "appearance-presets.css",
    "models-panel.css",
    "bots.css",
    "snow.css",
  ];

  const MAX_VALUE_LENGTH = 120;
  const MAX_SELECTOR_LENGTH = 400;
  const MAX_OVERRIDES = 200;
  const GROUP_RULES = new Set(["media", "supports", "container", "layer"]);

  // Shorthands that set an editable property, so "where does this value come from" finds them.
  const SHORTHANDS = {
    "background-color": ["background"],
    "border-color": ["border", "border-top", "border-right", "border-bottom", "border-left"],
    "border-width": ["border", "border-top", "border-right", "border-bottom", "border-left"],
    "font-size": ["font"],
    "font-weight": ["font"],
    "line-height": ["font"],
    gap: [],
  };
  const LONGHANDS = {
    padding: /^padding-(top|right|bottom|left|block|inline)(-start|-end)?$/,
    margin: /^margin-(top|right|bottom|left|block|inline)(-start|-end)?$/,
    gap: /^(row|column)-gap$/,
    "border-radius": /^border-(top|bottom|start|end)-(left|right|start|end)-radius$/,
    "border-color": /^border-(top|right|bottom|left|block|inline)(-start|-end)?-color$/,
    "border-width": /^border-(top|right|bottom|left|block|inline)(-start|-end)?-width$/,
  };

  /** True when a declaration of `declared` changes the editable property `property`. */
  function sets(property, declared) {
    if (declared === property) return true;
    if ((SHORTHANDS[property] || []).includes(declared)) return true;
    return Boolean(LONGHANDS[property]?.test(declared));
  }

  /** Comments out, runs of white space made one space. The form selectors are compared in. */
  function normalizeSelector(text) {
    return text.replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\s+/g, " ").trim();
  }

  /** A key that is the same for a selector as written and as the browser prints it back. */
  function selectorKey(text) {
    return normalizeSelector(text)
      .replace(/["']/g, "")
      .replace(/(^|[^:]):(before|after|first-line|first-letter)\b/gi, "$1::$2")
      .replace(/\s+/g, "")
      .toLowerCase();
  }

  // ---- reading a stylesheet ---------------------------------------------------------------

  /**
   * The style rules in `text`, in source order: `{ selector, line, conditions, nth, declarations }`.
   * `line` is the 1-based line the selector starts on, `conditions` the @media / @supports /
   * @container / @layer blocks around it, and `nth` how many earlier rules have the same
   * selector key. Each declaration is `{ property, value, important, line }`.
   */
  function parseCss(text) {
    const rules = [];
    const seen = new Map();
    let index = 0;
    let line = 1;

    const advance = (to) => {
      for (; index < to; index++) if (text.charCodeAt(index) === 10) line++;
    };

    /** Index just past the string or comment starting at `at`, or `at` when there is none. */
    function skipQuotedOrComment(at) {
      const char = text[at];
      if (char === "/" && text[at + 1] === "*") {
        const end = text.indexOf("*/", at + 2);
        return end < 0 ? text.length : end + 2;
      }
      if (char === '"' || char === "'") {
        let cursor = at + 1;
        while (cursor < text.length && text[cursor] !== char && text[cursor] !== "\n") {
          cursor += text[cursor] === "\\" ? 2 : 1;
        }
        return cursor + 1;
      }
      return at;
    }

    /** From `index`, the text up to (not including) the first of `stops` at nesting depth 0. */
    function readUntil(stops) {
      const start = index;
      let depth = 0;
      while (index < text.length) {
        const skipped = skipQuotedOrComment(index);
        if (skipped !== index) {
          advance(skipped);
          continue;
        }
        const char = text[index];
        if (depth === 0 && stops.includes(char)) break;
        if (char === "(" || char === "[") depth++;
        else if ((char === ")" || char === "]") && depth > 0) depth--;
        advance(index + 1);
      }
      return text.slice(start, index);
    }

    /** Skips a { ... } block whose "{" is at `index`, nested blocks included. */
    function skipBlock() {
      let depth = 0;
      while (index < text.length) {
        const skipped = skipQuotedOrComment(index);
        if (skipped !== index) {
          advance(skipped);
          continue;
        }
        const char = text[index];
        advance(index + 1);
        if (char === "{") depth++;
        else if (char === "}" && --depth === 0) return;
      }
    }

    function lineOfFirstText(prelude, endLine) {
      const stripped = prelude.replace(/\/\*[\s\S]*?\*\//g, (comment) => comment.replace(/[^\n]/g, " "));
      const lead = stripped.length - stripped.trimStart().length;
      const linesAfter = (prelude.slice(lead).match(/\n/g) || []).length;
      return endLine - linesAfter;
    }

    function readDeclarations() {
      const declarations = [];
      advance(index + 1); // the "{"
      while (index < text.length) {
        const startLine = line;
        const chunk = readUntil([";", "}", "{"]);
        const stop = text[index];
        if (stop === "{") {
          skipBlock(); // a nested rule: not read
          continue;
        }
        const clean = chunk.replace(/\/\*[\s\S]*?\*\//g, (comment) => comment.replace(/[^\n]/g, " "));
        const colon = clean.indexOf(":");
        if (colon > 0) {
          const property = clean.slice(0, colon).trim().toLowerCase();
          let value = clean.slice(colon + 1).trim();
          const important = /!\s*important\s*$/i.test(value);
          if (important) value = value.replace(/!\s*important\s*$/i, "").trim();
          const lead = clean.length - clean.trimStart().length;
          const declLine = startLine + (chunk.slice(0, lead).match(/\n/g) || []).length;
          if (/^-?-?[a-z][a-z0-9-]*$/.test(property)) declarations.push({ property, value, important, line: declLine });
        }
        if (stop === ";") advance(index + 1);
        else {
          advance(index + 1); // the "}"
          break;
        }
      }
      return declarations;
    }

    function readRules(conditions, closeOnBrace) {
      while (index < text.length) {
        const prelude = readUntil(["{", ";", "}"]);
        const stop = text[index];
        if (stop === "}" || index >= text.length) {
          if (stop === "}") advance(index + 1);
          if (closeOnBrace) return;
          continue;
        }
        const head = normalizeSelector(prelude);
        if (stop === ";") {
          advance(index + 1); // @import, @charset, @layer a, b;
          continue;
        }
        if (head.startsWith("@")) {
          const name = head.slice(1).split(/[\s(]/)[0].toLowerCase();
          if (GROUP_RULES.has(name)) {
            advance(index + 1);
            readRules([...conditions, head], true);
          } else {
            skipBlock();
          }
          continue;
        }
        if (!head) {
          skipBlock();
          continue;
        }
        const ruleLine = lineOfFirstText(prelude, line);
        const key = selectorKey(head);
        const nth = seen.get(key) || 0;
        seen.set(key, nth + 1);
        rules.push({ selector: head, line: ruleLine, conditions, nth, declarations: readDeclarations() });
      }
    }

    readRules([], false);
    return rules;
  }

  // ---- selectors and the cascade ----------------------------------------------------------

  /** Splits at commas that are not inside brackets or quotes. */
  function splitList(selector) {
    const parts = [];
    let depth = 0;
    let quote = null;
    let start = 0;
    for (let at = 0; at < selector.length; at++) {
      const char = selector[at];
      if (quote) {
        if (char === "\\") at++;
        else if (char === quote) quote = null;
      } else if (char === '"' || char === "'") quote = char;
      else if (char === "(" || char === "[") depth++;
      else if (char === ")" || char === "]") depth--;
      else if (char === "," && depth === 0) {
        parts.push(selector.slice(start, at).trim());
        start = at + 1;
      }
    }
    parts.push(selector.slice(start).trim());
    return parts.filter(Boolean);
  }

  const add = (left, right) => [left[0] + right[0], left[1] + right[1], left[2] + right[2]];
  const compare = (left, right) => left[0] - right[0] || left[1] - right[1] || left[2] - right[2];
  const most = (list) => list.reduce((best, next) => (compare(next, best) > 0 ? next : best), [0, 0, 0]);

  /** The specificity of one complex selector (no top-level commas), as [ids, classes, types]. */
  function specificity(selector) {
    let total = [0, 0, 0];
    let at = 0;
    const ident = () => {
      const match = /^(?:\\.|[\w-])+/.exec(selector.slice(at));
      at += match ? match[0].length : 0;
      return match ? match[0] : "";
    };
    const argument = () => {
      // At "(": returns the text up to the matching ")".
      let depth = 0;
      const start = at + 1;
      for (; at < selector.length; at++) {
        if (selector[at] === "(") depth++;
        else if (selector[at] === ")" && --depth === 0) break;
      }
      at++;
      return selector.slice(start, at - 1);
    };
    while (at < selector.length) {
      const char = selector[at];
      if (char === "#") {
        at++;
        ident();
        total = add(total, [1, 0, 0]);
      } else if (char === ".") {
        at++;
        ident();
        total = add(total, [0, 1, 0]);
      } else if (char === "[") {
        while (at < selector.length && selector[at] !== "]") at += selector[at] === "\\" ? 2 : 1;
        at++;
        total = add(total, [0, 1, 0]);
      } else if (char === ":") {
        const isElement = selector[at + 1] === ":";
        at += isElement ? 2 : 1;
        const name = ident().toLowerCase();
        const args = selector[at] === "(" ? argument() : null;
        if (isElement || ["before", "after", "first-line", "first-letter"].includes(name)) {
          total = add(total, [0, 0, 1]);
        } else if (name === "where") {
          // Adds nothing.
        } else if (["is", "not", "has", "matches"].includes(name) && args !== null) {
          total = add(total, most(splitList(args).map(specificity)));
        } else if (/^nth-(last-)?child$/.test(name) && args && / of /i.test(args)) {
          total = add(add(total, [0, 1, 0]), most(splitList(args.split(/ of /i)[1]).map(specificity)));
        } else {
          total = add(total, [0, 1, 0]);
        }
      } else if (/[a-z_\\-]/i.test(char)) {
        ident();
        total = add(total, [0, 0, 1]);
      } else {
        at++; // combinators, white space, "*"
      }
    }
    return total;
  }

  /**
   * Orders matched declarations as the cascade does, weakest first: !important, then
   * specificity, then source order (`order` is [file index, rule index, declaration index]).
   */
  function cascadeCompare(left, right) {
    if (left.important !== right.important) return left.important ? 1 : -1;
    const bySpecificity = compare(left.specificity, right.specificity);
    if (bySpecificity) return bySpecificity;
    for (let at = 0; at < 3; at++) {
      if (left.order[at] !== right.order[at]) return left.order[at] - right.order[at];
    }
    return 0;
  }

  // ---- values -------------------------------------------------------------------------------

  const UNSAFE_VALUE = /[;{}<>\\!"'`@\n\r]|\/\*|\*\/|url\s*\(|image|expression\s*\(|attr\s*\(|src\s*\(/i;

  /** True when every "(" and "[" is closed, in order: an open one would swallow the stylesheet. */
  function bracketsBalance(text) {
    const open = [];
    for (const char of text) {
      if (char === "(" || char === "[") open.push(char);
      else if (char === ")" && open.pop() !== "(") return false;
      else if (char === "]" && open.pop() !== "[") return false;
    }
    return open.length === 0;
  }

  /** A value the panel may preview, save or send: short, one value, nothing that loads a file. */
  function isSafeValue(value) {
    return (
      typeof value === "string" &&
      value.trim().length > 0 &&
      value.length <= MAX_VALUE_LENGTH &&
      !UNSAFE_VALUE.test(value) &&
      bracketsBalance(value)
    );
  }

  const isEditableProperty = (property) => EDITABLE_PROPERTIES.includes(property);
  const isEditableFile = (file) => EDITABLE_FILES.includes(file);

  function isSafeSelector(selector) {
    return typeof selector === "string" && selector.length > 0 && selector.length <= MAX_SELECTOR_LENGTH && !/[{};@\\]|\/\*/.test(selector);
  }

  /**
   * Adds `delta` to the number in `value` at or just before `caret`, keeping its unit, the way
   * arrow keys nudge a number in a browser's style inspector. Returns null when there is none.
   */
  function nudge(value, caret, delta) {
    // A number that is not part of a name: the 2 in "--space-2" and hex digits are left alone.
    const numbers = [...value.matchAll(/(?<![\w#.-])-?\d*\.?\d+/g)];
    const hit =
      numbers.find((match) => caret >= match.index && caret <= match.index + match[0].length) ||
      numbers.filter((match) => match.index <= caret).pop() ||
      numbers[0];
    if (!hit) return null;
    const decimals = Math.max((hit[0].split(".")[1] || "").length, (String(delta).split(".")[1] || "").length);
    const next = (Number(hit[0]) + delta).toFixed(decimals).replace(/^-0(\.0+)?$/, "0");
    const before = value.slice(0, hit.index);
    return { value: before + next + value.slice(hit.index + hit[0].length), caret: before.length + next.length };
  }

  /**
   * "#rrggbb" for a #hex, rgb()/rgba() or color(srgb …) colour (how browsers report a
   * color-mix() result), or null. Alpha is dropped.
   */
  function toHex(color) {
    const text = String(color || "").trim();
    if (/^#[0-9a-f]{6}$/i.test(text)) return text.toLowerCase();
    if (/^#[0-9a-f]{3}$/i.test(text)) return `#${[...text.slice(1)].map((digit) => digit + digit).join("")}`.toLowerCase();
    const byte = (value) => Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0");
    const rgb = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/i.exec(text);
    if (rgb) return `#${rgb.slice(1, 4).map((part) => byte(Number(part))).join("")}`;
    const srgb = /^color\(\s*srgb\s+([\d.]+)\s+([\d.]+)\s+([\d.]+)/i.exec(text);
    if (srgb) return `#${srgb.slice(1, 4).map((part) => byte(Number(part) * 255)).join("")}`;
    return null;
  }

  /** `span#live-ui-pill.session-state.live-ui-pill`, for an element-like `{ tagName, id, classList }`. */
  function describe(node) {
    const classes = [...(node.classList || [])].filter((name) => !name.startsWith("pick-")).map((name) => `.${name}`);
    return `${String(node.tagName || "").toLowerCase()}${node.id ? `#${node.id}` : ""}${classes.join("")}`;
  }

  // ---- saved styles ("my overrides") ------------------------------------------------------

  /** One rule in one file, as an override names it. */
  const overrideKey = (entry) => `${entry.file}|${selectorKey(entry.selector)}|${entry.nth}|${entry.property}`;

  /**
   * The agent browser, Field, was called Aside, and its rules were named for it (`#aside-view`,
   * `.aside-tab-pill`, `#nav-aside`, `.splitter-aside`). A style saved then names those rules;
   * this gives it the names they have now. The `aside` element itself is left alone.
   */
  function renameAsideSelector(selector) {
    return selector.replace(/([.#])aside-/g, "$1field-").replace(/([.#](?:nav|splitter)-)aside(?![\w-])/g, "$1field");
  }

  /** The overrides in `input` that are well formed, newest copy of each kept, at most 200. */
  function validateOverrides(input) {
    if (!Array.isArray(input)) return [];
    const kept = new Map();
    for (const entry of input) {
      if (!entry || typeof entry !== "object") continue;
      const nth = Number.isSafeInteger(entry.nth) && entry.nth >= 0 && entry.nth < 10000 ? entry.nth : null;
      if (!isEditableFile(entry.file) || !isSafeSelector(entry.selector) || nth === null) continue;
      if (!isEditableProperty(entry.property) || !isSafeValue(entry.value)) continue;
      const selector = normalizeSelector(renameAsideSelector(entry.selector));
      const clean = { file: entry.file, selector, nth, property: entry.property, value: entry.value.trim() };
      kept.delete(overrideKey(clean));
      kept.set(overrideKey(clean), clean);
    }
    return [...kept.values()].slice(-MAX_OVERRIDES);
  }

  return {
    EDITABLE,
    EDITABLE_PROPERTIES,
    EDITABLE_FILES,
    MAX_OVERRIDES,
    parseCss,
    splitList,
    specificity,
    cascadeCompare,
    compareSpecificity: compare,
    strongest: most,
    sets,
    normalizeSelector,
    selectorKey,
    isSafeValue,
    isSafeSelector,
    isEditableProperty,
    isEditableFile,
    nudge,
    toHex,
    describe,
    overrideKey,
    validateOverrides,
  };
});
