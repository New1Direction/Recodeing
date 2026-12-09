import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { REPO_ROOT, cargoBuild } from './cargo_driver.mjs';

export { REPO_ROOT };

export const STRIPPED_PROVIDER_ENV_KEYS = Object.freeze([
  'ANTHROPIC_API_KEY',
  'ANTHROPIC_AUTH_TOKEN',
  'OPENAI_API_KEY',
  'OPENROUTER_API_KEY',
  'GEMINI_API_KEY',
  'RECODE_MODEL',
  'ANTHROPIC_BASE_URL',
  'OPENAI_BASE_URL',
  'RECODE_LOCAL_CHAT_URL',
]);

const LIVE_KEY_ALLOWLIST = new Set([
  'ANTHROPIC_API_KEY',
  'ANTHROPIC_AUTH_TOKEN',
  'OPENAI_API_KEY',
  'OPENROUTER_API_KEY',
  'GEMINI_API_KEY',
]);

const SAFE_PASSTHROUGH_ENV_KEYS = [
  'PATH',
  'LANG',
  'LC_ALL',
  'LC_CTYPE',
  'TERM',
  'COLORTERM',
  'RUST_BACKTRACE',
  'RUST_LOG',
  'CHROME_BIN',
  'USER',
  'LOGNAME',
  'SHELL',
  'DYLD_LIBRARY_PATH',
  'LD_LIBRARY_PATH',
  'MACOSX_DEPLOYMENT_TARGET',
];

function sanitizeSegment(name) {
  return String(name || 'test')
    .replace(/[^a-zA-Z0-9_.-]+/g, '-')
    .replace(/^-+|-+$/g, '') || 'test';
}

/**
 * Which permission modes a run of the recode binary gets.
 *
 * Since v0.9.0 `recode` asks before changes (gate `ask`) and runs commands in the OS sandbox
 * (booth `required`) unless told otherwise. Most tests here are about something else: streaming,
 * tools, compaction, the TUI, guidance files. They were written when recode acted without asking,
 * and for them the mode is incidental. So by default a run gets `--gate free --booth off` unless it
 * chooses a mode itself (`--gate`, `--booth`, `--full-auto`) or names a subcommand. That also keeps
 * them independent of the host's sandbox: on Linux the booth refuses commands in a temp project.
 *
 * Tests about permission behaviour pass `{ realDefaults: true }` and get no added flags, so they
 * run under the real defaults (ask, required) or exactly the mode they name. They are:
 * - tier 1 F7.4: delete_file and move_file under `--gate workspace` (booth left at its default);
 * - tier 1 F14: the TUI permission prompt under the default gate;
 * - tier 2 F6.4: two questions in one turn under the default gate;
 * - tier 2 F7.1, F7.2: escapes and protected paths are refused under the default gate too,
 *   without a question.
 * Everything else keeps the pin. Path checks that run before the gate (F8.4, F12.3, F13.2) do
 * not depend on the mode, and tier 2 F7.4 tests the tools' own checks, which come after an
 * in-project move has been allowed.
 *
 * Other programs' arguments are returned unchanged.
 */
export function recodeArgs(bin, args = [], { realDefaults = false } = {}) {
  if (realDefaults) return args;
  const recodeBin = process.env.RECODE_BIN && process.env.RECODE_BIN.trim() !== ''
    ? path.resolve(process.env.RECODE_BIN)
    : path.join(REPO_ROOT, 'target', 'debug', 'recode');
  if (path.resolve(String(bin)) !== recodeBin) return args;
  if (args.length > 0 && !String(args[0]).startsWith('-')) return args;
  const chose = (flag) => args.some((arg) => arg === flag || String(arg).startsWith(`${flag}=`));
  if (chose('--full-auto')) return args;
  return [
    ...(chose('--gate') ? [] : ['--gate', 'free']),
    ...(chose('--booth') ? [] : ['--booth', 'off']),
    ...args,
  ];
}

/**
 * Skip reasons for tests that need more than the recode binary. `run.mjs --no-chrome` and
 * `--no-cargo` set these variables; CI sets both. Pass the result as the test's `skip` option.
 */
export function needsChrome() {
  return process.env.RECODE_E2E_NO_CHROME === '1'
    ? 'needs Chrome; skipped because RECODE_E2E_NO_CHROME=1 (run.mjs --no-chrome). Run it locally without that flag.'
    : false;
}

export function needsCargo() {
  return process.env.RECODE_E2E_NO_CARGO === '1'
    ? 'runs cargo itself; skipped because RECODE_E2E_NO_CARGO=1 (run.mjs --no-cargo). CI runs these crates\' tests in the fast-checks job.'
    : false;
}

export async function resolveRecodeBin({ buildIfMissing = false } = {}) {
  const fromEnv = process.env.RECODE_BIN;
  if (fromEnv && fromEnv.trim() !== '') {
    const resolved = path.resolve(fromEnv);
    if (fs.existsSync(resolved)) return resolved;
    throw new Error(`RECODE_BIN points to missing binary: ${resolved}`);
  }

  const candidate = path.join(REPO_ROOT, 'target', 'debug', 'recode');
  if (fs.existsSync(candidate)) {
    return candidate;
  }

  if (buildIfMissing) {
    const res = await cargoBuild({ pkg: 'recode', bin: 'recode' });
    if (!res.ok) {
      throw new Error(`Failed to build recode binary (code=${res.code}):\n${res.stderr}`);
    }
    if (fs.existsSync(candidate)) return candidate;
  }

  throw new Error(
    `recode binary not found at ${candidate}. Run "cargo build -p recode --bin recode" or pass --build.`,
  );
}

export async function resolveOrbdBin({ buildIfMissing = false } = {}) {
  const fromEnv = process.env.ORBD_BIN;
  if (fromEnv && fromEnv.trim() !== '') {
    const resolved = path.resolve(fromEnv);
    if (fs.existsSync(resolved)) return resolved;
    throw new Error(`ORBD_BIN points to missing binary: ${resolved}`);
  }

  const candidates = [
    path.join(REPO_ROOT, 'target', 'debug', 'orbd'),
    path.join(REPO_ROOT, 'orbd', 'target', 'debug', 'orbd'),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }

  if (buildIfMissing) {
    const res = await cargoBuild({ pkg: 'orbd', bin: 'orbd' });
    if (!res.ok) {
      throw new Error(`Failed to build orbd binary (code=${res.code}):\n${res.stderr}`);
    }
    for (const candidate of candidates) {
      if (fs.existsSync(candidate)) return candidate;
    }
  }

  throw new Error(
    `orbd binary not found in ${candidates.join(' or ')}. Run "cargo build -p orbd --bin orbd" or pass --build.`,
  );
}

export function createSandbox({
  name = 'e2e',
  keepOnFail = false,
  preserveLiveKeys = false,
  extraEnv = {},
} = {}) {
  const baseTmp = process.env.RECODE_E2E_TMP || os.tmpdir();
  fs.mkdirSync(baseTmp, { recursive: true });
  const root = fs.mkdtempSync(path.join(baseTmp, `recode-e2e-${sanitizeSegment(name)}-`));

  const projectDir = path.join(root, 'project');
  const homeDir = path.join(root, 'home');
  const recodeHomeDir = path.join(root, 'recodeHome');
  const xdgConfigDir = path.join(root, 'xdgConfig');
  const xdgDataDir = path.join(root, 'xdgData');
  const xdgCacheDir = path.join(root, 'xdgCache');
  const tmpDir = path.join(root, 'tmp');
  const orbDir = path.join(root, 'orb');

  for (const dir of [
    projectDir,
    homeDir,
    recodeHomeDir,
    path.join(recodeHomeDir, 'config'),
    path.join(recodeHomeDir, 'data'),
    path.join(recodeHomeDir, 'cache'),
    xdgConfigDir,
    xdgDataDir,
    xdgCacheDir,
    tmpDir,
    orbDir,
  ]) {
    fs.mkdirSync(dir, { recursive: true });
  }

  const env = {};
  for (const key of SAFE_PASSTHROUGH_ENV_KEYS) {
    if (process.env[key] !== undefined) {
      env[key] = process.env[key];
    }
  }
  if (!env.PATH) env.PATH = '/usr/bin:/bin';
  if (!env.TERM || env.TERM === 'dumb') env.TERM = 'xterm-256color';

  if (preserveLiveKeys) {
    for (const key of LIVE_KEY_ALLOWLIST) {
      if (process.env[key] !== undefined && process.env[key] !== '') {
        env[key] = process.env[key];
      }
    }
  }

  env.HOME = homeDir;
  env.RECODE_HOME = recodeHomeDir;
  env.XDG_CONFIG_HOME = xdgConfigDir;
  env.XDG_DATA_HOME = xdgDataDir;
  env.XDG_CACHE_HOME = xdgCacheDir;
  env.TMPDIR = tmpDir;
  env.ORBD_ORB = orbDir;
  // A real dashboard starts the Pressings server, which outlives it by design; one started for
  // this temporary home would keep running after the test. A test that needs it passes
  // { RECODE_PRESS_AUTOSTART: null } in extraEnv.
  env.RECODE_PRESS_AUTOSTART = '0';

  for (const [key, value] of Object.entries(extraEnv)) {
    if (value === undefined || value === null) {
      delete env[key];
    } else {
      env[key] = String(value);
    }
  }

  return {
    root,
    projectDir,
    homeDir,
    recodeHomeDir,
    xdgConfigDir,
    xdgDataDir,
    xdgCacheDir,
    tmpDir,
    orbDir,
    env,
    resolve(relPath) {
      return path.resolve(projectDir, relPath);
    },
    writeFile(relPath, content) {
      const target = path.resolve(projectDir, relPath);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content);
      return target;
    },
    readFile(relPath, encoding = 'utf8') {
      const target = path.resolve(projectDir, relPath);
      return fs.readFileSync(target, encoding);
    },
    exists(relPath) {
      return fs.existsSync(path.resolve(projectDir, relPath));
    },
    dbPath() {
      return path.join(recodeHomeDir, 'data', 'recode.db');
    },
    cleanup({ failed = false } = {}) {
      if (keepOnFail && failed) {
        return false;
      }
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
      return true;
    },
  };
}
