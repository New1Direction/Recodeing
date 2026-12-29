(() => {
  if (window.RecodeCoordinator) return;

  let modalEl = null;
  let activeFilter = 'all';
  let reviewTarget = null;
  let sseAbort = null;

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

  async function api(path, method = 'GET', body = null) {
    const opts = { method, credentials: 'same-origin', headers: authHeaders(method !== 'GET') };
    if (body !== null) opts.body = JSON.stringify(body);
    const res = await fetch(path, opts);
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function ensureStylesheet() {
    if (document.querySelector('link[href="/coordinator.css"]')) return;
    const link = document.createElement('link');
    link.rel = 'stylesheet';
    link.href = '/coordinator.css';
    document.head.appendChild(link);
  }

  function startSse() {
    if (sseAbort) return;
    sseAbort = new AbortController();
    (async () => {
      try {
        const res = await fetch('/api/coordinator/stream', {
          method: 'GET',
          credentials: 'same-origin',
          headers: authHeaders(false),
          signal: sseAbort.signal,
        });
        if (!res.ok || !res.body) return;
        const reader = res.body.getReader();
        const dec = new TextDecoder();
        let buf = '';
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          buf += dec.decode(value, { stream: true });
          const chunks = buf.split('\n\n');
          buf = chunks.pop() || '';
          for (const frame of chunks) {
            if (frame.includes('event: board') || frame.includes('event: resync')) {
              void refreshBadge();
              if (modalEl && !modalEl.hidden) void refreshBoard();
            }
          }
        }
      } catch {} finally {
        sseAbort = null;
      }
    })();
  }

  async function refreshBadge() {
    try {
      const data = await api('/api/inbox');
      const badge = document.getElementById('rail-board-badge');
      if (badge) {
        const count = Number(data.count || 0);
        badge.textContent = String(count);
        badge.hidden = count === 0;
      }
    } catch {}
  }

  function ensureModal() {
    if (modalEl) return modalEl;
    modalEl = document.createElement('div');
    modalEl.className = 'rc-coord-backdrop';
    modalEl.hidden = true;
    modalEl.innerHTML = `
      <div class="rc-coord-dialog" role="dialog" aria-label="Coordinator Kanban Board and Human Inbox">
        <div class="rc-coord-head">
          <div>
            <strong>Coordinator Board &amp; Review Inbox</strong>
            <span class="rc-coord-sub">Unified Worktrees · Swarms · Walk Away · Plugins · Browser</span>
          </div>
          <div class="rc-coord-filters" id="rc-coord-filters">
            <button type="button" class="is-active" data-filter="all">All</button>
            <button type="button" data-filter="worktree">Worktrees</button>
            <button type="button" data-filter="swarm">Swarms</button>
            <button type="button" data-filter="walkaway">Walk Away</button>
            <button type="button" data-filter="plugin">Plugins</button>
            <button type="button" data-filter="browser">Browser</button>
          </div>
          <div class="rc-coord-actions">
            <button type="button" id="rc-coord-refresh">Refresh</button>
            <button type="button" id="rc-coord-close">Close</button>
          </div>
        </div>
        <p class="rc-coord-error" id="rc-coord-error" role="alert" hidden></p>
        <div class="rc-coord-inbox" id="rc-coord-inbox"></div>
        <div class="rc-coord-lanes" id="rc-coord-lanes"></div>
        <div class="rc-coord-review" id="rc-coord-review" hidden></div>
      </div>`;
    document.body.appendChild(modalEl);
    modalEl.querySelector('#rc-coord-close').addEventListener('click', () => { modalEl.hidden = true; });
    modalEl.addEventListener('click', (ev) => {
      if (ev.target === modalEl) modalEl.hidden = true;
    });
    modalEl.querySelector('#rc-coord-refresh').addEventListener('click', () => void refreshBoard());
    modalEl.querySelectorAll('#rc-coord-filters button').forEach((btn) => {
      btn.addEventListener('click', () => {
        activeFilter = btn.dataset.filter || 'all';
        modalEl.querySelectorAll('#rc-coord-filters button').forEach((b) => b.classList.toggle('is-active', b === btn));
        void refreshBoard();
      });
    });
    return modalEl;
  }

  function showError(msg) {
    const banner = modalEl?.querySelector('#rc-coord-error');
    if (!banner) return;
    banner.textContent = msg || '';
    banner.hidden = !msg;
  }

  async function openDiffReview(worktreeId, title) {
    reviewTarget = worktreeId;
    const panel = ensureModal().querySelector('#rc-coord-review');
    panel.hidden = false;
    panel.textContent = 'Loading worktree diff and inline comments…';
    try {
      const [changes, cmts] = await Promise.all([
        api(`/api/changes?worktree_id=${encodeURIComponent(worktreeId)}`),
        api(`/api/changes/comments?target_id=${encodeURIComponent(worktreeId)}`),
      ]);
      panel.textContent = '';

      const hdr = document.createElement('div');
      hdr.className = 'rc-coord-rev-head';
      const hTitle = document.createElement('strong');
      hTitle.textContent = `Inline Diff Review: ${title} (${changes.branch || worktreeId})`;
      const closeBtn = document.createElement('button');
      closeBtn.type = 'button';
      closeBtn.textContent = 'Back to Board';
      closeBtn.addEventListener('click', () => { panel.hidden = true; reviewTarget = null; });
      const sendBackBtn = document.createElement('button');
      sendBackBtn.type = 'button';
      sendBackBtn.className = 'is-primary';
      sendBackBtn.textContent = 'Send Comments Back to Agent';
      sendBackBtn.addEventListener('click', async () => {
        const note = panel.querySelector('#rc-rev-note')?.value || '';
        showError('');
        try {
          await api(`/api/threads/${encodeURIComponent(worktreeId)}/send-back`, 'POST', { note });
          panel.hidden = true;
          await refreshBoard();
        } catch (err) {
          showError(err.message);
        }
      });
      hdr.append(hTitle, sendBackBtn, closeBtn);
      panel.appendChild(hdr);

      const form = document.createElement('div');
      form.className = 'rc-coord-cmt-form';
      form.innerHTML = `
        <input id="rc-cmt-file" class="rc-cmt-file" type="text" placeholder="file path (e.g. src/lib.rs)" />
        <input id="rc-cmt-line" class="rc-cmt-line" type="number" min="1" value="1" />
        <input id="rc-cmt-body" class="rc-cmt-body" type="text" placeholder="Inline review comment…" />
        <button type="button" id="rc-cmt-add">Add @file:line Comment</button>
      `;
      form.querySelector('#rc-cmt-add').addEventListener('click', async () => {
        const file_path = form.querySelector('#rc-cmt-file').value.trim();
        const line_num = Number(form.querySelector('#rc-cmt-line').value || 1);
        const body = form.querySelector('#rc-cmt-body').value.trim();
        if (!file_path || !body) return;
        showError('');
        try {
          await api('/api/changes/comments', 'POST', { target_id: worktreeId, file_path, line_num, body });
          await openDiffReview(worktreeId, title);
        } catch (err) {
          showError(err.message);
        }
      });
      panel.appendChild(form);

      const noteIn = document.createElement('input');
      noteIn.id = 'rc-rev-note';
      noteIn.type = 'text';
      noteIn.className = 'rc-coord-note';
      noteIn.placeholder = 'Optional overall reviewer note for send-back…';
      panel.appendChild(noteIn);

      const cmtList = document.createElement('div');
      cmtList.className = 'rc-coord-cmt-list';
      for (const c of cmts.comments || []) {
        const row = document.createElement('div');
        row.className = 'rc-coord-cmt-row' + (c.resolved ? ' is-resolved' : '');
        const loc = document.createElement('code');
        loc.textContent = `@${c.file_path}:${c.line_num}`;
        const txt = document.createElement('span');
        txt.textContent = c.body;
        const del = document.createElement('button');
        del.type = 'button';
        del.textContent = 'Delete';
        del.addEventListener('click', async () => {
          showError('');
          try {
            await api(`/api/changes/comments/${encodeURIComponent(c.id)}`, 'DELETE');
            await openDiffReview(worktreeId, title);
          } catch (err) {
            showError(err.message);
          }
        });
        row.append(loc, txt, del);
        cmtList.appendChild(row);
      }
      panel.appendChild(cmtList);

      const diffBox = document.createElement('div');
      diffBox.className = 'rc-coord-diff-files';
      for (const file of changes.files || []) {
        const details = document.createElement('details');
        details.open = true;
        const sum = document.createElement('summary');
        sum.textContent = `${file.path} (+${file.added} -${file.removed})`;
        sum.addEventListener('click', () => {
          const inp = form.querySelector('#rc-cmt-file');
          if (inp) inp.value = file.path;
        });
        const pre = document.createElement('pre');
        pre.textContent = file.diff || '(binary or empty diff)';
        details.append(sum, pre);
        diffBox.appendChild(details);
      }
      if ((changes.files || []).length === 0) {
        const empty = document.createElement('p');
        empty.className = 'rc-coord-empty';
        empty.textContent = 'No changed files reported for this worktree.';
        diffBox.appendChild(empty);
      }
      panel.appendChild(diffBox);
    } catch (err) {
      panel.textContent = `Could not load diff: ${err.message}`;
    }
  }

  async function refreshBoard() {
    const el = ensureModal();
    const inboxEl = el.querySelector('#rc-coord-inbox');
    const lanesEl = el.querySelector('#rc-coord-lanes');
    const board = await api('/api/coordinator/board');

    inboxEl.textContent = '';
    const items = board.inbox || [];
    const badge = document.getElementById('rail-board-badge');
    if (badge) {
      badge.textContent = String(items.length);
      badge.hidden = items.length === 0;
    }
    if (items.length > 0) {
      const hdr = document.createElement('div');
      hdr.className = 'rc-coord-inbox-head';
      hdr.textContent = `Needs You (${items.length})`;
      inboxEl.appendChild(hdr);
      const strip = document.createElement('div');
      strip.className = 'rc-coord-inbox-strip';
      for (const item of items) {
        const card = document.createElement('div');
        card.className = 'rc-coord-inbox-card';
        const t = document.createElement('strong');
        t.textContent = item.title;
        const d = document.createElement('div');
        d.className = 'rc-coord-meta';
        d.textContent = item.detail || '';
        const acts = document.createElement('div');
        acts.className = 'rc-coord-btn-row';
        if (item.kind === 'plugin_grants') {
          const btn = document.createElement('button');
          btn.type = 'button';
          btn.textContent = 'Approve Grants';
          btn.addEventListener('click', async () => {
            showError('');
            try {
              await api(`/api/inbox/${encodeURIComponent(item.id)}/resolve`, 'POST', { action: 'approve' });
              await refreshBoard();
            } catch (err) {
              showError(err.message);
            }
          });
          acts.appendChild(btn);
        } else if (item.kind === 'diff_comment') {
          const btn = document.createElement('button');
          btn.type = 'button';
          btn.textContent = 'Resolve';
          btn.addEventListener('click', async () => {
            showError('');
            try {
              await api(`/api/inbox/${encodeURIComponent(item.id)}/resolve`, 'POST', { action: 'resolve' });
              await refreshBoard();
            } catch (err) {
              showError(err.message);
            }
          });
          acts.appendChild(btn);
        } else if (item.kind === 'worktree_review') {
          const rev = document.createElement('button');
          rev.type = 'button';
          rev.textContent = 'Review Diff';
          rev.addEventListener('click', () => void openDiffReview(item.target_id, item.title));
          const merge = document.createElement('button');
          merge.type = 'button';
          merge.textContent = 'Merge';
          merge.addEventListener('click', async () => {
            showError('');
            try {
              await api(`/api/threads/${encodeURIComponent(item.target_id)}/merge`, 'POST', {});
              await refreshBoard();
            } catch (err) {
              showError(err.message);
            }
          });
          acts.append(rev, merge);
        }
        card.append(t, d, acts);
        strip.appendChild(card);
      }
      inboxEl.appendChild(strip);
    }

    const columns = [
      { key: 'working', label: 'Working / Queued', match: ['queued', 'working', 'verifying'] },
      { key: 'needs_human', label: 'Needs Human', match: ['needs_human'] },
      { key: 'ready_review', label: 'Ready to Review', match: ['ready_review'] },
      { key: 'merged', label: 'Merged / Done', match: ['merged'] },
      { key: 'rejected', label: 'Rejected / Stopped', match: ['rejected'] },
    ];
    const cards = (board.cards || []).filter((c) => activeFilter === 'all' || c.source === activeFilter);
    lanesEl.textContent = '';
    for (const col of columns) {
      const colEl = document.createElement('div');
      colEl.className = 'rc-coord-col';
      const list = cards.filter((c) => col.match.includes(c.lane));
      const h = document.createElement('div');
      h.className = 'rc-coord-col-head';
      h.textContent = `${col.label} (${list.length})`;
      colEl.appendChild(h);
      for (const card of list) {
        const cEl = document.createElement('div');
        cEl.className = `rc-coord-card src-${card.source}`;
        const tag = document.createElement('span');
        tag.className = 'rc-coord-tag';
        tag.textContent = card.source;
        const title = document.createElement('div');
        title.className = 'rc-coord-card-title';
        title.textContent = card.title;
        const sub = document.createElement('div');
        sub.className = 'rc-coord-meta';
        sub.textContent = card.subtitle || '';
        cEl.append(tag, title, sub);
        if (card.source === 'worktree') {
          const row = document.createElement('div');
          row.className = 'rc-coord-btn-row';
          const diffBtn = document.createElement('button');
          diffBtn.type = 'button';
          diffBtn.textContent = card.open_comments ? `Diff (${card.open_comments})` : 'Review Diff';
          diffBtn.addEventListener('click', () => void openDiffReview(card.item_id, card.title));
          row.appendChild(diffBtn);
          cEl.appendChild(row);
        }
        colEl.appendChild(cEl);
      }
      lanesEl.appendChild(colEl);
    }
    void refreshBadge();
  }

  function mountNavButton() {
    if (document.getElementById('nav-board')) return;
    const homeBtn = document.getElementById('nav-home');
    if (!homeBtn || !homeBtn.parentNode) return;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'rail-item';
    btn.id = 'nav-board';
    btn.setAttribute('aria-label', 'Coordinator Board');
    btn.title = 'Coordinator Board: unified worktree Kanban, swarms, walk away & review inbox';
    btn.innerHTML =
      '<svg class="rail-icon rail-glyph" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3.5" y="4.5" width="5" height="15" rx="1"/><rect x="9.5" y="4.5" width="5" height="11" rx="1"/><rect x="15.5" y="4.5" width="5" height="13" rx="1"/></svg><span>Board</span><span class="rail-count-badge" id="rail-board-badge" hidden>0</span>';
    btn.addEventListener('click', () => void window.RecodeCoordinator.open());
    homeBtn.insertAdjacentElement('afterend', btn);
  }

  function init() {
    ensureStylesheet();
    mountNavButton();
    startSse();
    setTimeout(() => void refreshBadge(), 1500);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }

  window.RecodeCoordinator = {
    async open() {
      ensureStylesheet();
      const el = ensureModal();
      el.hidden = false;
      await refreshBoard();
    },
    openDiffReview,
    refreshBoard,
  };
})();
