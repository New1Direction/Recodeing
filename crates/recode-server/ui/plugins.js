(() => {
  if (window.RecodePlugins) return;

  const mountedFrames = new Map(); // pluginId -> { pluginId, iframe, abort }
  let modalEl = null;

  function sessionToken() {
    try {
      return sessionStorage.getItem('recode-session-token') || '';
    } catch (_) {
      return '';
    }
  }

  function authHeaders(isWrite) {
    const h = {};
    const tok = sessionToken();
    if (tok) h['Authorization'] = `Bearer ${tok}`;
    if (isWrite) h['Content-Type'] = 'application/json';
    return h;
  }

  async function api(path, method = 'GET', body = null) {
    const opts = { method, credentials: 'same-origin', headers: authHeaders(method !== 'GET') };
    if (body !== null) opts.body = JSON.stringify(body);
    const res = await fetch(path, opts);
    const data = await res.json().catch(() => ({ ok: false, error: 'bad_json' }));
    if (!res.ok) {
      const err = new Error(data.message || data.error || `HTTP ${res.status}`);
      err.code = data.error;
      throw err;
    }
    return data;
  }

  // Authenticated SSE stream over fetch() so the Bearer token stays out of URLs and cookies.
  function startPluginEventStream(pluginId, iframe) {
    const abort = new AbortController();
    (async () => {
      try {
        const res = await fetch(`/api/plugins/${encodeURIComponent(pluginId)}/events`, {
          method: 'GET',
          credentials: 'same-origin',
          headers: authHeaders(false),
          signal: abort.signal,
        });
        if (!res.ok || !res.body) return;
        const reader = res.body.getReader();
        const dec = new TextDecoder();
        let buf = '';
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          buf += dec.decode(value, { stream: true });
          const frames = buf.split('\n\n');
          buf = frames.pop() || '';
          for (const frame of frames) {
            let evName = 'message';
            const dataLines = [];
            for (const line of frame.split('\n')) {
              if (line.startsWith('event:')) evName = line.slice(6).trim();
              else if (line.startsWith('data:')) dataLines.push(line.slice(5).trim());
            }
            if (evName === 'plugin' && dataLines.length > 0) {
              try {
                const parsed = JSON.parse(dataLines.join('\n'));
                iframe.contentWindow?.frames?.[0]?.postMessage(
                  { type: 'recode:plugin:event', event: parsed },
                  '*',
                );
              } catch (_) {}
            }
          }
        }
      } catch (_) {}
    })();
    return abort;
  }

  // Bidirectional capability-checked postMessage RPC bridge (strict source frame verification).
  window.addEventListener('message', async (event) => {
    const data = event.data;
    if (!data || typeof data !== 'object' || typeof data.type !== 'string') return;
    if (!data.type.startsWith('recode:plugin:')) return;

    let entry = null;
    for (const item of mountedFrames.values()) {
      try {
        const outerWin = item.iframe.contentWindow;
        if (outerWin && event.source === outerWin) {
          entry = item;
          break;
        }
        if (outerWin && outerWin.frames && outerWin.frames.length > 0 && event.source === outerWin.frames[0]) {
          entry = item;
          break;
        }
      } catch (_) {}
    }
    if (!entry) return;

    if (data.type === 'recode:plugin:resize' && typeof data.px === 'number') {
      entry.iframe.style.height = Math.max(180, Math.min(1200, Math.round(data.px))) + 'px';
      return;
    }
    if (data.type === 'recode:plugin:req') {
      try {
        const res = await api(`/api/plugins/${encodeURIComponent(entry.pluginId)}/rpc`, 'POST', {
          method: data.method,
          params: data.params || {},
        });
        event.source?.postMessage(
          { type: 'recode:plugin:res', id: data.id, ok: true, result: res.result },
          '*',
        );
      } catch (err) {
        event.source?.postMessage(
          {
            type: 'recode:plugin:res',
            id: data.id,
            ok: false,
            error: err.code || 'rpc_error',
            message: err.message,
          },
          '*',
        );
      }
    }
  });

  function stopAllStreams() {
    for (const item of mountedFrames.values()) {
      try { item.abort.abort(); } catch (_) {}
    }
    mountedFrames.clear();
  }

  function attachPluginFrame(container, plugin) {
    stopAllStreams();
    container.textContent = '';
    if (!plugin.frame_url) {
      const p = document.createElement('p');
      p.className = 'rc-plugin-empty';
      p.textContent = 'This plugin provides tools/schedules without a UI view.';
      container.appendChild(p);
      return;
    }
    const iframe = document.createElement('iframe');
    iframe.className = 'rc-plugin-frame';
    iframe.title = plugin.manifest.title || plugin.id;
    iframe.src = plugin.frame_url;
    container.appendChild(iframe);

    const abort = startPluginEventStream(plugin.id, iframe);
    mountedFrames.set(plugin.id, { pluginId: plugin.id, iframe, abort });
  }

  function ensureModal() {
    if (modalEl) return modalEl;
    modalEl = document.createElement('div');
    modalEl.className = 'rc-plugins-backdrop';
    modalEl.hidden = true;
    modalEl.innerHTML = `
      <div class="rc-plugins-dialog" role="dialog" aria-label="Capability-Gated Plugins">
        <div class="rc-plugins-head">
          <div>
            <strong>Plugins</strong>
            <span class="rc-plugins-sub">SHA-256 hash-bound capabilities · sandboxed UI + SQLite/SSE</span>
          </div>
          <div class="rc-plugins-actions">
            <input id="rc-plugin-dir-input" type="text" placeholder="/path/to/plugin/dir" />
            <button type="button" id="rc-plugin-install-btn">Install Dir</button>
            <button type="button" id="rc-plugin-close-btn">Close</button>
          </div>
        </div>
        <p class="rc-plugin-error" id="rc-plugins-error" role="alert" hidden></p>
        <div class="rc-plugins-body">
          <div class="rc-plugins-list" id="rc-plugins-list"></div>
          <div class="rc-plugins-stage" id="rc-plugins-stage">
            <p class="rc-plugin-empty">Select a plugin to inspect its grants or open its sandboxed view.</p>
          </div>
        </div>
      </div>`;
    document.body.appendChild(modalEl);
    modalEl.querySelector('#rc-plugin-close-btn').addEventListener('click', () => {
      stopAllStreams();
      modalEl.hidden = true;
    });
    modalEl.addEventListener('click', (ev) => {
      if (ev.target === modalEl) {
        stopAllStreams();
        modalEl.hidden = true;
      }
    });
    modalEl.querySelector('#rc-plugin-install-btn').addEventListener('click', async () => {
      const inp = modalEl.querySelector('#rc-plugin-dir-input');
      const dir = (inp.value || '').trim();
      if (!dir) return;
      showError('');
      try {
        await api('/api/plugins/install', 'POST', { dir, enable: true });
        inp.value = '';
        await refresh();
      } catch (err) {
        showError(err.message);
      }
    });
    return modalEl;
  }

  function showError(msg) {
    const banner = modalEl?.querySelector('#rc-plugins-error');
    if (!banner) return;
    banner.textContent = msg || '';
    banner.hidden = !msg;
  }

  async function refresh() {
    const el = ensureModal();
    const listEl = el.querySelector('#rc-plugins-list');
    const stageEl = el.querySelector('#rc-plugins-stage');
    const data = await api('/api/plugins');
    listEl.textContent = '';

    for (const offer of data.offers || []) {
      if (offer.installed) continue;
      const card = document.createElement('div');
      card.className = 'rc-plugin-card is-offer';
      const title = document.createElement('div');
      title.className = 'rc-plugin-card-title';
      title.textContent = `New Plugin Offer: ${offer.title}`;
      const sub = document.createElement('div');
      sub.className = 'rc-plugin-card-meta';
      sub.textContent = `${offer.plugin_id} · ${(offer.capabilities || []).map((c) => c.name).join(', ') || 'no capabilities'}`;
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.textContent = 'Install';
      btn.addEventListener('click', async () => {
        showError('');
        try {
          await api('/api/plugins/install', 'POST', { pressing_id: offer.pressing_id, enable: true });
          await refresh();
        } catch (err) {
          showError(err.message);
        }
      });
      card.append(title, sub, btn);
      listEl.appendChild(card);
    }

    for (const plugin of data.plugins || []) {
      const card = document.createElement('div');
      card.className = 'rc-plugin-card' + (plugin.needs_approval ? ' is-pending' : '');
      const title = document.createElement('div');
      title.className = 'rc-plugin-card-title';
      title.textContent = `${plugin.manifest.title} (${plugin.manifest.version})`;
      const meta = document.createElement('div');
      meta.className = 'rc-plugin-card-meta';
      meta.textContent = `${plugin.id} · sha ${plugin.bundle_sha_short} · ${plugin.enabled ? 'enabled' : 'disabled'}`;
      card.append(title, meta);

      if (plugin.pending_capabilities && plugin.pending_capabilities.length > 0) {
        const warn = document.createElement('div');
        warn.className = 'rc-plugin-pending';
        warn.textContent = `Waiting approval: ${plugin.pending_capabilities.map((c) => c.name).join(', ')}`;
        const allowBtn = document.createElement('button');
        allowBtn.type = 'button';
        allowBtn.textContent = 'Approve Capabilities';
        allowBtn.addEventListener('click', async () => {
          showError('');
          try {
            await api(`/api/plugins/${encodeURIComponent(plugin.id)}/grants`, 'POST', {
              approve: plugin.pending_capabilities.map((c) => c.name),
              enabled: true,
            });
            await refresh();
          } catch (err) {
            showError(err.message);
          }
        });
        card.append(warn, allowBtn);
      }

      const row = document.createElement('div');
      row.className = 'rc-plugin-btn-row';
      const openBtn = document.createElement('button');
      openBtn.type = 'button';
      openBtn.textContent = 'Open';
      openBtn.addEventListener('click', () => attachPluginFrame(stageEl, plugin));
      const reloadBtn = document.createElement('button');
      reloadBtn.type = 'button';
      reloadBtn.textContent = 'Reload';
      reloadBtn.addEventListener('click', async () => {
        showError('');
        try {
          await api(`/api/plugins/${encodeURIComponent(plugin.id)}/reload`, 'POST', {});
          await refresh();
        } catch (err) {
          showError(err.message);
        }
      });
      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.textContent = 'Remove';
      delBtn.addEventListener('click', async () => {
        showError('');
        try {
          stopAllStreams();
          await api(`/api/plugins/${encodeURIComponent(plugin.id)}`, 'DELETE');
          await refresh();
        } catch (err) {
          showError(err.message);
        }
      });
      row.append(openBtn, reloadBtn, delBtn);
      card.appendChild(row);
      listEl.appendChild(card);
    }

    if ((data.plugins || []).length === 0 && (data.offers || []).length === 0) {
      const empty = document.createElement('p');
      empty.className = 'rc-plugin-empty';
      empty.textContent = 'No plugins installed yet. Install a local directory or ask an agent to publish a Pressing with plugin.json.';
      listEl.appendChild(empty);
    }
  }

  function ensureStylesheet() {
    if (document.querySelector('link[href="/plugins.css"]')) return;
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = '/plugins.css';
    document.head.appendChild(link);
  }

  function mountNavButton() {
    if (document.getElementById('nav-plugins')) return;
    const pressingsBtn = document.getElementById('nav-pressings');
    if (!pressingsBtn || !pressingsBtn.parentNode) return;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'rail-item';
    btn.id = 'nav-plugins';
    btn.setAttribute('aria-label', 'Plugins');
    btn.title = 'Plugins: capability-gated full-stack apps with SHA-256 grants & SQLite';
    btn.innerHTML =
      '<svg class="rail-icon rail-glyph" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="4" y="4" width="7" height="7" rx="1.5"/><rect x="13" y="4" width="7" height="7" rx="1.5"/><rect x="4" y="13" width="7" height="7" rx="1.5"/><path d="M16.5 13v7M13 16.5h7"/></svg><span>Plugins</span>';
    btn.addEventListener('click', () => {
      void window.RecodePlugins.open();
    });
    pressingsBtn.insertAdjacentElement('afterend', btn);
  }

  function init() {
    ensureStylesheet();
    mountNavButton();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }

  window.RecodePlugins = {
    async open() {
      ensureStylesheet();
      const el = ensureModal();
      el.hidden = false;
      await refresh();
    },
    refresh,
  };
})();
