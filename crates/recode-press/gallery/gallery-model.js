"use strict";

// Plain functions the Pressings gallery uses, kept apart from the page so node can test them.

(function (root) {
  const MINUTE = 60 * 1000;
  const HOUR = 60 * MINUTE;
  const DAY = 24 * HOUR;
  const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  const KINDS = [{ key: "page", label: "Pages" }];
  /** The dashboard values the gallery takes (see pressings-view.js), each a CSS variable here. */
  const THEME_NAMES = [
    "bg", "panel", "card", "text", "muted", "dim", "border", "accent", "accent-soft", "accent-border",
    "accent-ink", "danger", "danger-soft", "radius", "display-tracking", "font-ui", "font-display",
    "mat-tint", "mat-tint-pct", "mat-opacity-pct", "mat-edge", "mat-edge-pct", "mat-radius",
  ];
  const THEME_VALUE_MAX = 300;
  // A colour, length, percentage or font list: never a second declaration, a rule, anything that
  // names a file to load, or an escape that could spell one.
  const UNSAFE_THEME_VALUE = /[;{}<>\\]|@import|\b(?:url|src|image|image-set|cross-fade|expression)\s*\(/i;

  /** "just now", "7 min ago", "3 h ago", "2 days ago", then the date, like "Nov 15". */
  function relativeTime(nowMs, thenMs) {
    const ago = nowMs - thenMs;
    if (ago < MINUTE) return "just now";
    if (ago < HOUR) return `${Math.floor(ago / MINUTE)} min ago`;
    if (ago < DAY) return `${Math.floor(ago / HOUR)} h ago`;
    if (ago < 14 * DAY) {
      const days = Math.floor(ago / DAY);
      return days === 1 ? "1 day ago" : `${days} days ago`;
    }
    const date = new Date(thenMs);
    return `${MONTHS[date.getMonth()]} ${date.getDate()}`;
  }

  /** The line under a card's title: kind, when, and who can see it. */
  function cardMeta(summary, nowMs) {
    return `${summary.kind} · ${relativeTime(nowMs, summary.updated_at_ms)} · private`;
  }

  /** The gallery token from a URL hash of exactly `#token=<64 lowercase hex>`, or null. */
  function tokenFromHash(hash) {
    const match = /^#token=([0-9a-f]{64})$/.exec(typeof hash === "string" ? hash : "");
    return match ? match[1] : null;
  }

  /** The tabs: All first, then each kind that has a pressing. Deleted is added by the page. */
  function tabCounts(response) {
    const counts = (response && response.counts) || {};
    const rows = [{ key: "all", label: "All", count: counts.all || 0 }];
    for (const kind of KINDS) {
      if (counts[kind.key] > 0) rows.push({ key: kind.key, label: kind.label, count: counts[kind.key] });
    }
    return rows;
  }

  /** "light" when a CSS colour (#rgb, #rrggbb or rgb()) is light, "dark" otherwise. */
  function modeFromColor(color) {
    const text = String(color || "").trim();
    let rgb = null;
    const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(text);
    if (hex) {
      const digits = hex[1].length === 3 ? hex[1].replace(/./g, "$&$&") : hex[1];
      rgb = [0, 2, 4].map((i) => parseInt(digits.slice(i, i + 2), 16));
    } else {
      const fn = /^rgba?\(\s*(\d+)[\s,]+(\d+)[\s,]+(\d+)/i.exec(text);
      if (fn) rgb = fn.slice(1, 4).map(Number);
    }
    if (!rgb) return "dark";
    const [r, g, b] = rgb;
    return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255 > 0.5 ? "light" : "dark";
  }

  /** Files from an upload, placed so `index.html` is at the top: a folder's own name is dropped,
   * and a lone HTML file becomes `index.html`. Each item is `{name, relative}`. */
  function placeUploads(items) {
    const paths = items.map((item) => {
      const relative = item.relative || item.name;
      const parts = relative.split("/");
      return parts.length > 1 ? parts.slice(1).join("/") : relative;
    });
    const html = paths.filter((p) => /\.html?$/i.test(p));
    if (!paths.includes("index.html") && html.length === 1) {
      return paths.map((p) => (p === html[0] ? "index.html" : p));
    }
    return paths;
  }

  /**
   * The items of an upload that can be published: no hidden file (.DS_Store) and nothing inside a
   * hidden folder (.git). The same items come back, so whatever they carry stays with them.
   */
  function visibleUploads(items) {
    return items.filter((item) => !(item.relative || item.name).split("/").some((part) => part.startsWith(".")));
  }

  /** A title for an upload: the folder's name, or the first file's name without its extension. */
  function uploadTitle(items) {
    if (!items.length) return "Untitled";
    const first = items[0].relative || items[0].name;
    const folder = first.includes("/") ? first.split("/")[0] : null;
    return folder || first.replace(/\.[^.]+$/, "") || "Untitled";
  }

  /** What a version's row says beside its number: "live" for the live one, then its label. */
  function versionCaption(version, liveNumber) {
    const parts = version.number === liveNumber ? ["live"] : [];
    if (version.label) parts.push(version.label);
    return parts.join(" · ");
  }

  /**
   * A card's preview of a pressing's live version: lazily loaded, with an empty sandbox (no
   * script, form, popup or same-origin access) and out of the tab order.
   */
  function previewFrame(summary, mode) {
    return {
      src: `/p/${encodeURIComponent(summary.id)}/v/${summary.version}/?theme=${mode}`,
      sandbox: "",
      loading: "lazy",
      scrolling: "no",
      tabindex: "-1",
      "aria-hidden": "true",
      title: "",
    };
  }

  /** `value` trimmed when `name` is a theme value the gallery takes and `value` is plain CSS. */
  function themeValue(name, value) {
    if (!THEME_NAMES.includes(name) || typeof value !== "string") return null;
    const text = value.trim();
    if (!text || text.length > THEME_VALUE_MAX || UNSAFE_THEME_VALUE.test(text)) return null;
    return text;
  }

  /** Every theme variable: its value from `vars`, or null to clear it. */
  function themeStyle(vars) {
    const source = vars && typeof vars === "object" ? vars : {};
    return Object.fromEntries(THEME_NAMES.map((name) => [`--${name}`, themeValue(name, source[name])]));
  }

  /**
   * What one theme message from the dashboard changes: the style to set or clear, the mode, and
   * whether the previews and page must be drawn again because `drawnMode` no longer matches.
   * Null when the message carries no values.
   */
  function themeUpdate(vars, drawnMode) {
    if (!vars || typeof vars !== "object") return null;
    const mode = modeFromColor(vars.bg);
    return { style: themeStyle(vars), mode, redraw: mode !== drawnMode };
  }

  const api = {
    relativeTime, cardMeta, tokenFromHash, tabCounts, modeFromColor, placeUploads, uploadTitle,
    versionCaption, visibleUploads, previewFrame, themeValue, themeStyle, themeUpdate, THEME_NAMES,
  };
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.PressingsModel = api;
})(typeof globalThis === "object" ? globalThis : this);
