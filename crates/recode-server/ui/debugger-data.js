"use strict";
// What the debugger knows of a chat: read from Recodeing on this computer, a part at a time, and kept up to date while the
// chat goes on. Reading is all that this does by itself. Only what is looked at stays in memory.
(() => {
  const Time = globalThis.RecodeDebuggerTime;

  /** A chat with no more events than this is read at once. */
  const FEW = 600;
  /** The most events of a row that are told one by one: in the part that is looked at, and in the strip with all of it. */
  const MOST = 600;
  const ROUGH = 150;
  /** How many events a page of the list has, and how many pages are kept. */
  const PAGE = 200;
  const PAGES = 12;
  /** So many new events are put into the strip before it is summed up again. */
  const NEW_ONES = 1_000;
  /** How long to wait before a line that dropped is opened again, in milliseconds. */
  const WAITS = [1_000, 2_000, 5_000];

  /** What the server says at an address, or an error with its own words. */
  async function call(address, { signal, method = "GET", body } = {}) {
    const response = await fetch(`/api/debugger${address}`, {
      method, signal, credentials: "same-origin", headers: apiHeaders(Boolean(body)), ...(body ? { body: JSON.stringify(body) } : {}),
    });
    let said;
    try {
      said = await response.json();
    } catch {
      // Not everything that is refused is refused in JSON.
    }
    if (response.ok && said !== undefined) return said;
    throw Object.assign(new Error(said?.message || `Recodeing answered with ${response.status}.`), { code: said?.error, status: response.status, said });
  }

  const placeOf = (take) => `/threads/${encodeURIComponent(take)}`;
  /** What the server says about a chat. */
  const ask = (take, rest, more) => call(`${placeOf(take)}${rest}`, more);

  /** Reads the messages of a stream as they come, until it ends. */
  async function listen(response, hear) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let rest = "";
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return;
      rest += decoder.decode(value, { stream: true });
      const messages = rest.split("\n\n");
      rest = messages.pop();
      for (const message of messages) {
        const data = message.split("\n").filter((line) => line.startsWith("data:")).map((line) => line.slice(5)).join("\n");
        if (data.trim()) hear(JSON.parse(data));
      }
    }
  }

  /** Hears what is said at an address until `signal` ends it. A line that dropped is opened again. */
  async function follow(address, hear, signal, waits = WAITS) {
    for (let tries = 0; !signal.aborted; tries += 1) {
      try {
        const response = await fetch(`/api/debugger${address}`, { credentials: "same-origin", headers: apiHeaders(), signal });
        // This does not get better by asking again.
        if (response.status === 403 || response.status === 404) return;
        if (response.ok) await listen(response, (said) => { tries = 0; hear(said); });
      } catch {
        // The line dropped. What was missed comes with the next one.
      }
      if (signal.aborted) return;
      await new Promise((done) => setTimeout(done, waits[Math.min(tries, waits.length - 1)]));
    }
  }

  /** A chat as the debugger sees it. `changed()` is called whenever there is something new, `failed(error)` when reading fails. */
  function threadOf(take, { changed, failed }) {
    const pages = new Map();
    const coming = new Map();
    let line = null;
    /** How far the server's clock is ahead of the page's, in microseconds. */
    let ahead = 0;
    /** The last view that was asked for while another one was on its way. */
    let wanted = null;
    let isReading = false;
    let loading = null;
    /** How many events the strip had when it was read. */
    let had = 0;
    /** What was heard while an answer was on its way: that answer can be the older one of the two. */
    let heard = [];

    const read = (rest, more) => ask(take, rest, more);

    function tell(said) {
      ahead = said.now - Date.now() * 1000;
      Object.assign(thread, { count: said.events, failures: said.failures, lanes: said.lanes, isOpen: said.is_open, isBehind: said.is_behind, last: said.last ?? 0 });
    }

    /** Puts into `sheet` what is newer than the answer that it was made of. Gives what that was. */
    function catchUp(sheet, answer) {
      const newer = heard.filter((said) => said.events > answer.events || said.last > answer.last);
      for (const slim of newer.flatMap((said) => said.changed)) sheet.put(slim);
      return newer;
    }

    /** `heard` is of no use any more when no answer is on its way. */
    function done() {
      if (!isReading && !loading) heard = [];
    }

    async function readAll() {
      const about = await read("");
      const isShort = about.summary.events <= FEW;
      const answer = await read(`/window?most=${isShort ? FEW : ROUGH}`);
      Object.assign(thread, { title: about.title, root: about.root, disk: about.disk, isBranch: about.is_branch, summary: about.summary, clock: Time.clockOf(about.summary.busy) });
      tell(answer);
      const [first, last] = [thread.clock.time(0), thread.clock.time(thread.clock.length)];
      thread.all = Time.sheetOf(answer, { from: 0, until: Infinity, width: last - first });
      thread.sheet = thread.all.crowds.length ? null : thread.all;
      had = thread.all.events.size;
      for (const said of catchUp(thread.all, answer)) {
        tell(said);
        for (const slim of said.changed) reach(Time.eventOf(slim));
      }
      pages.clear();
      changed({ isAll: true });
    }

    async function readView() {
      isReading = true;
      try {
        while (wanted) {
          const { from: first, until: last } = wanted;
          wanted = null;
          const { clock } = thread;
          const half = (last - first) / 2;
          const from = Math.floor(clock.time(Math.max(0, first - half)));
          const isLast = last + half >= clock.length;
          const until = Math.ceil(clock.time(Math.min(last + half, clock.length)));
          const answer = await read(`/window?from=${from}${isLast ? "" : `&until=${until}`}&most=${MOST}`);
          thread.sheet = Time.sheetOf(answer, { from, until: isLast ? Infinity : until, width: until - from });
          catchUp(thread.sheet, answer);
          changed({});
        }
      } catch (error) {
        wanted = null;
        failed(error);
      } finally {
        isReading = false;
        done();
      }
    }

    function readPage(at) {
      const page = pages.get(at);
      if (page) {
        // The one that was looked at last goes last.
        pages.delete(at);
        pages.set(at, page);
        return Promise.resolve(page);
      }
      if (!coming.has(at)) {
        coming.set(at, read(`/events?after=${at * PAGE}&limit=${PAGE}`)
          .then(({ events }) => {
            pages.set(at, events);
            if (pages.size > PAGES) pages.delete(pages.keys().next().value);
            changed({});
            return events;
          })
          .finally(() => coming.delete(at)));
      }
      return coming.get(at);
    }

    /** The clock knows that something happened at the time of this event. */
    function reach(event) {
      thread.clock.begin(event.start);
      thread.clock.reach(event.end ?? thread.now);
    }

    /** Takes in an event that is new, or that has changed. */
    function put(slim) {
      const event = Time.eventOf(slim);
      reach(event);
      thread.all.put(slim);
      if (thread.sheet !== thread.all) thread.sheet?.put(slim);
      const page = pages.get(Math.floor((event.id - 1) / PAGE));
      const at = (event.id - 1) % PAGE;
      if (page && at <= page.length) page[at] = event;
      return event;
    }

    function hear(said) {
      if (said.error) return failed(Object.assign(new Error(said.message), { code: said.error }));
      const isNew = said.events !== thread.count || said.last !== thread.last || said.is_open !== thread.isOpen;
      if (said.events !== undefined) tell(said);
      if (!said.changed) return isNew ? void thread.load().catch(failed) : undefined;
      if (isReading || loading) heard.push(said);
      const events = said.changed.map(put);
      if (thread.all.events.size > had + NEW_ONES) void thread.load().catch(failed);
      return changed({ events });
    }

    const thread = {
      take,
      title: "",
      root: "",
      disk: null,
      /** It is a branch of another chat, and nothing goes on from it. */
      isBranch: false,
      summary: null,
      clock: Time.clockOf([]),
      /** All of the chat, roughly when it is long. */
      all: null,
      /** The part that is looked at, one by one. */
      sheet: null,
      lanes: [],
      count: 0,
      failures: 0,
      last: 0,
      isOpen: false,
      isBehind: false,
      ask: read,

      /** The time, as long as something runs. Afterwards it stands still. */
      get now() {
        return thread.isOpen ? Math.max(thread.last, Date.now() * 1000 + ahead) : thread.last;
      },
      /** How many events of the list are in memory. */
      get kept() {
        return [...pages.values()].reduce((sum, page) => sum + page.length, 0);
      },

      /** Reads the chat from the beginning. A second wish while that goes on is the same one. */
      load() {
        loading ??= readAll().finally(() => { loading = null; done(); });
        return loading;
      },

      /** Makes sure that all there is to see in this view is there, or will be soon. */
      need(view) {
        if (!thread.all) return;
        const [first, last] = [thread.clock.time(view.from), thread.clock.time(view.until)];
        if (thread.sheet?.isEnough(first, last)) return;
        wanted = view;
        if (!isReading) void readView();
      },

      /** The best that is there for this view already. */
      best(view) {
        const { sheet, all, clock } = thread;
        return sheet && sheet.from <= clock.time(view.from) && sheet.until >= clock.time(view.until) ? sheet : all;
      },

      /** An event that is in memory. */
      known(id) {
        return pages.get(Math.floor((id - 1) / PAGE))?.[(id - 1) % PAGE] ?? thread.sheet?.has(id) ?? thread.all?.has(id);
      },
      async event(id) {
        if (id < 1 || id > thread.count) return null;
        return thread.known(id) ?? (await readPage(Math.floor((id - 1) / PAGE)))[(id - 1) % PAGE] ?? null;
      },

      /** Hears what is new until `close()`. */
      async follow({ waits } = {}) {
        line?.abort();
        line = new AbortController();
        await follow(`${placeOf(take)}/live`, hear, line.signal, waits);
      },
      close() {
        line?.abort();
        line = null;
      },
    };
    return thread;
  }

  globalThis.RecodeDebuggerData = { threadOf, ask, call, follow, placeOf, PAGE };
})();
