"use strict";
// Draw on a screenshot: a sheet with a picture of the screen, of the app or from a file, on which the person draws arrows,
// boxes, lines and texts. The picture goes into the project, and its name into the message box (`@.recode/attachments/...`).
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
    const b = make("button", cls, label);
    b.type = "button";
    if (title) b.title = title;
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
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

  function drawShape(ctx, s) {
    if (s.kind === "arrow") return drawArrow(ctx, s.x1, s.y1, s.x2, s.y2, s.color);
    ctx.save();
    ctx.strokeStyle = s.color;
    ctx.lineWidth = 3;
    if (s.kind === "box") {
      ctx.strokeRect(s.x1, s.y1, s.x2 - s.x1, s.y2 - s.y1);
    } else if (s.kind === "pen") {
      ctx.lineCap = "round";
      ctx.beginPath();
      s.pts.forEach(([x, y], i) => (i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y)));
      ctx.stroke();
    } else {
      ctx.font = "bold 13px system-ui, sans-serif";
      const pad = 8;
      ctx.fillStyle = s.color;
      ctx.fillRect(s.x, s.y - 20, ctx.measureText(s.text).width + pad * 2, 24);
      ctx.fillStyle = "#090b0f";
      ctx.textAlign = "left";
      ctx.fillText(s.text, s.x + pad, s.y - 4);
    }
    ctx.restore();
  }

  const TOOLS = [["arrow", "Arrow"], ["box", "Box"], ["pen", "Line"], ["label", "Text"]];
  const COLORS = [["Red", "#fb7185"], ["Green", "#4ade80"], ["Yellow", "#fbbf24"], ["Blue", "#60a5fa"]];
  const BEGIN = "Take a picture or choose one, then draw on it.";

  /** One of a few buttons is the chosen one. `make` gives the button for a choice. */
  function oneOf(choices, make, choose) {
    const buttons = choices.map((choice) => make(choice, (b) => {
      choose(choice);
      mark(b);
    }));
    const mark = (chosen) => {
      for (const b of buttons) {
        b.classList.toggle("is-active", b === chosen);
        b.setAttribute("aria-pressed", String(b === chosen));
      }
    };
    mark(buttons[0]);
    return buttons;
  }

  function openAnnotator(initialImgUrl = "", initialNote = "") {
    let [[tool], [, color], picture, drawn, nextNumber] = [TOOLS[0], COLORS[0], null, null, 1];
    let shapes = [];
    const canvas = Object.assign(make("canvas", "rc-annot-canvas"), { width: 920, height: 520 });
    const ctx = canvas.getContext("2d");
    const said = make("p", null, initialNote || BEGIN);
    said.setAttribute("role", "status");
    const say = (text) => { said.textContent = text; said.hidden = !text; };

    function redraw() {
      if (!ctx) return;
      ctx.fillStyle = "#0e121a";
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      if (picture) {
        const scale = Math.min(canvas.width / picture.width, canvas.height / picture.height);
        const [w, h] = [picture.width * scale, picture.height * scale];
        ctx.drawImage(picture, (canvas.width - w) / 2, (canvas.height - h) / 2, w, h);
      }
      for (const shape of shapes) drawShape(ctx, shape);
    }

    function show(url) {
      const img = new Image();
      img.crossOrigin = "anonymous";
      img.onload = () => {
        picture = img;
        say("");
        redraw();
      };
      img.onerror = () => say("No picture: it could not be loaded.");
      img.src = url;
    }

    /** A button that gets a picture. `find` gives its address. */
    const source = (name, title, find) => btn(name, "button btn-xs", async (b) => {
      b.disabled = true;
      try { show(await find()); } catch (error) { say(`No picture: ${error.message}`); } finally { b.disabled = false; }
    }, title);

    const file = Object.assign(make("input"), { type: "file", accept: "image/*" });
    file.addEventListener("change", () => {
      if (!file.files?.[0]) return;
      const reader = new FileReader();
      reader.onload = () => show(String(reader.result || ""));
      reader.onerror = () => say("No picture: the file could not be read.");
      reader.readAsDataURL(file.files[0]);
    });
    const fileField = sheetField("Picture", file);
    fileField.hidden = true;

    const text = textField({ value: "#1", maxLength: 80 });
    const textRow = sheetField("Text", text, "Click the picture where it belongs.");
    textRow.hidden = true;
    const tools = oneOf(TOOLS, ([, name], pick) => btn(name, "rebot-mode-opt", pick), ([id]) => {
      tool = id;
      textRow.hidden = id !== "label";
    });
    const colors = oneOf(COLORS, ([name], pick) => {
      const dot = btn(null, `rc-color-dot is-${name.toLowerCase()}`, pick, name);
      dot.setAttribute("aria-label", name);
      return dot;
    }, ([, hex]) => { color = hex; });

    const at = (ev) => {
      const r = canvas.getBoundingClientRect();
      return [((ev.clientX - r.left) / r.width) * canvas.width, ((ev.clientY - r.top) / r.height) * canvas.height];
    };
    canvas.addEventListener("pointerdown", (ev) => {
      const [x, y] = at(ev);
      if (tool === "label") {
        const written = text.value.trim();
        if (!written) return text.focus();
        shapes.push({ kind: "label", x, y, text: written, color });
        nextNumber += 1;
        text.value = `#${nextNumber}`;
        return redraw();
      }
      drawn = tool === "pen" ? { kind: "pen", pts: [[x, y]], color } : { kind: tool, x1: x, y1: y, x2: x, y2: y, color };
      shapes.push(drawn);
      canvas.setPointerCapture?.(ev.pointerId);
    });
    canvas.addEventListener("pointermove", (ev) => {
      if (!drawn) return;
      const [x, y] = at(ev);
      if (drawn.kind === "pen") drawn.pts.push([x, y]);
      else Object.assign(drawn, { x2: x, y2: y });
      redraw();
    });
    for (const end of ["pointerup", "pointercancel"]) canvas.addEventListener(end, () => { drawn = null; });

    const note = textField({ value: "", placeholder: "Move the button to where the arrow points" });
    const form = sheetForm([sheetField("What should change", note)], "Add to the message", async () => {
      if (!picture && shapes.length === 0) throw new Error("There is no picture yet. Take one or choose one first.");
      const uploaded = await api("POST", "/api/attachments", {
        name: `annotated-${Date.now()}.png`,
        mime: "image/png",
        data_base64: canvas.toDataURL("image/png"),
        width: canvas.width,
        height: canvas.height,
      });
      if (!uploaded.relative_path) throw new Error("The picture was not saved.");
      closeSheet();
      const box = document.getElementById("prompt");
      if (!box) return;
      const wish = note.value.trim() || "Apply the visual changes marked on this annotated screenshot:";
      box.value = [box.value.trim(), `${wish}\n@${uploaded.relative_path} (annotated screenshot ${canvas.width}x${canvas.height})`].filter(Boolean).join("\n\n");
      box.dispatchEvent(new Event("input", { bubbles: true }));
      box.focus();
    });

    openSheet("Draw on a screenshot", partOf("div", "sheet-form",
      partOf("div", "rc-annot-toolbar",
        source("Part of the screen", "Choose any part of the screen of this Mac", snapScreen),
        source("The app", "What the preview shows", async () => {
          const seen = await api("POST", "/api/visual/audit", { synthesize: false });
          if (!seen.screenshot_path) throw new Error("the preview could not be captured.");
          return projectImageUrl(seen.screenshot_path);
        }),
        btn("A file", "button btn-xs", () => file.click(), "A picture on this computer"), fileField),
      partOf("div", "rc-annot-toolbar",
        partOf("div", "rebot-mode-seg", ...tools), partOf("div", "rc-color-swatches", ...colors),
        btn("Undo", "button btn-xs", () => { shapes.pop(); redraw(); }),
        btn("Clear", "button btn-xs", () => { shapes = []; nextNumber = 1; text.value = "#1"; redraw(); }, "Takes away what was drawn, not the picture")),
      textRow, said, canvas, form), { wide: true });
    redraw();
    if (initialImgUrl) show(initialImgUrl);
    return { show, say };
  }

  async function snapScreenAndAnnotate() {
    const { show, say } = openAnnotator("");
    try { show(await snapScreen()); } catch (error) { say(`No picture: ${error.message}`); }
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
