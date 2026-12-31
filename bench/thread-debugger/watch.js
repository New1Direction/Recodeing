// Runs in the dashboard's page and notes when the debugger shows what a person asked for: right after the first frame in
// which the right step is at hand with its own details, and nothing more is on its way from the server. Times are
// milliseconds between the event of the browser and that frame. What the screen adds after that is not in them.
(() => {
  const watch = { open: 0, asked: 0, last: null, frames: null, slow: [] };
  window.__watch = watch;

  // ---- what the debugger asks ---------------------------------------------------------------------------------------
  const real = window.fetch;
  window.fetch = function (address, ...rest) {
    const to = String(address?.url ?? address);
    // The line that stays open for news is never done.
    if (!to.startsWith('/api/debugger/') || to.endsWith('/live')) return real.call(this, address, ...rest);
    watch.open += 1;
    watch.asked += 1;
    watch.last = to;
    let isOpen = true;
    const done = () => {
      if (isOpen) watch.open -= 1;
      isOpen = false;
    };
    return real.call(this, address, ...rest).then((answer) => {
      const json = answer.json.bind(answer);
      // Whoever reads the answer goes on right after this, so the next frame has it.
      answer.json = () => json().finally(done);
      return answer;
    }, (error) => {
      done();
      throw error;
    });
  };

  // ---- frames -------------------------------------------------------------------------------------------------------
  /** Calls `look(frame)` for every frame, right after it was painted, until that gives false. */
  function eachFrame(look) {
    const { port1, port2 } = new MessageChannel();
    let frame = null;
    const next = () => requestAnimationFrame((begins) => {
      // What was still on its way when the frame began is not in it.
      frame = { begins, before: performance.now(), open: watch.open, asked: watch.asked };
      port2.postMessage(0);
    });
    port1.onmessage = () => {
      frame.painted = performance.now();
      if (look(frame) === false) port1.close();
      else next();
    };
    next();
  }

  const dock = () => document.getElementById('debugger');
  const text = (node) => node?.textContent.replace(/\s+/g, ' ').trim() ?? '';

  /** What is wrong with the step at hand, if anything: it has to be chosen in the list, in sight there, and the panel has to
   *  be about it. `start` is when the server says that it began. */
  function stepIsThere({ step, start }) {
    const chosen = dock()?.querySelector('.dbg-step.is-picked:not([hidden])');
    if (!chosen) return 'no step is chosen';
    if (step && chosen.id !== `dbg-step-${step}`) return `step ${step} is not chosen, but ${chosen.id}`;
    const [mine, list] = [chosen.getBoundingClientRect(), chosen.closest('.dbg-rows').getBoundingClientRect()];
    if (mine.top < list.top - 1 || mine.bottom > list.bottom + 1) return `${chosen.id} is not in sight in the list`;
    const [title, panel] = [text(chosen.querySelector('.dbg-step-title')), dock().querySelector('.dbg-step-view')];
    if (!panel?.offsetParent) return 'the panel with the details is not there';
    const said = text(panel.querySelector('.dbg-head h3'));
    if (said !== title) return `the panel is about "${said}" and not "${title}"`;
    const began = start && window.RecodeDebuggerTime.timeOfDay(start, 1000);
    return !began || text(panel.querySelector('.dbg-rest')).includes(began) ? null : `the panel does not say that it began at ${began}`;
  }

  /** What is wrong with the rows in sight of the list, if anything: they have to be those of this place, and filled. */
  function rowsAreThere() {
    const box = dock().querySelector('.dbg-rows');
    const list = box.getBoundingClientRect();
    const seen = [...box.querySelectorAll('.dbg-step:not([hidden])')].filter((row) => {
      const mine = row.getBoundingClientRect();
      return mine.bottom > list.top + 1 && mine.top < list.bottom - 1;
    });
    if (seen.some((row) => row.classList.contains('is-waiting'))) return 'some rows are still empty';
    const [high] = seen.map((row) => row.getBoundingClientRect().height);
    const room = Math.min(list.height, box.scrollHeight - box.scrollTop);
    if (seen.length < Math.floor(room / high)) return `only ${seen.length} rows are there`;
    const wanted = Math.floor((box.scrollTop + 1) / high) + 1;
    const first = Math.min(...seen.map((row) => Number(row.getAttribute('aria-posinset'))));
    return first === wanted ? null : `the list begins with row ${first} and not with ${wanted}`;
  }

  /** What is still missing of what is `wanted`: a `step` that has to be at hand, whichever it is with 0, the `rows` of the list, or some
   *  words in the `panel`. Without it only what was asked for has to come. */
  function missing(wanted) {
    if (!dock()) return 'the debugger is not open';
    if (wanted?.step !== undefined) return stepIsThere(wanted);
    if (wanted?.rows) return rowsAreThere();
    if (wanted?.panel) return text(dock().querySelector('.dbg-panel')).includes(wanted.panel) ? null : `the panel does not say "${wanted.panel}"`;
    return null;
  }

  /** All that can be read and seen in the debugger, to compare it with what is there a little later. */
  watch.picture = () => {
    const drawn = [...dock().querySelectorAll('canvas')].map((one) => one.toDataURL());
    return JSON.stringify([dock().innerText, ...drawn]);
  };

  /**
   * Gets ready for an action. The time runs from the next event `by`, and ends with the first frame in which `wanted` is
   * there and nothing is on its way, if the frame after it still finds it so.
   */
  watch.expect = (by, wanted, limit = 5000) => {
    watch.reached = null;
    const begin = ({ timeStamp: from }) => {
      let [first, why] = [null, 'nothing happened'];
      eachFrame((frame) => {
        const isCalm = frame.open === 0 && (first === null || frame.asked === first.asked);
        why = isCalm ? missing(wanted) : 'something is still on its way';
        if (why) first = null;
        else if (first === null) first = frame;
        else {
          const step = Number(dock().querySelector('.dbg-step.is-picked:not([hidden])')?.id.slice('dbg-step-'.length));
          watch.reached = { ms: first.painted - from, step, picture: watch.picture() };
          return false;
        }
        if (performance.now() - from < limit) return true;
        watch.reached = { wrong: why };
        return false;
      });
    };
    addEventListener(by, begin, { capture: true, once: true });
    watch.forget = () => removeEventListener(by, begin, { capture: true });
  };

  /** Whether what was there when the time ended is still what is there. */
  watch.isStill = () => watch.picture() === watch.reached?.picture;

  // ---- how smooth it is ---------------------------------------------------------------------------------------------
  /** Notes every frame from now on: how long after the one before it came, and how long the page worked for it. */
  watch.film = () => {
    const frames = [];
    watch.slow = [];
    let before = null;
    watch.frames = frames;
    eachFrame(({ begins, before: from, painted }) => {
      if (before !== null) frames.push({ gap: begins - before, work: painted - from });
      before = begins;
      return watch.frames === frames;
    });
  };
  watch.cut = () => {
    const frames = watch.frames ?? [];
    watch.frames = null;
    return { frames, slow: watch.slow };
  };
  if (typeof PerformanceObserver === 'function' && PerformanceObserver.supportedEntryTypes?.includes('longtask')) {
    new PerformanceObserver((list) => watch.slow.push(...list.getEntries().map((one) => one.duration))).observe({ type: 'longtask' });
  }
})();
