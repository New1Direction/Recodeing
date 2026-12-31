// Going back to a step and forking, in projects with 1,000 and with 10,000 files. The model answers at once, so what is timed is
// Recodeing. What comes out is checked from outside, with plain copies, `diff`, Git and the project's own tests.
import fs from 'node:fs';
import path from 'node:path';
import { sleep, startChrome } from '../two-chats/chrome.mjs';
import { freshFolder, processesBelow } from '../two-chats/setup.mjs';
import { Kept, copyOf, differences, freeAt, passes, sizeOf, standOf } from './outside.mjs';
import { DISCOUNT, discount } from './shop.mjs';
import { Stage } from './stage.mjs';
import { createStory } from './story.mjs';
import { WAYS } from './ways.mjs';

const AT_ONCE = { size: 4000, gap: 0 };
/** What the agent of the story made of the coupons, one change after the other. */
const STATES = ['round', 'floor', 'ceil'];
/** What each branch may spend beside what is held back for its next request, in millionths of a dollar. */
const SHARE = 100_000;

const filterOf = (one) => encodeURIComponent(JSON.stringify(one));

/** The steps of a chat that fit `filter`. */
export async function stepsOf(stage, take, filter) {
  return (await stage.get(`/api/debugger/threads/${take}/events?limit=500&filter=${filterOf(filter)}`)).events;
}

/** The requests of the chat's own agent, each with how many changes had been made before it, by what the model asked for. */
export async function decisionsOf(stage, take) {
  const changes = await stepsOf(stage, take, { names: ['patch'] });
  const requests = await stepsOf(stage, take, { kinds: ['request'], by: [0] });
  return requests.map(({ id }) => ({ id, changes: changes.filter((one) => one.id < id).length, isLast: changes.some((one) => one.parent === id) }));
}

/** Goes back to one step after the other and undoes it, `rounds` times. Every time all files have to be right. */
async function backAndForth({ figures, stage, take, size, rounds, folder }) {
  const part = 'Going back in a project';
  const at = `/api/debugger/threads/${take}`;
  const before = copyOf(stage.project, path.join(folder, 'before'));
  const wanted = copyOf(stage.project, path.join(folder, 'wanted'));
  const stand = standOf(stage.project);
  const samples = { look: [], back: [], undo: [] };
  const put = (list, { code, ms, said }, what) => {
    list.push(code === 200 ? ms : Infinity);
    if (code !== 200) figures.check(part, `${what} is answered`, false, `${size}: ${code} ${JSON.stringify(said).slice(0, 200)}`);
    return code === 200 ? said : null;
  };
  // Where nothing had been changed since, there is nothing to go back from.
  const moments = (await decisionsOf(stage, take)).filter((one) => one.changes < STATES.length - 1);
  for (let nth = 0; nth < rounds; nth += 1) {
    const { id, changes } = moments[nth % moments.length];
    put(samples.look, await stage.call(`${at}/moment/${id}`), 'What going back would change');
    const gone = put(samples.back, await stage.call(`${at}/moment/${id}/restore`, { method: 'POST', body: { paths: null, anyway: null } }), 'Going back');
    fs.writeFileSync(path.join(wanted, DISCOUNT), discount(STATES[changes]));
    const wrong = differences(stage.project, wanted);
    figures.check(part, 'after going back every file is as it was at that step', wrong.length === 0, `${size}, step ${id}: ${wrong[0]}`);
    if (!gone?.checkpoint) continue;
    put(samples.undo, await stage.call('/api/changes/rewind', { method: 'POST', body: { checkpoint_id: gone.checkpoint.id } }), 'The undo');
    const left = differences(stage.project, before);
    figures.check(part, 'after the undo every file is as it was before', left.length === 0, `${size}, step ${id}: ${left[0]}`);
  }
  const saved = [];
  const note = path.join(stage.project, 'notes.txt');
  for (let nth = 0; nth < rounds; nth += 1) {
    fs.writeFileSync(note, `Note ${nth}\n`);
    put(saved, await stage.call('/api/changes/checkpoint', { method: 'POST', body: { label: `Note ${nth}` } }), 'Saving a checkpoint');
  }
  fs.rmSync(note);
  figures.check(part, "the project's own repository is as it was", standOf(stage.project) === stand, size);
  figures.times({ part, what: 'What going back to a step would change', size, samples: samples.look });
  figures.times({ part, what: 'Going back to a step', size, samples: samples.back });
  figures.times({ part, what: 'Undoing that', size, samples: samples.undo });
  figures.times({ part, what: 'Saving a checkpoint after a change', size, samples: saved });
  figures.value({ part, what: 'The project on the disk', size, unit: 'bytes', value: sizeOf(stage.project) });
  figures.value({ part, what: `All checkpoints after ${samples.back.length + samples.undo.length + rounds} more of them`, size, unit: 'bytes', value: sizeOf(path.join(stage.data, 'checkpoints')) });
}

/** Looks at the programs below the dashboard again and again, until `stop()` gives the most of each that there was at once. */
function watchPrograms(pid) {
  const most = { agents: 0, programs: 0, memory: 0 };
  let isOver = false;
  const look = async () => {
    for (; !isOver; await sleep(60)) {
      const all = processesBelow(pid);
      most.agents = Math.max(most.agents, all.filter((one) => /recode\S* .*--resume /.test(one.command) && !/^\/bin\/sh/.test(one.command)).length);
      most.programs = Math.max(most.programs, all.length);
      most.memory = Math.max(most.memory, all.reduce((sum, one) => sum + one.rss, 0) * 1024);
    }
  };
  const looking = look();
  return { stop: async () => { isOver = true; await looking; return most; } };
}

/** What is wrong with a branch, by what was kept of it and nothing that Recodeing says: it has to be what its way leads to, with its own
 *  name in the code and no other's, and its check has to say what the tests say here. */
function wrongWith({ kept, group, branch, to }) {
  const [name, , , ends] = WAYS[branch.n - 1];
  const changed = kept.changed(group.id, branch.n);
  kept.takeOut(group.id, branch.n, to, 'package.json', ':(glob)src/*.mjs', 'test');
  const code = changed.filter((file) => fs.existsSync(path.join(to, file))).map((file) => fs.readFileSync(path.join(to, file), 'utf8')).join('\n');
  const others = WAYS.filter(([other]) => other !== name && code.includes(`// ${other}\n`));
  if (others.length) return `it has the work of "${others[0][0]}"`;
  if (changed.length && !code.includes(name)) return 'what it changed does not have its name';
  if (JSON.stringify(changed.toSorted()) !== JSON.stringify((branch.files?.paths ?? []).toSorted())) return `it changed ${changed}, and is said to have changed ${branch.files?.paths}`;
  const isRight = passes(to);
  if (isRight !== ends) return `its tests ${isRight ? 'pass' : 'fail'} here, and should not`;
  return (branch.verdict?.state === 'passed') === ends ? null : `its check says ${branch.verdict?.state ?? 'nothing'}`;
}

/** Forks the chat from before its first change into `count` branches, waits for all of them, and looks at what they made. */
async function forks({ figures, stage, take, size, count, folder, isFirst }) {
  const part = 'Forks';
  const what = `${size}, ${count === 1 ? '1 branch' : `${count} branches`}`;
  const at = `/api/debugger/threads/${take}`;
  const event = (await decisionsOf(stage, take)).find((one) => one.isLast).id;
  const before = copyOf(stage.project, path.join(folder, 'before'));
  const plan = await stage.call(`${at}/fork/${event}`);
  figures.times({ part, what: 'Until it is known what a fork begins with', size: what, samples: [plan.code === 200 ? plan.ms : Infinity] });
  const { at_once: most, room_micro_usd: room, least_micro_usd: least } = plan.said;
  const ceiling = Math.max(least, SHARE) * count + room * Math.min(most, count);
  const branches = WAYS.slice(0, count).map(([name, instruction]) => ({ name, instruction }));
  const free = freeAt(stage.data);
  const asked = stage.model.requests.length;
  const begun = Date.now();
  const watch = watchPrograms(stage.dashboard.pid);
  const { code, said } = await stage.call(`${at}/branches`, { method: 'POST', body: { event, files: 'then', branches, ceiling_micro_usd: ceiling, check: 'npm test', is_agreed: true } });
  if (code !== 201) throw new Error(`the fork was refused: ${code} ${JSON.stringify(said)}`);
  let group = said;
  let least_free = free;
  for (const end = Date.now() + 600_000; ['preparing', 'working'].includes(group.state); await sleep(100)) {
    if (Date.now() > end) throw new Error(`the branches did not end: ${group.branches.map((one) => one.state)}`);
    group = (await stage.get(`${at}/branches`)).groups.find((one) => one.id === said.id);
    least_free = Math.min(least_free, freeAt(stage.data));
  }
  const ended = Date.now();
  const top = await watch.stop();
  figures.times({ part, what: 'Until the first branch works', size: what, samples: [Math.min(...group.branches.map((one) => one.started_ms)) - begun] });
  figures.times({ part, what: 'Until the last branch has been checked', size: what, samples: [ended - begun] });
  figures.value({ part, what: 'Agents at once, at most', size: what, value: top.agents, unit: '', most });
  figures.value({ part, what: 'Programs at once, at most', size: what, value: top.programs, unit: '' });
  figures.value({ part, what: 'The memory of all of them together, at most', size: what, value: top.memory, unit: 'bytes' });
  figures.value({ part, what: 'Room on the disk that was taken meanwhile, at most', size: what, value: Math.max(0, free - least_free), unit: 'bytes' });

  const kept = new Kept(stage.data);
  let passed = 0;
  for (const branch of group.branches) {
    const why = wrongWith({ kept, group, branch, to: path.join(folder, `${count}-${isFirst}-${branch.n}`) });
    figures.check(part, 'each branch has its own work and no other, and its check says what the tests say', !why, `${what}, "${branch.name}": ${why}`);
    passed += branch.verdict?.state === 'passed' ? 1 : 0;
  }
  const expected = WAYS.slice(0, count).filter(([, , , ends]) => ends).length;
  figures.check(part, 'as many pass as should', passed === expected, `${what}: ${passed} and not ${expected}`);
  figures.check(part, 'no more was spent than was agreed to', group.spent_micro_usd <= ceiling, `${what}: ${group.spent_micro_usd} of ${ceiling}`);
  figures.check(part, 'the project is as it was', differences(stage.project, before).length === 0, what);
  fs.rmSync(before, { recursive: true });
  const { length } = processesBelow(stage.dashboard.pid).filter((one) => one.command.includes('--resume '));
  figures.check(part, 'no agent is left', length === 0, `${what}: ${length}`);
  const more = stage.model.requests.length;
  await sleep(500);
  figures.check(part, 'nothing asks the model any more', stage.model.requests.length === more && more > asked, what);
  const gone = await stage.call(`/api/debugger/branches/${group.id}`, { method: 'DELETE' });
  figures.check(part, 'a group can be deleted', gone.code === 200 && kept.git('for-each-ref', `refs/branches/${group.id}`) === '', `${what}: ${gone.code}`);
  return { ms: ended - begun, passed, top };
}

export async function repo({ figures, recode, work, out, say, isQuick }) {
  for (const files of isQuick ? [1_000] : [1_000, 10_000]) {
    const size = `${files.toLocaleString('en-US')} files`;
    const chrome = await startChrome({ folder: out });
    let stage;
    try {
      stage = await Stage.set({ recode, folder: path.join(work, 'repo'), files: files - 7, script: createStory({ pace: AT_ONCE, slow: AT_ONCE, inBranches: AT_ONCE }) });
      const folder = freshFolder(path.join(work, 'outside'));
      const tab = await chrome.open(stage.dashboard.url);
      await stage.isReady(tab);
      const take = await stage.playAll(tab);
      await tab.close();
      const counts = isQuick ? [1, 5] : [1, 5, 10, 30];
      for (let nth = 0; nth < (isQuick ? 1 : 3); nth += 1) {
        for (const count of counts) {
          const { ms, passed, top } = await forks({ figures, stage, take, size, count, folder, isFirst: nth });
          say(`  ${size}, ${count} branches: ${(ms / 1000).toFixed(1)} s, ${passed} passed, ${top.agents} agents at once`);
        }
      }
      await backAndForth({ figures, stage, take, size, rounds: isQuick ? 6 : 50, folder });
      say(`  ${size}: went back and forth`);
    } finally {
      await stage?.stop();
      await chrome.stop();
    }
  }
}
