// Plugins: small apps that agents make or a person adds. Each runs in a frame of its own, apart from this page, and gets only
// what the person has allowed it. This file is loaded when the screen is opened for the first time.
(() => {
  if (window.RecodePlugins) return;

  const mountedFrames = new Map(); // pluginId -> { pluginId, iframe, abort }
  const body = document.getElementById('plugins-body');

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

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  /** A button whose work may fail. Then the screen says why. */
  function button(text, run, look = '') {
    const node = el('button', `button ${look}`.trim(), text);
    node.type = 'button';
    node.addEventListener('click', () => void attempt(run, node));
    return node;
  }

  async function attempt(run, control) {
    const problem = document.getElementById('plugins-problem');
    setBanner(problem, '');
    if (control) control.disabled = true;
    try {
      await run();
    } catch (error) {
      setBanner(problem, error.message, 'error');
    } finally {
      if (control) control.disabled = false;
    }
  }

  const rights = (list) => list.map((one) => one.description || one.name).join('; ');

  /** The app of a plugin, in the place of the list. */
  function openPlugin(plugin) {
    stopAllStreams();
    const iframe = el('iframe', 'rc-plugin-frame');
    iframe.title = plugin.manifest.title || plugin.id;
    iframe.src = plugin.frame_url;
    const bar = el('div', 'plugin-bar');
    bar.append(button('Back to all plugins', refresh), el('h2', '', plugin.manifest.title));
    body.replaceChildren(bar, iframe);
    mountedFrames.set(plugin.id, { pluginId: plugin.id, iframe, abort: startPluginEventStream(plugin.id, iframe) });
  }

  function row(title, lines, actions) {
    const node = el('article', 'plugin-row');
    const words = el('div');
    words.append(el('h2', '', title), ...lines.filter(Boolean).map((line) => el('p', '', line)));
    const does = el('div', 'secondary-actions');
    does.append(...actions);
    node.append(words, does);
    return node;
  }

  /** A plugin that an agent has made and that is not here yet. */
  function offerRow(offer) {
    const asks = offer.capabilities || [];
    return row(offer.title, ['An agent made this one.', asks.length > 0 ? `It wants to: ${rights(asks)}.` : 'It asks for nothing.'], [
      button('Add', async () => {
        await api('/api/plugins/install', 'POST', { pressing_id: offer.pressing_id, enable: true });
        await refresh();
      }, 'primary'),
    ]);
  }

  function pluginRow(plugin) {
    const address = `/api/plugins/${encodeURIComponent(plugin.id)}`;
    const may = plugin.effective_capabilities || [];
    const asks = plugin.pending_capabilities || [];
    const actions = [];
    if (asks.length > 0) {
      actions.push(button('Allow', async () => {
        await api(`${address}/grants`, 'POST', { approve: asks.map((one) => one.name), enabled: true });
        await refresh();
      }, 'primary'));
    }
    if (plugin.frame_url) actions.push(button('Open', () => openPlugin(plugin)));
    actions.push(
      button('Reload', async () => {
        await api(`${address}/reload`, 'POST', {});
        await refresh();
      }),
      button('Remove', async () => {
        await api(address, 'DELETE');
        await refresh();
      }, 'quiet'),
    );
    return row(`${plugin.manifest.title} ${plugin.manifest.version || ''}`.trim(), [
      plugin.manifest.description,
      asks.length > 0 ? `It wants to: ${rights(asks)}.` : '',
      may.length > 0 ? `It may: ${rights(may)}.` : '',
      plugin.enabled ? '' : 'It is off.',
      plugin.frame_url ? '' : 'It has no screen of its own. It gives the agent tools, or runs at set times.',
    ], actions);
  }

  async function refresh() {
    stopAllStreams();
    const data = await api('/api/plugins');
    const offers = (data.offers || []).filter((one) => !one.installed);
    const plugins = data.plugins || [];
    if (offers.length + plugins.length > 0) {
      body.replaceChildren(...offers.map(offerRow), ...plugins.map(pluginRow));
      return;
    }
    const ask = button('Ask for one in the chat', () => {
      switchView('session');
      const box = document.getElementById('prompt');
      box.value ||= 'Make me a plugin that ';
      box.dispatchEvent(new Event('input', { bubbles: true }));
      box.focus();
    }, 'primary');
    body.replaceChildren(emptyScreen('No plugins yet', 'Tell an agent what you need, and it makes the app. Or add a folder that has a plugin.json in it.', ask));
  }

  document.getElementById('plugins-add').addEventListener('submit', (event) => {
    event.preventDefault();
    const field = document.getElementById('plugins-folder');
    const dir = field.value.trim();
    if (!dir) return field.focus();
    void attempt(async () => {
      await api('/api/plugins/install', 'POST', { dir, enable: true });
      field.value = '';
      await refresh();
    });
  });

  window.RecodePlugins = {
    /** The list as it is now. A plugin that is open stays open. */
    open: () => (mountedFrames.size > 0 ? undefined : attempt(refresh)),
    refresh,
  };
})();
