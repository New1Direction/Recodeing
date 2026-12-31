// Checks what the debugger did to files without asking Recodeing: with plain copies, `diff`, Git and the project's own tests.
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const run = (program, ...args) => execFileSync(program, args, { encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'pipe'] });
const linesOf = (text) => text.split('\n').filter(Boolean);

/** A copy of a folder at `to`, where nothing is yet. On a Mac it takes no room of its own. */
export function copyOf(folder, to) {
  if (fs.existsSync(to)) throw new Error(`${to} is there already`);
  run('cp', process.platform === 'darwin' ? '-Rpc' : '-Rp', folder, to);
  return to;
}

/** What is different between two folders, but for what Git keeps for itself. Nothing when all files are the same. */
export function differences(one, other) {
  const { status: code, stdout, stderr } = spawnSync('diff', ['-rq', '-x', '.git', one, other], { encoding: 'utf8', maxBuffer: 1 << 26 });
  if (code !== 0 && code !== 1) throw new Error(`diff: ${stderr}`);
  return linesOf(stdout);
}

/** Where the project's own repository stands: its branches and what is checked out. */
export const standOf = (project) => [run('git', '-C', project, 'rev-parse', '--symbolic-full-name', 'HEAD'), run('git', '-C', project, 'for-each-ref')].join('');

/** Whether the project's own tests pass in a folder. */
export function passes(folder) {
  // Without this a test run inside of one says nothing.
  const { NODE_TEST_CONTEXT: _, ...env } = process.env;
  return spawnSync('npm', ['test'], { cwd: folder, env, timeout: 60_000 }).status === 0;
}

/** The bytes that a folder takes on the disk. Files that share their room with others are counted in full. */
export const sizeOf = (folder) => Number(run('du', '-sk', folder).split('\t')[0]) * 1024;

/** The free bytes of the disk that a folder is on. */
export function freeAt(folder) {
  const { bavail, bsize } = fs.statfsSync(folder);
  return bavail * bsize;
}

/** What was kept of the branches of the only project in a data folder, read with plain Git. */
export class Kept {
  constructor(data) {
    const all = fs.readdirSync(path.join(data, 'checkpoints')).filter((name) => name.endsWith('.git'));
    if (all.length !== 1) throw new Error(`there are ${all.length} projects with checkpoints`);
    this.folder = path.join(data, 'checkpoints', all[0]);
  }

  git(...args) {
    return run('git', '--git-dir', this.folder, ...args);
  }

  /** The files in which a branch ended differently from how it began. */
  changed(group, n) {
    const ref = `refs/branches/${group}`;
    return linesOf(this.git('diff-tree', '-r', '--name-only', '--no-renames', `${ref}/start`, `${ref}/${n}`));
  }

  /** The files at `which` as a branch ended with them, put into a new folder. */
  takeOut(group, n, to, ...which) {
    fs.mkdirSync(to, { recursive: true });
    const packed = path.join(to, '.packed.tar');
    this.git('archive', '--format=tar', '-o', packed, `refs/branches/${group}/${n}`, ...which);
    run('tar', '-xf', packed, '-C', to);
    fs.rmSync(packed);
    return to;
  }
}
