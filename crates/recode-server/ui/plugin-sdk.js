(() => {
  if (window.recodePlugin) return;
  let nextId = 1;
  const pending = new Map();
  const listeners = new Set();

  function postToHost(msg) {
    if (window.parent && window.parent.parent && window.parent.parent !== window) {
      window.parent.parent.postMessage(msg, '*');
    } else if (window.parent && window.parent !== window) {
      window.parent.postMessage(msg, '*');
    }
  }

  window.addEventListener('message', (event) => {
    const data = event.data;
    if (!data || typeof data !== 'object') return;
    if (data.type === 'recode:plugin:res' && pending.has(data.id)) {
      const entry = pending.get(data.id);
      pending.delete(data.id);
      if (data.ok) entry.resolve(data.result);
      else entry.reject(Object.assign(new Error(data.message || data.error || 'RPC failed'), { code: data.error }));
    } else if (data.type === 'recode:plugin:event') {
      for (const fn of listeners) {
        try { fn(data.event); } catch (_) {}
      }
    }
  });

  function call(method, params = {}) {
    return new Promise((resolve, reject) => {
      const id = 'rpc_' + (nextId++);
      const timer = setTimeout(() => {
        if (pending.delete(id)) reject(new Error('Plugin RPC timed out'));
      }, 15000);
      pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      postToHost({ type: 'recode:plugin:req', id, method, params });
    });
  }

  window.recodePlugin = {
    call,
    kv: {
      get: (key) => call('storage.kv.get', { key }).then((r) => r.value),
      set: (key, value) => call('storage.kv.set', { key, value }),
      delete: (key) => call('storage.kv.delete', { key }),
      list: () => call('storage.kv.list', {}).then((r) => r.items || []),
    },
    collection(name) {
      return {
        list: (limit = 100) => call('storage.doc.list', { collection: name, limit }).then((r) => r.docs || []),
        get: (id) => call('storage.doc.get', { collection: name, id }).then((r) => r.doc),
        upsert: (data, id = undefined) => call('storage.doc.upsert', { collection: name, id, data }).then((r) => r.doc),
        delete: (id) => call('storage.doc.delete', { collection: name, id }),
      };
    },
    reads: (scope) => call('reads.snapshot', { scope }),
    sessions: {
      list: () => call('sessions.list', {}),
      spawn: (prompt, title = undefined) => call('sessions.spawn', { prompt, title }),
    },
    onEvent(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    resize(px) {
      postToHost({ type: 'recode:plugin:resize', px: Number(px) || 320 });
    },
  };

  postToHost({ type: 'recode:plugin:ready' });
})();
