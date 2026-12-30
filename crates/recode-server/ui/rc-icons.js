"use strict";
// Custom 1.6px-stroke monochrome SVG icon system (`rc-icons.js`).
// Built 100% via `document.createElementNS` (pure DOM construction) to match the architectural
// monochrome stroke geometry across Recodeing's rail, topbar, modals, and receipts.
(() => {
  const NS = "http://www.w3.org/2000/svg";

  // Each entry is a list of SVG path `d` strings drawn on a 24x24 grid at 1.6px stroke.
  const GLYPHS = {
    studio: ["M12 3.5l2.2 6.3 6.3 2.2-6.3 2.2L12 20.5l-2.2-6.3-6.3-2.2 6.3-2.2z"],
    plus: ["M12 5.5v13", "M5.5 12h13"],
    send: ["M12 18.6V5.4", "M6.2 11.2L12 5.4l5.8 5.8"],
    more: ["M5.2 12a.9.9 0 1 0 1.8 0 .9.9 0 1 0-1.8 0", "M11.1 12a.9.9 0 1 0 1.8 0 .9.9 0 1 0-1.8 0", "M17 12a.9.9 0 1 0 1.8 0 .9.9 0 1 0-1.8 0"],
    voice: ["M12 4a3 3 0 0 1 3 3v4a3 3 0 0 1-6 0V7a3 3 0 0 1 3-3z", "M6 11.5a6 6 0 0 0 12 0", "M12 17.5V20"],
    "new-app": [
      "M5.5 4h13A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 18.5v-13A1.5 1.5 0 0 1 5.5 4z",
      "M12 8.2v7.6",
      "M8.2 12h7.6",
    ],
    bolt: ["M13.2 3.5L5.8 13.4h5.4l-1 7.1 8-9.9h-5.4z"],
    split: [
      "M4.5 5h15A1.5 1.5 0 0 1 21 6.5v11a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5v-11A1.5 1.5 0 0 1 4.5 5z",
      "M12 5v14",
    ],
    camera: [
      "M4 8.5A2 2 0 0 1 6 6.5h2l1.4-2h5.2l1.4 2h2a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2z",
      "M12 9.3a3.2 3.2 0 1 0 0 6.4 3.2 3.2 0 0 0 0-6.4z",
    ],
    image: [
      "M4.5 5h15A1.5 1.5 0 0 1 21 6.5v11a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5v-11A1.5 1.5 0 0 1 4.5 5z",
      "M8.5 10a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3z",
      "M21 15.5l-4.8-4.5L7 19",
    ],
    cloud: ["M6.8 18.5h10.6a4 4 0 0 0 .6-7.95A5.5 5.5 0 0 0 7.3 9.2 3.8 3.8 0 0 0 6.8 18.5z"],
    users: [
      "M9 11.5a3 3 0 1 0 0-6 3 3 0 0 0 0 6z",
      "M3.8 19a5.2 5.2 0 0 1 10.4 0",
      "M16.5 11.8a2.3 2.3 0 1 0 0-4.6 2.3 2.3 0 0 0 0 4.6z",
      "M16.5 14.3a4.3 4.3 0 0 1 3.8 4.7",
    ],
    chat: ["M5 5.5h14a1.5 1.5 0 0 1 1.5 1.5v8a1.5 1.5 0 0 1-1.5 1.5h-7.5L7 20v-3.5H5A1.5 1.5 0 0 1 3.5 15V7A1.5 1.5 0 0 1 5 5.5z"],
    phone: [
      "M8.2 3.5h7.6A1.7 1.7 0 0 1 17.5 5.2v13.6a1.7 1.7 0 0 1-1.7 1.7H8.2a1.7 1.7 0 0 1-1.7-1.7V5.2a1.7 1.7 0 0 1 1.7-1.7z",
      "M11 17.6h2",
    ],
    desktop: [
      "M4.5 4.5h15A1.5 1.5 0 0 1 21 6v9.5a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 15.5V6a1.5 1.5 0 0 1 1.5-1.5z",
      "M8.5 20h7",
      "M12 17v3",
    ],
    pin: [
      "M12 3.5l7 3v5.4c0 4.5-3 7.5-7 8.8-4-1.3-7-4.3-7-8.8V6.5z",
      "M9 12.2l2 2 4-4.2",
    ],
    plug: [
      "M9 3.5v4",
      "M15 3.5v4",
      "M6.5 7.5h11v3a5.5 5.5 0 0 1-11 0z",
      "M12 16v4.5",
    ],
    compass: [
      "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z",
      "M15.6 8.4l-2.1 5.1-5.1 2.1 2.1-5.1z",
    ],
    book: [
      "M5.5 4.5h11A2 2 0 0 1 18.5 6.5v13H7.5a2 2 0 0 1-2-2z",
      "M5.5 17.5a2 2 0 0 1 2-2h11",
    ],
    ship: ["M12 16V4.8", "M7.5 9.3L12 4.8l4.5 4.5", "M5 19.5h14"],
    update: [
      "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z",
      "M12 15.8V8.2",
      "M8.8 11.4L12 8.2l3.2 3.2",
    ],
    refresh: ["M20 11a8 8 0 1 0-2.1 5.4", "M20 6.2V11h-4.8"],
    undo: ["M8.5 7L4 11.5 8.5 16", "M4.5 11.5h9a5 5 0 0 1 0 10H11"],
    redo: ["M15.5 7l4.5 4.5-4.5 4.5", "M19.5 11.5h-9a5 5 0 0 0 0 10H13"],
    database: [
      "M5 6.5c0-1.4 3.1-2.5 7-2.5s7 1.1 7 2.5-3.1 2.5-7 2.5-7-1.1-7-2.5z",
      "M5 6.5v11c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5v-11",
      "M5 12c0 1.4 3.1 2.5 7 2.5s7-1.1 7-2.5",
    ],
    target: [
      "M12 4.5a7.5 7.5 0 1 0 0 15 7.5 7.5 0 0 0 0-15z",
      "M12 9.8a2.2 2.2 0 1 0 0 4.4 2.2 2.2 0 0 0 0-4.4z",
      "M12 2.5v2",
      "M12 19.5v2",
      "M2.5 12h2",
      "M19.5 12h2",
    ],
    eye: [
      "M2.8 12S6.2 6.5 12 6.5 21.2 12 21.2 12 17.8 17.5 12 17.5 2.8 12 2.8 12z",
      "M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5z",
    ],
    wrench: ["M14.7 6.3a4 4 0 0 0 3 6.7l-7.9 7.9a1.8 1.8 0 0 1-2.6-2.6l7.9-7.9a4 4 0 0 0-.4-4.1z"],
    globe: [
      "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z",
      "M3.5 12h17",
      "M12 3.5c2.7 2.6 2.7 14.4 0 17",
      "M12 3.5c-2.7 2.6-2.7 14.4 0 17",
    ],
    folder: ["M3.5 8a2 2 0 0 1 2-2h3.6l2 2.2h7.4a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"],
    key: ["M8.5 8.2a3.8 3.8 0 1 0 0 7.6 3.8 3.8 0 0 0 0-7.6z", "M12.3 12h8.2", "M17.5 12v2.8", "M20.2 12v2"],
    copy: [
      "M9.5 8.5h9A1.5 1.5 0 0 1 20 10v8.5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 8 18.5V10a1.5 1.5 0 0 1 1.5-1.5z",
      "M6 15.5h-.5A1.5 1.5 0 0 1 4 14V5.5A1.5 1.5 0 0 1 5.5 4H14a1.5 1.5 0 0 1 1.5 1.5V6",
    ],
    check: ["M5.2 12.6l4.2 4.2 9.4-9.4"],
    close: ["M6.8 6.8l10.4 10.4", "M17.2 6.8L6.8 17.2"],
    alert: ["M12 4.5l8.5 14.8H3.5z", "M12 10v3.8", "M12 16.6h.01"],
    clock: ["M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z", "M12 7.5V12l3 2"],
    bookmark: ["M6.5 4.5h11a1 1 0 0 1 1 1v14.5L12 15.5 5.5 20V5.5a1 1 0 0 1 1-1z"],
    layers: ["M12 4l8 4.4-8 4.4-8-4.4z", "M4 12.5l8 4.4 8-4.4", "M4 16.6l8 4.4 8-4.4"],
    code: ["M8.8 8L4.2 12l4.6 4", "M15.2 8l4.6 4-4.6 4", "M13.2 6.5l-2.4 11"],
    terminal: [
      "M4.5 4.5h15A1.5 1.5 0 0 1 21 6v12a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 18V6a1.5 1.5 0 0 1 1.5-1.5z",
      "M7.5 9.5l3 2.5-3 2.5",
      "M13 14.5h3.5",
    ],
    tag: ["M4 12V5.5A1.5 1.5 0 0 1 5.5 4H12l8 8-6.5 6.5z", "M8.2 8.2h.01"],
    pen: ["M15.8 4.8l3.4 3.4L8.2 19.2H4.8v-3.4z"],
  };

  function rcIcon(name, size = 14, cls = "rc-svg-ico") {
    const paths = GLYPHS[name] || GLYPHS.studio;
    if (typeof document === "undefined" || typeof document.createElementNS !== "function") {
      const fallback = typeof document !== "undefined" ? document.createElement("span") : {};
      if (fallback) fallback.className = cls;
      return fallback;
    }
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("class", cls);
    svg.setAttribute("width", String(size));
    svg.setAttribute("height", String(size));
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.6");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    svg.setAttribute("aria-hidden", "true");
    for (const d of paths) {
      const p = document.createElementNS(NS, "path");
      p.setAttribute("d", d);
      svg.append(p);
    }
    return svg;
  }

  function rcSetIconText(el, iconName, label, size = 14) {
    if (!el) return el;
    if (el.classList?.add) el.classList.add("rc-ico-inline");
    if (typeof document !== "undefined" && typeof el.replaceChildren === "function") {
      const txt = document.createElement("span");
      txt.textContent = String(label ?? "");
      if (iconName) el.replaceChildren(rcIcon(iconName, size), txt);
      else el.replaceChildren(txt);
    } else {
      el.textContent = String(label ?? "");
    }
    return el;
  }

  globalThis.rcIcon = rcIcon;
  globalThis.rcSetIconText = rcSetIconText;
})();
