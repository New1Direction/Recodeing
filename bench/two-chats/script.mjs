// What the people and the models say in the two chats, and the project that they talk about.
import fs from 'node:fs';
import path from 'node:path';

export const LIMITER = 'src/rate-limit.mjs';
const SERVER = 'src/server.mjs';

/** The limiter as it is at the start. */
export const FIXED_WINDOW = `// Lets each visitor through a number of times per window.
export function createLimiter({ limit, windowMs }) {
  const seen = new Map();
  return {
    allow(visitor, now = Date.now()) {
      const entry = seen.get(visitor);
      if (!entry || now - entry.start >= windowMs) {
        seen.set(visitor, { start: now, count: 1 });
        return true;
      }
      entry.count += 1;
      return entry.count <= limit;
    },
    size() {
      return seen.size;
    },
  };
}
`;

/** The limiter after `turn` changes. Every turn differs, so there is always something to change. */
function slidingWindow(turn) {
  const list = turn % 2 === 0 ? 'times' : 'stamps';
  return `// Lets each visitor through a number of times in any window, not only in fixed ones. Version ${turn}.
export function createLimiter({ limit, windowMs, maxVisitors = ${10_000 + turn} }) {
  if (!Number.isInteger(limit) || limit < 1) throw new RangeError('limit must be a whole number above 0');
  if (!(windowMs > 0)) throw new RangeError('windowMs must be above 0');
  const seen = new Map();

  function dropOldest() {
    const oldest = seen.keys().next().value;
    if (oldest !== undefined) seen.delete(oldest);
  }

  return {
    allow(visitor, now = Date.now()) {
      const ${list} = (seen.get(visitor) ?? []).filter((at) => now - at < windowMs);
      if (${list}.length >= limit) {
        seen.set(visitor, ${list});
        return false;
      }
      ${list}.push(now);
      seen.delete(visitor);
      seen.set(visitor, ${list});
      if (seen.size > maxVisitors) dropOldest();
      return true;
    },
    retryAfter(visitor, now = Date.now()) {
      const [first] = seen.get(visitor) ?? [];
      return first === undefined ? 0 : Math.max(0, windowMs - (now - first));
    },
    size() {
      return seen.size;
    },
  };
}
`;
}

const FILES = {
  'package.json': '{\n  "name": "ticket-desk",\n  "type": "module",\n  "scripts": { "test": "node --test" }\n}\n',
  'README.md': '# Ticket desk\n\nA small web server that takes support tickets.\n',
  'AGENTS.md': '# Rules\n\nUse plain names. Run `npm test` after a change.\n',
  'src/AGENTS.md': '# The server\n\nNo packages: only what Node has.\n',
  [LIMITER]: FIXED_WINDOW,
  [SERVER]: `import http from 'node:http';
import { createLimiter } from './rate-limit.mjs';

const limiter = createLimiter({ limit: 20, windowMs: 60_000 });

export const server = http.createServer((request, response) => {
  const visitor = request.socket.remoteAddress;
  if (!limiter.allow(visitor)) {
    response.writeHead(429, { 'content-type': 'text/plain' });
    response.end('Too many requests\\n');
    return;
  }
  response.end('ok\\n');
});
`,
  'test/rate-limit.test.mjs': `import assert from 'node:assert/strict';
import test from 'node:test';
import { createLimiter } from '../src/rate-limit.mjs';

test('lets the first visits through', () => {
  const limiter = createLimiter({ limit: 2, windowMs: 1000 });
  assert.equal(limiter.allow('a', 0), true);
  assert.equal(limiter.allow('a', 1), true);
  assert.equal(limiter.allow('a', 2), false);
});
`,
};

export function writeProject(folder) {
  for (const [name, text] of Object.entries(FILES)) {
    const file = path.join(folder, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
  }
  for (let at = 1; at <= 40; at += 1) {
    const file = path.join(folder, `src/pages/page-${String(at).padStart(2, '0')}.mjs`);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, `export const title = 'Page ${at}';\nexport const render = () => \`<h1>\${title}</h1>\`;\n`);
  }
}

// What the person types. The number keeps the messages of a long run apart.
const ticket = (round) => 1000 + round;
export const taskFor = (round) =>
  `Ticket ${ticket(round)}: visitors get through twice at the edge of a window. Fix the rate limiter and explain the change.`;
export const questionFor = (round) =>
  `Question about ${ticket(round)}: what does the server answer when the limiter says no, and what should a client do?`;
/** The correction, in the two halves that it is typed in. */
export const correctionFor = (round) => [
  `For ${ticket(round)}, keep the name allow(), `,
  'the server and the tests both import it. Then run the tests again.',
];
export const CORRECTED = 'The name allow() is unchanged';

const OPENINGS = [
  'The old code kept one start time for each visitor',
  'A window that starts with the first visit',
  'The new list holds the time of every visit',
  'Old times are dropped before anything is counted',
  'A refused visit is not added to the list',
  'The limit counts only what is still in the window',
  'The visitor who came last moves to the end of the map',
  'The map stops growing when it holds the largest number of visitors',
  'A clock that jumps back makes the difference negative',
  'The server reads the answer once for each request',
];
const REASONS = [
  'so two bursts on both sides of the edge count together',
  'which is what let the second burst through',
  'and that costs one small array for each visitor',
  'so a visitor who keeps knocking is let in again on time',
  'because the edge moves with every visit',
  'which the test with two visits checks',
  'and nothing else in the server has to change',
  'so the memory it needs has an upper bound',
  'which the caller can turn into a Retry-After header',
  'and the order of the map is what makes that cheap',
];

let citation = 0;
/** One sentence that ends with a citation nobody else has. */
function sentence(at, file) {
  citation += 1;
  const opening = OPENINGS[at % OPENINGS.length];
  const reason = REASONS[(at * 7 + 3) % REASONS.length];
  return `${opening}, ${reason} (${file}:${citation}).`;
}

/** A long answer in Markdown of about `length` characters: headings, paragraphs, lists and code. */
export function longAnswer(length, file = LIMITER) {
  const parts = [];
  let size = 0;
  const add = (text) => {
    parts.push(text);
    size += text.length + 2;
  };
  for (let at = 0; size < length; at += 1) {
    if (at % 6 === 0) add(`## Part ${at / 6 + 1}: ${['what went wrong', 'what changed', 'what it costs'][(at / 6) % 3]}`);
    if (at % 6 === 2) {
      add([0, 1, 2, 3].map((item) => `- ${sentence(at * 5 + item, file)}`).join('\n'));
    } else if (at % 6 === 4) {
      add(`\`\`\`js\nconst recent = times.filter((at) => now - at < windowMs);\nif (recent.length >= limit) return false;\n\`\`\``);
      add(sentence(at * 5, file));
    } else {
      add([0, 1, 2].map((item) => sentence(at * 5 + item, file)).join(' ').replace('limit counts', '**limit** counts'));
    }
  }
  return parts.join('\n\n');
}

const read = (name) => ({ name: 'read_file', input: { path: name } });

/** A command that runs long enough for a person to open its step, prints a few lines, and ends with the time, so that
 *  the page can be timed from there. */
const run = (command) => ({
  name: 'execute_command',
  input: { command: `sleep 1 && ${command} | tail -n 4 && perl -MTime::HiRes=time -e 'printf "finished at %.3f\\n", time * 1000'` },
});

/**
 * The model's part. `project` is where the files are; `lengths` says how long the two long answers are.
 */
export function createScript({ project, lengths = { answer: 26_000, second: 18_000 }, pace = { size: 16, gap: 25 } }) {
  let turn = 0;
  const limiter = path.join(project, LIMITER);
  const patch = () => {
    turn += 1;
    const edit = { path: LIMITER, old_text: fs.readFileSync(limiter, 'utf8'), new_text: slidingWindow(turn) };
    return { name: 'patch', input: { dry_run: false, edits: [edit] } };
  };
  const plans = {
    // The first chat: read, change, test, and explain at length.
    'Ticket ': (steps) => [
      () => ({ say: "I'll read the limiter and its test.", call: [read(LIMITER), read('test/rate-limit.test.mjs')] }),
      () => ({ say: 'The window is fixed. I make it slide.', call: [patch()] }),
      () => ({ say: 'Now the tests.', call: [run('node --test')] }),
      () => ({ say: longAnswer(lengths.answer) }),
    ][Math.min(steps, 3)](),
    // The correction: the same steps again, and a short answer.
    'For ': (steps) => [
      () => ({ say: 'I keep the name.', call: [read(LIMITER)] }),
      () => ({ say: 'Now the change.', call: [patch()] }),
      () => ({ say: 'And the tests.', call: [run('node --test')] }),
      () => ({ say: 'The server still has to load it.', call: [run('node --check src/server.mjs')] }),
      // Without a repository, Git prints 130 lines of help there. The thread follows them, and what `run` prints is above.
      () => ({ say: 'What changed in all:', call: [run('git diff --stat 2>/dev/null')] }),
      () => ({ say: `${CORRECTED}, and the tests pass (${LIMITER}:${(citation += 1)}).` }),
    ][Math.min(steps, 5)](),
    // The second chat: one look, and a long answer.
    'Question ': (steps) => (steps === 0
      ? { say: `I'll look at the server (${SERVER}:${(citation += 1)}).`, call: [read(SERVER)] }
      : { say: longAnswer(lengths.second, SERVER) }),
  };
  return ({ last, steps }) => {
    const known = Object.keys(plans).find((start) => last.startsWith(start));
    return { pace, ...(known ? plans[known](steps) : { say: `I got: ${last.slice(0, 200)}` }) };
  };
}
