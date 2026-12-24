// Measures the page it runs in and returns what it found as plain data. It judges nothing: the
// limits are in audit.rs. Defines window.__recode for the steps after it.
(() => {
  // A phone zooms out to fit a page that is too wide, and then `innerWidth` grows with it.
  const layoutWidth = Math.min(innerWidth, document.documentElement.clientWidth || innerWidth);
  const view = { width: layoutWidth, height: Math.round((innerHeight * layoutWidth) / innerWidth) };
  const px = (value) => parseFloat(value) || 0;
  const clip = (text, size = 60) => {
    const flat = (text || "").replace(/\s+/g, " ").trim();
    return flat.length > size ? flat.slice(0, size - 1) + "…" : flat;
  };
  const name = (node) => {
    if (!node || node === document.documentElement) return "html";
    if (node.id) return node.localName + "#" + node.id;
    const first = [...node.classList].slice(0, 2).join(".");
    const own = first ? node.localName + "." + first : node.localName;
    return node.parentElement && node.parentElement !== document.body && !first ? name(node.parentElement) + " > " + own : own;
  };
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const pen = canvas.getContext("2d", { willReadFrequently: true });
  const known = new Map();
  // Any CSS colour as [r, g, b, a], read back from a canvas so that oklch() and friends work too.
  function color(text) {
    if (!known.has(text)) {
      pen.clearRect(0, 0, 1, 1);
      pen.fillStyle = "rgba(0,0,0,0)";
      pen.fillStyle = text;
      pen.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = pen.getImageData(0, 0, 1, 1).data;
      known.set(text, [r, g, b, a / 255]);
    }
    return known.get(text);
  }
  const over = (top, under) => top.slice(0, 3).map((value, at) => value * top[3] + under[at] * (1 - top[3]));
  const light = (rgb) => {
    const [r, g, b] = rgb.map((value) => {
      const part = value / 255;
      return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (a, b) => {
    const [x, y] = [light(a), light(b)];
    return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
  };
  const styles = new Map();
  const style = (node) => styles.get(node) || (styles.set(node, getComputedStyle(node)), styles.get(node));
  function shown(node) {
    const box = node.getBoundingClientRect();
    if (box.width < 2 || box.height < 2) return false;
    for (let at = node; at && at.nodeType === 1; at = at.parentElement) {
      const own = style(at);
      if (own.display === "none" || own.visibility === "hidden" || px(own.opacity) < 0.1) return false;
      if (own.clipPath.startsWith("inset(50%") || own.clip === "rect(0px, 0px, 0px, 0px)") return false;
    }
    return true;
  }
  // Text on a pinned stage comes and goes with scrolling, so being hidden now says nothing.
  const pinned = (node) => {
    for (let at = node; at && at.nodeType === 1; at = at.parentElement) if (["sticky", "fixed"].includes(style(at).position)) return true;
    return false;
  };
  const hiddenText = (node) => {
    for (let at = node; at && at.nodeType === 1; at = at.parentElement) {
      if (at.closest("[hidden],[aria-hidden=true],details:not([open]),dialog:not([open]),template")) return false;
      if (style(at).display === "none") return false;
    }
    let fade = 1;
    for (let at = node; at && at.nodeType === 1; at = at.parentElement) fade *= px(style(at).opacity);
    return fade < 0.1 && !pinned(node);
  };

  // Every element with text of its own.
  const texts = [];
  const invisible = [];
  const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
  const seen = new Set();
  while (walker.nextNode()) {
    const node = walker.currentNode.parentElement;
    if (!node || seen.has(node) || !walker.currentNode.data.trim()) continue;
    seen.add(node);
    if (["SCRIPT", "STYLE", "NOSCRIPT", "TITLE", "OPTION", "DESC"].includes(node.tagName) || node.localName === "desc") continue;
    if (shown(node)) texts.push(node);
    else if (hiddenText(node)) invisible.push(node);
  }
  function behind(node) {
    // Solid colour under the text, or null when a picture or gradient is involved.
    const layers = [];
    for (let at = node; at && at.nodeType === 1; at = at.parentElement) {
      const own = style(at);
      if (own.backgroundImage !== "none" || own.backdropFilter !== "none") return null;
      const fill = color(own.backgroundColor);
      if (fill[3] > 0) layers.push(fill);
      if (fill[3] >= 0.999) break;
      if (own.position === "absolute" || own.position === "fixed" || own.position === "sticky") return null;
    }
    let base = [255, 255, 255];
    for (const layer of layers.reverse()) base = over(layer, base);
    return base;
  }
  const large = (own) => px(own.fontSize) >= 24 || (px(own.fontSize) >= 18.66 && px(own.fontWeight) >= 700);
  const boxOf = (node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const box = range.getBoundingClientRect();
    return { x: box.left, y: box.top, w: box.width, h: box.height };
  };
  const lowContrast = [];
  const unsure = [];
  const sizes = {};
  const families = {};
  const small = [];
  const wide = [];
  const tight = [];
  let copy = "";
  for (const node of texts) {
    const own = style(node);
    const inSvg = node.namespaceURI !== "http://www.w3.org/1999/xhtml";
    const ink = color(inSvg ? own.fill : own.webkitTextFillColor || own.color);
    const text = clip(node.textContent);
    const size = Math.round(px(own.fontSize) * 10) / 10;
    const letters = [...node.childNodes].filter((n) => n.nodeType === 3).map((n) => n.data).join(" ").trim();
    copy += letters + "\n";
    sizes[size] = (sizes[size] || 0) + letters.length;
    const family = own.fontFamily.split(",")[0].replace(/["']/g, "").trim();
    families[family] = (families[family] || 0) + letters.length;
    if (size < 12 && !inSvg) small.push({ where: name(node), text, size });
    const disabled = node.closest(":disabled,[aria-disabled=true]");
    const under = inSvg ? null : behind(node);
    const need = large(own) ? 3 : 4.5;
    if (own.webkitBackgroundClip === "text" || own.backgroundClip === "text") {
      // Judged as gradient text, below.
    } else if (under && !disabled) {
      const ratio = contrast(over(ink, under), under);
      if (ratio < need) lowContrast.push({ where: name(node), text, ratio: Math.round(ratio * 100) / 100, need });
    } else if (!disabled && (!inSvg || node.closest("svg").getBoundingClientRect().width > 80)) {
      const box = boxOf(node);
      if (box.y < view.height && box.y + box.h > 0 && box.x < view.width && box.x + box.w > 0) {
        unsure.push({ where: name(node), text, need, box, ink });
      }
    }
    const lines = px(own.lineHeight) || size * 1.2;
    const box = node.getBoundingClientRect();
    if (!inSvg && letters.length > 140 && box.height > lines * 2.2) {
      const perLine = letters.length / Math.max(1, Math.round(box.height / lines));
      if (perLine > 85) wide.push({ where: name(node), text, characters: Math.round(perLine) });
      if (lines / size < 1.35) tight.push({ where: name(node), text, ratio: Math.round((lines / size) * 100) / 100 });
    }
  }

  // Structure and names.
  const all = [...document.querySelectorAll("body *")];
  const label = (node) => {
    const by = (node.getAttribute("aria-labelledby") || "").split(/\s+/).map((id) => document.getElementById(id)?.textContent || "").join(" ");
    const labels = node.labels ? [...node.labels].map((one) => one.textContent).join(" ") : "";
    const pictures = [...node.querySelectorAll("img[alt],svg title,svg[aria-label]")].map((one) => one.alt || one.getAttribute("aria-label") || one.textContent).join(" ");
    return (node.getAttribute("aria-label") || by.trim() || labels.trim() || node.innerText || pictures || node.title || (["submit", "button"].includes(node.type) ? node.value : "") || "").trim();
  };
  const controls = [...document.querySelectorAll("a[href],button,input:not([type=hidden]),select,textarea,summary,[role=button],[role=link],[role=tab],[role=checkbox],[role=switch]")];
  const visibleControls = controls.filter(shown);
  const unnamed = visibleControls.filter((node) => !label(node)).map((node) => ({ where: name(node) }));
  const fakeButtons = all.filter((node) => node.hasAttribute("onclick") && !node.matches("a,button,input,select,textarea,summary,label") && node.tabIndex < 0).map((node) => ({ where: name(node) }));
  const tiny = visibleControls
    .filter((node) => {
      const box = node.getBoundingClientRect();
      const inline = node.matches("a") && style(node).display === "inline" && node.parentElement && node.parentElement.textContent.trim().length > node.textContent.trim().length + 3;
      const wrapped = node.labels && [...node.labels].some((one) => one.getBoundingClientRect().height >= 24);
      return !inline && !wrapped && (box.width < 24 || box.height < 24);
    })
    .map((node) => ({ where: name(node), text: clip(label(node), 30), size: Math.round(node.getBoundingClientRect().width) + "x" + Math.round(node.getBoundingClientRect().height) }));
  const headings = [...document.querySelectorAll("h1,h2,h3,h4,h5,h6")].filter(shown);
  const skips = [];
  headings.forEach((node, at) => {
    const level = Number(node.localName[1]);
    const before = at ? Number(headings[at - 1].localName[1]) : 0;
    if (at && level > before + 1) skips.push({ where: name(node), text: clip(node.textContent), from: before, to: level });
  });
  const pictures = [...document.querySelectorAll("img")];
  const ids = {};
  document.querySelectorAll("[id]").forEach((node) => (ids[node.id] = (ids[node.id] || 0) + 1));

  // Layout.
  const page = document.scrollingElement || document.documentElement;
  const beyond = [];
  if (page.scrollWidth > view.width + 1) {
    for (const node of all) {
      const box = node.getBoundingClientRect();
      if (box.right > view.width + 1 && box.width > 0 && style(node).position !== "fixed" && !node.closest("[data-recode-ok]")) {
        let held = false;
        for (let at = node.parentElement; at && at !== document.body; at = at.parentElement) if (style(at).overflowX !== "visible") held = true;
        if (!held) beyond.push({ where: name(node), right: Math.round(box.right) });
      }
      if (beyond.length > 5) break;
    }
  }
  const cut = texts
    .filter((node) => {
      const own = style(node);
      const hides = own.overflowX === "hidden" || own.overflowX === "clip";
      return hides && own.textOverflow !== "ellipsis" && node.scrollWidth > node.clientWidth + 2;
    })
    .map((node) => ({ where: name(node), text: clip(node.textContent) }));
  const overlaps = [];
  const flat = texts.filter((node) => node.namespaceURI === "http://www.w3.org/1999/xhtml" && node.children.length === 0).slice(0, 400);
  const boxes = flat.map(boxOf);
  for (let a = 0; a < flat.length && overlaps.length < 5; a++) {
    for (let b = a + 1; b < flat.length && overlaps.length < 5; b++) {
      const [p, q] = [boxes[a], boxes[b]];
      const w = Math.min(p.x + p.w, q.x + q.w) - Math.max(p.x, q.x);
      const h = Math.min(p.y + p.h, q.y + q.h) - Math.max(p.y, q.y);
      if (w > 6 && h > 6 && !flat[a].contains(flat[b]) && !flat[b].contains(flat[a])) {
        overlaps.push({ where: name(flat[a]), text: clip(flat[a].textContent, 30), other: clip(flat[b].textContent, 30) });
      }
    }
  }

  // Rules as written.
  let sheet = "";
  let unread = 0;
  for (const one of document.styleSheets) {
    try {
      const rules = (list) => {
        for (const rule of list) {
          sheet += rule.cssText + "\n";
          if (rule.type === 3) unread++;
        }
      };
      rules(one.cssRules);
    } catch {
      unread++;
    }
  }
  const animated = /animation(-name)?:\s*(?!none)[a-z]/i.test(sheet) || /@keyframes/.test(sheet) || /scroll-behavior:\s*smooth/.test(sheet);
  const moves = /transition(-property)?:[^;}]*(transform|translate|scale|\ball\b|top|left|height|width)/i.test(sheet);
  const slow = [];
  for (const node of visibleControls.slice(0, 200)) {
    const time = Math.max(...style(node).transitionDuration.split(",").map((part) => px(part) * (part.includes("ms") ? 1 : 1000)));
    if (time > 400) slow.push({ where: name(node), ms: Math.round(time) });
  }

  // Looks that say nobody chose them.
  const stock = {};
  const note = (what, node) => (stock[what] ||= []).push({ where: name(node), text: clip(node.textContent, 40) });
  const firstLine = (node) => clip(node.textContent, 40);
  for (const node of texts) {
    const own = style(node);
    if (own.webkitBackgroundClip === "text" || own.backgroundClip === "text") note("gradient_text", node);
    const upper = own.textTransform === "uppercase" || /^[^a-z]*[A-Z][^a-z]{3,}$/.test(firstLine(node));
    if (upper && px(own.fontSize) <= 15 && px(own.letterSpacing) > 0.4) {
      const next = node.nextElementSibling || node.parentElement?.nextElementSibling;
      const heading = next && (next.matches("h1,h2,h3") || next.querySelector?.(":scope > h1, :scope > h2"));
      if (heading) note("eyebrow", node);
    }
    if (/^(0\d|\d{2})[.)/]?$/.test(firstLine(node)) && !node.closest("table,time,svg,[role=img],dl")) note("numbered_marker", node);
    if (/^(live|scroll( down)?|scroll to explore|now in beta|introducing)\b/i.test(firstLine(node)) && firstLine(node).length < 28) note("cue_or_badge", node);
    if (/^\p{Extended_Pictographic}\uFE0F?$/u.test(firstLine(node))) note("emoji_icon", node);
  }
  const framed = (node) => {
    const own = style(node);
    const border = px(own.borderTopWidth) > 0 && px(own.borderLeftWidth) > 0 && color(own.borderTopColor)[3] > 0;
    return node.children.length > 0 && px(own.borderRadius) >= 4 && (border || own.boxShadow !== "none") && node.getBoundingClientRect().height > 60 && !node.matches("button,a,input,select,textarea,table");
  };
  const cards = all.filter((node) => shown(node) && framed(node));
  cards.filter((node) => cards.some((other) => other !== node && other.contains(node))).forEach((node) => note("nested_card", node));
  const grids = new Map();
  cards.forEach((node) => grids.set(node.parentElement, (grids.get(node.parentElement) || 0) + 1));
  for (const [node, count] of grids) {
    const same = [...node.children].filter((child) => child.querySelector("h2,h3,h4") && child.querySelector("p"));
    if (count >= 3 && same.length >= 3) note("card_grid", node);
  }
  all.filter((node) => style(node).backdropFilter !== "none" && shown(node)).forEach((node) => note("glass", node));
  all.filter((node) => {
    const own = style(node);
    return shown(node) && px(own.borderLeftWidth) >= 3 && px(own.borderTopWidth) <= 1 && px(own.borderRadius) >= 4 && !node.matches("blockquote,input,select");
  }).forEach((node) => note("side_stripe", node));
  const purple = all.filter((node) => {
    const image = style(node).backgroundImage;
    if (!image.includes("gradient") || !shown(node) || node.getBoundingClientRect().height < 40) return false;
    const stops = image.match(/(rgba?|oklch|hsla?|lab|color)\([^)]*\)/g) || [];
    return stops.some((stop) => {
      const [r, g, b, a] = color(stop);
      return a > 0.3 && b > 150 && r > 70 && r < 190 && g < 130 && b - g > 70;
    });
  });
  purple.forEach((node) => note("violet_gradient", node));

  window.__recode = {
    unsure,
    hide() {
      const sheet = document.createElement("style");
      sheet.id = "recode-hide";
      sheet.textContent = "*,*::before,*::after{color:transparent!important;-webkit-text-fill-color:transparent!important;text-shadow:none!important;caret-color:transparent!important;transition:none!important}svg text{fill:transparent!important;stroke:transparent!important}";
      document.head.append(sheet);
    },
    // Contrast of each uncertain text against the pixels behind it: the median, and the worst
    // seventh, so a bright patch under part of a line is not averaged away.
    async pixels(url) {
      document.getElementById("recode-hide")?.remove();
      const image = new Image();
      image.src = url;
      await image.decode();
      const surface = document.createElement("canvas");
      surface.width = image.width;
      surface.height = image.height;
      const pen = surface.getContext("2d", { willReadFrequently: true });
      pen.drawImage(image, 0, 0);
      const scale = image.width / innerWidth;
      const low = [];
      for (const { where, text, need, box, ink } of unsure) {
        const x = Math.max(0, Math.floor(box.x * scale));
        const y = Math.max(0, Math.floor(box.y * scale));
        const w = Math.min(image.width - x, Math.ceil(box.w * scale));
        const h = Math.min(image.height - y, Math.ceil(box.h * scale));
        if (w < 2 || h < 2) continue;
        const data = pen.getImageData(x, y, w, h).data;
        const step = Math.max(1, Math.floor(Math.sqrt((w * h) / 1500)));
        const ratios = [];
        for (let row = 0; row < h; row += step) {
          for (let column = 0; column < w; column += step) {
            const at = (row * w + column) * 4;
            const under = [data[at], data[at + 1], data[at + 2]];
            ratios.push(contrast(over(ink, under), under));
          }
        }
        ratios.sort((a, b) => a - b);
        const median = ratios[Math.floor(ratios.length / 2)];
        const worst = ratios[Math.floor(ratios.length * 0.15)];
        if (median < need || worst < need * 0.85) {
          low.push({ where, text, need, ratio: Math.round(median * 100) / 100, worst: Math.round(worst * 100) / 100 });
        }
      }
      return JSON.stringify({ measured: unsure.length, low });
    },
  };
  const few = (list) => ({ count: list.length, first: list.slice(0, 5) });
  return JSON.stringify({
    view,
    page: { width: page.scrollWidth, height: page.scrollHeight },
    text_length: copy.length,
    title: document.title,
    lang: document.documentElement.lang || "",
    viewport: !!document.querySelector("meta[name=viewport]"),
    zoom_blocked: /user-scalable\s*=\s*(no|0)|maximum-scale\s*=\s*1(\.0)?\b/.test(document.querySelector("meta[name=viewport]")?.content || ""),
    main: !!document.querySelector("main,[role=main]"),
    h1: document.querySelectorAll("h1").length,
    skips: few(skips),
    no_alt: few(pictures.filter((node) => !node.hasAttribute("alt") && !node.closest("[aria-hidden=true]")).map((node) => ({ where: name(node), text: node.getAttribute("src")?.slice(0, 60) || "" }))),
    broken: few(pictures.filter((node) => node.complete && !node.naturalWidth && node.getAttribute("src")).map((node) => ({ where: name(node), text: node.getAttribute("src").slice(0, 60) }))),
    unnamed: few(unnamed),
    fake_buttons: few(fakeButtons),
    tiny: few(tiny),
    twice: few(Object.entries(ids).filter(([, count]) => count > 1).map(([id]) => ({ where: "#" + id }))),
    jumps: few(all.filter((node) => node.tabIndex > 0).map((node) => ({ where: name(node) }))),
    low_contrast: few(lowContrast),
    over_pictures: unsure.length,
    invisible: few(invisible.map((node) => ({ where: name(node), text: clip(node.textContent) }))),
    sizes,
    families,
    small: few(small),
    wide: few(wide),
    tight: few(tight),
    overflow: { by: Math.max(0, page.scrollWidth - view.width), first: beyond.slice(0, 5) },
    cut: few(cut),
    overlaps: few(overlaps),
    transition_all: (sheet.match(/transition(-property)?:\s*(all\b|[\d.]+m?s)/g) || []).length,
    animated: animated || moves,
    reduced_motion: /prefers-reduced-motion/.test(sheet) || [...document.scripts].some((one) => one.text.includes("prefers-reduced-motion")),
    outline_removed: /outline(-style|-width)?:\s*(none|0(px)?)\b/.test(sheet) && !/:focus(-visible|-within)?[^{]*\{[^}]*(outline|box-shadow|border|background|text-decoration)/.test(sheet),
    slow: few(slow),
    unread_sheets: unread,
    dashes: (copy.match(/[—–]/g) || []).filter((_, at) => at < 99).length,
    stock: Object.fromEntries(Object.entries(stock).map(([what, list]) => [what, few(list)])),
    remote: performance.getEntriesByType("resource").map((one) => one.name).filter((url) => /^https?:/.test(url) && !/^https?:\/\/(localhost|127\.0\.0\.1|\[::1\])/.test(url)).slice(0, 8),
  });
})()
