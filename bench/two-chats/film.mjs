#!/usr/bin/env node
// Films the story in real time: what the page showed, when it showed it, with a pointer and a line that says what the
// person does. Filming costs time, so the times of a filmed round do not count.
//
//   node bench/two-chats/film.mjs --recode PATH --to FILE.mp4 [--rounds N]
//
// Needs ffmpeg.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { sleep, startChrome } from './chrome.mjs';
import { Story } from './goal.mjs';
import { clock, startModel } from './model.mjs';
import { Notes } from './notes.mjs';
import { Person } from './person.mjs';
import { createScript } from './script.mjs';
import { freshFolder, startDashboard } from './setup.mjs';

const { values: asked } = parseArgs({
  options: { recode: { type: 'string' }, to: { type: 'string' }, rounds: { type: 'string', default: '1' }, work: { type: 'string' } },
});
if (!asked.recode || !asked.to) {
  process.stderr.write('Usage: node bench/two-chats/film.mjs --recode PATH --to FILE.mp4 [--rounds N] [--work DIR]\n');
  process.exit(2);
}
const recode = path.resolve(asked.recode);
const work = path.resolve(asked.work ?? path.join(fs.realpathSync('/tmp'), 'recode-two-chats'));
const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'recode-two-chats-film-'));
const [WIDTH, HEIGHT, STRIP] = [1440, 900, 60];

/** Draws the pointer of the scripted mouse, which Chrome does not show. It is outside of the page's own elements. */
const pointer = () => {
  const draw = () => {
    const name = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(name, 'svg');
    const arrow = document.createElementNS(name, 'path');
    arrow.setAttribute('d', 'M1 1 L1 17 L5.5 13 L8.5 20 L11.5 18.7 L8.6 12 L14.5 12 Z');
    arrow.setAttribute('fill', '#fff');
    arrow.setAttribute('stroke', '#000');
    svg.append(arrow);
    Object.assign(svg.style, { position: 'fixed', left: '0', top: '0', width: '20px', height: '24px', zIndex: '2147483647', pointerEvents: 'none', overflow: 'visible' });
    document.documentElement.append(svg);
    addEventListener('mousemove', (event) => { svg.style.transform = `translate(${event.clientX}px, ${event.clientY}px)`; }, true);
    addEventListener('mousedown', () => arrow.setAttribute('fill', '#ffd45e'), true);
    addEventListener('mouseup', () => setTimeout(() => arrow.setAttribute('fill', '#fff'), 120), true);
  };
  if (document.readyState === 'loading') addEventListener('DOMContentLoaded', draw);
  else draw();
};

/** One picture for each second and each new sentence: what the person does, and how long the film has run. */
async function strips(chrome, said, from, to) {
  const tab = await chrome.open('about:blank');
  await tab.run((height) => {
    Object.assign(document.body.style, {
      margin: '0', height: `${height}px`, background: '#0b0d12', color: '#e8ebf2', display: 'flex', alignItems: 'center',
      justifyContent: 'space-between', padding: '0 24px', boxSizing: 'border-box', font: '600 21px -apple-system, "Segoe UI", sans-serif',
    });
    document.body.append(document.createElement('span'), document.createElement('span'));
    document.body.lastChild.style.fontVariantNumeric = 'tabular-nums';
  }, STRIP);
  const changes = [...new Set([from, ...said.map((one) => one.at)])];
  for (let at = from; at < to; at += 1000) changes.push(at);
  changes.sort((a, b) => a - b);
  const pictures = [];
  for (const [at, start] of changes.entries()) {
    const text = said.findLast((one) => one.at <= start)?.text ?? '';
    const seconds = Math.floor((start - from) / 1000 + 0.001);
    await tab.run((words, time) => {
      document.body.firstChild.textContent = words;
      document.body.lastChild.textContent = time;
    }, text, `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`);
    const { data } = await tab.send('Page.captureScreenshot', { format: 'png', clip: { x: 0, y: 0, width: WIDTH, height: STRIP, scale: 1 } });
    const file = path.join(folder, `strip-${String(at).padStart(4, '0')}.png`);
    fs.writeFileSync(file, Buffer.from(data, 'base64'));
    pictures.push({ file, at: start });
  }
  await tab.close();
  return pictures;
}

/** The list that ffmpeg reads: each picture stays until the next one came. */
function playlist(name, pictures, to) {
  const lines = ['ffconcat version 1.0'];
  for (const [at, one] of pictures.entries()) {
    const until = pictures[at + 1]?.at ?? to;
    lines.push(`file '${path.basename(one.file)}'`, `duration ${Math.max(0.001, (until - one.at) / 1000).toFixed(4)}`);
  }
  lines.push(`file '${path.basename(pictures.at(-1).file)}'`);
  const file = path.join(folder, name);
  fs.writeFileSync(file, `${lines.join('\n')}\n`);
  return file;
}

let script;
const model = await startModel((one) => script(one));
const dashboard = await startDashboard({ recode, folder: freshFolder(work), model });
script = createScript({ project: dashboard.project });
const chrome = await startChrome({ folder, width: WIDTH, height: HEIGHT });
const notes = new Notes({ tell: (text) => process.stdout.write(`${text}\n`) });
try {
  const person = await Person.at(chrome, dashboard.url);
  const { tab } = person;
  await tab.run(pointer);
  tab.pointer = { x: WIDTH / 2, y: HEIGHT / 2 };
  const said = [];
  const story = new Story({ person, model, notes, tell: (text) => said.push({ at: clock(), text }) });
  await tab.send('Page.startScreencast', { format: 'jpeg', quality: 92, maxWidth: WIDTH, maxHeight: HEIGHT, everyNthFrame: 1 });
  const from = clock();
  for (let round = 1; round <= Number(asked.rounds); round += 1) await story.play(round);
  await sleep(800);
  const to = clock();
  await tab.send('Page.stopScreencast');
  const frames = tab.frames.map(({ at, data }, number) => {
    const file = path.join(folder, `page-${String(number).padStart(5, '0')}.jpg`);
    fs.writeFileSync(file, Buffer.from(data, 'base64'));
    return { file, at: at * 1000 };
  });
  // The first picture was there when the film began.
  frames[0].at = from;
  const captions = await strips(chrome, said, from, to);
  await tab.close();
  execFileSync('ffmpeg', [
    '-y', '-loglevel', 'error',
    '-f', 'concat', '-safe', '0', '-i', playlist('page.txt', frames, to),
    '-f', 'concat', '-safe', '0', '-i', playlist('strip.txt', captions, to),
    '-filter_complex', `[0:v]fps=60,scale=${WIDTH}:${HEIGHT},setsar=1[page];[1:v]fps=60,scale=${WIDTH}:${STRIP},setsar=1[strip];[strip][page]vstack=shortest=1,format=yuv420p[film]`,
    '-map', '[film]', '-c:v', 'libx264', '-preset', 'medium', '-crf', '20', '-movflags', '+faststart', path.resolve(asked.to),
  ], { stdio: ['ignore', 'inherit', 'inherit'] });
  const held = notes.checks.filter((one) => one.ok).length;
  process.stdout.write(`${((to - from) / 1000).toFixed(1)} seconds, ${frames.length} pictures of the page, ${held} of ${notes.checks.length} checks held: ${path.resolve(asked.to)}\n`);
} finally {
  await chrome.stop();
  await dashboard.stop();
  await model.stop();
  fs.rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
}
