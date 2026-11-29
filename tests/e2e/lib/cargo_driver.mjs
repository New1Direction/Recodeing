import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');

let cargoQueue = Promise.resolve();

/**
 * Serialize in-process cargo invocations so concurrent tests do not
 * interleave build output or contend on cargo locks.
 */
export function withCargoLock(fn) {
  const run = cargoQueue.then(fn, fn);
  cargoQueue = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}

export function cargoRun({
  args,
  cwd = REPO_ROOT,
  env = {},
  timeoutMs = 120_000,
  messageFormat = null,
} = {}) {
  if (!Array.isArray(args) || args.length === 0) {
    throw new TypeError('cargoRun requires a non-empty args array');
  }

  return withCargoLock(
    () =>
      new Promise((resolve, reject) => {
        const finalArgs = [...args];
        if (
          messageFormat &&
          !finalArgs.some((a) => a === '--message-format' || a.startsWith('--message-format='))
        ) {
          finalArgs.push(`--message-format=${messageFormat}`);
        }

        const startedAt = new Date().toISOString();
        const startPerf = performance.now();
        const logLines = [`[${startedAt}] cargo ${finalArgs.join(' ')} (cwd=${cwd})`];

        const child = spawn('cargo', finalArgs, {
          cwd,
          env: { ...process.env, ...env },
          stdio: ['ignore', 'pipe', 'pipe'],
        });

        const stdoutChunks = [];
        const stderrChunks = [];
        let timedOut = false;
        let killTimer = null;

        const timeoutTimer = setTimeout(() => {
          timedOut = true;
          logLines.push(`[${new Date().toISOString()}] TIMEOUT after ${timeoutMs}ms; sending SIGTERM`);
          child.kill('SIGTERM');
          killTimer = setTimeout(() => {
            logLines.push(`[${new Date().toISOString()}] Escalating to SIGKILL`);
            child.kill('SIGKILL');
          }, 2000);
        }, timeoutMs);

        child.stdout.on('data', (chunk) => {
          stdoutChunks.push(chunk);
        });

        child.stderr.on('data', (chunk) => {
          const text = chunk.toString('utf8');
          stderrChunks.push(chunk);
          for (const line of text.split(/\r?\n/)) {
            if (line.length > 0) {
              logLines.push(`[${new Date().toISOString()}] [stderr] ${line}`);
            }
          }
        });

        child.on('error', (err) => {
          clearTimeout(timeoutTimer);
          if (killTimer) clearTimeout(killTimer);
          reject(err);
        });

        child.on('close', (code, signal) => {
          clearTimeout(timeoutTimer);
          if (killTimer) clearTimeout(killTimer);

          const finishedAt = new Date().toISOString();
          const durationMs = Math.round(performance.now() - startPerf);
          const stdout = Buffer.concat(stdoutChunks).toString('utf8');
          const stderr = Buffer.concat(stderrChunks).toString('utf8');
          logLines.push(
            `[${finishedAt}] finished code=${code} signal=${signal} durationMs=${durationMs}`,
          );

          const diagnostics = [];
          if (messageFormat && messageFormat.startsWith('json')) {
            for (const line of stdout.split('\n')) {
              const trimmed = line.trim();
              if (!trimmed.startsWith('{')) continue;
              try {
                diagnostics.push(JSON.parse(trimmed));
              } catch {
                // Ignore non-JSON lines emitted by build scripts or test harnesses.
              }
            }
          }

          resolve({
            ok: code === 0 && !timedOut,
            timedOut,
            code,
            signal,
            stdout,
            stderr,
            durationMs,
            startedAt,
            finishedAt,
            log: logLines.join('\n'),
            diagnostics,
          });
        });
      }),
  );
}

export function cargoCheck({
  pkg,
  allTargets = false,
  extraArgs = [],
  cwd = REPO_ROOT,
  env = {},
  timeoutMs = 120_000,
  messageFormat = null,
} = {}) {
  const args = ['check'];
  if (pkg) args.push('-p', pkg);
  if (allTargets) args.push('--all-targets');
  args.push(...extraArgs);
  return cargoRun({ args, cwd, env, timeoutMs, messageFormat });
}

export function cargoBuild({
  pkg,
  bin,
  tests = false,
  extraArgs = [],
  cwd = REPO_ROOT,
  env = {},
  timeoutMs = 180_000,
  messageFormat = null,
} = {}) {
  const args = ['build'];
  if (pkg) args.push('-p', pkg);
  if (bin) args.push('--bin', bin);
  if (tests) args.push('--tests');
  args.push(...extraArgs);
  return cargoRun({ args, cwd, env, timeoutMs, messageFormat });
}

export function cargoTest({
  pkg,
  testTarget,
  lib = false,
  filter,
  nocapture = false,
  extraArgs = [],
  cwd = REPO_ROOT,
  env = {},
  timeoutMs = 180_000,
  messageFormat = null,
} = {}) {
  const args = ['test'];
  if (pkg) args.push('-p', pkg);
  if (lib) args.push('--lib');
  if (testTarget) args.push('--test', testTarget);
  args.push(...extraArgs);
  if (filter || nocapture) {
    if (!args.includes('--')) {
      args.push('--');
    }
    if (filter) args.push(filter);
    if (nocapture) args.push('--nocapture');
  }
  return cargoRun({ args, cwd, env, timeoutMs, messageFormat });
}
