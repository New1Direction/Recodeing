// The Board: what runs on its own, what waits for the person, and one task with all that it changed. It is loaded at the
// start, because the side bar shows how many things wait. Starting a task and the card of one are in 26-threads.js.
(() => {
  if (window.RecodeCoordinator) return;

  const LANES = [
    ['Working', ['queued', 'working', 'verifying']],
    ['Needs you', ['needs_human']],
    ['Ready to review', ['ready_review']],
    ['Merged', ['merged']],
    ['Stopped', ['rejected']],
  ];
  const KINDS = { worktree: 'Task', swarm: 'Swarm', walkaway: 'Background run', plugin: 'Plugin', browser: 'Browser' };
  const $ = (id) => document.getElementById(id);
  let kind = 'all';
  let task = null; // the id of the task that is open in the Board
  let drawnAs = ''; // what its changes were when they were drawn
  let stream = null;

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  /** A button whose work may fail. Then the Board says why. */
  function button(text, run, className = 'button') {
    const node = el('button', className, text);
    node.type = 'button';
    node.addEventListener('click', () => void attempt(run, node));
    return node;
  }

  async function attempt(run, control) {
    setBanner($('thread-feedback'), '');
    if (control) control.disabled = true;
    try {
      await run();
    } catch (error) {
      setBanner($('thread-feedback'), error.message, 'error');
    } finally {
      if (control) control.disabled = false;
    }
  }

  function headers(isWrite) {
    let token = '';
    try { token = sessionStorage.getItem('recode-session-token') || ''; } catch { /* Storage can be off. */ }
    return { ...(token && { Authorization: `Bearer ${token}` }), ...(isWrite && { 'Content-Type': 'application/json' }) };
  }

  async function api(path, method = 'GET', body = null) {
    const sent = body === null ? {} : { body: JSON.stringify(body) };
    const answer = await fetch(path, { method, credentials: 'same-origin', headers: headers(method !== 'GET'), ...sent });
    const data = await answer.json().catch(() => ({}));
    if (!answer.ok) throw new Error(data.message || data.error || `The dashboard answered ${answer.status}.`);
    return data;
  }

  /** Follows what changes, for as long as the page is open. */
  async function follow() {
    if (stream) return;
    stream = new AbortController();
    try {
      const answer = await fetch('/api/coordinator/stream', { method: 'GET', credentials: 'same-origin', headers: headers(false), signal: stream.signal });
      if (!answer.ok || !answer.body) return;
      const reader = answer.body.getReader();
      const decoder = new TextDecoder();
      let rest = '';
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        const frames = (rest + decoder.decode(value, { stream: true })).split('\n\n');
        rest = frames.pop() || '';
        if (frames.some((frame) => /event: (board|resync)/.test(frame))) void renew();
      }
    } catch {
      // The line is gone. The Board asks again when it is opened.
    } finally {
      stream = null;
    }
  }

  const isOpen = () => !$('board-view').hidden;

  /** Something has changed. What the person is writing stays. */
  async function renew() {
    try {
      if (!isOpen()) return await count();
      await Promise.all([refresh(), loadThreads()]);
      if (task && !$('board-changes').querySelector('.diff-inline-editor, .board-send :focus')) await drawChanges();
    } catch {
      // The next change brings it.
    }
  }

  function showCount(number) {
    $('rail-board-badge').textContent = String(number);
    $('rail-board-badge').hidden = number === 0;
  }

  async function count() {
    try {
      showCount(Number((await api('/api/inbox')).count) || 0);
    } catch {
      // The number is only a hint.
    }
  }

  /** Where each kind of card leads. */
  const LEADS = {
    worktree: (id) => openTask(id),
    async swarm(id) {
      switchView('swarms');
      (await ensureSwarmsLoaded()).selectSwarm(id);
    },
    walkaway: (id) => window.RecodeWalkAway.openRun(id),
    plugin: () => switchView('plugins'),
    browser: () => switchView('field'),
  };

  /** What can be done about something that waits. */
  function answersTo(item) {
    const resolve = (action) => async () => {
      await api(`/api/inbox/${encodeURIComponent(item.id)}/resolve`, 'POST', { action });
      await refresh();
    };
    const lead = (source, id = item.target_id) => () => LEADS[source](id);
    switch (item.kind) {
      case 'plugin_grants':
        return [button('Look at it', lead('plugin')), button('Allow', resolve('approve'), 'button primary')];
      case 'diff_comment':
        return [button('Look at it', lead('worktree')), button('Done', resolve('resolve'))];
      case 'worktree_review':
        return [button('Review', lead('worktree'), 'button primary')];
      case 'walkaway_fuse':
        return [button('Look at it', lead('walkaway'))];
      case 'field_blocker':
        return [button('Go to the browser', lead('browser'))];
      default:
        return [];
    }
  }

  function drawWaiting(items) {
    const place = $('board-waiting');
    place.replaceChildren();
    if (items.length === 0) return;
    place.append(el('h2', '', 'Waits for you'));
    for (const item of items) {
      const row = el('div', 'board-waits');
      const words = el('div', 'board-words');
      words.append(el('strong', '', item.title), el('span', '', item.detail || ''));
      row.append(words, ...answersTo(item));
      place.append(row);
    }
  }

  function drawCard(card) {
    const node = button('', () => LEADS[card.source]?.(card.item_id), 'board-card');
    node.append(el('strong', '', card.title), el('span', '', card.subtitle || ''));
    const more = card.open_comments ? `${card.open_comments} comment${card.open_comments === 1 ? '' : 's'}` : '';
    node.append(el('small', '', [KINDS[card.source] || card.source, more].filter(Boolean).join(', ')));
    return node;
  }

  /** A choice of kinds is of use when there is more than one. */
  function drawKinds(cards) {
    const place = $('board-kinds');
    const there = Object.keys(KINDS).filter((one) => cards.some((card) => card.source === one));
    if (!there.includes(kind)) kind = 'all';
    place.hidden = there.length < 2;
    place.replaceChildren(...['all', ...there].map((one) => {
      const choice = button(one === 'all' ? 'All' : `${KINDS[one]}s`.replace('Browsers', 'Browser'), () => {
        kind = one;
        drawKinds(cards);
        drawLanes(cards);
      }, `pill-btn${one === kind ? ' is-active' : ''}`);
      choice.setAttribute('aria-pressed', String(one === kind));
      return choice;
    }));
  }

  function drawLanes(cards) {
    const place = $('board-lanes');
    place.replaceChildren();
    if (cards.length === 0) {
      place.append(emptyScreen('Nothing is running', 'Start a task above. It works on its own, and it is here when it is ready.'));
      return;
    }
    const shownCards = cards.filter((card) => kind === 'all' || card.source === kind);
    for (const [name, lanes] of LANES) {
      const inLane = shownCards.filter((card) => lanes.includes(card.lane));
      const lane = el('section', 'board-lane');
      const head = el('h2', '', name);
      head.append(el('span', '', String(inLane.length)));
      lane.append(head, ...inLane.map(drawCard));
      place.append(lane);
    }
  }

  async function refresh() {
    const board = await api('/api/coordinator/board');
    const waiting = board.inbox || [];
    const cards = board.cards || [];
    showCount(waiting.length);
    drawWaiting(waiting);
    drawKinds(cards);
    drawLanes(cards);
  }

  // ---- one task ----

  function closeTask() {
    task = null;
    drawnAs = '';
    showThread(null);
    $('board-task').hidden = true;
    $('board-overview').hidden = false;
  }

  /** The field for a comment, under the line that it is about. */
  function writeComment(row, file, line) {
    $('board-changes').querySelector('.diff-inline-editor')?.remove();
    const form = el('form', 'diff-inline-editor');
    const field = el('input');
    field.type = 'text';
    field.maxLength = 2000;
    field.setAttribute('aria-label', `Comment on line ${line} of ${file}`);
    field.placeholder = 'What should be different here?';
    const save = el('button', 'button btn-xs', 'Add');
    save.type = 'submit';
    form.append(field, save, button('Cancel', () => form.remove(), 'pill-btn'));
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      const body = field.value.trim();
      if (!body) return;
      void attempt(async () => {
        await api('/api/changes/comments', 'POST', { target_id: task, file_path: file, line_num: line, body });
        await drawChanges();
      }, save);
    });
    row.after(form);
    field.focus();
  }

  function drawComment(comment) {
    const row = el('div', `diff-inline-comment${comment.resolved ? ' is-resolved' : ''}`);
    row.append(el('span', '', comment.body), button('Remove', async () => {
      await api(`/api/changes/comments/${encodeURIComponent(comment.id)}`, 'DELETE');
      await drawChanges();
    }, 'pill-btn'));
    return row;
  }

  /** One changed file. The number of a line is a button for a comment on it. */
  function drawFile(file, comments) {
    const box = el('details', 'board-file');
    box.open = true;
    const head = el('summary', '', file.path);
    head.append(el('span', '', `+${file.added} −${file.removed}`));
    box.append(head);
    if (!file.diff) {
      box.append(el('p', '', 'This file has no text to show.'));
      return box;
    }
    let line = 0;
    let isInside = false;
    const drawn = new Set();
    for (const text of file.diff.replace(/\n$/, '').split('\n')) {
      const start = /^@@ .*\+(\d+)/.exec(text);
      if (start) {
        line = Number(start[1]);
        isInside = true;
        box.append(el('div', 'diff-line diff-hunk', text));
        continue;
      }
      if (!isInside) continue;
      if (text.startsWith('\\')) {
        box.append(el('div', 'diff-line diff-hunk', text.slice(2)));
        continue;
      }
      const sort = { '+': 'add', '-': 'del' }[text[0]] || 'ctx';
      const at = line;
      const row = el('div', 'diff-line-row');
      const number = el('button', 'board-line', sort === 'del' ? '' : String(at));
      number.type = 'button';
      number.title = `Comment on line ${at}`;
      number.addEventListener('click', () => writeComment(row, file.path, at));
      row.append(number, el('span', `diff-line diff-line-${sort}`, text));
      box.append(row);
      if (sort !== 'del') {
        for (const comment of comments.filter((one) => one.line_num === at)) {
          drawn.add(comment);
          box.append(drawComment(comment));
        }
        line += 1;
      }
    }
    // A comment on a line that is no longer in the change is still there.
    box.append(...comments.filter((one) => !drawn.has(one)).map(drawComment));
    return box;
  }

  async function drawChanges() {
    const id = task;
    const [changes, said] = await Promise.all([
      api(`/api/changes?worktree_id=${encodeURIComponent(id)}`),
      api(`/api/changes/comments?target_id=${encodeURIComponent(id)}`),
    ]);
    if (task !== id) return;
    const as = JSON.stringify([id, changes, said]);
    if (as === drawnAs) return;
    drawnAs = as;
    const comments = said.comments || [];
    const files = changes.files || [];
    const place = $('board-changes');
    place.replaceChildren();
    const head = el('div', 'board-changes-head');
    head.append(el('h2', '', files.length === 0 ? 'It changed no files' : `It changed ${files.length} file${files.length === 1 ? '' : 's'}`));
    place.append(head, ...files.map((file) => drawFile(file, comments.filter((one) => one.file_path === file.path))));
    const elsewhere = comments.filter((one) => !files.some((file) => file.path === one.file_path));
    place.append(...elsewhere.map(drawComment));
    const open = comments.filter((one) => !one.resolved).length;
    if (files.length === 0 && open === 0) return;
    const back = el('form', 'board-send');
    const note = el('input');
    note.type = 'text';
    note.maxLength = 2000;
    note.placeholder = open > 0 ? 'Anything else it should know' : 'What should be different? Or press a line number above.';
    note.setAttribute('aria-label', 'A note for the agent');
    const send = el('button', 'button', open > 0 ? `Send ${open} comment${open === 1 ? '' : 's'} to the agent` : 'Send to the agent');
    send.type = 'submit';
    back.append(note, send);
    back.addEventListener('submit', (event) => {
      event.preventDefault();
      if (open === 0 && !note.value.trim()) return note.focus();
      void attempt(async () => {
        await api(`/api/threads/${encodeURIComponent(id)}/send-back`, 'POST', { note: note.value.trim() });
        closeTask();
        await Promise.all([loadThreads(), refresh()]);
      }, send);
    });
    place.append(back);
  }

  /** Shows one task: how it went, and each line that it changed. */
  async function openTask(id) {
    if (!isOpen()) switchView('board');
    task = id;
    drawnAs = '';
    $('board-overview').hidden = true;
    $('board-task').hidden = false;
    $('board-changes').replaceChildren(el('p', '', 'Reading what it changed…'));
    await loadThreads();
    showThread(id);
    try {
      await drawChanges();
    } catch (error) {
      if (task === id) $('board-changes').replaceChildren(el('p', '', error.message));
    }
  }

  const style = el('link');
  style.rel = 'stylesheet';
  style.href = '/coordinator.css';
  document.head.append(style);
  const back = () => {
    closeTask();
    void attempt(refresh);
  };
  $('board-back').addEventListener('click', back);
  // From another screen the Board comes back as it was left. On the Board itself its entry leads to all of it.
  $('nav-board').addEventListener('click', () => { if (task && isOpen()) back(); }, { capture: true });
  void follow();
  setTimeout(() => void count(), 1500);

  window.RecodeCoordinator = {
    /** The Board as it is now. A task that is open in it stays open. */
    open() {
      void follow();
      void loadThreads();
      return attempt(refresh);
    },
    openTask,
    closeTask,
  };
})();
