// Rides down a page whose picture stays in the window while people scroll, and returns which words
// show at each point. It judges nothing: the limits are in audit/ride.rs. Called in parts, because
// a whole ride takes longer than one answer from the browser may.
async (from, count, total) => {
  const page = document.scrollingElement;
  const range = page.scrollHeight - innerHeight;
  const width = Math.min(innerWidth, page.clientWidth);
  const out = [];
  for (let at = from; at < Math.min(from + count, total); at++) {
    const p = at / (total - 1);
    scrollTo({ top: p * range, behavior: "instant" });
    // Two frames to draw, and time for pages that ease towards the new place.
    await new Promise((go) => requestAnimationFrame(() => requestAnimationFrame(go)));
    await new Promise((go) => setTimeout(go, 160));
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const words = [];
    while (walker.nextNode()) {
      const node = walker.currentNode;
      const text = node.data.replace(/\s+/g, " ").trim();
      const parent = node.parentElement;
      if (!text || parent.closest("script,style,noscript,svg,[aria-hidden=true]")) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      const box = range.getBoundingClientRect();
      if (box.width < 2 || box.bottom <= 0 || box.top >= innerHeight || box.right <= 0 || box.left >= width) continue;
      const own = getComputedStyle(parent);
      if (own.visibility === "hidden") continue;
      let fade = 1;
      let pinned = false;
      for (let up = parent; up; up = up.parentElement) {
        const style = getComputedStyle(up);
        fade *= parseFloat(style.opacity);
        if (["sticky", "fixed"].includes(style.position)) pinned = true;
        const cut = /^inset\(([\d.]+)%(?: ([\d.]+)%)?(?: ([\d.]+)%)?/.exec(style.clipPath);
        if (cut && Number(cut[1]) + Number(cut[3] ?? cut[1]) >= 99) fade = 0;
      }
      if (fade < 0.06) continue;
      words.push({
        text: text.slice(0, 40), size: parseFloat(own.fontSize), fade: Math.round(fade * 100) / 100, pinned,
        box: [box.left, box.top, box.right, box.bottom].map(Math.round),
      });
      if (words.length >= 60) break;
    }
    out.push({ p: Math.round(p * 1000) / 1000, words });
  }
  if (from + count >= total) scrollTo({ top: 0, behavior: "instant" });
  return JSON.stringify(out);
}
