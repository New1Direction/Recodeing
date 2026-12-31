// Plays the story on a dashboard of its own, round after round, and reads the memory after each of them.
import { execFileSync } from 'node:child_process';
import { Story } from './goal.mjs';
import { startModel } from './model.mjs';
import { Person } from './person.mjs';
import { createScript } from './script.mjs';
import { freshFolder, processesBelow, startDashboard } from './setup.mjs';

/** How much memory the page and the programs hold. */
async function memory(chrome, tab, dashboard) {
  await tab.send('HeapProfiler.collectGarbage');
  const { metrics } = await tab.send('Performance.getMetrics');
  const of = (name) => metrics.find((one) => one.name === name)?.value ?? 0;
  const { processInfo } = await chrome.wire.send('SystemInfo.getProcessInfo');
  const pids = processInfo.filter((one) => one.type === 'renderer').map((one) => one.id);
  const kilobytes = (list) => {
    if (list.length === 0) return 0;
    const said = execFileSync('ps', ['-o', 'rss=', '-p', list.join(',')], { encoding: 'utf8' });
    return said.trim().split('\n').reduce((sum, one) => sum + Number(one), 0);
  };
  const agents = processesBelow(dashboard.pid);
  return {
    at: Date.now(), heap: of('JSHeapUsedSize'), nodes: of('Nodes'), busy: of('TaskDuration'),
    renderer: kilobytes(pids) * 1024, dashboard: kilobytes([dashboard.pid]) * 1024,
    agents: agents.reduce((sum, one) => sum + one.rss * 1024, 0), running: agents.length,
  };
}

/**
 * Plays the story `rounds` times, or for as many `minutes`. With `alone` there is no second chat. `before` gets the page ready,
 * and `say` hears how each round went. What held is in `notes`. Gives the story and the memory after each round.
 */
export async function playStory({ chrome, recode, work, notes, rounds, minutes = null, alone = false, before = null, say = () => {} }) {
  let script;
  const model = await startModel((one) => script(one));
  const dashboard = await startDashboard({ recode, folder: freshFolder(work), model });
  script = createScript({ project: dashboard.project });
  const readings = [];
  let story;
  try {
    const person = await Person.at(chrome, dashboard.url);
    await before?.(person);
    story = new Story({ person, model, notes, alone });
    const begun = Date.now();
    const goesOn = (round) => (minutes ? Date.now() - begun < minutes * 60_000 : round <= rounds);
    for (let round = 1; goesOn(round); round += 1) {
      await story.play(round);
      readings.push(await memory(chrome, person.tab, dashboard));
      const now = readings[readings.length - 1];
      const mine = notes.checks.filter((one) => one.part === `round ${round}`);
      say(`round ${round}: ${mine.filter((one) => one.ok).length} of ${mine.length} held; page ${(now.heap / 1048576).toFixed(1)} MB, ${now.running} programs`);
    }
    notes.part = 'the end of the story';
    await story.step('the page has no errors', () => (person.tab.problems.length === 0 ? { ok: true } : { ok: false, why: person.tab.problems[0] }));
    await story.step('no request had a broken history', () => (model.refused.length === 0 ? { ok: true } : { ok: false, why: model.refused[0] }));
    await person.tab.close();
  } finally {
    const { left, late, ms } = await dashboard.stop();
    await notes.step('Ctrl-C ends every program', () => (left.length === 0 && !late ? { ok: true, ms } : { ok: false, why: `${left.length} programs were left` }));
    await model.stop();
  }
  return { story, readings };
}
