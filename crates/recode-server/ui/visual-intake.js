"use strict";
// Visual Intake & Draw-Over Annotation Studio (`visual-intake.js`).
// Lets users snap any macOS screen region (`screencapture -i`), load a screenshot, draw vector
// arrows, highlight boxes, freehand strokes, and numbered callouts on an HTML5 canvas, and attach
// the annotated PNG directly into Chat as a `@.recode/attachments/...` multimodal reference.
(() => {
  const token = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function api(method, path, body) {
    const headers = {};
    const tok = token();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function btn(label, cls, onClick, title) {
    const b = make("button", cls || "button quiet btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  let modalEl = null;
  function closeModal() {
    if (modalEl) { modalEl.remove(); modalEl = null; }
  }

  function drawArrow(ctx, x1, y1, x2, y2, color) {
    const headLen = 14;
    const angle = Math.atan2(y2 - y1, x2 - x1);
    ctx.save();
    ctx.strokeStyle = color;
    ctx.fillStyle = color;
    ctx.lineWidth = 3.5;
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.lineTo(x2, y2);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(x2, y2);
    ctx.lineTo(x2 - headLen * Math.cos(angle - Math.PI / 6), y2 - headLen * Math.sin(angle - Math.PI / 6));
    ctx.lineTo(x2 - headLen * Math.cos(angle + Math.PI / 6), y2 - headLen * Math.sin(angle + Math.PI / 6));
    ctx.closePath();
    ctx.fill();
    ctx.restore();
  }

  function setIco(el, iconName, label, size = 13) {
    if (typeof globalThis.rcSetIconText === "function") {
      return globalThis.rcSetIconText(el, iconName, label, size);
    }
    el.textContent = label;
    return el;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = btn(label, cls, onClick, title);
    return setIco(b, iconName, label, 13);
  }

  function openAnnotator(initialImgUrl = "", initialNote = "") {
    closeModal();
    const wrap = make("div", "rebot-sheet");
    const card = make("div", "rebot-sheet-card rc-bake-modal-card");
    const head = make("div", "rebot-sheet-head");
    const hTitle = make("h3", null);
    setIco(hTitle, "camera", "Snap & Draw-Over Visual Studio", 16);
    head.append(
      hTitle,
      btn("Close", "button quiet btn-xs", closeModal, "Close"),
    );

    const toolbar = make("div", "rc-annot-toolbar");
    let activeTool = "arrow";
    let activeColor = "#fb7185";
    const shapes = [];
    let bgImage = null;
    let calloutSeq = 1;

    const canvas = make("canvas", "rc-annot-canvas");
    canvas.width = 920;
    canvas.height = 520;
    const ctx = canvas.getContext("2d");

    function redraw() {
      if (!ctx) return;
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      ctx.fillStyle = "#0e121a";
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      if (bgImage) {
        const scale = Math.min(canvas.width / bgImage.width, canvas.height / bgImage.height);
        const w = bgImage.width * scale;
        const h = bgImage.height * scale;
        ctx.drawImage(bgImage, (canvas.width - w) / 2, (canvas.height - h) / 2, w, h);
      } else {
        ctx.fillStyle = "rgba(255,255,255,0.35)";
        ctx.font = "14px system-ui, sans-serif";
        ctx.textAlign = "center";
        ctx.fillText("Click 'Snap Mac Region', 'Snap App Preview', or 'Load Image', then draw arrows & callouts", canvas.width / 2, canvas.height / 2);
      }
      for (const s of shapes) {
        if (s.kind === "arrow") {
          drawArrow(ctx, s.x1, s.y1, s.x2, s.y2, s.color);
        } else if (s.kind === "box") {
          ctx.save();
          ctx.strokeStyle = s.color;
          ctx.lineWidth = 3;
          ctx.strokeRect(s.x1, s.y1, s.x2 - s.x1, s.y2 - s.y1);
          ctx.restore();
        } else if (s.kind === "pen" && s.pts.length > 1) {
          ctx.save();
          ctx.strokeStyle = s.color;
          ctx.lineWidth = 3;
          ctx.lineCap = "round";
          ctx.beginPath();
          ctx.moveTo(s.pts[0][0], s.pts[0][1]);
          for (let i = 1; i < s.pts.length; i++) ctx.lineTo(s.pts[i][0], s.pts[i][1]);
          ctx.stroke();
          ctx.restore();
        } else if (s.kind === "label") {
          ctx.save();
          ctx.font = "bold 13px system-ui, sans-serif";
          const pad = 8;
          const tw = ctx.measureText(s.text).width;
          ctx.fillStyle = s.color;
          ctx.fillRect(s.x, s.y - 20, tw + pad * 2, 24);
          ctx.fillStyle = "#090b0f";
          ctx.textAlign = "left";
          ctx.fillText(s.text, s.x + pad, s.y - 4);
          ctx.restore();
        }
      }
    }

    function loadImgUrl(url) {
      if (!url) return;
      const img = new Image();
      img.crossOrigin = "anonymous";
      img.onload = () => {
        bgImage = img;
        redraw();
      };
      img.onerror = () => { noteEl.textContent = "No picture: it could not be loaded."; };
      img.src = url;
    }

    const noteEl = make("span", "rebot-card-meta");
    noteEl.textContent = initialNote;
    noteEl.setAttribute("role", "status");
    const snapMacBtn = icoBtn("camera", "Snap Mac Region", "button secondary btn-xs", async (b) => {
      b.disabled = true;
      try {
        loadImgUrl(await snapScreen());
        noteEl.textContent = "";
      } catch (err) { noteEl.textContent = `No picture: ${err.message}`; } finally { b.disabled = false; }
    }, "Select any region on your Mac screen to annotate");

    const snapAppBtn = icoBtn("image", "Snap App Preview", "button quiet btn-xs", async (b) => {
      b.disabled = true;
      try {
        const audit = await api("POST", "/api/visual/audit", { synthesize: false });
        if (audit.screenshot_path) {
          loadImgUrl(await projectImageUrl(audit.screenshot_path));
        }
        noteEl.textContent = audit.screenshot_path ? "" : "No picture: the preview could not be captured.";
      } catch (err) { noteEl.textContent = `No picture: ${err.message}`; } finally { b.disabled = false; }
    }, "Capture your live workspace preview onto the canvas");

    const fileIn = make("input", null);
    fileIn.type = "file";
    fileIn.accept = "image/*";
    fileIn.hidden = true;
    fileIn.addEventListener("change", () => {
      const f = fileIn.files?.[0];
      if (!f) return;
      const reader = new FileReader();
      reader.onload = () => loadImgUrl(String(reader.result || ""));
      reader.readAsDataURL(f);
    });
    const uploadBtn = icoBtn("folder", "Load Image", "button quiet btn-xs", () => fileIn.click());

    const toolBtns = [];
    for (const [id, iconName, label] of [
      ["arrow", "ship", "Arrow"],
      ["box", "split", "Box"],
      ["pen", "pen", "Draw"],
      ["label", "tag", "Callout"],
    ]) {
      const tb = icoBtn(iconName, label, id === activeTool ? "button primary btn-xs" : "button quiet btn-xs", () => {
        activeTool = id;
        for (const [tid, elB] of toolBtns) {
          elB.className = tid === activeTool ? "button primary btn-xs rc-ico-inline" : "button quiet btn-xs rc-ico-inline";
        }
      });
      toolBtns.push([id, tb]);
    }

    const colorWrap = make("div", "rc-color-swatches");
    for (const hex of ["#fb7185", "#4ade80", "#fbbf24", "#60a5fa"]) {
      const sw = make("button", "rc-color-dot");
      sw.type = "button";
      sw.style.background = hex;
      sw.addEventListener("click", () => { activeColor = hex; });
      colorWrap.append(sw);
    }

    const undoBtn = btn("↶ Undo", "button quiet btn-xs", () => {
      shapes.pop();
      redraw();
    });
    const clearBtn = btn("Clear", "button quiet btn-xs", () => {
      shapes.length = 0;
      calloutSeq = 1;
      redraw();
    });

    toolbar.append(
      snapMacBtn,
      snapAppBtn,
      uploadBtn,
      fileIn,
      ...toolBtns.map(([, b]) => b),
      colorWrap,
      undoBtn,
      clearBtn,
      noteEl,
    );

    let dragShape = null;
    function coords(ev) {
      const r = canvas.getBoundingClientRect();
      return [
        ((ev.clientX - r.left) / r.width) * canvas.width,
        ((ev.clientY - r.top) / r.height) * canvas.height,
      ];
    }

    canvas.addEventListener("mousedown", (ev) => {
      const [x, y] = coords(ev);
      if (activeTool === "label") {
        const txt = window.prompt("Callout note (e.g. 'Align button here'):", `#${calloutSeq}`);
        if (txt && txt.trim()) {
          shapes.push({ kind: "label", x, y, text: txt.trim(), color: activeColor });
          calloutSeq += 1;
          redraw();
        }
        return;
      }
      if (activeTool === "pen") {
        dragShape = { kind: "pen", pts: [[x, y]], color: activeColor };
      } else {
        dragShape = { kind: activeTool, x1: x, y1: y, x2: x, y2: y, color: activeColor };
      }
      shapes.push(dragShape);
    });

    canvas.addEventListener("mousemove", (ev) => {
      if (!dragShape) return;
      const [x, y] = coords(ev);
      if (dragShape.kind === "pen") dragShape.pts.push([x, y]);
      else { dragShape.x2 = x; dragShape.y2 = y; }
      redraw();
    });

    window.addEventListener("mouseup", () => { dragShape = null; });

    const foot = make("div", "orb-form-row");
    const noteIn = make("input", "rebot-input");
    noteIn.placeholder = "Describe what to build or change at the marked arrows/callouts…";
    const sendBtn = btn("↳ Attach Annotated Visual to Chat", "button primary", async (b) => {
      b.disabled = true;
      try {
        const dataUrl = canvas.toDataURL("image/png");
        const uploaded = await api("POST", "/api/attachments", {
          name: `annotated-${Date.now()}.png`,
          mime: "image/png",
          data_base64: dataUrl,
          width: canvas.width,
          height: canvas.height,
        });
        const promptBox = document.getElementById("prompt");
        if (promptBox && uploaded.relative_path) {
          const note = noteIn.value.trim() || "Apply the visual changes marked on this annotated screenshot:";
          const cur = promptBox.value.trim();
          promptBox.value = `${cur ? `${cur}\n\n` : ""}${note}\n@${uploaded.relative_path} (annotated screenshot ${canvas.width}x${canvas.height})`;
          promptBox.dispatchEvent(new Event("input", { bubbles: true }));
          promptBox.focus();
        }
        closeModal();
      } catch {} finally { b.disabled = false; }
    });
    foot.append(noteIn, sendBtn);

    card.append(head, toolbar, canvas, foot);
    wrap.append(card);
    wrap.addEventListener("click", (ev) => { if (ev.target === wrap) closeModal(); });
    document.body.append(wrap);
    modalEl = wrap;
    redraw();
    if (initialImgUrl) loadImgUrl(initialImgUrl);
  }

  async function snapScreenAndAnnotate() {
    openAnnotator("");
    try {
      openAnnotator(await snapScreen());
    } catch (err) {
      openAnnotator("", `No picture: ${err.message}`);
    }
  }

  /** Lets the person pick a part of the screen, and gives the address that shows it. */
  async function snapScreen() {
    const res = await api("POST", "/api/visual/snap-screen", { interactive: true });
    if (!res.ok) throw new Error(res.message || "The screen was not captured.");
    return projectImageUrl(res.relative_path);
  }

  /** The address that shows an image file of the project. It works for a short time. */
  async function projectImageUrl(path) {
    return (await api("POST", "/api/media/ticket", { path })).url;
  }

  async function extractUrlBlueprint(url, captureScreenshot = false) {
    return api("POST", "/api/visual/url-blueprint", {
      url,
      capture_screenshot: captureScreenshot,
    });
  }

  globalThis.RecodeVisualIntake = {
    openAnnotator,
    snapScreenAndAnnotate,
    snapScreen,
    extractUrlBlueprint,
    projectImageUrl,
  };
})();
