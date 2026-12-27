"use strict";
// v1 extensions contribute draft commands. Never evaluate a project file as code.
(() => {
  const commands = new Map();
  const key = "recode.project.commands.v1";
  function validate(value) {
    if (value?.version !== 1 || !/^[a-z][a-z0-9-]{0,47}$/.test(value.id) ||
        typeof value.id !== "string" || typeof value.label !== "string" ||
        !value.label.trim() || value.label.length > 60 || typeof value.prompt !== "string" ||
        !value.prompt.trim() || value.prompt.length > 4000) {
      throw new Error("Expected a v1 command with an id, label and prompt.");
    }
    return Object.freeze({ version: 1, id: value.id, label: value.label, prompt: value.prompt });
  }
  function register(value) {
    const item = validate(value);
    if (commands.has(item.id)) throw new Error("Command already registered.");
    commands.set(item.id, item);
    return () => { if (commands.get(item.id) === item) commands.delete(item.id); };
  }
  const list = () => Array.from(commands.values());
  globalThis.RecodeExtensions = Object.freeze({ version: 1, register, list });
  try {
    for (const item of JSON.parse(sessionStorage.getItem(key) || "[]")) register(item);
  } catch { /* The tab may have storage disabled. */ }

  function button(label, action) {
    const node = document.createElement("button");
    node.type = "button";
    node.className = "button quiet btn-xs";
    node.textContent = label;
    node.onclick = action;
    return node;
  }

  function pick(accept, callback) {
    const file = document.createElement("input");
    file.type = "file";
    file.accept = accept;
    file.onchange = async () => {
      if (!file.files.length) return;
      try { await callback(file.files[0]); }
      catch (e) { window.alert(e.message); }
    };
    file.click();
  }

  function mount(host, area) {
    const row = document.createElement("div");
    row.className = "rebot-card-actions";
    host.append(row);
    function save() {
      render();
      try { sessionStorage.setItem(key, JSON.stringify(list())); }
      catch { window.alert("Commands will be lost on reload."); }
    }
    function render() {
      row.replaceChildren(button("Import command", () => pick(".json", async file => {
        if (file.size > 32768 || commands.size >= 24) throw new Error("Limit of 24 commands, 32 KB each.");
        register(JSON.parse(await file.text()));
        save();
      })));
      for (const item of list()) {
        row.append(button(item.label, () => {
          area.value = [area.value, item.prompt].filter(Boolean).join("\n");
          area.dispatchEvent(new Event("input", { bubbles: true }));
          area.focus();
        }), button("Remove " + item.id, () => { commands.delete(item.id); save(); }));
      }
    }
    render();
  }
  globalThis.RecodeProjectTools = { mount };

  async function annotate(file) {
    if (!["image/png","image/jpeg","image/webp"].includes(file.type) || file.size > 16000000)
      throw new Error("Choose a PNG, JPEG or WebP up to 16 MB.");
    const image = await createImageBitmap(file);
    const scale = Math.min(1, 2048 / Math.max(image.width, image.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(image.width * scale));
    canvas.height = Math.max(1, Math.round(image.height * scale));
    const ctx = canvas.getContext("2d");
    const dialog = document.createElement("dialog");
    dialog.className = "project-annotation";
    dialog.setAttribute("aria-label", "Draw on screenshot");
    const paths = [];
    let pointer = null;
    function paint() {
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
      ctx.lineCap = ctx.lineJoin = "round";
      for (const path of paths) {
        ctx.beginPath();
        for (const [x,y] of path) ctx.lineTo(x,y);
        ctx.strokeStyle = "#fff";
        ctx.lineWidth = Math.max(4, canvas.width / 240);
        ctx.stroke();
        ctx.strokeStyle = "#e02c45";
        ctx.lineWidth *= 0.6;
        ctx.stroke();
      }
    }
    function draw(e) {
      if (pointer !== e.pointerId) return;
      const box = canvas.getBoundingClientRect();
      paths.at(-1).push([(e.clientX-box.left)*canvas.width/box.width, (e.clientY-box.top)*canvas.height/box.height]);
      paint();
    }
    canvas.onpointerdown = e => {
      if (pointer !== null || e.button !== 0) return;
      pointer = e.pointerId;
      canvas.setPointerCapture(pointer);
      paths.push([]);
      draw(e);
    };
    canvas.onpointermove = draw;
    canvas.onlostpointercapture = () => { pointer = null; };
    const attach = button("Attach markup", () => {
      attach.disabled = true;
      canvas.toBlob(blob => {
        if (!dialog.open) return;
        if (!blob) { attach.disabled = false; return; }
        attachImageFile(new File([blob], "annotated.png", { type: "image/png" }));
        dialog.close();
      });
    });
    dialog.append(canvas, button("Undo", () => { if (pointer === null) paths.pop(); paint(); }),
      button("Cancel", () => dialog.close()), attach);
    dialog.onclose = () => { image.close(); dialog.remove(); };
    document.body.append(dialog);
    paint();
    dialog.showModal();
  }
  document.getElementById("composer-annotate")?.addEventListener("click",
    () => pick("image/png,image/jpeg,image/webp", annotate));
})();
