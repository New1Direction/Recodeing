// What a person waits for in the debugger's page, in a chat of any length: opening it, choosing steps, moving about, dragging and
// playing. Every step that is on the screen in the end is checked with what the server says about that place.
import { sleep } from '../two-chats/chrome.mjs';
import { dice } from './figures.mjs';
import { Look } from './look.mjs';
import { NAVIGATION } from './server.mjs';

const WRONG = encodeURIComponent(JSON.stringify({ states: ['failed', 'unknown'] }));
/** A frame of a screen that draws 60 of them a second, in milliseconds. */
const FRAME = 1000 / 60;

/** Uses the debugger on the chat `take`, `rounds` times each way, and notes how long each took. */
export async function useThePage({ figures, stage, tab, take, size, rounds, part = 'Long chats: what a person waits for' }) {
  const roll = dice(7);
  const all = new Map();
  const put = (what, one, most = NAVIGATION) => {
    const list = all.get(what) ?? { samples: [], most };
    all.set(what, list);
    list.samples.push(one.ok ? one.ms : Infinity);
    figures.check(part, `${what}: the right thing is there`, one.ok, `${size}: ${one.why}`);
  };
  const look = await Look.at(stage, tab);
  await look.chat(take);
  await sleep(500);
  const without = await look.memory();
  await look.open();
  const { summary } = await look.ask('');
  const count = summary.events;
  const at = (id) => look.ask(`/events/${id}`).then((said) => said.event);

  // ---- opening it ----
  await look.close();
  for (let nth = 0; nth < Math.ceil(rounds / 2); nth += 1) {
    put('Opening the debugger again, with ⌘J', await look.open());
    await look.close();
  }
  for (let nth = 0; nth < Math.ceil(rounds / 10); nth += 1) {
    await tab.reload();
    await stage.isReady(tab);
    await look.chat(take);
    // Its files are loaded with this one.
    put('Opening it for the first time on a page', await look.open(), null);
  }

  // ---- choosing a step ----
  for (let nth = 0; nth < rounds; nth += 1) {
    const rows = await look.rows();
    const row = rows[Math.floor(roll() * rows.length)];
    const { start } = await at(row.step);
    put('A press on a step in the list', await look.see('pointerdown', { step: row.step, start }, () => tab.clickAt(row)));
  }
  let picked = await look.picked();
  await look.focus();
  /** Presses a key that goes to the step `to`. */
  const goTo = async (what, key, to, modifiers) => {
    const { start } = await at(to);
    put(what, await look.see('keydown', { step: to, start }, () => look.key(key, modifiers)));
    picked = to;
  };
  for (let nth = 0; nth < rounds; nth += 1) {
    const back = picked === count || (nth % 3 === 2 && picked > 1);
    await goTo('The step before or after, with an arrow key', back ? 'ArrowLeft' : 'ArrowRight', picked + (back ? -1 : 1));
  }

  // ---- moving about ----
  const axis = await look.place('.dbg-axis');
  for (let nth = 0; nth < rounds; nth += 1) {
    const x = axis[0] + 4 + roll() * (axis[2] - 8);
    const seen = await look.see('pointerdown', { step: 0 }, () => tab.clickAt({ x, y: axis[1] + axis[3] / 2 }));
    put('A press on the time', seen.ok ? await isWhatWasThere(look, summary, seen) : seen);
  }
  // From here on it goes from failure to failure, with one back after every third.
  await tab.clickAt({ x: axis[0] + axis[2] * 0.3, y: axis[1] + axis[3] / 2 });
  await sleep(400);
  await look.focus();
  picked = await look.picked();
  for (let nth = 0; nth < rounds; nth += 1) {
    const isBack = nth % 4 === 3;
    const next = await failureFrom(look, picked, isBack) ?? await failureFrom(look, picked, !isBack);
    if (!next) throw new Error('nothing went wrong in this chat, so there is nothing to go to');
    await goTo('The next failure, or the one before, with a key', next > picked ? ']' : '[', next);
  }
  for (const key of [...Array(rounds).keys()].map((nth) => ['+', '+', '-', '+', '0'][nth % 5])) {
    put('Zooming in, out and back, with a key', await look.see('keydown', null, () => look.key(key)));
  }
  const list = await look.place('.dbg-rows');
  for (let nth = 0; nth < rounds; nth += 1) {
    const share = roll();
    put('Another place in the list', await look.see('scroll', { rows: true }, () => tab.run((part_) => {
      const box = document.querySelector('#debugger .dbg-rows');
      box.scrollTop = Math.round(part_ * (box.scrollHeight - box.clientHeight));
    }, share)));
  }

  // ---- the other tabs ----
  await look.focus();
  const filter = encodeURIComponent(JSON.stringify({ kinds: ['request'] }));
  const { events: requests } = await look.ask(`/events?limit=500&filter=${filter}`);
  // One that the agent of the chat sent, and that was answered: its reply is in the chat.
  await tab.run((id) => toggleDebugger(id), requests.findLast((one) => one.by === 0 && one.of).of);
  await sleep(400);
  const click = (name) => look.place(`[data-tab="${name}"]`).then(([x, y, wide, high]) => tab.clickAt({ x: x + wide / 2, y: y + high / 2 }));
  for (let nth = 0; nth < Math.ceil(rounds / 5); nth += 1) {
    for (const [name, title, panel] of [['context', 'What a request was given', 'What the model was given'], ['problems', 'What went wrong', 'problem'], ['profile', 'Where time and money went', 'Time it worked'], ['step', null, '']]) {
      const seen = await look.see('pointerdown', { panel }, () => click(name));
      // The sums and the problems are about the whole chat, however long it is.
      if (title) put(`The tab "${title}"`, seen, name === 'context' ? NAVIGATION : null);
    }
  }
  for (const [what, { samples, most }] of all) figures.times({ part, what, size, samples, most });

  // ---- how smooth it is ----
  const film = (what, { frames, slow }) => {
    // The first frames are those of the press.
    const seen = frames.slice(2);
    figures.times({ part, what: `${what}: from frame to frame`, size, samples: seen.map((one) => one.gap), most: FRAME * 1.1 });
    figures.times({ part, what: `${what}: the page's own work for a frame`, size, samples: seen.map((one) => one.work), most: FRAME });
    figures.check(part, `${what}: nothing holds the page for longer than 50 ms`, slow.length === 0, `${size}: ${slow.map((one) => `${Math.round(one)} ms`).join(', ')}`);
  };
  await look.focus();
  await look.key('0');
  await sleep(300);
  film('Nothing at all', await look.watch(2000));
  film('Dragging the playhead', await look.film('.dbg-axis', 3000));
  await look.focus();
  for (const key of '+++') await look.key(key);
  await sleep(300);
  film('Dragging the timeline', await look.film('.dbg-field', 3000));
  film('Zooming with the wheel', await look.film('.dbg-field', 3000, { wheel: Object.assign((now) => (Math.floor(now / 500) % 2 ? 40 : -40), { modifiers: 2 }) }));
  film('Turning the wheel over the list', await look.film('.dbg-rows', 3000, { wheel: (now) => (Math.floor(now / 1500) % 2 ? -160 : 160) }));
  for (let nth = 0; nth < 4; nth += 1) await tab.run(() => document.querySelector('#debugger .dbg-speed').click());
  await sleep(100);
  figures.note(part, `Played at ${await tab.run(() => document.querySelector('#debugger .dbg-speed').textContent)}.`);
  await look.focus();
  await look.key('0');
  await tab.clickAt({ x: axis[0] + 4, y: axis[1] + axis[3] / 2 });
  await look.focus();
  await look.key(' ');
  film('Playing', await look.watch(3000));
  await look.key(' ');
  await sleep(300);
  const now = await isWhatWasThere(look, summary, { ok: true, step: await look.picked() });
  figures.check(part, 'Playing: the step at hand is the one that went on there', now.ok, `${size}: ${now.why}`);
  await tab.run(() => document.querySelector('#debugger .dbg-speed').click());
  const after = await look.memory();
  const value = (what, number, more) => figures.value({ part, what, size, value: number, ...more });
  value("The page's memory with the chat alone", without.heap, { unit: 'bytes' });
  value('The same with the debugger, after all that', after.heap, { unit: 'bytes' });
  value('Rows of the list that exist', await tab.run(() => document.querySelectorAll('#debugger .dbg-step').length), { most: 60 });
  await look.close();
  value('The same when it is closed again', (await look.memory()).heap, { unit: 'bytes' });
  await sleep(200);
  return look;
}

/** The failure that a key has to lead to from the step `from`, by the rule in the guide: what a command says again of the call that
 *  ran it, and a turn of what failed in it, is passed over. */
async function failureFrom(look, from, isBack) {
  for (let id = from; ;) {
    const found = await look.ask(`/jump?from=${id}&to=${isBack ? 'previous' : 'next'}&filter=${WRONG}`);
    if (!found?.id) return null;
    const isWrong = (step) => ['failed', 'unknown'].includes(step?.state);
    const call = found.kind === 'command' && found.parent ? (await look.ask(`/events/${found.parent}`)).event : null;
    const inside = found.kind === 'turn' ? await look.ask(`/jump?from=${found.id}&to=next&filter=${WRONG}`) : null;
    if (!isWrong(call) && inside?.turn !== found.id) return found.id;
    id = found.id;
  }
}

/** Whether the step at hand is what the server says was going on where the playhead is. The page says that place in thousandths of a
 *  second, so it can be a little before or after it, and in a pause, which has little room, that is much more time. */
async function isWhatWasThere(look, summary, seen) {
  const times = await look.tab.run((busy) => {
    const place = Number(document.querySelector('#debugger .dbg-axis').getAttribute('aria-valuenow')) * 1000;
    const clock = window.RecodeDebuggerTime.clockOf(busy);
    return [-1000, 1000].map((by) => Math.round(clock.time(Math.max(0, place + by))));
  }, summary.busy);
  for (const [at, time] of times.entries()) times[at] = (await look.ask(`/jump?time=${time}&to=here`))?.id ?? 0;
  const [from, until] = times;
  return seen.step >= from && seen.step <= until ? seen : { ok: false, why: `step ${seen.step} is at hand, and the server says ${from === until ? from : `${from} to ${until}`}` };
}
