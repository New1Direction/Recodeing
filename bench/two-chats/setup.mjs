// A project, a home folder and a real `recode dashboard` of its own, away from the person's.
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';
import { sleep } from './chrome.mjs';
import { writeProject } from './script.mjs';

const MARK = '.recode-two-chats';

/** An empty folder at `folder`, which is always the same one: the model is told where the project is. */
export function freshFolder(folder) {
  if (fs.existsSync(folder)) {
    if (!fs.existsSync(path.join(folder, MARK))) throw new Error(`${folder} is not from this test`);
    fs.rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  }
  fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(path.join(folder, MARK), '');
  return fs.realpathSync(folder);
}

/** Every process below `pid`, with its memory in kilobytes. */
export function processesBelow(pid) {
  const listed = execFileSync('ps', ['-axo', 'pid=,ppid=,rss=,command='], { encoding: 'utf8', maxBuffer: 1 << 26 });
  const all = listed.split('\n').map((line) => line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/)).filter(Boolean)
    .map(([, id, parent, rss, command]) => ({ pid: Number(id), parent: Number(parent), rss: Number(rss), command }));
  const found = [];
  const from = [pid];
  while (from.length > 0) {
    const parent = from.pop();
    for (const one of all.filter((item) => item.parent === parent)) {
      found.push(one);
      from.push(one.pid);
    }
  }
  return found;
}

export const isAlive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
};

/** What the next project is. A person can work in any folder, so it does not need a repository. */
export const kind = { hasRepository: true };

export async function startDashboard({ recode, folder, model, flags = [] }) {
  const project = path.join(folder, 'project');
  const inside = (name) => path.join(folder, name);
  for (const name of ['project', 'home', 'recode-home', 'tmp']) fs.mkdirSync(inside(name), { recursive: true });
  const env = {
    PATH: process.env.PATH, LANG: process.env.LANG ?? 'en_US.UTF-8', USER: process.env.USER ?? 'someone',
    HOME: inside('home'), RECODE_HOME: inside('recode-home'), TMPDIR: inside('tmp'),
    // Neither of these belongs to the chats, and one would go on after the test.
    RECODE_PRESS_AUTOSTART: '0', RECODE_BOTS: '0',
    ANTHROPIC_BASE_URL: model.url, ANTHROPIC_API_KEY: 'not-a-real-key',
    // To work on the page without building the program again. The report says so.
    ...(process.env.RECODE_UI_DIR && { RECODE_UI_DIR: process.env.RECODE_UI_DIR }),
  };
  if (!fs.existsSync(path.join(project, 'package.json'))) {
    writeProject(project);
    const git = (...args) => execFileSync('git', args, { cwd: project, env, stdio: 'ignore' });
    if (kind.hasRepository) {
      git('init', '-q');
      git('add', '-A');
      git('-c', 'user.name=Test', '-c', 'user.email=test@example.invalid', 'commit', '-q', '-m', 'Start');
    }
  }
  const started = performance.now();
  const child = spawn(recode, [
    'dashboard', '--port', '0', '--project', project, '--provider', 'anthropic', '--model', 'claude-sonnet-5-5', ...flags,
  ], { cwd: project, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let said = '';
  const ended = new Promise((resolve) => child.once('exit', (code, signal) => resolve({ code, signal })));
  const url = await new Promise((resolve, reject) => {
    const late = setTimeout(() => reject(new Error(`the dashboard did not start: ${said}`)), 20_000);
    const hear = (part) => {
      said += part;
      const link = said.match(/http:\/\/127\.0\.0\.1:\d+\/#[0-9a-f]{64}/);
      if (!link) return;
      clearTimeout(late);
      resolve(link[0]);
    };
    child.stdout.on('data', hear);
    child.stderr.on('data', hear);
    void ended.then(({ code }) => reject(new Error(`the dashboard ended (${code}): ${said}`)));
  });
  return {
    url, project, env, pid: child.pid, startMs: performance.now() - started,
    said: () => said,
    ended,
    /** Asks it to end, as Ctrl-C does. Gives how long that took and which of its processes are still there. */
    async stop(signal = 'SIGINT') {
      if (child.exitCode !== null || child.signalCode !== null) return { ms: 0, left: [] };
      const below = processesBelow(child.pid);
      const start = performance.now();
      child.kill(signal);
      const late = await Promise.race([ended.then(() => false), sleep(20_000).then(() => true)]);
      const ms = performance.now() - start;
      if (late) child.kill('SIGKILL');
      await ended;
      // A process that ends takes a moment to disappear from the list.
      for (let wait = 0; wait < 20 && below.some((one) => isAlive(one.pid)); wait += 1) await sleep(50);
      return { ms, late, left: below.filter((one) => isAlive(one.pid)) };
    },
  };
}

/** Stands between the page and the dashboard, to cut the connection as a network does. */
export async function startCuttableLine(url) {
  const target = new URL(url);
  const open = new Set();
  const refused = { until: 0 };
  /** What gets lost on the way, though both ends still think that they are connected. */
  const lost = { fromPage: false, toPage: false };
  const own = (headers, port) => {
    const changed = { ...headers, host: target.host };
    if (headers.origin === `http://127.0.0.1:${port}`) changed.origin = target.origin;
    if (headers.referer) changed.referer = headers.referer.replace(`127.0.0.1:${port}`, target.host);
    return changed;
  };
  const server = http.createServer((request, response) => {
    if (Date.now() < refused.until) return void request.socket.destroy();
    const port = server.address().port;
    const passed = http.request({ host: '127.0.0.1', port: target.port, method: request.method, path: request.url, headers: own(request.headers, port) });
    passed.on('response', (answer) => {
      response.writeHead(answer.statusCode, answer.rawHeaders);
      answer.pipe(response);
    });
    passed.on('error', () => response.destroy());
    request.pipe(passed);
  });
  server.on('upgrade', (request, socket, head) => {
    if (Date.now() < refused.until) return void socket.destroy();
    const port = server.address().port;
    const through = net.connect(Number(target.port), '127.0.0.1', () => {
      const lines = [`${request.method} ${request.url} HTTP/1.1`];
      for (const [name, value] of Object.entries(own(request.headers, port))) lines.push(`${name}: ${value}`);
      through.write(`${lines.join('\r\n')}\r\n\r\n`);
      through.write(head);
      socket.on('data', (part) => lost.fromPage || through.write(part));
      through.on('data', (part) => lost.toPage || socket.write(part));
    });
    const pair = { socket, through };
    open.add(pair);
    const gone = () => {
      open.delete(pair);
      socket.destroy();
      through.destroy();
    };
    for (const end of [socket, through]) end.on('error', gone).on('close', gone);
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    url: url.replace(target.host, `127.0.0.1:${server.address().port}`),
    connections: () => open.size,
    /** From now until the next cut, what one side sends does not arrive. */
    lose(side) {
      lost[side] = true;
    },
    /** Cuts every open socket, and lets nothing through for `ms`. */
    cut(ms = 0) {
      Object.assign(lost, { fromPage: false, toPage: false });
      refused.until = Date.now() + ms;
      for (const { socket, through } of open) {
        socket.destroy();
        through.destroy();
      }
    },
    async stop() {
      this.cut();
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}
