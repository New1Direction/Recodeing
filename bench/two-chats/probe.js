// Runs inside the dashboard's page and notes when a person could see something: right after the first frame that shows
// it was drawn. Times are milliseconds of the computer's clock. What the screen adds after that is not in them.
(() => {
  const clock = (at = performance.now()) => performance.timeOrigin + at;
  const channel = new MessageChannel();
  let waiting = [];
  let drawing = [];
  // A message posted in a frame's callback is handled after that frame was laid out and painted.
  channel.port1.onmessage = () => {
    const at = clock();
    const done = drawing;
    drawing = [];
    for (const tell of done) tell(at);
  };
  /** Calls `tell` with the time when the next frame has been drawn. */
  function afterFrame(tell) {
    waiting.push(tell);
    if (waiting.length > 1) return;
    requestAnimationFrame(() => {
      drawing = drawing.concat(waiting);
      waiting = [];
      channel.port2.postMessage(0);
    });
  }

  const goal = { keys: [], texts: [], results: [], frames: 0, watching: false };
  window.__goal = goal;

  const box = () => [...document.querySelectorAll('#prompt, textarea.prompt')].find((one) => one.offsetParent) ?? null;
  const thread = () => [...document.querySelectorAll('#timeline, .timeline')].find((one) => one.offsetParent) ?? null;
  goal.box = box;
  goal.thread = thread;

  // ---- keys: from the key press to the frame that shows its letter ------------------------------------------------
  const pressed = [];
  addEventListener('keydown', (event) => {
    if (event.key.length === 1 && event.target === box()) pressed.push({ key: event.key, at: clock(event.timeStamp) });
  }, true);
  addEventListener('input', (event) => {
    const press = event.target === box() ? pressed.shift() : null;
    if (!press) return;
    const field = event.target;
    afterFrame((seen) => {
      const shown = Boolean(field.offsetParent) && !field.disabled && field.value.includes(press.key);
      goal.keys.push({ at: press.at, ms: seen - press.at, shown });
    });
  }, true);

  // ---- new text and results: which piece of the answer is on the screen ---------------------------------------------
  /** The last citation of the newest reply, and whether it can be seen. */
  function newestCitation(list) {
    let row = list.lastElementChild;
    while (row && !row.classList.contains('assistant')) row = row.previousElementSibling;
    let body = row?.querySelector('.entry-body');
    if (!body) return null;
    const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
    let node = body;
    while (node.lastChild) node = node.lastChild;
    walker.currentNode = node;
    let text = '';
    for (let tries = 0; node && tries < 12; tries += 1) {
      if (node.nodeType === Node.TEXT_NODE) {
        text = node.data + text;
        const found = [...text.matchAll(/:(\d+)\)/g)].pop();
        if (found) return { number: Number(found[1]), node };
      }
      node = walker.previousNode();
    }
    return null;
  }

  /** How strong the text is drawn, from 0 to 1. What still fades in cannot be read yet. */
  function strength(node, list) {
    let share = 1;
    for (let place = node.parentElement; place && place !== list; place = place.parentElement) {
      share *= Number(getComputedStyle(place).opacity);
    }
    return share;
  }

  /** Whether the last line of this text, or of this range, can be read: it is in sight, nothing covers it, and it is
   *  drawn in full. */
  function canBeSeen(node, list, part = null) {
    const range = part ?? document.createRange();
    if (!part) range.selectNodeContents(node);
    const lines = range.getClientRects();
    const line = lines[lines.length - 1];
    if (!line) return false;
    const frame = list.getBoundingClientRect();
    if (line.bottom > frame.bottom + 1 || line.bottom < frame.top) return false;
    const hit = document.elementFromPoint(line.left + Math.min(4, line.width / 2), (line.top + line.bottom) / 2);
    return Boolean(hit?.contains(node)) && strength(node, list) >= 0.9;
  }

  /** The text in here that `which` matches, and where it is. */
  function textIn(place, which) {
    const walker = document.createTreeWalker(place, NodeFilter.SHOW_TEXT);
    while (walker.nextNode()) {
      const found = walker.currentNode.data.match(which);
      if (found) return { found, node: walker.currentNode };
    }
    return null;
  }

  let lastSeen = 0;
  function look(at) {
    goal.frames += 1;
    const list = thread();
    if (list) {
      const newest = newestCitation(list);
      if (newest && newest.number !== lastSeen && canBeSeen(newest.node, list)) {
        lastSeen = newest.number;
        goal.texts.push({ number: newest.number, at });
      }
      // A result is there when what the command printed can be read in its step, which the person has opened. The next
      // steps can be there already.
      const groups = [];
      for (let row = list.lastElementChild, back = 0; row && back < 12; row = row.previousElementSibling, back += 1) {
        if (row.classList.contains('activity-group')) groups.push(row);
      }
      for (const step of groups.flatMap((one) => [...one.querySelectorAll('[data-step-phase="done"]:not([data-goal-seen]):has(> details[open])')])) {
        const printed = textIn(step, /finished at (\d{13}\.\d+)/);
        if (printed && !canBeSeen(printed.node, list)) continue;
        step.dataset.goalSeen = '1';
        if (printed) goal.results.push({ finished: Number(printed.found[1]), at });
      }
    }
    if (goal.watching) afterFrame(look);
  }
  goal.watch = (on) => {
    if (on && !goal.watching) afterFrame(look);
    goal.watching = on;
  };

  // ---- a click or a key, and the frame that shows what it is for ------------------------------------------------------
  /** Whether this text can be seen in the conversation on the screen, also when a part of it is bold. */
  function seesText(list, text) {
    const frame = list.getBoundingClientRect();
    for (const row of [...list.children].reverse()) {
      const place = row.getBoundingClientRect();
      if (place.height === 0 || place.bottom <= frame.top || place.top >= frame.bottom) continue;
      const nodes = [];
      let all = '';
      const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
      while (walker.nextNode()) {
        nodes.push({ node: walker.currentNode, from: all.length });
        all += walker.currentNode.data;
      }
      for (let start = all.indexOf(text); start >= 0; start = all.indexOf(text, start + 1)) {
        const [first, last] = [start, start + text.length - 1].map((at) => nodes.findLast((one) => one.from <= at));
        const part = document.createRange();
        part.setStart(first.node, start - first.from);
        part.setEnd(last.node, start + text.length - last.from);
        if (canBeSeen(last.node, list, part)) return true;
      }
    }
    return false;
  }
  /** Where to click to open the command that runs in this turn: first its turn's steps, then its own. */
  goal.runningCommand = () => {
    const turn = [...(thread()?.querySelectorAll('.activity-group.is-live') ?? [])].pop();
    const running = [...(turn?.querySelectorAll('[data-step-phase="running"]') ?? [])];
    const step = running.find((one) => !one.dataset.goalOpened && one.textContent.includes('finished at'));
    if (!step) return null;
    const closed = [turn, step].map((one) => one.querySelector('details')).find((one) => !one.open);
    if (!closed) {
      step.dataset.goalOpened = '1';
      return { opened: true };
    }
    const line = closed.querySelector('summary').getBoundingClientRect();
    return { x: line.left + 40, y: line.top + line.height / 2 };
  };
  /** Where a button that can be seen, and whose text starts with this, is. */
  goal.button = (text) => {
    const one = [...document.querySelectorAll('button')].find((item) => item.textContent.trim().startsWith(text) && item.checkVisibility());
    const at = one?.getBoundingClientRect();
    return at && at.width > 0 ? { x: at.left + at.width / 2, y: at.top + at.height / 2 } : null;
  };

  /** Every citation in the conversation on the screen, in order. */
  goal.citations = () => [...(thread()?.textContent ?? '').matchAll(/:(\d+)\)/g)].map((one) => Number(one[1]));

  /**
   * What is not yet right about the chat that should be on the screen, or null. `shows` is a text that must be in sight,
   * `sees` and `has` are citations: the newest one must be in sight, or only be there.
   */
  goal.wrong = ({ shows, sees, has, empty, draft, cursor, top, noBox }) => {
    const list = thread();
    const field = box();
    if (!list) return 'no conversation is on the screen';
    if (empty && list.querySelector('.entry')) return 'the new chat is not empty';
    if (shows && !seesText(list, shows)) return `"${shows.slice(0, 40)}" is not in sight`;
    const wanted = sees ?? has;
    if (wanted) {
      const newest = newestCitation(list);
      if (!newest) return 'no answer is there';
      if (newest.number < wanted.from || newest.number > wanted.to) {
        return `the newest text is number ${newest.number}, not ${wanted.from} to ${wanted.to}`;
      }
      if (sees && !canBeSeen(newest.node, list)) return 'the newest text is out of sight';
    }
    if (top !== undefined && Math.abs(list.scrollTop - top) > 1) return `scrolled to ${Math.round(list.scrollTop)}, not ${Math.round(top)}`;
    if (noBox) return null;
    if (!field) return 'no message box is on the screen';
    if (field.disabled) return 'the message box is locked';
    if (draft !== undefined && field.value !== draft) return `the box holds "${field.value.slice(0, 40)}"`;
    if (cursor && (field.selectionStart !== cursor[0] || field.selectionEnd !== cursor[1])) return 'the cursor moved';
    return null;
  };

  /** Notes the time from the next click, or the next Enter, until nothing is wrong any more. */
  goal.expect = (wanted, limit = 10_000, by = 'click') => {
    goal.reached = null;
    const start = (event) => {
      if (by === 'keydown' && event.key !== 'Enter') return;
      removeEventListener(by, start, { capture: true });
      const from = clock(event.timeStamp);
      const check = (at) => {
        const wrong = goal.wrong(wanted);
        if (!wrong || at - from > limit) goal.reached = { from, ms: at - from, wrong };
        else afterFrame(check);
      };
      afterFrame(check);
    };
    addEventListener(by, start, { capture: true });
  };

  // ---- stopping: from the press to the frame that says so -----------------------------------------------------------
  // Up to 1.36 the page asked "Stop the agent?" first. There the clock starts at the person's yes.
  const ask = window.confirm.bind(window);
  window.confirm = (question) => {
    const yes = ask(question);
    if (yes && goal.stop?.from) goal.stop.from = clock();
    return yes;
  };
  /** A text on the screen that starts with one of these, outside of the agent's own words and of the debugger, which names what
   *  was stopped long ago. */
  function pageSays(which) {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, (node) => {
      if (node.nodeType === Node.TEXT_NODE) return which.test(node.data.trim()) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
      return node.matches('.entry.assistant, #debugger, script, style, dialog:not([open])') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_SKIP;
    });
    while (walker.nextNode()) {
      const { parentElement: place, data } = walker.currentNode;
      const at = place.getBoundingClientRect();
      if (at.width > 1 && at.height > 1 && at.bottom > 0 && at.top < innerHeight && place.checkVisibility()) return data.trim();
    }
    return null;
  }
  goal.expectStop = () => {
    const stop = { from: null, stopping: null, said: null, stopped: null };
    goal.stop = stop;
    const start = (event) => {
      stop.from = clock(event.timeStamp);
      const check = (at) => {
        const stopped = pageSays(/^(stopped|(turn|session) (stopped|cancelled|ended))/i);
        const said = stopped ?? pageSays(/^stopping/i);
        if (said && stop.stopping === null) Object.assign(stop, { stopping: at - stop.from, said });
        if (stopped) stop.stopped = at - stop.from;
        else if (at - stop.from < 15_000) afterFrame(check);
      };
      afterFrame(check);
    };
    addEventListener('click', start, { capture: true, once: true });
  };

  // ---- long tasks ---------------------------------------------------------------------------------------------------
  goal.long = [];
  try {
    new PerformanceObserver((list) => {
      for (const task of list.getEntries()) goal.long.push({ at: Math.round(clock(task.startTime)), ms: Math.round(task.duration) });
    }).observe({ type: 'longtask', buffered: true });
    goal.slowKeys = [];
    new PerformanceObserver((list) => {
      for (const event of list.getEntries()) if (event.name === 'keydown') goal.slowKeys.push(event.duration);
    }).observe({ type: 'event', durationThreshold: 16, buffered: true });
  } catch {
    // Another browser: no such measurements.
  }
  /** Gives what was noted since the last time, and starts again. */
  goal.take = () => {
    const { keys, texts, results, long, slowKeys, frames } = goal;
    Object.assign(goal, { keys: [], texts: [], results: [], long: [], slowKeys: [], frames: 0 });
    // A key that never changed the box is a key that was lost.
    return { keys, texts, results, long, slowKeys, frames, lost: pressed.splice(0).length };
  };
})();
