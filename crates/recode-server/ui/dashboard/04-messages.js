
/** `allowPills`: whether a path in backticks becomes a button that opens the file. Never
    inside a link, where a button would be a control inside a control. */
function inlineCopy(value, kind) {
  const copy = document.createElement("input");
  copy.type = "button";
  copy.value = "⧉";
  copy.className = "entry-action-btn";
  copy.title = `Copy ${kind}`;
  copy.setAttribute("aria-label", copy.title);
  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(value);
      showMagicToast("Copied", "");
    } catch {
      showMagicToast("Couldn't copy", "Select the value and copy it manually.");
    }
  });
  return copy;
}

function appendAddressText(parent, text, enabled) {
  if (!enabled) {
    parent.append(document.createTextNode(text));
    return;
  }
  const addresses = /\b(?:0x[0-9a-fA-F]{40}|[1-9A-HJ-NP-Za-km-z]{32,44})\b/g;
  let offset = 0;
  for (const m of text.matchAll(addresses)) {
    // Avoid inserting controls into the middle of a path or URL.
    if (/[/:?=#@%-]/.test(text[m.index - 1] || "") || /[/?=#%-]/.test(text[m.index + m[0].length] || "")) continue;
    const end = m.index + m[0].length;
    parent.append(document.createTextNode(text.slice(offset, end)), inlineCopy(m[0], "address"));
    offset = end;
  }
  parent.append(document.createTextNode(text.slice(offset)));
}

function parseInlineFileRef(token) {
  const m = String(token || "").match(
    /^((?:[A-Za-z0-9_.-]+\/)+[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}|README\.md|Cargo\.toml|package\.json|install\.sh|Makefile)(?:(?::(\d+)(?::\d+|-\d+)?)|(?:#L(\d+)(?:-L?\d+)?))?$/,
  );
  return m ? { path: m[1], line: Number(m[2] || m[3] || 0) } : null;
}

function appendInlineMarkdown(parent, rawText, allowPills = true) {
  const tokenRe = /`([^`\n]+)`|(!?)\[([^\]\n]*)\]\(([^)\s]+)\)|\*\*([^*\n]+)\*\*|\*([^*\n]+)\*/g;
  let last = 0;
  let match;
  while ((match = tokenRe.exec(rawText)) !== null) {
    if (match.index > last) appendAddressText(parent, rawText.slice(last, match.index), allowPills);
    if (match[1] !== undefined) {
      const token = match[1];
      const fileRef = parseInlineFileRef(token);
      if (fileRef && allowPills && typeof openEditorFile === "function") {
        const pill = document.createElement("button");
        pill.type = "button";
        pill.className = "md-file-pill";
        pill.textContent = token;
        pill.title = fileRef.line > 0 ? `Open ${fileRef.path} at line ${fileRef.line}` : `Open ${fileRef.path} in Files`;
        pill.addEventListener("click", () => { switchView("files"); void openEditorFile(fileRef.path, true, fileRef.line); });
        parent.append(pill);
      } else {
        const code = document.createElement("code");
        code.textContent = token;
        if (allowPills) {
          code.className = "md-inline-code";
          code.title = "Click to copy";
          code.addEventListener("click", () => {
            void navigator.clipboard?.writeText(token).then(() => showMagicToast("Copied", token.slice(0, 48)));
          });
        }
        parent.append(code);
      }
    } else if (match[3] !== undefined && match[4] !== undefined) {
      const isBang = match[2] === "!";
      const localMedia = isBang ? globalThis.RecodeChatMedia?.normalizeMediaPath(match[4]) : null;
      if (localMedia) {
        const code = document.createElement("code");
        code.textContent = match[3] ? `${match[3]} (${localMedia.path})` : localMedia.path;
        parent.append(code);
        last = tokenRe.lastIndex;
        continue;
      }
      let safeHref = null;
      try {
        const rawUrl = match[4];
        if (!isBang && /^https?:\/\//i.test(rawUrl)) {
          const parsed = new URL(rawUrl);
          if (parsed.protocol === "http:" || parsed.protocol === "https:") safeHref = rawUrl;
        }
      } catch { safeHref = null; }
      if (safeHref) {
        const a = document.createElement("a");
        a.href = safeHref;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        appendInlineMarkdown(a, match[3], false);
        parent.append(a);
        if (allowPills) parent.append(inlineCopy(safeHref, "link address"));
      } else {
        parent.append(document.createTextNode(match[0]));
      }
    } else if (match[5] !== undefined) {
      const strong = document.createElement("strong");
      appendInlineMarkdown(strong, match[5], allowPills);
      parent.append(strong);
    } else if (match[6] !== undefined) {
      const em = document.createElement("em");
      appendInlineMarkdown(em, match[6], allowPills);
      parent.append(em);
    }
    last = tokenRe.lastIndex;
  }
  if (last < rawText.length) appendAddressText(parent, rawText.slice(last), allowPills);
}

function renderMarkdown(rawText, limit) {
  const frag = document.createDocumentFragment();
  const text = displayText(rawText, limit);
  const lines = text.split("\n");
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    if (/^\s*```/.test(line)) {
      const lang = line.replace(/^\s*```/, "").trim();
      const codeLines = [];
      i++;
      while (i < lines.length && !/^\s*```/.test(lines[i])) {
        codeLines.push(lines[i]);
        i++;
      }
      const fenceClosed = i < lines.length;
      if (fenceClosed) i++;
      const pre = document.createElement("pre");
      pre.className = "md-code";
      if (lang) pre.dataset.lang = lang.slice(0, 32);
      const code = document.createElement("code");
      code.textContent = codeLines.join("\n");
      pre.append(code);
      const block = document.createElement("div");
      block.className = "md-code-block";
      block.dataset.lang = (lang || "code").slice(0, 24);
      // A button input's label does not leak into Copy response's textContent.
      const copy = document.createElement("input");
      copy.type = "button";
      copy.className = "entry-action-btn";
      copy.value = "Copy";
      copy.setAttribute("aria-label", "Copy code block");
      copy.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(code.textContent);
          copy.value = "Copied";
          setTimeout(() => { copy.value = "Copy"; }, 1400);
          showMagicToast("Code copied", "");
        } catch {
          const selection = window.getSelection();
          if (selection) {
            const range = document.createRange();
            range.selectNodeContents(code);
            selection.removeAllRanges();
            selection.addRange(range);
            showMagicToast("Code selected", "Use your system Copy command.");
          } else {
            showMagicToast("Couldn't copy code", "Select the code and copy it manually.");
          }
        }
      });
      block.append(copy, pre);
      // ```chart, ```diagram (```mermaid) and ```timeline draw as pictures once the fence closes.
      frag.append((fenceClosed && globalThis.RecodeChatVisuals?.wrap(block, lang, code.textContent)) || block);
      continue;
    }

    if (!line.trim()) { i++; continue; }

    const mediaFig = globalThis.recodeChatMediaTracker?.renderMarkdownLine(document, line);
    if (mediaFig) { frag.append(mediaFig); i++; continue; }

    const headingMatch = line.match(/^(#{1,3})\s+(.+)$/);
    if (headingMatch) {
      const h = document.createElement(`h${headingMatch[1].length}`);
      appendInlineMarkdown(h, headingMatch[2]);
      frag.append(h);
      i++;
      continue;
    }

    if (/^\s*[-*+]\s+/.test(line)) {
      const ul = document.createElement("ul");
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        const li = document.createElement("li");
        appendInlineMarkdown(li, lines[i].replace(/^\s*[-*+]\s+/, ""));
        ul.append(li);
        i++;
      }
      frag.append(ul);
      continue;
    }

    if (/^\s*\d+\.\s+/.test(line)) {
      const ol = document.createElement("ol");
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        const li = document.createElement("li");
        appendInlineMarkdown(li, lines[i].replace(/^\s*\d+\.\s+/, ""));
        ol.append(li);
        i++;
      }
      frag.append(ol);
      continue;
    }

    // The first line is text whatever it looks like: "## ", a heading whose words are still to come, is no heading yet.
    const paraLines = [];
    do {
      paraLines.push(lines[i]);
      i++;
    } while (
      i < lines.length &&
      lines[i].trim() &&
      !globalThis.RecodeChatMedia?.parseStandaloneMediaLine(lines[i]) &&
      !/^\s*```/.test(lines[i]) &&
      !/^#{1,3}\s+/.test(lines[i]) &&
      !/^\s*[-*+]\s+/.test(lines[i]) &&
      !/^\s*\d+\.\s+/.test(lines[i])
    );
    const p = document.createElement("p");
    paraLines.forEach((pLine, idx) => {
      if (idx > 0) p.append(document.createElement("br"));
      appendInlineMarkdown(p, pLine);
    });
    frag.append(p);
    for (const fig of globalThis.recodeChatMediaTracker?.renderParagraphMedia(document, paraLines) || []) frag.append(fig);
  }

  return frag;
}

/** What steers a terminal or turns text around. Other characters that nobody can see join emoji and letters. */
const STEERING_CHAR_RE = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u2028-\u202E\u2066-\u2069\p{Cs}]/gu;

/** `text` for use outside the page. Only [`STEERING_CHAR_RE`] is written out; on the page, all that nobody can see. */
function asWritten(text) {
  return String(text ?? "").replace(/\r\n/g, "\n").replace(STEERING_CHAR_RE, (ch) => safe(ch));
}

/** Keeps what the message of `row` says, for Copy, an export and a shared room. */
function keepWritten(row, text) {
  writtenText.set(row, asWritten(text));
}

/** Draws what a reply says now over what it said: see 29-growing-replies.js. */
function writeReply(row, text) {
  keepWritten(row, text);
  const body = row.querySelector(".entry-body");
  if (!globalThis.recodeGrowReply?.(body, text)) body?.replaceChildren(renderMarkdown(text));
}

/** Shows in `row` what the model in the browser answers. Until its first piece the row holds no message. */
async function showBrowserAnswer(row, ask) {
  const body = row.querySelector(".entry-body");
  let soFar = "";
  keepWritten(row, soFar);
  const result = await ask((piece) => {
    soFar += piece;
    keepWritten(row, soFar);
    if (body) body.textContent = displayText(soFar);
  });
  if (result?.text) writeReply(row, result.text);
  return result;
}

function roleOf(row) {
  return ["user", "assistant"].find((name) => row.classList.contains(name));
}

/** Who said what in the message of `row`, or null when it holds none. */
function messageOf(row) {
  const role = roleOf(row);
  const text = role && (writtenText.get(row) ?? "").trim();
  return text ? { role, text } : null;
}

/** What the message of `row` says: "" before its first word, and undefined when `row` is something else. */
globalThis.recodeWrittenText = (row) => (roleOf(row) ? writtenText.get(row) : undefined);

function renderDiff(diff) {
  const wrap = document.createElement("div");
  wrap.className = "diff-view";
  wrap.dataset.diff = "true";

  const header = document.createElement("div");
  header.className = "diff-header";
  const rawPath = typeof diff.path === "string" ? diff.path.trim() : "";
  const hunkMatch = String(diff.unified || "").match(/^@@ -\d+(?:,\d+)? \+(\d+)/m);
  const hunkLine = hunkMatch ? Number(hunkMatch[1]) : 0;
  const pathEl = document.createElement(rawPath ? "button" : "span");
  if (rawPath) {
    pathEl.type = "button";
    pathEl.className = "diff-path diff-path-btn mono";
    pathEl.title = hunkLine > 0 ? `Open ${rawPath} at line ${hunkLine}` : `Open ${rawPath} in Files`;
    pathEl.addEventListener("click", () => { switchView("files"); void openEditorFile(rawPath, true, hunkLine); });
  } else {
    pathEl.className = "diff-path mono";
  }
  pathEl.textContent = safe(rawPath || "File diff");
  const counts = document.createElement("span");
  counts.className = "diff-counts mono";
  const added = Number.isSafeInteger(diff.added) ? diff.added : 0;
  const removed = Number.isSafeInteger(diff.removed) ? diff.removed : 0;
  counts.textContent = `+${added} -${removed}`;
  header.append(pathEl, counts);

  const body = document.createElement("div");
  body.className = "diff-body mono";
  const text = displayText(diff.unified || "");
  for (const line of text.split("\n")) {
    let el;
    if (line.startsWith("+++") || line.startsWith("---")) {
      el = document.createElement("div");
      el.className = "diff-line diff-meta";
    } else if (line.startsWith("@@")) {
      el = document.createElement("div");
      el.className = "diff-line diff-hunk";
    } else if (line.startsWith("+")) {
      el = document.createElement("ins");
      el.className = "diff-line diff-add";
    } else if (line.startsWith("-")) {
      el = document.createElement("del");
      el.className = "diff-line diff-del";
    } else {
      el = document.createElement("div");
      el.className = "diff-line diff-ctx";
    }
    el.textContent = line;
    body.append(el);
  }

  wrap.append(header, body);
  return wrap;
}

function scrollIfFollowing(follow) {
  ui["thread-caption"].textContent = trimmed || startMissing
    ? "Older entries trimmed"
    : follow
      ? "In order"
      : "New activity below";
  if (follow) ui.timeline.scrollTop = ui.timeline.scrollHeight;
}

/** Says in `at` when something was written: the time, with the day when that is not today. Nothing when nobody knows. */
function timeOf(ms, at = document.createElement("time")) {
  at.className = "entry-time";
  at.textContent = at.title = "";
  if (!Number.isSafeInteger(ms) || ms <= 0) return at;
  const when = new Date(ms);
  const clock = when.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  const isToday = when.toDateString() === new Date().toDateString();
  at.textContent = isToday ? clock : `${when.toLocaleDateString([], { month: "short", day: "numeric" })}, ${clock}`;
  at.title = when.toLocaleString();
  return at;
}

function createEntryElement(kind, title, tag, text, detail, options = {}) {
  ui["empty-state"].hidden = true;
  const row = document.createElement("article");
  row.className = `entry ${kind}`;
  const pictures = (options.attachments ?? []).map((one) => `[image: ${one?.name || "image"}]`);
  keepWritten(row, [text, ...pictures].filter(Boolean).join("\n"));

  if (kind === "tool" || kind === "thinking") {
    row.classList.add("activity-entry");
    const fold = document.createElement("details");
    fold.className = "activity-row";
    const summary = document.createElement("summary");
    summary.className = "activity-summary";
    const labelSpan = document.createElement("span");
    labelSpan.className = "activity-label";
    labelSpan.textContent = safe(title || (kind === "thinking" ? "Thought" : "Tool"));
    summary.append(labelSpan);
    if (tag) {
      const stateSpan = document.createElement("span");
      stateSpan.className = `activity-state state-${safe(tag).replace(/[^a-z0-9_-]/gi, "")}`;
      stateSpan.textContent = safe(tag);
      summary.append(stateSpan);
    }
    const detailWrap = document.createElement("div");
    detailWrap.className = "activity-detail";
    if (options.diff && options.diff.kind === "diff" && typeof options.diff.unified === "string") {
      const diffWrap = document.createElement("div");
      diffWrap.className = "entry-body";
      diffWrap.append(renderDiff(options.diff));
      detailWrap.append(diffWrap);
    } else if (text) {
      const bodyEl = document.createElement("div");
      bodyEl.className = "entry-body";
      bodyEl.textContent = displayText(text);
      detailWrap.append(bodyEl);
    }
    if (detail) {
      const pre = document.createElement("pre");
      pre.className = "activity-pre";
      pre.textContent = displayText(detail);
      detailWrap.append(pre);
    }
    fold.append(summary, detailWrap);
    row.append(fold);
    return row;
  }

  const icon = document.createElement("div");
  icon.className = "entry-icon";
  icon.setAttribute("aria-hidden", "true");
  icon.append(createEntryIconSvg(kind));

  const body = document.createElement("div");
  body.className = "entry-main";
  const head = document.createElement("div");
  head.className = "entry-head";
  const name = document.createElement("span");
  name.textContent = safe(title);
  head.append(name);
  if (tag) {
    const label = document.createElement("span");
    label.className = "entry-tag";
    label.textContent = safe(tag);
    head.append(label);
  }
  body.append(head);

  if (options.diff && options.diff.kind === "diff" && typeof options.diff.unified === "string") {
    const content = document.createElement("div");
    content.className = "entry-body";
    content.append(renderDiff(options.diff));
    body.append(content);
  } else if (text) {
    const content = document.createElement("div");
    content.className = "entry-body";
    if (options.markdown) {
      content.append(renderMarkdown(text));
    } else {
      content.textContent = displayText(text);
    }
    body.append(content);
  }

  if (detail) {
    const fold = document.createElement("details");
    const summary = document.createElement("summary");
    summary.textContent = "View details";
    const pre = document.createElement("pre");
    pre.textContent = displayText(detail);
    fold.append(summary, pre);
    body.append(fold);
  }
  if (Array.isArray(options.attachments) && options.attachments.length > 0) {
    const strip = document.createElement("div");
    strip.className = "entry-attachments";
    for (const att of options.attachments) {
      const hasData = typeof att?.dataUrl === "string" && att.dataUrl.startsWith("data:image/");
      if (!hasData && !att?.name) continue;
      const { button, img } = chatImages.thumbnail(document, safe(att.name || "image"), openImageViewer);
      if (hasData) img.src = att.dataUrl;
      else void showAttachmentImage(img, att.name);
      strip.append(button);
    }
    if (strip.childElementCount > 0) body.append(strip);
  }

  if (kind === "user" && text && tag !== "!shell") {
    row.dataset.userPrompt = String(text);
    const footer = document.createElement("div");
    footer.className = "entry-footer";
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.className = "entry-action-btn";
    copyBtn.textContent = "Copy";
    copyBtn.title = "Copy prompt";
    copyBtn.addEventListener("click", () => {
      void navigator.clipboard?.writeText(String(text)).then(() => showMagicToast("Copied prompt", ""));
    });
    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "entry-action-btn";
    editBtn.textContent = "Edit";
    editBtn.title = "Load prompt into composer to edit and resend";
    editBtn.addEventListener("click", () => {
      putInBox(String(text));
    });
    footer.append(copyBtn, editBtn);
    body.append(footer);
  } else if (options.forkable !== false && kind === "assistant") {
    const footer = document.createElement("div");
    footer.className = "entry-footer";
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.className = "entry-action-btn";
    copyBtn.textContent = "Copy";
    copyBtn.title = "Copy response";
    copyBtn.addEventListener("click", () => {
      const txt = writtenText.get(row);
      if (txt && navigator.clipboard?.writeText) {
        void navigator.clipboard.writeText(txt).then(() => showMagicToast("Copied reply", ""));
      }
    });
    const retryBtn = document.createElement("button");
    retryBtn.type = "button";
    retryBtn.className = "entry-action-btn";
    retryBtn.textContent = "Retry";
    retryBtn.title = "Re-run the preceding prompt";
    retryBtn.addEventListener("click", () => {
      let prev = row.previousElementSibling;
      while (prev && !prev.dataset?.userPrompt) prev = prev.previousElementSibling;
      const promptText = prev?.dataset?.userPrompt || "";
      if (!promptText) return;
      if (!active) void submitPromptText(promptText);
      else putInBox(promptText);
    });
    const forkBtn = document.createElement("button");
    forkBtn.type = "button";
    forkBtn.className = "entry-action-btn entry-fork-btn";
    forkBtn.textContent = "Fork";
    forkBtn.title = "Go on from this reply in a copy of the conversation";
    forkBtn.addEventListener("click", () => void forkHere(row));
    const reportBtn = document.createElement("button");
    reportBtn.type = "button";
    reportBtn.className = "entry-action-btn";
    reportBtn.textContent = "Report a mistake";
    reportBtn.title = "Keep a note of what was wrong with this reply";
    reportBtn.addEventListener("click", () => void reportMistake(row));
    footer.append(copyBtn, retryBtn, forkBtn, reportBtn, timeOf("at" in options ? options.at : Date.now()));
    body.append(footer);
  }

  row.append(icon, body);
  return row;
}

function upsertToolEntry(key, name, phase, inputOrDetail, diffObj) {
  let existing = key ? toolRowMap.get(key) : null;
  if (!existing && (phase === "running" || phase === "done" || phase === "error")) {
    const targetName = name || "Tool";
    for (const candidate of toolRowMap.values()) {
      if (
        candidate.row?.isConnected &&
        candidate.name === targetName &&
        (candidate.phase === "queued" || candidate.phase === "running")
      ) {
        existing = candidate;
        if (key) toolRowMap.set(key, candidate);
        break;
      }
    }
  }
  const isResult = typeof inputOrDetail === "string";
  const input =
    inputOrDetail && typeof inputOrDetail === "object" ? inputOrDetail : existing?.input || null;
  const result = isResult ? inputOrDetail : existing?.result || "";
  const diff = diffObj || existing?.diff || null;
  const toolName = name || existing?.name || (isResult ? "Tool result" : "Tool");
  if (existing && existing.row?.isConnected) {
    Object.assign(existing, { name: toolName, phase, input, result, diff });
    writeToolStep(existing.row, toolName, input, phase);
    const detailWrap = existing.row.querySelector(".activity-detail");
    if (detailWrap) fillToolDetail(detailWrap, input, result, diff);
    // At once: the thread glides to what only changed its size, and the end of the output would come in sight later.
    scrollIfFollowing(timelineFollowing);
    return existing.row;
  }
  const row = entry("tool", toolName, phase, "", "");
  const detailWrap = row.querySelector(".activity-detail");
  if (detailWrap) fillToolDetail(detailWrap, input, result, diff);
  writeToolStep(row, toolName, input, phase);
  if (key) toolRowMap.set(key, { row, name: toolName, phase, input, result, diff });
  return row;
}

/** Steps still running when their turn ended. Their outcome is not known, so they never say
    "done": `finalPhase` is "unknown" unless the caller knows better. */
function finalizeActiveToolRows(finalPhase = "unknown") {
  for (const item of toolRowMap.values()) {
    if (!item.row?.isConnected) continue;
    if (item.phase === "queued" || item.phase === "running") {
      item.phase = finalPhase;
      writeToolStep(item.row, item.name, item.input, finalPhase);
    }
  }
}

function entry(kind, title, tag, text, detail, options = {}) {
  if (kind === "user") timelineFollowing = true;
  const follow = timelineFollowing;
  const row = createEntryElement(kind, title, tag, text, detail, options);
  if ((kind === "tool" || kind === "thinking") && !options.standalone) {
    chatActivity.addStep(openActivityGroup(), row);
  } else {
    settleActivity();
    ui.timeline.insertBefore(row, globalThis.endOfThread?.() ?? typingIndicatorEl());
  }
  entries++;
  if (entries > MAX_TIMELINE_ENTRIES) trimOldestEntry();
  scrollIfFollowing(follow);
  return row;
}

/** Drops the oldest message, or the oldest step of the oldest activity group. */
function trimOldestEntry() {
  const oldest = ui.timeline.querySelector(":scope > .entry");
  if (!oldest) return;
  if (chatActivity.isGroup(oldest)) {
    oldest.querySelector(".activity-group-steps > .entry")?.remove();
    if (oldest.querySelector(".activity-group-steps > .entry")) chatActivity.render(oldest);
    else oldest.remove();
  } else {
    const message = messageOf(oldest);
    if (message) olderMessages.push(message);
    oldest.remove();
  }
  entries--;
  trimmed = true;
}

function clearTimelineEntries() {
  if (streaming.rafId) {
    window.cancelAnimationFrame(streaming.rafId);
    streaming.rafId = 0;
  }
  streaming.dirtyThinking = false;
  streaming.dirtyText = false;
  for (const el of ui.timeline.querySelectorAll(".entry")) el.remove();
  entries = 0;
  trimmed = startMissing = false;
  olderMessages = [];
  timelineFollowing = true;
  activeThreadTitle = "";
  toolRowMap.clear();
  swarmChatCardMap.clear();
  openActivity = null;
  if (currentView === "session" && ui["breadcrumb-view"]) {
    ui["breadcrumb-view"].textContent = "Chat";
  }
  resetStreaming();
  // The meter line belongs to the conversation that is leaving: a new one has not spent anything.
  hideUnpluggedMeter();
  ui["empty-state"].hidden = false;
}

function hideUnpluggedMeter() {
  if (!ui["unplugged-meter"]) return;
  ui["unplugged-meter"].hidden = true;
  ui["unplugged-meter"].textContent = "";
}

function updateLiveStreamingEntry(type, chunk) {
  let immediate = false;
  if (type === "thinking") {
    streaming.thinkingText += chunk;
    streaming.dirtyThinking = true;
    immediate = !streaming.thinkingEl;
  } else {
    streaming.textContent += chunk;
    streaming.dirtyText = true;
    immediate = !streaming.textEl;
  }
  if (immediate) {
    flushStreamingNow();
  } else if (!streaming.rafId && !globalThis.isAway?.()) {
    // A chat that is away has all of it written when it comes back.
    streaming.rafId = window.requestAnimationFrame(flushStreamingNow);
  }
}

/* Only the reader can stop following: a smooth programmatic scroll also fires scroll events
   while new text is still growing the thread, and those must not count as scrolling away. */
const FOLLOW_NEAR_BOTTOM_PX = 80;
const READER_SCROLL_WINDOW_MS = 600;
let lastReaderScrollAt = 0;

/** What the reader does in a thread. */
function readThread(thread) {
  for (const type of ["wheel", "touchmove", "pointerdown", "keydown"]) {
    thread.addEventListener(type, () => (lastReaderScrollAt = performance.now()), {
      passive: true,
    });
  }

  /* Opening a closed step pushes what is below it down. While following, the thread would
     then scroll to the bottom and carry the opened steps out of view, so opening one (except in
     the live group, where the newest step is at the bottom) stops following. The click runs
     before the fold opens. */
  thread.addEventListener(
    "click",
    (event) => {
      const summary =
        event.target instanceof Element
          ? event.target.closest(".activity-group-summary, .activity-summary")
          : null;
      const fold = summary?.parentElement;
      if (!fold || fold.open || summary.closest(".activity-group.is-live")) return;
      timelineFollowing = false;
    },
    true,
  );

  let before = 0;
  thread.addEventListener(
    "scroll",
    () => {
      const isBack = thread.scrollTop < before;
      before = thread.scrollTop;
      // The news of it can come after the reader went to another chat.
      if (thread !== ui.timeline) return;
      const nearBottom = thread.scrollHeight - thread.scrollTop - thread.clientHeight < FOLLOW_NEAR_BOTTOM_PX;
      const readerScrolled = performance.now() - lastReaderScrollAt < READER_SCROLL_WINDOW_MS;
      if (nearBottom) timelineFollowing = true;
      else if (readerScrolled && isBack) timelineFollowing = false;
      if (!trimmed && timelineFollowing) {
        ui["thread-caption"].textContent = "In order";
      }
    },
    { passive: true },
  );
}

function showEditorContext(value) {
  if (
    !value ||
    typeof value.path !== "string" ||
    !value.path ||
    typeof value.text !== "string" ||
    !value.text ||
    new TextEncoder().encode(value.path).length > 1024 ||
    new TextEncoder().encode(value.text).length > 8192 ||
    !Number.isSafeInteger(value.first_line) ||
    value.first_line < 1 ||
    !Number.isSafeInteger(value.last_line) ||
    value.last_line < value.first_line ||
    typeof value.unsaved !== "boolean" ||
    typeof value.redacted !== "boolean"
  ) {
    entry(
      "warning",
      "Editor selection unavailable",
      "not added",
      "The selection could not be displayed safely. Select it again in your editor.",
    );
    return;
  }
  pendingEditor = value;
  ui["editor-context"].hidden = false;
  ui["editor-path"].textContent =
    `${safe(value.path)} · lines ${value.first_line}–${value.last_line}`;
  ui["editor-preview"].textContent = safe(value.text);
  const notes = [
    "This selection is not sent to a model until you add it to the task and send. It may contain private data; review it first.",
  ];
  if (value.unsaved)
    notes.push("It includes unsaved editor text; the file on disk may differ.");
  if (value.redacted)
    notes.push(
      "Recognized credential-like text was redacted; other secrets may remain.",
    );
  if (safe(value.text) !== value.text || safe(value.path) !== value.path)
    notes.push(
      "Control characters are displayed as escapes and will be added that way.",
    );
  ui["editor-note"].textContent = notes.join(" ");
}
