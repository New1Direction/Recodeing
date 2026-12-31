/* Inline project images and E2E videos in the chat timeline (chat-media.js).
 *
 * Renders project-relative `![caption](path.png)` / `![caption](path.webm)` blocks inside replies
 * and promotes media artifacts from `inspect_media` and E2E verification commands (`playwright`,
 * `cypress`, `maestro`, `.recode/captures/`) into playable cards in the conversation.
 *
 * All untrusted labels use `textContent`. Media bytes stream over `/api/media/stream/{ticket}`
 * after an authenticated `POST /api/media/ticket`, preserving `media-src 'self'` and HTTP Range
 * scrubbing in WebKit and Chromium. Pure helpers are tested in `tests/chat-media.test.cjs`. */
(function (root, factory) {
  if (typeof module === "object" && module.exports) module.exports = factory();
  else root.RecodeChatMedia = factory();
})(typeof self !== "undefined" ? self : this, function () {
  "use strict";

  const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif"]);
  const VIDEO_EXTS = new Set(["mp4", "webm", "mov"]);
  const MAX_PATH_CHARS = 512;
  const MAX_ITEMS_PER_CARD = 6;
  const FRAME_STEP_SEC = 1 / 30;

  const E2E_CMD_MARKERS = [
    "playwright",
    "cypress",
    "maestro",
    "test:e2e",
    "e2e",
    "screencapture",
    "ffmpeg",
    "vitest",
    "pytest",
  ];

  const E2E_PATH_RE = /(?:^|\/)(?:test-results|playwright-report|cypress|\.recode\/captures|e2e)(?:\/|$)/i;

  function cleanText(value, max = 180) {
    const line = String(value ?? "")
      .replace(/[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]/gu, " ")
      .replace(/\s+/g, " ")
      .trim();
    return line.length > max ? `${line.slice(0, Math.max(1, max - 1)).trimEnd()}…` : line;
  }

  /**
   * Validate and normalize a project-relative media path.
   * Rejects URLs, absolute paths, `..` traversal, query/hash suffixes, and non-media extensions.
   */
  function normalizeMediaPath(raw) {
    if (typeof raw !== "string") return null;
    let candidate = raw.trim();
    if (candidate.startsWith("<") && candidate.endsWith(">")) {
      candidate = candidate.slice(1, -1).trim();
    }
    if (candidate.startsWith("./")) candidate = candidate.slice(2);
    if (
      !candidate ||
      candidate.length > MAX_PATH_CHARS ||
      candidate.startsWith("/") ||
      candidate.startsWith("~") ||
      candidate.startsWith("@.recode/attachments/") ||
      candidate.includes("\\") ||
      candidate.includes("?") ||
      candidate.includes("#") ||
      /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(candidate) ||
      /[\p{Cc}\p{Cf}\p{Cs}]/u.test(candidate)
    ) {
      return null;
    }
    const parts = candidate.split("/");
    if (parts.some((part) => !part || part === "." || part === "..")) return null;
    const basename = parts[parts.length - 1];
    const dot = basename.lastIndexOf(".");
    if (dot <= 0 || dot === basename.length - 1) return null;
    const ext = basename.slice(dot + 1).toLowerCase();
    const kind = IMAGE_EXTS.has(ext) ? "image" : VIDEO_EXTS.has(ext) ? "video" : null;
    if (!kind) return null;
    const path = parts.join("/");
    return {
      path,
      kind,
      ext,
      basename,
      isE2e: E2E_PATH_RE.test(path),
    };
  }

  /**
   * Parse a single standalone Markdown line (`![caption](path.webm)` or `[caption](path.webm)`).
   */
  function parseStandaloneMediaLine(line) {
    if (typeof line !== "string") return null;
    const imgMatch = line.match(/^\s*!\[([^\]]*)\]\(([^)\s]+)\)\s*$/);
    if (imgMatch) {
      const info = normalizeMediaPath(imgMatch[2]);
      if (!info) return null;
      return { ...info, caption: cleanText(imgMatch[1]) };
    }
    const vidLinkMatch = line.match(/^\s*\[([^\]]+)\]\(([^)\s]+)\)\s*$/);
    if (vidLinkMatch) {
      const info = normalizeMediaPath(vidLinkMatch[2]);
      if (!info || info.kind !== "video") return null;
      return { ...info, caption: cleanText(vidLinkMatch[1]) };
    }
    return null;
  }

  /**
   * Find inline `![caption](relative/media.ext)` tokens inside a Markdown paragraph or reply.
   */
  function extractInlineMedia(rawText) {
    if (typeof rawText !== "string" || !rawText.includes("(")) return [];
    const re = /!\[([^\]\n]*)\]\(([^)\s\n]+)\)/g;
    const seen = new Set();
    const out = [];
    let match;
    while ((match = re.exec(rawText)) !== null) {
      const info = normalizeMediaPath(match[2]);
      if (!info || seen.has(info.path)) continue;
      seen.add(info.path);
      out.push({ ...info, caption: cleanText(match[1]) });
      if (out.length >= MAX_ITEMS_PER_CARD) break;
    }
    return out;
  }

  function isE2eOrMediaCommand(command) {
    if (typeof command !== "string" || !command) return false;
    const low = command.toLowerCase();
    return E2E_CMD_MARKERS.some((marker) => low.includes(marker));
  }

  /**
   * Inspect a finished command and its stdout/stderr for newly produced media paths.
   */
  function extractCommandMedia(command, outputText) {
    const shouldScanRecent = isE2eOrMediaCommand(command);
    const sample = typeof outputText === "string" ? outputText.slice(0, 16000) : "";
    const pathRe =
      /(?:^|[\s"'`(:=])((?:\.\/)?(?:[A-Za-z0-9_.-]+\/)+[A-Za-z0-9_.-]+\.(?:png|jpe?g|webp|gif|mp4|webm|mov))(?=$|[\s"'`),:;])/gi;
    const seen = new Set();
    const items = [];
    let match;
    while ((match = pathRe.exec(sample)) !== null) {
      const info = normalizeMediaPath(match[1]);
      if (!info || seen.has(info.path)) continue;
      seen.add(info.path);
      items.push({ ...info, caption: info.basename });
      if (items.length >= MAX_ITEMS_PER_CARD) break;
    }
    return { shouldScanRecent, items };
  }

  function formatBytes(bytes) {
    if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "";
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function formatTimestamp(seconds) {
    const s = typeof seconds === "number" && Number.isFinite(seconds) && seconds > 0 ? seconds : 0;
    const mins = Math.floor(s / 60);
    const rem = s - mins * 60;
    const whole = Math.floor(rem);
    const tenths = Math.floor((rem - whole + 1e-6) * 10);
    return `${mins}:${String(whole).padStart(2, "0")}.${tenths}`;
  }

  function frameFilename(mediaPath, seconds) {
    const s = typeof seconds === "number" && Number.isFinite(seconds) && seconds > 0 ? seconds : 0;
    const mins = Math.floor(s / 60);
    const secs = Math.floor(s % 60);
    const stem = String(mediaPath || "video")
      .split("/")
      .pop()
      .replace(/\.[A-Za-z0-9]+$/, "")
      .replace(/[^A-Za-z0-9_-]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 36) || "frame";
    return `${stem}-${mins}m${String(secs).padStart(2, "0")}s.png`;
  }

  // ---- DOM rendering --------------------------------------------------------------------------

  function captureVideoFrame(doc, video, mediaPath) {
    return new Promise((resolve, reject) => {
      const width = video.videoWidth || 0;
      const height = video.videoHeight || 0;
      if (!width || !height || video.readyState < 2) {
        reject(new Error("Play or seek to a decoded frame first."));
        return;
      }
      const canvas = doc.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const ctx = canvas.getContext("2d");
      if (!ctx) {
        reject(new Error("Canvas context unavailable."));
        return;
      }
      ctx.drawImage(video, 0, 0, width, height);
      const timeSec = video.currentTime || 0;
      const filename = frameFilename(mediaPath, timeSec);
      canvas.toBlob((blob) => {
        if (!blob) {
          reject(new Error("Could not encode the video frame."));
          return;
        }
        const file =
          typeof File === "function"
            ? new File([blob], filename, { type: "image/png" })
            : Object.assign(blob, { name: filename });
        resolve({
          file,
          width,
          height,
          timeSec,
          formattedTime: formatTimestamp(timeSec),
          filename,
        });
      }, "image/png");
    });
  }

  function createMediaFigure(doc, item, hooks = {}) {
    const info = normalizeMediaPath(item && item.path);
    if (!doc || !info) return null;
    const figure = doc.createElement("figure");
    figure.className = `chat-media-figure is-${info.kind}`;
    figure.dataset.mediaPath = info.path;

    const head = doc.createElement("div");
    head.className = "chat-media-head";

    const badge = doc.createElement("span");
    badge.className = `chat-media-badge ${info.isE2e ? "is-e2e" : ""}`.trim();
    badge.textContent = info.kind === "video" ? (info.isE2e ? "Video of a test" : "Video") : info.isE2e ? "Picture from a test" : "Picture";

    const title = doc.createElement("strong");
    title.className = "chat-media-title";
    title.textContent = cleanText(item.caption) || info.basename;

    const pathBtn = doc.createElement("button");
    pathBtn.type = "button";
    pathBtn.className = "chat-media-path";
    pathBtn.textContent = info.path;
    pathBtn.title = `Copy path ${info.path}`;
    pathBtn.addEventListener("click", () => {
      if (typeof hooks.onPathClick === "function") hooks.onPathClick(info.path);
    });

    const meta = doc.createElement("span");
    meta.className = "chat-media-meta";
    let knownBytes = typeof item.bytes === "number" ? item.bytes : null;
    let dimsText = "";
    const syncMeta = () => {
      const parts = [dimsText, knownBytes !== null ? formatBytes(knownBytes) : ""].filter(Boolean);
      meta.textContent = parts.join(", ");
    };
    syncMeta();

    head.append(badge, title, pathBtn, meta);
    figure.append(head);

    const stage = doc.createElement("div");
    stage.className = "chat-media-stage";
    const status = doc.createElement("div");
    status.className = "chat-media-status";
    status.textContent = "Loading…";
    stage.append(status);
    figure.append(stage);

    const showFailure = (reason) => {
      status.className = "chat-media-status is-error";
      status.textContent = `${info.path} is not shown: ${cleanText(reason, 140) || "it is not there"}.`;
    };

    const resolveStream =
      typeof item.url === "string" && item.url.startsWith("/api/media/stream/")
        ? Promise.resolve({ ok: true, url: item.url, bytes: item.bytes })
        : typeof hooks.resolveTicket === "function"
          ? hooks.resolveTicket(info.path)
          : Promise.reject(new Error("this page cannot load it"));

    resolveStream
      .then((ticket) => {
        if (!ticket || !ticket.url) throw new Error(ticket?.message || ticket?.error || "the dashboard gave no address for it");
        if (typeof ticket.bytes === "number") {
          knownBytes = ticket.bytes;
          syncMeta();
        }
        if (info.kind === "video") {
          renderVideoBody(doc, figure, stage, info, ticket.url, syncMeta, (d) => {
            dimsText = d;
            syncMeta();
          }, showFailure, hooks);
        } else {
          renderImageBody(doc, figure, stage, info, cleanText(item.caption) || info.basename, ticket.url, (d) => {
            dimsText = d;
            syncMeta();
          }, showFailure, hooks);
        }
      })
      .catch((err) => showFailure(err && err.message ? err.message : String(err)));

    return figure;
  }

  function renderVideoBody(doc, figure, stage, info, streamUrl, syncMeta, setDims, showFailure, hooks) {
    const video = doc.createElement("video");
    video.className = "chat-media-video";
    video.controls = true;
    video.playsInline = true;
    video.preload = "metadata";
    video.src = streamUrl;

    const bar = doc.createElement("div");
    bar.className = "chat-media-bar";

    const clock = doc.createElement("span");
    clock.className = "chat-media-clock";
    clock.textContent = "0:00.0";

    const updateClock = () => {
      const total = Number.isFinite(video.duration) && video.duration > 0 ? ` / ${formatTimestamp(video.duration)}` : "";
      clock.textContent = `${formatTimestamp(video.currentTime)}${total}`;
    };

    video.addEventListener("loadedmetadata", () => {
      if (video.videoWidth && video.videoHeight) setDims(`${video.videoWidth}×${video.videoHeight}`);
      syncMeta();
      updateClock();
    });
    video.addEventListener("timeupdate", updateClock);
    video.addEventListener("seeked", updateClock);
    video.addEventListener("error", () => {
      stage.replaceChildren();
      const status = doc.createElement("div");
      stage.append(status);
      bar.remove();
      showFailure("this browser cannot play it");
    });

    const stepGroup = doc.createElement("div");
    stepGroup.className = "chat-media-group";
    const mkStep = (label, delta, tip) => {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "button btn-xs";
      btn.textContent = label;
      btn.title = tip;
      btn.addEventListener("click", () => {
        video.pause();
        const maxT = Number.isFinite(video.duration) ? video.duration : Infinity;
        video.currentTime = Math.min(maxT, Math.max(0, (video.currentTime || 0) + delta));
        updateClock();
      });
      return btn;
    };
    stepGroup.append(mkStep("Frame back", -FRAME_STEP_SEC, "One picture earlier"), mkStep("Frame on", FRAME_STEP_SEC, "One picture later"));

    const speedGroup = doc.createElement("div");
    speedGroup.className = "chat-media-group";
    const speedBtns = [];
    for (const rate of [0.5, 1, 2]) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "button btn-xs";
      btn.setAttribute("aria-pressed", String(rate === 1));
      btn.title = "How fast it plays";
      btn.textContent = `${rate}×`;
      btn.addEventListener("click", () => {
        video.playbackRate = rate;
        for (const b of speedBtns) b.setAttribute("aria-pressed", String(b === btn));
      });
      speedBtns.push(btn);
      speedGroup.append(btn);
    }

    const grabBtn = doc.createElement("button");
    grabBtn.type = "button";
    grabBtn.className = "button btn-xs";
    grabBtn.textContent = "Add this frame to the message";
    grabBtn.title = "The picture that the video shows now";
    grabBtn.addEventListener("click", () => {
      video.pause();
      captureVideoFrame(doc, video, info.path)
        .then((captured) => {
          if (typeof hooks.onAttachFrame === "function") {
            hooks.onAttachFrame(captured.file, {
              path: info.path,
              timeSec: captured.timeSec,
              formattedTime: captured.formattedTime,
            });
          }
        })
        .catch((err) => {
          if (typeof hooks.onNotify === "function") {
            hooks.onNotify("The frame was not added", err.message || String(err));
          }
        });
    });

    stage.replaceChildren(video);
    bar.append(clock, stepGroup, speedGroup, grabBtn);
    figure.append(bar);
  }

  function renderImageBody(doc, figure, stage, info, label, streamUrl, setDims, showFailure, hooks) {
    const wrap = doc.createElement("button");
    wrap.type = "button";
    wrap.className = "chat-media-img-btn";
    wrap.setAttribute("aria-label", `Open image ${label}`);

    const img = doc.createElement("img");
    img.className = "chat-media-img";
    img.alt = label;
    img.decoding = "async";
    img.loading = "lazy";
    img.src = streamUrl;

    const bar = doc.createElement("div");
    bar.className = "chat-media-bar";

    const openBtn = doc.createElement("button");
    openBtn.type = "button";
    openBtn.className = "button btn-xs";
    openBtn.textContent = "Open full size";
    const openFull = () => {
      if (typeof hooks.onOpenImage === "function") {
        hooks.onOpenImage(img.currentSrc || img.src, info.path);
      }
    };
    wrap.addEventListener("click", openFull);
    openBtn.addEventListener("click", openFull);

    const attachBtn = doc.createElement("button");
    attachBtn.type = "button";
    attachBtn.className = "button btn-xs";
    attachBtn.textContent = "Add to the message";
    attachBtn.addEventListener("click", () => {
      fetch(streamUrl, { credentials: "same-origin" })
        .then((res) => {
          if (!res.ok) throw new Error(`HTTP ${res.status}`);
          return res.blob();
        })
        .then((blob) => {
          const file =
            typeof File === "function"
              ? new File([blob], info.basename, { type: blob.type || "image/png" })
              : Object.assign(blob, { name: info.basename });
          if (typeof hooks.onAttachFrame === "function") {
            hooks.onAttachFrame(file, { path: info.path });
          }
        })
        .catch((err) => {
          if (typeof hooks.onNotify === "function") {
            hooks.onNotify("The picture was not added", err.message || String(err));
          }
        });
    });

    img.addEventListener("load", () => {
      if (img.naturalWidth && img.naturalHeight) setDims(`${img.naturalWidth}×${img.naturalHeight}`);
    });
    img.addEventListener("error", () => {
      stage.replaceChildren();
      const status = doc.createElement("div");
      stage.append(status);
      bar.remove();
      showFailure("could not decode image");
    });

    wrap.append(img);
    stage.replaceChildren(wrap);
    bar.append(openBtn, attachBtn);
    figure.append(bar);
  }

  function createEvidenceCard(doc, headingText, items, hooks = {}) {
    if (!doc || !Array.isArray(items) || items.length === 0) return null;
    const figures = [];
    const seen = new Set();
    for (const item of items) {
      const info = normalizeMediaPath(item && item.path);
      if (!info || seen.has(info.path)) continue;
      seen.add(info.path);
      const fig = createMediaFigure(doc, item, hooks);
      if (fig) figures.push(fig);
      if (figures.length >= MAX_ITEMS_PER_CARD) break;
    }
    if (figures.length === 0) return null;

    const card = doc.createElement("article");
    card.className = "entry status chat-media-card";
    if (headingText) {
      const label = doc.createElement("div");
      label.className = "chat-media-card-heading";
      label.textContent = cleanText(headingText, 120);
      card.append(label);
    }
    const grid = doc.createElement("div");
    grid.className = `chat-media-grid${figures.length > 1 ? " is-multi" : ""}`;
    for (const fig of figures) grid.append(fig);
    card.append(grid);
    return card;
  }

  /**
   * Coordinates inline Markdown media and tool-produced screenshots/E2E videos for one chat view,
   * deduplicating paths within a turn so a file surfaced by a tool is not repeated unless needed.
   */
  function createSessionTracker(hooks = {}) {
    const pendingCalls = new Map();
    const shownInTurn = new Set();

    function resetTurn() {
      shownInTurn.clear();
    }

    function clearAll() {
      pendingCalls.clear();
      shownInTurn.clear();
    }

    function recordCall(callId, name, input, isLive) {
      if (!callId) return;
      if (pendingCalls.size >= 128) {
        const oldest = pendingCalls.keys().next().value;
        if (oldest !== undefined) pendingCalls.delete(oldest);
      }
      pendingCalls.set(String(callId), {
        name: String(name || ""),
        input: input && typeof input === "object" ? input : {},
        startedAtMs: isLive ? Date.now() : null,
      });
    }

    function renderMarkdownLine(doc, line) {
      const parsed = parseStandaloneMediaLine(line);
      if (!parsed) return null;
      shownInTurn.add(parsed.path);
      return createMediaFigure(doc, parsed, hooks);
    }

    function renderParagraphMedia(doc, lines) {
      const joined = Array.isArray(lines) ? lines.join("\n") : String(lines || "");
      const found = extractInlineMedia(joined);
      const figs = [];
      for (const item of found) {
        shownInTurn.add(item.path);
        const fig = createMediaFigure(doc, item, hooks);
        if (fig) figs.push(fig);
      }
      return figs;
    }

    async function handleToolResult(doc, callId, fallbackName, isError, contentText, onCard) {
      const call = callId ? pendingCalls.get(String(callId)) : null;
      if (callId) pendingCalls.delete(String(callId));
      const toolName = (call && call.name) || String(fallbackName || "");
      const input = (call && call.input) || {};

      if (toolName === "inspect_media" && !isError) {
        const rawPath = input.path || input.file_path || "";
        const info = normalizeMediaPath(rawPath);
        if (info && !shownInTurn.has(info.path)) {
          shownInTurn.add(info.path);
          const card = createEvidenceCard(doc, "Inspected media", [{ ...info, caption: info.basename }], hooks);
          if (card && typeof onCard === "function") onCard(card);
        }
        return;
      }

      if (toolName !== "execute_command" && toolName !== "vm_exec") return;
      const command = typeof input.command === "string" ? input.command : "";
      const extracted = extractCommandMedia(command, contentText);
      const merged = [];
      const seen = new Set();
      const pushCandidate = (cand) => {
        const info = normalizeMediaPath(cand && cand.path);
        if (!info || seen.has(info.path) || shownInTurn.has(info.path)) return;
        seen.add(info.path);
        merged.push({
          ...info,
          caption: cand.caption || info.basename,
          url: typeof cand.url === "string" ? cand.url : undefined,
          bytes: typeof cand.bytes === "number" ? cand.bytes : undefined,
        });
      };
      for (const item of extracted.items) pushCandidate(item);

      if (extracted.shouldScanRecent && call && typeof call.startedAtMs === "number" && typeof hooks.fetchRecent === "function") {
        try {
          const recent = await hooks.fetchRecent(Math.max(0, call.startedAtMs - 1000));
          for (const item of Array.isArray(recent) ? recent : []) pushCandidate(item);
        } catch {
          // Explicit stdout media still renders if the recent-artifact scan fails.
        }
      }

      if (merged.length === 0) return;
      for (const item of merged) shownInTurn.add(item.path);
      const hasVideo = merged.some((m) => m.kind === "video");
      const heading = isError
        ? hasVideo
          ? "E2E failure recording & artifacts"
          : "Test failure screenshots"
        : hasVideo
          ? "E2E recording & artifacts"
          : "Captured media";
      const card = createEvidenceCard(doc, heading, merged, hooks);
      if (card && typeof onCard === "function") onCard(card);
    }

    return {
      resetTurn,
      clearAll,
      recordCall,
      renderMarkdownLine,
      renderParagraphMedia,
      handleToolResult,
    };
  }

  return {
    normalizeMediaPath,
    parseStandaloneMediaLine,
    extractInlineMedia,
    isE2eOrMediaCommand,
    extractCommandMedia,
    formatBytes,
    formatTimestamp,
    frameFilename,
    createMediaFigure,
    createEvidenceCard,
    createSessionTracker,
  };
});
