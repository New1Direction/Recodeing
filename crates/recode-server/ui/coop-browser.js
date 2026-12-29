(() => {
  if (window.RecodeCoopBrowser) return;

  let streamWs = null;
  let streamOn = false;
  let annotateMode = false;
  /** The chats whose agent was paused here, and the one on the screen. */
  const paused = new Set();
  const stateEl = document.getElementById('state');
  const chatNow = () => stateEl?.dataset.chat ?? '';
  let viewport = { width: 1280, height: 800 };
  let pins = []; // [{ num, x, y, element, comment }]
  let overlayEl = null;
  let barEl = null;
  let trayEl = null;

  function token() {
    try { return sessionStorage.getItem('recode-session-token') || ''; } catch { return ''; }
  }

  function authHeaders(isWrite) {
    const h = {};
    const t = token();
    if (t) h['Authorization'] = `Bearer ${t}`;
    if (isWrite) h['Content-Type'] = 'application/json';
    return h;
  }

  async function api(path, method = 'POST', body = null) {
    const opts = { method, credentials: 'same-origin', headers: authHeaders(method !== 'GET') };
    if (body !== null) opts.body = JSON.stringify(body);
    const res = await fetch(path, opts);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.error || data.message || `HTTP ${res.status}`);
    return data;
  }

  function ensureStylesheet() {
    if (document.querySelector('link[href="/coop-browser.css"]')) return;
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = '/coop-browser.css';
    document.head.appendChild(link);
  }

  function toggleAgentPause() {
    const ctrl = window.RecodeSessionControl;
    const pause = !paused.delete(chatNow());
    if (pause) paused.add(chatNow());
    if (ctrl) {
      if (pause) ctrl.pause();
      else ctrl.resume();
    }
    void api('/api/field/action', 'POST', { action: pause ? 'pause' : 'resume' }).catch(() => {});
    syncToolbar();
  }

  function setStreamEnabled(enabled) {
    streamOn = Boolean(enabled);
    if (!streamOn) {
      if (streamWs) {
        try { streamWs.close(); } catch {}
        streamWs = null;
      }
      syncToolbar();
      return;
    }
    const tok = token();
    const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    const protocols = tok ? [`recode-v1r.${tok}`, `recode-v1.${tok}`] : ['recode-v1'];
    streamWs = new WebSocket(`${proto}//${location.host}/api/field/stream`, protocols);
    streamWs.addEventListener('message', (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === 'frame') {
          if (msg.viewport && msg.viewport.width && msg.viewport.height) {
            viewport = { width: msg.viewport.width, height: msg.viewport.height };
          }
          const img = document.getElementById('field-viewport');
          if (img && msg.screenshot) {
            img.src = msg.screenshot;
            img.hidden = false;
          }
          const empty = document.getElementById('field-empty-stage');
          if (empty && msg.screenshot) empty.hidden = true;
          renderPins();
        }
      } catch {}
    });
    streamWs.addEventListener('close', () => {
      streamWs = null;
      streamOn = false;
      syncToolbar();
    });
    syncToolbar();
  }

  async function setViewportPreset(preset) {
    try {
      const snap = await api('/api/field/viewport', 'POST', { preset });
      if (snap && snap.viewport) viewport = snap.viewport;
      const img = document.getElementById('field-viewport');
      if (img && snap.screenshot) {
        img.src = snap.screenshot;
        img.hidden = false;
      }
      const empty = document.getElementById('field-empty-stage');
      if (empty && snap.screenshot) empty.hidden = true;
      renderPins();
    } catch (err) {
      const fb = document.getElementById('field-feedback');
      if (fb) fb.textContent = err.message;
    }
  }

  function renderPins() {
    if (!overlayEl) return;
    overlayEl.textContent = '';
    overlayEl.classList.toggle('is-active', annotateMode);
    for (const pin of pins) {
      const elRect = pin.element?.rect;
      if (elRect && elRect.width > 0 && elRect.height > 0) {
        const box = document.createElement('div');
        box.className = 'rc-coop-rect';
        box.style.left = `${(elRect.x / viewport.width) * 100}%`;
        box.style.top = `${(elRect.y / viewport.height) * 100}%`;
        box.style.width = `${(elRect.width / viewport.width) * 100}%`;
        box.style.height = `${(elRect.height / viewport.height) * 100}%`;
        overlayEl.appendChild(box);
      }
      const badge = document.createElement('div');
      badge.className = 'rc-coop-pin';
      badge.textContent = String(pin.num);
      badge.style.left = `${(pin.x / viewport.width) * 100}%`;
      badge.style.top = `${(pin.y / viewport.height) * 100}%`;
      badge.title = `${pin.element?.selector || 'point'}: ${pin.comment}`;
      overlayEl.appendChild(badge);
    }
    renderTray();
  }

  function renderTray() {
    if (!trayEl) return;
    trayEl.hidden = !annotateMode && pins.length === 0;
    trayEl.textContent = '';
    if (pins.length === 0) {
      const hint = document.createElement('span');
      hint.className = 'rc-coop-hint';
      hint.textContent = 'Click any element in the live preview to drop a DOM-pinned annotation.';
      trayEl.appendChild(hint);
      return;
    }
    const list = document.createElement('div');
    list.className = 'rc-coop-pin-list';
    for (const pin of pins) {
      const row = document.createElement('div');
      row.className = 'rc-coop-pin-row';
      const num = document.createElement('span');
      num.className = 'rc-coop-pin-num';
      num.textContent = `#${pin.num}`;
      const sel = document.createElement('code');
      sel.className = 'rc-coop-pin-sel';
      sel.textContent = pin.element?.selector || `(${Math.round(pin.x)}, ${Math.round(pin.y)})`;
      const input = document.createElement('input');
      input.type = 'text';
      input.className = 'rc-coop-pin-input';
      input.placeholder = 'What should change here?';
      input.value = pin.comment;
      input.addEventListener('input', () => { pin.comment = input.value; });
      const del = document.createElement('button');
      del.type = 'button';
      del.className = 'button quiet tiny';
      del.textContent = '×';
      del.addEventListener('click', () => {
        pins = pins.filter((p) => p.num !== pin.num);
        pins.forEach((p, idx) => { p.num = idx + 1; });
        renderPins();
      });
      row.append(num, sel, input, del);
      list.appendChild(row);
    }
    const actions = document.createElement('div');
    actions.className = 'rc-coop-tray-actions';
    const sendBtn = document.createElement('button');
    sendBtn.type = 'button';
    sendBtn.className = 'button primary tiny';
    sendBtn.textContent = `Send ${pins.length} Annotation${pins.length === 1 ? '' : 's'} to Chat`;
    sendBtn.addEventListener('click', () => void sendAnnotationsToChat());
    const clearBtn = document.createElement('button');
    clearBtn.type = 'button';
    clearBtn.className = 'button quiet tiny';
    clearBtn.textContent = 'Clear Pins';
    clearBtn.addEventListener('click', () => { pins = []; renderPins(); });
    actions.append(sendBtn, clearBtn);
    trayEl.append(list, actions);
  }

  async function sendAnnotationsToChat() {
    if (pins.length === 0) return;
    const first = pins[0].element || {};
    const lines = [
      `UI Annotations from Co-op Live Browser (${first.url || 'active page'} · viewport ${viewport.width}x${viewport.height}):`,
      '',
    ];
    for (const pin of pins) {
      const el = pin.element || {};
      const st = el.styles || {};
      const rect = el.rect ? `${el.rect.width}x${el.rect.height} at (${el.rect.x},${el.rect.y})` : '';
      lines.push(
        `### Pin #${pin.num}: \`${el.selector || 'point'}\``,
        `- **Comment:** ${pin.comment.trim() || 'Inspect and refine this element'}`,
        el.text ? `- **Text:** "${el.text}"` : '',
        rect ? `- **Box:** ${rect}` : '',
        st.fontSize ? `- **Styles:** font ${st.fontSize} ${st.fontWeight || ''}, color ${st.color}, bg ${st.backgroundColor}, display ${st.display}` : '',
        '',
      );
    }
    const promptEl = document.getElementById('prompt');
    if (promptEl) {
      promptEl.value = lines.filter((l) => l !== '').join('\n') + '\n\n' + (promptEl.value || '');
      promptEl.dispatchEvent(new Event('input', { bubbles: true }));
      promptEl.focus();
    }
    pins = [];
    annotateMode = false;
    syncToolbar();
    renderPins();
  }

  async function handleAnnotateClick(event) {
    if (!annotateMode) return;
    event.preventDefault();
    event.stopPropagation();
    const img = document.getElementById('field-viewport');
    const wrap = document.getElementById('field-viewport-wrap');
    const target = img && !img.hidden ? img : wrap;
    if (!target) return;
    const rect = target.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    const x = Math.max(0, Math.min(viewport.width, ((event.clientX - rect.left) / rect.width) * viewport.width));
    const y = Math.max(0, Math.min(viewport.height, ((event.clientY - rect.top) / rect.height) * viewport.height));
    let element = null;
    try {
      const res = await api('/api/field/inspect-point', 'POST', { x, y });
      element = res.element || null;
    } catch {
      element = { selector: `point(${Math.round(x)}, ${Math.round(y)})`, rect: { x, y, width: 24, height: 24 } };
    }
    pins.push({ num: pins.length + 1, x, y, element, comment: '' });
    renderPins();
    const inputs = trayEl?.querySelectorAll('.rc-coop-pin-input');
    if (inputs && inputs.length > 0) inputs[inputs.length - 1].focus();
  }

  function syncToolbar() {
    if (!barEl) return;
    const streamBtn = barEl.querySelector('[data-coop="stream"]');
    const annotBtn = barEl.querySelector('[data-coop="annotate"]');
    const pauseBtn = barEl.querySelector('[data-coop="pause"]');
    if (streamBtn) {
      streamBtn.classList.toggle('is-live', streamOn);
      streamBtn.textContent = streamOn ? 'Live Stream: On' : 'Live Stream';
    }
    if (annotBtn) {
      annotBtn.classList.toggle('is-live', annotateMode);
      annotBtn.textContent = annotateMode ? `Annotating (${pins.length})` : 'Click-to-Annotate';
    }
    if (pauseBtn) {
      const isPaused = paused.has(chatNow());
      pauseBtn.classList.toggle('is-paused', isPaused);
      pauseBtn.textContent = isPaused ? 'Resume Agent' : 'Pause Agent';
    }
  }

  function mountUi() {
    const wrap = document.getElementById('field-viewport-wrap');
    if (!wrap || document.getElementById('rc-coop-bar')) return;
    ensureStylesheet();

    barEl = document.createElement('div');
    barEl.id = 'rc-coop-bar';
    barEl.className = 'rc-coop-bar';
    barEl.innerHTML = `
      <span class="rc-coop-title">Co-op Live</span>
      <button type="button" class="button quiet tiny" data-coop="stream">Live Stream</button>
      <button type="button" class="button quiet tiny" data-coop="annotate">Click-to-Annotate</button>
      <button type="button" class="button secondary tiny" data-coop="pause">Pause Agent</button>
      <span class="rc-coop-sep"></span>
      <button type="button" class="button quiet tiny" data-vp="desktop">Desktop</button>
      <button type="button" class="button quiet tiny" data-vp="tablet">Tablet</button>
      <button type="button" class="button quiet tiny" data-vp="mobile">Mobile</button>
    `;
    barEl.querySelector('[data-coop="stream"]').addEventListener('click', () => setStreamEnabled(!streamOn));
    barEl.querySelector('[data-coop="annotate"]').addEventListener('click', () => {
      annotateMode = !annotateMode;
      syncToolbar();
      renderPins();
    });
    barEl.querySelector('[data-coop="pause"]').addEventListener('click', toggleAgentPause);
    barEl.querySelectorAll('[data-vp]').forEach((btn) => {
      btn.addEventListener('click', () => void setViewportPreset(btn.dataset.vp));
    });

    wrap.classList.add('rc-coop-stage-host');
    overlayEl = document.createElement('div');
    overlayEl.className = 'rc-coop-overlay';
    overlayEl.addEventListener('click', (ev) => void handleAnnotateClick(ev));
    wrap.appendChild(overlayEl);

    trayEl = document.createElement('div');
    trayEl.className = 'rc-coop-tray';
    trayEl.hidden = true;

    wrap.insertAdjacentElement('beforebegin', barEl);
    wrap.insertAdjacentElement('afterend', trayEl);
    syncToolbar();
    if (stateEl) new MutationObserver(syncToolbar).observe(stateEl, { attributes: true, attributeFilter: ['data-chat'] });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', mountUi);
  } else {
    mountUi();
  }

  window.RecodeCoopBrowser = {
    toggleStream: () => setStreamEnabled(!streamOn),
    toggleAnnotate: () => {
      annotateMode = !annotateMode;
      syncToolbar();
      renderPins();
    },
    toggleAgentPause,
    setViewportPreset,
    getPins: () => pins.slice(),
  };
})();
